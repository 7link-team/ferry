//! What one host of a Ferry cluster runs. The server states it, the runner
//! keeps it and carries it out on its own. Typed fields only: nothing in a
//! plan is ever a shell command or an extra container option.

#[cfg(feature = "certificates")]
pub mod certificates;
pub mod domain;
pub mod members;
pub mod protection;
pub mod replica;
pub mod verdict;

use anyhow::ensure;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::SocketAddr,
};

/// A key, a file or an environment value: never shown by `Debug`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(pub String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("***")
    }
}

/// A file the container sees read-only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct File {
    /// Where it appears in the container.
    pub path: String,
    pub content: Secret,
    pub user: u32,
    pub group: u32,
    pub mode: u32,
}

/// A TCP port of the container, reachable at one address of the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Port {
    pub bind: SocketAddr,
    pub container: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mount {
    pub volume: String,
    /// Where it appears in the container.
    pub path: String,
}

/// The name the certificate must carry, and who must have issued it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tls {
    pub server_name: String,
    /// PEM; without it, the host's own trusted authorities.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca: Option<Secret>,
}

/// How the host judges a role. A container that is not running is never
/// ready, whatever answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Ready {
    /// The process runs; for a role that still waits for other hosts.
    Process,
    /// The address accepts a connection. Here and below, an unspecified IP
    /// stands for the container's own address, for ports that are not published.
    Tcp { address: SocketAddr },
    /// The address answers with a success status and the expected values.
    Http {
        address: SocketAddr,
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tls: Option<Tls>,
        /// JSON pointer into the answer, and what must be there.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        expect: BTreeMap<String, serde_json::Value>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Role {
    pub name: String,
    pub image: String,
    /// The container's arguments, each passed on as it is. They are visible
    /// to every user of the host; secrets belong in `env` or `files`.
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, Secret>,
    #[serde(default)]
    pub files: Vec<File>,
    #[serde(default)]
    pub ports: Vec<Port>,
    #[serde(default)]
    pub volumes: Vec<Mount>,
    /// Directory in the container with the socket of this host's database
    /// proxy, the only way from a role to the database.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub database_socket: Option<String>,
    /// Docker seccomp profile (JSON).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seccomp: Option<String>,
    pub stop_grace_seconds: u32,
    pub ready: Ready,
}

fn ready_timeout() -> u32 {
    300
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub cluster_id: String,
    pub generation: u64,
    /// How long all roles together may take to become ready.
    #[serde(default = "ready_timeout")]
    pub ready_timeout_seconds: u32,
    /// Started in this order and stopped in the reverse one.
    pub roles: Vec<Role>,
}

fn name(value: &str, what: &str) -> anyhow::Result<()> {
    ensure!(
        value.len() <= 64
            && value
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')),
        "{what} is not a plain name"
    );
    Ok(())
}

fn image(value: &str) -> anyhow::Result<()> {
    let (repository, digest) = value.split_once("@sha256:").unwrap_or_default();
    ensure!(
        repository
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
            && repository
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_./:".contains(&b))
            && digest.len() == 64
            && digest.bytes().all(|b| b.is_ascii_hexdigit()),
        "an image must be pinned by its sha256 digest"
    );
    Ok(())
}

/// An absolute path that cannot leave its place or end a mount option.
fn path(value: &str) -> anyhow::Result<()> {
    ensure!(
        value
            .strip_prefix('/')
            .is_some_and(|rest| rest.split('/').all(|part| !matches!(part, "" | "." | "..")))
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b)),
        "{value:?} is not a plain absolute path"
    );
    Ok(())
}

/// Whether two sockets cannot be open on one host at the same time.
fn collide(one: &SocketAddr, other: &SocketAddr) -> bool {
    one.port() == other.port()
        && (one.ip() == other.ip() || one.ip().is_unspecified() || other.ip().is_unspecified())
}

fn unique<T: Ord>(values: impl IntoIterator<Item = T>) -> bool {
    let mut seen = BTreeSet::new();
    values.into_iter().all(|value| seen.insert(value))
}

impl Role {
    fn validate(&self) -> anyhow::Result<()> {
        ensure!(
            (1..=32).contains(&self.name.len())
                && !self.name.starts_with('-')
                && self
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
            "a role name has only lowercase letters, digits and dashes"
        );
        image(&self.image)?;
        ensure!(
            !self.args.iter().any(|arg| arg.contains('\0')),
            "an argument contains a NUL byte"
        );
        for (key, value) in &self.env {
            ensure!(
                !key.is_empty()
                    && !key.starts_with(|c: char| c.is_ascii_digit())
                    && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
                "{key:?} is not a variable name"
            );
            // Variables reach Docker as lines of a file.
            ensure!(
                !value.0.contains(['\0', '\n', '\r']),
                "the variable {key} has more than one line"
            );
        }
        for file in &self.files {
            path(&file.path)?;
            ensure!(file.mode <= 0o777, "a file mode is at most 0777");
        }
        for mount in &self.volumes {
            name(&mount.volume, "volume")?;
            path(&mount.path)?;
        }
        if let Some(directory) = &self.database_socket {
            path(directory)?;
        }
        let files = self.files.iter().map(|file| &file.path);
        let mounts = self.volumes.iter().map(|mount| &mount.path);
        ensure!(
            unique(files.chain(mounts).chain(&self.database_socket)),
            "two files or volumes share a path"
        );
        if let Some(profile) = &self.seccomp {
            ensure!(
                serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(profile).is_ok(),
                "the seccomp profile is not a JSON object"
            );
        }
        ensure!(
            self.stop_grace_seconds <= 3600,
            "stop_grace_seconds must be at most 3600"
        );
        if let Ready::Http { path, tls, .. } = &self.ready {
            ensure!(
                path.starts_with('/') && !path.contains(|c: char| c.is_control() || c == ' '),
                "the readiness path is not a path"
            );
            if let Some(tls) = tls {
                name(&tls.server_name, "server_name")?;
            }
        }
        Ok(())
    }
}

impl Plan {
    /// Everything that can be judged without the host. The runner checks it
    /// again: a plan becomes container options and files.
    pub fn validate(&self) -> anyhow::Result<()> {
        name(&self.cluster_id, "cluster_id")?;
        ensure!(self.generation > 0, "generation starts at 1");
        ensure!(
            (1..=3600).contains(&self.ready_timeout_seconds),
            "ready_timeout_seconds must be between 1 and 3600"
        );
        for role in &self.roles {
            role.validate()?;
        }
        ensure!(
            unique(self.roles.iter().map(|role| &role.name)),
            "two roles share a name"
        );
        ensure!(
            unique(self.volumes()),
            "a volume belongs to one role and is mounted once"
        );
        let ports: Vec<_> = self.roles.iter().flat_map(|role| &role.ports).collect();
        ensure!(
            ports.iter().enumerate().all(|(index, port)| {
                port.bind.port() != 0
                    && port.container != 0
                    && !ports[..index]
                        .iter()
                        .any(|other| collide(&port.bind, &other.bind))
            }),
            "every port must be set and used once"
        );
        Ok(())
    }

    pub fn volumes(&self) -> impl Iterator<Item = &str> {
        let mounts = self.roles.iter().flat_map(|role| &role.volumes);
        mounts.map(|mount| mount.volume.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Applying,
    Reverting,
    Committed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleStatus {
    pub name: String,
    /// The plan this role's container was created for; an unchanged role
    /// keeps its container and therefore an earlier generation.
    pub generation: u64,
    pub ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// A plan the host did not take on. What it runs is unaffected.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal {
    pub cluster_id: String,
    pub generation: u64,
    pub reason: String,
}

/// Where the host stands. Carries no secret.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// Absent until the host has taken on a first plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cluster_id: Option<String>,
    /// The latest accepted plan, whether or not it succeeded.
    pub generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<Phase>,
    /// The plan the host last completed and returns to on failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub committed_generation: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub roles: Vec<RoleStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<Refusal>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn role(name: &str, port: u16) -> Role {
        Role {
            name: name.into(),
            image: format!("registry.local:5000/team/{name}@sha256:{}", "a".repeat(64)),
            args: vec!["--config".into(), "/etc/app/main.conf".into()],
            env: BTreeMap::from([("APP_KEY".into(), Secret("ENV-TEXT".into()))]),
            files: vec![File {
                path: "/etc/app/main.conf".into(),
                content: Secret("FILE-TEXT".into()),
                user: 10001,
                group: 10001,
                mode: 0o600,
            }],
            ports: vec![Port {
                bind: ([0, 0, 0, 0], port).into(),
                container: 80,
            }],
            volumes: vec![Mount {
                volume: format!("{name}-1"),
                path: "/data".into(),
            }],
            database_socket: Some("/run/database".into()),
            seccomp: Some("{}".into()),
            stop_grace_seconds: 30,
            ready: Ready::Http {
                address: ([127, 0, 0, 1], port).into(),
                path: "/api/ready".into(),
                tls: Some(Tls {
                    server_name: "ops.example.com".into(),
                    ca: Some(Secret("CA-TEXT".into())),
                }),
                expect: BTreeMap::from([("/checks/cluster".into(), true.into())]),
            },
        }
    }

    fn plan() -> Plan {
        Plan {
            cluster_id: "c-1".into(),
            generation: 1,
            ready_timeout_seconds: 60,
            roles: vec![role("database", 5432), role("ferry", 443)],
        }
    }

    #[test]
    fn a_plan_survives_the_wire_and_is_never_printed_with_its_secrets() {
        plan().validate().unwrap();
        let frame = crate::Control::ClusterPlan {
            plan: Box::new(plan()),
        };
        let text = serde_json::to_string(&frame).unwrap();
        assert!(text.contains(r#""type":"cluster_plan""#) && text.contains("ENV-TEXT"));
        let crate::Control::ClusterPlan { plan: back } = serde_json::from_str(&text).unwrap()
        else {
            panic!("wrong frame");
        };
        assert_eq!(*back, plan());
        let shown = format!("{frame:?} {frame:#?}");
        assert!(shown.contains("ops.example.com"));
        assert!(!shown.contains("-TEXT"), "{shown}");
    }

    #[test]
    fn optional_fields_may_be_absent() {
        let digest = "a".repeat(64);
        let plan: Plan = serde_json::from_str(&format!(
            r#"{{"cluster_id":"c","generation":2,"roles":[{{"name":"a","image":"a@sha256:{digest}",
                "stop_grace_seconds":1,"ready":{{"type":"process"}}}}]}}"#
        ))
        .unwrap();
        plan.validate().unwrap();
        assert_eq!(plan.ready_timeout_seconds, 300);
        let empty = Status::default();
        assert_eq!(
            serde_json::to_string(&empty).unwrap(),
            r#"{"generation":0,"roles":[]}"#
        );
        assert_eq!(
            serde_json::from_str::<Status>(r#"{"generation":0}"#).unwrap(),
            empty
        );
    }

    #[test]
    fn a_host_may_use_one_port_on_several_of_its_addresses() {
        let mut plan = plan();
        plan.roles[1].ports = ["10.0.0.1:443", "203.0.113.1:443", "[fd00::1]:443"]
            .map(|bind| Port {
                bind: bind.parse().unwrap(),
                container: 4290,
            })
            .into();
        plan.validate().unwrap();
    }

    #[test]
    fn unsafe_or_contradictory_plans_are_refused() {
        type Change = fn(&mut Plan);
        let changes: [(&str, Change); 18] = [
            ("cluster_id", |p| p.cluster_id = "a b".into()),
            ("generation", |p| p.generation = 0),
            ("role name", |p| p.roles[0].name = "a.previous".into()),
            ("share a name", |p| p.roles[1].name = "database".into()),
            ("digest", |p| p.roles[0].image = "postgres:18".into()),
            ("digest", |p| {
                p.roles[0].image = format!("--privileged@sha256:{}", "a".repeat(64))
            }),
            ("volume", |p| p.roles[0].volumes[0].volume = "/etc".into()),
            ("volume", |p| {
                p.roles[0].volumes[0].volume = "x,src=/".into()
            }),
            ("one role", |p| {
                p.roles[0].volumes[0].volume = "ferry-1".into()
            }),
            ("absolute path", |p| {
                p.roles[0].files[0].path = "/a,readonly=false".into()
            }),
            ("absolute path", |p| {
                p.roles[0].files[0].path = "/a/../b".into()
            }),
            ("share a path", |p| {
                p.roles[0].files[0].path = "/data".into()
            }),
            ("mode", |p| p.roles[0].files[0].mode = 0o4755),
            ("variable name", |p| {
                p.roles[0].env.insert("A=B".into(), Secret("x".into()));
            }),
            ("one line", |p| {
                let value = Secret("x\nLD_PRELOAD=y".into());
                p.roles[0].env.insert("A".into(), value);
            }),
            ("seccomp", |p| {
                p.roles[1].seccomp = Some("unconfined".into())
            }),
            ("port", |p| {
                p.roles[1].ports[0].bind = "10.0.0.1:5432".parse().unwrap()
            }),
            ("readiness path", |p| {
                p.roles[0].ready = Ready::Http {
                    address: "127.0.0.1:1".parse().unwrap(),
                    path: "@evil".into(),
                    tls: None,
                    expect: BTreeMap::new(),
                }
            }),
        ];
        for (reason, change) in changes {
            let mut changed = plan();
            change(&mut changed);
            let error = changed.validate().unwrap_err().to_string();
            assert!(error.contains(reason), "{reason}: {error}");
        }
    }
}
