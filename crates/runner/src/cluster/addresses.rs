use super::{
    certificates::{Recovery, secret},
    entry::Upstream,
    i18n::text,
    members,
    node::{self, Arguments, Node, Store},
};
use anyhow::{Context, bail, ensure};
use ferry_protocol::cluster::{
    certificates,
    members::{
        ADDRESSES, Address, AddressChange, AddressMap, AddressReply, AddressRequest,
        RecoveredAddresses,
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use tokio::sync::watch;

#[derive(Default, Deserialize, Serialize)]
pub(super) struct Options {
    pub(super) private_ip: Option<Vec<IpAddr>>,
    pub(super) public_ip: Option<Vec<IpAddr>>,
    pub(super) port: Option<u16>,
    pub(super) cluster_port: Option<u16>,
    pub(super) domain: Option<String>,
}

impl Options {
    fn address(self, node: &Node) -> Address {
        let mut next = address(node);
        if let Some(private) = self.private_ip {
            next.place.private = private;
        }
        if let Some(public) = self.public_ip {
            next.place.public = public;
        }
        if let Some(port) = self.port {
            next.place.port = port;
        }
        if let Some(port) = self.cluster_port {
            next.place.cluster_port = port;
        }
        if let Some(domain) = self.domain {
            next.domain = (!domain.is_empty()).then(|| domain.to_ascii_lowercase());
        }
        next
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct ChangeInProgress {
    operation: String,
    serial: String,
    change: AddressChange,
    previous_binds: Vec<IpAddr>,
    next_binds: Vec<IpAddr>,
}

pub(super) struct Endpoints {
    pub(super) entry: BTreeSet<SocketAddr>,
    pub(super) channel: BTreeSet<SocketAddr>,
}

impl Endpoints {
    fn new(address: &Address, binds: &[IpAddr]) -> Self {
        Self {
            entry: binds
                .iter()
                .map(|ip| SocketAddr::new(*ip, address.place.port))
                .collect(),
            channel: binds
                .iter()
                .map(|ip| SocketAddr::new(*ip, address.place.cluster_port))
                .collect(),
        }
    }

    pub(super) fn listening(node: &Node) -> Self {
        let Some(edit) = &node.address_change else {
            return Self::new(&address(node), &node.binds);
        };
        let mut old = Self::new(&edit.change.old, &edit.previous_binds);
        let next = Self::new(&edit.change.new, &edit.next_binds);
        old.entry.extend(next.entry);
        old.channel.extend(next.channel);
        // A wildcard socket serves the concrete addresses of its own family.
        for addresses in [&mut old.entry, &mut old.channel] {
            let wildcards: Vec<_> = addresses
                .iter()
                .copied()
                .filter(|a| a.ip().is_unspecified())
                .collect();
            addresses.retain(|address| {
                !wildcards
                    .iter()
                    .any(|on| on != address && serves(*on, *address))
            });
        }
        old
    }
}

fn covered(bound: &BTreeSet<SocketAddr>, wanted: &SocketAddr) -> bool {
    bound.iter().any(|on| serves(*on, *wanted))
}

fn serves(on: SocketAddr, address: SocketAddr) -> bool {
    on == address
        || (on.port() == address.port()
            && on.ip().is_unspecified()
            && (on.is_ipv4() == address.is_ipv4() || (cfg!(target_os = "linux") && on.is_ipv6())))
}

fn address(node: &Node) -> Address {
    Address {
        place: node.arguments.place(),
        domain: node.arguments.domain.clone(),
    }
}

fn arguments(current: &Arguments, addr: &Address) -> Arguments {
    Arguments {
        private_ip: addr.place.private.clone(),
        public_ip: addr.place.public.clone(),
        port: addr.place.port,
        cluster_port: addr.place.cluster_port,
        domain: addr.domain.clone(),
        trusted_proxy: current.trusted_proxy.clone(),
    }
}

fn clock_ok(store: &Store, node: &Node) -> anyhow::Result<()> {
    let okay = store.clock().map_or_else(
        || {
            node.members
                .active
                .iter()
                .find(|member| member.id == node.id)
                .and_then(|member| member.health.clock_offset_ms)
                .is_none_or(|offset| {
                    offset.unsigned_abs() <= ferry_protocol::cluster::members::MAX_CLOCK_OFFSET_MS
                })
        },
        |clock| clock.within_limit(members::now()),
    );
    ensure!(okay, "{}", text("clusterClockSkew"));
    Ok(())
}

async fn bound(
    mut watched: watch::Receiver<BTreeSet<SocketAddr>>,
    needed: BTreeSet<SocketAddr>,
) -> anyhow::Result<()> {
    tokio::time::timeout(
        Duration::from_secs(8),
        watched.wait_for(|bound| needed.iter().all(|socket| covered(bound, socket))),
    )
    .await
    .context(text("clusterAddressBind"))??;
    Ok(())
}

pub(super) async fn online(
    store: &Store,
    server: &Upstream,
    entry: watch::Receiver<BTreeSet<SocketAddr>>,
    channel: watch::Receiver<BTreeSet<SocketAddr>>,
    options: Options,
) -> anyhow::Result<()> {
    let _lock = store
        .address_lock
        .try_lock()
        .context(text("clusterAddressPending"))?;
    let node = store.get();
    ensure!(
        !node.id.is_empty() && !node.removed,
        "{}",
        text("clusterAddressMember")
    );
    ensure!(
        node.address_recovery.is_none(),
        "{}",
        text("clusterAddressPending")
    );
    clock_ok(store, &node)?;
    let next = options.address(&node);
    ensure!(next.valid(), "{}", text("clusterAddressInvalid"));
    let next_arguments = arguments(&node.arguments, &next);
    next_arguments.validate()?;
    let fresh = node.address_change.is_none();
    let edit = match &node.address_change {
        Some(edit) => {
            ensure!(edit.change.new == next, "{}", text("clusterAddressPending"));
            edit.clone()
        }
        None if address(&node) == next => return Ok(()),
        None => {
            let edit = ChangeInProgress {
                operation: secret()?,
                serial: node.certificates.serial.clone(),
                change: AddressChange {
                    old: address(&node),
                    new: next,
                },
                previous_binds: node.binds.clone(),
                next_binds: next_arguments.binds(&node::interfaces()?),
            };
            store.update(|node| node.address_change = Some(edit.clone()))?;
            edit
        }
    };
    let needed = Endpoints::new(&edit.change.new, &edit.next_binds);
    if let Err(error) = tokio::try_join!(bound(entry, needed.entry), bound(channel, needed.channel))
    {
        if fresh {
            store.update(|node| node.address_change = None)?;
        }
        return Err(error);
    }
    let prepare = |serial| AddressRequest::Prepare {
        operation: edit.operation.clone(),
        serial,
        change: edit.change.clone(),
    };
    let mut reply = server
        .call_as(&node, ADDRESSES, &prepare(edit.serial.clone()))
        .await?;
    // Offline renewal changes the local certificate before the cluster sees it.
    // After an explicit rejection, use the serial from the authenticated member list
    // as the comparison value for the same address operation.
    if matches!(reply, AddressReply::Conflict)
        && let Some(member) = node.members.active.iter().find(|member| {
            member.id == node.id && !member.serial.is_empty() && member.serial != edit.serial
        })
    {
        reply = server
            .call_as(&node, ADDRESSES, &prepare(member.serial.clone()))
            .await?;
    }
    let certificate = match reply {
        AddressReply::Prepared { issued } => issued,
        AddressReply::Busy { member } => {
            store.update(|node| node.address_change = None)?;
            bail!("{} {member}", text("clusterAddressBusy"));
        }
        AddressReply::Conflict => {
            // Clear a rejected prepare only if we are still on the previous settings.
            if node.arguments != next_arguments {
                store.update(|node| node.address_change = None)?;
            }
            bail!("{}", text("clusterAddressConflict"));
        }
        _ => bail!("{}", text("clusterAddressUnexpected")),
    };
    let mut verified = node.certificates.clone();
    verified.accept(certificate)?;
    let reply = server
        .call_as(
            &node,
            ADDRESSES,
            &AddressRequest::Publish {
                operation: edit.operation.clone(),
            },
        )
        .await?;
    if !matches!(reply, AddressReply::Published) {
        if matches!(reply, AddressReply::Conflict) && node.arguments != next_arguments {
            store.update(|node| node.address_change = None)?;
        }
        bail!("{}", text("clusterAddressConflict"));
    }
    store.try_update(|node| {
        node.certificates = verified;
        node.arguments = next_arguments;
        node.binds = edit.next_binds;
        Ok(())
    })?;
    let confirm = AddressRequest::Confirm {
        operation: edit.operation,
    };
    let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
    loop {
        match server.call_as(&node, ADDRESSES, &confirm).await? {
            AddressReply::Confirmed => return store.update(|node| node.address_change = None),
            AddressReply::Awaiting { members } => {
                ensure!(
                    tokio::time::Instant::now() < deadline,
                    "{} {}",
                    text("clusterAddressAwaiting"),
                    members.join(", ")
                );
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            _ => bail!("{}", text("clusterAddressConflict")),
        }
    }
}

fn mapped_addresses(node: &Node, map: &AddressMap) -> anyhow::Result<BTreeMap<String, Address>> {
    ensure!(
        map.cluster_id == node.cluster_id && !map.members.is_empty(),
        "{}",
        text("clusterAddressTable")
    );
    let mut addresses: BTreeMap<_, _> = node
        .members
        .active
        .iter()
        .map(|member| (member.id.clone(), Address::from(member)))
        .collect();
    addresses.insert(node.id.clone(), address(node));
    for (id, change) in &map.members {
        let current = addresses.get_mut(id).context(text("clusterAddressTable"))?;
        ensure!(
            change.old != change.new
                && change.new.valid()
                && (*current == change.old || *current == change.new),
            "{} {id}",
            text("clusterAddressTable")
        );
        *current = change.new.clone();
    }
    let mut endpoints = BTreeSet::new();
    ensure!(
        addresses
            .values()
            .flat_map(|address| address.place.addresses())
            .all(|socket| endpoints.insert(socket)),
        "{}",
        text("clusterAddressTable")
    );
    Ok(addresses)
}

pub(super) fn offline(
    store: &Store,
    map: AddressMap,
    recovery: Option<&Recovery>,
) -> anyhow::Result<()> {
    let node = store.get();
    ensure!(
        !node.id.is_empty() && !node.removed,
        "{}",
        text("clusterAddressMember")
    );
    let changed = mapped_addresses(&node, &map)?;
    if let Some(pending) = &node.address_recovery {
        ensure!(pending.map == map, "{}", text("clusterAddressPending"));
        return Ok(());
    }
    clock_ok(store, &node)?;
    let key = recovery
        .map(|file| file.of(&node.certificates))
        .transpose()?
        .or(node.certificates.ca_key.as_deref())
        .context(text("clusterAddressRecoveryKey"))?;
    let signature = certificates::sign(key, &map.message()?)?;
    let own = &changed[&node.id];
    let next = arguments(&node.arguments, own);
    next.validate()?;
    let binds = next.binds(&node::interfaces()?);
    store.try_update(|node| {
        if map.members.contains_key(&node.id) {
            node.certificates
                .renew_with(&node.cluster_id, key, Some(&node.id), next.names())?;
            node.arguments = next;
            node.binds = binds;
        }
        for member in &mut node.members.active {
            if let Some(address) = changed.get(&member.id) {
                member.place = address.place.clone();
                member.domain = address.domain.clone();
            }
        }
        node.address_change = None;
        node.address_recovery = Some(RecoveredAddresses { map, signature });
        Ok(())
    })
}

pub(super) async fn publish_recovery(store: &Store, server: &Upstream) -> anyhow::Result<()> {
    let node = store.get();
    let Some(recovery) = node.address_recovery.clone() else {
        return Ok(());
    };
    let _lock = store
        .address_lock
        .try_lock()
        .context(text("clusterAddressPending"))?;
    let request = AddressRequest::Recover { recovery };
    let reply = server.call_as(&node, ADDRESSES, &request).await?;
    let AddressReply::Recovered { issued } = reply else {
        bail!("{}", text("clusterAddressConflict"));
    };
    store.try_update(|node| {
        node.certificates.accept(issued)?;
        node.address_recovery = None;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster::node_tests;
    use ferry_protocol::cluster::members::{Member, MemberRole};

    fn fixture() -> Node {
        let authority = certificates::create_authority("c-1").unwrap();
        let mut node = node_tests::node(
            &authority,
            "1",
            MemberRole::Database,
            "10.24.0.1:7443".parse().unwrap(),
        );
        let other = node_tests::node(
            &authority,
            "2",
            MemberRole::Server,
            "10.24.0.2:7443".parse().unwrap(),
        );
        node.members.active.push(Member {
            id: other.id,
            name: other.host_name,
            place: other.arguments.place(),
            domain: None,
            role: other.role,
            serial: other.certificates.serial.clone(),
            public_key: other.certificates.public_key().unwrap(),
            host_id: None,
            online: false,
            paths: vec![],
            health: Default::default(),
        });
        node.raft_member = Some(1);
        node
    }

    #[test]
    fn offline_map_checks_final_endpoints_and_old_addresses() {
        let node = fixture();
        let own = address(&node);
        let peer = Address::from(&node.members.active[0]);
        let mut map = AddressMap {
            cluster_id: node.cluster_id.clone(),
            members: BTreeMap::from([(
                "1".into(),
                AddressChange {
                    old: own.clone(),
                    new: peer.clone(),
                },
            )]),
        };
        assert!(mapped_addresses(&node, &map).is_err());
        map.members.insert(
            "2".into(),
            AddressChange {
                old: peer.clone(),
                new: own.clone(),
            },
        );
        assert_eq!(
            mapped_addresses(&node, &map).unwrap(),
            BTreeMap::from([("1".into(), peer), ("2".into(), own)])
        );
        map.members.get_mut("2").unwrap().old.place.cluster_port += 1;
        assert!(mapped_addresses(&node, &map).is_err());
    }

    #[test]
    fn offline_map_updates_routes_and_preserves_raft_files_and_identity() {
        let node = fixture();
        let dir = tempfile::tempdir().unwrap();
        let raft_file = dir.path().join("failover.raft");
        std::fs::write(&raft_file, b"raft storage").unwrap();
        let mut own = address(&node);
        own.place.cluster_port = 8444;
        let mut other = Address::from(&node.members.active[0]);
        other.place.cluster_port = 9444;
        let map = AddressMap {
            cluster_id: node.cluster_id.clone(),
            members: BTreeMap::from([
                (
                    "1".into(),
                    AddressChange {
                        old: address(&node),
                        new: own.clone(),
                    },
                ),
                (
                    "2".into(),
                    AddressChange {
                        old: Address::from(&node.members.active[0]),
                        new: other.clone(),
                    },
                ),
            ]),
        };
        let store = Store::create(dir.path(), node.clone()).unwrap();
        offline(&store, map.clone(), None).unwrap();
        let saved = Store::load(dir.path()).unwrap().unwrap().get();
        assert_eq!(address(&saved), own);
        assert_eq!(Address::from(&saved.members.active[0]), other);
        assert_eq!(saved.id, node.id);
        assert_eq!(saved.raft_member, node.raft_member);
        assert_eq!(saved.certificates.node_key, node.certificates.node_key);
        assert_ne!(saved.certificates.serial, node.certificates.serial);
        assert_eq!(std::fs::read(raft_file).unwrap(), b"raft storage");
        offline(&store, map, None).unwrap();
        assert_eq!(store.get().certificates.serial, saved.certificates.serial);
    }
}
