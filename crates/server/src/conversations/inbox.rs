//! Personal workspace inbox. All mutations stay on the conversation endpoints.
use super::*;
use crate::entities::{ai_chat_actions as cards, ai_chat_reminders as reminders, hosts};
use sea_orm::{Condition, QueryTrait};
use std::collections::HashSet;

pub(super) async fn list(State(s): State<AppState>, scope: Scope) -> Result<Json<Value>> {
    scope.require("conversations.read")?;
    Ok(Json(collect_inbox(&s.db, &scope).await?))
}

async fn collect_inbox(conn: &impl ConnectionTrait, scope: &Scope) -> Result<Value> {
    let now = db::now();
    let visible = || {
        conversations::Entity::find()
            .filter(conversations::Column::WorkspaceId.eq(scope.workspace_id))
            .filter(groups::visible(scope))
    };
    let room_ids = || {
        visible()
            .select_only()
            .column(conversations::Column::Id)
            .into_query()
    };
    let personal = || {
        turns::Entity::find()
            .filter(turns::Column::WorkspaceId.eq(scope.workspace_id))
            .filter(turns::Column::OwnerId.eq(scope.user.id))
            .filter(turns::Column::ConversationId.in_subquery(room_ids()))
    };

    // A newer turn by any participant supersedes a failure. Compare IDs before
    // applying the owner, state and time filters to the outer query.
    let latest = turns::Entity::find()
        .select_only()
        .column_as(turns::Column::Id.max(), "id")
        .filter(turns::Column::WorkspaceId.eq(scope.workspace_id))
        .group_by(turns::Column::ConversationId)
        .into_query();
    let failures = personal()
        .filter(turns::Column::State.eq("failed"))
        .filter(turns::Column::UpdatedAt.gte(now - 86_400_000))
        .filter(turns::Column::Id.in_subquery(latest))
        .order_by_desc(turns::Column::UpdatedAt)
        .order_by_desc(turns::Column::Id)
        .limit(20)
        .all(conn)
        .await?;
    let candidates = personal()
        .filter(
            Condition::any()
                .add(turns::Column::Decisions.is_not_in(["", "{}"]))
                .add(
                    Condition::all()
                        .add(turns::Column::State.eq("running"))
                        .add(turns::Column::ExpiresAt.gt(now)),
                ),
        )
        .order_by_desc(turns::Column::Id)
        .all(conn)
        .await?;

    let mut items = Vec::new();
    let mut running = Vec::new();
    let mut failed = Vec::new();
    let mut seen = HashSet::new();
    let mut pending = Vec::new();
    let mut rooms = HashMap::new();
    let mut action_cards = Vec::new();
    let mut due = Vec::new();
    if crate::platform_tools::current_agent().is_none() {
        action_cards = cards::Entity::find()
            .filter(cards::Column::ConversationId.in_subquery(room_ids()))
            .filter(cards::Column::CreatedBy.eq(scope.user.id))
            .filter(cards::Column::State.eq("pending"))
            .order_by_desc(cards::Column::CreatedAt)
            .order_by_desc(cards::Column::Id)
            .limit(101)
            .all(conn)
            .await?;
        due = reminders::Entity::find()
            .filter(reminders::Column::WorkspaceId.eq(scope.workspace_id))
            .filter(reminders::Column::ConversationId.in_subquery(room_ids()))
            .filter(reminders::Column::CreatedBy.eq(scope.user.id))
            .filter(reminders::Column::State.eq("due"))
            .order_by_desc(reminders::Column::CreatedAt)
            .order_by_desc(reminders::Column::Id)
            .limit(101)
            .all(conn)
            .await?;
    }
    let ids: HashSet<_> = candidates
        .iter()
        .chain(&failures)
        .map(|t| t.conversation_id)
        .chain(action_cards.iter().map(|c| c.conversation_id))
        .chain(due.iter().map(|r| r.conversation_id))
        .collect();
    for chunk in ids.into_iter().collect::<Vec<_>>().chunks(500) {
        for room in visible()
            .filter(conversations::Column::Id.is_in(chunk.iter().copied()))
            .all(conn)
            .await?
        {
            rooms.insert(room.id, room);
        }
    }
    let summary = |room: &conversations::Model, t: &turns::Model| {
        json!({
            "conversation_id":Id::from(room.id),"conversation_title":room.title,
            "turn_id":Id::from(t.id),"prompt":t.prompt,"updated_at":t.updated_at,
            "error":crate::i18n::render_stored(crate::i18n::current_locale(),&t.error)
        })
    };
    for t in &failures {
        if let Some(room) = rooms.get(&t.conversation_id) {
            failed.push(summary(room, t));
        }
    }
    for t in &candidates {
        let Some(room) = rooms.get(&t.conversation_id) else {
            continue;
        };
        let live = t.state == "running" && t.expires_at > now;
        if live && seen.insert(room.id) {
            running.push(summary(room, t));
        }
        let decisions = public_decisions(t);
        let Some(map) = decisions.as_object() else {
            continue;
        };
        let mut requests = Vec::new();
        for (key, item) in map {
            if !item["decision"].is_null()
                || item["resolved"].is_string()
                || !item["tool"].is_string()
            {
                continue;
            }
            let kind = if item["tool"] == "ferry_ask_user" {
                if !item["response"].is_null() || crate::platform_tools::current_agent().is_some() {
                    continue;
                }
                "question"
            } else if live {
                "approval"
            } else if !active(&t.state) {
                "ended_approval"
            } else {
                continue;
            };
            requests.push((key.clone(), kind, item.clone()));
        }
        if !requests.is_empty() {
            pending.push((t, room, requests));
        }
    }

    // Only pending requests need timestamps. Read events in batches, never
    // forward event payloads or use a request ID outside its originating turn.
    for chunk in pending.chunks(400) {
        let mut times = HashMap::new();
        for event in events::Entity::find()
            .filter(events::Column::WorkspaceId.eq(scope.workspace_id))
            .filter(
                events::Column::ConversationId
                    .is_in(chunk.iter().map(|(t, _, _)| t.conversation_id)),
            )
            .filter(events::Column::TurnId.is_in(chunk.iter().map(|(t, _, _)| t.id)))
            .filter(events::Column::Payload.contains("\"approval\""))
            .all(conn)
            .await?
        {
            let Ok(payload) = serde_json::from_str::<Value>(&event.payload) else {
                continue;
            };
            if payload["type"] == "approval"
                && let Some(key) = payload["request_id"].as_str()
            {
                times.insert(
                    (event.conversation_id, event.turn_id, key.to_owned()),
                    event.created_at,
                );
            }
        }
        for (t, room, requests) in chunk {
            let execution = groups::execution(conn, t, (**room).clone()).await;
            let host = execution
                .as_ref()
                .ok()
                .and_then(|c| serde_json::from_str::<Configuration>(&c.config).ok())
                .map(|config| config.host_id)
                .filter(|id| i64::from(*id) > 0);
            let access = match execution {
                Ok(c) => usable(conn, scope, c.agent_id.into()).await.map(|_| ()),
                Err(e) => Err(e),
            };
            let blocked = match access {
                Err(e) if e.0.is_server_error() => return Err(e),
                _ if scope.require("conversations.run").is_err() => Some("forbidden"),
                Err(_) => Some("agent_unavailable"),
                Ok(()) => None,
            };
            for (key, kind, item) in requests {
                let time = times.get(&(room.id, t.id, key.clone()));
                let reason = if *kind == "question" && active(&t.state) {
                    Some("turn_active")
                } else {
                    blocked
                };
                let actions = match (*kind, reason) {
                    (_, Some(_)) => json!([]),
                    ("approval", _) => json!(["allow", "deny"]),
                    ("ended_approval", _) => json!(["resumed", "dismissed"]),
                    _ => json!(["continue", "abandon"]),
                };
                let target = if item["tool"] == "ferry_request" {
                    item["input"]["path"]
                        .as_str()
                        .and_then(|path| path.strip_prefix("/nodes/"))
                        .and_then(|path| path.split('/').next()?.parse::<Id>().ok())
                        .filter(|id| i64::from(*id) > 0)
                } else if *kind == "question" {
                    None
                } else {
                    host
                };
                items.push(json!({"kind":kind,"conversation_id":Id::from(room.id),"conversation_title":room.title,
                    "turn_id":Id::from(t.id),"request_id":key,"created_at":time.copied().unwrap_or(t.updated_at),
                    "approximate":time.is_none(),"host_id":target,"actions":actions,"reason":reason,
                    "tool":item["tool"],"input":item["input"]}));
            }
        }
    }
    for card in action_cards {
        let Some(room) = rooms.get(&card.conversation_id) else {
            continue;
        };
        let submit = scope.require("conversations.create").is_ok()
            && actions::targets_match(conn, scope, &card).await?;
        let mut actions = if submit {
            vec!["submit", "reject"]
        } else {
            vec!["reject"]
        };
        if scope.require("conversations.run").is_ok() && room.state == "active" {
            actions.push("feedback");
        }
        let payload: Value = serde_json::from_str(&card.payload).map_err(|_| invalid())?;
        let targets: Value = serde_json::from_str(&card.targets).map_err(|_| invalid())?;
        items.push(json!({"kind":"action_card","conversation_id":Id::from(room.id),"conversation_title":room.title,
            "turn_id":Id::from(card.turn_id),"request_id":card.request_id,"created_at":card.created_at,
            "approximate":false,"host_id":null,"actions":actions,
            "reason":null,"card_id":Id::from(card.id),"title":payload["title"],"targets":targets["agents"],"members":targets["members"]}));
    }
    for r in due {
        let Some(room) = rooms.get(&r.conversation_id) else {
            continue;
        };
        items.push(json!({"kind":"reminder","conversation_id":Id::from(room.id),"conversation_title":room.title,
            "turn_id":Id::from(r.turn_id),"request_id":r.request_id,"created_at":r.created_at,
            "approximate":false,"host_id":null,"actions":["complete","snooze","cancel"],"reason":null,
            "reminder_id":Id::from(r.id),"title":r.title,"due_at":r.due_at,"triggered_at":r.triggered_at,"version":r.version}));
    }
    items.sort_by_key(|item| std::cmp::Reverse(item["created_at"].as_i64()));
    let truncated = items.len() > 100;
    items.truncate(100);
    // An approval must say where it applies; a number tells a person nothing.
    let named: HashMap<Id, String> = if scope.require("hosts.read").is_ok() {
        let ids: HashSet<i64> = items
            .iter()
            .filter_map(|item| item["host_id"].as_str()?.parse().ok())
            .collect();
        hosts::Entity::find()
            .select_only()
            .columns([hosts::Column::Id, hosts::Column::Name])
            .filter(hosts::Column::WorkspaceId.eq(scope.workspace_id))
            .filter(hosts::Column::Id.is_in(ids))
            .into_tuple::<(i64, String)>()
            .all(conn)
            .await?
            .into_iter()
            .map(|(id, name)| (id.into(), name))
            .collect()
    } else {
        HashMap::new()
    };
    for item in &mut items {
        let name = item["host_id"]
            .as_str()
            .and_then(|id| named.get(&id.parse::<Id>().ok()?));
        item["host_name"] = json!(name);
    }
    Ok(
        json!({"items":items,"truncated":truncated,"running":running,"failed":failed,"generated_at":now}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::tests::admin;
    use crate::conversations::tests::{seeded, sent};
    use sea_orm::ActiveValue::Set;

    async fn read(s: &AppState, scope: Scope) -> Value {
        list(State(s.clone()), scope).await.unwrap().0
    }

    #[tokio::test]
    async fn membership_does_not_transfer_approvals_and_revocation_hides_the_room() {
        use crate::entities::ai_chat_members as members;
        let (_dir, s, id) = seeded().await;
        let tid = sent(&s, id, "shared").await;
        let mut t = turns::Entity::find_by_id(tid)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        t.owner_id = 2;
        t.state = "running".into();
        t.expires_at = db::now() + 60000;
        t.decisions = json!({"member":{"tool":"edit"}}).to_string();
        t.into_active_model()
            .reset_all()
            .update(&s.db)
            .await
            .unwrap();
        members::Entity::insert(
            members::Model {
                id: 8,
                workspace_id: 1,
                conversation_id: id.into(),
                user_id: 2,
            }
            .into_active_model(),
        )
        .exec(&s.db)
        .await
        .unwrap();
        let member = || {
            let mut scope = admin(1);
            scope.user.id = 2.into();
            scope
        };
        assert_eq!(read(&s, admin(1)).await["items"], json!([]));
        assert_eq!(read(&s, member()).await["items"][0]["request_id"], "member");
        members::Entity::delete_by_id(8).exec(&s.db).await.unwrap();
        let hidden = read(&s, member()).await;
        assert_eq!(hidden["items"], json!([]));
        assert_eq!(hidden["running"], json!([]));
    }

    #[tokio::test]
    #[ignore = "timing gate; run serially on SQLite and dedicated migrated test databases"]
    async fn inbox_50000_old_turns() {
        use sea_orm::TransactionTrait;
        let (_dir, s, id) = seeded().await;
        let tid = sent(&s, id, "current").await;
        let room = conversations::Entity::find_by_id(id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        let mut t = turns::Entity::find_by_id(tid)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        let db = match std::env::var("INBOX_TEST_DATABASE_URL") {
            Ok(url) => sea_orm::Database::connect(url).await.unwrap(),
            Err(std::env::VarError::NotPresent) => s.db.clone(),
            Err(e) => panic!("{e}"),
        };
        let tx = db.begin().await.unwrap();
        t.state = "failed".into();
        t.decisions = json!({"review":{"tool":"edit"}}).to_string();
        if db.get_database_backend() != sea_orm::DbBackend::Sqlite {
            assert_eq!(conversations::Entity::find().count(&tx).await.unwrap(), 0);
            conversations::Entity::insert(room.into_active_model())
                .exec(&tx)
                .await
                .unwrap();
            turns::Entity::insert(t.clone().into_active_model())
                .exec(&tx)
                .await
                .unwrap();
        } else {
            t.clone()
                .into_active_model()
                .reset_all()
                .update(&tx)
                .await
                .unwrap();
        }
        t.state = "completed".into();
        t.decisions = "{}".into();
        t.updated_at -= 172_800_000;
        t.created_at = t.updated_at;
        for batch in 0..500 {
            let rows = (1..=100).map(|n| {
                t.id = batch * 100 + n;
                t.client_id = format!("old-{}", t.id);
                t.clone().into_active_model()
            });
            turns::Entity::insert_many(rows).exec(&tx).await.unwrap();
        }
        let start = std::time::Instant::now();
        let result = collect_inbox(&tx, &admin(1)).await.unwrap();
        let elapsed = start.elapsed();
        tx.rollback().await.unwrap();
        assert_eq!(result["items"][0]["request_id"], "review");
        assert_eq!(result["failed"][0]["turn_id"], json!(tid));
        eprintln!("{:?} {elapsed:?}", db.get_database_backend());
        assert!(elapsed <= std::time::Duration::from_millis(300));
    }

    #[tokio::test]
    async fn inbox_is_personal_and_actions_follow_current_permissions() {
        let (_dir, s, id) = seeded().await;
        let tid = sent(&s, id, "first").await;
        let mut t = turns::Entity::find_by_id(tid)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        let now = db::now();
        t.state = "failed".into();
        t.decisions = json!({
            "old":{"tool":"edit","ended_undecided":true},
            "ask":{"tool":"ferry_ask_user","input":{"question":"Which?"}},
            "paused":{"tool":"ferry_ask_user","resolved":"paused"},
            "answered":{"tool":"ferry_ask_user","resolved":"answered"},
            "closed":{"tool":"edit","resolved":"dismissed"},
            "done":{"tool":"edit","decision":false}
        })
        .to_string();
        t.clone()
            .into_active_model()
            .reset_all()
            .update(&s.db)
            .await
            .unwrap();
        assert_eq!(read(&s, admin(1)).await["failed"][0]["turn_id"], json!(tid));
        let mut insert = |client: &str, owner: i64, expires: i64| {
            t.id = s.next_id().unwrap().into();
            t.client_id = client.into();
            t.owner_id = owner;
            t.state = "running".into();
            t.expires_at = expires;
            t.decisions=json!({(client):{"tool":"ferry_request","input":{"_sealed":"private-marker","path":"/nodes/42/commands","method":"POST"}}}).to_string();
            t.clone()
        };
        for row in [
            insert("foreign", 2, now + 60000),
            insert("expired", 1, now - 1),
        ] {
            turns::Entity::insert(row.into_active_model())
                .exec(&s.db)
                .await
                .unwrap();
        }
        let mut live = insert("live", 1, now + 60000);
        live.decisions=json!({"live":{"tool":"ferry_request","input":{"_sealed":"private-marker","path":"/nodes/42/commands","method":"POST"}},"waiting":{"tool":"ferry_ask_user"}}).to_string();
        turns::Entity::insert(live.clone().into_active_model())
            .exec(&s.db)
            .await
            .unwrap();
        events::Entity::insert(
            events::Model {
                id: s.next_id().unwrap().into(),
                workspace_id: 1,
                conversation_id: id.into(),
                turn_id: live.id,
                sequence: 100,
                created_at: now - 10,
                payload:
                    json!({"type":"approval","request_id":"live","tool":"ferry_request","input":{}})
                        .to_string(),
            }
            .into_active_model(),
        )
        .exec(&s.db)
        .await
        .unwrap();
        cards::Entity::insert(
            cards::Model {
                id: 41,
                conversation_id: id.into(),
                turn_id: tid.into(),
                request_id: "card".into(),
                state: "pending".into(),
                payload: json!({"title":"Review","agent_ids":[]}).to_string(),
                targets: json!({"agents":[],"members":[]}).to_string(),
                created_at: now,
                created_by: 1,
                decided_at: 0,
                decided_by: 0,
                result_conversation_id: 0,
            }
            .into_active_model(),
        )
        .exec(&s.db)
        .await
        .unwrap();
        reminders::Entity::insert(
            reminders::Model {
                id: 42,
                workspace_id: 1,
                conversation_id: id.into(),
                turn_id: tid.into(),
                request_id: "due".into(),
                title: "Review".into(),
                state: "due".into(),
                requested_due_at: now,
                requested_due_by: 1,
                due_at: now,
                due_by: 1,
                created_at: now,
                created_by: 1,
                triggered_at: now,
                triggered_by: 0,
                updated_at: now,
                updated_by: 1,
                version: 2,
            }
            .into_active_model(),
        )
        .exec(&s.db)
        .await
        .unwrap();
        let v = read(&s, admin(1)).await;
        assert_eq!(v["items"].as_array().unwrap().len(), 6);
        assert_eq!(v["running"][0]["turn_id"], live.id.to_string());
        assert_eq!(v["failed"], json!([]));
        assert!(!v.to_string().contains("_sealed") && !v.to_string().contains("private-marker"));
        fn item<'a>(v: &'a Value, key: &str) -> &'a Value {
            v["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|i| i["request_id"] == key)
                .unwrap()
        }
        for (key, kind, actions) in [
            ("live", "approval", json!(["allow", "deny"])),
            ("old", "ended_approval", json!(["resumed", "dismissed"])),
            ("ask", "question", json!(["continue", "abandon"])),
            ("waiting", "question", json!([])),
            (
                "card",
                "action_card",
                json!(["submit", "reject", "feedback"]),
            ),
            ("due", "reminder", json!(["complete", "snooze", "cancel"])),
        ] {
            assert_eq!(item(&v, key)["kind"], kind);
            assert_eq!(item(&v, key)["actions"], actions);
        }
        assert_eq!(item(&v, "live")["created_at"], now - 10);
        assert_eq!(item(&v, "live")["host_id"], "42");
        assert_eq!(item(&v, "live")["host_name"], json!(null));
        for (id, workspace_id, name) in [(42, 1, "Build machine"), (43, 2, "Foreign")] {
            hosts::Entity::insert(hosts::ActiveModel {
                id: Set(id),
                workspace_id: Set(workspace_id),
                name: Set(name.into()),
                address: Set("127.0.0.1".into()),
                port: Set(22),
                username: Set("test".into()),
                connection: Set("runner".into()),
                state: Set("offline".into()),
                group_id: Set(0),
                description: Set(String::new()),
                host_key: Set(String::new()),
                runner_key_hash: Set(String::new()),
                terminal_fence: Set(0),
                enroll_token: Set(String::new()),
                enroll_token_hash: Set(String::new()),
                seen_at: Set(0),
                created_at: Set(0),
                updated_at: Set(0),
                version: Set(1),
                os: Set(String::new()),
                arch: Set(String::new()),
                agent_version: Set(String::new()),
                metrics: Set(String::new()),
                credential_id: Set(0),
                ..Default::default()
            })
            .exec(&s.db)
            .await
            .unwrap();
        }
        assert_eq!(
            item(&read(&s, admin(1)).await, "live")["host_name"],
            "Build machine"
        );
        let mut scope = admin(1);
        scope.permissions.remove("hosts.read");
        assert_eq!(
            item(&read(&s, scope).await, "live")["host_name"],
            json!(null)
        );
        assert_eq!(item(&v, "old")["approximate"], true);
        assert_eq!(read(&s, admin(2)).await["items"], json!([]));
        let mut scope = admin(1);
        scope.permissions.remove("ai-agents.use");
        assert_eq!(item(&read(&s, scope).await, "live")["actions"], json!([]));
        let mut scope = admin(1);
        scope.permissions.remove("conversations.run");
        scope.permissions.remove("conversations.create");
        let restricted = read(&s, scope).await;
        for key in ["live", "old", "ask"] {
            assert_eq!(item(&restricted, key)["actions"], json!([]));
            assert!(item(&restricted, key)["reason"].is_string());
        }
        assert_eq!(item(&restricted, "card")["actions"], json!(["reject"]));
        let mut scope = admin(1);
        scope.permissions.remove("conversations.read");
        assert_eq!(
            list(State(s), scope).await.unwrap_err().0,
            StatusCode::FORBIDDEN
        );
    }

    #[tokio::test]
    async fn inbox_truncates_only_after_filtering() {
        let (_dir, s, id) = seeded().await;
        let tid = sent(&s, id, "many").await;
        let mut t = turns::Entity::find_by_id(tid)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        t.state = "failed".into();
        t.updated_at = db::now() - 86_400_001;
        let mut decisions = json!({});
        for n in 1..=101 {
            decisions[n.to_string()] = json!({"tool":"edit"});
            if n >= 100 {
                t.decisions = decisions.to_string();
                t.clone()
                    .into_active_model()
                    .reset_all()
                    .update(&s.db)
                    .await
                    .unwrap();
                let v = read(&s, admin(1)).await;
                assert_eq!(v["items"].as_array().unwrap().len(), 100);
                assert_eq!(v["truncated"], n > 100);
                assert_eq!(v["failed"], json!([]));
            }
        }
    }
}
