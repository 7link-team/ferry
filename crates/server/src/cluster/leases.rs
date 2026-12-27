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
use super::database_route::{DatabaseRoute, TAKEOVER_WINDOW};
use crate::{db::now_expr, entities::cluster_leases as leases, lock};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DbErr, QueryOrder, QuerySelect, TransactionTrait,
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
const PATIENCE: Duration = TAKEOVER_WINDOW;
/// How long after it began to ask for the last renewal that was granted a
/// holder must have stopped. To be measured with a clock that also runs while
/// the host is suspended.
pub const GIVE_UP: Duration = Duration::from_secs(25);
/// A watched lease nobody asked about for this long is forgotten. Far longer
/// than a caller may take to ask again.
const FORGET: Duration = Duration::from_secs(24 * 3600);
const ATTEMPTS: u32 = 5;
const RECORD_EXPIRY: i64 = i64::MAX;

#[derive(Clone)]
pub struct Leases {
    db: DatabaseConnection,
    /// This server's host; the same after a restart.
    member: String,
    patience: Duration,
    watched: Arc<Mutex<HashMap<String, Watched>>>,
    route: Option<Arc<DatabaseRoute>>,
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

#[derive(Debug)]
pub struct Record {
    pub value: String,
    pub fence: String,
    pub revision: i64,
}

#[derive(Clone, Copy)]
pub enum RecordChange<'a> {
    Insert {
        value: &'a str,
        fence: &'a str,
    },
    Replace {
        old: i64,
        value: &'a str,
        fence: &'a str,
    },
    Delete {
        old: i64,
    },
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
            route: None,
        })
    }

    pub(super) fn on_route(mut self, route: Arc<DatabaseRoute>) -> Self {
        self.route = Some(route);
        self
    }

    pub(crate) fn route(&self) -> Option<&DatabaseRoute> {
        self.route.as_deref()
    }

    pub(super) fn may_reclaim(&self) -> bool {
        self.route().is_none_or(DatabaseRoute::may_reclaim)
    }

    pub(super) fn database(&self) -> &DatabaseConnection {
        &self.db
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
            .filter(leases::Column::Member.ne(""))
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
            over: over != 0 && self.may_reclaim(),
        }))
    }

    /// Takes a lease nobody holds, not even this server. One that somebody
    /// left behind is taken by asking again once `PATIENCE` has passed, which
    /// the caller has to arrange when it was refused.
    pub async fn create(&self, name: &str, value: &str) -> Result<Option<i64>, DbErr> {
        checked(name)?;
        let revision = new_revision();
        for attempt in 1..=ATTEMPTS {
            let added = retry(|| self.insert(&self.db, name, value, revision, None)).await;
            match added {
                // Not to be told from a refusal: MySQL counts both alike.
                Ok(()) => {}
                Err(error) if lock::definite(&error) => return self.answered(Err(error)),
                Err(error) => return self.look_up(name, revision, error).await,
            }
            let Some((held, shared)) = self.revision_of(&self.db, name).await? else {
                // Whoever had it let go of it in between.
                pause(attempt).await;
                continue;
            };
            if shared {
                return Ok(None);
            }
            if held == revision {
                self.forget(name);
                return Ok(Some(revision));
            }
            if self.unchanged_for(name, held) < self.patience || !self.may_reclaim() {
                return Ok(None);
            }
            return self.replace(name, value, held, revision, true).await;
        }
        // Each time somebody else had it.
        Ok(None)
    }

    /// A boot ID is never reused or taken over.
    pub async fn create_once(&self, name: &str, value: &str) -> Result<Option<i64>, DbErr> {
        self.change_record(
            None,
            name,
            RecordChange::Insert { value, fence: "" },
            false,
            new_revision(),
            false,
        )
        .await
    }

    /// Renews and changes a lease held with `revision`.
    pub async fn update(
        &self,
        name: &str,
        value: &str,
        revision: i64,
    ) -> Result<Option<i64>, DbErr> {
        checked(name)?;
        self.replace(name, value, revision, new_revision(), false)
            .await
    }

    /// Lets go of a lease; true if it was held with `revision`.
    pub async fn delete(&self, name: &str, revision: i64) -> Result<bool, DbErr> {
        checked(name)?;
        let letting_go = leases::Entity::delete_many()
            .filter(leases::Column::Name.eq(name))
            .filter(leases::Column::Member.ne(""))
            .filter(leases::Column::Revision.eq(revision));
        let done = retry(|| letting_go.clone().exec(&self.db)).await;
        Ok(self.answered(done)?.rows_affected == 1)
    }

    /// Boot names are never reused. An in-flight renewal either finishes
    /// before this delete or finds the row gone.
    pub(super) async fn end_boot(&self, name: &str) -> Result<(), DbErr> {
        checked(name)?;
        let removal = leases::Entity::delete_many()
            .filter(leases::Column::Name.eq(name))
            .filter(leases::Column::Member.eq(&self.member));
        self.answered(retry(|| removal.clone().exec(&self.db)).await)?;
        self.forget(name);
        Ok(())
    }

    pub async fn remove_abandoned(&self, name: &str, revision: i64) -> Result<bool, DbErr> {
        checked(name)?;
        self.delete_abandoned(name, revision, false).await
    }

    fn has_watched_abandoned(&self, name: &str, revision: i64) -> bool {
        let opened = match self.route() {
            Some(route) => match route.opened_at() {
                Some(opened) if opened.elapsed() >= TAKEOVER_WINDOW => Some(opened),
                _ => return false,
            },
            None => None,
        };
        self.watched().get(name).is_some_and(|seen| {
            seen.revision == revision
                && opened.is_none_or(|opened| seen.since >= opened)
                && seen.since.elapsed() >= self.patience
        })
    }

    async fn delete_abandoned(
        &self,
        name: &str,
        revision: i64,
        allow_self: bool,
    ) -> Result<bool, DbErr> {
        if !self.has_watched_abandoned(name, revision) {
            return Ok(false);
        }
        let removal = leases::Entity::delete_many()
            .filter(leases::Column::Name.eq(name))
            .filter(leases::Column::Revision.eq(revision))
            .filter(leases::Column::Member.ne(""));
        let removal = if allow_self {
            removal
        } else {
            removal.filter(leases::Column::Member.ne(&self.member))
        };
        let done = if self.route.is_some() {
            let tx = self.answered(self.db.begin().await)?;
            // Bind the grace check to the connection that will do the deletion.
            if !self.has_watched_abandoned(name, revision) {
                return Ok(false);
            }
            let done = self.answered(removal.exec(&tx).await)?;
            self.answered(tx.commit().await)?;
            done
        } else {
            self.answered(retry(|| removal.clone().exec(&self.db)).await)?
        };
        if done.rows_affected == 1 {
            self.forget(name);
        }
        Ok(done.rows_affected == 1)
    }

    pub async fn record(&self, name: &str) -> Result<Option<Record>, DbErr> {
        checked(name)?;
        let row = leases::Entity::find_by_id(name)
            .filter(leases::Column::Member.eq(""))
            .select_only()
            .columns([
                leases::Column::Value,
                leases::Column::Fence,
                leases::Column::Revision,
            ])
            .into_tuple::<(String, String, i64)>()
            .one(&self.db)
            .await;
        Ok(self.answered(row)?.map(|(value, fence, revision)| Record {
            value,
            fence,
            revision,
        }))
    }

    /// `None` means that the compare-and-swap or the node check was refused.
    /// For a successful delete the returned revision is the removed revision.
    pub async fn edit_record(
        &self,
        node: Option<&str>,
        name: &str,
        change: RecordChange<'_>,
    ) -> Result<Option<i64>, DbErr> {
        self.edit_record_at(node, name, change, new_revision())
            .await
    }

    pub(super) async fn edit_record_at(
        &self,
        node: Option<&str>,
        name: &str,
        change: RecordChange<'_>,
        revision: i64,
    ) -> Result<Option<i64>, DbErr> {
        self.change_record(node, name, change, true, revision, false)
            .await
    }

    pub(super) async fn edit_record_reclaiming(
        &self,
        node: &str,
        name: &str,
        change: RecordChange<'_>,
        revision: i64,
    ) -> Result<Option<i64>, DbErr> {
        self.change_record(Some(node), name, change, true, revision, true)
            .await
    }

    async fn change_record(
        &self,
        node: Option<&str>,
        name: &str,
        change: RecordChange<'_>,
        shared: bool,
        revision: i64,
        reclaiming: bool,
    ) -> Result<Option<i64>, DbErr> {
        checked(name)?;
        if let RecordChange::Insert { fence, .. } | RecordChange::Replace { fence, .. } = change {
            if fence.chars().count() > 64 {
                return Err(DbErr::Custom("invalid record fence".into()));
            }
        }
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        let run = || async {
            let Some(node) = node else {
                return self.apply(&self.db, name, change, shared, revision).await;
            };
            let txn = self.db.begin().await?;
            if reclaiming && !self.may_reclaim() {
                return Ok(None);
            }
            if !self.touch_node(&txn, node, &nonce).await? {
                txn.rollback().await?;
                return Ok(None);
            }
            let changed = self.apply(&txn, name, change, shared, revision).await?;
            if changed.is_some() {
                txn.commit().await?;
            } else {
                txn.rollback().await?;
            }
            Ok(changed)
        };
        match self.answered(retry(run).await) {
            Err(error) if !lock::definite(&error) => match change {
                RecordChange::Delete { old } if !self.needs_durable_readback() => {
                    match self.revision_of(&self.db, name).await {
                        Ok(None) => Ok(Some(old)),
                        _ => Err(error),
                    }
                }
                RecordChange::Delete { .. } => Err(error),
                _ => self.look_up(name, revision, error).await,
            },
            outcome => outcome,
        }
    }

    /// Wait for a possibly committed record edit before reconciling its result.
    pub(super) async fn settle_node_writes(&self, node: &str) -> Result<bool, DbErr> {
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        self.answered(retry(|| self.touch_node(&self.db, node, &nonce)).await)
    }

    pub(super) async fn touch_node(
        &self,
        db: &impl ConnectionTrait,
        node: &str,
        nonce: &str,
    ) -> Result<bool, DbErr> {
        // An actual write also conflicts with deletion under Galera certification.
        // The nonce leaves the lease revision and its renewal deadline untouched.
        let held = leases::Entity::update_many()
            .col_expr(leases::Column::Fence, Expr::value(nonce))
            .filter(leases::Column::Name.eq(node))
            .filter(leases::Column::Member.eq(&self.member))
            .exec(db)
            .await?;
        Ok(held.rows_affected == 1)
    }

    async fn apply(
        &self,
        db: &impl ConnectionTrait,
        name: &str,
        change: RecordChange<'_>,
        shared: bool,
        revision: i64,
    ) -> Result<Option<i64>, DbErr> {
        use leases::Column::{Fence, Member, Name, Revision, UpdatedAt, Value};
        match change {
            RecordChange::Insert { value, fence } => {
                self.insert(db, name, value, revision, shared.then_some(fence))
                    .await?;
                Ok(
                    (self.revision_of(db, name).await? == Some((revision, shared)))
                        .then_some(revision),
                )
            }
            RecordChange::Replace { old, value, fence } => {
                let done = leases::Entity::update_many()
                    .col_expr(Value, Expr::value(value))
                    .col_expr(Fence, Expr::value(fence))
                    .col_expr(Revision, Expr::value(revision))
                    .col_expr(UpdatedAt, self.now())
                    .filter(Name.eq(name))
                    .filter(Member.eq(""))
                    .filter(Revision.eq(old))
                    .exec(db)
                    .await?;
                Ok((done.rows_affected == 1).then_some(revision))
            }
            RecordChange::Delete { old } => {
                let done = leases::Entity::delete_many()
                    .filter(Name.eq(name))
                    .filter(Member.eq(""))
                    .filter(Revision.eq(old))
                    .exec(db)
                    .await?;
                Ok((done.rows_affected == 1).then_some(old))
            }
        }
    }

    /// Removes what was left behind for longer than `age` by the database's
    /// clock. That one may be wrong, so a lease must also have been watched as
    /// long as for taking it, by an earlier sweep or by whoever asked for it.
    pub async fn sweep(&self, age: Duration) -> Result<u64, DbErr> {
        if !self.may_reclaim() {
            return Ok(0);
        }
        let age = i64::try_from(age.as_millis()).unwrap_or(i64::MAX / 2);
        let left = leases::Entity::find()
            .filter(leases::Column::Member.ne(""))
            .filter(Expr::col(leases::Column::ExpiresAt).lt(self.now().sub(age)))
            .order_by_asc(leases::Column::ExpiresAt)
            .limit(1000)
            .all(&self.db)
            .await;
        let mut removed = 0;
        for row in self.answered(left)? {
            if self.unchanged_for(&row.name, row.revision) >= self.patience
                && self.delete_abandoned(&row.name, row.revision, true).await?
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

    async fn insert(
        &self,
        db: &impl ConnectionTrait,
        name: &str,
        value: &str,
        revision: i64,
        fence: Option<&str>,
    ) -> Result<(), DbErr> {
        use leases::Column::{
            CreatedAt, ExpiresAt, Fence, Member, Name, Revision, UpdatedAt, Value,
        };
        let mut row = Query::insert();
        row.into_table(leases::Entity)
            .columns([
                Name, Value, Fence, Member, Revision, ExpiresAt, CreatedAt, UpdatedAt,
            ])
            .values_panic([
                Expr::value(name),
                Expr::value(value),
                Expr::value(fence.unwrap_or_default()),
                Expr::value(if fence.is_some() {
                    ""
                } else {
                    self.member.as_str()
                }),
                Expr::value(revision),
                if fence.is_some() {
                    Expr::value(RECORD_EXPIRY)
                } else {
                    self.until()
                },
                self.now(),
                self.now(),
            ])
            .on_conflict(OnConflict::column(Name).do_nothing_on([Name]).to_owned());
        db.execute(&row).await.map(|_| ())
    }

    async fn replace(
        &self,
        name: &str,
        value: &str,
        old: i64,
        new: i64,
        takeover: bool,
    ) -> Result<Option<i64>, DbErr> {
        let statement = leases::Entity::update_many()
            .col_expr(leases::Column::Value, Expr::value(value))
            .col_expr(leases::Column::Member, Expr::value(self.member.as_str()))
            .col_expr(leases::Column::Revision, Expr::value(new))
            .col_expr(leases::Column::ExpiresAt, self.until())
            .col_expr(leases::Column::UpdatedAt, self.now())
            .filter(leases::Column::Name.eq(name))
            .filter(leases::Column::Member.ne(""))
            .filter(leases::Column::Revision.eq(old));
        let result = if takeover && self.route.is_some() {
            let tx = self.answered(self.db.begin().await)?;
            if !self.has_watched_abandoned(name, old) {
                return Ok(None);
            }
            let done = self.answered(statement.exec(&tx).await)?;
            tx.commit().await.map(|()| done)
        } else {
            retry(|| statement.clone().exec(&self.db)).await
        };
        match result {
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
        if self.needs_durable_readback() {
            return match self.confirm_revision(name, revision).await {
                Ok(true) => Ok(Some(revision)),
                _ => Err(error),
            };
        }
        match self.revision_of(&self.db, name).await {
            Ok(Some((held, _))) if held == revision => Ok(Some(revision)),
            // Looking it up has noticed if the database is away.
            _ => Err(error),
        }
    }

    pub(super) async fn confirm_revision(&self, name: &str, revision: i64) -> Result<bool, DbErr> {
        // A matching row may still be waiting for synchronous commit. A write
        // after it on this history proves that the same revision is durable.
        let done = leases::Entity::update_many()
            .col_expr(leases::Column::UpdatedAt, self.now())
            .filter(leases::Column::Name.eq(name))
            .filter(leases::Column::Revision.eq(revision))
            .exec(&self.db)
            .await;
        Ok(self.answered(done)?.rows_affected == 1)
    }

    pub(super) fn needs_durable_readback(&self) -> bool {
        self.route()
            .is_some_and(DatabaseRoute::protected_or_unavailable)
    }

    async fn revision_of(
        &self,
        db: &impl ConnectionTrait,
        name: &str,
    ) -> Result<Option<(i64, bool)>, DbErr> {
        let row = leases::Entity::find_by_id(name)
            .select_only()
            .columns([leases::Column::Revision, leases::Column::Member])
            .into_tuple::<(i64, String)>()
            .one(db)
            .await;
        Ok(self
            .answered(row)?
            .map(|(revision, member)| (revision, member.is_empty())))
    }

    /// How long this server has known the lease with this very revision.
    fn unchanged_for(&self, name: &str, revision: i64) -> Duration {
        let reopened = match self.route() {
            Some(route) => match route.opened_at() {
                Some(started) => Some(started),
                None => return Duration::ZERO,
            },
            None => None,
        };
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
        if seen.revision != revision || reopened.is_some_and(|started| seen.since < started) {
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
pub(super) fn new_revision() -> i64 {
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
pub(super) mod tests;
