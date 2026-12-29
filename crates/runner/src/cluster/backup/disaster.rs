use super::*;

const PLAN: &str = "recover-copy.json";
const REPORT: &str = "recover-missing.json";
const RETIRED: &str = "retired-cluster.json";
const RECOVERY_DATABASE: &str = "ferry-cluster-recovery-postgres";
const INSPECT: &str = "ferry-cluster-recovery-inspect";
const DATA: &str = "/var/lib/postgresql/data";
const CONFIRM: &str = "OTHER MACHINES ARE OFF";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(in crate::cluster) struct LocalCopy {
    pub(in crate::cluster) id: String,
    volume: String,
    container: String,
    system: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Attempt {
    source: LocalCopy,
    node: Node,
}

#[derive(Serialize, Deserialize)]
pub(in crate::cluster) struct Retired {
    pub cluster_id: String,
    pub id: String,
    pub certificates: super::super::certificates::Certificates,
}

pub(in crate::cluster) fn retired(dir: &Path) -> anyhow::Result<Option<Retired>> {
    read(dir.join(RETIRED))
}

fn candidates(store: &Store) -> Vec<LocalCopy> {
    let node = store.get();
    let mut copies: Vec<_> = node
        .replicas
        .local_verified()
        .map(|copy| LocalCopy {
            id: copy.id.clone(),
            volume: copy.volume.clone(),
            container: if node.database_volume() == copy.volume {
                container::name(database::ROLE)
            } else {
                container::name(&copy.role_name(false))
            },
            system: Some(copy.system.clone()),
        })
        .collect();
    if node.database == Some(Volume::Established)
        && !copies
            .iter()
            .any(|copy| copy.volume == node.database_volume())
    {
        copies.push(LocalCopy {
            id: node.database_volume().to_owned(),
            volume: node.database_volume().to_owned(),
            container: container::name(database::ROLE),
            system: None,
        });
    }
    copies
}

fn select(copies: &[LocalCopy], id: Option<&str>) -> anyhow::Result<LocalCopy> {
    let chosen = match id {
        Some(id) => copies.iter().find(|copy| copy.id == id),
        None if copies.len() == 1 => copies.first(),
        None => None,
    };
    chosen
        .cloned()
        .context(recovery::message(if copies.is_empty() {
            "runner.recoverUnavailable"
        } else {
            "runner.recoverSelect"
        }))
}

pub(in crate::cluster) fn confirm(answer: &str) -> anyhow::Result<()> {
    ensure!(
        answer.trim_end_matches(['\r', '\n']) == CONFIRM,
        "{}",
        recovery::message("runner.recoverDeclined")
    );
    Ok(())
}

async fn position(host: &Docker, copy: &LocalCopy) -> anyhow::Result<(String, String, bool)> {
    if host
        .container(&copy.container)
        .await?
        .is_some_and(|container| container.running)
        && let Ok(info) = super::super::host::postgres_sql(
            &copy.container,
            "
            SELECT CASE WHEN pg_is_in_recovery() THEN pg_last_wal_replay_lsn()
                        ELSE pg_current_wal_flush_lsn() END,
                   CASE WHEN pg_is_in_recovery() AND pg_last_xact_replay_timestamp() IS NOT NULL
                        THEN greatest(0, extract(epoch from now() - pg_last_xact_replay_timestamp()))::bigint END
        ",
        )
        .await
        && let Some((lsn, age)) = info.trim().split_once('|')
        && !lsn.is_empty()
    {
        return Ok((lsn.into(), age.into(), false));
    }
    let mut args = one_shot(INSPECT, "none");
    volume(&mut args, &copy.volume, "/copy", true);
    let checkpoint = r#"
        info="$(pg_controldata /copy)"
        lsn="$(printf '%s\n' "$info" | sed -n 's/^Latest checkpoint location: *//p')"
        stamp="$(printf '%s\n' "$info" | sed -n 's/^Time of latest checkpoint: *//p')"
        age=
        if epoch="$(date -d "$stamp" +%s 2>/dev/null)" && test -n "$stamp"; then
            age="$(($(date +%s) - epoch))"
            test "$age" -ge 0 || age=0
        fi
        printf '%s|%s\n' "$lsn" "$age"
    "#;
    args.extend(command(&[
        "--entrypoint",
        "/bin/sh",
        "-e",
        "LC_ALL=C",
        database::IMAGE,
        "-ceu",
        checkpoint,
    ]));
    let info = docker(&args, QUICK).await?;
    let (lsn, age) = info
        .trim()
        .split_once('|')
        .context("Missing PostgreSQL checkpoint position")?;
    Ok((lsn.into(), age.into(), true))
}

pub(in crate::cluster) async fn show_and_select(
    dir: &Path,
    store: &Store,
    id: Option<&str>,
) -> anyhow::Result<LocalCopy> {
    let node = store.get();
    let host = Docker::new(dir, &dir.join("sockets"))?;
    let mut available = Vec::new();
    println!("{}", recovery::message("runner.recoverCopies"));
    let unknown = recovery::message("runner.recoverUnknown");
    for copy in candidates(store) {
        if host.volume(&copy.volume).await?.flatten().as_deref() != Some(&node.cluster_id) {
            continue;
        }
        let (lsn, age, checkpoint) = position(&host, &copy).await.unwrap_or_default();
        let basis = if checkpoint {
            recovery::message("runner.recoverCheckpoint")
        } else {
            ""
        };
        println!(
            "  {}  {}  {}  {}",
            copy.id,
            if lsn.is_empty() { unknown } else { &lsn },
            if age.is_empty() { unknown } else { &age },
            basis,
        );
        available.push(copy);
    }
    select(&available, id)
}

fn identity(node: &Node) -> anyhow::Result<serde_json::Value> {
    Ok(serde_json::json!({
        "cluster_id": node.cluster_id,
        "ca_certificate": node.certificates.ca,
        "ca_key": node.certificates.ca_key.as_deref().context("Missing new cluster CA")?,
        "applicant": node.arguments.applicant(node.certificates.public_key()?, &node.host_token),
        "issued": Issued {
            certificate: node.certificates.node.clone(),
            serial: node.certificates.serial.clone(),
            valid_until: node.certificates.valid_until,
        }
    }))
}

fn create_attempt(old: &Node, image: node::Image, source: LocalCopy) -> anyhow::Result<Attempt> {
    let cluster_id = uuid::Uuid::new_v4().simple().to_string();
    let mut node = node::new_node(
        &old.arguments,
        &old.binds,
        image.asked,
        image.pinned,
        cluster_id,
    )?;
    node.master_key = old.master_key.clone();
    node.previous_master_keys
        .clone_from(&old.previous_master_keys);
    node.id = ((uuid::Uuid::new_v4().as_u128() & ((1u128 << 62) - 1)) + 1).to_string();
    let key = node
        .certificates
        .ca_key
        .clone()
        .context("Missing new cluster CA")?;
    node.certificates.renew_with(
        &node.cluster_id,
        &key,
        Some(&node.id),
        node.arguments.names(),
    )?;
    node.database_volume = Some(format!("ferry-cluster-db-{}", node.cluster_id));
    node.data_volume = Some(format!("ferry-cluster-data-{}", node.cluster_id));
    Ok(Attempt { source, node })
}

async fn clone_database(host: &Docker, source: &LocalCopy, node: &Node) -> anyhow::Result<()> {
    let mut args = one_shot(INSPECT, "none");
    volume(&mut args, &source.volume, "/copy", true);
    volume(&mut args, node.database_volume(), DATA, false);
    let script = r#"
        test -s /copy/PG_VERSION
        test ! -L /copy/pg_wal
        test -z "$(ls -A /copy/pg_tblspc)"
        system="$(pg_controldata /copy | sed -n 's/^Database system identifier: *//p')"
        test -n "$system"
        test -z "$1" || test "$1" = "$system"
        bytes="$(du -s -B1 /copy | cut -f1)"
        free="$(df -B1 --output=avail "$PGDATA" | tail -n1)"
        test "$free" -gt "$((bytes + 268435456))"
        cp -a /copy/. "$PGDATA/"
        rm -f "$PGDATA/postmaster.pid"
        printf 'local all postgres peer\nlocal all all scram-sha-256\nhost all all all scram-sha-256\n' > "$PGDATA/pg_hba.conf"
        sync -f "$PGDATA"
    "#;
    args.extend(command(&[
        "--entrypoint",
        "/bin/sh",
        "-e",
        "LC_ALL=C",
        database::IMAGE,
        "-ceu",
        script,
        "clone",
        source.system.as_deref().unwrap_or_default(),
    ]));
    ensure!(
        host.volume(node.database_volume())
            .await?
            .flatten()
            .as_deref()
            == Some(&node.cluster_id),
        "Recovery destination volume ownership changed"
    );
    docker(&args, LONG).await?;
    Ok(())
}

async fn isolated_postgres(control: &Path, node: &Node) -> anyhow::Result<PathBuf> {
    let sockets = control.join("pg-socket");
    fs::create_dir(&sockets)?;
    fs::set_permissions(&sockets, fs::Permissions::from_mode(0o777))?;
    let label = format!("{}={}", container::LABEL_CLUSTER, node.cluster_id);
    let mut args = command(&[
        "run",
        "--pull",
        "never",
        "-d",
        "--name",
        RECOVERY_DATABASE,
        "--network",
        "none",
        "--label",
        &label,
        "--stop-timeout",
        "5",
        "--security-opt",
        "no-new-privileges:true",
    ]);
    volume(&mut args, node.database_volume(), DATA, false);
    bind(&mut args, &sockets, SOCKET, false)?;
    bind(&mut args, control, "/control", true)?;
    args.extend(command(&[
        database::IMAGE,
        "postgres",
        "-c",
        "listen_addresses=",
        "-c",
        "unix_socket_directories=/run/ferry-db",
        "-c",
        "primary_conninfo=",
        "-c",
        "primary_slot_name=",
        "-c",
        "synchronous_standby_names=",
        "-c",
        "restore_command=",
        "-c",
        "archive_mode=off",
    ]));
    docker(&args, QUICK).await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
    let sql = "SELECT CASE WHEN pg_is_in_recovery() THEN pg_promote(true, 5) ELSE true END;";
    loop {
        let args = [
            "exec",
            "--user",
            "postgres",
            RECOVERY_DATABASE,
            "psql",
            "-h",
            SOCKET,
            "-XAt",
            "-U",
            "postgres",
            "-d",
            "postgres",
            "-c",
            sql,
        ];
        if docker(&args, QUICK)
            .await
            .is_ok_and(|answer| answer.trim() == "t")
        {
            return Ok(sockets);
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "Could not promote the local recovery copy"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn recover_files(
    control: &Path,
    sockets: &Path,
    node: &Node,
    old: &Node,
    local_files: bool,
) -> anyhow::Result<Vec<String>> {
    let sql = format!(
        "ALTER ROLE postgres PASSWORD '{}';\nALTER ROLE ferry PASSWORD '{}';\n\
         ALTER SYSTEM RESET synchronous_standby_names;\nALTER SYSTEM RESET primary_conninfo;\n\
         ALTER SYSTEM RESET primary_slot_name;\n\
         SELECT pg_drop_replication_slot(slot_name) FROM pg_replication_slots;\n",
        node.superuser_password, node.database_password,
    );
    private_file(control, "roles.sql", sql.as_bytes())?;
    docker(&["exec", RECOVERY_DATABASE, "/bin/sh", "-ec",
        "gosu postgres psql -h /run/ferry-db -v ON_ERROR_STOP=1 -U postgres -d postgres < /control/roles.sql"],
        QUICK).await?;
    admin_env(
        control,
        Some((&node.master_key, &node.previous_master_keys)),
        Some(&node.database_password),
    )?;
    private_file(
        control,
        "identity.json",
        &serde_json::to_vec(&identity(node)?)?,
    )?;
    let mut args = one_shot(ADMIN, "none");
    bind(&mut args, control, "/control", true)?;
    bind(&mut args, sockets, SOCKET, true)?;
    volume(&mut args, node.data_volume(), "/data", false);
    if local_files {
        volume(&mut args, old.data_volume(), "/survivor", true);
    }
    args.extend(command(&[
        "--entrypoint",
        "/bin/sh",
        &node.pinned,
        "-ec",
        ". /control/env; exec /usr/local/bin/ferry-server admin \"$@\"",
        "admin",
        "recover-copy",
        "--identity-file",
        "/control/identity.json",
        "--node-id",
        &node.id,
        "--old-cluster",
        &old.cluster_id,
    ]));
    let missing = serde_json::from_str(&docker(&args, LONG).await?)?;
    let mut owner = one_shot(ADMIN, "none");
    volume(&mut owner, node.data_volume(), "/data", false);
    owner.extend(command(&[
        "--entrypoint",
        "/bin/sh",
        &node.pinned,
        "-ec",
        "chown -R 10001:10001 /data; sync -f /data",
    ]));
    docker(&owner, LONG).await?;
    Ok(missing)
}

pub(in crate::cluster) fn report(dir: &Path) -> anyhow::Result<()> {
    let missing: Vec<String> = read(dir.join(REPORT))?.context("Missing recovery report")?;
    println!("{}", recovery::message("runner.recoverMissing"));
    for id in missing {
        println!("  {id}");
    }
    println!("{}", recovery::message("runner.recoverIsolated"));
    Ok(())
}

pub(in crate::cluster) async fn prepare(
    stage: &Path,
    old: &Store,
    source: LocalCopy,
) -> anyhow::Result<()> {
    let _old_lock = acquire(old.directory())?;
    let _lock = acquire(stage)?;
    if Store::load(stage)?.is_some() {
        return Ok(());
    }
    let old_node = old.get();
    ensure!(
        candidates(old).contains(&source),
        "{}",
        recovery::message("runner.recoverUnavailable")
    );
    let mut attempt = match read::<Attempt>(stage.join(PLAN))? {
        Some(attempt) => {
            ensure!(
                attempt.source == source,
                "Use the same copy to resume disaster recovery"
            );
            attempt
        }
        None => {
            let attempt = create_attempt(&old_node, old.image()?, source)?;
            private_file(stage, PLAN, &serde_json::to_vec(&attempt)?)?;
            attempt
        }
    };
    let node = &mut attempt.node;
    let host = Docker::new(stage, &stage.join("sockets"))?;
    ensure!(
        host.volume(&attempt.source.volume)
            .await?
            .flatten()
            .as_deref()
            == Some(&old_node.cluster_id),
        "Source volume ownership changed"
    );
    for name in [RECOVERY_DATABASE, ADMIN, INSPECT] {
        remove(&host, name).await?;
    }
    for name in [node.database_volume(), node.data_volume()] {
        if let Some(owner) = host.volume(name).await? {
            ensure!(
                owner.as_deref() == Some(&node.cluster_id),
                "Recovery volume ownership changed"
            );
            host.remove_volume(name).await?;
        }
        host.create_volume(name, &node.cluster_id).await?;
    }
    let scratch = workspace(stage)?;
    let control = scratch.path();
    let result = async {
        clone_database(&host, &attempt.source, node).await?;
        let sockets = isolated_postgres(control, node).await?;
        let files = host
            .volume(old_node.data_volume())
            .await?
            .flatten()
            .as_deref()
            == Some(&old_node.cluster_id);
        recover_files(control, &sockets, node, &old_node, files).await
    }
    .await;
    if result.is_ok() {
        docker(&["stop", "--timeout", "5", RECOVERY_DATABASE], QUICK).await?;
    }
    remove(&host, RECOVERY_DATABASE).await?;
    let missing = result?;
    node.database = Some(Volume::Established);
    let gateway = host.role_gateway(container::RESTORE_NETWORK).await?;
    let plan = node.isolation_plan(gateway, &node.original_image(), 1);
    plan.validate()?;
    Journal {
        names: [node::SERVER.to_owned()].into_iter().collect(),
        current: Stage::after(plan, None),
        committed: None,
        phase: Phase::Applying,
        error: None,
        volumes: [(node.data_volume().to_owned(), Volume::Established)]
            .into_iter()
            .collect(),
    }
    .store(stage)?;
    private_file(stage, ISOLATING, b"1\n")?;
    let mut certificates = old_node.certificates;
    certificates.ca_key = None;
    private_file(
        stage,
        RETIRED,
        &serde_json::to_vec(&Retired {
            cluster_id: old_node.cluster_id,
            id: old_node.id,
            certificates,
        })?,
    )?;
    private_file(stage, REPORT, &serde_json::to_vec(&missing)?)?;
    Store::create(stage, attempt.node)?;
    fs::remove_file(stage.join(PLAN))?;
    File::open(stage)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirmation_is_exact() {
        assert!(confirm("OTHER MACHINES ARE OFF\r\n").is_ok());
        assert!(confirm("OTHER MACHINES ARE OFF \n").is_err());
        assert!(confirm("yes\n").is_err());
        assert!(confirm("").is_err());
    }

    #[test]
    fn selecting_multiple_copies_requires_an_exact_id() {
        let copy = |id: &str| LocalCopy {
            id: id.into(),
            volume: id.into(),
            container: id.into(),
            system: None,
        };
        let copies = [copy("first"), copy("second")];
        assert_eq!(select(&copies[..1], None).unwrap(), copies[0]);
        assert_eq!(select(&copies, Some("second")).unwrap(), copies[1]);
        assert!(select(&copies, None).is_err());
        assert!(select(&copies, Some("other")).is_err());
    }
}
