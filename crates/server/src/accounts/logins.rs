//! Sign-in history: every success, and every failure against an account that
//! exists. An attempt on an unknown email belongs to nobody and is not kept.
use super::{auth::Account, platform::Admin};
use crate::{
    db,
    entities::{login_records as records, users},
    error::{Json, Result},
    geoip,
    resources::resource::{self, ListQuery, Spec},
    snowflake::Id,
    state::AppState,
};
use axum::extract::{Query, State};
use sea_orm::{
    ColumnTrait, Condition, EntityTrait, PaginatorTrait, QueryFilter, QuerySelect, Set,
    sea_query::{Expr, ExprTrait, Func},
};
use serde_json::{Value, json};
use std::collections::HashMap;

/// Failures kept per account and hour, so guessing cannot fill the database.
const FAILURES_PER_HOUR: u64 = 100;

pub(crate) struct Attempt<'a> {
    pub user_id: i64,
    /// `password`, `otp`, `recovery`, `register` or `setup`.
    pub method: &'static str,
    pub ip: &'a str,
    pub user_agent: &'a str,
}

/// Call these once the sign-in itself is committed: history that cannot be
/// written must neither refuse a sign-in nor undo the counting of failures.
pub(crate) async fn succeeded(s: &AppState, attempt: Attempt<'_>) {
    note(insert(s, attempt, "success", "").await);
}

/// `reason` is `password`, `code` or `disabled`.
pub(crate) async fn failed(s: &AppState, attempt: Attempt<'_>, reason: &'static str) {
    note(insert_failure(s, attempt, reason).await);
}

fn note(result: Result<()>) {
    if let Err(error) = result {
        tracing::warn!(%error, "sign-in was not added to the history");
    }
}

async fn insert_failure(s: &AppState, attempt: Attempt<'_>, reason: &str) -> Result<()> {
    let recent = records::Entity::find()
        .filter(records::Column::UserId.eq(attempt.user_id))
        .filter(records::Column::CreatedAt.gt(db::now() - 3_600_000))
        .filter(records::Column::Result.eq("failed"))
        .count(&s.db)
        .await?;
    if recent >= FAILURES_PER_HOUR {
        return Ok(());
    }
    insert(s, attempt, "failed", reason).await
}

async fn insert(s: &AppState, attempt: Attempt<'_>, result: &str, reason: &str) -> Result<()> {
    // The place is kept as it was: addresses move to other places over time.
    let place = s.geoip.locate_text(attempt.ip).unwrap_or_default();
    records::Entity::insert(records::ActiveModel {
        id: Set(s.next_id()?.into()),
        user_id: Set(attempt.user_id),
        result: Set(result.into()),
        method: Set(attempt.method.into()),
        reason: Set(reason.into()),
        ip: Set(attempt.ip.chars().take(64).collect()),
        user_agent: Set(attempt.user_agent.chars().take(255).collect()),
        country: Set(place.country),
        region: Set(place.region),
        city: Set(place.city),
        created_at: Set(db::now()),
    })
    .exec(&s.db)
    .await?;
    Ok(())
}

fn view(s: &AppState, row: records::Model) -> Value {
    // Recorded before a database was there: look it up now.
    let location = if row.country.is_empty() {
        s.geoip.locate_text(&row.ip)
    } else {
        Some(geoip::Location {
            country: row.country,
            region: row.region,
            city: row.city,
        })
    };
    json!({
        "id": Id::from(row.id),
        "user_id": Id::from(row.user_id),
        "result": row.result,
        "method": row.method,
        "reason": row.reason,
        "ip": row.ip,
        "user_agent": row.user_agent,
        "location": location,
        "created_at": row.created_at,
    })
}

const SPEC: Spec = Spec {
    search: &[],
    filters: &["result"],
    sortable: &["created_at"],
    default_sort: "-created_at",
};
/// The signed-in user's own history.
pub async fn list(
    State(s): State<AppState>,
    account: Account,
    Query(raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let query = ListQuery::parse(&SPEC, &raw)?;
    let own = Condition::all().add(records::Column::UserId.eq(i64::from(account.user.id)));
    let (rows, total) = resource::list_with::<records::Entity, records::Model>(
        &s.db,
        &SPEC,
        records::Entity::find(),
        own,
        &query,
    )
    .await?;
    let items: Vec<Value> = rows.into_iter().map(|row| view(&s, row)).collect();
    Ok(Json(json!({
        "items": items,
        "total": total,
        "page": query.page,
        "page_size": query.page_size,
        "location_sources": s.geoip.sources(),
    })))
}

const PLATFORM_SPEC: Spec = Spec {
    search: &[],
    filters: &["result", "user_id"],
    sortable: &["created_at"],
    default_sort: "-created_at",
};
/// Everyone's history, or one user's with `user_id`; `q` matches the user's
/// name or email and the address.
pub async fn list_platform(
    State(s): State<AppState>,
    admin: Admin,
    Query(mut raw): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let text = raw.remove("q").unwrap_or_default().trim().to_lowercase();
    let query = ListQuery::parse(&PLATFORM_SPEC, &raw)?;
    let mut select = records::Entity::find();
    if !text.is_empty() {
        let like = format!("%{text}%");
        let mut people = users::Entity::find()
            .select_only()
            .column(users::Column::Id);
        people = people.filter(
            Condition::any()
                .add(Expr::expr(Func::lower(Expr::col(users::Column::Name))).like(like.clone()))
                .add(Expr::expr(Func::lower(Expr::col(users::Column::Email))).like(like.clone())),
        );
        select =
            select.filter(Condition::any().add(records::Column::Ip.like(like)).add(
                records::Column::UserId.in_subquery(QuerySelect::query(&mut people).to_owned()),
            ));
    }
    let (rows, total) = resource::global_list::<records::Entity, records::Model>(
        &s.db,
        &admin,
        &PLATFORM_SPEC,
        select,
        &query,
    )
    .await?;
    let names: HashMap<i64, (String, String)> = users::Entity::find()
        .select_only()
        .columns([users::Column::Id, users::Column::Name, users::Column::Email])
        .filter(users::Column::Id.is_in(rows.iter().map(|row| row.user_id)))
        .into_tuple::<(i64, String, String)>()
        .all(&s.db)
        .await?
        .into_iter()
        .map(|(id, name, email)| (id, (name, email)))
        .collect();
    let items: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            let user = names.get(&row.user_id);
            let mut item = view(&s, row);
            item["user_name"] = json!(user.map(|user| &user.0));
            item["user_email"] = json!(user.map(|user| &user.1));
            item
        })
        .collect();
    Ok(Json(json!({
        "items": items,
        "total": total,
        "page": query.page,
        "page_size": query.page_size,
        "location_sources": s.geoip.sources(),
    })))
}

/// Removes history older than the platform keeps.
pub(crate) async fn prune(s: &AppState) -> Result<()> {
    let config = geoip::Configuration::load(s, &s.db).await?;
    records::Entity::delete_many()
        .filter(records::Column::CreatedAt.lt(geoip::history_start(&config)))
        .exec(&s.db)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests;
