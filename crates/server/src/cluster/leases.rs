//! Expiring ownership in the database, for servers that reach each other
//! directly.
//!
//! No clock but one's own decides who holds a lease. Every renewal gives it a
//! new, random revision. Whoever wants it watches the revision and may take
//! it once that has not changed for `PATIENCE`; a holder that could not renew
//! for `GIVE_UP`, counted from before it asked, has to stop by itself. As the
//! watcher first saw the revision after that, it is always the later of the
//! two. Taking and renewing name the revision they replace, so only one of
//! them succeeds. `expires_at` is for looking at and for sweeping.
//!
//! An error means that the database did not answer, never that a lease is
//! lost; `None` and `false` mean that somebody else has it.
use crate::{db::now_expr, entities::cluster_leases as leases, lock};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DbErr, QuerySelect,
    entity::prelude::*,
    sea_query::{ExprTrait, OnConflict, Query, SimpleExpr},
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// How long a revision must stay the same before somebody else may take the
/// lease.
const PATIENCE: Duration = Duration::from_secs(30);
/// How long after it began to ask for the last renewal that was granted a
/// holder must have stopped. To be measured with a clock that also runs while
/// the host is suspended.
pub const GIVE_UP: Duration = Duration::from_secs(25);
/// A watched lease nobody asked about for this long is forgotten. Far longer
/// than a caller may take to ask again.
const FORGET: Duration = Duration::from_secs(24 * 3600);
const ATTEMPTS: u32 = 5;

#[derive(Clone)]
pub struct Leases {
    db: DatabaseConnection,
    /// This server's host; the same after a restart.
    member: String,
    patience: Duration,
    watched: Arc<Mutex<HashMap<String, Watched>>>,
}

#[derive(Clone, Copy)]
struct Watched {
    revision: i64,
    since: Instant,
    looked: Instant,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lease {
    pub value: String,
    pub revision: i64,
    /// Not renewed for long, by the database's clock: its holder is probably
    /// gone. It may still renew.
    pub over: bool,
}

impl Leases {
    pub fn new(db: DatabaseConnection, member: String) -> anyhow::Result<Self> {
        // MySQL ignores spaces at the end when it compares.
        let plain = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
        anyhow::ensure!(
            (1..=64).contains(&member.len()) && member.chars().all(plain),
            "invalid cluster member ID"
        );
        Ok(Self {
            db,
            member,
            patience: PATIENCE,
            watched: Arc::default(),
        })
    }

    /// Lets go of everything this host held before it was restarted. Only
    /// before anything is taken, and while holding the lock on the data
    /// directory, which shows that the earlier process has ended.
    pub async fn let_go_of_earlier(&self) -> Result<u64, DbErr> {
        let earlier = self.earlier().await?;
        self.let_go(earlier).await
    }

    async fn earlier(&self) -> Result<Vec<(String, i64)>, DbErr> {
        let rows = leases::Entity::find()
            .select_only()
            .columns([leases::Column::Name, leases::Column::Revision])
            .filter(leases::Column::Member.eq(&self.member))
            .into_tuple()
            .all(&self.db)
            .await;
        self.answered(rows)
    }

    /// One by one with their revisions: a statement for whatever the member
    /// holds could arrive late, from a process that has crashed meanwhile, and
    /// take away what its successor holds by then.
    async fn let_go(&self, earlier: Vec<(String, i64)>) -> Result<u64, DbErr> {
        let mut done = 0;
        for (name, revision) in earlier {
            done += u64::from(self.delete(&name, revision).await?);
        }
        Ok(done)
    }

    pub async fn get(&self, name: &str) -> Result<Option<Lease>, DbErr> {
        checked(name)?;
        let over = Expr::col(leases::Column::ExpiresAt).lte(self.now());
        let row = leases::Entity::find_by_id(name)
            .select_only()
            .columns([leases::Column::Value, leases::Column::Revision])
            // As a number: MySQL and SQLite have no other answer.
            .expr_as(Expr::case(over, 1).finally(0), "over")
            .into_tuple::<(String, i64, i32)>()
            .one(&self.db)
            .await;
        let row = self.answered(row)?;
        if let Some((_, revision, _)) = &row {
            self.unchanged_for(name, *revision);
        }
        Ok(row.map(|(value, revision, over)| Lease {
            value,
            revision,
            over: over != 0,
        }))
    }

    /// Takes a lease nobody holds, not even this server. One that somebody
    /// left behind is taken by asking again once `PATIENCE` has passed, which
    /// the caller has to arrange when it was refused.
    pub async fn create(&self, name: &str, value: &str) -> Result<Option<i64>, DbErr> {
        checked(name)?;
        let revision = new_revision();
        for attempt in 1..=ATTEMPTS {
            let added = retry(|| self.insert(name, value, revision)).await;
            match added {
                // Not to be told from a refusal: MySQL counts both alike.
                Ok(()) => {}
                Err(error) if lock::definite(&error) => return self.answered(Err(error)),
                Err(error) => return self.look_up(name, revision, error).await,
            }
            let Some(held) = self.revision_of(name).await? else {
                // Whoever had it let go of it in between.
                pause(attempt).await;
                continue;
            };
            if held == revision {
                self.forget(name);
                return Ok(Some(revision));
            }
            if self.unchanged_for(name, held) < self.patience {
                return Ok(None);
            }
            return self.replace(name, value, held, revision).await;
        }
        // Each time somebody else had it.
        Ok(None)
    }

    /// Renews and changes a lease held with `revision`.
    pub async fn update(
        &self,
        name: &str,
        value: &str,
        revision: i64,
    ) -> Result<Option<i64>, DbErr> {
        checked(name)?;
        self.replace(name, value, revision, new_revision()).await
    }

    /// Lets go of a lease; true if it was held with `revision`.
    pub async fn delete(&self, name: &str, revision: i64) -> Result<bool, DbErr> {
        checked(name)?;
        let letting_go = leases::Entity::delete_many()
            .filter(leases::Column::Name.eq(name))
            .filter(leases::Column::Revision.eq(revision));
        let done = retry(|| letting_go.clone().exec(&self.db)).await;
        Ok(self.answered(done)?.rows_affected == 1)
    }

    /// Removes what was left behind for longer than `age` by the database's
    /// clock. That one may be wrong, so a lease must also have been watched as
    /// long as for taking it, by an earlier sweep or by whoever asked for it.
    pub async fn sweep(&self, age: Duration) -> Result<u64, DbErr> {
        let age = i64::try_from(age.as_millis()).unwrap_or(i64::MAX / 2);
        let left = leases::Entity::find()
            .filter(Expr::col(leases::Column::ExpiresAt).lt(self.now().sub(age)))
            .limit(1000)
            .all(&self.db)
            .await;
        let mut removed = 0;
        for row in self.answered(left)? {
            if self.unchanged_for(&row.name, row.revision) >= self.patience
                && self.delete(&row.name, row.revision).await?
            {
                self.forget(&row.name);
                removed += 1;
            }
        }
        Ok(removed)
    }

    fn now(&self) -> SimpleExpr {
        now_expr(self.db.get_database_backend())
    }

    fn until(&self) -> SimpleExpr {
        self.now().add(PATIENCE.as_millis() as i64)
    }

    async fn insert(&self, name: &str, value: &str, revision: i64) -> Result<(), DbErr> {
        use leases::Column::{CreatedAt, ExpiresAt, Member, Name, Revision, UpdatedAt, Value};
        let mut row = Query::insert();
        row.into_table(leases::Entity)
            .columns([
                Name, Value, Member, Revision, ExpiresAt, CreatedAt, UpdatedAt,
            ])
            .values_panic([
                Expr::value(name),
                Expr::value(value),
                Expr::value(self.member.as_str()),
                Expr::value(revision),
                self.until(),
                self.now(),
                self.now(),
            ])
            .on_conflict(OnConflict::column(Name).do_nothing_on([Name]).to_owned());
        self.db.execute(&row).await.map(|_| ())
    }

    async fn replace(
        &self,
        name: &str,
        value: &str,
        old: i64,
        new: i64,
    ) -> Result<Option<i64>, DbErr> {
        let statement = leases::Entity::update_many()
            .col_expr(leases::Column::Value, Expr::value(value))
            .col_expr(leases::Column::Member, Expr::value(self.member.as_str()))
            .col_expr(leases::Column::Revision, Expr::value(new))
            .col_expr(leases::Column::ExpiresAt, self.until())
            .col_expr(leases::Column::UpdatedAt, self.now())
            .filter(leases::Column::Name.eq(name))
            .filter(leases::Column::Revision.eq(old));
        match retry(|| statement.clone().exec(&self.db)).await {
            Ok(done) => {
                self.forget(name);
                Ok((done.rows_affected == 1).then_some(new))
            }
            Err(error) if lock::definite(&error) => self.answered(Err(error)),
            Err(error) => self.look_up(name, new, error).await,
        }
    }

    /// The answer got lost, the write maybe not. Nobody else can have made up
    /// this revision.
    async fn look_up(&self, name: &str, revision: i64, error: DbErr) -> Result<Option<i64>, DbErr> {
        match self.revision_of(name).await {
            Ok(Some(held)) if held == revision => Ok(Some(revision)),
            // Looking it up has noticed if the database is away.
            _ => Err(error),
        }
    }

    async fn revision_of(&self, name: &str) -> Result<Option<i64>, DbErr> {
        let row = leases::Entity::find_by_id(name)
            .select_only()
            .column(leases::Column::Revision)
            .into_tuple::<i64>()
            .one(&self.db)
            .await;
        self.answered(row)
    }

    /// How long this server has known the lease with this very revision.
    fn unchanged_for(&self, name: &str, revision: i64) -> Duration {
        let now = Instant::now();
        let mut watched = self.watched();
        // Not the one that is asked for: it may be asked for this rarely.
        watched.retain(|other, seen| other == name || now.duration_since(seen.looked) < FORGET);
        let fresh = Watched {
            revision,
            since: now,
            looked: now,
        };
        let seen = watched.entry(name.to_owned()).or_insert(fresh);
        if seen.revision != revision {
            *seen = fresh;
        }
        seen.looked = now;
        now.duration_since(seen.since)
    }

    fn forget(&self, name: &str) {
        self.watched().remove(name);
    }

    /// While the database was away nobody could renew. Watching starts over,
    /// so that those who held something have the first chance to get it back.
    fn answered<T>(&self, result: Result<T, DbErr>) -> Result<T, DbErr> {
        // A statement that was refused says that the database is there.
        if result.as_ref().is_err_and(|error| !lock::definite(error)) {
            self.watched().clear();
        }
        result
    }

    fn watched(&self) -> std::sync::MutexGuard<'_, HashMap<String, Watched>> {
        self.watched
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }
}

/// Not from a clock, which could go back and repeat one that is still stored.
fn new_revision() -> i64 {
    let (high, low) = uuid::Uuid::new_v4().as_u64_pair();
    ((high ^ low) >> 1) as i64
}

/// Names that every database holds and tells apart alike.
fn checked(name: &str) -> Result<(), DbErr> {
    if (1..=191).contains(&name.len()) && name.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Ok(());
    }
    Err(DbErr::Custom("invalid lease name".into()))
}

async fn pause(attempt: u32) {
    tokio::time::sleep(Duration::from_millis(20 * u64::from(attempt))).await;
}

/// Again when MySQL rolled a statement back in favour of a concurrent one.
async fn retry<T, F: Future<Output = Result<T, DbErr>>>(run: impl Fn() -> F) -> Result<T, DbErr> {
    let mut attempt = 1;
    loop {
        match run().await {
            Err(error) if attempt < ATTEMPTS && lock::conflict(&error) => {
                pause(attempt).await;
                attempt += 1;
            }
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests;
