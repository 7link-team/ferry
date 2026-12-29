//! Plans, and a host that exists only in memory.

use super::{
    container::Spec,
    host::{Container, Host},
    journal::{Journal, Volume},
    node::Store,
};
use ferry_protocol::cluster::{File, Mount, Plan, Port, Ready, Role, Secret};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Mutex},
};

fn role(name: &str, volume: Option<&str>) -> Role {
    let mounts = volume.into_iter().map(|volume| Mount {
        volume: volume.into(),
        path: "/data".into(),
    });
    Role {
        name: name.into(),
        image: format!("{name}@sha256:{}", "a".repeat(64)),
        args: vec![],
        env: BTreeMap::new(),
        files: vec![],
        ports: vec![],
        volumes: mounts.collect(),
        database_socket: None,
        seccomp: None,
        stop_grace_seconds: 30,
        ready: Ready::Process,
    }
}

/// A database, Ferry and an entry in front of it, in this order.
pub(crate) fn plan(generation: u64) -> Plan {
    let mut ferry = role("ferry", Some("data-1"));
    ferry.args = vec!["--privileged".into(), "$(id); 'x".into()];
    let key = Secret("secret-master".into());
    ferry.env.insert("FERRY_MASTER_KEY".into(), key);
    ferry.files.push(File {
        path: "/etc/ferry/key.pem".into(),
        content: Secret("secret-key".into()),
        user: 10001,
        group: 10001,
        mode: 0o400,
    });
    ferry.ports = ["10.0.0.1:4290", "[fd00::1]:4290"]
        .map(|bind| Port {
            bind: bind.parse().unwrap(),
            container: 4290,
        })
        .into();
    ferry.database_socket = Some("/run/ferry-database".into());
    ferry.seccomp = Some("{}".into());
    Plan {
        cluster_id: "c-1".into(),
        generation,
        ready_timeout_seconds: 20,
        roles: vec![role("db", Some("db-1")), ferry, role("entry", None)],
    }
}

/// The plan after growing: the database on a new volume, Ferry with another
/// variable, the entry untouched.
pub(crate) fn grown(mut plan: Plan) -> Plan {
    plan.roles[0].volumes[0].volume = format!("db-{}", plan.generation);
    let value = Secret("3".into());
    plan.roles[1].env.insert("REPLICAS".into(), value);
    plan
}

/// What is on the host. Outlives the executor, like the real one.
#[derive(Default)]
pub(crate) struct World {
    pub(crate) dir: PathBuf,
    pub(crate) containers: BTreeMap<String, (Container, Vec<String>)>,
    pub(crate) volumes: BTreeMap<String, Option<String>>,
    pub(crate) created_volumes: Vec<String>,
    pub(crate) files: BTreeSet<String>,
    /// Every call that changed something, in order.
    pub(crate) actions: Vec<String>,
    /// Generation whose containers never become ready, per role.
    pub(crate) broken: Option<(&'static str, u64)>,
    pub(crate) offline: bool,
    /// The database runs but does not answer.
    pub(crate) silent: bool,
    /// The next create or start fails this many times.
    pub(crate) failures: u32,
    #[cfg(target_os = "linux")]
    pub(crate) replica_backup_fails: bool,
    #[cfg(target_os = "linux")]
    pub(crate) replica_free: Option<u64>,
    #[cfg(target_os = "linux")]
    pub(crate) replica_system: Option<String>,
    #[cfg(target_os = "linux")]
    pub(crate) promoted: bool,
    pub(crate) replica_primary_sql: std::collections::VecDeque<(&'static str, &'static str)>,
    /// Distinct journals seen on disk, as phase and volume states.
    pub(crate) journals: Vec<(String, Vec<(String, Volume)>)>,
    calls: usize,
    /// Stop the process before (even) or after (odd) this call.
    pub(crate) stop_at: Option<usize>,
    pub(crate) stopped: bool,
}

#[derive(Clone)]
pub(crate) struct Fake(pub(crate) Arc<Mutex<World>>);

impl Fake {
    pub(crate) fn new(dir: PathBuf) -> Self {
        Self(Arc::new(Mutex::new(World {
            dir,
            ..Default::default()
        })))
    }

    pub(crate) fn with<T>(&self, use_it: impl FnOnce(&mut World) -> T) -> T {
        use_it(&mut self.0.lock().unwrap())
    }

    pub(crate) fn calls(&self) -> usize {
        self.with(|world| world.calls)
    }

    /// Every use of the host goes through here. A stop is a call that never
    /// returns; the test then drops the executor.
    pub(super) async fn call<T>(
        &self,
        use_it: impl FnOnce(&mut World) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let before = self.with(|world| {
            world.see_journal();
            let point = 2 * world.calls;
            world.calls += 1;
            world.stopped |= world.stop_at == Some(point);
            (world.stopped, point)
        });
        if before.0 {
            std::future::pending::<()>().await;
        }
        let (stopped, result) = self.with(|world| {
            let result = if world.offline {
                Err(anyhow::anyhow!("Cannot connect to the Docker daemon"))
            } else {
                use_it(world)
            };
            world.stopped |= world.stop_at == Some(before.1 + 1);
            (world.stopped, result)
        });
        if stopped {
            std::future::pending::<()>().await;
        }
        tokio::task::yield_now().await;
        result
    }
}

impl World {
    fn see_journal(&mut self) {
        if let Some(journal) = Journal::load(&self.dir).unwrap() {
            let seen = (
                format!("{:?}", journal.phase),
                journal.volumes.into_iter().collect(),
            );
            if self.journals.last() != Some(&seen) {
                self.journals.push(seen);
            }
        }
    }

    fn act(&mut self, action: String) {
        self.actions.push(action);
    }

    fn may_fail(&mut self) -> anyhow::Result<()> {
        if self.failures > 0 {
            self.failures -= 1;
            anyhow::bail!("port is already allocated");
        }
        Ok(())
    }

    /// The rule everything here is about.
    fn demand_volumes(&self, volumes: &[String], name: &str) {
        #[cfg(not(target_os = "linux"))]
        let _ = name;
        for volume in volumes {
            #[cfg(target_os = "linux")]
            if volume.starts_with("ferry-cluster-replica-") {
                let node = Store::load(&self.dir).unwrap().expect("a node").get();
                assert!(
                    node.replicas
                        .recorded_volume(volume, name.starts_with("ferry-cluster-copy-"))
                );
                assert!(self.volumes.contains_key(volume));
                continue;
            }
            let state = if volume == super::database::VOLUME {
                // Until its first answer the database is allowed to start over.
                let node = Store::load(&self.dir).unwrap().expect("a node").get();
                node.database.map(|_| Volume::Established)
            } else {
                let journal = Journal::load(&self.dir).unwrap().expect("a journal");
                journal.volumes.get(volume).copied()
            };
            assert_eq!(
                state,
                Some(Volume::Established),
                "a container would use {volume} before it is recorded"
            );
            assert!(self.volumes.contains_key(volume), "{volume} is missing");
        }
    }

    pub(crate) fn generations(&self) -> Vec<(&str, u64, bool)> {
        let each = self.containers.iter();
        each.map(|(name, (found, _))| (name.as_str(), found.generation.unwrap(), found.running))
            .collect()
    }
}

impl Host for Fake {
    async fn available(&self) -> bool {
        !self.with(|world| world.offline)
    }
    async fn pull(&self, _: &str) -> anyhow::Result<()> {
        self.call(|_| Ok(())).await
    }
    async fn write_files(&self, spec: &Spec<'_>) -> anyhow::Result<()> {
        let name = super::container::files_name(&spec.role.name, spec.generation);
        self.call(|world| {
            world.files.insert(name);
            Ok(())
        })
        .await
    }
    #[cfg(target_os = "linux")]
    async fn refresh_files(&self, spec: &Spec<'_>) -> anyhow::Result<()> {
        self.write_files(spec).await
    }
    async fn forget_files(&self, keep: &BTreeSet<String>) -> anyhow::Result<()> {
        self.call(|world| {
            world.files.retain(|name| keep.contains(name));
            Ok(())
        })
        .await
    }
    async fn container(&self, name: &str) -> anyhow::Result<Option<Container>> {
        self.call(|world| Ok(world.containers.get(name).map(|(found, _)| found.clone())))
            .await
    }
    async fn create(&self, spec: &Spec<'_>) -> anyhow::Result<()> {
        self.call(|world| {
            world.may_fail()?;
            let name = super::container::name(&spec.role.name);
            let volumes: Vec<_> = spec.role.volumes.iter().map(|m| m.volume.clone()).collect();
            world.demand_volumes(&volumes, &name);
            assert!(!world.containers.contains_key(&name), "{name} exists");
            let files = super::container::files_name(&spec.role.name, spec.generation);
            assert!(world.files.contains(&files), "{files} missing");
            let found = Container {
                cluster_id: Some(spec.cluster_id.into()),
                generation: Some(spec.generation),
                running: false,
            };
            world.containers.insert(name.clone(), (found, volumes));
            world.act(format!("create {name} {}", spec.generation));
            Ok(())
        })
        .await
    }
    async fn start(&self, name: &str) -> anyhow::Result<()> {
        self.call(|world| {
            world.may_fail()?;
            let volumes = world.containers[name].1.clone();
            world.demand_volumes(&volumes, name);
            world.containers.get_mut(name).unwrap().0.running = true;
            world.act(format!("start {name}"));
            Ok(())
        })
        .await
    }
    async fn stop(&self, name: &str) -> anyhow::Result<()> {
        self.call(|world| {
            world.containers.get_mut(name).unwrap().0.running = false;
            world.act(format!("stop {name}"));
            Ok(())
        })
        .await
    }
    async fn rename(&self, from: &str, to: &str) -> anyhow::Result<()> {
        self.call(|world| {
            assert!(!world.containers.contains_key(to), "{to} exists");
            let moved = world.containers.remove(from).unwrap();
            world.containers.insert(to.into(), moved);
            world.act(format!("rename {from} {to}"));
            Ok(())
        })
        .await
    }
    async fn remove(&self, name: &str) -> anyhow::Result<()> {
        self.call(|world| {
            world.containers.remove(name).unwrap();
            world.act(format!("remove {name}"));
            Ok(())
        })
        .await
    }
    async fn volume(&self, name: &str) -> anyhow::Result<Option<Option<String>>> {
        self.call(|world| Ok(world.volumes.get(name).cloned()))
            .await
    }
    async fn create_volume(&self, name: &str, cluster_id: &str) -> anyhow::Result<()> {
        self.call(|world| {
            #[cfg(target_os = "linux")]
            if name.starts_with("ferry-cluster-replica-") {
                let node = Store::load(&world.dir).unwrap().expect("a node").get();
                assert!(node.replicas.recorded_volume(name, true));
            }
            // Like Docker: an existing volume is left as it is.
            if !world.volumes.contains_key(name) {
                world.created_volumes.push(name.into());
                world.volumes.insert(name.into(), Some(cluster_id.into()));
            }
            Ok(())
        })
        .await
    }
    async fn remove_volume(&self, name: &str) -> anyhow::Result<()> {
        self.call(|world| {
            let used = |(_, volumes): &(Container, Vec<String>)| volumes.iter().any(|v| v == name);
            assert!(!world.containers.values().any(used), "{name} is in use");
            world.volumes.remove(name).unwrap();
            world.act(format!("remove volume {name}"));
            Ok(())
        })
        .await
    }

    #[cfg(target_os = "linux")]
    async fn disk_usage(
        &self,
        _: Option<&str>,
        _: Option<&str>,
    ) -> anyhow::Result<ferry_protocol::cluster::members::Space> {
        self.call(|world| {
            Ok(ferry_protocol::cluster::members::Space {
                available: world.replica_free.unwrap_or(u64::MAX),
                total: u64::MAX,
            })
        })
        .await
    }

    #[cfg(target_os = "linux")]
    async fn primary_sql(&self, sql: &str) -> anyhow::Result<String> {
        self.call(|world| {
            let Some((expected, output)) = world.replica_primary_sql.pop_front() else {
                anyhow::bail!("a follower must not administer the primary");
            };
            assert!(sql.starts_with(expected), "{sql}");
            Ok(output.to_owned())
        })
        .await
    }

    #[cfg(target_os = "linux")]
    async fn replica_hba(&self, _: &[String]) -> anyhow::Result<()> {
        self.call(|_| anyhow::bail!("a follower must not change HBA"))
            .await
    }

    #[cfg(target_os = "linux")]
    async fn backup(&self, name: &str) -> anyhow::Result<()> {
        self.call(|world| {
            let volumes = world.containers[name].1.clone();
            world.demand_volumes(&volumes, name);
            world.act(format!("backup {name}"));
            anyhow::ensure!(!world.replica_backup_fails, "基础备份失败");
            Ok(())
        })
        .await
    }

    #[cfg(target_os = "linux")]
    async fn replica_system(&self, _: &str) -> anyhow::Result<String> {
        self.call(|world| Ok(world.replica_system.clone().unwrap_or_else(|| "123".into())))
            .await
    }
    async fn pin(&self, image: &str) -> anyhow::Result<String> {
        self.call(|_| Ok(format!("{image}@sha256:{}", "b".repeat(64))))
            .await
    }
    async fn gateway(&self) -> anyhow::Result<IpAddr> {
        self.call(|_| Ok("172.18.0.1".parse().unwrap())).await
    }
    async fn address(&self, name: &str) -> anyhow::Result<IpAddr> {
        self.call(|world| {
            anyhow::ensure!(world.containers[name].0.running, "stopped");
            Ok("172.19.0.2".parse().unwrap())
        })
        .await
    }
    async fn accepts(&self, _: SocketAddr) -> bool {
        self.call(|world| {
            anyhow::ensure!(!world.silent);
            Ok(())
        })
        .await
        .is_ok()
    }
    async fn ready(&self, role: &Role) -> Result<(), String> {
        self.call(|world| {
            let found = world.containers.get(&super::container::name(&role.name));
            let (found, _) = found.ok_or_else(|| anyhow::anyhow!("missing"))?;
            anyhow::ensure!(found.running, "stopped");
            let broken = world
                .broken
                .is_some_and(|broken| broken == (role.name.as_str(), found.generation.unwrap()));
            anyhow::ensure!(!broken, "not ready");
            Ok(())
        })
        .await
        .map_err(|error| error.to_string())
    }
}
