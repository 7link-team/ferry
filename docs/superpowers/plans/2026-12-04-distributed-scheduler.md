# 分布式定时任务与调度控制台 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 一个持有租约的调度节点决定后台任务何时、在哪个节点执行；平台管理员在“系统监控 → 定时任务”管理内置任务与所有工作区定时任务。

**Architecture:** 新模块 `crates/server/src/scheduler/`：注册表（代码声明的内置任务）、纯函数路由、`Handle`（挂在 `AppState`，节点身份/开关/分片/计数/派发通道）、调度节点循环与执行器循环。现有后台循环尽量不重写：周期任务把循环体抽成处理函数，旧循环在 `s.scheduler.active()` 时跳过；常驻任务的循环保留在每个节点，只按 `s.scheduler.owns(key, id)` 过滤条目。新调度只在所有在线节点都上报 `scheduler_protocol >= 1` 时启用。

**Tech Stack:** Rust（axum、sea-orm、tokio、async-nats）；React + TypeScript（现有 ResourceTable、Tabs、i18n JSON）。

**Spec:** `docs/superpowers/specs/2026-12-04-distributed-scheduler-design.md`

## Global Constraints

- 三库兼容：SQLite / PostgreSQL / MySQL；迁移只增不删，`if !has_table/has_column` 守卫，`down` 不做破坏性回滚。
- 调度租约：锁键 `scheduler-leader`，TTL 30 000 ms，每 10 s 续期；owner = `"{worker_id}:{boot}"`。
- 在线执行器：`worker_ids.heartbeat_at >= now − 30 000`；`info.scheduler_protocol >= 1` 才计入新调度。
- 调度循环每 1 s；节点读取分配/开关每 10 s；执行器兜底轮询自己的 `queued` 记录每 2 s。
- 落库分级：间隔 < 60 000 ms 只在内存计时、只记失败/超时/慢执行；60 000–299 999 ms 插入 `queued` 并在成功后删除（`log_success=1` 保留）；≥ 300 000 ms 默认保留成功记录。
- 错过触发：接手时 `now − (旧租约 expires_at − 30 000) <= 300 000` 视为切换，工作区任务各补触发一次；否则按停机跳过（`cron.skipDowntime`）。
- `deployments.reconcile`、`holes.probe` 永久保留原锁 `deployment-reconciler`、`holes-probe`。
- 平台管理员对工作区任务：暂停/恢复/改调度只需 `Admin`；执行一次用 `Scope::for_actor(s, workspace, run_as)` 校验 `cron-jobs.run` 与 `validate`；永不改 `run_as`；工作区内写活动（actor=管理员，`details.by="platform"`），平台活动（`workspace_id=0`）也写一条。
- 文案：新增 i18n 键 6 种语言（en-US、zh-CN、zh-TW、ja-JP、ko-KR、ms-MY）齐全；Rust 侧错误用 `Message::new` 本地化键。
- 提交只 add 明确文件；提交信息结尾 `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`。

## Review Focus

1. 只有一个节点、或一个节点未升级（info 无 `scheduler_protocol`）时：新调度不启用，所有旧循环行为完全不变。→ Task 3 测试 `gate_requires_every_live_node`、Task 5/6 测试“未启用时旧行为”。
2. 调度节点失去租约后仍在跑（GC 停顿/网络分区）：它写 `next_trigger_at`/`assignment`/插入记录必须失败。→ Task 4 测试 `stale_leader_writes_are_fenced`。
3. 节点重启后拿回同一 `worker_id`：它重启前正在执行的 cron 运行/部署修订/告警投递应被判为失联，而重启后的新运行不应被误判。→ Task 7 测试 `restart_with_same_worker_id_orphans_only_old_boot`。
4. 节点数变化瞬间两个节点都认为自己拥有某健康检查：只执行一次（`due_at` CAS 仍在）。→ Task 6 测试 `overlapping_shards_still_claim_once`。
5. 平台管理员“执行一次”一个 run_as 已被移出工作区的任务：拒绝并给出原因，不创建运行。→ Task 8 测试 `run_once_is_refused_when_run_as_lost_permission`。

---

## 阶段一：引擎

### Task 1: 数据表与属主列

**Files:**
- Create: `crates/server/src/migration/scheduler.rs`
- Modify: `crates/server/src/migration.rs`（`mod scheduler;`，追加 `Box::new(scheduler::Migration)` 在 `live_execution` 之后）
- Modify: `crates/server/src/entities.rs`（新增 `scheduler_tasks`、`scheduler_runs` 模块；`cron_runs`、`deployment_revisions`、`alert_events` 加字段）
- Test: `crates/server/src/migration/scheduler.rs` 内 `#[cfg(test)]`

**Interfaces:**
- Produces: 实体 `scheduler_tasks::Model { key: String (PK, len 64), enabled: i64, schedule_kind: String ("interval"|"cron"), schedule: String, timezone: String, routing: String, timeout_ms: i64, max_retries: i64, retry_delay_ms: i64, log_success: i64, params: String (JSON 文本, 默认 "{}"), next_trigger_at: i64, assignment: String (默认 ""), removed: i64, version: i64, updated_at: i64, updated_by: i64 }`
- `scheduler_runs::Model { id: i64, task_kind: String, task_key: String, job_id: i64, workspace_id: i64, trigger: String, node: i64, node_boot: String, shard_index: i64, shard_total: i64, state: String, scheduled_at, dispatched_at, started_at, finished_at: i64, attempt: i64, message: String, ref_id: i64, triggered_by: i64 }`
- 索引名：`idx_scheduler_runs_node_state`、`idx_scheduler_runs_task`（task_kind, task_key, scheduled_at）、`idx_scheduler_runs_job`（workspace_id, job_id, scheduled_at）、`idx_scheduler_runs_state`（state, scheduled_at）
- 新列（BIGINT NOT NULL DEFAULT 0 / VARCHAR(64) NOT NULL DEFAULT ''）：`cron_runs.node`、`cron_runs.node_boot`、`deployment_revisions.node`、`deployment_revisions.node_boot`、`alert_events.delivery_node`、`alert_events.delivery_boot`

- [ ] **Step 1: 写失败测试** `scheduler_migration_adds_tables_and_owner_columns`：用 `crate::lock::tests::database()`（已跑全部迁移）断言 `has_table("scheduler_tasks")`、`has_table("scheduler_runs")`、6 个新列 `has_column` 为真、4 个索引 `has_index` 为真；再跑一次 `Migrator::up` 不报错（幂等）。
- [ ] **Step 2: 运行** `cargo test -p ferry-server scheduler_migration` → FAIL（表不存在）。
- [ ] **Step 3: 实现迁移与实体**（仿 `migration/live_execution.rs` 的 `create_table`/`long_text` 写法；`message`、`params`、`assignment` 用 `long_text`）。
- [ ] **Step 4: 运行同一测试** → PASS；`cargo check -p ferry-server --tests` 无错误（其他构造这些实体的地方补默认值）。
- [ ] **Step 5: 提交** `feat(scheduler): tables and owner columns`

### Task 2: 注册表与路由纯函数

**Files:**
- Create: `crates/server/src/scheduler/mod.rs`（`pub mod registry; pub mod routing;` 及后续子模块声明）
- Create: `crates/server/src/scheduler/registry.rs`
- Create: `crates/server/src/scheduler/routing.rs`
- Modify: `crates/server/src/main.rs`（`mod scheduler;`）

**Interfaces:**
- `pub enum Kind { Periodic, Resident }`
- `pub enum Routing { First, RoundRobin, ConsistentHash, Failover, ShardBroadcast, Leader }`，`as_str()/parse(&str)` 用 `"first"|"round_robin"|"consistent_hash"|"failover"|"shard_broadcast"|"leader"`
- `pub type Handler = fn(AppState, Ctx) -> futures::future::BoxFuture<'static, Result<()>>;`
- `pub struct Ctx { pub key: &'static str, pub shard: Option<(u32, u32)>, pub params: serde_json::Value, pub deadline: tokio::time::Instant, pub cancel: tokio::sync::watch::Receiver<bool> }`
- `pub struct TaskDef { pub key: &'static str, pub kind: Kind, pub interval_ms: i64, pub min_interval_ms: i64, pub routing: Routing, pub routings: &'static [Routing], pub timeout_ms: i64, pub params: &'static [&'static str], pub handler: Option<Handler> }`
- `pub fn tasks() -> &'static [TaskDef]`、`pub fn find(key: &str) -> Option<&'static TaskDef>`
- 默认值（spec 8.1/8.2）：`deployments.reconcile` 15 000/failover；`holes.probe` 15 000/failover；`retention.prune` 60 000/failover；`cron.dispatch` 1 000/leader（routings 仅 `[Leader]`）；`insights.schedule` 2 000/failover；`repositories.discover` 2 000/failover；`marketplace.sync` 60 000/failover；`conversations.housekeeping` 5 000/failover；`recovery.orphans` 30 000/failover；Resident：`alerts.evaluate`、`health.checks`、`repositories.poll`（routing ShardBroadcast，interval 0）。Task 2 中处理函数先填 `None`，Task 5/7 接上。
- `routing.rs`：
  - `pub fn pick(routing: Routing, nodes: &[i64], key: &str, seq: u64, leader: i64) -> Vec<(i64, Option<(u32, u32)>)>`（nodes 已按 worker_id 升序；空 nodes → 空；First→最小；RoundRobin→`nodes[seq % len]`；ConsistentHash→每节点 64 个虚拟点，`fnv1a64(format!("{node}#{i}"))` 环上取 `fnv1a64(key)` 顺时针第一个；Failover→同 First（失联转移在 Task 4）；ShardBroadcast→每个节点 `(node, Some((i, len)))`；Leader→`[(leader, None)]`）
  - `pub fn shard_of(nodes: &[i64], me: i64) -> Option<(u32, u32)>`
  - `pub fn owns(id: i64, shard: (u32, u32)) -> bool`（`id.rem_euclid(total) == index`）

- [ ] **Step 1: 写失败测试**（`routing.rs` 内）：
  - `first_and_round_robin`：`pick(First,&[3,5,9],"k",0,0)==[(3,None)]`；`pick(RoundRobin,&[3,5,9],"k",4,0)==[(5,None)]`
  - `consistent_hash_moves_little`：1 000 个键在 `[1,2,3,4]` 与 `[1,2,3]` 上的结果，原本落在 1/2/3 的键全部不变
  - `broadcast_shards`：`pick(ShardBroadcast,&[3,5],"k",0,0)==[(3,Some((0,2))),(5,Some((1,2)))]`
  - `ownership_partitions`：对 id −5..1000，`[ (0,3),(1,3),(2,3) ]` 恰有一个 owns
  - `empty_nodes_pick_nothing`
  - registry：`keys_are_unique_and_defaults_allowed`（每个 def 的默认 routing ∈ routings；interval ≥ min）
- [ ] **Step 2: 运行** `cargo test -p ferry-server scheduler::` → FAIL
- [ ] **Step 3: 实现**
- [ ] **Step 4: 运行** → PASS
- [ ] **Step 5: 提交** `feat(scheduler): task registry and routing`

### Task 3: 节点身份、开关与 Handle

**Files:**
- Create: `crates/server/src/scheduler/handle.rs`、`crates/server/src/scheduler/nodes.rs`
- Modify: `crates/server/src/worker.rs`（`boot: String` 字段，`allocate` 时 `uuid::Uuid::new_v4().simple()`；`pub fn id()/boot()`；`describe` 的 info 加 `"boot"` 与 `"scheduler_protocol":1`）
- Modify: `crates/server/src/state.rs`（`pub scheduler: crate::scheduler::Handle`）
- Modify: 所有 `State {` 构造（约 35 处，在 `host_monitor:` 行后加 `scheduler: Default::default(),`）；`main.rs` 用 `Handle::new(worker.id(), worker.boot().into())`

**Interfaces:**
- `nodes.rs`：`pub struct Executor { pub worker_id: i64, pub boot: String, pub protocol: i64, pub version: String, pub heartbeat_at: i64 }`；`pub async fn live(db: &impl ConnectionTrait, now: i64) -> Result<Vec<Executor>>`（按 worker_id 升序）；`pub fn gate(live: &[Executor]) -> bool`（非空且全部 protocol ≥ 1）；`pub fn is_live(live: &[Executor], node: i64, boot: &str) -> bool`
- `handle.rs`：`#[derive(Clone)] pub struct Handle(Arc<Inner>)`，`Default` = worker_id 0、boot ""、未启用（测试与旧代码路径即为旧行为）；方法：
  - `pub fn new(worker_id: i64, boot: String) -> Self`
  - `pub fn worker_id(&self) -> i64`、`pub fn boot(&self) -> &str`
  - `pub fn active(&self) -> bool`、`pub fn set_active(&self, on: bool)`
  - `pub fn set_assignment(&self, key: &str, epoch: i64, nodes: Vec<i64>)`、`pub fn owns(&self, key: &str, id: i64) -> bool`（未启用 → true；启用但无分配或不在列表 → false）、`pub fn shard(&self, key: &str) -> Option<(u32,u32)>`
  - `pub fn record(&self, key: &'static str, ok: bool, elapsed_ms: i64)`、`pub fn counters(&self) -> serde_json::Value`（`{key:{ok,failed,last_ok_at,last_failed_at,last_ms}}`，describe 时写入 info 的 `"scheduler"` 字段）
  - `pub fn sender(&self) -> tokio::sync::mpsc::UnboundedSender<Dispatch>` / 执行器取接收端 `take_receiver()`；`pub struct Dispatch { pub key: String, pub run_id: i64, pub shard: Option<(u32,u32)>, pub params: serde_json::Value }`

- [ ] **Step 1: 写失败测试**（`nodes.rs`）：`gate_requires_every_live_node`——两行 worker_ids，一行 info 有 `scheduler_protocol:1`、另一行无 → `gate==false`；两行都有 → true；心跳过期的那行不计入 → true。`handle_defaults_to_old_behaviour`：`Handle::default().owns("health.checks", 7)==true`、`active()==false`。`owns_follows_assignment`：启用后 `set_assignment("health.checks",1,vec![3,5])`，worker 5 的 handle `owns(…,1)==true`、`owns(…,2)==false`。
- [ ] **Step 2: 运行** → FAIL
- [ ] **Step 3: 实现**；`cargo check -p ferry-server --tests` 通过（全部构造点已补字段）
- [ ] **Step 4: 运行** → PASS
- [ ] **Step 5: 提交** `feat(scheduler): node identity, gate and handle`

### Task 4: 调度节点与执行器

**Files:**
- Create: `crates/server/src/scheduler/leader.rs`、`crates/server/src/scheduler/executor.rs`
- Modify: `crates/server/src/main.rs`（启动 `scheduler::run(s.clone(), drain_rx.clone())`，与其他调度器一起 join）

**Interfaces:**
- `pub async fn run(s: AppState, drain: watch::Receiver<bool>)`：同一任务里跑三件事——每 10 s `refresh`（读 live、`set_active(gate)`、读所有 Resident 的 `assignment` 调 `set_assignment`、尝试获取/续期租约）；持有租约时每 1 s `tick`；执行器接收 `Dispatch`。
- `leader.rs`：
  - `pub async fn seed(db) -> Result<()>`：按注册表补齐 `scheduler_tasks`（不存在才插入；注册表中已无的行 `removed=1`）
  - `pub async fn acquire(s) -> Result<Option<Lease>>`；`pub struct Lease { pub owner: String, pub handover_gap_ms: Option<i64> }`（首次获取时由旧行 `expires_at` 计算，见 Global Constraints）
  - `fn fence(owner: &str) -> SimpleExpr`：`EXISTS(SELECT 1 FROM locks WHERE name='scheduler-leader' AND owner=? AND expires_at > now)`
  - `pub async fn tick(s, lease: &Lease, live: &[Executor], timers: &mut HashMap<&'static str, i64>) -> Result<()>`：
    - 间隔 < 60 000：内存 `timers` 到期 → `pick` → 本节点则直接 `sender().send`，否则 NATS `publish("{prefix}.scheduler.{node}", json)`（无集群时只有本节点）。
    - 间隔 ≥ 60 000：`next_trigger_at <= now` → 带 `fence` 与 version 的 CAS 推进 → 插入 `scheduler_runs(queued, node, node_boot)` → 通知。
    - Resident：`live` 的 worker_id 列表与当前 `assignment.nodes` 不同或任务暂停状态变化 → 带 `fence` 写新 assignment（epoch+1），写 `released`/`assign` 记录。
    - 失联：`state in (queued,running)` 且 `!is_live(node,boot)` → `queued` 按 Failover 改派、其他标 `lost`。
  - 阻塞策略：同一 key 已有 `running` 记录（或内存中正在执行）→ 写 `skipped`（≥60 s 任务）或只计数（<60 s）。
- `executor.rs`：
  - 集群时订阅 `{prefix}.scheduler.{worker_id}`，消息转成 `Dispatch` 送入本地通道；每 2 s 查 `node=me AND node_boot=boot AND state='queued'`。
  - `async fn execute(s, d: Dispatch)`：有 run_id 时 CAS `queued→running`（带 node/boot 条件，影响 0 行则放弃）；`tokio::time::timeout(timeout_ms)` 调 handler；`record()`；结果按落库分级写 `succeeded/failed/timeout` 或删除行；< 60 s 任务失败/超时/耗时 > 间隔时插入一条记录。
  - 停机：drain 后不再接收；进行中的等到超时；未完成的 run 标 `lost`。

- [ ] **Step 1: 写失败测试**（`leader.rs`，SQLite，两个 `Handle` 共用一个库、各自一行 worker_ids 且 protocol=1）：
  - `only_one_node_holds_the_lease`：两节点同时 `acquire` → 恰一个 Some
  - `stale_leader_writes_are_fenced`：A 获取后把锁 `expires_at` 改到过去、B 获取；A 用旧 Lease 调 tick 推进 `retention.prune` 的 `next_trigger_at` → 行不变
  - `minute_task_runs_once_per_trigger`：`next_trigger_at` 置为过去 → tick 一次 → 恰一条 `queued` 记录，`execute` 两次（模拟重复通知）handler 计数为 1
  - `handover_gap_is_measured_from_old_lease`：预置锁行 owner="old"、`expires_at = now − 90 000` → 获取后 `handover_gap_ms` 在 120 000 ± 1 000 内；无旧行 → `None`
  - `lost_executor_runs_are_reassigned`：queued 记录 node=9（不在 live）→ tick 后 node 改为在线节点；running 记录 → `lost`
- [ ] **Step 2: 运行** `cargo test -p ferry-server scheduler::leader` → FAIL
- [ ] **Step 3: 实现**
- [ ] **Step 4: 运行** → PASS；`cargo test -p ferry-server scheduler::` 全绿
- [ ] **Step 5: 提交** `feat(scheduler): leased scheduling node and executors`

## 阶段二：迁移现有循环

### Task 5: 周期任务处理函数

**Files:**
- Modify: `deployments/reconciler.rs`（抽出 `pub fn task(s: AppState, ctx: Ctx) -> BoxFuture<Result<()>>`：获取 `deployment-reconciler` 锁 → 一次 `tick` + `dispatch` → 释放；`run` 循环开头 `if s.scheduler.active() { 等待下一 tick; continue }`）
- Modify: `holes.rs`（`probe_task`：`holes-probe` 锁 + `probe_round` + `owned::sweep`；循环在启用时只做 `ingress::tick`/`forget_stale`）
- Create: `crates/server/src/scheduler/retention.rs`（`retention.prune` 依次调用：`pipelines::maintenance::prune_history(false)`、`pipelines::artifacts::prune_expired`、`deployments` 的 `prune_history(true)`、cron `prune`、alerts `prune`、monitoring 观测裁剪、`platform_monitor` 按天裁剪；仓库事件 `prune` 用 `ctx` 内计数每 10 次执行一次；每个子步骤失败记 `tracing::warn` 并继续，最后有失败则返回 Err 汇总）；各原循环里的这些调用在启用时跳过
- Modify: `repositories/analysis/insights.rs`、`repositories/analysis.rs`（`schedule_due`、`discover` 各成任务；原循环启用时跳过这两步）
- Modify: `marketplace/platform.rs`（循环体成任务）
- Modify: `conversations/run.rs`（`threads::sweep`、`steers::settle` 每次；`resume_waiting` 用 `ctx` 计数每 6 次；原循环启用时跳过这三项）
- Modify: `scheduler/registry.rs`（填 handler）

**Interfaces:**
- Consumes: Task 2 `Ctx`/`Handler`、Task 3 `Handle::active()`
- Produces: 注册表中 7 个周期任务的 handler 不再为 `None`

- [ ] **Step 1: 写失败测试**（`scheduler/retention.rs` 与各模块现有 tests 文件）：
  - `retention_task_runs_every_step_even_if_one_fails`：构造一个会失败的子步骤（例如删除 `pipeline_artifacts` 表后执行）→ 返回 Err，且 cron 运行裁剪仍生效
  - `old_loops_skip_scheduled_work_when_active`：`Handle` 启用后调用 `deployments::reconciler` 的单次循环入口，不获取 `deployment-reconciler` 锁（锁行不存在）；未启用时获取
  - `every_periodic_task_has_a_handler`：注册表中 Periodic 且非 `cron.dispatch`/`recovery.orphans` 的 handler 均为 Some
- [ ] **Step 2: 运行** → FAIL
- [ ] **Step 3: 实现**
- [ ] **Step 4: 运行相关模块测试** `cargo test -p ferry-server reconciler holes retention insights marketplace conversations::` → PASS
- [ ] **Step 5: 提交** `feat(scheduler): periodic tasks run through the scheduler`

### Task 6: 常驻分片

**Files:**
- Modify: `notifications/alerts.rs`（`scheduler` 中遍历规则时 `if !s.scheduler.owns("alerts.evaluate", r.id) { continue }`；每轮 `record`）
- Modify: `monitoring/mod.rs`（查询到期检查后过滤 `owns("health.checks", row.id)`）
- Modify: `repositories/monitor/polling.rs`（到期轮询过滤 `owns("repositories.poll", id)`）

- [ ] **Step 1: 写失败测试**：
  - `health_checks_are_split_between_shards`（monitoring tests）：两个启用的 Handle（worker 1、2，分配 `[1,2]`），各跑一次 scheduler 单轮 → 每个检查恰被一个节点领取
  - `overlapping_shards_still_claim_once`：两个 Handle 都分配到同一检查（模拟交接重叠）→ `due_at` CAS 只让一次 `collect_one` 写结果
  - `inactive_handle_processes_everything`：默认 Handle → 全部检查都处理
  - 告警：`each_rule_is_evaluated_by_one_shard`（两 Handle，规则 id 1..6，统计 `evaluate` 调用次数各 1）
- [ ] **Step 2: 运行** → FAIL
- [ ] **Step 3: 实现**
- [ ] **Step 4: 运行** `cargo test -p ferry-server monitoring alerts polling` → PASS
- [ ] **Step 5: 提交** `feat(scheduler): resident tasks follow their shard`

### Task 7: 工作区定时任务派发、执行属主与失联恢复

**Files:**
- Modify: `cron_jobs.rs`：
  - `pub fn dispatch_task(s, ctx) -> BoxFuture<Result<()>>`：调用 `due(s, recovery)`，`recovery` = 本调度节点租约的 `handover_gap_ms > 300 000`（只在接手后的第一次为真）；每次插入 `cron_runs`（含 skipped）时同事务插入 `scheduler_runs(task_kind="workspace", job_id, workspace_id, trigger="schedule"|"misfire", ref_id=run_id, state="queued", scheduled_at)`。工作区行只记触发；控制台读取时按 `ref_id` 关联 `cron_runs` 取实际状态、节点、开始/结束时间（Task 8 的 runs 接口负责），不回写 `scheduler_runs`
  - 运行领取（`queued→running` 的 CAS）同时写 `node`、`node_boot`
  - `scheduler()` 启动恢复与 `due` 只在 `!s.scheduler.active()` 时执行
- Modify: `deployments/mod.rs`：领取修订写 `node`、`node_boot`；启动时的“全部标 needs-review”只在未启用时执行
- Modify: `notifications/alerts.rs`：标记“投递中”时写 `delivery_node`/`delivery_boot`；`recover_deliveries` 只在未启用时启动执行
- Create: `crates/server/src/scheduler/orphans.rs`：`recovery.orphans` 任务——
  - cron：`state='running'` 且 `!is_live(node,node_boot)`（含 node=0）→ 复用现有启动恢复对单行的处理（看下游状态，下游未建则按重试设置重试，否则跟随下游/`needs-review`，绝不重新触发下游）
  - 部署修订：`state='running'` 且属主失联 → `needs-review`（`queued` 不动）
  - 告警事件：投递中且属主失联 → `alerts.deliveryInterrupted`
- Modify: `scheduler/registry.rs`（`cron.dispatch`、`recovery.orphans` handler）

- [ ] **Step 1: 写失败测试**（`cron_jobs.rs` tests、`scheduler/orphans.rs`）：
  - `handover_fires_missed_jobs_once`：`next_run_at` 在 3 分钟前、gap 60 000 → 产生 1 条 `queued`（非 skipped）
  - `long_outage_skips_missed_jobs`：gap 600 000 → 1 条 `skipped`，消息 `cron.skipDowntime`
  - `restart_with_same_worker_id_orphans_only_old_boot`：两条 running cron 运行，node=1，boot 分别为旧/当前；live 中 node 1 的 boot=当前 → 只有旧 boot 的那条被处理
  - `orphan_with_downstream_is_not_retriggered`：失联运行已有 `downstream_id` → 不新建下游，状态跟随下游
  - `orphaned_revision_needs_review_but_queued_stays`
  - `interrupted_delivery_only_for_dead_owner`
- [ ] **Step 2: 运行** → FAIL
- [ ] **Step 3: 实现**
- [ ] **Step 4: 运行** `cargo test -p ferry-server cron_jobs deployments alerts scheduler::` → PASS
- [ ] **Step 5: 提交** `feat(scheduler): workspace job dispatch, run owners and orphan recovery`

## 阶段三：控制台

### Task 8: 平台接口

**Files:**
- Create: `crates/server/src/scheduler/api.rs`
- Modify: `crates/server/src/main.rs`（路由，均在 `/api/platform/monitor/scheduler` 下）
- Modify: `cron_jobs.rs`（`pub(crate)` 暴露 `validate`、`insert_run`、`busy`、`next_schedule`）
- Modify: `crates/server/src/i18n` 资源（新消息键 `scheduler.*`，6 语言）

**Interfaces（全部要求 `Admin`）：**
- `GET /api/platform/monitor/scheduler` → `{active, leader:{node, boot, expires_at}|null, nodes:[Executor + counters + shards], tasks:{total, paused}, runs_24h:{total, failed, lost}, hourly:[{hour, total, failed}]}`（hourly 由 `scheduler_runs` 按小时聚合 + 各节点内存计数）
- `GET .../tasks?kind=all|builtin|workspace&workspace_id=&state=enabled|paused&q=&page=&page_size=` → `{items, total, page, page_size}`；item：`{kind, key|id, name, workspace_id, workspace_name, schedule_kind, schedule, timezone, routing, enabled, last:{state, at, node}|null, next_at, version}`；分页时内置任务排在前（内置切片 + 工作区任务偏移查询）
- `PATCH .../tasks/builtin/{key}` body `{version, enabled?, schedule_kind?, schedule?, timezone?, routing?, timeout_ms?, max_retries?, retry_delay_ms?, log_success?, params?}`：routing ∈ def.routings；interval ≥ min；cron 表达式用 `cron_jobs::next_schedule` 校验；params 只允许 def.params 中的键；版本冲突 409 `scheduler.changed`；写平台活动 `scheduler-task-update`
- `POST .../tasks/builtin/{key}/runs` body `{params?}`：Resident → 400 `scheduler.residentNoRun`；插入 `scheduler_runs(trigger="manual", triggered_by)` 并派发；平台活动 `scheduler-task-run`
- `PATCH .../tasks/workspace/{id}` body `{version, enabled?, schedule?, timezone?}`：只改这三项与 `next_run_at`、`version`；不改 `run_as`；在工作区事务（`variables::transaction`）内完成；工作区活动 `schedule-update`（details `{by:"platform"}`）+ 平台活动
- `POST .../tasks/workspace/{id}/runs`：`Scope::for_actor(s, ws, run_as)` → `require("cron-jobs.run")` + `validate(..)`；失败 → 403 `scheduler.runAsDenied`；成功 `insert_run(triggered_by=admin)`；工作区活动 `run-now`（`by:"platform"`）+ 平台活动
- `GET .../runs?task_kind=&task_key=&job_id=&workspace_id=&node=&state=&since=&page=&page_size=`
- `GET .../nodes` → 执行器列表（含内存计数、各常驻任务分片）

- [ ] **Step 1: 写失败测试**（`scheduler/api.rs` tests，用 `crate::agents::tests::setup()`）：
  - `non_admin_is_forbidden`
  - `builtin_update_rejects_disallowed_routing_and_short_interval`
  - `workspace_schedule_edit_keeps_run_as_and_audits_as_platform`：编辑后 `run_as` 不变；工作区活动 1 条 `details.by=="platform"`；平台活动 1 条
  - `run_once_is_refused_when_run_as_lost_permission`：把 run_as 移出工作区 → 403，无新 `cron_runs`
  - `run_once_runs_as_run_as`：新运行 `triggered_by` = 管理员，任务 `run_as` 不变
  - `resident_tasks_cannot_run_once`
  - `tasks_page_spans_builtin_then_workspace`：12 个内置 + 3 个工作区，page_size 10 → 第 2 页为 2 个内置 + 3 个工作区，total 15
- [ ] **Step 2: 运行** → FAIL
- [ ] **Step 3: 实现**
- [ ] **Step 4: 运行** `cargo test -p ferry-server scheduler::api` → PASS
- [ ] **Step 5: 提交** `feat(scheduler): platform console API`

### Task 9: 控制台页面

**Files:**
- Create: `src/app/PlatformScheduler.tsx`（四个标签：overview/tasks/nodes/runs，查询参数 `tab`；任务与日志用 `ResourceTable`，仿 `PlatformActivity.tsx`；编辑用现有对话框组件）
- Create: `src/app/PlatformScheduler.test.tsx`
- Modify: `src/app/Platform.tsx`（监控分区列表 `["server-nodes", "scheduler", ...monitorSections, "activity"]`，`route.id==="scheduler"` 渲染 `PlatformScheduler`）
- Modify: `src/shared/i18n/locales/resource-domain.json`（`monitor.scheduler` 及其下各键，6 语言）

- [ ] **Step 1: 写失败测试**：
  - `lists builtin and workspace tasks with their routing`：mock `/tasks` 返回 1 内置 + 1 工作区 → 行内显示“分片广播”“空闲节点”，工作区行有“在工作区中打开”链接
  - `resident task menu has no run once`
  - `workspace edit sends only enabled, schedule and timezone`：PATCH body 只含 `version, enabled, schedule, timezone`
  - `run once failure shows the server reason`：403 消息出现在页面
- [ ] **Step 2: 运行** `npx vitest run src/app/PlatformScheduler.test.tsx` → FAIL
- [ ] **Step 3: 实现**
- [ ] **Step 4: 运行** → PASS；`npm run typecheck` 通过
- [ ] **Step 5: 提交** `feat(scheduler): console under system monitor`

## 阶段四：验收与发布材料

### Task 10: 端到端与文档

**Files:**
- Modify: `e2e/cluster/test-backends.sh`（每个后端：`/platform/monitor/scheduler` 的 `active==true` 且 leader 为本节点；对 `retention.prune` 执行一次后 30 s 内出现 `succeeded` 记录；工作区建一个每分钟任务，等待 70 s 内出现一次 `cron_runs` 与对应 `scheduler_runs`）
- Create: `docs/releases/v0.15.0-alpha.md`（新功能；“回滚到旧版本需整集群停机”；升级说明：全部节点升级后才切换）
- Modify: `ADR.md`（一条：调度租约分派 + 常驻分片 + 落库分级）
- Modify: `MEMORY.md`（T30 状态与证据）

- [ ] **Step 1**：本地全量 `cargo test -p ferry-server`、`npx vitest run`、`npm run build`、`cargo fmt --all -- --check`、`python scripts/generate-platform-tools.py --check` 全过
- [ ] **Step 2**：本地启动隔离服务端，浏览器 1440×900 与 390×844 截图四个标签页（证据 `%LOCALAPPDATA%/ferry-verification/t30/`）
- [ ] **Step 3**：提交、推送，CI（含三库 backends）全绿
- [ ] **Step 4**：提交 `docs: scheduler release notes and ADR`
