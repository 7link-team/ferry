use super::system::{SystemAdmin, fresh};
use super::{
    NodeProgram, active, authenticate_call, ensure_membership_open, known, lock, machine_report,
};
use crate::{
    accounts::{
        platform,
        reauth::{Operation, Reauthenticated},
    },
    db,
    entities::{cluster_leases as records, cluster_nodes as nodes},
    error::{ApiError, Json, Path, Result, internal_fault},
    snowflake::Id,
    state::AppState,
};
use axum::{
    Router,
    extract::State,
    http::{StatusCode, header},
    routing::{get, post},
};
use ferry_protocol::cluster::{
    members::SignedCall,
    protection::{Action, Completion, WORK, Work},
    replica::Progress,
};
use sea_orm::{
    ActiveModelTrait, ConnectionTrait, EntityTrait, IntoActiveModel, Set, TransactionTrait,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

const KEY: &str = "members.database-protection";
const LIFETIME_MS: i64 = 120_000;

#[derive(Deserialize, Serialize)]
struct Mailbox {
    work: Work,
    claimed: bool,
    succeeded: Option<bool>,
}

#[derive(Deserialize)]
struct Election {
    reachable: bool,
    voters: BTreeSet<u64>,
    record: Record,
}

#[derive(Deserialize)]
struct Record {
    epoch: u64,
    phase: serde_json::Value,
    protected: bool,
    primary: Option<Copy>,
    listed: BTreeMap<u64, Copy>,
    retiring: Option<serde_json::Value>,
    leaving: Option<serde_json::Value>,
    maintenance: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct Copy {
    member_id: u64,
}

#[derive(Default)]
struct Availability {
    primary: Option<u64>,
    protected: Option<bool>,
    epoch: Option<u64>,
    maintenance: bool,
    can_protect: bool,
    switch_targets: BTreeSet<u64>,
}

impl Mailbox {
    fn settled(&self, owner: u64, current: &Availability) -> bool {
        if self.succeeded == Some(true) {
            return true;
        }
        match self.work.action {
            Action::Protect => {
                current.primary == Some(owner)
                    && current.protected == Some(true)
                    && current.epoch == Some(self.work.epoch)
            }
            Action::Switch { target } => {
                current.primary == Some(target)
                    && current.epoch.is_some_and(|epoch| epoch > self.work.epoch)
            }
        }
    }

    fn pending(&self, settled: bool, now: i64) -> bool {
        !settled && self.succeeded != Some(false) && self.work.expires_at > now
    }
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/platform/ferry-system/protection", get(status))
        .route(
            "/api/platform/ferry-system/protection/protect",
            post(protect),
        )
        .route(
            "/api/platform/ferry-system/protection/switch/{id}",
            post(switch),
        )
}

fn availability(s: &AppState, members: &[nodes::Model], now: i64) -> Availability {
    let Some(route) = s
        .cluster
        .as_ref()
        .and_then(|cluster| cluster.database_route())
    else {
        return Availability::default();
    };
    let mut result = Availability {
        maintenance: route.maintenance(),
        ..Availability::default()
    };
    let Some(decision) = route.decision() else {
        return result;
    };
    let Some(primary) = decision
        .primary
        .as_deref()
        .and_then(|id| id.parse::<u64>().ok())
    else {
        return result;
    };
    let online: BTreeMap<_, _> = members
        .iter()
        .filter(|node| fresh(node, now))
        .filter_map(|node| u64::try_from(node.id).ok().map(|id| (id, node)))
        .collect();
    let Some(node) = online.get(&primary) else {
        return result;
    };
    let report = machine_report(node);
    let Some(election) = report
        .failover
        .and_then(|value| serde_json::from_value::<Election>(value).ok())
    else {
        return result;
    };
    let record = election.record;
    result.maintenance |= record.maintenance.is_some();
    if !election.reachable
        || record.phase != "active"
        || record.protected != decision.protected
        || record.epoch != decision.epoch
        || record.primary.as_ref().map(|copy| copy.member_id) != Some(primary)
    {
        return result;
    }
    result.primary = Some(primary);
    result.protected = Some(record.protected);
    result.epoch = Some(record.epoch);
    if result.maintenance
        || (record.protected && report.replica_epoch != Some(record.epoch))
        || election.voters.len() != 3
        || record.retiring.is_some()
        || record.leaving.is_some()
    {
        return result;
    }
    let streaming: BTreeSet<_> = report
        .replicas
        .iter()
        .flatten()
        .filter(|copy| matches!(copy.progress, Progress::Streaming))
        .filter_map(|copy| copy.member.parse::<u64>().ok())
        .filter(|id| *id != primary && online.contains_key(id) && election.voters.contains(id))
        .collect();
    if record.protected {
        result.switch_targets = streaming
            .into_iter()
            .filter(|id| {
                record.listed.contains_key(id) && decision.listed.contains(&id.to_string())
            })
            .collect();
    } else {
        result.can_protect = streaming.len() == 2 && election.voters.contains(&primary);
    }
    result
}

fn decode(row: &records::Model) -> Result<Mailbox> {
    serde_json::from_str(&row.value).map_err(internal_fault)
}

async fn load(conn: &impl ConnectionTrait) -> Result<Option<records::Model>> {
    Ok(records::Entity::find_by_id(KEY).one(conn).await?)
}

async fn save(
    conn: &impl ConnectionTrait,
    existing: Option<records::Model>,
    mailbox: &Mailbox,
    owner: u64,
    actor: i64,
    now: i64,
) -> Result<()> {
    let value = serde_json::to_string(mailbox).map_err(internal_fault)?;
    if let Some(row) = existing {
        let revision = row
            .revision
            .checked_add(1)
            .ok_or_else(|| super::broken("protection mailbox revision overflow"))?;
        let mut model = row.into_active_model();
        model.value = Set(value);
        model.member = Set(owner.to_string());
        model.revision = Set(revision);
        model.updated_at = Set(now);
        model.updated_by = Set(actor);
        model.update(conn).await?;
    } else {
        records::ActiveModel {
            name: Set(KEY.into()),
            member: Set(owner.to_string()),
            fence: Set(String::new()),
            value: Set(value),
            expires_at: Set(i64::MAX),
            expires_by: Set(0),
            revision: Set(1),
            created_at: Set(now),
            created_by: Set(actor),
            updated_at: Set(now),
            updated_by: Set(actor),
        }
        .insert(conn)
        .await?;
    }
    Ok(())
}

async fn status(
    State(s): State<AppState>,
    _: SystemAdmin,
) -> Result<(
    [(header::HeaderName, &'static str); 1],
    Json<serde_json::Value>,
)> {
    let now = db::now();
    let current = availability(&s, &active(&s.db).await?, now);
    let mut pending = None;
    let mut failed = false;
    if let Some(row) = load(&s.db).await? {
        let mailbox = decode(&row)?;
        let owner = row.member.parse().map_err(internal_fault)?;
        let settled = mailbox.settled(owner, &current);
        if mailbox.pending(settled, now) {
            pending = Some(match mailbox.work.action {
                Action::Protect => "protect",
                Action::Switch { .. } => "switch",
            });
        } else {
            failed = !settled;
        }
    }
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "primary": current.primary.map(|id| id.to_string()),
            "protected": current.protected,
            "maintenance": current.maintenance,
            "can_protect": current.can_protect && pending.is_none(),
            "switch_targets": current.switch_targets.into_iter().filter(|_| pending.is_none()).map(|id| id.to_string()).collect::<Vec<_>>(),
            "pending": pending,
            "failed": failed,
        })),
    ))
}

fn unavailable() -> ApiError {
    ApiError::localized(
        StatusCode::SERVICE_UNAVAILABLE,
        crate::i18n::Message::new("error.database"),
    )
}

fn conflict(key: &'static str) -> ApiError {
    ApiError::localized(StatusCode::CONFLICT, crate::i18n::Message::new(key))
}

async fn protect(
    State(s): State<AppState>,
    _: SystemAdmin,
    proof: Reauthenticated,
) -> Result<StatusCode> {
    queue(&s, &proof, Action::Protect).await
}

async fn switch(
    State(s): State<AppState>,
    _: SystemAdmin,
    proof: Reauthenticated,
    Path(id): Path<Id>,
) -> Result<StatusCode> {
    let target = u64::try_from(i64::from(id)).map_err(|_| ApiError::missing())?;
    queue(&s, &proof, Action::Switch { target }).await
}

async fn queue(s: &AppState, proof: &Reauthenticated, action: Action) -> Result<StatusCode> {
    let (operation, audit, target_id) = match action {
        Action::Protect => (Operation::ProtectDatabase, "protect-database", None),
        Action::Switch { target } => {
            let id = i64::try_from(target).map_err(|_| ApiError::missing())?;
            (
                Operation::SwitchDatabase,
                "switch-database",
                Some(Id::from(id)),
            )
        }
    };
    proof.require(operation, target_id)?;
    let tx = s.db.begin().await?;
    platform::lock(&tx).await?;
    platform::check_admin(&tx, &proof.admin).await?;
    let cluster = known(lock(&tx).await?)?;
    proof.require(operation, target_id)?;
    ensure_membership_open(s)?;
    let now = db::now();
    let members = active(&tx).await?;
    let current = availability(s, &members, now);
    if current.maintenance {
        return Err(ApiError::localized(
            StatusCode::SERVICE_UNAVAILABLE,
            crate::i18n::Message::new("server.clusterMaintenance"),
        ));
    }
    let owner = current.primary.ok_or_else(unavailable)?;
    let epoch = current.epoch.ok_or_else(unavailable)?;
    let existing = load(&tx).await?;
    if let Some(row) = &existing {
        let prior = decode(row)?;
        let prior_owner = row.member.parse().map_err(internal_fault)?;
        if prior.work.cluster_id == cluster.cluster_id
            && prior.pending(prior.settled(prior_owner, &current), now)
        {
            return Err(conflict("deployment.runner.switchInProgress"));
        }
    }
    let allowed = match action {
        Action::Protect => current.can_protect,
        Action::Switch { target } => current.switch_targets.contains(&target),
    };
    if !allowed {
        let key = match action {
            Action::Protect if current.protected == Some(true) => "error.missing",
            Action::Protect => "deployment.runner.protectNeedsThree",
            Action::Switch { .. } if current.protected == Some(false) => {
                "deployment.runner.switchUnprotected"
            }
            Action::Switch { .. } => "deployment.runner.switchTargetBehind",
        };
        return Err(conflict(key));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let mailbox = Mailbox {
        work: Work {
            id,
            cluster_id: cluster.cluster_id,
            epoch,
            expires_at: now + LIFETIME_MS,
            action,
        },
        claimed: false,
        succeeded: None,
    };
    let actor = &proof.admin.0.user;
    save(&tx, existing, &mailbox, owner, actor.id.into(), now).await?;
    platform::audit(
        s,
        &tx,
        actor,
        audit,
        "machines",
        target_id.unwrap_or_else(|| (owner as i64).into()),
        json!({"operation_id": mailbox.work.id, "source_machine_id": owner.to_string()}),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::ACCEPTED)
}

pub(super) async fn work(
    State(s): State<AppState>,
    _: NodeProgram,
    Json(proof): Json<SignedCall>,
) -> Result<Json<Option<Work>>> {
    let completion: Option<Completion> =
        serde_json::from_str(&proof.payload.0).map_err(|_| ApiError::missing())?;
    let node = authenticate_call(&s.db, WORK, &proof).await?;
    let Some(row) = load(&s.db).await? else {
        return Ok(Json(None));
    };
    let mailbox = decode(&row)?;
    if row.member != node.id.to_string() || !matches_work(&mailbox, completion.as_ref(), db::now())
    {
        return Ok(Json(None));
    }
    let tx = s.db.begin().await?;
    let cluster = known(lock(&tx).await?)?;
    let node = authenticate_call(&tx, WORK, &proof).await?;
    let Some(row) = load(&tx).await? else {
        return Ok(Json(None));
    };
    if row.member != node.id.to_string() {
        return Ok(Json(None));
    }
    let mut mailbox = decode(&row)?;
    let now = db::now();
    if mailbox.work.cluster_id != cluster.cluster_id
        || !matches_work(&mailbox, completion.as_ref(), now)
    {
        return Ok(Json(None));
    }
    ensure_membership_open(&s)?;
    let answer = match completion {
        Some(completion) => {
            mailbox.succeeded = Some(completion.succeeded);
            None
        }
        None => {
            let current = availability(&s, &active(&tx).await?, now);
            if current.maintenance
                || current.primary != Some(node.id as u64)
                || current.epoch != Some(mailbox.work.epoch)
            {
                return Ok(Json(None));
            }
            mailbox.claimed = true;
            Some(Work {
                id: mailbox.work.id.clone(),
                cluster_id: mailbox.work.cluster_id.clone(),
                ..mailbox.work
            })
        }
    };
    save(&tx, Some(row), &mailbox, node.id as u64, 0, now).await?;
    tx.commit().await?;
    Ok(Json(answer))
}

fn matches_work(mailbox: &Mailbox, completion: Option<&Completion>, now: i64) -> bool {
    mailbox.work.expires_at > now
        && mailbox.succeeded.is_none()
        && match completion {
            Some(completion) => mailbox.claimed && completion.id == mailbox.work.id,
            None => !mailbox.claimed,
        }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{accounts::auth, entities::users};
    use axum::{body::Body, extract::FromRequestParts, http::Request};
    use sea_orm::{ColumnTrait, QueryFilter, sea_query::Expr};
    use tower_service::Service;

    #[tokio::test]
    async fn protection_routes_require_platform_administration_and_scoped_reauthentication() {
        let (_dir, s) = crate::agents::tests::setup().await;
        let owner = auth::start_session(&s, &1.into(), &s.db).await.unwrap();
        users::Entity::update_many()
            .col_expr(users::Column::IsSuperadmin, Expr::value(1))
            .filter(users::Column::Id.eq(2))
            .exec(&s.db)
            .await
            .unwrap();
        let admin = auth::start_session(&s, &2.into(), &s.db).await.unwrap();
        let mut app = routes().with_state(s.clone());
        let request = |method: &str, suffix: &str, token: &str, proof: Option<&str>| {
            let mut request = Request::builder()
                .method(method)
                .uri(format!("/api/platform/ferry-system/protection{suffix}"))
                .header("cookie", format!("{}={token}", auth::COOKIE));
            if let Some(proof) = proof {
                request = request.header("x-ferry-reauth", proof);
            }
            request.body(Body::empty()).unwrap()
        };
        let (mut parts, _) = request("GET", "", &admin.token, None).into_parts();
        let session = auth::Account::from_request_parts(&mut parts, &s)
            .await
            .unwrap()
            .session_id;
        crate::node::TEST_CLUSTER_MACHINE
            .scope((), async {
                for (method, suffix) in [("GET", ""), ("POST", "/protect"), ("POST", "/switch/43")]
                {
                    assert_eq!(
                        app.call(request(method, suffix, &owner.token, None))
                            .await
                            .unwrap()
                            .status(),
                        StatusCode::NOT_FOUND
                    );
                }
                assert_eq!(
                    app.call(request("GET", "", &admin.token, None))
                        .await
                        .unwrap()
                        .status(),
                    StatusCode::OK
                );
                for suffix in ["/protect", "/switch/43"] {
                    assert_eq!(
                        app.call(request("POST", suffix, &admin.token, None))
                            .await
                            .unwrap()
                            .status(),
                        StatusCode::FORBIDDEN
                    );
                }
                let proof = s
                    .vault
                    .seal(
                        &json!({
                            "session": session,
                            "operation": "switch_database",
                            "target_id": "43",
                            "expires_at": db::now() + 10_000,
                        })
                        .to_string(),
                        "platform/reauth",
                    )
                    .unwrap();
                for suffix in ["/protect", "/switch/44"] {
                    assert_eq!(
                        app.call(request("POST", suffix, &admin.token, Some(&proof)))
                            .await
                            .unwrap()
                            .status(),
                        StatusCode::FORBIDDEN
                    );
                }
                assert_eq!(
                    app.call(request("POST", "/switch/43", &admin.token, Some(&proof)))
                        .await
                        .unwrap()
                        .status(),
                    StatusCode::CONFLICT
                );
                assert!(load(&s.db).await.unwrap().is_none());
            })
            .await;
    }

    #[test]
    fn switch_completion_requires_a_claim_and_matches_the_operation() {
        let mut mailbox = Mailbox {
            work: Work {
                id: "switch".into(),
                cluster_id: "cluster".into(),
                epoch: 7,
                expires_at: 100,
                action: Action::Switch { target: 43 },
            },
            claimed: false,
            succeeded: None,
        };
        let completion = Completion {
            id: "switch".into(),
            succeeded: true,
        };
        assert!(matches_work(&mailbox, None, 99));
        assert!(!matches_work(&mailbox, Some(&completion), 99));
        mailbox.claimed = true;
        assert!(!matches_work(&mailbox, None, 99));
        assert!(!matches_work(&mailbox, Some(&completion), 100));
        assert!(!matches_work(
            &mailbox,
            Some(&Completion {
                id: "other".into(),
                succeeded: true
            }),
            99
        ));
        assert!(matches_work(&mailbox, Some(&completion), 99));
        let mut current = Availability {
            primary: Some(43),
            epoch: Some(7),
            ..Default::default()
        };
        assert!(!mailbox.settled(42, &current));
        current.epoch = Some(8);
        assert!(mailbox.settled(42, &current));
    }
}
