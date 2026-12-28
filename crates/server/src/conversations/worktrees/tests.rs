use super::*;
use crate::conversations::tests::assert_wakes;

#[tokio::test]
async fn unsharing_the_pinned_host_ends_the_waiting_turn() {
    use sea_orm::TransactionTrait;
    let (_dir, s, room) = waiting_fixture(1).await;
    let tree = protected(&s, room).await;
    let tx = s.db.begin().await.unwrap();
    crate::conversations::cancel_machine_turns(&s, &tx, tree.workspace_id, tree.host_id)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let row = turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(room))
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state, "cancelled");
}

#[tokio::test]
async fn p1_commit_recovery_outcome() {
    for lost in [false, true] {
        let (_dir, s, room) = crate::conversations::tests::seeded().await;
        let id = crate::conversations::tests::sent(&s, room, "recovery").await;
        let (mut row, _, _) = run::claim(&s, id).await.unwrap().unwrap();
        let tree = protected(&s, room).await;
        row.expires_at = 0;
        row.clone()
            .into_active_model()
            .reset_all()
            .update(&s.db)
            .await
            .unwrap();
        let mut wakes = s.subscribe_conversation(room.into());
        // No host is connected. The takeover without a tail only changes the lease.
        assert!(worker::recover_turn(&s, &row).await.is_err());
        assert_wakes(&mut wakes, 0);
        let claimed = turns::Entity::find_by_id(id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(claimed.version, row.version + 1);
        let settle = || {
            worker::finish_recovery(&s, &row, &tree, &claimed.lease_owner, claimed.version, lost)
        };
        settle().await.unwrap();
        assert_wakes(&mut wakes, 1);
        assert!(settle().await.is_err());
        assert_wakes(&mut wakes, 0);
    }
}

pub(crate) async fn waiting_fixture(count: usize) -> (tempfile::TempDir, AppState, Id) {
    let (dir, s, room) = crate::conversations::tests::seeded().await;
    let id = crate::conversations::tests::sent(&s, room, "waiting").await;
    let mut row = turns::Entity::find_by_id(id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    row.state = "waiting".into();
    row.error = "host offline".into();
    row.version = 7;
    row.clone()
        .into_active_model()
        .reset_all()
        .update(&s.db)
        .await
        .unwrap();
    for i in 1..count {
        row.id = s.next_id().unwrap().into();
        row.client_id = format!("waiting-{i}");
        turns::Entity::insert(row.clone().into_active_model())
            .exec(&s.db)
            .await
            .unwrap();
    }
    (dir, s, room)
}

#[tokio::test]
async fn worktrees_reconnect_rechecks_registration_in_bounded_batches() {
    use std::sync::{Arc, Mutex};
    let (_dir, mut s, room) = crate::conversations::tests::seeded().await;
    let mut tree = protected(&s, room).await;
    for member in 1..101 {
        tree.id = s.next_id().unwrap().into();
        tree.chat_agent_id = member;
        tree.branch = format!("worktree/c{room}-w{}", tree.id);
        trees::Entity::insert(tree.clone().into_active_model())
            .exec(&s.db)
            .await
            .unwrap();
    }
    let sql = Arc::new(Mutex::new(Vec::new()));
    let log = sql.clone();
    Arc::get_mut(&mut s)
        .unwrap()
        .db
        .set_metric_callback(move |info| {
            log.lock().unwrap().push(info.statement.sql.clone());
        });
    let registration = "d".repeat(64);
    hosts::Entity::update_many()
        .col_expr(
            hosts::Column::RunnerKeyHash,
            sea_orm::sea_query::Expr::value(registration.clone()),
        )
        .filter(hosts::Column::Id.eq(1_i64))
        .exec(&s.db)
        .await
        .unwrap();
    admission::reconnect(&s, 1.into(), 1.into(), &registration, None, None, || true)
        .await
        .unwrap();
    let statements = std::mem::take(&mut *sql.lock().unwrap());
    assert_eq!(
        statements
            .iter()
            .filter(|q| q.starts_with("SELECT") && q.contains("FROM \"hosts\""))
            .count(),
        2
    );
    assert_eq!(
        trees::Entity::find()
            .filter(trees::Column::State.eq("orphaned"))
            .count(&s.db)
            .await
            .unwrap(),
        101
    );
}

#[tokio::test]
async fn worktrees_ordinary_waiting_uses_one_update_regardless_of_backlog() {
    use std::sync::{Arc, Mutex};
    let mut counts = Vec::new();
    for count in [1, 205] {
        let (_dir, mut s, room) = crate::conversations::waiting_fixture(count).await;
        let sql = Arc::new(Mutex::new(Vec::new()));
        let log = sql.clone();
        Arc::get_mut(&mut s)
            .unwrap()
            .db
            .set_metric_callback(move |info| {
                log.lock().unwrap().push(info.statement.sql.clone());
            });
        assert_eq!(run::resume_waiting(&s).await.unwrap(), count as u64);
        let statements = std::mem::take(&mut *sql.lock().unwrap());
        counts.push(statements.len());
        assert_eq!(
            statements
                .iter()
                .filter(|q| q.starts_with("UPDATE"))
                .count(),
            1
        );
        assert!(statements.iter().all(|q| !q.contains("workspaces")));
        assert_eq!(
            turns::Entity::find()
                .filter(turns::Column::State.eq("queued"))
                .filter(turns::Column::Error.eq(""))
                .filter(turns::Column::Version.eq(8))
                .count(&s.db)
                .await
                .unwrap(),
            count as u64
        );
        // Even a historical tree excludes the entire conversation from the bulk update.
        let mut tree = protected(&s, room).await;
        tree.current_slot = None;
        tree.state = "removed".into();
        tree.into_active_model()
            .reset_all()
            .update(&s.db)
            .await
            .unwrap();
        turns::Entity::update_many()
            .col_expr(
                turns::Column::State,
                sea_orm::sea_query::Expr::value("waiting"),
            )
            .exec(&s.db)
            .await
            .unwrap();
        assert_eq!(run::resume_waiting(&s).await.unwrap(), 0);
        assert_eq!(
            turns::Entity::find()
                .filter(turns::Column::State.eq("waiting"))
                .filter(turns::Column::Version.eq(8))
                .count(&s.db)
                .await
                .unwrap(),
            count as u64
        );
    }
    assert_eq!(counts[0], counts[1]);
}

#[test]
fn worktrees_wg2_legacy_runner_cannot_open_protected_sessions() {
    let old: crate::cluster::RunnerInfo=serde_json::from_value(json!({"managed":false,"ready":true,"version":"1","failed_version":null,"supports_resource_policy":true})).unwrap();
    assert!(!old.worktree.supports_agent_worktree);
    assert!(!old.worktree.supports_agent_worktree_recycle);
    assert!(!old.worktree.supports_agent_worktree_evidence);
    assert!(json!(old)["supports_agent_worktree_evidence"].is_null());
    assert!(old.worktree.installation_id.is_none());
    assert!(serde_json::from_value::<Create>(json!({"agent_id":"1","worktree":{}})).is_err());
}

#[test]
fn worktree_evidence_commit_preview_requires_complete_staged_list_and_matching_tokens() {
    let intent = json!({"expected_head":"h","index_token":"t"});
    let mut preview = json!({"head_oid":"h","index_token":"t","truncated":true,
        "files":[{"kind":"staged","omitted":"file_limit","size_bytes":1000}]});
    assert!(!commit_preview_matches(&preview, &intent));
    preview["staged_complete"] = json!(true);
    assert!(commit_preview_matches(&preview, &intent));
    preview["staged_complete"] = json!(false);
    preview["truncated"] = json!(false);
    assert!(!commit_preview_matches(&preview, &intent));
    preview["staged_complete"] = json!(true);
    preview["index_token"] = json!("stale");
    assert!(!commit_preview_matches(&preview, &intent));
}

#[test]
fn worktrees_wg5_confirmation_and_canonical_identity() {
    let a = json!({"x":{"z":1,"a":2},"ids":[1,2]});
    assert_eq!(digest(&a), digest(&json!({"ids":[1,2],"x":{"a":2,"z":1}})));
    assert_ne!(digest(&a), digest(&json!({"ids":[2,1],"x":{"a":2,"z":1}})));
    for bad in ["", "  ", "x\0y", &"文".repeat(501)] {
        assert!(message(bad).is_err());
    }
    assert_eq!(message(&"文".repeat(500)).unwrap().chars().count(), 500);
    assert!(
        serde_json::from_value::<Remove>(
            json!({"version":1,"confirm":true,"request_id":"a","force":true})
        )
        .is_err()
    );
}

#[test]
fn worktrees_wg7_suspensions_and_corrupt_history_are_busy() {
    assert!(admission::unresolved(
        r#"{"k":{"tool":"ferry_ask_user","resolved":"paused"}}"#
    ));
    assert!(admission::unresolved(r#"{"k":{"ended_undecided":true}}"#));
    assert!(admission::unresolved("[]"));
    assert!(admission::unresolved("{"));
    assert!(!admission::unresolved("{}"));
}

#[test]
fn worktrees_wg8_unknown_outcome_never_releases_occupancy() {
    for v in [
        json!({"outcome":"unknown"}),
        json!({"outcome":"running"}),
        json!({"outcome":"ended"}),
        json!({"status":"missing"}),
        json!({"outcome":"not_started","phase":"unknown"}),
        json!({"outcome":"ended","phase":"ref","result":{"error_code":"unknown"}}),
        json!({"outcome":"ended","phase":"unknown","result":{"commit_oid":"f".repeat(40)}}),
    ] {
        assert!(evidence(&v).is_none());
    }
    assert_eq!(
        evidence(&json!({"outcome":"ended","phase":"finished","result":{"finished":true}})),
        Some(json!({"finished":true}))
    );
}

#[test]
fn worktrees_wg9_reject_foreign_fields_and_revision_expressions() {
    assert!(
        serde_json::from_value::<Probe>(
            json!({"host_id":"2","workspace_id":"3","agent_ids":["4"],"cwd":"/repo"})
        )
        .is_err()
    );
    for name in [
        "main",
        "-x",
        "HEAD~1",
        "refs/heads/x..y",
        "refs/heads/x@{0}",
        "refs/heads/a.lock",
    ] {
        assert!(!valid_ref(name));
    }
    assert!(valid_ref("HEAD"));
    assert!(valid_ref("refs/remotes/origin/main"));
}

#[test]
fn worktree_probe_search_validates_literal_queries_and_typed_base_refs() {
    assert!(worktree::valid_ref_search(""));
    assert!(worktree::valid_ref_search("--*["));
    assert!(!worktree::valid_ref_search("a\n"));
    assert!(!worktree::valid_ref_search(&"界".repeat(86)));
    let mut base = worktree::BaseInfo {
        refs_truncated: true,
        default_ref: Some("refs/remotes/origin/main".into()),
        current_ref: Some("refs/heads/main".into()),
        commit_time: Some(0),
        behind_default: Some(false),
    };
    assert!(valid_base_info(&base));
    base.current_ref = Some("refs/tags/main".into());
    assert!(!valid_base_info(&base));
    base.current_ref = None;
    base.default_ref = None;
    assert!(!valid_base_info(&base));
}

pub(crate) async fn registered_tree(s: &AppState, room: Id) -> trees::Model {
    let tree = protected(s, room).await;
    let registration = source(&tree).unwrap()["registration"]
        .as_str()
        .unwrap()
        .to_owned();
    hosts::Entity::update_many()
        .col_expr(
            hosts::Column::RunnerKeyHash,
            sea_orm::sea_query::Expr::value(registration),
        )
        .filter(hosts::Column::Id.eq(tree.host_id))
        .exec(&s.db)
        .await
        .unwrap();
    tree
}

pub(crate) async fn reply_and_finish_review(s: &AppState, turn: Id, replies: Value) -> Value {
    use ferry_protocol::agent::{Event, Outcome};
    let (row, _, owner) = run::claim(s, turn).await.unwrap().unwrap();
    run::append(
        s,
        &row,
        &owner,
        Event::Session {
            native_session_id: "review-test".into(),
            live_output: false,
        },
    )
    .await
    .unwrap();
    let result = super::super::review_delivery::reply(s, &row, &owner, replies)
        .await
        .unwrap();
    run::finish(s, &row, &owner, Some(Outcome::Completed), "", true)
        .await
        .unwrap();
    result
}

pub(in crate::conversations) async fn protected(s: &AppState, room: Id) -> trees::Model {
    let c = conversations::Entity::find_by_id(room)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    let id = i64::from(s.next_id().unwrap());
    let t=trees::Model{
        id,workspace_id:1,conversation_id:room.into(),chat_agent_id:0,agent_id:c.agent_id,sponsor_id:c.owner_id,current_slot:Some(1),host_id:1,
        installation_id:key(),repo_identity:"a".repeat(64),branch:format!("worktree/c{room}-w{id}"),
        source_json:json!({"cwd":"/source","relative_dir":"sub","start_ref":"HEAD","start_oid":"b".repeat(40),"registration":"c".repeat(64),"runtime":"claude","removing":false,"turn_ids":[]}).to_string(),
        binding_json:Some(json!({"binding":{"canonical_directory":format!("/state/worktrees/1/{id}/sub"),"execution_identity":"account","execution_user":"user","executable":"/bin/cli"},"head_oid":"b".repeat(40)}).to_string()),
        state:"ready".into(),version:1,created_by:1,updated_by:1,created_at:db::now(),updated_at:db::now()
    };
    trees::Entity::insert(t.clone().into_active_model())
        .exec(&s.db)
        .await
        .unwrap();
    t
}

#[tokio::test]
async fn worktrees_wg5_two_claimants_only_the_new_generation_can_settle() {
    use sea_orm::sea_query::Expr;
    let (_dir, s, room) = crate::conversations::tests::seeded().await;
    let t = protected(&s, room).await;
    let scope = crate::agents::tests::admin(1);
    let tx = crate::variables::transaction(&s, scope.workspace_id)
        .await
        .unwrap();
    let request = key();
    let hash = digest(&json!(["commit", "preview"]));
    let mut first = insert_op(
        &s,
        &tx,
        &scope,
        &t,
        &request,
        &hash,
        0,
        "commit",
        json!({"expected_head":"b".repeat(40),"index_token":"index"}),
    )
    .await
    .unwrap();
    let mut stale = first.clone();
    worker::claim(&tx, &mut first).await.unwrap();
    assert!(worker::claim(&tx, &mut stale).await.is_err());
    assert_eq!(
        previous(&tx, &scope, &request, &hash)
            .await
            .unwrap()
            .unwrap()
            .operation_id,
        first.operation_id
    );
    assert!(
        previous(&tx, &scope, &request, &digest(&json!(["remove"])))
            .await
            .is_err()
    );
    assert!(
        previous(&tx, &crate::agents::tests::admin(2), &request, &hash)
            .await
            .unwrap()
            .is_none()
    );
    ops::Entity::update_many()
        .col_expr(ops::Column::State, Expr::value("issued"))
        .col_expr(ops::Column::LeaseUntil, Expr::value(1_i64))
        .filter(ops::Column::OperationId.eq(first.operation_id))
        .exec(&tx)
        .await
        .unwrap();
    first.state = "issued".into();
    let mut next = first.clone();
    worker::claim(&tx, &mut next).await.unwrap();
    assert_eq!(next.state, "recovering");
    assert_eq!(next.version, first.version + 1);
    tx.commit().await.unwrap();
    let req = worker::request(
        &t,
        "inspect",
        Some((next.operation_id, next.version, "commit")),
        None,
    )
    .unwrap();
    assert_eq!(json!(req)["seal_if_absent"], true);
    assert!(json!(req).get("message").is_none());
    let result = json!({"commit_oid":"d".repeat(40)});
    assert!(
        worker::settle(&s, &t, &first, result.clone())
            .await
            .is_err()
    );
    assert!(admission::live(&s.db, &t).await.unwrap().is_some());
    worker::settle(&s, &t, &next, result).await.unwrap();
    let stored = previous(&s.db, &scope, &request, &hash)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.state, "succeeded");
    assert_eq!(summary(&t, &stored).unwrap()["commit_oid"], "d".repeat(40));
    assert!(admission::live(&s.db, &t).await.unwrap().is_none());
}

#[tokio::test]
async fn index_operation_blocks_rollback_until_its_receipt_is_settled() {
    use sea_orm::sea_query::Expr;

    let (_dir, s, room) = crate::conversations::tests::seeded().await;
    let mut tree = protected(&s, room).await;
    let head = binding(&tree).unwrap()["head_oid"].clone();
    let scope = crate::agents::tests::admin(1);
    let tx = crate::variables::transaction(&s, scope.workspace_id)
        .await
        .unwrap();
    let mut intent = json!({
        "index_v1": "stage",
        "expected_head": head,
        "index_token": "preview",
        "path_token": "a".repeat(64),
        "path": "changed.txt",
    });
    stage(&mut tree, "commit", &mut intent).unwrap();
    let mut op = insert_op(
        &s,
        &tx,
        &scope,
        &tree,
        &key(),
        &key(),
        0,
        "commit",
        intent.clone(),
    )
    .await
    .unwrap();
    touch(&tx, &mut tree, scope.user.id.into()).await.unwrap();
    worker::claim(&tx, &mut op).await.unwrap();
    let request = worker::request(
        &tree,
        "index_update",
        Some((op.operation_id, op.version, "index_update")),
        Some(intent),
    )
    .unwrap();
    assert!(matches!(request, worktree::Request::IndexUpdate { .. }));
    assert!(verify_index_drained(&tx).await.is_err());
    ops::Entity::update_many()
        .col_expr(ops::Column::State, Expr::value("issued"))
        .col_expr(ops::Column::LeaseUntil, Expr::value(1_i64))
        .filter(ops::Column::OperationId.eq(op.operation_id))
        .exec(&tx)
        .await
        .unwrap();
    op.state = "issued".into();
    worker::claim(&tx, &mut op).await.unwrap();
    assert_eq!(op.state, "recovering");
    assert!(verify_index_drained(&tx).await.is_err());
    tx.commit().await.unwrap();

    let checkout = trees::Entity::find_by_id(tree.id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    worker::settle(&s, &checkout, &op, json!({"index_outcome": "applied"}))
        .await
        .unwrap();
    verify_index_drained(&s.db).await.unwrap();
    let updated = trees::Entity::find_by_id(tree.id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    let stored = ops::Entity::find_by_id(op.operation_id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    let receipt = summary(&updated, &stored).unwrap();
    assert_eq!(updated.binding_json, tree.binding_json);
    assert_eq!(receipt["index_kind"], "stage");
    assert_eq!(receipt["index_outcome"], "applied");
    assert!(receipt.get("commit_oid").is_none());
    assert!(receipt.get("path").is_none());
}

#[tokio::test]
async fn worktrees_wg7_queue_survives_failure_until_explicit_cancel() {
    let (_dir, s, room) = crate::conversations::tests::seeded().await;
    let turn = crate::conversations::tests::sent(&s, room, "first").await;
    let mut t = protected(&s, room).await;
    t.state = "failed".into();
    t.into_active_model()
        .reset_all()
        .update(&s.db)
        .await
        .unwrap();
    assert!(admission::idle(&s.db, room.into(), 0, false).await.is_err());
    admission::idle(&s.db, room.into(), 0, true).await.unwrap();
    assert!(admission::candidates(&s, Some(1)).await.unwrap().is_empty());
    cancel(
        State(s.clone()),
        crate::agents::tests::admin(1),
        Path(("1".into(), room, turn)),
    )
    .await
    .unwrap();
    assert_eq!(
        turns::Entity::find_by_id(turn)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap()
            .state,
        "cancelled"
    );
    admission::idle(&s.db, room.into(), 0, false).await.unwrap();
}

#[tokio::test]
async fn worktrees_wg8_expiry_without_original_installation_cannot_release_or_replay() {
    let (_dir, s, room) = crate::conversations::tests::seeded().await;
    let turn = crate::conversations::tests::sent(&s, room, "expired").await;
    let (mut row, _, _) = run::claim(&s, turn).await.unwrap().unwrap();
    row.expires_at = db::now() - 76000;
    row.into_active_model()
        .reset_all()
        .update(&s.db)
        .await
        .unwrap();
    let t = protected(&s, room).await;
    assert!(run::claim(&s, turn).await.is_err());
    assert_eq!(
        turns::Entity::find_by_id(turn)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap()
            .state,
        "running"
    );
    assert!(exclusive(&s.db, &t, "commit").await.is_err());
    assert!(exclusive(&s.db, &t, "remove").await.is_err());
    assert!(
        admission::host_free(&s.db, 1.into(), 1.into())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn worktrees_wg9_tree_parent_visibility_and_sensitive_view() {
    let (_dir, s, room) = crate::conversations::tests::seeded().await;
    let t = protected(&s, room).await;
    let scope = crate::agents::tests::admin(1);
    let mut other = scope.clone();
    other.workspace_id = 2.into();
    assert!(tree(&s.db, &other, room, t.id.into()).await.is_err());
    assert!(
        tree(&s.db, &scope, (t.conversation_id + 1).into(), t.id.into())
            .await
            .is_err()
    );
    assert!(
        manage(&s.db, &crate::agents::tests::admin(2), &t, "diff")
            .await
            .is_err()
    );
    for actor in [scope.clone(), crate::agents::tests::admin(2), other] {
        let accessible = actor.workspace_id == scope.workspace_id && actor.user.id == scope.user.id;
        assert_eq!(
            manage(&s.db, &actor, &t, "orphan_evidence").await.is_ok(),
            accessible
        );
    }
    let mut value = json!({"config":{"cwd":"/secret","name":"agent"},"binding":{"canonical_directory":"/secret"}});
    redact(&mut value);
    assert!(!value.to_string().contains("secret"));
    assert_eq!(value["config"]["name"], "agent");
}

#[tokio::test]
async fn worktrees_wg9_history_protects_native_ids_and_the_whole_tree() {
    let (_dir, s, room) = crate::conversations::tests::seeded().await;
    let turn = crate::conversations::tests::sent(&s, room, "candidate").await;
    let mut row = turns::Entity::find_by_id(turn)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    row.candidate_session = "protected-id".into();
    row.into_active_model()
        .reset_all()
        .update(&s.db)
        .await
        .unwrap();
    let mut t = protected(&s, room).await;
    let root = format!("/state/worktrees/1/{}", t.id);
    t.current_slot = None;
    t.state = "removed".into();
    t.into_active_model()
        .reset_all()
        .update(&s.db)
        .await
        .unwrap();
    let mut h = crate::hosts::fake::host_row(1, 1, "runner", "online");
    h.runner_key_hash = "c".repeat(64);
    for (session, cwd) in [
        ("protected-id", ""),
        ("other", root.as_str()),
        ("other", &format!("{root}/sibling")),
    ] {
        assert!(
            admission::protected_native(&s.db, &h, session, cwd)
                .await
                .unwrap()
        );
    }
    assert!(
        !admission::protected_native(&s.db, &h, "other", &format!("{root}0"))
            .await
            .unwrap()
    );
    h.runner_key_hash = "d".repeat(64);
    assert!(
        admission::protected_native(&s.db, &h, "other", "/other")
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn p1_commit_worktrees_wg7_detach_commits_stop_and_waits_outside_the_workspace_lock() {
    let (_dir, s, room, owner, _) = crate::conversations::tests::sponsored_room().await;
    let member = members::Entity::find()
        .filter(members::Column::ConversationId.eq(room))
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    for client in ["running", "queued"] {
        groups::send_message(
            State(s.clone()),
            owner.clone(),
            Path(("1".into(), room)),
            Json(
                serde_json::from_value(
                    json!({"prompt":"hello","client_id":client,"agents":[Id::from(member.id)]}),
                )
                .unwrap(),
            ),
        )
        .await
        .unwrap();
    }
    let rows = turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(room))
        .order_by_asc(turns::Column::Id)
        .all(&s.db)
        .await
        .unwrap();
    let (running, _, _) = run::claim(&s, rows[0].id.into()).await.unwrap().unwrap();
    let mut t = protected(&s, room).await;
    t.chat_agent_id = member.id;
    t.clone()
        .into_active_model()
        .reset_all()
        .update(&s.db)
        .await
        .unwrap();
    let mut wakes = s.subscribe_conversation(room.into());
    let remove = room_agents::remove(
        State(s.clone()),
        owner,
        Path(("1".into(), room, member.id.into())),
    );
    let receipt = async {
        assert_eq!(wakes.recv().await, Some(WakeKind::State));
        loop {
            let tx = crate::variables::transaction(&s, 1.into()).await.unwrap();
            let tree = admission::current(&tx, t.conversation_id, member.id)
                .await
                .unwrap()
                .unwrap();
            if source(&tree).unwrap()["removing"] == true {
                assert_wakes(&mut wakes, 0);
                let mut current = turns::Entity::find_by_id(running.id)
                    .one(&tx)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(current.state, "stopping");
                assert!(current.version > running.version);
                assert_eq!(
                    source(&tree).unwrap()["turn_ids"],
                    json!([Id::from(running.id)])
                );
                assert_eq!(
                    turns::Entity::find_by_id(rows[1].id)
                        .one(&tx)
                        .await
                        .unwrap()
                        .unwrap()
                        .state,
                    "cancelled"
                );
                assert!(admission::admit(&tx, &tree, true).await.is_err());
                current.state = "interrupted".into();
                current.lease_owner.clear();
                current
                    .into_active_model()
                    .reset_all()
                    .update(&tx)
                    .await
                    .unwrap();
                tx.commit().await.unwrap();
                break;
            }
            tx.rollback().await.unwrap();
            tokio::task::yield_now().await;
        }
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(remove, receipt)
    })
    .await
    .unwrap();
    assert_eq!(result.unwrap(), StatusCode::NO_CONTENT);
    let history = trees::Entity::find_by_id(t.id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        source(&history).unwrap()["turn_ids"],
        json!([Id::from(running.id)])
    );
    assert_eq!(source(&history).unwrap()["stopped"], true);
    assert!(
        admission::current(&s.db, t.conversation_id, member.id)
            .await
            .is_err()
    );
    assert_eq!(
        members::Entity::find_by_id(member.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap()
            .state,
        "removed"
    );
    assert!(
        trees::Entity::find_by_id(t.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap()
            .current_slot
            .is_none()
    );
}

#[test]
fn worktrees_wg9_managed_event_metadata_does_not_include_runtime_secrets() {
    let mut value = json!({"config":{"runner_key_hash":"secret","cwd":"secret"},"binding":{"canonical_directory":"secret"},"native_session_id":"secret","installation_id":"secret"});
    redact(&mut value);
    assert!(!value.to_string().contains("secret"));
}

#[test]
fn worktrees_wg2_plain_create_preserves_extension_compatibility() {
    assert!(
        serde_json::from_value::<Create>(json!({"agent_id":"1","legacy_client_hint":true})).is_ok()
    );
    assert!(serde_json::from_value::<Create>(json!({"agent_id":"1","worktree":null})).is_err());
}

#[test]
fn worktrees_wg9_redact_nested_metadata_and_paths() {
    let mut v = json!({"output":{"cwd":"/state/tree","text":"read /state/tree/file","installation_id":"secret","patch":"private"},"input":{"native_session_id":"id","path":"relative"}});
    scrub(&mut v, &["/state/tree", "secret"]);
    assert_eq!(
        v,
        json!({"output":{"text":"read …/file"},"input":{"path":"relative"}})
    );
}

#[tokio::test]
async fn worktrees_wg9_lost_sponsor_pauses_only_its_instance() {
    let (_dir, s, room, owner, _) = crate::conversations::tests::sponsored_room().await;
    let mut a = members::Entity::find()
        .filter(members::Column::ConversationId.eq(room))
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    let peer = a.id;
    a.id = s.next_id().unwrap().into();
    a.added_by = 2;
    members::Entity::insert(a.clone().into_active_model())
        .exec(&s.db)
        .await
        .unwrap();
    groups::send_message(
        State(s.clone()),
        owner,
        Path(("1".into(), room)),
        Json(
            serde_json::from_value(
                json!({"prompt":"hello","client_id":"cross","agents":[Id::from(a.id)]}),
            )
            .unwrap(),
        ),
    )
    .await
    .unwrap();
    let row = turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(room))
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    let mut t = protected(&s, room).await;
    t.sponsor_id = 2;
    t.chat_agent_id = a.id;
    t.into_active_model()
        .reset_all()
        .update(&s.db)
        .await
        .unwrap();
    crate::entities::workspace_members::Entity::delete_by_id(3_i64)
        .exec(&s.db)
        .await
        .unwrap();
    admission::pause_revoked(&s, &row).await.unwrap();
    assert_eq!(
        members::Entity::find_by_id(a.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap()
            .state,
        "paused"
    );
    assert_eq!(
        members::Entity::find_by_id(peer)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap()
            .state,
        "active"
    );
}

#[tokio::test]
async fn worktrees_wg2_expired_plain_turn_stays_in_the_original_queue() {
    let (_dir, s, room) = crate::conversations::tests::seeded().await;
    let id = crate::conversations::tests::sent(&s, room, "first").await;
    let (mut row, _, _) = run::claim(&s, id).await.unwrap().unwrap();
    row.expires_at = 1;
    row.into_active_model()
        .reset_all()
        .update(&s.db)
        .await
        .unwrap();
    assert_eq!(
        admission::candidates(&s, Some(1)).await.unwrap()[0].id,
        i64::from(id)
    );
    assert!(run::claim(&s, id).await.unwrap().is_none());
    assert_eq!(
        turns::Entity::find_by_id(id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap()
            .state,
        "interrupted"
    );
}

#[tokio::test]
async fn worktrees_wg9_list_never_exposes_source_or_runner_identity() {
    let (_dir, s, room) = crate::conversations::tests::seeded().await;
    let t = protected(&s, room).await;
    let scope = crate::agents::tests::admin(1);
    let Json(result) = list_trees(
        State(s.clone()),
        scope.clone(),
        Path(("1".into(), room)),
        Query(Page {
            refresh_head: None,
            page: None,
            page_size: None,
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        result,
        json!({"items":[{"id":Id::from(t.id),"chat_agent_id":"0","current":true,"host_id":"1","branch":t.branch,"state":"ready","version":1,"head_oid":"b".repeat(40)}],"total":1,"page":1,"page_size":20})
    );
    let mut outsider = scope;
    outsider.user.id = 2.into();
    assert!(
        list_trees(
            State(s),
            outsider,
            Path(("1".into(), room)),
            Query(Page {
                refresh_head: None,
                page: None,
                page_size: None
            })
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn worktrees_wg9_probe_changes_on_authorization_revision() {
    use crate::entities::workspace_roles as roles;
    let (_dir, s, _) = crate::conversations::tests::seeded().await;
    let scope = crate::agents::tests::admin(1);
    let original = authorization(&s.db, &scope).await.unwrap();
    roles::Entity::update_many()
        .col_expr(
            roles::Column::Version,
            sea_orm::sea_query::Expr::value(2_i64),
        )
        .filter(roles::Column::Id.eq(1_i64))
        .exec(&s.db)
        .await
        .unwrap();
    assert_ne!(original, authorization(&s.db, &scope).await.unwrap());
}

#[tokio::test]
async fn worktrees_wg5_index_race_and_legacy_mismatch_are_not_identity_evidence() {
    let (_dir, s, room) = crate::conversations::tests::seeded().await;
    let t = protected(&s, room).await;
    for (status, code) in [
        ("failed", worktree::STALE_PREVIEW),
        ("mismatch", "mismatch"),
        ("mismatch", "unknown"),
        ("failed", "binding_changed"),
    ] {
        let tx = crate::variables::transaction(&s, 1.into()).await.unwrap();
        let answer = worktree::Response {
            status: status.into(),
            error_code: Some(code.into()),
            ..Default::default()
        };
        let err = apply_diff(tx, t.clone(), answer).await.unwrap_err();
        assert_eq!(err.0, StatusCode::CONFLICT);
        let stored = trees::Entity::find_by_id(t.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        if code == "binding_changed" {
            assert_eq!(stored.state, "orphaned");
            assert_eq!(stored.version, t.version + 1);
        } else {
            assert_eq!(stored, t);
        }
    }
}

#[tokio::test]
async fn worktrees_wg6_recheck_uses_retained_branch_evidence_not_stale_head_equality() {
    let (_dir, s, room) = crate::conversations::tests::seeded().await;
    let t = protected(&s, room).await;
    let old = "b".repeat(40);
    let new = "d".repeat(40);
    let actor = crate::agents::tests::admin(1);
    let tx = crate::variables::transaction(&s, actor.workspace_id)
        .await
        .unwrap();
    for recheck in [false, true] {
        let intent =
            json!({"recheck_only":recheck,"expected_head":binding(&t).unwrap()["head_oid"]});
        let req = worker::request(&t, "remove", Some((1, 2, "remove")), Some(intent.clone()));
        if !recheck {
            assert!(req.is_err());
            continue;
        }
        let wire = json!(req.unwrap());
        assert_eq!(wire["recheck_only"], recheck);
        // The Runner uses this OID as an ancestry floor on recheck.
        assert_eq!(wire["expected_head"], old);
    }
    let intent = json!({"recheck_only":true,"expected_head":old});
    let mut op = insert_op(
        &s,
        &tx,
        &actor,
        &t,
        &key(),
        &digest(&intent),
        0,
        "remove",
        intent.clone(),
    )
    .await
    .unwrap();
    worker::claim(&tx, &mut op).await.unwrap();
    ops::Entity::update_many()
        .col_expr(
            ops::Column::State,
            sea_orm::sea_query::Expr::value("issued"),
        )
        .filter(ops::Column::OperationId.eq(op.operation_id))
        .exec(&tx)
        .await
        .unwrap();
    op.state = "issued".into();
    tx.commit().await.unwrap();
    worker::settle(&s, &t, &op, json!({"branch_kept":true,"head_oid":new}))
        .await
        .unwrap();
    let stored = trees::Entity::find_by_id(t.id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.state, "removed");
    assert_eq!(binding(&stored).unwrap()["head_oid"], new);
    let Json(result) = operation(
        State(s),
        actor,
        Path(("1".into(), room, t.id.into(), op.operation_id.into())),
    )
    .await
    .unwrap();
    assert_eq!(result["head_oid"], new);
    assert_eq!(result["recheck_only"], true);
    assert_eq!(result["branch_kept"], true);
}

#[tokio::test]
async fn worktrees_wg9_shared_config_root_blocks_foreign_id_and_cwd_even_across_workspaces() {
    let (_dir, s, room) = crate::conversations::tests::seeded().await;
    let turn = crate::conversations::tests::sent(&s, room, "shared").await;
    let mut row = turns::Entity::find_by_id(turn)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    row.candidate_session = "shared-native-id".into();
    row.into_active_model()
        .reset_all()
        .update(&s.db)
        .await
        .unwrap();
    let tree = protected(&s, room).await;
    for workspace in [1, 2] {
        let mut foreign = crate::hosts::fake::host_row(workspace, 2, "other", "online");
        foreign.runner_key_hash = "d".repeat(64);
        let path = format!("/state/worktrees/1/{}/sub", tree.id);
        assert!(
            admission::protected_native(&s.db, &foreign, "shared-native-id", "")
                .await
                .unwrap()
        );
        assert!(
            admission::protected_native(&s.db, &foreign, "alias", &path)
                .await
                .unwrap()
        );
        assert!(
            !admission::protected_native(&s.db, &foreign, "unrelated", "/ordinary")
                .await
                .unwrap()
        );
        // A legacy channel cannot prove it filters an independently registered root.
        assert!(admission::native_host(&s, &foreign).await.is_err());
    }
    // A checkout can be present before environment validation supplies a binding.
    let mut unbound = tree;
    let path = format!("/other/state/worktrees/1/{}", unbound.id);
    unbound.binding_json = None;
    unbound.state = "failed".into();
    unbound
        .into_active_model()
        .reset_all()
        .update(&s.db)
        .await
        .unwrap();
    let other = crate::hosts::fake::host_row(2, 2, "other", "online");
    for cwd in [&path, &format!("{path}/nested")] {
        assert!(
            admission::protected_native(&s.db, &other, "alias", cwd)
                .await
                .unwrap()
        );
    }
    assert!(
        !admission::protected_native(&s.db, &other, "alias", &format!("{path}0"))
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn worktrees_wg6_remove_cannot_acknowledge_an_unconfirmed_oid() {
    let (_dir, s, room) = crate::conversations::tests::seeded().await;
    let t = protected(&s, room).await;
    let actor = crate::agents::tests::admin(1);
    let tx = crate::variables::transaction(&s, actor.workspace_id)
        .await
        .unwrap();
    let intent = json!({"recheck_only":false,"expected_head":"b".repeat(40)});
    let mut op = insert_op(
        &s,
        &tx,
        &actor,
        &t,
        &key(),
        &digest(&intent),
        0,
        "remove",
        intent.clone(),
    )
    .await
    .unwrap();
    worker::claim(&tx, &mut op).await.unwrap();
    ops::Entity::update_many()
        .col_expr(
            ops::Column::State,
            sea_orm::sea_query::Expr::value("issued"),
        )
        .filter(ops::Column::OperationId.eq(op.operation_id))
        .exec(&tx)
        .await
        .unwrap();
    op.state = "issued".into();
    tx.commit().await.unwrap();
    assert!(
        worker::settle(
            &s,
            &t,
            &op,
            json!({"branch_kept":true,"head_oid":"d".repeat(40)})
        )
        .await
        .is_err()
    );
    let mut forged = op.clone();
    forged.intent_json = json!({"recheck_only":true,"expected_head":"b".repeat(40)}).to_string();
    assert!(
        worker::settle(
            &s,
            &t,
            &forged,
            json!({"branch_kept":true,"head_oid":"d".repeat(40)})
        )
        .await
        .is_err()
    );
    assert!(admission::live(&s.db, &t).await.unwrap().is_some());
    assert_eq!(
        trees::Entity::find_by_id(t.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap(),
        t
    );
}

#[test]
fn worktrees_wg9_clipped_output_every_split() {
    let id = uuid::Uuid::new_v4().simple().to_string();
    let dir = format!("C:\\路径\\{id}/🦀");
    let marker = "\n…[省略 1032192 字节]…\n";
    for spelling in [
        dir.clone(),
        format!(r"C:\\路径\\{id}\/🦀"),
        format!(r"\u0043:\u005C\u8DEF\u5f84\\{id}\u002f\uD83E\uDD80"),
    ] {
        for at in spelling
            .char_indices()
            .map(|(i, _)| i)
            .chain([spelling.len()])
        {
            let (left, right) = spelling.split_at(at);
            let before = "!".repeat(8192 - left.len());
            let after = "!".repeat(8192 - right.len());
            let old = format!("{before}{left}{marker}{right}{after}");
            let expected = format!(
                "{before}{}{marker}{}{after}",
                if left.is_empty() { "" } else { "…" },
                if right.is_empty() { "" } else { "…" }
            );
            let mut event = json!({"output":{"text":old,"diff":old,"truncated":true}});
            scrub(&mut event, &["", "C:", &dir]);
            for key in ["text", "diff"] {
                assert!(event["output"][key] == expected, "{key} split {at}");
            }
        }
    }
}

#[tokio::test]
async fn worktrees_wg9_windows_directories_match_either_slash() {
    let (_dir, s, room) = crate::conversations::tests::seeded().await;
    let turn = crate::conversations::tests::sent(&s, room, "slashes").await;
    let (row, _, _) = run::claim(&s, turn).await.unwrap().unwrap();
    let mut t = protected(&s, room).await;
    let mut src = source(&t).unwrap();
    src["relative_dir"] = json!("nested\\leaf");
    src["cwd"] = json!("D:\\private\\origin");
    t.source_json = src.to_string();
    let mut bound: Value = serde_json::from_str(t.binding_json.as_ref().unwrap()).unwrap();
    bound["binding"]["canonical_directory"] = json!("C:\\hidden\\root\\nested\\leaf");
    t.binding_json = Some(bound.to_string());
    let marker = "\n…[省略 1032192 字节]…\n";
    let tail = "root/nested/leaf";
    let clipped = format!(
        "{}{marker}{tail}{}",
        "!".repeat(8192),
        "!".repeat(8192 - tail.len())
    );
    let mut event = json!({"output":{"truncated":true,"text":clipped},"input":"C:/hidden/root/nested/leaf D:/private/origin"});
    public_event(&mut event, &t, &row).unwrap();
    assert_eq!(event["input"], "… …");
    let text = event["output"]["text"].as_str().unwrap();
    assert!(!text.contains("root") && !text.contains("leaf"));
}

#[test]
fn worktrees_wg9_clipped_output_marker_and_overlap() {
    let marker = "\n…[省略 27 字节]…\n";
    let literal = format!("ab{marker}yz");
    let before = format!("{literal}{}", "!".repeat(8189 - literal.len() - 4));
    let after = "!".repeat(8191 - 4);
    let clipped = format!("{before}abcd{marker}wxyz{after}");
    let mut output = json!({"truncated":true,"text":literal,"diff":clipped});
    scrub(&mut output, &["abc", "cde", "vwx", "xyz", "7", ""]);
    assert_eq!(output["text"], literal.replace('7', "…"));
    assert_eq!(
        output["diff"],
        format!("{}…{marker}…{after}", before.replace('7', "…"))
    );

    let mut unchanged = json!({"truncated":true,"text":clipped,"diff":literal});
    let original = unchanged.clone();
    scrub(&mut unchanged, &["/private", "q"]);
    assert_eq!(unchanged, original);

    let mut short = json!({"truncated":true,"text":clipped});
    scrub(&mut short, &["d", "w"]);
    assert_eq!(short["text"], format!("{before}abc…{marker}…xyz{after}"));
}

#[test]
fn worktrees_wg9_long_unclipped_text_is_preserved() {
    let line = "!".repeat(1024 * 1024);
    let mut output = json!({"text":line,"truncated":false});
    scrub(&mut output, &["/private", "q", ""]);
    assert_eq!(output["text"], line);
}

#[test]
fn worktrees_wg9_escaped_text_every_stream_split() {
    let text = r"start C:\\a\/\u8Def\uD83E\uDD80!";
    for at in 0..=text.len() {
        let mut pending = text[..at].to_owned();
        let mut visible = filter_text(&mut pending, &["C:\\a/路🦀"], false);
        pending.push_str(&text[at..]);
        visible.push_str(&filter_text(&mut pending, &["C:\\a/路🦀"], true));
        assert_eq!(visible, "start …!");
    }
}

#[test]
fn worktrees_wg9_every_split_of_overlapping_unicode_secrets() {
    let secrets = ["/路径/服务", "/路径", "native-session"];
    let original = "start /路径/服务 and native-session then /路";
    for (at, _) in original.char_indices() {
        let mut pending = String::new();
        let mut public = String::new();
        for part in [&original[..at], &original[at..]] {
            pending.push_str(part);
            public.push_str(&filter_text(&mut pending, &secrets, false));
            assert!(!public.contains("/路径"));
            assert!(!public.contains("native-session"));
        }
        public.push_str(&filter_text(&mut pending, &secrets, true));
        assert_eq!(public, "start … and … then /路");
        assert!(pending.is_empty());
    }
}

#[tokio::test]
async fn p1_commit_worktrees_wg9_text_stream_fenced_flush_and_plain_wire() {
    use crate::entities::ai_chat_messages as chat;
    use ferry_protocol::agent::{Event, Outcome};
    for end in [
        "finished",
        "cancel",
        "stop",
        "error",
        "disconnect",
        "expired",
        "plain",
    ] {
        let (_dir, s, room) = crate::conversations::tests::seeded().await;
        let id = crate::conversations::tests::sent(&s, room, "stream").await;
        let (row, _, owner) = run::claim(&s, id).await.unwrap().unwrap();
        let tree = if end == "plain" {
            None
        } else {
            Some(protected(&s, room).await)
        };
        let dir = format!(
            "/state/worktrees/1/{}/sub",
            tree.as_ref().map_or(7, |t| t.id)
        );
        let recycle_dir = dir.replace("/worktrees/", "/worktree-recycle/");
        let mut inputs = Vec::new();
        for (item, text, replace, parent) in [
            ("a", "开始 /state/work", false, None),
            ("b", "obsolete /sta", false, None),
            ("a", "native-", false, Some("child")),
            ("a", &dir["/state/work".len()..], false, None),
            ("b", "final /sta", true, None),
            ("a", "session!", false, Some("child")),
            ("a", " native-", false, None),
            ("a", "session! /state/worktree-", false, None),
            ("a", &recycle_dir["/state/worktree-".len()..], false, None),
            ("a", " /sta", false, None),
        ] {
            inputs.push(Event::Text {
                item_id: item.into(),
                text: text.into(),
                replace,
                parent_item_id: parent.map(str::to_owned),
            });
        }
        if end == "finished" {
            inputs.push(Event::Finished {
                outcome: Outcome::Completed,
                usage: None,
                cause: None,
                resets_at: None,
            });
        }
        let original = inputs.iter().map(|e| json!(e)).collect::<Vec<_>>();
        for event in inputs {
            if tree.is_none() {
                run::append(&s, &row, &owner, event).await.unwrap();
                continue;
            }
            let (tx, mut current, mut c) = run::leased(&s, &row, &owner).await.unwrap();
            current.candidate_session = "native-session".into();
            run::record_event(&s, &tx, &mut current, &mut c, tree.as_ref(), event, false)
                .await
                .unwrap();
            assert_eq!(view_turn(&current)["usage"], Value::Null);
            run::save_turn(&tx, current, true, &owner, row.version)
                .await
                .unwrap();
            c.into_active_model().reset_all().update(&tx).await.unwrap();
            tx.commit().await.unwrap();
        }
        match end {
            "cancel" | "error" => run::finish(
                &s,
                &row,
                &owner,
                Some(if end == "cancel" {
                    Outcome::Cancelled
                } else {
                    Outcome::Failed
                }),
                "",
                true,
            )
            .await
            .unwrap(),
            "stop" => {
                let mut wakes = s.subscribe_conversation(room.into());
                cancel(
                    State(s.clone()),
                    crate::agents::tests::admin(1),
                    Path(("1".into(), room, id)),
                )
                .await
                .unwrap();
                assert_wakes(&mut wakes, 1);
            }
            "disconnect" => {
                assert!(run::finish(&s, &row, &owner, None, "", true).await.is_err());
            }
            "expired" => {
                let mut expired = turns::Entity::find_by_id(id)
                    .one(&s.db)
                    .await
                    .unwrap()
                    .unwrap();
                expired.expires_at = db::now() - 76000;
                expired
                    .clone()
                    .into_active_model()
                    .reset_all()
                    .update(&s.db)
                    .await
                    .unwrap();
                assert!(run::leased(&s, &row, &owner).await.is_err());
                // Even without a reachable host, takeover seals the old stream only once.
                use futures::FutureExt;
                let mut wakes = s.subscribe_conversation(room.into());
                for expected in [Some(Some(crate::state::WakeKind::Event)), None] {
                    let _ = worker::recover_turn(&s, &expired).await;
                    assert_eq!(wakes.recv().now_or_never(), expected);
                    assert_wakes(&mut wakes, 0);
                }
            }
            _ => (),
        }
        let events = events::Entity::find()
            .filter(events::Column::TurnId.eq(id))
            .order_by_asc(events::Column::Sequence)
            .all(&s.db)
            .await
            .unwrap()
            .into_iter()
            .map(|e| serde_json::from_str::<Value>(&e.payload).unwrap())
            .collect::<Vec<_>>();
        let reply = chat::Entity::find()
            .filter(chat::Column::TurnId.eq(id))
            .filter(chat::Column::Role.eq("assistant"))
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        if end == "plain" {
            assert_eq!(events, original);
            assert_eq!(
                reply.prompt,
                format!("开始 {dir} native-session! {recycle_dir} /sta\n\nfinal /sta")
            );
            continue;
        }
        let mut items = std::collections::HashMap::<(String, bool), String>::new();
        for event in &events {
            if let Some(text) = event["text"].as_str() {
                let value = items
                    .entry((
                        event["item_id"].as_str().unwrap().to_owned(),
                        event.get("parent_item_id").is_some(),
                    ))
                    .or_default();
                if event["replace"] == true {
                    value.clear();
                }
                value.push_str(text);
                assert!(
                    !value.contains(&dir)
                        && !value.contains(&recycle_dir)
                        && !value.contains("native-session")
                );
            }
        }
        assert_eq!(items[&("a".into(), false)], "开始 … …! … /sta");
        assert_eq!(items[&("b".into(), false)], "final /sta");
        assert_eq!(items[&("a".into(), true)], "…!");
        assert_eq!(reply.prompt, "开始 … …! … /sta\n\nfinal /sta");
        assert_eq!(
            turns::Entity::find_by_id(id)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap()
                .usage,
            "null"
        );
        if end == "finished" {
            assert_eq!(events.last(), original.last());
        }
    }
}

#[tokio::test]
async fn worktrees_r10_legacy_delete_replays_before_remapping_and_reports_exact_intent() {
    let (_dir, s, room) = crate::conversations::tests::seeded().await;
    let t = protected(&s, room).await;
    let scope = crate::agents::tests::admin(1);
    let request = key();
    let wt = Id::from(t.id);
    let hash = digest(
        &json!([scope.workspace_id,scope.user.id,"DELETE",room,wt,"remove",1,{"recheck_only":false},null,true]),
    );
    let tx = crate::variables::transaction(&s, 1.into()).await.unwrap();
    let mut op = insert_op(
        &s,
        &tx,
        &scope,
        &t,
        &request,
        &hash,
        0,
        "remove",
        json!({"recheck_only":false,"expected_head":"b".repeat(40)}),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let body = || Remove {
        request_id: request.clone(),
        version: 1,
        confirm: true,
        recheck_only: false,
    };
    let path = || Path(("1".into(), room, wt));
    let (status, Json(v)) = remove_tree(State(s.clone()), scope.clone(), path(), Json(body()))
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["action"], "remove");
    assert_eq!(v["recheck_only"], false);
    let Json(page) = list_trees(
        State(s.clone()),
        scope.clone(),
        Path(("1".into(), room)),
        Query(Page {
            page: None,
            page_size: None,
            refresh_head: None,
        }),
    )
    .await
    .unwrap();
    assert_eq!(page["items"][0]["operation"], v);
    let Json(detail) = operation(
        State(s.clone()),
        scope.clone(),
        Path(("1".into(), room, wt, op.operation_id.into())),
    )
    .await
    .unwrap();
    assert_eq!(detail, v);
    assert!(
        remove_tree(
            State(s.clone()),
            scope.clone(),
            path(),
            Json(Remove {
                recheck_only: true,
                ..body()
            })
        )
        .await
        .is_err()
    );
    assert!(
        recycle(
            State(s.clone()),
            scope.clone(),
            path(),
            Json(Confirm {
                request_id: request,
                version: 1,
                confirm: true
            })
        )
        .await
        .is_err()
    );
    op.intent_json = "{}".into();
    assert!(summary(&t, &op).unwrap().get("recheck_only").is_none());
    op.intent_json = json!({"recheck_only":true}).to_string();
    assert_eq!(summary(&t, &op).unwrap()["recheck_only"], true);
    op.action = "recycle".into();
    assert!(summary(&t, &op).unwrap().get("recheck_only").is_none());
    assert_eq!(
        new_action("remove", &json!({"recheck_only":false})),
        "recycle"
    );
    assert_eq!(
        new_action("remove", &json!({"recheck_only":true})),
        "remove"
    );
    assert!(
        serde_json::from_value::<Confirm>(
            json!({"request_id":key(),"confirm":true,"version":1,"recheck_only":false})
        )
        .is_err()
    );
}

#[tokio::test]
async fn worktrees_r5_r6_move_receipts_merge_freeze_never_rebind_or_release_on_uncertainty() {
    for (action, initial, moving, success) in [
        ("recycle", "ready", "recycling", "recycled"),
        ("restore", "recycled", "restoring", "ready"),
    ] {
        for ok in [true, false] {
            let (_dir, s, room, _, _) = crate::conversations::tests::sponsored_room().await;
            let member = members::Entity::find()
                .filter(members::Column::ConversationId.eq(room))
                .one(&s.db)
                .await
                .unwrap()
                .unwrap();
            let mut t = protected(&s, room).await;
            t.chat_agent_id = member.id;
            t.state = initial.into();
            if action == "restore" {
                t.current_slot = None;
                let mut src = source(&t).unwrap();
                src["stopped"] = json!(true);
                t.source_json = src.to_string();
            }
            let scope = crate::agents::tests::admin(1);
            let tx = crate::variables::transaction(&s, 1.into()).await.unwrap();
            let mut intent = json!({});
            stage(&mut t, action, &mut intent).unwrap();
            assert_eq!(t.state, moving);
            assert_eq!(intent["expected_head"], "b".repeat(40));
            assert_eq!(intent["version"], 1);
            assert_eq!(intent["original_state"], initial);
            let mut op = insert_op(
                &s,
                &tx,
                &scope,
                &t,
                &key(),
                &digest(&intent),
                0,
                action,
                intent.clone(),
            )
            .await
            .unwrap();
            touch(&tx, &mut t, 1).await.unwrap();
            worker::claim(&tx, &mut op).await.unwrap();
            let wire = json!(
                worker::request(
                    &t,
                    action,
                    Some((op.operation_id, op.version, action)),
                    Some(intent)
                )
                .unwrap()
            );
            assert_eq!(wire["expected_head"], "b".repeat(40));
            assert_eq!(wire["operation"], action);
            assert!(wire.get("version").is_none());
            assert_eq!(wire["fingerprint"].as_str().unwrap().len(), 64);
            op.state = "issued".into();
            ops::Entity::update_many()
                .col_expr(
                    ops::Column::State,
                    sea_orm::sea_query::Expr::value("issued"),
                )
                .filter(ops::Column::OperationId.eq(op.operation_id))
                .exec(&tx)
                .await
                .unwrap();
            let mut frozen = t.clone();
            let mut src = source(&frozen).unwrap();
            if action == "recycle" {
                src["removing"] = json!(true);
                src["turn_ids"] = json!(["9"]);
                frozen.source_json = src.to_string();
                touch(&tx, &mut frozen, 1).await.unwrap();
            }
            tx.commit().await.unwrap();
            assert!(requires_recycle(&s.db, t.id).await.unwrap());
            assert!(admission::native_requires_recycle(&s.db).await.unwrap());
            for bad in [
                json!({"head_oid":"d".repeat(40),"branch_kept":false}),
                json!({"branch_kept":true}),
                json!({"error_code":"unknown"}),
                json!({"error_code":"unrecognized"}),
                json!({"error_code":"busy"}),
                json!({"head_oid":"d".repeat(40),"branch_kept":true,"error_code":"unsafe"}),
            ] {
                assert!(worker::settle(&s, &t, &op, bad).await.is_err());
                assert!(admission::live(&s.db, &t).await.unwrap().is_some());
            }
            let result = if ok {
                json!({"head_oid":"d".repeat(40),"branch_kept":true})
            } else {
                json!({"error_code":"occupied"})
            };
            worker::settle(&s, &t, &op, result.clone()).await.unwrap();
            assert!(worker::settle(&s, &t, &op, result).await.is_err());
            let stored = trees::Entity::find_by_id(t.id)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(stored.state, if ok { success } else { initial });
            assert_eq!(stored.current_slot, t.current_slot);
            assert_eq!(
                members::Entity::find_by_id(member.id)
                    .one(&s.db)
                    .await
                    .unwrap()
                    .unwrap(),
                member
            );
            assert_eq!(stored.source_json, frozen.source_json);
            assert_eq!(stored.version, frozen.version + 1);
            assert_eq!(
                binding(&stored).unwrap()["head_oid"],
                if ok { "d" } else { "b" }.repeat(40)
            );
            assert!(admission::live(&s.db, &stored).await.unwrap().is_none());
            let saved = ops::Entity::find_by_id(op.operation_id)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap();
            if ok {
                assert_eq!(
                    decode(saved.result_json.as_deref().unwrap()).unwrap()["fast_forward"],
                    true
                );
            } else {
                assert_eq!(saved.error_code.as_deref(), Some("occupied"));
            }
            let c = conversations::Entity::find_by_id(room)
                .one(&s.db)
                .await
                .unwrap()
                .unwrap();
            assert!(!c.binding.contains("/state/worktrees"));
        }
    }
}

#[tokio::test]
async fn worktrees_r6_head_refresh_keeps_prior_evidence_and_checks_target() {
    let (_dir, s, room) = crate::conversations::tests::seeded().await;
    let mut t = protected(&s, room).await;
    let actor = crate::agents::tests::admin(1);
    let bad = Page {
        page: Some(2),
        page_size: Some(1),
        refresh_head: Some(t.id.to_string()),
    };
    assert!(
        list_trees(
            State(s.clone()),
            actor,
            Path(("1".into(), room)),
            Query(bad)
        )
        .await
        .is_err()
    );
    for state in ["ready", "recycled"] {
        t.state = state.into();
        let tx = crate::variables::transaction(&s, 1.into()).await.unwrap();
        let wire = json!(worker::request(&t, "head", None, None).unwrap());
        assert_eq!(wire["operation"], "head");
        assert!(wire.get("operation_id").is_none());
        assert!(wire.get("expected_head").is_none());
        let version = t.version;
        let prior = t.clone();
        for reason in ["diverged", "mismatch", "missing", "stale_preview"] {
            let response = worktree::Response {
                status: "failed".into(),
                error_code: Some(reason.into()),
                ..Default::default()
            };
            assert!(apply_head(&tx, &mut t, &response).await.is_err());
            assert_eq!(prior, t);
        }
        let next = if state == "ready" { "d" } else { "e" }.repeat(40);
        let response = worktree::Response {
            status: "ok".into(),
            head_oid: Some(next.clone()),
            ..Default::default()
        };
        apply_head(&tx, &mut t, &response).await.unwrap();
        apply_head(&tx, &mut t, &response).await.unwrap();
        assert_eq!(binding(&t).unwrap()["head_oid"], next);
        assert_eq!(t.version, version + 1);
        assert!(admission::live(&tx, &t).await.unwrap().is_none());
        tx.commit().await.unwrap();
        let Json(page) = list_trees(
            State(s.clone()),
            crate::agents::tests::admin(1),
            Path(("1".into(), room)),
            Query(Page {
                page: None,
                page_size: None,
                refresh_head: None,
            }),
        )
        .await
        .unwrap();
        assert_eq!(page["items"][0]["head_oid"], next);
        assert_eq!(page["items"][0]["version"], version + 1);
    }
}

#[tokio::test]
async fn worktrees_r7_historical_owner_requires_loss_of_sponsor_access() {
    use crate::entities::ai_chat_members as people;
    let (_dir, s, room, owner, other) = crate::conversations::tests::sponsored_room().await;
    let mut t = protected(&s, room).await;
    t.chat_agent_id = members::Entity::find()
        .filter(members::Column::ConversationId.eq(room))
        .one(&s.db)
        .await
        .unwrap()
        .unwrap()
        .id;
    t.sponsor_id = 2;
    for action in ["head", "restore", "remove", "recycle", "orphan_evidence"] {
        assert!(manage(&s.db, &owner, &t, action).await.is_err());
    }
    t.current_slot = None;
    assert!(manage(&s.db, &owner, &t, "restore").await.is_err());
    use crate::entities::{users, workspace_members};
    use sea_orm::sea_query::Expr;
    for active in [0_i32, 1] {
        users::Entity::update_many()
            .col_expr(users::Column::Active, Expr::value(active))
            .filter(users::Column::Id.eq(2_i64))
            .exec(&s.db)
            .await
            .unwrap();
        assert_eq!(
            manage(&s.db, &owner, &t, "restore").await.is_ok(),
            active == 0
        );
    }
    for state in ["inactive", "active"] {
        workspace_members::Entity::update_many()
            .col_expr(workspace_members::Column::State, Expr::value(state))
            .filter(workspace_members::Column::Id.eq(3_i64))
            .exec(&s.db)
            .await
            .unwrap();
        assert_eq!(
            manage(&s.db, &owner, &t, "restore").await.is_ok(),
            state != "active"
        );
    }
    people::Entity::delete_many()
        .filter(people::Column::ConversationId.eq(room))
        .filter(people::Column::UserId.eq(2_i64))
        .exec(&s.db)
        .await
        .unwrap();
    for action in ["head", "restore", "remove", "recycle", "orphan_evidence"] {
        manage(&s.db, &owner, &t, action).await.unwrap();
        assert!(manage(&s.db, &other, &t, action).await.is_err());
        let mut revoked = owner.clone();
        revoked.permissions.remove("hosts.files");
        assert!(manage(&s.db, &revoked, &t, action).await.is_err());
    }
    assert!(manage(&s.db, &owner, &t, "diff").await.is_err());
    assert!(manage(&s.db, &owner, &t, "commit").await.is_err());
}

#[tokio::test]
async fn worktrees_r10_first_delivery_rejects_unknown_state_and_action() {
    let (_dir, s, room) = crate::conversations::tests::seeded().await;
    let mut t = protected(&s, room).await;
    let tx = crate::variables::transaction(&s, 1.into()).await.unwrap();
    let scope = crate::agents::tests::admin(1);
    assert!(
        insert_op(&s, &tx, &scope, &t, &key(), &key(), 0, "purge", json!({}))
            .await
            .is_err()
    );
    let mut op = insert_op(&s, &tx, &scope, &t, &key(), &key(), 0, "commit", json!({}))
        .await
        .unwrap();
    op.action = "purge".into();
    op.clone()
        .into_active_model()
        .reset_all()
        .update(&tx)
        .await
        .unwrap();
    assert!(worker::claim(&tx, &mut op).await.is_err());
    assert!(worker::request(&t, "purge", Some((op.operation_id, 1, "purge")), None).is_err());
    t.state = "purging".into();
    for action in ["commit", "recycle", "restore", "remove", "head", "diff"] {
        assert!(exclusive(&tx, &t, action).await.is_err());
    }
    assert!(admission::live(&tx, &t).await.unwrap().is_some());
}

#[tokio::test]
async fn worktrees_r7_frozen_denial_archive_and_unknown_occupancy() {
    let (_dir, s, room) = crate::conversations::tests::seeded().await;
    let turn = crate::conversations::tests::sent(&s, room, "freeze").await;
    let (row, _, owner) = run::claim(&s, turn).await.unwrap().unwrap();
    run::append(
        &s,
        &row,
        &owner,
        ferry_protocol::agent::Event::Approval {
            parent_item_id: None,
            request_id: "pending".into(),
            tool: "Write".into(),
            input: json!({}),
        },
    )
    .await
    .unwrap();
    let mut t = protected(&s, room).await;
    let mut src = source(&t).unwrap();
    src["removing"] = json!(true);
    src["turn_ids"] = json!([turn]);
    t.source_json = src.to_string();
    t.clone()
        .into_active_model()
        .reset_all()
        .update(&s.db)
        .await
        .unwrap();
    let scope = crate::agents::tests::admin(1);
    cancel(
        State(s.clone()),
        scope.clone(),
        Path(("1".into(), room, turn)),
    )
    .await
    .unwrap();
    let decision = |allow| {
        decide(
            State(s.clone()),
            scope.clone(),
            Path(("1".into(), room, turn)),
            Json(Decision {
                request_id: "pending".into(),
                allow,
            }),
        )
    };
    assert!(decision(true).await.is_err());
    decision(false).await.unwrap();
    let current = find(&s.db, &scope, room).await.unwrap();
    update(
        State(s.clone()),
        scope.clone(),
        Path(("1".into(), room)),
        Json(Update {
            title: current.title,
            state: "archived".into(),
            version: current.version,
        }),
    )
    .await
    .unwrap();
    assert_eq!(find(&s.db, &scope, room).await.unwrap().state, "archived");
    let stopped = turns::Entity::find_by_id(turn)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stopped.state, "stopping");
    assert_eq!(
        serde_json::from_str::<Value>(&stopped.decisions).unwrap()["pending"]["decision"],
        false
    );
    assert!(
        admission::host_free(&s.db, 1.into(), 1.into())
            .await
            .is_err()
    );
    assert!(exclusive(&s.db, &t, "recycle").await.is_err());
}

#[tokio::test]
async fn worktrees_r9_legacy_unissued_delete_fails_without_delivery() {
    let (_dir, s, room) = crate::conversations::tests::seeded().await;
    let t = protected(&s, room).await;
    let scope = crate::agents::tests::admin(1);
    let tx = crate::variables::transaction(&s, 1.into()).await.unwrap();
    let mut op = insert_op(
        &s,
        &tx,
        &scope,
        &t,
        &key(),
        &digest(&json!(false)),
        0,
        "remove",
        json!({"recheck_only":false,"expected_head":"b".repeat(40)}),
    )
    .await
    .unwrap();
    worker::claim(&tx, &mut op).await.unwrap();
    tx.commit().await.unwrap();
    worker::process(&s, t.clone(), op.clone(), None)
        .await
        .unwrap();
    let stored = ops::Entity::find_by_id(op.operation_id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.state, "failed");
    assert_eq!(stored.active_slot, None);
    assert_eq!(
        trees::Entity::find_by_id(t.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap()
            .state,
        "ready"
    );
}

#[test]
fn worktrees_r5_move_inspect_requires_compatible_phase_and_receipt() {
    for action in ["recycle", "restore"] {
        let result = json!({"head_oid":"a".repeat(40),"branch_kept":true});
        let packet = |phase: &str| json!({"original":action,"phase":phase,"outcome":"ended","result":result});
        assert_eq!(evidence(&packet("finish")), Some(result.clone()));
        assert_eq!(
            evidence(
                &json!({"original":action,"phase":"reserved","outcome":"ended","result":{"error_code":"occupied"}})
            ),
            Some(json!({"error_code":"occupied"}))
        );
        assert!(
            evidence(
                &json!({"original":"remove","phase":"finish","outcome":"ended","result":result})
            )
            .is_none()
        );
        for wrong in [
            "reserved", "lock", "rename", "relink", "unlock", "ref", "checkout", "erase", "unknown",
        ] {
            assert!(evidence(&packet(wrong)).is_none());
        }
        assert!(
            evidence(
                &json!({"original":action,"phase":"rename","outcome":"unknown","result":result})
            )
            .is_none()
        );
    }
}

#[tokio::test]
async fn worktrees_r10_recycle_state_alone_prevents_downgrade_and_stale_import() {
    let (_dir, s, room) = crate::conversations::tests::seeded().await;
    let mut t = protected(&s, room).await;
    assert!(!requires_recycle(&s.db, t.id).await.unwrap());
    let other = crate::hosts::fake::host_row(2, 2, "other", "online");
    let installation = key();
    admission::native_origin(&s.db, &other, Some((&installation, false)))
        .await
        .unwrap();
    for state in ["recycling", "recycled", "restoring"] {
        t.state = state.into();
        t.clone()
            .into_active_model()
            .reset_all()
            .update(&s.db)
            .await
            .unwrap();
        assert!(requires_recycle(&s.db, t.id).await.unwrap());
        assert!(
            admission::native_origin(&s.db, &other, Some((&installation, false)))
                .await
                .is_err()
        );
        admission::native_origin(&s.db, &other, Some((&installation, true)))
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn worktrees_r7_unknown_or_orphaned_member_remains_current() {
    let (_dir, s, room, owner, _) = crate::conversations::tests::sponsored_room().await;
    let member = members::Entity::find()
        .filter(members::Column::ConversationId.eq(room))
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    let mut t = protected(&s, room).await;
    t.chat_agent_id = member.id;
    t.agent_id = member.agent_id;
    t.sponsor_id = member.added_by;
    for state in ["purging", "orphaned"] {
        t.state = state.into();
        t.clone()
            .into_active_model()
            .reset_all()
            .update(&s.db)
            .await
            .unwrap();
        let tx = crate::variables::transaction(&s, 1.into()).await.unwrap();
        assert!(
            membership::detach(&s, &owner, tx, room, std::slice::from_ref(&member), None)
                .await
                .is_err()
        );
        assert_eq!(
            admission::current(&s.db, t.conversation_id, member.id)
                .await
                .unwrap(),
            Some(t.clone())
        );
    }
}

#[tokio::test]
async fn worktrees_r7_inactive_room_blocks_commit_but_not_management() {
    let (_dir, s, room) = crate::conversations::tests::seeded().await;
    let t = protected(&s, room).await;
    conversations::Entity::update_many()
        .col_expr(
            conversations::Column::State,
            sea_orm::sea_query::Expr::value("archived"),
        )
        .filter(conversations::Column::Id.eq(room))
        .exec(&s.db)
        .await
        .unwrap();
    assert!(exclusive(&s.db, &t, "commit").await.is_err());
    exclusive(&s.db, &t, "recycle").await.unwrap();
}

#[tokio::test]
async fn worktrees_r9_recheck_without_binding_requires_consistent_branch_evidence() {
    for kept in [false, true] {
        let (_dir, s, room) = crate::conversations::tests::seeded().await;
        let mut t = protected(&s, room).await;
        t.state = "failed".into();
        t.binding_json = None;
        let tx = crate::variables::transaction(&s, 1.into()).await.unwrap();
        let mut intent = json!({"recheck_only":true});
        stage(&mut t, "remove", &mut intent).unwrap();
        let mut op = insert_op(
            &s,
            &tx,
            &crate::agents::tests::admin(1),
            &t,
            &key(),
            &digest(&intent),
            0,
            "remove",
            intent.clone(),
        )
        .await
        .unwrap();
        touch(&tx, &mut t, 1).await.unwrap();
        worker::claim(&tx, &mut op).await.unwrap();
        let wire = json!(
            worker::request(
                &t,
                "remove",
                Some((op.operation_id, op.version, "remove")),
                Some(intent)
            )
            .unwrap()
        );
        assert_eq!(wire["recheck_only"], true);
        assert!(wire.get("binding").is_none() && wire.get("expected_head").is_none());
        op.state = "issued".into();
        ops::Entity::update_many()
            .col_expr(
                ops::Column::State,
                sea_orm::sea_query::Expr::value("issued"),
            )
            .filter(ops::Column::OperationId.eq(op.operation_id))
            .exec(&tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        for bad in [
            json!({"branch_kept":true}),
            json!({"branch_kept":false,"head_oid":"e".repeat(40)}),
            json!({"branch_kept":true,"head_oid":"e".repeat(64)}),
        ] {
            assert!(worker::settle(&s, &t, &op, bad).await.is_err());
            assert!(admission::live(&s.db, &t).await.unwrap().is_some());
        }
        let mut result = json!({"branch_kept":kept});
        if kept {
            result["head_oid"] = json!("e".repeat(40));
        }
        worker::settle(&s, &t, &op, result.clone()).await.unwrap();
        let removed = trees::Entity::find_by_id(t.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(removed.state, "removed");
        assert_eq!(removed.current_slot, Some(1));
        assert!(removed.binding_json.is_none());
        let Json(page) = list_trees(
            State(s.clone()),
            crate::agents::tests::admin(1),
            Path(("1".into(), room)),
            Query(Page {
                page: None,
                page_size: None,
                refresh_head: None,
            }),
        )
        .await
        .unwrap();
        assert_eq!(page["items"][0]["head_oid"], result["head_oid"]);
        let saved = ops::Entity::find_by_id(op.operation_id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            summary(&removed, &saved).unwrap()["head_oid"],
            result["head_oid"]
        );
        assert_eq!(summary(&removed, &saved).unwrap()["branch_kept"], kept);
    }
}

#[tokio::test]
async fn worktrees_r7_cancel_removal_fences_waiting_delete_and_preserves_stops() {
    let (_dir, s, room, owner, other) = crate::conversations::tests::sponsored_room().await;
    let a = members::Entity::find()
        .filter(members::Column::ConversationId.eq(room))
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    let path = || Path(("1".into(), room, Id::from(a.id)));
    let check_views = |flag: bool| {
        let state = s.clone();
        let scope = owner.clone();
        async move {
            let Json(v) = Box::pin(detail(
                State(state.clone()),
                scope.clone(),
                Path(("1".into(), room)),
            ))
            .await
            .unwrap();
            let Json(page) = Box::pin(list_trees(
                State(state),
                scope,
                Path(("1".into(), room)),
                Query(Page {
                    page: None,
                    page_size: None,
                    refresh_head: None,
                }),
            ))
            .await
            .unwrap();
            for entry in [&v["agents"][0], &page["items"][0]] {
                assert!(entry.is_object());
                assert_eq!(entry.get("removing").cloned(), flag.then_some(json!(true)));
            }
        }
    };
    for client in ["first", "queued"] {
        groups::send_message(
            State(s.clone()),
            owner.clone(),
            Path(("1".into(), room)),
            Json(
                serde_json::from_value(
                    json!({"prompt":"hello","client_id":client,"agents":[Id::from(a.id)]}),
                )
                .unwrap(),
            ),
        )
        .await
        .unwrap();
    }
    let rows = turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(room))
        .order_by_asc(turns::Column::Id)
        .all(&s.db)
        .await
        .unwrap();
    let (running, _, _) = run::claim(&s, rows[0].id.into()).await.unwrap().unwrap();
    let mut t = protected(&s, room).await;
    t.chat_agent_id = a.id;
    t.clone()
        .into_active_model()
        .reset_all()
        .update(&s.db)
        .await
        .unwrap();
    let cancel = |scope: Scope, agent: Id, version: i64, confirm: bool| {
        room_agents::cancel_removal(
            State(s.clone()),
            scope,
            Path(("1".into(), room, agent)),
            Json(
                serde_json::from_value(
                    json!({"worktree_id":Id::from(t.id),"version":version,"confirm":confirm}),
                )
                .unwrap(),
            ),
        )
    };
    let member = Id::from(a.id);
    assert_eq!(
        cancel(owner.clone(), 0.into(), 1, true)
            .await
            .unwrap_err()
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        cancel(owner.clone(), member, 1, true).await.unwrap_err().0,
        StatusCode::CONFLICT
    );
    let current = || async {
        admission::current(&s.db, t.conversation_id, a.id)
            .await
            .unwrap()
            .unwrap()
    };
    let remove = room_agents::remove(State(s.clone()), owner.clone(), path());
    let resume = std::sync::Arc::new(tokio::sync::Notify::new());
    let mut remove = Box::pin(membership::RESUME_AFTER_FREEZE.scope(resume.clone(), remove));
    let wait_for_freeze = async {
        loop {
            let tree = current().await;
            if source(&tree).unwrap()["removing"] == true {
                break tree;
            }
            tokio::task::yield_now().await;
        }
    };
    let frozen = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::select! {
            result = &mut remove => panic!("premature removal: {result:?}"),
            tree = wait_for_freeze => tree,
        }
    })
    .await
    .unwrap();
    // DELETE is parked before its first stop query, so these reads and
    // cancellation can use the only SQLite connection.
    check_views(true).await;
    assert_eq!(
        cancel(other.clone(), member, frozen.version, true)
            .await
            .unwrap_err()
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        cancel(owner.clone(), member, t.version, true)
            .await
            .unwrap_err()
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        cancel(owner.clone(), member, frozen.version, false)
            .await
            .unwrap_err()
            .0,
        StatusCode::BAD_REQUEST
    );
    let stopping = turns::Entity::find_by_id(running.id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stopping.state, "stopping");
    let before = find(&s.db, &owner, room).await.unwrap();
    let assert_busy = |e: ApiError| {
        assert_eq!(e.0, StatusCode::CONFLICT);
        assert_eq!(e.2.unwrap().key, "conversationExecution.busy");
    };
    assert_busy(
        cancel(owner.clone(), member, frozen.version, true)
            .await
            .unwrap_err(),
    );
    assert_eq!(current().await, frozen);
    assert_eq!(
        turns::Entity::find_by_id(running.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap(),
        stopping
    );
    let mut ended = stopping;
    ended.state = "interrupted".into();
    ended
        .clone()
        .into_active_model()
        .reset_all()
        .update(&s.db)
        .await
        .unwrap();
    assert_busy(
        cancel(owner.clone(), member, frozen.version, true)
            .await
            .unwrap_err(),
    );
    assert_eq!(current().await, frozen);
    ended.lease_owner.clear();
    ended
        .clone()
        .into_active_model()
        .reset_all()
        .update(&s.db)
        .await
        .unwrap();
    let Json(answer) = cancel(owner.clone(), member, frozen.version, true)
        .await
        .unwrap();
    assert_eq!(answer, json!({"removing":false,"version":frozen.version+1}));
    assert_eq!(
        find(&s.db, &owner, room).await.unwrap().version,
        before.version + 1
    );
    let after = current().await;
    let mut expected = source(&frozen).unwrap();
    expected["removing"] = json!(false);
    assert_eq!(source(&after).unwrap(), expected);
    assert_eq!(after.version, frozen.version + 1);
    assert_eq!(after.current_slot, Some(1));
    assert_eq!(
        turns::Entity::find_by_id(running.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap(),
        ended
    );
    assert_eq!(
        turns::Entity::find_by_id(rows[1].id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap()
            .state,
        "cancelled"
    );
    admission::tree_idle(&s.db, &after, false).await.unwrap();
    check_views(false).await;
    resume.notify_one();
    let result = tokio::time::timeout(Duration::from_secs(10), remove)
        .await
        .unwrap();
    assert_eq!(result.unwrap_err().0, StatusCode::CONFLICT);
    assert_eq!(
        members::Entity::find_by_id(a.id)
            .one(&s.db)
            .await
            .unwrap()
            .unwrap(),
        a
    );
    assert_eq!(
        room_agents::remove(State(s.clone()), owner.clone(), path())
            .await
            .unwrap(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        cancel(owner.clone(), member, t.version + 1, true)
            .await
            .unwrap_err()
            .0,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn worktrees_r7_cancel_refuses_live_operation() {
    let (_dir, s, room, owner, _) = crate::conversations::tests::sponsored_room().await;
    let a = members::Entity::find()
        .filter(members::Column::ConversationId.eq(room))
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    let mut t = protected(&s, room).await;
    t.chat_agent_id = a.id;
    let tx = crate::variables::transaction(&s, 1.into()).await.unwrap();
    let mut intent = json!({});
    stage(&mut t, "recycle", &mut intent).unwrap();
    let mut op = insert_op(&s, &tx, &owner, &t, &key(), &key(), 0, "recycle", intent)
        .await
        .unwrap();
    touch(&tx, &mut t, 1).await.unwrap();
    worker::claim(&tx, &mut op).await.unwrap();
    tx.commit().await.unwrap();
    let path = || Path(("1".into(), room, Id::from(a.id)));
    let remove = room_agents::remove(State(s.clone()), owner.clone(), path());
    let finish = async {
        let frozen = loop {
            let tree = admission::current(&s.db, t.conversation_id, a.id)
                .await
                .unwrap()
                .unwrap();
            if source(&tree).unwrap()["removing"] == true {
                break tree;
            }
            tokio::task::yield_now().await;
        };
        let response = room_agents::cancel_removal(
            State(s.clone()),
            owner.clone(),
            path(),
            Json(
                serde_json::from_value(
                    json!({"worktree_id":Id::from(t.id),"confirm":true,"version":frozen.version}),
                )
                .unwrap(),
            ),
        )
        .await;
        assert_eq!(response.unwrap_err().0, StatusCode::CONFLICT);
        assert_eq!(
            admission::live(&s.db, &t)
                .await
                .unwrap()
                .unwrap()
                .operation_id,
            op.operation_id
        );
        assert_eq!(
            admission::current(&s.db, t.conversation_id, a.id)
                .await
                .unwrap(),
            Some(frozen)
        );
        worker::settle(&s, &t, &op, json!({"error_code":"failed"}))
            .await
            .unwrap();
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(Box::pin(remove), Box::pin(finish))
    })
    .await
    .unwrap();
    assert_eq!(result.unwrap(), StatusCode::NO_CONTENT);
    let history = trees::Entity::find_by_id(t.id)
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(history.current_slot, None);
    assert_eq!(history.state, "ready");
    assert_eq!(source(&history).unwrap()["stopped"], true);
}

#[tokio::test]
async fn p1_commit_worktrees_r7_delayed_cancel_cannot_unfreeze_readded_member_at_same_version() {
    let (_dir, s, room, owner, _) = crate::conversations::tests::sponsored_room().await;
    let mut a = members::Entity::find()
        .filter(members::Column::ConversationId.eq(room))
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    let member = Id::from(a.id);
    groups::send_message(
        State(s.clone()),
        owner.clone(),
        Path(("1".into(), room)),
        Json(
            serde_json::from_value(
                json!({"prompt":"hello","client_id":"previous","agents":[member]}),
            )
            .unwrap(),
        ),
    )
    .await
    .unwrap();
    let mut earlier = turns::Entity::find()
        .filter(turns::Column::ConversationId.eq(room))
        .one(&s.db)
        .await
        .unwrap()
        .unwrap();
    earlier.state = "completed".into();
    let earlier_id = Id::from(earlier.id);
    earlier
        .into_active_model()
        .reset_all()
        .update(&s.db)
        .await
        .unwrap();
    let freeze = || async {
        let mut t = protected(&s, room).await;
        t.chat_agent_id = i64::from(member);
        let mut src = source(&t).unwrap();
        src["removing"] = json!(true);
        t.source_json = encode(&src).unwrap();
        let tx = crate::variables::transaction(&s, 1.into()).await.unwrap();
        touch(&tx, &mut t, 1).await.unwrap();
        tx.commit().await.unwrap();
        t
    };
    let old = freeze().await;
    let path = || Path(("1".into(), room, member));
    let mut wakes = s.subscribe_conversation(room.into());
    room_agents::remove(State(s.clone()), owner.clone(), path())
        .await
        .unwrap();
    assert_wakes(&mut wakes, 0);
    // Re-add reuses the member id, but creates an independent tree.
    a.state = "active".into();
    a.into_active_model()
        .reset_all()
        .update(&s.db)
        .await
        .unwrap();
    let new = freeze().await;
    assert_ne!(old.id, new.id);
    assert_eq!(old.version, new.version);
    let cancel = |t: &trees::Model| {
        room_agents::cancel_removal(
            State(s.clone()),
            owner.clone(),
            path(),
            Json(
                serde_json::from_value(
                    json!({"worktree_id":Id::from(t.id),"version":t.version,"confirm":true}),
                )
                .unwrap(),
            ),
        )
    };
    assert!(
        serde_json::from_value::<room_agents::CancelRemoval>(
            json!({"version":old.version,"confirm":true})
        )
        .is_err()
    );
    assert_eq!(cancel(&old).await.unwrap_err().0, StatusCode::CONFLICT);
    assert_eq!(
        admission::current(&s.db, new.conversation_id, new.chat_agent_id)
            .await
            .unwrap()
            .unwrap(),
        new
    );
    // Even a terminal turn of this same member is not a receipt for its successor.
    for invalid in [json!(["9999"]), json!([earlier_id])] {
        let mut missing = new.clone();
        let mut src = source(&missing).unwrap();
        src["turn_ids"] = invalid;
        missing.source_json = encode(&src).unwrap();
        missing
            .into_active_model()
            .reset_all()
            .update(&s.db)
            .await
            .unwrap();
        let err = cancel(&new).await.unwrap_err();
        assert_eq!(err.0, StatusCode::CONFLICT);
        assert_eq!(err.2.unwrap().key, "conversationExecution.busy");
    }
    new.clone()
        .into_active_model()
        .reset_all()
        .update(&s.db)
        .await
        .unwrap();
    assert_eq!(
        cancel(&new).await.unwrap().0,
        json!({"removing":false,"version":new.version+1})
    );
}

#[tokio::test]
async fn result_diff_denies_a_conversation_member_who_is_not_the_sponsor() {
    let (_dir, s, room, _, other) = crate::conversations::tests::sponsored_room().await;
    let t = protected(&s, room).await;
    let error = result_diff(&s, &other, room, t.id.into())
        .await
        .unwrap_err();
    assert_eq!(error.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn result_diff_denies_the_sponsor_without_hosts_files() {
    use crate::entities::workspace_roles;
    let (_dir, s, room) = crate::conversations::tests::seeded().await;
    let t = protected(&s, room).await;
    let scope = crate::agents::tests::admin(1);
    let mut permissions = scope.permissions.clone();
    assert!(permissions.remove("hosts.files"));
    workspace_roles::Entity::update_many()
        .col_expr(
            workspace_roles::Column::Permissions,
            sea_orm::sea_query::Expr::value(json!(permissions).to_string()),
        )
        .filter(workspace_roles::Column::Id.eq(1))
        .exec(&s.db)
        .await
        .unwrap();
    let error = result_diff(&s, &scope, room, t.id.into())
        .await
        .unwrap_err();
    assert_eq!(error.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn result_diff_redacts_paths_and_patch_text_without_changing_line_count() {
    let (_dir, s, room) = crate::conversations::tests::seeded().await;
    let t = protected(&s, room).await;
    let canonical = format!("/state/worktrees/1/{}/sub", t.id);
    let patch = format!(
        "@@ -1 +1,3 @@\n-old\n+{canonical}/file\n+/source/sub\n+{} {}\n",
        "c".repeat(64),
        t.installation_id
    );
    let path = format!("sub/{}.txt", t.installation_id);
    let base = "b".repeat(40);
    let tx = crate::variables::transaction(&s, 1.into()).await.unwrap();
    let answer = worktree::Response {
        status: "ok".into(),
        head_oid: Some(base.clone()),
        result_diff: Some(worktree::ResultDiff {
            base_oid: base,
            result_oid: "e".repeat(40),
            files: vec![worktree::ResultFile {
                path,
                status: worktree::FileStatus::Modified,
                binary: false,
                patch: Some(patch.clone()),
                omitted: None,
            }],
            truncated: false,
        }),
        ..Default::default()
    };
    let result = apply_result_diff(tx, t.clone(), answer).await.unwrap();
    let file = &result.files[0];
    assert_eq!(file.path, "sub/….txt");
    let redacted = file.patch.as_deref().unwrap();
    assert_eq!(redacted, public_text(&t, None, &patch).unwrap());
    assert_eq!(redacted, "@@ -1 +1,3 @@\n-old\n+…/file\n+…/sub\n+… …\n");
    assert_eq!(redacted.lines().count(), patch.lines().count());
}

#[tokio::test]
async fn result_diff_rejects_an_unknown_view() {
    let (_dir, s, room) = crate::conversations::tests::seeded().await;
    let error = diff(
        State(s),
        crate::agents::tests::admin(1),
        Path(("1".into(), room, 1.into())),
        Query(DiffQuery {
            view: Some("unknown".into()),
            status_fallback: false,
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(error.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn worktree_status_fallback_is_separate_from_commit_preview() {
    let (_dir, s, room) = crate::conversations::tests::seeded().await;
    let t = protected(&s, room).await;
    let head = binding(&t).unwrap()["head_oid"]
        .as_str()
        .unwrap()
        .to_owned();
    let tx = crate::variables::transaction(&s, 1.into()).await.unwrap();
    let answer = worktree::Response {
        status: "ok".into(),
        head_oid: Some(head.clone()),
        worktree_status: Some(worktree::WorktreeStatus {
            conflicts: worktree::StatusPaths::Unknown,
            staged: worktree::StatusPaths::Complete {
                paths: vec!["staged.txt".into()],
            },
            untracked: worktree::StatusPaths::Truncated { paths: vec![] },
        }),
        ..Default::default()
    };
    let Json(result) = apply_diff(tx, t, answer).await.unwrap();
    assert_eq!(
        result,
        json!({"head_oid":head,"worktree_status":{
            "conflicts":{"state":"unknown"},
            "staged":{"state":"complete","paths":["staged.txt"]},
            "untracked":{"state":"truncated","paths":[]}}})
    );
    assert!(!commit_preview_matches(
        &result,
        &json!({"expected_head":head})
    ));
}

/// SQLite has one connection, handed out in turn. Whoever is next in line must be able to use it.
#[tokio::test]
async fn a_renewal_never_waits_for_a_connection_the_paused_work_holds() {
    let pool = tokio::sync::Semaphore::new(1);
    let busy = pool.acquire().await.unwrap();
    let work = async {
        drop(pool.acquire().await.unwrap());
        tokio::time::sleep(Duration::from_millis(30)).await;
        7
    };
    let renew = || async {
        drop(pool.acquire().await.unwrap());
        Ok(())
    };
    let release = async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        drop(busy);
    };
    let both = async {
        tokio::join!(
            worker::beside(work, Duration::from_millis(5), renew),
            release
        )
        .0
    };
    let value = tokio::time::timeout(Duration::from_secs(5), both).await;
    assert_eq!(value.expect("waited forever").unwrap(), 7);
}
