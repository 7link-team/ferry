//! Carries out one plan at a time as a transaction: every role becomes ready,
//! or the host returns to the plan it completed before. Each step first looks
//! at what is there, so that continuing after a stop at any point is the same
//! code as doing it for the first time.

use super::{
    Command, Shared,
    container::{self, Spec},
    host::{Container, Host},
    journal::{self, Journal, Stage, Volume},
};
use anyhow::{Context, anyhow, ensure};
use ferry_protocol::cluster::{Phase, Plan, Refusal, Role, Status};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::sync::mpsc;

/// How often a plan is tried again when a Docker command fails.
const ATTEMPTS: u32 = 3;

/// Why a plan did not get through.
pub(super) enum Halt {
    /// Trying again cannot help.
    Final(anyhow::Error),
    /// A command failed; Docker may just be restarting.
    Action(anyhow::Error),
}

impl From<anyhow::Error> for Halt {
    fn from(error: anyhow::Error) -> Self {
        Self::Action(error)
    }
}

pub(super) struct Executor<H> {
    dir: PathBuf,
    host: H,
    journal: Option<Journal>,
    ready: BTreeMap<String, Result<(), String>>,
    shared: Arc<Shared>,
    /// One second, shorter in tests.
    second: Duration,
}

impl<H: Host> Executor<H> {
    pub(super) fn new(dir: PathBuf, host: H, shared: Arc<Shared>, second: Duration) -> Self {
        Self {
            dir,
            host,
            journal: None,
            ready: BTreeMap::new(),
            shared,
            second,
        }
    }

    /// Ends only with the process, or when nobody can send commands any more.
    pub(super) async fn run(mut self, mut commands: mpsc::UnboundedReceiver<Command>) {
        // An unreadable journal is not an empty one: volumes may hold data.
        let unusable = match Journal::load(&self.dir) {
            Ok(journal) => {
                self.journal = journal;
                None
            }
            Err(error) => Some(format!("{error:#}")),
        };
        if let Some(error) = &unusable {
            tracing::error!(%error, "集群计划无法继续");
            self.shared.publish(
                Status {
                    error: Some(error.clone()),
                    ..Default::default()
                },
                None,
            );
        }
        let mut starting = true;
        loop {
            if unusable.is_none() {
                self.publish();
                while let Err(error) = self.settle_ordinary(&mut starting).await {
                    tracing::error!(error = %format!("{error:#}"), "集群日志无法写入，稍后重试");
                    tokio::time::sleep(5 * self.second).await;
                }
            }
            let next = tokio::select! {
                command = commands.recv() => command,
                _ = tokio::time::sleep(self.second), if self.shared.view.borrow().busy() => continue,
            };
            let Some(command) = next else {
                return;
            };
            let (reply, result, asked) = match command {
                _ if unusable.is_some() => {
                    let (reply, asked) = command.split();
                    (reply, Err(anyhow!(unusable.clone().unwrap())), asked)
                }
                Command::Plan(plan, allow_rollback, reply) => {
                    let asked = (plan.cluster_id.clone(), plan.generation);
                    let result = async {
                        #[cfg(target_os = "linux")]
                        let _guard = super::upgrade::ordinary_action(&self.dir).await?;
                        self.refresh()?;
                        self.accept(*plan, allow_rollback).await
                    }
                    .await;
                    (reply, result, Some(asked))
                }
                Command::Status(reply) => {
                    let result = self.refresh();
                    if result.is_ok() {
                        self.probe().await;
                    }
                    (reply, result, None)
                }
                Command::Resume(reply) => {
                    let result = self
                        .ordinary()
                        .and_then(|_guard| self.refresh().and_then(|()| self.resume()));
                    (reply, result, None)
                }
                Command::Rollback(reply) => {
                    let result = self
                        .ordinary()
                        .and_then(|_guard| self.refresh().and_then(|()| self.roll_back()));
                    (reply, result, None)
                }
            };
            let mut status = self.shared.status();
            let result = result.map_err(|error| format!("{error:#}"));
            if let (Err(reason), Some((cluster_id, generation))) = (&result, asked) {
                tracing::warn!(%reason, generation, "集群计划被拒绝");
                status.refused = Some(Refusal {
                    cluster_id,
                    generation,
                    reason: reason.clone(),
                });
            }
            let _ = reply.send((status, result));
        }
    }

    fn ordinary(&self) -> anyhow::Result<Option<std::fs::File>> {
        #[cfg(target_os = "linux")]
        {
            super::upgrade::ordinary(&self.dir).map(Some)
        }
        #[cfg(not(target_os = "linux"))]
        Ok(None)
    }

    fn refresh(&mut self) -> anyhow::Result<()> {
        let disk = Journal::load(&self.dir)?;
        if disk.as_ref().map(|journal| &journal.current)
            != self.journal.as_ref().map(|journal| &journal.current)
        {
            self.ready.clear();
            self.journal = disk;
            self.publish();
        }
        Ok(())
    }

    async fn settle_ordinary(&mut self, starting: &mut bool) -> anyhow::Result<()> {
        let Ok(_guard) = self.ordinary() else {
            return Ok(());
        };
        self.refresh()?;
        if std::mem::take(starting)
            && let Err(error) = self.restart_committed_server().await
        {
            tracing::warn!(%error, "Could not restart the committed Server container");
        }
        self.settle().await
    }

    async fn restart_committed_server(&self) -> anyhow::Result<()> {
        let Some(journal) = self
            .journal
            .as_ref()
            .filter(|journal| journal.phase == Phase::Committed)
        else {
            return Ok(());
        };
        #[cfg(target_os = "linux")]
        if super::rotation::pending(&self.dir)
            || super::backup::isolating(&self.dir)?
            || super::node::Store::load(&self.dir)?.is_some_and(|store| store.get().removed)
        {
            return Ok(());
        }
        let stage = &journal.current;
        let Some(role) = stage
            .plan
            .roles
            .iter()
            .find(|role| role.name == super::node::SERVER)
        else {
            return Ok(());
        };
        let Some(generation) = stage.generation(&role.name) else {
            return Ok(());
        };
        let name = container::name(&role.name);
        let Some(found) = self.ours(&name).await? else {
            return Ok(());
        };
        if found.running || found.generation != Some(generation) {
            return Ok(());
        }
        for mount in &role.volumes {
            ensure!(
                journal.volumes.get(&mount.volume) == Some(&Volume::Established)
                    && self.host.volume(&mount.volume).await?.flatten().as_ref()
                        == Some(&stage.plan.cluster_id),
                "The committed Server volume {} is missing or does not belong to this cluster",
                mount.volume,
            );
        }
        self.host.start(&name).await
    }

    fn publish(&self) {
        let journal = self.journal.as_ref();
        self.shared.publish(
            journal.map(|j| j.status(&self.ready)).unwrap_or_default(),
            journal.map(|j| Arc::new(j.current.plan.clone())),
        );
    }

    /// Nothing the journal does not say yet may be done or believed.
    fn save(&mut self, next: Journal) -> anyhow::Result<()> {
        next.store(&self.dir)?;
        self.journal = Some(next);
        self.publish();
        Ok(())
    }

    fn journal(&self) -> &Journal {
        self.journal.as_ref().expect("only used with a plan")
    }

    async fn accept(&mut self, plan: Plan, allow_rollback: bool) -> anyhow::Result<()> {
        plan.validate()?;
        let next = match &self.journal {
            None => {
                let volumes = journal::retained_volumes(&self.dir, &plan.cluster_id)?;
                self.require_unused(&plan, &volumes).await?;
                Journal {
                    names: names(&plan).collect(),
                    current: Stage::after(plan, None),
                    committed: None,
                    phase: Phase::Applying,
                    error: None,
                    volumes,
                }
            }
            Some(journal) => {
                let known = &journal.current.plan;
                ensure!(
                    plan.cluster_id == known.cluster_id,
                    "此主机属于另一个集群（{}）",
                    known.cluster_id
                );
                if plan == *known {
                    self.probe().await;
                    return Ok(());
                }
                ensure!(
                    plan.generation > known.generation,
                    "计划的 generation 是 {}，此主机已有 {}",
                    plan.generation,
                    known.generation
                );
                Journal {
                    names: journal.names.iter().cloned().chain(names(&plan)).collect(),
                    current: Stage::after(plan, journal.committed.as_ref()),
                    committed: journal.committed.clone().filter(|_| allow_rollback),
                    phase: Phase::Applying,
                    error: None,
                    ..journal.clone()
                }
            }
        };
        self.ready.clear();
        self.save(next)
    }

    /// Before the first plan, nothing on the host may carry our names.
    async fn require_unused(
        &self,
        plan: &Plan,
        retained: &BTreeMap<String, Volume>,
    ) -> anyhow::Result<()> {
        for role in names(plan) {
            for name in [container::name(&role), container::previous(&role)] {
                ensure!(
                    self.host.container(&name).await?.is_none(),
                    "主机上已有同名容器 {name}"
                );
            }
        }
        for volume in plan.volumes() {
            ensure!(
                retained.contains_key(volume) || self.host.volume(volume).await?.is_none(),
                "主机上已有同名数据卷 {volume}"
            );
        }
        Ok(())
    }

    fn resume(&mut self) -> anyhow::Result<()> {
        let journal = self.journal.as_ref().context("此主机没有集群计划")?;
        ensure!(journal.phase == Phase::Failed, "没有失败的计划需要继续");
        self.shared.forget_rollback();
        self.save(Journal {
            phase: Phase::Applying,
            error: None,
            ..journal.clone()
        })
    }

    fn roll_back(&mut self) -> anyhow::Result<()> {
        let journal = self.journal.as_ref().context("此主机没有集群计划")?;
        ensure!(journal.phase == Phase::Failed, "没有未完成的计划可以退回");
        ensure!(
            journal.committed.is_some(),
            "这是首次部署，没有可以退回的计划"
        );
        self.save(Journal {
            phase: Phase::Reverting,
            ..journal.clone()
        })
    }

    /// Finishes whatever the journal says is unfinished. Fails only if the
    /// journal cannot be written.
    async fn settle(&mut self) -> anyhow::Result<()> {
        while let Some(journal) = self.journal.clone() {
            let generation = journal.current.plan.generation;
            let next = match journal.phase {
                Phase::Applying => {
                    tracing::info!(generation, "应用集群计划");
                    match self.drive(&journal.current).await {
                        Ok(()) => Journal {
                            phase: Phase::Committed,
                            committed: Some(journal.current),
                            error: None,
                            ..self.journal().clone()
                        },
                        Err(error) => Journal {
                            // The first deployment has nothing to return to
                            // and leaves everything in place to look at.
                            phase: match journal.committed {
                                Some(_) => Phase::Reverting,
                                None => Phase::Failed,
                            },
                            error: Some(error),
                            ..self.journal().clone()
                        },
                    }
                }
                Phase::Reverting => {
                    let before = journal.committed.context("日志没有可恢复的计划")?;
                    let mut error = journal.error.unwrap_or_else(|| "按要求退回".into());
                    tracing::warn!(generation, %error, "恢复上一个集群计划");
                    if let Err(reason) = self.drive(&before).await {
                        error = format!("{error}；恢复上一个计划也未完成：{reason}");
                    }
                    Journal {
                        phase: Phase::Failed,
                        error: Some(error),
                        ..self.journal().clone()
                    }
                }
                Phase::Committed | Phase::Failed => {
                    // Left over from a stop right after the last write.
                    if let Err(error) = self.tidy().await {
                        tracing::warn!(error = %format!("{error:#}"), "旧容器或旧配置未能清理");
                    }
                    return Ok(());
                }
            };
            self.save(next)?;
        }
        Ok(())
    }

    /// Brings the host to `target`, outlasting a Docker that is not there.
    async fn drive(&mut self, target: &Stage) -> Result<(), String> {
        let mut attempt = 1;
        loop {
            match self.converge(target).await {
                Ok(()) => return Ok(()),
                Err(Halt::Final(error)) => return Err(format!("{error:#}")),
                Err(Halt::Action(error)) => {
                    let error = format!("{error:#}");
                    tracing::warn!(%error, attempt, "集群计划的一个步骤失败");
                    if !self.host.available().await {
                        // Not the plan's fault, and nothing else can be done.
                        while !self.host.available().await {
                            tokio::time::sleep(5 * self.second).await;
                        }
                        continue;
                    }
                    if attempt == ATTEMPTS {
                        return Err(error);
                    }
                    attempt += 1;
                    tokio::time::sleep(5 * self.second).await;
                }
            }
        }
    }

    async fn converge(&mut self, target: &Stage) -> Result<(), Halt> {
        for role in &target.plan.roles {
            self.heed_rollback()?;
            let spec = spec(target, role)?;
            if self.existing(&spec).await?.is_none() {
                self.host.pull(&role.image).await?;
                self.host.write_files(&spec).await?;
            }
        }
        // Before anything is skipped, started or restored: Docker silently
        // replaces a missing volume with an empty one.
        self.check_volumes(target).await?;
        for role in self.stop_order() {
            self.heed_rollback()?;
            self.set_aside(&role, target).await?;
        }
        for role in &target.plan.roles {
            self.heed_rollback()?;
            self.bring_up(&spec(target, role)?).await?;
        }
        self.wait_ready(target).await
    }

    /// Last started first, by the plan whose containers are being replaced;
    /// before them whatever failed plans have left.
    fn stop_order(&self) -> Vec<String> {
        let journal = self.journal();
        let mut order: Vec<_> = journal
            .committed
            .iter()
            .flat_map(|stage| names(&stage.plan))
            .collect();
        for name in names(&journal.current.plan).chain(journal.names.iter().cloned()) {
            if !order.contains(&name) {
                order.push(name);
            }
        }
        order.reverse();
        order
    }

    fn heed_rollback(&self) -> Result<(), Halt> {
        let journal = self.journal();
        if journal.phase == Phase::Applying
            && self.shared.rollback_asked(journal.current.plan.generation)
        {
            return Err(Halt::Final(anyhow!("按要求退回")));
        }
        Ok(())
    }

    /// The container of this generation, under its own name or set aside.
    async fn existing(&self, spec: &Spec<'_>) -> anyhow::Result<Option<(String, Container)>> {
        let role = &spec.role.name;
        for name in [container::name(role), container::previous(role)] {
            if let Some(found) = self.ours(&name).await?
                && found.generation == Some(spec.generation)
            {
                return Ok(Some((name, found)));
            }
        }
        Ok(None)
    }

    /// A container under one of our names, which must belong to the cluster.
    async fn ours(&self, name: &str) -> anyhow::Result<Option<Container>> {
        let found = self.host.container(name).await?;
        if let Some(found) = &found {
            ensure!(
                found.cluster_id.as_ref() == Some(&self.journal().current.plan.cluster_id),
                "容器 {name} 不属于本集群"
            );
        }
        Ok(found)
    }

    async fn check_volumes(&mut self, target: &Stage) -> Result<(), Halt> {
        let cluster_id = target.plan.cluster_id.clone();
        // The volumes to return to count as well: without them the switch
        // could not be undone.
        let before = self.journal().committed.clone();
        let names: BTreeSet<String> = target
            .plan
            .volumes()
            .chain(before.iter().flat_map(|stage| stage.plan.volumes()))
            .map(str::to_owned)
            .collect();
        for name in names {
            let found = self.host.volume(&name).await?;
            let state = self.journal().volumes.get(&name).copied();
            let foreign = found
                .as_ref()
                .is_some_and(|owner| owner.as_ref() != Some(&cluster_id));
            if foreign {
                return Err(Halt::Final(anyhow!("数据卷 {name} 不属于本集群")));
            }
            match (state, found) {
                (Some(Volume::Established), Some(_)) => {}
                (Some(Volume::Established), None) => {
                    return Err(Halt::Final(anyhow!("数据卷 {name} 已丢失，不会用空卷代替")));
                }
                (None, Some(_)) => {
                    return Err(Halt::Final(anyhow!("主机上已有未记录的数据卷 {name}")));
                }
                (Some(Volume::Creating) | None, found) => {
                    if state.is_none() {
                        self.record(&name, Volume::Creating)?;
                    }
                    if found.is_none() {
                        self.host.create_volume(&name, &cluster_id).await?;
                        let created = self.host.volume(&name).await?;
                        if created.flatten().as_ref() != Some(&cluster_id) {
                            return Err(Halt::Action(anyhow!("数据卷 {name} 创建后核对不符")));
                        }
                    }
                    self.record(&name, Volume::Established)?;
                }
            }
        }
        Ok(())
    }

    fn record(&mut self, volume: &str, state: Volume) -> anyhow::Result<()> {
        let mut next = self.journal().clone();
        next.volumes.insert(volume.to_owned(), state);
        self.save(next)
    }

    /// Makes room for `target`: the completed plan's container is kept under
    /// another name, anything else is a leftover of a plan that failed.
    async fn set_aside(&self, role: &str, target: &Stage) -> anyhow::Result<()> {
        let name = container::name(role);
        let Some(found) = self.ours(&name).await? else {
            return Ok(());
        };
        if found.generation.is_some() && found.generation == target.generation(role) {
            return Ok(());
        }
        self.host.stop(&name).await?;
        if !self.completed(role, &found) {
            return self.host.remove(&name).await;
        }
        let previous = container::previous(role);
        if let Some(stale) = self.ours(&previous).await? {
            // Both would be the completed plan's; that cannot come from here.
            ensure!(!self.completed(role, &stale), "容器 {previous} 重复");
            self.host.remove(&previous).await?;
        }
        self.host.rename(&name, &previous).await
    }

    /// Whether this is the container the last completed plan runs.
    fn completed(&self, role: &str, found: &Container) -> bool {
        let committed = self.journal().committed.as_ref();
        let generation = committed.and_then(|stage| stage.generation(role));
        generation.is_some() && generation == found.generation
    }

    async fn bring_up(&self, spec: &Spec<'_>) -> anyhow::Result<()> {
        let name = container::name(&spec.role.name);
        let running = match self.existing(spec).await? {
            Some((found, container)) => {
                if found != name {
                    self.host.rename(&found, &name).await?;
                }
                container.running
            }
            None => {
                self.host.create(spec).await?;
                false
            }
        };
        if !running {
            self.host.start(&name).await?;
        }
        Ok(())
    }

    async fn wait_ready(&mut self, target: &Stage) -> Result<(), Halt> {
        let limit = self.second * target.plan.ready_timeout_seconds;
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            self.heed_rollback()?;
            self.check(target).await;
            let waiting: Vec<_> = self
                .ready
                .iter()
                .filter_map(|(role, result)| {
                    let error = result.as_ref().err()?;
                    Some(format!("{role}：{error}"))
                })
                .collect();
            if waiting.is_empty() {
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(Halt::Final(anyhow!("未能就绪：{}", waiting.join("；"))));
            }
            tokio::time::sleep(2 * self.second).await;
        }
    }

    async fn check(&mut self, stage: &Stage) {
        let mut ready = BTreeMap::new();
        for role in &stage.plan.roles {
            ready.insert(role.name.clone(), self.host.ready(role).await);
        }
        self.ready = ready;
        self.publish();
    }

    async fn probe(&mut self) {
        if let Some(stage) = self.journal.as_ref().map(|j| j.effective().clone()) {
            self.check(&stage).await;
        }
    }

    /// Removes what no plan returns to any more.
    async fn tidy(&self) -> anyhow::Result<()> {
        for role in &self.journal().names {
            let previous = container::previous(role);
            if let Some(found) = self.ours(&previous).await?
                && (self.journal().phase == Phase::Committed || !self.completed(role, &found))
            {
                self.host.remove(&previous).await?;
            }
        }
        let journal = self.journal();
        // After a failure `resume` may still want the failed plan's files.
        let stages = [
            Some(&journal.current).filter(|_| journal.phase == Phase::Failed),
            journal.committed.as_ref(),
        ];
        let keep = stages
            .into_iter()
            .flatten()
            .flat_map(|stage| &stage.generations)
            .map(|(role, generation)| container::files_name(role, *generation))
            .collect();
        self.host.forget_files(&keep).await
    }
}

fn names(plan: &Plan) -> impl Iterator<Item = String> {
    plan.roles.iter().map(|role| role.name.clone())
}

fn spec<'a>(stage: &'a Stage, role: &'a Role) -> anyhow::Result<Spec<'a>> {
    Ok(Spec {
        role,
        cluster_id: &stage.plan.cluster_id,
        generation: stage
            .generation(&role.name)
            .context("日志缺少角色的 generation")?,
        database: false,
        isolated: false,
    })
}
