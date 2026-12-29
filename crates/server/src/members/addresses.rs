use super::{
    NodeProgram, active, authenticate_call, authority, broken, changed, health, issued, known,
    lock, machine_actor, nodes,
};
use crate::{
    db,
    entities::cluster_leases as records,
    error::{ApiError, Json, Result},
    state::AppState,
};
use axum::extract::State;
use ferry_protocol::cluster::{
    certificates,
    members::{
        ADDRESSES, Address, AddressChange, AddressReply, AddressRequest, Issued, SignedCall, Sync,
    },
};
use sea_orm::{
    ActiveModelTrait, ConnectionTrait, DatabaseTransaction, EntityTrait, Set, TransactionTrait,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const KEY: &str = "members.addresses";

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Edit {
    member: i64,
    operation: String,
    change: AddressChange,
    certificate: Issued,
    version: Option<i64>,
    waiting: BTreeSet<i64>,
    done: bool,
}

fn address(node: &nodes::Model) -> Result<Address> {
    Ok(Address {
        place: serde_json::from_str(&node.place).map_err(|_| broken("invalid member address"))?,
        domain: Some(node.domain.clone()).filter(|domain| !domain.is_empty()),
    })
}

fn move_to(node: &mut nodes::Model, next: &Address) -> Result<()> {
    node.place =
        serde_json::to_string(&next.place).map_err(|_| broken("invalid member address"))?;
    node.domain = next.domain.clone().unwrap_or_default();
    Ok(())
}

async fn unique(tx: &DatabaseTransaction, pending: &BTreeMap<i64, Address>) -> Result<bool> {
    let mut endpoints = BTreeSet::new();
    for peer in active(tx).await? {
        let address = match pending.get(&peer.id) {
            Some(next) => next.clone(),
            None => address(&peer)?,
        };
        if !address
            .place
            .addresses()
            .all(|socket| endpoints.insert(socket))
        {
            return Ok(false);
        }
    }
    Ok(true)
}

async fn update(tx: &DatabaseTransaction, node: &nodes::Model, cert: &Issued) -> Result<()> {
    nodes::ActiveModel {
        id: Set(node.id),
        place: Set(node.place.clone()),
        domain: Set(node.domain.clone()),
        certificate: Set(cert.certificate.clone()),
        certificate_serial: Set(cert.serial.clone()),
        certificate_until: Set(cert.valid_until),
        updated_at: Set(db::now()),
        updated_by: Set(0),
        ..Default::default()
    }
    .update(tx)
    .await?;
    Ok(())
}

async fn load(conn: &impl ConnectionTrait, key: &str) -> Result<Option<Edit>> {
    records::Entity::find_by_id(key)
        .one(conn)
        .await?
        .map(|row| {
            serde_json::from_str(&row.value).map_err(|_| broken("invalid member address operation"))
        })
        .transpose()
}

async fn save(tx: &DatabaseTransaction, key: &str, edit: &Edit) -> Result<()> {
    let value =
        serde_json::to_string(edit).map_err(|_| broken("invalid member address operation"))?;
    let now = db::now();
    if let Some(row) = records::Entity::find_by_id(key).one(tx).await? {
        records::ActiveModel {
            name: Set(row.name),
            value: Set(value),
            revision: Set(row
                .revision
                .checked_add(1)
                .ok_or_else(|| broken("address operation revision overflow"))?),
            updated_at: Set(now),
            ..Default::default()
        }
        .update(tx)
        .await?;
    } else {
        records::Entity::insert(records::ActiveModel {
            name: Set(key.into()),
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
        .exec(tx)
        .await?;
    }
    Ok(())
}

pub(super) async fn command(
    State(s): State<AppState>,
    _: NodeProgram,
    Json(proof): Json<SignedCall>,
) -> Result<Json<AddressReply>> {
    super::ensure_membership_open(&s)?;
    let tx = s.db.begin().await?;
    let info = known(lock(&tx).await?)?;
    let mut node = authenticate_call(&tx, ADDRESSES, &proof).await?;
    let mut pending = load(&tx, KEY).await?;
    let body = serde_json::from_str(&proof.payload.0).map_err(|_| ApiError::missing())?;
    let completed_key = format!("{KEY}.{}", node.id);
    let completed = load(&tx, &completed_key)
        .await?
        .filter(|edit| edit.done && edit.member == node.id);
    let current = address(&node)?;
    let reply = match body {
        AddressRequest::Prepare {
            operation,
            serial,
            change,
        } => {
            if completed.as_ref().is_some_and(|edit| {
                edit.operation == operation && edit.change == change && current == change.new
            }) {
                return Ok(Json(AddressReply::Prepared {
                    issued: issued(&node),
                }));
            }
            if let Some(edit) = &pending {
                if edit.member == node.id && edit.operation == operation && edit.change == change {
                    return Ok(Json(AddressReply::Prepared {
                        issued: edit.certificate.clone(),
                    }));
                }
                if !edit.done {
                    let owner_active = nodes::Entity::find_by_id(edit.member)
                        .one(&tx)
                        .await?
                        .is_some_and(|member| member.state == "active");
                    if owner_active {
                        return Ok(Json(AddressReply::Busy {
                            member: edit.member.to_string(),
                        }));
                    }
                }
            }
            if !valid(&change)
                || current != change.old
                || node.certificate_serial != serial
                || operation.len() != 64
                || !operation.bytes().all(|byte| byte.is_ascii_hexdigit())
                || !unique(&tx, &BTreeMap::from([(node.id, change.new.clone())])).await?
            {
                return Ok(Json(AddressReply::Conflict));
            }
            health::require_clock(&tx, &node.id.to_string()).await?;
            health::require_issuer_clock(&tx).await?;
            move_to(&mut node, &change.new)?;
            let certificate = super::issue(&s, &info, &node)?;
            save(
                &tx,
                KEY,
                &Edit {
                    member: node.id,
                    operation,
                    change,
                    certificate: certificate.clone(),
                    version: None,
                    waiting: BTreeSet::new(),
                    done: false,
                },
            )
            .await?;
            AddressReply::Prepared {
                issued: certificate,
            }
        }
        AddressRequest::Publish { operation } => {
            if completed
                .as_ref()
                .is_some_and(|edit| edit.operation == operation && edit.change.new == current)
            {
                return Ok(Json(AddressReply::Published));
            }
            let Some(edit) = pending
                .as_mut()
                .filter(|edit| edit.member == node.id && edit.operation == operation)
            else {
                return Ok(Json(AddressReply::Conflict));
            };
            if edit.version.is_none() {
                if current != edit.change.old
                    || !unique(&tx, &BTreeMap::from([(node.id, edit.change.new.clone())])).await?
                {
                    records::Entity::delete_by_id(KEY).exec(&tx).await?;
                    tx.commit().await?;
                    return Ok(Json(AddressReply::Conflict));
                }
                move_to(&mut node, &edit.change.new)?;
                update(&tx, &node, &edit.certificate).await?;
                changed(&tx).await?;
                edit.version = Some(
                    info.version
                        .checked_add(1)
                        .ok_or_else(|| broken("membership version overflow"))?,
                );
                edit.waiting = active(&tx)
                    .await?
                    .into_iter()
                    .filter(|peer| peer.id != node.id)
                    .map(|peer| peer.id)
                    .collect();
                save(&tx, KEY, edit).await?;
                crate::accounts::platform::audit(
                    &s,
                    &tx,
                    &machine_actor(&node.name),
                    "set_address",
                    "machines",
                    node.id.into(),
                    serde_json::json!({"change": edit.change}),
                )
                .await?;
            }
            AddressReply::Published
        }
        AddressRequest::Confirm { operation } => {
            if completed
                .as_ref()
                .is_some_and(|edit| edit.operation == operation && edit.change.new == current)
            {
                return Ok(Json(AddressReply::Confirmed));
            }
            let Some(edit) = pending.as_mut().filter(|edit| {
                edit.member == node.id && edit.operation == operation && edit.version.is_some()
            }) else {
                return Ok(Json(AddressReply::Conflict));
            };
            if !edit.done {
                let active: BTreeSet<_> =
                    active(&tx).await?.into_iter().map(|peer| peer.id).collect();
                edit.waiting.retain(|peer| active.contains(peer));
                if !edit.waiting.is_empty() {
                    return Ok(Json(AddressReply::Awaiting {
                        members: edit.waiting.iter().map(ToString::to_string).collect(),
                    }));
                }
                configure_domain(&s, &tx, &edit.change).await?;
                edit.done = true;
                save(&tx, &completed_key, edit).await?;
                records::Entity::delete_by_id(KEY).exec(&tx).await?;
            }
            AddressReply::Confirmed
        }
        AddressRequest::Recover { recovery } => {
            let key = authority(&s, &info)?.key;
            let public_key =
                certificates::public_key(&key).map_err(|_| broken("invalid cluster authority"))?;
            let message = recovery.map.message().map_err(|_| ApiError::missing())?;
            let invalid = if recovery.map.cluster_id != info.cluster_id {
                Some("cluster mismatch")
            } else if !certificates::verify(&public_key, &message, &recovery.signature) {
                Some("signature rejected")
            } else if recovery.map.members.is_empty() || !recovery.map.members.values().all(valid) {
                Some("invalid address map")
            } else {
                None
            };
            if let Some(reason) = invalid {
                tracing::warn!(
                    member = node.id,
                    reason,
                    "Rejected offline address recovery"
                );
                return Ok(Json(AddressReply::Conflict));
            }
            let mut changes = Vec::new();
            let mut final_addresses = BTreeMap::new();
            for (id, change) in recovery.map.members {
                let id = id.parse::<i64>().map_err(|_| ApiError::missing())?;
                let peer = nodes::Entity::find_by_id(id)
                    .one(&tx)
                    .await?
                    .filter(|peer| peer.state == "active")
                    .ok_or_else(ApiError::missing)?;
                let current = address(&peer)?;
                final_addresses.insert(id, change.new.clone());
                if current == change.old {
                    changes.push((peer, change));
                } else if current != change.new {
                    tracing::warn!(
                        member = peer.id,
                        private_matches_old = current.place.private == change.old.place.private,
                        public_matches_old = current.place.public == change.old.place.public,
                        port_matches_old = current.place.port == change.old.place.port,
                        cluster_port_matches_old =
                            current.place.cluster_port == change.old.place.cluster_port,
                        domain_matches_old = current.domain == change.old.domain,
                        "Offline address recovery does not match the registered address"
                    );
                    return Ok(Json(AddressReply::Conflict));
                }
            }
            if !unique(&tx, &final_addresses).await? {
                tracing::warn!(
                    member = node.id,
                    "Offline address recovery has duplicate endpoints"
                );
                return Ok(Json(AddressReply::Conflict));
            }
            if !changes.is_empty() {
                health::require_issuer_clock(&tx).await?;
                for (peer, _) in &changes {
                    health::require_clock(&tx, &peer.id.to_string()).await?;
                }
                records::Entity::delete_by_id(KEY).exec(&tx).await?;
                changed(&tx).await?;
            }
            let mut own = issued(&node);
            for (mut peer, change) in changes {
                records::Entity::delete_by_id(format!("{KEY}.{}", peer.id))
                    .exec(&tx)
                    .await?;
                move_to(&mut peer, &change.new)?;
                let certificate = super::issue(&s, &info, &peer)?;
                update(&tx, &peer, &certificate).await?;
                configure_domain(&s, &tx, &change).await?;
                if peer.id == node.id {
                    own = certificate;
                }
                crate::accounts::platform::audit(
                    &s,
                    &tx,
                    &machine_actor(&node.name),
                    "recover_address",
                    "machines",
                    peer.id.into(),
                    serde_json::json!({"change": change}),
                )
                .await?;
            }
            AddressReply::Recovered { issued: own }
        }
    };
    tx.commit().await?;
    Ok(Json(reply))
}

async fn configure_domain(
    s: &AppState,
    tx: &DatabaseTransaction,
    change: &AddressChange,
) -> Result<()> {
    if change.old.domain != change.new.domain {
        super::domain::configure_address(
            s,
            tx,
            change.old.domain.as_deref(),
            change.new.domain.as_deref(),
        )
        .await?;
    }
    Ok(())
}

fn valid(change: &AddressChange) -> bool {
    change.old != change.new && change.new.valid()
}

fn confirms(edit: &Edit, member: i64, report: &Sync) -> bool {
    edit.waiting.contains(&member)
        && edit
            .version
            .is_some_and(|version| report.version >= version)
        && is_reachable(edit, report)
}

fn is_reachable(edit: &Edit, report: &Sync) -> bool {
    let destination = edit.member.to_string();
    report.paths.iter().any(|path| {
        path.to == destination
            && path.error.is_none()
            && edit
                .change
                .new
                .place
                .addresses()
                .any(|address| address == path.address)
    })
}

pub(super) async fn acknowledge(s: &AppState, member: i64, report: &Sync) -> Result<()> {
    if !load(&s.db, KEY)
        .await?
        .is_some_and(|edit| confirms(&edit, member, report))
    {
        return Ok(());
    }
    let tx = s.db.begin().await?;
    known(lock(&tx).await?)?;
    if let Some(mut edit) = load(&tx, KEY)
        .await?
        .filter(|edit| confirms(edit, member, report))
    {
        edit.waiting.remove(&member);
        save(&tx, KEY, &edit).await?;
    }
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferry_protocol::cluster::members::{Path, Place};

    #[test]
    fn only_a_waiting_peer_on_the_new_version_and_address_confirms() {
        let old = Address {
            place: Place {
                private: vec!["10.24.0.1".parse().unwrap()],
                public: vec![],
                port: 443,
                cluster_port: 7443,
            },
            domain: None,
        };
        let mut new = old.clone();
        new.place.cluster_port = 8444;
        let edit = Edit {
            member: 1,
            operation: "op".into(),
            change: AddressChange { old, new },
            certificate: Issued {
                certificate: String::new(),
                serial: String::new(),
                valid_until: 0,
            },
            version: Some(7),
            waiting: BTreeSet::from([2, 3]),
            done: false,
        };
        let mut report = Sync {
            id: "2".into(),
            paths: vec![Path {
                to: "1".into(),
                address: "10.24.0.1:7443".parse().unwrap(),
                error: None,
            }],
            clock: None,
            clock_offset_ms: None,
            disks: BTreeMap::new(),
            version: 6,
            ..Default::default()
        };
        assert!(!confirms(&edit, 2, &report));
        report.version = 7;
        assert!(!confirms(&edit, 2, &report));
        report.paths[0].address.set_port(8444);
        assert!(confirms(&edit, 2, &report));
        assert!(!confirms(&edit, 4, &report));
        report.paths[0].error = Some("closed".into());
        assert!(!confirms(&edit, 2, &report));
    }
}
