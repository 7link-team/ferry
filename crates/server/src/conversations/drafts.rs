//! Personal composer state. No draft body goes through the conversation event stream.
use super::*;
use crate::entities::ai_chat_drafts as rows;
use sea_orm::{
    ActiveValue::Set,
    DatabaseTransaction, TransactionTrait,
    sea_query::{Expr, ExprTrait},
};

const EMPTY: &str = "{}";
const DAY: i64 = 86_400_000;

fn database_error(_: sea_orm::DbErr) -> ApiError {
    error(StatusCode::INTERNAL_SERVER_ERROR, "error.database")
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Body {
    prompt: String,
    attachments: Vec<Attachment>,
    targets: Vec<Id>,
    mentions: Vec<Id>,
    reply_to: Option<Id>,
}

impl Body {
    fn empty(&self) -> bool {
        self.prompt.is_empty()
            && self.attachments.is_empty()
            && self.targets.is_empty()
            && self.mentions.is_empty()
            && self.reply_to.is_none()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Save {
    version: i64,
    body: Body,
}

async fn own_scope(
    conn: &impl ConnectionTrait,
    scope: &Scope,
    id: Id,
) -> Result<(Scope, conversations::Model)> {
    if crate::platform_tools::current_agent().is_some() {
        return Err(ApiError::missing());
    }
    scope.require("conversations.read")?;
    let current = Scope::for_actor_in(conn, scope.workspace_id, scope.user.id).await?;
    let c = find(conn, &current, id).await?;
    Ok((current, c))
}

pub(super) async fn version(conn: &impl ConnectionTrait, id: Id, user: Id) -> Result<i64> {
    Ok(rows::Entity::find_by_id((i64::from(id), i64::from(user)))
        .select_only()
        .column(rows::Column::Version)
        .into_tuple::<i64>()
        .one(conn)
        .await
        .map_err(database_error)?
        .unwrap_or(0))
}

pub(super) async fn read(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
) -> Result<impl axum::response::IntoResponse> {
    // One consistent view; reading never waits for the writers of the workspace.
    let tx = s.db.begin().await.map_err(database_error)?;
    let (scope, c) = own_scope(&tx, &scope, id).await?;
    let row = rows::Entity::find_by_id((i64::from(id), i64::from(scope.user.id)))
        .one(&tx)
        .await
        .map_err(database_error)?;
    let (version, mut body) = match row {
        Some(row) => (
            row.version,
            serde_json::from_str::<Body>(&row.body).map_err(|_| invalid())?,
        ),
        None => (0, Body::default()),
    };
    let mut removed = false;
    let mut files = Vec::new();
    for file in std::mem::take(&mut body.attachments) {
        match files::validate_refs(&tx, &scope, id, std::slice::from_ref(&file)).await {
            Ok(()) => files.push(file),
            Err(cause) if cause.0 == StatusCode::NOT_FOUND => removed = true,
            Err(cause) => return Err(cause),
        }
    }
    body.attachments = files;
    for target in std::mem::take(&mut body.targets) {
        match room_agents::resolve(&tx, id, &[target], &[]).await {
            Ok(_) => body.targets.push(target),
            Err(cause) if cause.0 == StatusCode::NOT_FOUND => removed = true,
            Err(cause) => return Err(cause),
        }
    }
    for user in std::mem::take(&mut body.mentions) {
        match groups::validate_mentions(&tx, &c, &[user]).await {
            Ok(()) => body.mentions.push(user),
            Err(cause) if cause.0 == StatusCode::NOT_FOUND => removed = true,
            Err(cause) => return Err(cause),
        }
    }
    if let Err(cause) = interactions::parent(&tx, id, body.reply_to).await {
        if !matches!(cause.0, StatusCode::NOT_FOUND | StatusCode::CONFLICT) {
            return Err(cause);
        }
        body.reply_to = None;
        removed = true;
    }
    tx.commit().await.map_err(database_error)?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "version":version, "body":body, "removed":removed
        })),
    ))
}

pub(super) async fn save(
    State(s): State<AppState>,
    scope: Scope,
    Path((_, id)): Path<(String, Id)>,
    Json(input): Json<Save>,
) -> Result<Json<Value>> {
    if input.version < 0
        || input.body.prompt.contains('\0')
        || input
            .body
            .attachments
            .iter()
            .any(|file| file.file_id.is_none() || !file.text.is_empty())
    {
        return Err(invalid());
    }
    let body = if input.body.empty() {
        EMPTY.to_owned()
    } else {
        serde_json::to_string(&input.body).map_err(|_| invalid())?
    };
    if body.len() > 256 * 1024 {
        return Err(bad("conversations.draftTooLarge"));
    }
    let tx = crate::variables::transaction(&s, scope.workspace_id).await?;
    let (scope, c) = own_scope(&tx, &scope, id).await?;
    let current = version(&tx, id, scope.user.id).await?;
    if current != input.version {
        return Err(conflict());
    }
    files::validate_refs(&tx, &scope, id, &input.body.attachments)
        .await
        .map_err(|_| invalid())?;
    interactions::parent(&tx, id, input.body.reply_to)
        .await
        .map_err(|_| invalid())?;
    if !input.body.targets.is_empty() {
        room_agents::resolve(&tx, id, &input.body.targets, &[])
            .await
            .map_err(|_| invalid())?;
    }
    if !input.body.mentions.is_empty() {
        groups::validate_mentions(&tx, &c, &input.body.mentions)
            .await
            .map_err(|_| invalid())?;
    }
    let next = current.checked_add(1).ok_or_else(invalid)?;
    if current == 0 {
        insert(&tx, &scope, id, body).await?;
    } else if update(&tx, id, scope.user.id, current, next, body).await? == 0 {
        return Err(conflict());
    }
    tx.commit().await.map_err(database_error)?;
    s.wake_conversation(id.into(), WakeKind::State).await;
    Ok(Json(json!({"version":next})))
}

async fn insert(tx: &DatabaseTransaction, scope: &Scope, id: Id, body: String) -> Result<()> {
    let now = db::now();
    rows::Entity::insert(
        rows::Model {
            conversation_id: id.into(),
            user_id: scope.user.id.into(),
            workspace_id: scope.workspace_id.into(),
            body,
            version: 1,
            created_at: now,
            updated_at: now,
            created_by: scope.user.id.into(),
            updated_by: scope.user.id.into(),
        }
        .into_active_model(),
    )
    .exec(tx)
    .await
    .map_err(database_error)?;
    Ok(())
}

async fn update(
    tx: &DatabaseTransaction,
    id: Id,
    user: Id,
    current: i64,
    next: i64,
    body: String,
) -> Result<u64> {
    Ok(rows::Entity::update_many()
        .set(rows::ActiveModel {
            body: Set(body),
            version: Set(next),
            updated_at: Set(db::now()),
            updated_by: Set(user.into()),
            ..Default::default()
        })
        .filter(rows::Column::ConversationId.eq(id))
        .filter(rows::Column::UserId.eq(user))
        .filter(rows::Column::Version.eq(current))
        .exec(tx)
        .await
        .map_err(database_error)?
        .rows_affected)
}

pub(super) async fn clear(
    tx: &DatabaseTransaction,
    scope: &Scope,
    id: Id,
    sent_version: Option<i64>,
) -> Result<Option<i64>> {
    let Some(current) = sent_version.filter(|version| *version >= 0) else {
        return Ok(None);
    };
    if crate::platform_tools::current_agent().is_some() {
        return Ok(None);
    }
    own_scope(tx, scope, id).await?;
    if current == 0 {
        if version(tx, id, scope.user.id).await? != 0 {
            return Ok(None);
        }
        insert(tx, scope, id, EMPTY.into()).await?;
        return Ok(Some(1));
    }
    let next = current.checked_add(1).ok_or_else(invalid)?;
    Ok((update(tx, id, scope.user.id, current, next, EMPTY.into()).await? > 0).then_some(next))
}

/// The answer to an accepted message; it names the draft only when one was cleared.
pub(super) fn accepted(message: Id, cleared: Option<i64>) -> Value {
    let mut answer = json!({ "id": message });
    if let Some(version) = cleared {
        answer["draft_version"] = json!(version);
    }
    answer
}

pub(super) async fn sweep(conn: &impl ConnectionTrait, now: i64) -> Result<()> {
    rows::Entity::delete_many()
        .filter(
            Expr::col(rows::Column::UpdatedAt)
                .lt(now - 90 * DAY)
                .or(Expr::col(rows::Column::UpdatedAt)
                    .lt(now - 7 * DAY)
                    .and(Expr::col(rows::Column::Body).eq(EMPTY))),
        )
        .exec(conn)
        .await
        .map_err(database_error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::tests::admin;
    use axum::response::IntoResponse;

    fn payload<T: serde::de::DeserializeOwned>(data: Value) -> Json<T> {
        Json(serde_json::from_value(data).unwrap())
    }

    fn path(id: Id) -> Path<(String, Id)> {
        Path(("1".into(), id))
    }

    async fn put(s: &AppState, scope: Scope, id: Id, version: i64, text: &str) -> Result<Value> {
        let Json(value) = save(
            State(s.clone()),
            scope,
            path(id),
            payload(json!({"version":version,"body":{"prompt":text}})),
        )
        .await?;
        Ok(value)
    }

    async fn get(s: &AppState, scope: Scope, id: Id) -> Result<Value> {
        let response = read(State(s.clone()), scope, path(id))
            .await?
            .into_response();
        assert_eq!(response.headers()["cache-control"], "no-store");
        let body = axum::body::to_bytes(response.into_body(), 512 * 1024)
            .await
            .unwrap();
        Ok(serde_json::from_slice(&body).unwrap())
    }

    #[tokio::test]
    async fn p4_two_devices_and_two_tabs_compare_versions_and_late_saves_cannot_revive_a_tombstone()
    {
        let (_dir, s, id) = super::super::tests::seeded().await;
        let [device, second_device, tab, second_tab] = std::array::from_fn(|_| admin(1));
        let mut wakes = s.subscribe_conversation(id.into());
        for viewer in [&device, &second_device, &tab, &second_tab] {
            assert_eq!(get(&s, viewer.clone(), id).await.unwrap()["version"], 0);
        }
        assert_eq!(put(&s, device, id, 0, "saved").await.unwrap()["version"], 1);
        assert_eq!(
            get(&s, second_device.clone(), id).await.unwrap()["body"]["prompt"],
            "saved"
        );
        assert_eq!(
            put(&s, tab, id, 0, "offline").await.unwrap_err().0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            put(&s, second_device, id, 1, "").await.unwrap()["version"],
            2
        );
        assert_eq!(
            put(&s, second_tab.clone(), id, 1, "late")
                .await
                .unwrap_err()
                .0,
            StatusCode::CONFLICT
        );
        let current = get(&s, second_tab, id).await.unwrap();
        assert_eq!(current["version"], 2);
        assert_eq!(current["body"]["prompt"], "");
        super::super::tests::assert_wakes(&mut wakes, 2);
    }

    #[tokio::test]
    async fn p4_private_access_revocation_and_conversation_deletion() {
        let (_dir, s, id) = super::super::tests::seeded().await;
        put(&s, admin(1), id, 0, "private").await.unwrap();
        let mut other = admin(1);
        other.user.id = 2.into();
        crate::entities::users::Entity::update_many()
            .col_expr(crate::entities::users::Column::IsSuperadmin, Expr::value(1))
            .filter(crate::entities::users::Column::Id.eq(2))
            .exec(&s.db)
            .await
            .unwrap();
        assert_eq!(
            get(&s, other, id).await.unwrap_err().0,
            StatusCode::NOT_FOUND
        );
        super::super::remove(State(s.clone()), admin(1), path(id))
            .await
            .unwrap();
        assert_eq!(rows::Entity::find().count(&s.db).await.unwrap(), 0);
        assert_eq!(
            put(&s, admin(1), id, 1, "late").await.unwrap_err().0,
            StatusCode::NOT_FOUND
        );

        let (_dir, s, id, owner, member) = super::super::tests::sponsored_room().await;
        put(&s, member.clone(), id, 0, "member only").await.unwrap();
        assert_eq!(get(&s, owner, id).await.unwrap()["body"]["prompt"], "");
        use crate::entities::ai_chat_members as members;
        members::Entity::delete_many()
            .filter(members::Column::ConversationId.eq(id))
            .filter(members::Column::UserId.eq(member.user.id))
            .exec(&s.db)
            .await
            .unwrap();
        assert_eq!(
            get(&s, member.clone(), id).await.unwrap_err().0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            put(&s, member, id, 1, "offline").await.unwrap_err().0,
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn p4_retention_deactivation_and_hard_user_deletion() {
        let (_dir, s, id, owner, member) = super::super::tests::sponsored_room().await;
        put(&s, owner.clone(), id, 0, "").await.unwrap();
        put(&s, member.clone(), id, 0, "longer retention")
            .await
            .unwrap();
        let now = db::now();
        sweep(&s.db, now + 6 * DAY).await.unwrap();
        assert_eq!(version(&s.db, id, owner.user.id).await.unwrap(), 1);
        sweep(&s.db, now + 8 * DAY).await.unwrap();
        assert_eq!(version(&s.db, id, owner.user.id).await.unwrap(), 0);
        assert_eq!(version(&s.db, id, member.user.id).await.unwrap(), 1);
        assert_eq!(put(&s, owner, id, 0, "new").await.unwrap()["version"], 1);
        sweep(&s.db, now + 91 * DAY).await.unwrap();
        assert_eq!(version(&s.db, id, member.user.id).await.unwrap(), 0);
        put(&s, member.clone(), id, 0, "delete with user")
            .await
            .unwrap();
        use crate::entities::users;
        users::Entity::update_many()
            .col_expr(users::Column::Active, Expr::value(0))
            .filter(users::Column::Id.eq(member.user.id))
            .exec(&s.db)
            .await
            .unwrap();
        assert_eq!(
            get(&s, member.clone(), id).await.unwrap_err().0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(version(&s.db, id, member.user.id).await.unwrap(), 1);
        use crate::entities::{ai_chat_members, workspace_members};
        ai_chat_members::Entity::delete_many()
            .filter(ai_chat_members::Column::UserId.eq(member.user.id))
            .exec(&s.db)
            .await
            .unwrap();
        workspace_members::Entity::delete_many()
            .filter(workspace_members::Column::UserId.eq(member.user.id))
            .exec(&s.db)
            .await
            .unwrap();
        users::Entity::delete_by_id(i64::from(member.user.id))
            .exec(&s.db)
            .await
            .unwrap();
        assert_eq!(version(&s.db, id, member.user.id).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn p4_save_rejects_inline_missing_and_oversized_contents() {
        let (_dir, s, id) = super::super::tests::seeded().await;
        for body in [
            json!({"attachments":[{"name":"inline","text":"private file"}]}),
            json!({"attachments":[{"name":"missing","file_id":"999"}]}),
            json!({"prompt":"x".repeat(256 * 1024)}),
        ] {
            let result = save(
                State(s.clone()),
                admin(1),
                path(id),
                payload(json!({"version":0,"body":body})),
            )
            .await;
            assert_eq!(result.unwrap_err().0, StatusCode::BAD_REQUEST);
        }
        assert_eq!(rows::Entity::find().count(&s.db).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn p4_message_and_repeated_send_preserve_new_versions() {
        let (_dir, s, id) = super::super::tests::seeded().await;
        let (_, Json(receipt)) = send_human(
            State(s.clone()),
            admin(1),
            path(id),
            payload(
                json!({"prompt":"send before save","client_id":"first send","draft_version":0}),
            ),
        )
        .await
        .unwrap();
        assert_eq!(receipt["draft_version"], 1);
        assert_eq!(
            put(&s, admin(1), id, 0, "late first save")
                .await
                .unwrap_err()
                .0,
            StatusCode::CONFLICT
        );

        let (_dir, s, id) = super::super::tests::seeded().await;
        let request = |key: &str, version: i64| {
            send_human(
                State(s.clone()),
                admin(1),
                path(id),
                payload(json!({"prompt":"send","client_id":key,"draft_version":version})),
            )
        };
        put(&s, admin(1), id, 0, "older").await.unwrap();
        put(&s, admin(1), id, 1, "send").await.unwrap();
        let (_, Json(first)) = request("first", 1).await.unwrap();
        assert_eq!(first["draft_version"], Value::Null);
        assert_eq!(
            get(&s, admin(1), id).await.unwrap()["body"]["prompt"],
            "send"
        );
        let (_, Json(repeated)) = request("first", 2).await.unwrap();
        assert_eq!(first["id"], repeated["id"]);
        assert_eq!(get(&s, admin(1), id).await.unwrap()["version"], 2);

        let (_dir, s, id, owner, member) = super::super::tests::sponsored_room().await;
        put(&s, owner.clone(), id, 0, "send").await.unwrap();
        put(&s, member.clone(), id, 0, "other").await.unwrap();
        let (_, Json(sent)) = groups::send_message(
            State(s.clone()),
            owner.clone(),
            path(id),
            payload(json!({"prompt":"send","client_id":"group","draft_version":1})),
        )
        .await
        .unwrap();
        assert_eq!(sent["draft_version"], 2);
        assert_eq!(get(&s, owner, id).await.unwrap()["body"]["prompt"], "");
        assert_eq!(
            get(&s, member, id).await.unwrap()["body"]["prompt"],
            "other"
        );
    }
}
