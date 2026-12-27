//! How many copies the cluster's KV buckets have. A server never changes that
//! by starting; an operator raises it with `admin nats-replicas`, and running
//! servers report a bucket that has fewer copies than they were configured for.
use super::{
    broker::{Broker, IO_TIMEOUT},
    nats,
};
use crate::{lock, schema::TakeOver};
use anyhow::{Context, anyhow, bail, ensure};
use async_nats::jetstream::{
    self,
    context::{Context as JetStream, CreateStreamErrorKind},
    stream::{Config, Info},
};
use sea_orm::DatabaseConnection;
use std::{
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

pub(super) const BUCKETS: [&str; 3] = ["owners", "sessions", "coordination"];
/// Every change of an existing bucket is made under this lock: an update
/// writes the whole configuration, so two of them could undo each other.
pub(super) const GUARD: &str = "nats-streams";
const LEGACY_VALUE_LIMIT: i32 = 256 * 1024;
const CATCH_UP: Duration = Duration::from_secs(300);
/// A second look, for a late update of a process believed dead.
const SETTLE: Duration = Duration::from_secs(10);
const WATCH_EVERY: Duration = Duration::from_secs(60);

pub(super) fn validate(prefix: &str, replicas: usize) -> anyhow::Result<()> {
    ensure!(
        !prefix.is_empty()
            && prefix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_'),
        "cluster namespace must contain only letters, numbers or underscores"
    );
    ensure!(
        [1, 3, 5].contains(&replicas),
        "NATS replicas must be 1, 3 or 5"
    );
    Ok(())
}

async fn info(js: &JetStream, stream: &str) -> anyhow::Result<Info> {
    let stream = js
        .get_stream(stream)
        .await
        .map_err(|error| anyhow!("cannot read NATS stream {stream}: {error}"))?;
    Ok(stream.cached_info().clone())
}

/// The update was sent but nobody knows whether it will still be applied.
#[derive(Debug)]
struct Unknown(String);
impl std::fmt::Display for Unknown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Unknown {}

async fn update(js: &JetStream, config: Config) -> anyhow::Result<()> {
    let name = config.name.clone();
    match js.update_stream(config).await {
        Ok(_) => Ok(()),
        Err(error) => {
            let text = format!("cannot update NATS stream {name}: {error}");
            Err(match error.kind() {
                // No answer, or an unreadable one: it may have been applied.
                CreateStreamErrorKind::TimedOut
                | CreateStreamErrorKind::Response
                | CreateStreamErrorKind::ResponseParse => Unknown(text).into(),
                _ => anyhow!(text),
            })
        }
    }
}

/// Ends the lock unless an update may still be under way.
async fn finish<T>(
    db: &DatabaseConnection,
    owner: &str,
    result: anyhow::Result<T>,
) -> anyhow::Result<T> {
    match result {
        Err(error) if error.is::<Unknown>() => Err(error.context(format!(
            "NATS 没有确认这次调整。确认本进程已停止后运行：ferry-server admin nats-replicas <副本数> --take-over {owner} --confirm-stopped"
        ))),
        result => {
            lock::release(db, GUARD, owner).await?;
            result
        }
    }
}

/// Buckets of early versions capped values at 256 KiB. Returns whether this
/// bucket's configuration had to change, here or in another process.
pub(super) async fn remove_legacy_limit(
    js: &JetStream,
    db: &DatabaseConnection,
    stream: &str,
) -> anyhow::Result<bool> {
    let legacy = |info: &Info| info.config.max_message_size == LEGACY_VALUE_LIMIT;
    if !legacy(&info(js, stream).await?) {
        return Ok(false);
    }
    let owner = uuid::Uuid::new_v4().simple().to_string();
    let started = Instant::now();
    while !lock::claim_until_released(db, GUARD, &owner).await? {
        if started.elapsed() > Duration::from_secs(60) {
            let holder = lock::holder(db, GUARD).await?.unwrap_or_default();
            bail!(
                "进程 {holder} 正在调整 NATS 存储桶。若它已停止，请运行：ferry-server admin nats-replicas <副本数> --take-over {holder} --confirm-stopped"
            );
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        if !legacy(&info(js, stream).await?) {
            return Ok(true);
        }
    }
    let result = async {
        // Read again: only now can nobody else be changing it.
        let current = info(js, stream).await?;
        if legacy(&current) {
            let mut config = current.config;
            config.max_message_size = -1;
            update(js, config).await?;
        }
        Ok(true)
    }
    .await;
    finish(db, &owner, result).await
}

/// `admin nats-replicas`: raises every bucket to `replicas` copies and waits
/// until all of them are in sync. Never lowers; safe to run again.
pub(crate) async fn raise(
    url: &str,
    prefix: &str,
    replicas: usize,
    db: &DatabaseConnection,
    settings: nats::Settings<'_>,
    take_over: Option<TakeOver>,
) -> anyhow::Result<()> {
    validate(prefix, replicas)?;
    let js = jetstream::new(nats::connect(url, settings).await?);
    let owner = uuid::Uuid::new_v4().simple().to_string();
    if let Some(request) = take_over {
        ensure!(
            lock::holder(db, GUARD).await?.as_deref() == Some(request.owner.as_str()),
            "没有由 {} 持有的 NATS 调整，未做任何改动。",
            request.owner
        );
        ensure!(
            request.confirmed,
            "尚未接管。请确认原进程已停止，再加上 --confirm-stopped 重新运行。"
        );
        // Whatever it sent last has been applied or dropped after this.
        tokio::time::sleep(IO_TIMEOUT + Duration::from_secs(5)).await;
        ensure!(
            lock::transfer(db, GUARD, &request.owner, &owner).await?,
            "NATS 调整的持有者已变化，未接管。"
        );
    } else if !lock::claim_until_released(db, GUARD, &owner).await? {
        let holder = lock::holder(db, GUARD).await?.unwrap_or_default();
        bail!(
            "进程 {holder} 正在调整 NATS 存储桶，未做任何改动。若它已停止，请加上 --take-over {holder} --confirm-stopped 重新运行。"
        );
    }
    let result = raise_all(&js, prefix, replicas).await;
    finish(db, &owner, result).await
}

async fn raise_all(js: &JetStream, prefix: &str, replicas: usize) -> anyhow::Result<()> {
    let streams = BUCKETS.map(|bucket| format!("KV_{prefix}_{bucket}"));
    for stream in &streams {
        let current = info(js, stream)
            .await
            .context("请先启动一次 Ferry 集群，由它创建存储桶")?;
        if current.config.num_replicas < replicas {
            let mut config = current.config;
            config.num_replicas = replicas;
            // Should this update arrive late, it must not bring the old cap back.
            if config.max_message_size == LEGACY_VALUE_LIMIT {
                config.max_message_size = -1;
            }
            update(js, config).await?;
        }
    }
    let started = Instant::now();
    loop {
        let mut waiting = Vec::new();
        for stream in &streams {
            if !in_sync(&info(js, stream).await?, replicas) {
                waiting.push(stream.as_str());
            }
        }
        if waiting.is_empty() {
            break;
        }
        ensure!(
            started.elapsed() < CATCH_UP,
            "新副本尚未同步完成（{}）。请检查各 NATS 节点后重新运行。",
            waiting.join(", ")
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    tokio::time::sleep(SETTLE).await;
    for stream in &streams {
        let actual = info(js, stream).await?.config.num_replicas;
        ensure!(
            actual >= replicas,
            "NATS 存储桶 {stream} 的副本数又变为 {actual}，请重新运行。"
        );
    }
    Ok(())
}

fn in_sync(info: &Info, replicas: usize) -> bool {
    if info.config.num_replicas < replicas {
        return false;
    }
    // A single copy has no peers and, outside a NATS cluster, no leader.
    replicas == 1
        || info.cluster.as_ref().is_some_and(|cluster| {
            cluster.leader.is_some()
                && cluster.replicas.len() + 1 >= replicas
                && cluster
                    .replicas
                    .iter()
                    .all(|peer| peer.current && !peer.offline)
        })
}

impl Broker {
    /// False while a bucket is known to have fewer copies than configured.
    pub fn replicated(&self) -> bool {
        !self.short.load(Ordering::Relaxed)
    }

    pub(super) async fn watch_replicas(self: Arc<Self>) {
        let js = jetstream::new(self.client.clone());
        let mut tick = tokio::time::interval(WATCH_EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            self.check_replicas(&js).await;
        }
    }

    async fn check_replicas(&self, js: &JetStream) {
        let (mut short, mut complete) = (false, true);
        for store in [&self.owners, &self.sessions, &self.coordination] {
            let Ok(info) = info(js, &store.stream_name).await else {
                complete = false;
                continue;
            };
            let actual = info.config.num_replicas;
            if actual < self.replicas {
                short = true;
                tracing::error!(
                    stream = store.stream_name,
                    actual,
                    required = self.replicas,
                    "NATS bucket lost replicas; run: ferry-server admin nats-replicas {}",
                    self.replicas
                );
            }
        }
        // Without an answer for every bucket only bad news is certain.
        if short || complete {
            self.short.store(short, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster::Cluster;

    #[tokio::test]
    #[ignore = "requires NATS_TEST_URL pointing at an isolated JetStream server"]
    async fn replica_changes_are_exclusive_and_starting_never_makes_them() {
        let url = std::env::var("NATS_TEST_URL").expect("isolated NATS URL");
        let (_dir, db) = crate::lock::tests::database().await;
        let prefix = format!("replicas_{}", uuid::Uuid::new_v4().simple());
        let run = |target, request| {
            let (url, prefix, db) = (url.clone(), prefix.clone(), db.clone());
            async move { raise(&url, &prefix, target, &db, Default::default(), request).await }
        };
        assert!(run(1, None).await.is_err(), "there are no buckets yet");
        assert_eq!(lock::holder(&db, GUARD).await.unwrap(), None);
        let cluster = Cluster::connect(&url, &prefix, 1, db.clone())
            .await
            .unwrap();
        run(1, None).await.unwrap();
        // One server cannot hold three copies: a definite answer frees the lock.
        assert!(run(3, None).await.is_err());
        assert_eq!(lock::holder(&db, GUARD).await.unwrap(), None);
        let error = Cluster::connect(&url, &prefix, 3, db.clone())
            .await
            .err()
            .unwrap();
        assert!(
            error.to_string().contains("admin nats-replicas 3"),
            "{error}"
        );

        let js = jetstream::new(cluster.broker().client.clone());
        cluster.broker().check_replicas(&js).await;
        assert!(cluster.replicated());
        let mut demanding = cluster.broker().as_ref().clone();
        demanding.replicas = 3;
        demanding.short = Default::default();
        demanding.check_replicas(&js).await;
        assert!(!demanding.replicated());

        // While someone else holds the lock nothing may be written.
        let stream = cluster.broker().owners.stream_name.clone();
        let mut legacy = info(&js, &stream).await.unwrap().config;
        legacy.max_message_size = LEGACY_VALUE_LIMIT;
        update(&js, legacy).await.unwrap();
        assert!(
            lock::claim_until_released(&db, GUARD, "dead")
                .await
                .unwrap()
        );
        assert!(run(1, None).await.is_err());
        let connecting = Cluster::connect(&url, &prefix, 1, db.clone());
        assert!(
            tokio::time::timeout(Duration::from_secs(3), connecting)
                .await
                .is_err()
        );
        let size = async || info(&js, &stream).await.unwrap().config.max_message_size;
        assert_eq!(size().await, LEGACY_VALUE_LIMIT);
        let request = |owner: &str, confirmed| {
            Some(TakeOver {
                owner: owner.into(),
                confirmed,
            })
        };
        assert!(run(1, request("wrong", true)).await.is_err());
        assert!(run(1, request("dead", false)).await.is_err());
        assert_eq!(
            lock::holder(&db, GUARD).await.unwrap().as_deref(),
            Some("dead")
        );
        run(1, request("dead", true)).await.unwrap();
        assert_eq!(lock::holder(&db, GUARD).await.unwrap(), None);
        Cluster::connect(&url, &prefix, 1, db.clone())
            .await
            .unwrap();
        assert_eq!(size().await, -1);
    }
}
