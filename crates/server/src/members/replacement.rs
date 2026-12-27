use super::{NodeProgram, authenticate_call, broken, changed, known, lock, machine_actor};
use crate::{
    db,
    entities::{cluster_leases as records, cluster_nodes as nodes},
    error::{ApiError, Json, Result},
    i18n::Message,
    state::AppState,
    tokens::fingerprint,
};
use axum::{extract::State, http::StatusCode};
use ferry_protocol::cluster::members::{
    REPLACEMENT_READY, Replacement, ReplicaPlacement, SignedCall,
};
use sea_orm::{
    ActiveModelTrait, ConnectionTrait, EntityTrait, IntoActiveModel, Set, TransactionTrait,
};

const KEY: &str = "database.replica-placement";

pub(super) fn credential_hash(token: &str, old: Option<&str>) -> String {
    match old {
        Some(old) => fingerprint(&format!("replace\0{old}\0{token}")),
        None => fingerprint(token),
    }
}

pub(super) async fn placement(conn: &impl ConnectionTrait) -> Result<ReplicaPlacement> {
    let row = records::Entity::find_by_id(KEY).one(conn).await?;
    row.as_ref()
        .map_or_else(|| Ok(ReplicaPlacement::default()), decode)
}

fn decode(row: &records::Model) -> Result<ReplicaPlacement> {
    serde_json::from_str(&row.value).map_err(|_| broken("invalid replica placement"))
}

pub(super) fn available(slots: &ReplicaPlacement, old: &str) -> Result<()> {
    if !slots.assigned.iter().any(|id| id == old) {
        return Err(conflict("deployment.clusterReplacementInvalid"));
    }
    if slots.replacing.is_some() {
        return Err(conflict("deployment.clusterReplacementBusy"));
    }
    Ok(())
}

pub(super) fn conflict(key: &'static str) -> ApiError {
    ApiError::localized(StatusCode::CONFLICT, Message::new(key))
}

fn select(slots: &mut ReplicaPlacement, joined: String, replace: Option<String>) -> Result<bool> {
    if let Some(old) = replace {
        available(slots, &old)?;
        slots.replacing = Some(Replacement { old, new: joined });
    } else if slots.assigned.len() < 2 {
        slots.assigned.push(joined);
    } else {
        return Ok(false);
    }
    Ok(true)
}

pub(super) async fn joined(
    conn: &impl ConnectionTrait,
    joined: i64,
    replace: Option<String>,
    now: i64,
) -> Result<()> {
    let row = records::Entity::find_by_id(KEY).one(conn).await?;
    let mut slots = row
        .as_ref()
        .map_or_else(|| Ok(ReplicaPlacement::default()), decode)?;
    if select(&mut slots, joined.to_string(), replace)? {
        save(conn, row, &slots, now).await?;
    }
    Ok(())
}

pub(super) async fn removing(conn: &impl ConnectionTrait, node: i64) -> Result<()> {
    let Some(row) = records::Entity::find_by_id(KEY).one(conn).await? else {
        return Ok(());
    };
    if decode(&row)?.blocks_removal(&node.to_string()) {
        return Err(conflict("deployment.clusterReplacementBusy"));
    }
    Ok(())
}

async fn save(
    conn: &impl ConnectionTrait,
    row: Option<records::Model>,
    slots: &ReplicaPlacement,
    now: i64,
) -> Result<()> {
    let value =
        serde_json::to_string(slots).map_err(|_| broken("cannot encode replica placement"))?;
    if let Some(row) = row {
        let revision = row
            .revision
            .checked_add(1)
            .ok_or_else(|| broken("replica placement revision overflow"))?;
        let mut changed = row.into_active_model();
        changed.value = Set(value);
        changed.revision = Set(revision);
        changed.updated_at = Set(now);
        changed.update(conn).await?;
    } else {
        records::Entity::insert(records::ActiveModel {
            name: Set(KEY.into()),
            value: Set(value),
            fence: Set(String::new()),
            member: Set(String::new()),
            revision: Set(1),
            expires_at: Set(i64::MAX),
            created_at: Set(now),
            created_by: Set(0),
            updated_at: Set(now),
            updated_by: Set(0),
            ..Default::default()
        })
        .exec(conn)
        .await?;
    }
    Ok(())
}

fn confirm(slots: &mut ReplicaPlacement, ready: &Replacement) -> bool {
    if slots.replacing.as_ref() != Some(ready) {
        return false;
    }
    let Some(slot) = slots.assigned.iter_mut().find(|id| **id == ready.old) else {
        return false;
    };
    slot.clone_from(&ready.new);
    slots.replacing = None;
    true
}

pub(super) async fn ready(
    State(s): State<AppState>,
    _: NodeProgram,
    Json(proof): Json<SignedCall>,
) -> Result<Json<()>> {
    let tx = s.db.begin().await?;
    known(lock(&tx).await?)?;
    let node = authenticate_call(&tx, REPLACEMENT_READY, &proof).await?;
    if node.role != "database" {
        return Err(ApiError::missing());
    }
    let ready: Replacement =
        serde_json::from_str(&proof.payload.0).map_err(|_| ApiError::missing())?;
    let target = ready.new.parse::<i64>().map_err(|_| ApiError::missing())?;
    if !nodes::Entity::find_by_id(target)
        .one(&tx)
        .await?
        .is_some_and(|node| node.state == "active" && node.role == "server")
    {
        return Err(ApiError::missing());
    }
    if let Some(row) = records::Entity::find_by_id(KEY).one(&tx).await? {
        let mut slots = decode(&row)?;
        if confirm(&mut slots, &ready) {
            save(&tx, Some(row), &slots, db::now()).await?;
            changed(&tx).await?;
            crate::accounts::platform::audit(
                &s,
                &tx,
                &machine_actor(&node.name),
                "replace-database-copy",
                "machines",
                target.into(),
                serde_json::json!({"old": ready.old}),
            )
            .await?;
        }
    }
    tx.commit().await?;
    Ok(Json(()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spare_joins_do_not_move_a_slot_and_replacement_requires_confirmation() {
        let mut slots = ReplicaPlacement::default();
        assert!(select(&mut slots, "2".into(), None).unwrap());
        assert!(select(&mut slots, "3".into(), None).unwrap());
        assert!(!select(&mut slots, "4".into(), None).unwrap());
        assert!(select(&mut slots, "5".into(), Some("4".into())).is_err());
        assert!(select(&mut slots, "5".into(), Some("2".into())).unwrap());
        assert!(select(&mut slots, "6".into(), Some("3".into())).is_err());
        assert_eq!(slots.assigned, ["2", "3"]);
        assert!(slots.blocks_removal("2"));
        assert!(slots.blocks_removal("3"));
        assert!(slots.blocks_removal("5"));
        assert!(!slots.blocks_removal("4"));
        assert!(!confirm(
            &mut slots,
            &Replacement {
                old: "2".into(),
                new: "4".into()
            }
        ));
        assert!(confirm(
            &mut slots,
            &Replacement {
                old: "2".into(),
                new: "5".into()
            }
        ));
        assert_eq!(slots.assigned, ["5", "3"]);
        assert!(slots.replacing.is_none());
        assert!(!slots.blocks_removal("2"));
    }

    #[test]
    fn join_credentials_cannot_change_the_selected_slot() {
        let token = "example";
        assert_ne!(
            credential_hash(token, None),
            credential_hash(token, Some("2"))
        );
        assert_ne!(
            credential_hash(token, Some("2")),
            credential_hash(token, Some("3"))
        );
        assert_eq!(credential_hash(token, None), fingerprint(token));
    }
}
