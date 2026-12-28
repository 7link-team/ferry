//! Cluster operations over the local node program's server links.
use super::{
    Cluster, Owner, Request, Transport,
    broker::{Envelope, IO_TIMEOUT, RPC_DRAIN, Reply},
    diagnostic,
    link::{Connector, Link},
    ownership::Node,
    unavailable,
};
use crate::{
    entities::cluster_leases as leases,
    error::{ApiError, Result},
    scheduler::Dispatch,
    state::AppState,
};
use axum::http::StatusCode;
use ferry_protocol::resources::allows;
use futures::{StreamExt, stream::BoxStream};
use sea_orm::{
    ColumnTrait, DatabaseConnection,
    sea_query::{Expr, ExprTrait, Query, SimpleExpr},
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc, time::Duration};
use tokio::{sync::watch, task::JoinHandle};

const MEMBERS_EVERY: Duration = Duration::from_secs(5);

pub(super) struct Direct {
    pub(super) id: String,
    pub(super) node: Arc<Node>,
    pub(super) link: Link,
    pub(super) files: tokio::sync::OnceCell<Arc<crate::artifact_store::cluster::ClusterStore>>,
    limit: watch::Receiver<Option<u64>>,
    refresh: JoinHandle<()>,
}

pub(super) fn failed(_: impl std::fmt::Display) -> ApiError {
    diagnostic("direct", "coordination", "operation_failed");
    unavailable()
}

pub(crate) async fn start(
    db: DatabaseConnection,
    directory: &std::path::Path,
    member: &str,
    route: Arc<super::database_route::DatabaseRoute>,
) -> anyhow::Result<Arc<Cluster>> {
    use anyhow::Context;
    use sea_orm::{DatabaseBackend, EntityTrait};
    let active = crate::members::active(&db)
        .await
        .map_err(|error| anyhow::anyhow!("{}", error.1))?;
    anyhow::ensure!(
        active.iter().any(|row| row.id.to_string() == member),
        "FERRY_CLUSTER_MEMBER is not an active cluster member"
    );
    anyhow::ensure!(
        db.get_database_backend() != DatabaseBackend::Sqlite || active.len() == 1,
        "direct cluster mode requires a shared database when there is more than one member"
    );
    let id = crate::entities::cluster_info::Entity::find_by_id(1)
        .one(&db)
        .await?
        .context("cluster_info is missing")?
        .cluster_id;
    let limit = crate::accounts::resource_policy::load(&db)
        .await
        .map_err(|error| anyhow::anyhow!("{}", error.1))?
        .cluster_message_bytes;
    let node = Node::start_on_route(db.clone(), member, route).await?;
    let connector = match connector(directory, node.id()) {
        Ok(connector) => connector,
        Err(error) => {
            let _ = node.finish().await;
            return Err(error);
        }
    };
    let members = member_ids(active);
    Direct::start(db, id, node, connector, members, limit).await
}

fn connector(directory: &std::path::Path, boot: &str) -> anyhow::Result<Arc<dyn Connector>> {
    #[cfg(unix)]
    return Ok(Arc::new(super::link::UnixConnector::new(directory, boot)?));
    #[cfg(not(unix))]
    {
        let _ = (directory, boot);
        anyhow::bail!("FERRY_CLUSTER_LINK requires Unix sockets");
    }
}

fn member_ids(rows: Vec<crate::entities::cluster_nodes::Model>) -> BTreeSet<String> {
    rows.into_iter().map(|row| row.id.to_string()).collect()
}

impl Direct {
    pub(super) async fn start(
        db: DatabaseConnection,
        id: String,
        node: Arc<Node>,
        connector: Arc<dyn Connector>,
        members: BTreeSet<String>,
        limit: Option<u64>,
    ) -> anyhow::Result<Arc<Cluster>> {
        let (members_tx, members_rx) = watch::channel(members);
        let (limit_tx, limit_rx) = watch::channel(limit);
        let link = match Link::start(&node, connector, members_rx, limit_rx.clone()) {
            Ok(link) => link,
            Err(error) => {
                let _ = node.finish().await;
                return Err(error);
            }
        };
        let refresh_db = db.clone();
        let mut lost = node.lost();
        let local = node.id().rsplit_once('.').unwrap().0.to_owned();
        let refresh = tokio::spawn(async move {
            tokio::select! {
                _ = lost.wait_for(|lost| *lost) => {}
                _ = async {
                    let mut members_tick = tokio::time::interval(MEMBERS_EVERY);
                    let mut policy_tick = tokio::time::interval(super::RENEW_EVERY);
                    members_tick.tick().await;
                    policy_tick.tick().await;
                    loop {
                        tokio::select! {
                            _ = members_tick.tick() => {
                                if let Ok(rows) = crate::members::active(&refresh_db).await {
                                    let next = member_ids(rows);
                                    // In-memory connector fixtures provide their own membership.
                                    if next.contains(&local) || !cfg!(test) {
                                        members_tx.send_if_modified(|members| {
                                            if *members == next { return false; }
                                            *members = next;
                                            true
                                        });
                                    }
                                }
                            }
                            _ = policy_tick.tick() => {
                                if let Ok(policy) = crate::accounts::resource_policy::load(&refresh_db).await {
                                    limit_tx.send_replace(policy.cluster_message_bytes);
                                }
                            }
                        }
                    }
                } => {}
            }
        });
        node.start_sweeping();
        Ok(Arc::new(Cluster {
            node: node.id().to_owned(),
            transport: Transport::Direct(Arc::new(Self {
                id,
                node,
                link,
                files: tokio::sync::OnceCell::new(),
                limit: limit_rx,
                refresh,
            })),
            db,
            renewed: Default::default(),
            confirmed: Default::default(),
            #[cfg(test)]
            test_terminal: false,
        }))
    }

    pub(super) async fn rpc<T: DeserializeOwned>(
        &self,
        node: &str,
        request: &Request,
    ) -> Result<T> {
        let bytes = serde_json::to_vec(&Envelope {
            expires_at: crate::db::now() + IO_TIMEOUT.as_millis() as i64,
            reply_acknowledgements: false,
            request,
        })
        .map_err(failed)?;
        let reply = self.link.rpc(node, bytes.into()).await.map_err(failed)?;
        let reply: Reply = serde_json::from_slice(&reply).map_err(failed)?;
        serde_json::from_value(reply.into_value()?).map_err(failed)
    }

    pub(super) async fn serve(
        &self,
        cluster: Arc<Cluster>,
        s: AppState,
        mut stop: watch::Receiver<bool>,
    ) -> Result<()> {
        let weak = Arc::downgrade(&cluster);
        // The stored handler must not retain the Cluster through AppState.
        let state = Arc::downgrade(&s);
        let limit = self.limit.clone();
        let mut serving = self
            .link
            .serve(move |bytes| {
                let cluster = weak.upgrade();
                let state = state.upgrade();
                let limit = *limit.borrow();
                async move {
                    let cluster = cluster.ok_or_else(|| anyhow::anyhow!("cluster stopped"))?;
                    let s = state.ok_or_else(|| anyhow::anyhow!("server stopped"))?;
                    let answer = match serde_json::from_slice::<Envelope<Request>>(&bytes) {
                        // The link checks the sender's age against the measured clock difference.
                        Ok(envelope) => cluster.dispatch(&s, envelope.request, "direct").await,
                        Err(_) => Err(ApiError::localized(
                            StatusCode::BAD_REQUEST,
                            crate::i18n::Message::new("runner.clusterRequest"),
                        )),
                    };
                    encode_reply(answer, limit)
                }
            })
            .map_err(failed)?;
        let mut lost = self.node.lost();
        tokio::select! {
            biased;
            _ = lost.wait_for(|lost| *lost) => return Err(unavailable()),
            _ = stop.wait_for(|stop| *stop) => {}
        }
        tokio::select! {
            biased;
            _ = lost.wait_for(|lost| *lost) => Err(unavailable()),
            drained = tokio::time::timeout(RPC_DRAIN, serving.drain()) => {
                if drained.is_err() {
                    tracing::warn!("cluster requests did not finish before shutdown");
                }
                Ok(())
            }
        }
    }

    pub(super) async fn serve_conversations(&self, s: AppState, mut stop: watch::Receiver<bool>) {
        let mut lost = self.node.lost();
        tokio::select! {
            _ = stop.wait_for(|stop| *stop) => {}
            _ = lost.wait_for(|lost| *lost) => {}
            _ = async {
                while self.node.held() {
                    let mut changes = self.link.subscribe_wakes();
                    while let Some((id, kind)) = changes.recv().await {
                        s.wake_conversation_local(id, kind);
                    }
                    // A full subscription closes only this subscriber.
                    tokio::task::yield_now().await;
                }
            } => {}
        }
    }

    pub(super) fn send_dispatch(&self, worker: i64, dispatch: Dispatch) {
        if serde_json::to_vec(&dispatch)
            .ok()
            .is_none_or(|body| self.link.dispatch(worker, body.into()).is_err())
        {
            diagnostic("direct", "scheduler_dispatch", "publish_failed");
        }
    }

    pub(super) fn subscribe_dispatches(&self, worker: i64) -> BoxStream<'static, Dispatch> {
        futures::stream::unfold(
            self.link.subscribe_dispatches(worker),
            |mut subscription| async move {
                while let Some(body) = subscription.recv().await {
                    if let Ok(dispatch) = serde_json::from_slice(&body) {
                        return Some((dispatch, subscription));
                    }
                }
                None
            },
        )
        .boxed()
    }

    pub(super) async fn revoke(&self, host: &str, owner: Option<&Owner>) -> Result<()> {
        if let Some(owner) = owner {
            self.node.revoke(host, &owner.fence).await?;
            self.link.revoke(host, &owner.fence).map_err(failed)?;
        }
        Ok(())
    }

    pub(super) fn fence_condition(&self, host: &str, fence: &str) -> SimpleExpr {
        Expr::exists(
            Query::select()
                .expr(Expr::val(1))
                .from(leases::Entity)
                .and_where(leases::Column::Name.eq(format!("owner.{host}")))
                .and_where(leases::Column::Fence.eq(fence))
                .to_owned(),
        )
        .and(Expr::val(self.node.held()))
    }

    pub(super) async fn runner_offline_condition(&self, host: &str) -> Result<Option<SimpleExpr>> {
        if !self.node.may_reclaim() {
            return Ok(None);
        }
        let revision = match self.node.owner_snapshot(host).await? {
            Some((_, true)) => return Ok(None),
            Some((revision, false)) => Some(revision),
            None => None,
        };
        let mut query = Query::select();
        query
            .expr(Expr::val(1))
            .from(leases::Entity)
            .and_where(leases::Column::Name.eq(format!("owner.{host}")));
        if let Some(revision) = revision {
            query.and_where(leases::Column::Revision.ne(revision));
        }
        Ok(Some(
            Expr::exists(query.to_owned())
                .not()
                .and(Expr::val(self.node.held())),
        ))
    }

    pub(super) async fn overview(&self, db: &DatabaseConnection, instance_id: &str) -> Value {
        let names: std::collections::BTreeMap<_, _> = crate::members::active(db)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|row| (row.id.to_string(), row.name))
            .collect();
        let peers: std::collections::BTreeMap<_, _> = self
            .link
            .status()
            .into_iter()
            .map(|(member, status)| {
                (
                    member.clone(),
                    json!({
                        "name": names.get(&member),
                        "connected": status.connected_since_ms.is_some(),
                        "connected_since_ms": status.connected_since_ms,
                        "last_error": status.last_error,
                        "clock_difference_ms": status.clock_difference_ms,
                    }),
                )
            })
            .collect();
        let mut overview = json!({"configured":true,"connected":self.node.held(),"instance_id":instance_id,
            "sampled_at":crate::db::now(),"transport":"direct","peers":peers});
        if let Some(files) = self.files.get() {
            match files.status().await {
                Ok(status) => overview["files"] = status,
                Err(error) => tracing::warn!(%error, "cluster file status unavailable"),
            }
        }
        overview
    }
}

impl Drop for Direct {
    fn drop(&mut self) {
        self.refresh.abort();
    }
}

fn encode_reply(answer: Result<Value>, limit: Option<u64>) -> anyhow::Result<bytes::Bytes> {
    let reply = |error: ApiError| Reply {
        value: None,
        status: error.0.as_u16(),
        error: Some(error.1),
        message: error.2,
    };
    let mut bytes = serde_json::to_vec(&match answer {
        Ok(value) => Reply {
            value: Some(value),
            status: 200,
            error: None,
            message: None,
        },
        Err(error) => reply(error),
    })?;
    if !allows(limit, bytes.len()) {
        bytes = serde_json::to_vec(&reply(ApiError::localized(
            StatusCode::BAD_GATEWAY,
            crate::i18n::Message::new("runner.clusterResponse"),
        )))?;
        anyhow::ensure!(allows(limit, bytes.len()), "RPC reply exceeds size limit");
    }
    Ok(bytes.into())
}

#[cfg(test)]
pub(crate) use tests::pair as test_pair;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster::{
        SessionRoute,
        link::tests::Network,
        tests::{fixture_state, reader_writer_reservations, status_write_fences_old_owner},
    };
    use axum::extract::ws::Message;
    use sea_orm::{ConnectionTrait, EntityTrait, TransactionTrait};
    use tokio::time::{sleep, timeout};

    fn direct(cluster: &Cluster) -> &Direct {
        let Transport::Direct(direct) = &cluster.transport else {
            panic!("expected Direct")
        };
        direct
    }

    async fn until(mut predicate: impl FnMut() -> bool) {
        timeout(Duration::from_secs(5), async {
            while !predicate() {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("condition reached");
    }

    pub(crate) async fn pair(db: &DatabaseConnection) -> (Arc<Cluster>, Arc<Cluster>) {
        let network = Arc::new(Network::default());
        let a = Node::start(db.clone(), "a").await.unwrap();
        let b = Node::start(db.clone(), "b").await.unwrap();
        let left = network.connector("a", a.id());
        let right = network.connector("b", b.id());
        let members = BTreeSet::from(["a".into(), "b".into()]);
        let a = Direct::start(db.clone(), "fixture".into(), a, left, members.clone(), None)
            .await
            .unwrap();
        let b = Direct::start(db.clone(), "fixture".into(), b, right, members, None)
            .await
            .unwrap();
        until(|| {
            direct(&a).link.status()["b"].connected_since_ms.is_some()
                && direct(&b).link.status()["a"].connected_since_ms.is_some()
        })
        .await;
        (a, b)
    }

    fn open(session: String) -> Request {
        Request::Open {
            host: "missing".into(),
            fence: "fixture".into(),
            session,
            kind: ferry_protocol::SessionKind::Agent,
            resource_policy: None,
            timezone: None,
            installation_id: None,
            require_recycle: false,
        }
    }

    #[tokio::test]
    async fn direct_coordinates_owners_reservations_and_one_use_sessions() {
        let (dir, fixture) = crate::agents::tests::setup().await;
        let db = &fixture.db;
        let (a, b) = pair(db).await;
        let sa = fixture_state(dir.path(), db, a.clone());
        let sb = fixture_state(dir.path(), db, b.clone());
        let (old, revision) = a
            .acquire_owner(&sa, "1", 1.into(), "old".into())
            .await
            .unwrap();
        assert_eq!(old.node, a.node);
        assert_eq!(
            a.renew_owner(&sa, "1", &old, revision).await.unwrap(),
            revision
        );
        assert!(
            b.acquire_owner(&sb, "1", 1.into(), "new".into())
                .await
                .is_err()
        );
        let mut revoked = a.subscribe_revoke("1").await.unwrap();
        b.revoke(&sb, "1", Some(&old)).await.unwrap();
        assert_eq!(
            timeout(Duration::from_secs(5), revoked.next())
                .await
                .unwrap()
                .unwrap()
                .as_ref(),
            b"old"
        );
        let (new, new_revision) = b
            .acquire_owner(&sb, "1", 1.into(), "new".into())
            .await
            .unwrap();
        assert!(a.renew_owner(&sa, "1", &old, revision).await.is_err());
        a.release("1", revision).await;
        status_write_fences_old_owner(db, &a, &b, &old, &new).await;
        assert!(
            crate::entities::locks::Entity::find_by_id("runner-owner:1")
                .one(db)
                .await
                .unwrap()
                .is_none()
        );
        reader_writer_reservations(&a, &b, "1").await;

        // b has the control connection; the Runner calls back at either.
        for (requester, entry) in [(&a, &b), (&b, &b), (&a, &a), (&b, &a)] {
            let route = SessionRoute {
                host: "1".into(),
                owner: new.clone(),
            };
            let id = requester.session_id(|| panic!("Direct supplies the id"));
            assert!(id.starts_with(&format!("{}.", requester.node)));
            let pending = requester.new_session(&id, &route, None).await.unwrap();
            assert!(entry.claim_session(&id, "2").await.is_err());
            let mut runner = entry.claim_session(&id, "1").await.unwrap();
            assert!(entry.claim_session(&id, "1").await.is_err());
            let mut client = requester.wait_session(&id, pending).await.unwrap();
            let data = "metadata".repeat(100_000);
            let message: Message = Message::Text(data.clone().into());
            let (sent, received) = tokio::join!(client.send(message), runner.recv());
            sent.unwrap();
            let Message::Text(received) = received.unwrap().unwrap() else {
                panic!("text frame");
            };
            assert_eq!(received.as_str(), data);
        }
        b.release("1", new_revision).await;
    }

    #[tokio::test]
    async fn direct_large_rpc_preserves_error_identity_and_survives_database_errors() {
        let (dir, db) = crate::lock::tests::database().await;
        let (a, b) = pair(&db).await;
        let sb = fixture_state(dir.path(), &db, b.clone());
        let (stop, stopped) = watch::channel(false);
        let serving = tokio::spawn(b.clone().serve(sb, stopped));
        until(|| direct(&b).link.accepting()).await;

        let request = open("x".repeat(16 * 1024 * 1024 + 123));
        let error = a.rpc::<Value>(&b.node, &request).await.unwrap_err();
        let expected = unavailable();
        assert_eq!(error.0, expected.0);
        assert_eq!(error.1, expected.1);
        assert_eq!(
            error.2.as_ref().unwrap().key,
            expected.2.as_ref().unwrap().key
        );

        db.execute_unprepared("ALTER TABLE cluster_leases RENAME TO cluster_leases_away")
            .await
            .unwrap();
        let error = a
            .rpc::<Value>(&b.node, &open("fixture".into()))
            .await
            .unwrap_err();
        assert_eq!(error.0, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(error.2.as_ref().unwrap().key, "error.database");
        assert!(!serving.is_finished());
        db.execute_unprepared("ALTER TABLE cluster_leases_away RENAME TO cluster_leases")
            .await
            .unwrap();
        assert_eq!(
            a.rpc::<Value>(&b.node, &open("fixture".into()))
                .await
                .unwrap_err()
                .0,
            expected.0
        );
        stop.send(true).unwrap();
        serving.await.unwrap().unwrap();

        let data = "reply".repeat(800_000);
        let large_reply = data.clone();
        let _echo = direct(&b)
            .link
            .serve(move |_| {
                let large_reply = large_reply.clone();
                async move { encode_reply(Ok(json!(large_reply)), None) }
            })
            .unwrap();
        assert_eq!(
            a.rpc::<String>(&b.node, &open("fixture".into()))
                .await
                .unwrap(),
            data
        );
    }

    #[tokio::test]
    async fn direct_stop_finishes_accepted_rpc_before_returning() {
        let (dir, _) = crate::lock::tests::database().await;
        let url = format!("sqlite://{}", dir.path().join("test.sqlite").display());
        let mut options = sea_orm::ConnectOptions::new(url);
        options.max_connections(1);
        let db = sea_orm::Database::connect(options).await.unwrap();
        let (a, b) = pair(&db).await;
        let sb = fixture_state(dir.path(), &db, b.clone());
        let (stop, stopped) = watch::channel(false);
        let serving = tokio::spawn(b.clone().serve(sb, stopped));
        until(|| direct(&b).link.accepting()).await;
        let blocked = db.begin().await.unwrap();
        let client = a.clone();
        let id = b.node.clone();
        let in_flight =
            tokio::spawn(async move { client.rpc::<Value>(&id, &open("fixture".into())).await });
        until(|| direct(&b).link.has_accepted_request()).await;
        stop.send(true).unwrap();
        until(|| !direct(&b).link.accepting()).await;
        assert!(!serving.is_finished());
        assert!(!in_flight.is_finished());
        blocked.rollback().await.unwrap();
        assert_eq!(
            in_flight.await.unwrap().unwrap_err().0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        timeout(Duration::from_secs(5), serving)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn direct_dispatches_and_wakes_locally_and_across_the_link() {
        use crate::state::WakeKind::{Event, State};
        let (dir, db) = crate::lock::tests::database().await;
        let (a, b) = pair(&db).await;
        let sa = fixture_state(dir.path(), &db, a.clone());
        let sb = fixture_state(dir.path(), &db, b.clone());
        let (stop, stopped) = watch::channel(false);
        let mut aserve = Box::pin(a.clone().serve_conversations(sa.clone(), stopped.clone()));
        let mut bserve = Box::pin(b.clone().serve_conversations(sb.clone(), stopped));
        assert!(futures::poll!(&mut aserve).is_pending());
        assert!(futures::poll!(&mut bserve).is_pending());
        let tasks = [tokio::spawn(aserve), tokio::spawn(bserve)];
        let dispatch = Dispatch {
            key: "fixture".into(),
            run_id: 0,
            shard: None,
            params: json!({}),
        };
        let mut local_dispatches = a.subscribe_scheduler_dispatches(42).await.unwrap();
        let mut peer_dispatches = b.subscribe_scheduler_dispatches(42).await.unwrap();
        a.send_scheduler_dispatch(42, dispatch.clone());
        for reader in [&mut local_dispatches, &mut peer_dispatches] {
            assert_eq!(
                timeout(Duration::from_secs(5), reader.next())
                    .await
                    .unwrap(),
                Some(dispatch.clone())
            );
        }
        let mut left = sa.subscribe_conversation(7);
        let mut right = sb.subscribe_conversation(7);
        for kind in [Event, State] {
            sa.wake_conversation(7, kind).await;
            for reader in [&mut left, &mut right] {
                assert_eq!(
                    timeout(Duration::from_secs(5), reader.recv())
                        .await
                        .unwrap(),
                    Some(kind)
                );
            }
        }
        assert!(
            timeout(Duration::from_millis(100), right.recv())
                .await
                .is_err()
        );
        assert!(
            timeout(Duration::from_millis(100), left.recv())
                .await
                .is_err()
        );
        stop.send(true).unwrap();
        for task in tasks {
            task.await.unwrap();
        }
    }

    #[tokio::test]
    async fn lost_node_ends_serve_and_invalidates_ownership_reservations_and_sessions() {
        let (dir, db) = crate::lock::tests::database().await;
        let (a, b) = pair(&db).await;
        let sb = fixture_state(dir.path(), &db, b.clone());
        let (owner, revision) = b
            .acquire_owner(&sb, "1", 1.into(), "old".into())
            .await
            .unwrap();
        let reservation = b.reserve("1", false).await.unwrap();
        let id = a.session_id(|| unreachable!());
        let route = SessionRoute {
            host: "1".into(),
            owner: owner.clone(),
        };
        let pending = a.new_session(&id, &route, None).await.unwrap();
        let mut runner = b.claim_session(&id, "1").await.unwrap();
        let mut client = a.wait_session(&id, pending).await.unwrap();
        let (_stop, stopped) = watch::channel(false);
        let serving = tokio::spawn(b.clone().serve(sb.clone(), stopped));
        until(|| direct(&b).link.accepting()).await;
        leases::Entity::delete_by_id(format!("node.{}", b.node))
            .exec(&db)
            .await
            .unwrap();
        assert!(b.node_alive(&b.node).await.is_err());
        assert!(
            timeout(Duration::from_secs(5), serving)
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );
        assert!(!b.confirmed_within(Duration::from_secs(15)));
        assert!(!b.replicated());
        assert!(!reservation.valid());
        assert!(b.owner("1").await.is_err());
        assert!(b.renew_owner(&sb, "1", &owner, revision).await.is_err());
        assert!(b.reserve("1", true).await.is_err());
        assert!(
            b.rpc::<Value>(&a.node, &open("fixture".into()))
                .await
                .is_err()
        );
        assert!(
            timeout(Duration::from_secs(5), runner.recv())
                .await
                .unwrap()
                .is_none_or(|r| r.is_err())
        );
        assert!(!a.node_alive(&b.node).await.unwrap());
        let sa = fixture_state(dir.path(), &db, a.clone());
        let (new, _) = a
            .acquire_owner(&sa, "1", 1.into(), "new".into())
            .await
            .unwrap();
        a.revoke(&sa, "1", Some(&owner)).await.unwrap();
        assert!(
            timeout(Duration::from_secs(5), client.recv())
                .await
                .unwrap()
                .is_none_or(|r| r.is_err())
        );
        assert_eq!(a.owner("1").await.unwrap().unwrap().fence, new.fence);
        a.finish().await.unwrap();
        assert!(
            leases::Entity::find_by_id(format!("node.{}", a.node))
                .one(&db)
                .await
                .unwrap()
                .is_none()
        );
    }
}
