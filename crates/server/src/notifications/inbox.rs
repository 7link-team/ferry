use super::{
    access,
    devices::positive,
    preferences::Personal,
    settings::{database, invalid, present},
};
use crate::{
    entities::{notification_recipients as mail, notification_requests as parent},
    error::{ApiError, Json, Path, Query, Result},
    i18n,
    resources::resource::{self, ListQuery, Spec},
    state::AppState,
};
use axum::{extract::State, http::StatusCode};
use sea_orm::{
    ColumnTrait, DatabaseTransaction, EntityTrait, QueryFilter, QueryOrder, sea_query::Expr,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[tokio::test]
#[ignore = "requires NOTIFICATION_INBOX_TEST_URL pointing to a dedicated empty PostgreSQL database"]
async fn inbox_write_sees_workspace_commit_after_its_first_snapshot() {
    use crate::accounts::workspace_admin::lock_workspace;
    use sea_orm::{ConnectionTrait, Database, DbBackend, TransactionTrait};
    let db = Database::connect(
        std::env::var("NOTIFICATION_INBOX_TEST_URL").expect("dedicated PostgreSQL database"),
    )
    .await
    .expect("test database");
    assert_eq!(db.get_database_backend(), DbBackend::Postgres);
    db.execute_unprepared("CREATE TABLE workspaces(id bigint primary key,slug text,name text,avatar text,timezone text,owner_id bigint,join_code text,pipeline_run_number bigint,workflow_execution_number bigint,created_at bigint,updated_at bigint)").await.unwrap();
    db.execute_unprepared("INSERT INTO workspaces VALUES(1,'w','w',NULL,NULL,1,'join',0,0,1,1)")
        .await
        .unwrap();
    let publisher = db.begin().await.unwrap();
    lock_workspace(&publisher, 1.into()).await.unwrap();
    publisher
        .execute_unprepared("UPDATE workspaces SET pipeline_run_number=1 WHERE id=1")
        .await
        .unwrap();
    let writer = begin_write(&db).await.unwrap();
    // Establish the same pre-commit snapshot as a queued UPDATE without a timing race.
    assert_eq!(
        crate::entities::workspaces::Entity::find_by_id(1)
            .one(&writer)
            .await
            .unwrap()
            .unwrap()
            .pipeline_run_number,
        0
    );
    publisher.commit().await.unwrap();
    assert_eq!(
        lock_workspace(&writer, 1.into())
            .await
            .unwrap()
            .pipeline_run_number,
        1
    );
    writer.commit().await.unwrap();
}

#[tokio::test]
async fn visible_ids_above_bind_limit_keep_exact_membership() {
    use sea_orm::{ConnectionTrait, Database, PaginatorTrait, QuerySelect};
    let db = Database::connect("sqlite::memory:").await.unwrap();
    db.execute_unprepared("CREATE TABLE notification_requests(id INTEGER PRIMARY KEY); INSERT INTO notification_requests VALUES(1),(65537),(65538)").await.unwrap();
    let count = parent::Entity::find()
        .select_only()
        .column(parent::Column::Id)
        .filter(visible_ids(
            Expr::col(parent::Column::Id),
            (1i64..=65537).collect::<Vec<_>>().into_iter(),
        ))
        .count(&db)
        .await
        .unwrap();
    assert_eq!(count, 2);
}

#[test]
fn read_set_is_explicit_and_bounded_before_dedup() {
    let parse = |v: Value| {
        serde_json::from_value::<Read>(v)
            .ok()
            .and_then(|r| r.selection().ok())
    };
    assert_eq!(
        parse(json!({"ids":["2","2"]})),
        Some(Some(BTreeSet::from([2])))
    );
    assert_eq!(parse(json!({"all":true})), Some(None));
    for bad in [
        json!({}),
        json!({"all":false}),
        json!({"all":true,"ids":["1"]}),
        json!({"ids":[]}),
        json!({"ids":vec!["1";101]}),
        json!({"ids":[2]}),
        json!({"ids":["-2"]}),
        json!({"ids":null,"all":true}),
    ] {
        assert!(parse(bad).is_none())
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Read {
    #[serde(default, deserialize_with = "present")]
    ids: Option<Vec<String>>,
    #[serde(default, deserialize_with = "present")]
    all: Option<bool>,
}
impl Read {
    fn selection(self) -> Result<Option<BTreeSet<i64>>> {
        match (self.ids, self.all) {
            (Some(v), None) if (1..=100).contains(&v.len()) => v
                .iter()
                .map(|id| positive(id))
                .collect::<Result<_>>()
                .map(Some),
            (None, Some(true)) => Ok(None),
            _ => Err(invalid()),
        }
    }
}

// Keep one global count and sort. Only database-sourced numeric primary keys
// can become SQL constants when the visible set exceeds the bind budget.
pub(super) fn visible_ids(column: Expr, ids: impl ExactSizeIterator<Item = i64>) -> Expr {
    use sea_orm::sea_query::ExprTrait;
    if ids.len() <= super::ID_BATCH {
        column.is_in(ids)
    } else {
        column.is_in(ids.map(|id| Expr::Constant(id.into())))
    }
}

pub(super) const SPEC: Spec = Spec {
    search: &[],
    filters: &[],
    sortable: &["created_at", "id"],
    default_sort: "-created_at",
};
pub(super) fn pagination(raw: HashMap<String, String>) -> Result<ListQuery> {
    if raw
        .keys()
        .any(|k| !matches!(k.as_str(), "page" | "page_size" | "sort"))
    {
        return Err(invalid());
    }
    let q = ListQuery::parse(&SPEC, &raw).map_err(|_| invalid())?;
    if (q.page - 1)
        .checked_mul(q.page_size)
        .is_none_or(|v| v > i64::MAX as u64)
    {
        return Err(invalid());
    }
    Ok(q)
}
fn owned(p: &Personal) -> sea_orm::Condition {
    sea_orm::Condition::all()
        .add(mail::Column::WorkspaceId.eq(p.workspace()))
        .add(mail::Column::UserId.eq(p.user()))
        .add(mail::Column::MemberId.eq(p.member))
        .add(mail::Column::DeletedAt.is_null())
}
struct Item {
    kind: String,
    created_at: i64,
    read_at: Option<i64>,
    target: Value,
}
impl Item {
    fn json(&self, id: i64) -> Value {
        let key = if self.kind.starts_with("alert_") {
            "notification"
        } else {
            "push"
        };
        let title = i18n::render(
            i18n::current_locale(),
            &i18n::Message::new(format!("{key}.{}", self.kind)),
        );
        json!({"id":id.to_string(),"kind":self.kind,"created_at":self.created_at,"read_at":self.read_at,"title":title,"body":i18n::message("push.notice"),"target":self.target})
    }
}

async fn visible(
    tx: &DatabaseTransaction,
    p: &Personal,
    id: Option<i64>,
    unread: Option<bool>,
    bit: Option<i32>,
) -> Result<BTreeMap<i64, Item>> {
    let mut rows = mail::Entity::find().filter(owned(p));
    if let Some(id) = id {
        rows = rows.filter(mail::Column::NotificationId.eq(id))
    }
    if let Some(flag) = unread {
        rows = rows.filter(if flag {
            mail::Column::ReadAt.is_null()
        } else {
            mail::Column::ReadAt.is_not_null()
        })
    }
    let mut result = BTreeMap::new();
    for r in rows
        .order_by_asc(mail::Column::NotificationId)
        .all(tx)
        .await
        .map_err(database)?
    {
        let Some(n) = parent::Entity::find_by_id(r.notification_id)
            .filter(parent::Column::WorkspaceId.eq(p.workspace()))
            .one(tx)
            .await
            .map_err(database)?
        else {
            continue;
        };
        if bit.is_some() && bit != super::kind_bit(&n.kind) {
            continue;
        }
        let target = match access::target(tx, &p.scope, &n).await {
            Ok(v) => v,
            Err(e) if e.0.is_client_error() => continue,
            Err(e) => return Err(e),
        };
        result.insert(
            n.id,
            Item {
                kind: n.kind,
                created_at: n.created_at,
                read_at: r.read_at,
                target,
            },
        );
    }
    Ok(result)
}

pub(crate) async fn list(
    State(s): State<AppState>,
    mut p: Personal,
    Query(mut raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let unread = raw
        .remove("unread")
        .map(|v| v.parse::<bool>().map_err(|_| invalid()))
        .transpose()?;
    let bit = raw
        .remove("category")
        .map(|c| super::category_bit(&c).ok_or_else(invalid))
        .transpose()?;
    let q = pagination(raw)?;
    let tx = p.snapshot(&s).await?;
    let visible = visible(&tx, &p, None, unread, bit).await?;
    let select = parent::Entity::find().filter(visible_ids(
        Expr::col(parent::Column::Id),
        visible.keys().copied(),
    ));
    let (page, total) =
        resource::list::<_, parent::Model>(&tx, &SPEC, select, &p.scope.workspace_id, &q).await?;
    let items = page
        .iter()
        .map(|n| visible[&n.id].json(n.id))
        .collect::<Vec<_>>();
    tx.commit().await?;
    Ok(Json(
        json!({"items":items,"total":total,"page":q.page,"page_size":q.page_size}),
    ))
}
pub(crate) async fn detail(
    State(s): State<AppState>,
    mut p: Personal,
    Path((_, id)): Path<(String, String)>,
) -> Result<Json<Value>> {
    let id = positive(&id)?;
    let tx = p.snapshot(&s).await?;
    let item = visible(&tx, &p, Some(id), None, None)
        .await?
        .remove(&id)
        .ok_or_else(ApiError::missing)?;
    tx.commit().await?;
    Ok(Json(item.json(id)))
}
pub(crate) async fn count(State(s): State<AppState>, mut p: Personal) -> Result<Json<Value>> {
    let tx = p.snapshot(&s).await?;
    let unread = visible(&tx, &p, None, Some(true), None).await?.len();
    tx.commit().await?;
    Ok(Json(json!({"unread":unread})))
}
// PostgreSQL REPEATABLE READ can abort on the workspace lock itself if
// a publisher commits while we wait. Only freeze the visible IDs after lock().
async fn begin_write(db: &sea_orm::DatabaseConnection) -> Result<DatabaseTransaction> {
    use sea_orm::{ConnectionTrait, DbBackend, IsolationLevel, TransactionTrait};
    if db.get_database_backend() == DbBackend::Postgres {
        db.begin_with_config(Some(IsolationLevel::ReadCommitted), None)
            .await
            .map_err(database)
    } else {
        crate::definitions::access::snapshot(db).await
    }
}

pub(crate) async fn reads(
    State(s): State<AppState>,
    mut p: Personal,
    super::Sensitive(input): super::Sensitive<Read>,
) -> Result<Json<Value>> {
    let ids = input.selection()?;
    let tx = begin_write(&s.db).await?;
    p.lock(&tx).await?;
    let snapshot = visible(&tx, &p, None, Some(true), None).await?;
    let now = super::outbox::now(&tx).await?;
    let mut updated = 0;
    for id in snapshot
        .keys()
        .copied()
        .filter(|id| ids.as_ref().is_none_or(|set| set.contains(id)))
    {
        let result = mail::Entity::update_many()
            .filter(owned(&p))
            .filter(mail::Column::NotificationId.eq(id))
            .filter(mail::Column::ReadAt.is_null())
            .col_expr(mail::Column::ReadAt, Expr::value(now))
            .col_expr(mail::Column::ReadBy, Expr::value(p.user()))
            .exec(&tx)
            .await
            .map_err(database)?;
        if result.rows_affected == 1 {
            updated += 1;
            p.activity(
                &s,
                &tx,
                "update",
                "notification-inbox",
                id,
                json!({"fields":["read_at"]}),
            )
            .await?;
        }
    }
    // The cleanup may have removed messages meanwhile, so count what is left.
    let unread = visible(&tx, &p, None, Some(true), None).await?.len();
    tx.commit().await?;
    Ok(Json(json!({"updated":updated,"unread":unread})))
}
pub(crate) async fn delete(
    State(s): State<AppState>,
    mut p: Personal,
    Path((_, id)): Path<(String, String)>,
) -> Result<StatusCode> {
    let id = positive(&id)?;
    let tx = begin_write(&s.db).await?;
    p.lock(&tx).await?;
    if visible(&tx, &p, Some(id), None, None)
        .await?
        .contains_key(&id)
    {
        let now = super::outbox::now(&tx).await?;
        let result = mail::Entity::update_many()
            .filter(owned(&p))
            .filter(mail::Column::NotificationId.eq(id))
            .col_expr(mail::Column::DeletedAt, Expr::value(now))
            .col_expr(mail::Column::DeletedBy, Expr::value(p.user()))
            .exec(&tx)
            .await
            .map_err(database)?;
        if result.rows_affected == 1 {
            p.activity(
                &s,
                &tx,
                "delete",
                "notification-inbox",
                id,
                json!({"fields":["deleted_at"]}),
            )
            .await?
        }
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
