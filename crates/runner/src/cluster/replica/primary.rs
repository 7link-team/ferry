use super::*;
use crate::cluster::{certificates, channel, database::Gate, host::Docker};
use ferry_protocol::cluster::members::Members;
use std::{
    collections::{BTreeMap, BTreeSet},
    net::SocketAddr,
    sync::Mutex,
    time::Instant,
};
use tokio_rustls::rustls::pki_types::CertificateDer;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Grant {
    id: String,
    password: Secret,
    ready: bool,
    retiring: bool,
}

pub(in crate::cluster) struct Primary {
    host: Docker,
    store: Arc<Store>,
    gate: Gate,
    control: tokio::sync::Mutex<()>,
    allowed: watch::Sender<BTreeSet<String>>,
    reports: Mutex<BTreeMap<String, (Instant, Report)>>,
}

fn admitted(members: &Members, member: &str, gate: Option<SocketAddr>) -> anyhow::Result<()> {
    ensure!(
        chosen(members).iter().any(|m| m.id == member),
        "此成员未被选为备用副本"
    );
    gate.context("主库尚未开放").map(drop)
}

impl Primary {
    pub(in crate::cluster) fn start(
        host: Docker,
        store: Arc<Store>,
        gate: Gate,
        status: watch::Sender<Vec<Status>>,
    ) -> Arc<Self> {
        let allowed = store
            .get()
            .replicas
            .grants
            .into_values()
            .filter(|g| g.ready && !g.retiring)
            .map(|g| g.id)
            .collect();
        let (allowed, _) = watch::channel(allowed);
        let primary = Arc::new(Self {
            host,
            store,
            gate,
            allowed,
            control: Default::default(),
            reports: Default::default(),
        });
        tokio::spawn(primary.clone().reconcile(status));
        primary
    }

    pub(in crate::cluster) async fn answer(
        &self,
        mut stream: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
        member: &str,
        certificate: &CertificateDer<'_>,
    ) -> anyhow::Result<()> {
        let mut members = self.store.members();
        let mut gate = self.gate.clone();
        self.check_member(member, certificate)?;
        gate.borrow_and_update();
        let request: Request = tokio::time::timeout(CONTROL, join::read(&mut stream)).await??;
        if let Request::Stream { id, epoch, backup } = request {
            let mut allowed = self.allowed.subscribe();
            let record = self.store.get();
            let decision = self.store.record();
            ensure!(
                !decision.requires_lease()
                    || (decision.epoch == epoch
                        && self.store.is_primary(true)
                        && epoch > record.replicas.refused_through),
                "Replication epoch refused"
            );
            ensure!(
                record
                    .replicas
                    .grants
                    .get(member)
                    .is_some_and(|g| g.id == id)
                    && allowed.borrow_and_update().contains(&id),
                "没有此副本的复制授权"
            );
            let address = (*gate.borrow()).context("主库尚未开放")?;
            let copying = async {
                join::write(&mut stream, &Reply::Streaming).await?;
                wire::relay(stream, address, &login(&id), backup).await
            };
            tokio::select! {
                biased;
                _ = gate.changed() => Ok(()),
                _ = members.wait_for(|members| {
                    channel::denied(certificate, members) || !picked(&self.store).iter().any(|m| m.id == member)
                }) => Ok(()),
                _ = async {
                    loop {
                        let record = self.store.record();
                        if record.requires_lease() && (record.epoch != epoch || !self.store.is_primary(true)) { break; }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                } => Ok(()),
                _ = allowed.wait_for(|allowed| !allowed.contains(&id)) => Ok(()),
                result = copying => result,
            }
        } else {
            let result = self.manage(member, certificate, request).await;
            let reply = result.unwrap_or_else(|e| Reply::Refused(e.to_string()));
            join::write(&mut stream, &reply).await
        }
    }

    async fn manage(
        &self,
        member: &str,
        certificate: &CertificateDer<'_>,
        request: Request,
    ) -> anyhow::Result<Reply> {
        if let Request::Report {
            progress,
            streaming,
            lag_bytes,
            lag_seconds,
        } = request
        {
            self.check_member(member, certificate)?;
            self.reports
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    member.to_owned(),
                    (
                        Instant::now(),
                        Report {
                            streaming: streaming || matches!(progress, Progress::Streaming),
                            progress,
                            lag_bytes,
                            lag_seconds,
                        },
                    ),
                );
            return Ok(Reply::Status(self.status()));
        }
        let _upgrade = crate::cluster::upgrade::mutation(&self.store.dir)?;
        let follows_selected = match &request {
            Request::Prepare { id } | Request::Inspect { id: Some(id) } => member
                .parse()
                .is_ok_and(|member| self.store.record().can_reuse_copy(member, id)),
            _ => false,
        };
        ensure!(
            !crate::cluster::upgrade::replicas_frozen(&self.store.dir) || follows_selected,
            "{}",
            crate::cluster::upgrade::message("upgradeBusy")
        );
        let _serial = self.control.lock().await;
        self.check_member(member, certificate)?;
        match request {
            Request::Inspect { id } => {
                let node = self.store.get();
                let grant = node.replicas.grants.get(member).filter(|grant| {
                    id.as_ref() == Some(&grant.id) && grant.ready && !grant.retiring
                });
                Ok(Reply::Info(self.inspect(grant, id.is_none()).await?))
            }
            Request::Prepare { id } => Ok(Reply::Prepared(self.prepare(member, id).await?)),
            Request::Discard { id } => {
                let node = self.store.get();
                if let Some(grant) = node.replicas.grants.get(member)
                    && grant.id == id
                {
                    self.retire(member, grant).await?;
                }
                Ok(Reply::Discarded)
            }
            Request::Stream { .. } | Request::Report { .. } => {
                unreachable!("handled before locking")
            }
        }
    }

    fn check_member(&self, member: &str, certificate: &CertificateDer<'_>) -> anyhow::Result<()> {
        let members = self.store.members();
        let members = members.borrow();
        ensure!(!channel::denied(certificate, &members), "证书已被停用");
        if self.store.record().requires_lease() {
            ensure!(
                picked(&self.store).iter().any(|m| m.id == member),
                "此成员未被选为备用副本"
            );
            ensure!(
                self.gate.borrow().is_some() && self.store.is_primary(true),
                "主库尚未开放"
            );
            Ok(())
        } else {
            admitted(&members, member, *self.gate.borrow())
        }
    }

    async fn inspect(&self, grant: Option<&Grant>, size: bool) -> anyhow::Result<Info> {
        let name = grant.map_or_else(String::new, |g| login(&g.id));
        let bytes = if size {
            "(SELECT coalesce(sum(pg_database_size(oid)), 0) FROM pg_database) + (SELECT coalesce(sum(size), 0) FROM pg_ls_waldir())"
        } else {
            "0"
        };
        let sql = format!(
            "SELECT json_build_object(
                'system', (pg_control_system()).system_identifier::text,
                'bytes', {bytes},
                'usable_slot', coalesce(s.wal_status <> 'lost' AND s.invalidation_reason IS NULL, false),
                'streaming', coalesce(r.state = 'streaming', false),
                'catching_up', coalesce(r.state = 'catchup', false),
                'lag_bytes', CASE WHEN r.replay_lsn IS NOT NULL THEN greatest(0, pg_wal_lsn_diff(pg_current_wal_lsn(), r.replay_lsn))::bigint END,
                'lag_seconds', CASE WHEN r.replay_lsn >= pg_current_wal_lsn() THEN 0 ELSE extract(epoch FROM r.replay_lag) END
             ) FROM (SELECT 1) AS one LEFT JOIN pg_replication_slots s ON s.slot_name = '{name}'
             LEFT JOIN pg_stat_replication r ON r.pid = s.active_pid;"
        );
        let output = self.host.primary_sql(&sql).await?;
        serde_json::from_str(&output).context("无法识别主库复制状态")
    }

    async fn prepare(&self, member: &str, id: String) -> anyhow::Result<Secret> {
        ensure!(valid_id(&id), "副本标识无效");
        let node = self.store.get();
        ensure!(
            !node
                .replicas
                .grants
                .iter()
                .any(|(who, grant)| who != member && grant.id == id),
            "副本标识已使用"
        );
        let grant = match node.replicas.grants.get(member) {
            Some(grant) if grant.id == id && !grant.retiring => grant.clone(),
            old => {
                if let Some(old) = old {
                    self.retire(member, old).await?;
                }
                let grant = Grant {
                    id,
                    password: Secret(certificates::secret()?),
                    ready: false,
                    retiring: false,
                };
                self.store.update(|n| {
                    n.replicas.grants.insert(member.to_owned(), grant.clone());
                })?;
                grant
            }
        };
        if !grant.ready {
            let free = self
                .host
                .disk_free(Some(&container::name(database::ROLE)))
                .await?;
            let limit = (free / 8 / MIB).clamp(64, 2048);
            check_space(free, limit * MIB)?;
            let role = login(&grant.id);
            let sql = format!(
                "SET log_statement = 'none';
                 SET log_min_duration_statement = -1;
                 SET log_min_duration_sample = -1;
                 SET log_transaction_sample_rate = 0;
                 SET log_min_error_statement = 'panic';
                 SET password_encryption = 'scram-sha-256';
                 DO $$ BEGIN
                     IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = '{role}') THEN
                         CREATE ROLE {role};
                     END IF;
                 END $$;
                 ALTER ROLE {role} LOGIN REPLICATION PASSWORD '{}';
                 ALTER SYSTEM SET max_slot_wal_keep_size = '{limit}MB';",
                grant.password.0
            );
            self.host.primary_sql(&sql).await?;
            self.reload_hba().await?;
            let setting = "SELECT setting FROM pg_settings WHERE name = 'max_slot_wal_keep_size';";
            let mut loaded = false;
            for _ in 0..5 {
                if self.host.primary_sql(setting).await?.trim().parse::<u64>() == Ok(limit) {
                    loaded = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            ensure!(loaded, "主库未能加载备用副本的 WAL 保留上限");
            self.host
                .primary_sql(&format!(
                    "SELECT pg_create_physical_replication_slot('{role}', true)
                 WHERE NOT EXISTS (SELECT 1 FROM pg_replication_slots WHERE slot_name = '{role}');"
                ))
                .await?;
            self.store.update(|n| {
                if let Some(saved) = n.replicas.grants.get_mut(member) {
                    saved.ready = true;
                }
            })?;
        }
        self.allowed.send_modify(|set| {
            set.insert(grant.id);
        });
        Ok(grant.password)
    }

    async fn retire(&self, member: &str, grant: &Grant) -> anyhow::Result<()> {
        if !grant.retiring {
            self.store.update(|n| {
                if let Some(saved) = n.replicas.grants.get_mut(member) {
                    saved.retiring = true;
                }
            })?;
        }
        self.allowed.send_modify(|set| {
            set.remove(&grant.id);
        });
        let role = login(&grant.id);
        self.host.primary_sql(&format!(
            "SELECT pg_terminate_backend(active_pid, 5000) FROM pg_replication_slots
             WHERE slot_name = '{role}' AND active_pid IS NOT NULL;
             SELECT pg_drop_replication_slot(slot_name) FROM pg_replication_slots WHERE slot_name = '{role}';
             DROP ROLE IF EXISTS {role};"
        )).await?;
        self.reload_hba().await?;
        self.store.update(|n| {
            n.replicas.grants.remove(member);
        })
    }

    async fn reload_hba(&self) -> anyhow::Result<()> {
        let roles: Vec<_> = self
            .store
            .get()
            .replicas
            .grants
            .into_values()
            .filter(|g| !g.retiring)
            .map(|g| login(&g.id))
            .collect();
        self.host.replica_hba(&roles).await?;
        let valid = self.host.primary_sql(
            "SELECT NOT EXISTS (SELECT 1 FROM pg_hba_file_rules WHERE error IS NOT NULL) AND pg_reload_conf();",
        ).await?;
        ensure!(valid.trim() == "t", "主库未能重新加载复制权限");
        Ok(())
    }

    pub(in crate::cluster) fn streaming(&self) -> BTreeSet<u64> {
        if self.gate.borrow().is_none() {
            return BTreeSet::new();
        }
        self.reports
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(_, (at, report))| report.streaming && at.elapsed() <= 5 * EVERY)
            .filter_map(|(id, _)| id.parse().ok())
            .collect()
    }

    fn status(&self) -> Vec<Status> {
        let node = self.store.get();
        let chosen = picked(&self.store);
        let mut reports = self.reports.lock().unwrap_or_else(|e| e.into_inner());
        reports.retain(|id, _| chosen.iter().any(|m| &m.id == id));
        chosen
            .into_iter()
            .map(|member| {
                let report = if self.gate.borrow().is_none() {
                    Report::progress(stopped("主库未开放"))
                } else {
                    match reports.get(&member.id) {
                        Some((last, report)) if last.elapsed() <= 5 * EVERY => report.clone(),
                        Some(_) => Report::progress(stopped("备用主机未报告状态")),
                        None if node.replicas.grants.contains_key(&member.id) => {
                            Report::progress(stopped("备用主机未报告状态"))
                        }
                        None => Report::progress(Progress::Preparing),
                    }
                };
                report.status(member)
            })
            .collect()
    }

    async fn reconcile(self: Arc<Self>, status: watch::Sender<Vec<Status>>) {
        let mut members = self.store.members();
        loop {
            status.send_replace(self.status());
            let database_online = self.gate.borrow().is_some();
            if database_online
                && let Ok(_upgrade) = crate::cluster::upgrade::mutation(&self.store.dir)
                && !crate::cluster::upgrade::replicas_frozen(&self.store.dir)
            {
                let _serial = self.control.lock().await;
                let node = self.store.get();
                let chosen = picked(&self.store);
                for (member, grant) in &node.replicas.grants {
                    let record = self.store.record();
                    let listed = member.parse().ok().and_then(|id| record.listed.get(&id));
                    if listed.is_none()
                        && (grant.retiring || !chosen.iter().any(|m| &m.id == member))
                        && let Err(error) = self.retire(member, grant).await
                    {
                        tracing::warn!(%error, "无法清理主库的复制授权");
                    }
                }
            }
            tokio::select! {
                _ = members.changed() => {}
                _ = tokio::time::sleep(EVERY) => {}
            }
        }
    }

    pub(in crate::cluster) fn streaming_ids(&self) -> BTreeMap<u64, String> {
        let streaming = self.streaming();
        self.store
            .get()
            .replicas
            .grants
            .into_iter()
            .filter_map(|(id, grant)| {
                let id = id.parse().ok()?;
                (streaming.contains(&id) && grant.ready && !grant.retiring)
                    .then_some((id, grant.id))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_selected_current_members_enter_an_open_primary() {
        let mut members = super::super::tests::members(&["1", "12", "4", "2"]);
        let open = Some(SocketAddr::from(([127, 0, 0, 1], 5432)));
        assert!(admitted(&members, "2", open).is_ok());
        assert!(admitted(&members, "4", open).is_ok());
        assert!(admitted(&members, "12", open).is_err());
        assert!(admitted(&members, "1", open).is_err());
        assert!(admitted(&members, "2", None).is_err());
        members.active.retain(|m| m.id != "2");
        assert!(admitted(&members, "2", open).is_err());
        assert!(admitted(&members, "12", open).is_ok());
    }
}
