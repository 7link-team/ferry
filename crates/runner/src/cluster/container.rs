//! From a typed role to a container: its files on the host and the options
//! given to `docker create`, each as an argument of its own.

use ferry_protocol::cluster::{Role, Secret};
use std::{ffi::OsString, path::Path};

pub(super) const LABEL_CLUSTER: &str = "ferry.cluster_id";
pub(super) const LABEL_GENERATION: &str = "ferry.generation";
const ENV: &str = "env";
const SECCOMP: &str = "seccomp.json";
/// Both networks belong to this host alone. They are separate so that no role
/// reaches the database except through the proxy.
pub(super) const NETWORK: &str = "ferry-cluster";
pub(super) const DATABASE_NETWORK: &str = "ferry-cluster-database";
pub(super) const RESTORE_NETWORK: &str = "ferry-cluster-restore";
pub(super) const RESTORE_NETWORK_FLAG: &str = "FERRY_RESTORE_ISOLATED";
pub(super) const COMPOSE_PROXY_NETWORK: &str = "FERRY_COMPOSE_PROXY_NETWORK";

pub(super) fn name(role: &str) -> String {
    format!("ferry-cluster-{role}")
}

/// The replaced container, kept until the new plan is complete. A role name
/// has no dot, so this is never the name of another role.
pub(super) fn previous(role: &str) -> String {
    format!("{}.previous", name(role))
}

pub(super) fn files_name(role: &str, generation: u64) -> String {
    format!("{role}.{generation}")
}

/// A role as one generation of its container.
pub(super) struct Spec<'a> {
    pub(super) role: &'a Role,
    pub(super) cluster_id: &'a str,
    pub(super) generation: u64,
    /// The database: in its own network, and never started by Docker itself,
    /// which could not know whether it still may run.
    pub(super) database: bool,
    pub(super) isolated: bool,
}

/// A file on the host for one container.
pub(super) struct HostFile {
    pub(super) name: String,
    pub(super) content: String,
    /// User, group and mode, if the container reads it rather than Docker.
    pub(super) owner: Option<(u32, u32, u32)>,
}

impl Spec<'_> {
    pub(super) fn network(&self) -> &'static str {
        if self.isolated {
            "none"
        } else if self.database {
            DATABASE_NETWORK
        } else if self.role.env.contains_key(RESTORE_NETWORK_FLAG) {
            RESTORE_NETWORK
        } else {
            NETWORK
        }
    }

    pub(super) fn files(&self) -> Vec<HostFile> {
        let lines = |(key, Secret(value)): (&String, &Secret)| format!("{key}={value}\n");
        let file = |name: &str, content: String, owner| HostFile {
            name: name.to_owned(),
            content,
            owner,
        };
        let environment = self
            .role
            .env
            .iter()
            .filter(|(key, _)| key.as_str() != COMPOSE_PROXY_NETWORK)
            .map(lines)
            .collect();
        let mut files = vec![file(ENV, environment, None)];
        for (index, given) in self.role.files.iter().enumerate() {
            let owner = Some((given.user, given.group, given.mode));
            files.push(file(&index.to_string(), given.content.0.clone(), owner));
        }
        files.extend(
            self.role
                .seccomp
                .iter()
                .map(|profile| file(SECCOMP, profile.clone(), None)),
        );
        files
    }

    /// Arguments of `docker create`. Secrets are not among them: arguments of
    /// a process are visible to every user of the host.
    pub(super) fn create_args(&self, files: &Path, sockets: &Path) -> Vec<OsString> {
        let role = self.role;
        let joined = |prefix: &str, file: &str, suffix: &str| {
            let mut text = OsString::from(prefix);
            text.push(files.join(file));
            text.push(suffix);
            text
        };
        let mut args: Vec<OsString> = vec!["create".into()];
        let mut option = |name: &str, value: OsString| args.extend([name.into(), value]);
        option("--name", name(&role.name).into());
        let restart = if self.database || self.isolated {
            "no"
        } else {
            "unless-stopped"
        };
        option("--restart", restart.into());
        option("--log-driver", "json-file".into());
        option("--log-opt", "max-size=10m".into());
        option("--log-opt", "max-file=3".into());
        option("--network", self.network().into());
        if self.network() == NETWORK
            && let Some(Secret(network)) = role.env.get(COMPOSE_PROXY_NETWORK)
        {
            option("--network", format!("name={network},alias=ferry").into());
        }
        option("--security-opt", "no-new-privileges:true".into());
        option("--stop-timeout", role.stop_grace_seconds.to_string().into());
        option(
            "--label",
            format!("{LABEL_CLUSTER}={}", self.cluster_id).into(),
        );
        option(
            "--label",
            format!("{LABEL_GENERATION}={}", self.generation).into(),
        );
        option("--env-file", joined("", ENV, ""));
        if role.seccomp.is_some() {
            option("--security-opt", joined("seccomp=", SECCOMP, ""));
        }
        for port in &role.ports {
            option(
                "--publish",
                format!("{}:{}/tcp", port.bind, port.container).into(),
            );
        }
        for mount in &role.volumes {
            let text = format!("type=volume,src={},dst={}", mount.volume, mount.path);
            option("--mount", text.into());
        }
        for (index, file) in role.files.iter().enumerate() {
            let target = format!(",dst={},readonly", file.path);
            option(
                "--mount",
                joined("type=bind,src=", &index.to_string(), &target),
            );
        }
        if let Some(directory) = &role.database_socket {
            let mut text = OsString::from("type=bind,src=");
            text.push(sockets);
            text.push(format!(",dst={directory},readonly"));
            option("--mount", text);
        }
        // The plan says how readiness is judged, not the image.
        args.push("--no-healthcheck".into());
        args.push(role.image.clone().into());
        args.extend(role.args.iter().map(Into::into));
        args
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster::fixture::plan;

    #[test]
    fn isolated_restore_selects_the_internal_network() {
        let mut role = plan(1)
            .roles
            .into_iter()
            .find(|role| role.name == "ferry")
            .unwrap();
        assert_eq!(
            Spec {
                role: &role,
                cluster_id: "test",
                generation: 1,
                database: false,
                isolated: false
            }
            .network(),
            NETWORK
        );
        role.env
            .insert(RESTORE_NETWORK_FLAG.into(), Secret("true".into()));
        assert_eq!(
            Spec {
                role: &role,
                cluster_id: "test",
                generation: 2,
                database: false,
                isolated: false
            }
            .network(),
            RESTORE_NETWORK
        );
    }

    #[test]
    fn a_role_becomes_separate_arguments_without_its_secrets() {
        let plan = plan(3);
        let role = plan.roles.iter().find(|role| role.name == "ferry").unwrap();
        let spec = Spec {
            role,
            cluster_id: &plan.cluster_id,
            generation: 3,
            database: false,
            isolated: false,
        };
        let args = spec.create_args(Path::new("files"), Path::new("sockets"));
        let has = |option: &str, value: &str| {
            let found = args.windows(2).any(|pair| pair == [option, value]);
            assert!(found, "{option} {value}: {args:?}");
        };
        has("--name", "ferry-cluster-ferry");
        has("--label", "ferry.cluster_id=c-1");
        has("--label", "ferry.generation=3");
        has("--stop-timeout", "30");
        has("--restart", "unless-stopped");
        has("--log-driver", "json-file");
        has("--log-opt", "max-size=10m");
        has("--log-opt", "max-file=3");
        has("--network", NETWORK);
        has(
            "--mount",
            "type=bind,src=sockets,dst=/run/ferry-database,readonly",
        );
        has("--publish", "10.0.0.1:4290:4290/tcp");
        has("--publish", "[fd00::1]:4290:4290/tcp");
        has("--mount", "type=volume,src=data-1,dst=/data");
        assert!(!format!("{args:?}").contains("secret"), "{args:?}");
        // What follows the image belongs to the container, whatever it says.
        assert_eq!(args[args.len() - 3], role.image.as_str());
        assert_eq!(args[args.len() - 2..], ["--privileged", "$(id); 'x"]);

        let files = spec.files();
        assert_eq!(files[0].content, "FERRY_MASTER_KEY=secret-master\n");
        assert_eq!(files[1].content, "secret-key");
        assert_eq!(files[1].owner, Some((10001, 10001, 0o400)));
        assert_eq!(files[2].name, SECCOMP);
    }
}
