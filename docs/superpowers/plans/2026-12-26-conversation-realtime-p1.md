# T127 · P1 会话推送与写前合并实施计划

依据 [已批准设计](../specs/2026-12-26-conversation-realtime-design.md) §2–4、6–9。**仅计划，T122 `feat/mobile-worktree-notifications` 合入后才开工**。合入点与 `ee73fa65` 再做一次路径差异检查，特别核对通知、收件箱、网页轮询和全部提交出口。先保存合入点的旧 Web、服务端、Runner 和 P0 证据。无新依赖、表、迁移、Runner 协议、队列、Claude 分片、滚动或草稿改动。

## 1. 双版本核对

C = `crates/server/src/`，S = `C/conversations/`，H = `C/conversations.rs`，R = `crates/runner/src/`，W = `src/features/conversations/`。下表及后文行号均为 **2257e8c6 → ee73fa65**，等号表示右边逐项同号。两提交间仅 14 个文件变化，相关的 S/api.rs 只改测试（旧 812 起净增 9 行），R/agent/mod.rs 在启动参数之后有位移。未把 P0 的 ad3cbf72 当作这两个版本的测量值。

|位置|旧 → 新|核对结果|
|---|---|---|
|R/agent/mod.rs|174–186 → =，633 → 634，657 → 658|Claude 仍无 partial 参数。drive 计原生输出，另验单事件大小，不等同服务端序列化计量|
|R/agent/protocol.rs，子目录 protocol/{pi,acp}.rs|325–343、544–550、691–729 → =，43–51、144 → =|Codex 增量，相同终稿不替换，子项带父号。Pi、ACP 有增量路径。Claude 按 assistant 消息块替换，fixtures/claude-stream.jsonl 22–23 → =，间隔 785 ms，后块 438 字符|
|R/session/agent_reconnect.rs，R/session.rs，crates/protocol/src/agent.rs|39–40、296 → =，445 → =，184–185、339–345、568 → =|窗口 16，失联 75 秒，Request 拒绝未知字段，Text 有四字段。能力协商属 P2|
|S/run.rs|426、812、1398–1413、1612、1616、1634–1637 → =|领取与心跳各 500 ms，事件通道 32，原始事件逐条计费和写入，插话另一路写。没有 500 ms 写批次|
|S/run.rs，S/worktrees.rs，S/messages.rs|851、883、958、1070–1074、1274 → =，1548、1602 → =，233–268 → =|公开投影、跨段过滤、落库；主回复重写全文，子代理不写主回复。受管事件仍递增会话版本，结束另增。旧网页列表依赖 W/ConversationWorktrees.tsx 117–120 → =，还依赖 connected、reload|
|H，C/migration/conversations.rs，C/variables.rs|91–95、1372、1395–1396、1401、1406 → =，107–109 → =，94–96 → =|路由及 history_page 不变。1401 是预览行数，preview 定义在 1406。工作空间锁串行分号，唯一键是会话和序号|
|S/questions.rs，S/worktrees/worker.rs，S/api.rs|265–266 → =，830 → =，233、254、279 → =|撤租还有 H:1532，见 §4。API 完成一次事务两条事件，233 是分号点|
|S/runs.rs|145、224、335–380、384、386、391、417、436–468 → =|facts 排除 introduction，nodes 扫所选回合事件后挑工具，含祖先与已结束兄弟。revision 含会话版本、消息最大 ID/编辑/撤回、回合 ID/状态/决定哈希、个人已读，不含事件序号。旧流 1500 ms 查一次，寿命 600 秒|
|C/accounts/{auth,api_tokens,workspace}.rs，H|131–170、275–276、810–811 → =，36–48、57–89 → =，1024–1115 → =，191–201 → =|设计 46 是注释，令牌 session_id=0 在 88。保持行号的是登录会话刷新，不能据此接受已撤销的个人令牌|
|C/state.rs，C/cluster.rs，C/main.rs|5–21 → =，825–832 → =，151、193、263、577–589、609 → =|已有可选 Cluster、RPC 订阅和 SQL 回调，未设 SQLite 池上限。Cargo.lock 5625–5626 → =，本机 sea-orm 2.0.4 src/driver/sqlx_sqlite.rs 91–92 默认 1|
|W/use-live.ts|8–11、48–53、69–76、96、99–118 → =|直接覆盖游标，先 load 再 take，changed 会 abort，ready 已把空闲轮询改为 20 秒，隐藏未主动关流。3 秒仅为未连接空闲值|
|W/Conversation.tsx，src/app/pages/ConversationsWorkspace.tsx|512、551–568、647–649、663、1186–1190、1774 → =，57、62、114 → =|旧快照、事件、失权清理与跟随逻辑，实际距离为 <80，草稿驻内存。W/SharedChannels.tsx 不接此流|
|scripts/quickstart.sh，docs/design/preview-holes-design.md|358 → =，462 → =|只证明生成 reverse_proxy 和文档的临时隧道限制，不能替代代理实测|
|e2e/cluster/{test-backends.sh,test-cluster.mjs}，e2e/lib/catalog.mjs|9–31、38–50 → =，76–96 → =|三库门禁和集群可复用。两个提交均无 mobile 下的 sync.dart，Flutter 行为未核实。当前工作区 find("probe-conversation-latency") 返回空，故下文用完整相对路径。当前工作区已有 P0 探针和 streaming-codex 夹具，设计“均待新增”不适用于它们|

## 2. 先测后写的分工

以下签名是实施接口约定，非现有 API。每单元先写下列失败用例并确认失败原因，再做最小实现，复跑同一命令及 §6 对应分片；Rust 新测试名用表中过滤串作前缀，确认匹配数非零。测试钩子只用 `#[cfg(test)]`，复用 S/tests.rs 的 seeded/sent、S/worktrees/tests.rs 与现有模拟 EventSource。

|单元、依赖|先测 → 实现，生产文件|测试文件与命令|验收|
|---|---|---|---|
|U0 合入后|先验证 P0 能捕获同一编号的 CLI、数据库、浏览器接收及可见时间，再补普通/工作树、合并后单包多编号和审批拆时。只动探针、e2e/lib/fixtures/streaming-codex.mjs 与必要的 e2e/lib/catalog.mjs|e2e/agents/probe-conversation-latency.mjs，`npm run e2e -- agents/probe-conversation-latency.mjs`|A1、A13|
|U1 基础|先测本地仅编号、无接收者、Lagged、NATS 故障与跨节点，再改 C/{state,cluster,main}.rs 和下列 State 构造点|C/cluster.rs，`cargo test -p ferry-server p1_bus_`|A3、A6、A9、A11|
|U2 身份|先测 Cookie 优先、令牌限定空间、委托、刷新、撤销，再改 C/accounts/{auth,api_tokens,workspace}.rs 与 Account 构造点，见 §5|C/accounts/auth/tests.rs，`cargo test -p ferry-server p1_auth_`|A7、A12|
|U3 写路径，依赖 U1|先用逐条写作对照及真实回滚，再改 S/run.rs 的 execute、persist_event 和 §4 同文件出口。保留 append 签名|S/run.rs 内测试、S/worktrees/tests.rs，`cargo test -p ferry-server p1_write_`|A1、A4–A6、A8、A13–A15|
|U4 外层事务，依赖 U1|先对 §4 每个成功分支订阅断言编号，失败、幂等空操作断言无信号，再接 §4 除 run.rs 外的必做文件|S/tests.rs，`cargo test -p ferry-server p1_commit_`|A3–A6、A8、A11、A15|
|U5 流，依赖 U1、U2|先测旧流字节、首读竞态、分页/续传、失权和背压，再改 S/runs.rs。复用父模块私有 history_page、find，路由不变|S/runs.rs 内测试，`cargo test -p ferry-server p1_stream_`|A2–A7、A9–A12|
|U6 Web|先测旧响应晚到、缺口、慢重读、不可用及代理静默，再改 W/use-live.ts。保留 useLive(endpoint: string, options: LiveOptions) 返回和 W/Conversation.tsx 调用|W/use-live.test.tsx、W/ConversationLive.test.tsx，`npm test -- src/features/conversations/use-live.test.tsx src/features/conversations/ConversationLive.test.tsx`|A1–A3、A7–A8、A10–A12、A15|
|U7 联调|先按 §6 分片在旧基线复现，再对集成构建跑同一套。只改 §6 脚本，共用夹具归 U0|§6 每行是独立测试文件及命令|A1–A15|

构造点清单（相对 C，花括号逐项展开）。U1 补 `conversation_changed: tokio::sync::broadcast::Sender<i64>`，每个 State 建一次容量 1024 的通道，克隆 AppState 共享。除 main、cluster 外还包括
`accounts/{otp/tests,workspace}.rs`、`agents/tests.rs`、`conversations/api.rs`、`cron_jobs.rs`、`holes/tests.rs`、`hosts/{monitor,runner/transport/mod,runner/updates/auto_tests,runner/updates/mod}.rs`、`i18n.rs`、`maintenance/mod.rs`、`monitoring/tests.rs`、`pipelines/{actions_run,actions_run/events,artifacts,runs,runs/lease_tests}.rs`、`repositories/{analysis/identity_tests,analysis/tests,monitor/polling}.rs`、`templates.rs`、`variables.rs`、`workflows/host.rs`。
U2 补 `Account.token_id: Option<Id>`，除三处生产文件外覆盖 `accounts/{auth/tests,conversation_policy,otp/tests,platform,platform/user_tests,preferences,session_policy}.rs`、`geoip/tests.rs`、`marketplace/platform.rs`、`scheduler/api_tests.rs`。

顺序为 U0 先封存基线。U1、U6、U7 各脚本可并行；U2 与 U1 共用 workspace.rs、otp/tests.rs，串行。U1 后 U2、U3、U4 可并行，api.rs 已交接给 U4。U5 与 U3、U4 文件独立。U0 在封存前先跑 A13 的 P0 负载。U0 独占目录登记和共享夹具，A11 独占集群脚本，A15 独占工作树脚本。合入后先比对 `git grep -nE 'host_monitor:|token_workspace:' -- crates/server/src`。

- U1 → U3/U4 用 `State::wake_conversation(&self, id: i64) -> ()`（async）。先本地 send，再可选 `Cluster::publish_conversation(&self, id: i64) -> ()`（async）。普通 NATS 主题 `{prefix}.conversation.changed`，仅十进制编号。serve 旁独立订阅，同停机信号，只转本地，禁止回发。失败仅记无正文错误，不改变事务结果或中断 RPC。
- U5 保留旧处理逻辑，入口 `changes(State<AppState>, Scope, Path<(String, Id)>, Query<ChangesQuery>, HeaderMap, Option<Extension<StreamCredential>>) -> Result<Response>`（async），`ChangesQuery.after: Option<i64>`。无 after 走原 ready/changed/KeepAlive，忽略 Last-Event-ID。带 after 先订阅再查会话、版本和当前序号。Last-Event-ID 优先，非法/负数 400，超前夹至当前并立即 changed。新流首发 retry: 1000，响应头 `X-Accel-Buffering: no`、`Cache-Control: no-cache, no-transform`。ready 后立即 events（空也发），id=页 next，数据原样 `{items,next,has_more}`，changed 仍传版本，ping 每 10 秒空数据。
- 只从已提交 ai_events 经 history_page/preview 拉取，不接 Runner Event。按会话过滤，Lagged 当唤醒，1500 ms 独立周期也读事件。读间隔 ≥50 ms，按 has_more 排空，200 条或原 payload 4 MiB，超大单条独发。写端拉动，等待时不占数据库连接。仅文字批跳过 revision，空批、工具、审批、插话和结束检查；每页发前执行 §5。
- U6 共用 `take(items: LiveEvent[], next: number): void`，逐项跳过旧序号，仅连续才推进并交 onEvents，遇洞停止，用单路 `/events?after=当前游标` 补齐，不能跳到 next。首个 events 前运行/空闲 500/3000 ms；正常 changed 立即 /live，在途只置一次待刷新，结束立即补读，不 abort。无 changed 的非文字批按 2 秒节流，另 20 秒校对。25 秒无命名事件（含未收到首包）或 onerror 即退轮询，/live 成功后按 1–30 秒退避重建，避免与浏览器自动重连并存。隐藏关流，恢复用当前游标；切换、卸载清定时器和旧回调。保留可刷新 401 分支，最终 401/403/404 关流并 onLost。未知事件忽略。

## 3. U3 持租约刷写清单（S/run.rs）

每次 execute 仅 CLI 分支在 1631 前创建一个 `TextBuffer`。接口为 `deadline(&self) -> Option<tokio::time::Instant>`、`async push(&mut self, s: &AppState, row: &turns::Model, owner: &str, event: Event) -> Result<()>`、同参数去 event 的 `async flush(...) -> Result<()>`。空刷无事务。只通过原 `append(s, row, owner, event)` 写入，保留 leased 682–718、dispatch、record_event、fragment、save_turn 766–810。禁止缓冲层发信号或用 Drop 异步写。

|位置|必须覆盖的边界|
|---|---|
|1416–1630|claim 空返回、配置错误、API 分流、准备失败/超时、wait_for_host、attach、首心跳错误和派发前取消均尚无缓存。平台任务、API checkpoint 不共用 CLI 缓存|
|1631、1647–1667、1671–1693|select 到期分支和 try_recv 排空循环都检查到期，持续有输入也不能重置期限。首片或距上次写满 100 ms 立即写。仅连续同 item_id **且**同 parent_item_id、replace=false 的 Text 拼接；换键、累计将越 64 KiB 时先刷，满额即刷。替换、工具、审批、决定回执、会话、Finished 和其余非增量事件先刷再原样处理|
|1633–1645|有 steer 的 permit 在实际 send 和 delivered(1637) 之前刷，覆盖 delivered 的 ?。reserve 关闭、工具 join 失败进入 stopping 前刷；正常工具结果排入输入队列本身不写时间线|
|1649–1666、1673–1691|两路都按原事件先 account_event，Err 退出或首次 false 进入限额取消前刷已接纳部分，超限事件不写。两处 PlatformCall 即使 stopping 丢弃也先刷，在 1661、1683 spawn 前完成。1666 的 ? 和 1688 错误取消/等 85 秒前不得留更早文字|
|1694–1715|stop.changed、心跳 must_stop 均在停止时刷，继续处理已接纳的尾事件。approved_platform_call(1700) 的 ?、批准后再次 spawn(1701)、steers::take(1707) 的 ? 均须覆盖。heartbeat Err 在等待 running 前走带租约检查的刷写，不能假定所有 Err 都已失租|
|1646–1669、1719–1735|running 成功或错误均先排尽再刷；break、所有 ? 和显式 return 汇合到可 await 的收尾，不能让 ? 越过它。保证 release(1720)、renewing/join(1724–28)、deliver_files(1730)、受管未知结果 finish(1733)、普通 finish(1735) 之前已空，保留原取消、等待、错误传播；刷写本身失败不可无条件重放|
|外部撤租|H:1525–1542、S/questions.rs:264–274、S/worktrees/worker.rs:803–833 可使旧代次失效。确认失租立即禁写，崩溃同样仅允许缺最后一缓冲。普通停止仍持租约须完整。数据库脱敏尾由 872–873、918–956、1212 处理，不能用 100 ms 超时释放|

1070–1074 仅改为 `if !managed { current.version += 1 }`。保留所有 bump、1274 的 c.version 和结束时 1254 的回合版本，不能把运行中受管代次递增。

## 4. U3/U4 提交后唤醒清单

下列均为**外层提交行**。在模型被 move 前保存 conversation_id，成功后、任何后续 await 或返回前按本事务实际影响的会话各唤醒一次；不能用 turn、tree、steer、通知或工作空间 ID。事务内 publish_in、record_event、persist_event、flush_text、flush_revoked、apply_cancellation、bump、record 不唤醒。回滚、提交失败、只读和无变更重放不发。

|文件|必接出口与范围|
|---|---|
|S/run.rs|claim 520 过期中断、535 取消介绍、545 校验失败、601 失败、625 暂停并取消等待项、671 领取；append_with_policy 846（含 283、314、325 以及 questions.record 的审批/回执）；finish 1218 **提交后返回 conflict** 和 1280 正常出口；wait_for_host 1317；deliver_files 1773 通知、1787 附件|
|S/steers.rs|create 76（仅 pending，尚无事件），delivered 180，settle 297 每次成功记录 queued/failed。enqueue 232/236 的另一个发送事务由发送点负责。151、199 为内部领取/释放，215 仅校验|
|H、S/groups.rs|私聊 send 1351，群聊 send_from 775（含转发入口）；cancel_all 1493→1513、cancel 1584→1599 经 H:1532 撤租；resolve_decision 1662、decide 1855|
|S/approval.rs、S/questions.rs|自动决定 85；answer 266→277（含暂停、放弃、委托续问及提前返回），普通继续 294/296 走发送点，最终回执 320 独立提交|
|S/worktrees/membership.rs、S/worktrees/worker.rs|detach 241→272 冻结和停止，不等第二阶段；recover_turn 830→833 先提交尾部，再 888 孤立或 912 中断。不能等远程恢复完成才发第一次|
|S/api.rs|checkpoint 212–279 仅 final_text 分支一次，失败/超时/取消 715；151 和无最终文本的上下文保存不发|
|S/relay.rs、S/threads.rs、S/external.rs、S/shared.rs、S/introductions.rs|既有消息/通知/回合发送出口分别为 431、733、828、991；144、322；389；503（源会话，非共享页面订阅）；352。threads 258 无接收会话。Q 期队列尚无提交点|

**另查到的变更出口**（§4.2 未逐项指定，按 §7 问题确认接入范围，不擅加业务行为）。以下同样由 U3 负责 run.rs，U4 负责其余文件。

- 回合状态/决定变化：S/run.rs:1148 仅 stopping 或 decisions 改变，纯续租排除；1331–1343 普通等待批量自动提交、1388 受管逐条恢复；S/relay.rs:1129；S/room_agents.rs:264 与 S/interactions.rs:726 可间接 cancel_queued_for。
- 工作树：H:975 创建，S/worktrees.rs:809/859、1077/1094 仅 apply_head→touch 时，1380 提交操作；S/worktrees/worker.rs:403、456、509、665、789；S/admission.rs:481、759；S/room_agents.rs:156、227、264、332。若接 apply_diff，1032、1070 与 S/worktrees/tests.rs:794 同步传 `&AppState`，测试文件由 U3 完成后交接。
- 其他可见版本/成员变更：H:898 卡片过期、975 卡片来源房间与新房间、1127 更新、1201 删除；S/actions.rs:130、279、295，S/reminders.rs:94、187、243，S/placement.rs:542、696，S/approval.rs:140，S/relay.rs:1061，S/appearance.rs:74，S/external.rs:266，S/groups.rs:864，S/interactions.rs:211 已读、313 编辑、344 撤回、726 成员。私有收藏、内部文件暂存、共享频道自己的读位和授权不写此时间线。

## 5. U2/U5 权限复查（设计 §4.4）

1. 在 C/accounts/workspace.rs 的 Scope 提取器 1040–1079 复用一次 Account::resolve，保留 Cookie 优先、路径工作空间正整数和 token_workspace 校验。auth.rs 登录填 None，api_tokens.rs 填 Some(token.id)，保留 session_id=0 兼容。把 `#[derive(Clone, Copy)] enum StreamCredential { Session(Id), Token(Id) }` 放入请求 extensions，Scope 后提取，不把凭据加到 Scope。直接提取 Account 会被 auth.rs:148 的 require_session 拒绝。DelegatedScope 1044–1059 无凭据，带 after 拒绝，旧入口不变。
2. `StreamCredential::recheck(self, s: &AppState, workspace: Id, actor: Id) -> Result<Scope>`（async）。登录按 sessions 主键及 user_id 查，expires_at > db::now()，不依赖旧 Cookie 指纹或 refresh 行续命。个人令牌按 api_tokens 主键、user_id、workspace_id、revoked_at=0、expires_at=0 或未来查；复用 api_tokens.rs:36 的 is_member（模块内调用或收窄至 pub(super)），不能让超级管理员分支绕过令牌的 active 成员条件。流内不保存密文、原始请求头，不更新 last_used_at。
3. 再走 Scope::for_actor(s, workspace, actor)→for_actor_in→for_user，重取活跃用户、成员、角色和限制；用新 Scope 调 H:191 find，检查 conversations.read、空间、所有者或群成员。首次完整检查后才发正文；每页在实际 yield 前看单调钟，距上次完整检查满 1 秒即重查，含多页追赶和慢读恢复。失败或查库出错丢弃本批并终止，不能沿用旧 Scope。空闲沿用 1500 ms 的 find，不能把它算作完整复查。重连重新认证。

## 6. 独立验收分片与回退

在仓库根目录执行。命令指实施后入口，新增脚本由 U7 先写，不能把未匹配、依赖缺失或跳过当通过。U4 在 U5 接口落地后改 S/tests.rs:4998 的直接调用，传无 after、空头、无凭据，保留原断言；U5 提供 `pub(super) ChangesQuery` 和 Default。U6 更新旧 URL 断言并另测无 events 的旧端。

- 构建通道串行执行 `npm run typecheck`、`npm run build`、`cargo check --workspace`、`cargo build -p ferry-server -p ferry-runner`、`cargo test --workspace --no-run`。基线与候选各自保存同套产物，避免嵌入错误 dist。重型 Cargo 互斥，编译后并发运行 §2 各过滤测试、两个 Web 文件和下表各行，最后 `cargo test --workspace` 回归。分片用独立进程/CI 作业，不能把多个名字交给一次顺序执行的 e2e。各用独立临时目录、端口、测试库、NATS namespace、浏览器上下文和证据目录；延迟、代理与负载各占独立机器，P0/P1 同分片同机同输入前后对照。
- 复用 `e2e/lib/fixtures/streaming-codex.mjs`，共用启动、取帧和对照代码放 `e2e/lib/conversation-stream.mjs`（U0 先交付，U7 只读）。旧包从同一流水线合入点归档取，测试不依赖其他分片运行结果。下表脚本相对 `e2e/agents/`，另标路径除外。

|ID|测试文件与精确命令|输入与通过条件|
|---|---|---|
|A1|probe-conversation-latency.mjs，`npm run e2e -- agents/probe-conversation-latency.mjs`|普通与工作树各跑短、64 KB 长、审批，复用 CDP events 到达记录。P0 同机三轮 p95 差 ≤15%。审批已拆分：入库到收到有 94% 是轮询等待；每轮 30 个样本时该门槛受随机相位影响，P0/P1 对比两边都改为每轮 ≥80 个审批（先提高探针样本数并重测 P0）。列 P0/P1，局域网 ≤4 KB CLI→可见 p50/p95 ≤150/300 ms，提交→收到同/跨节点 p95 ≤100/250 ms，纯文字请求 ≤0.1/s，每文字项 ≤10 事务/s|
|A2、A3|test-conversation-stream.mjs，`npm run e2e -- test-conversation-stream.mjs`|写 10000 条已提交事件，随机断 50 次交替两游标，含重复、缺口、非法、超前、空页、200 条、4 MiB 和超大行。旧 live 晚 3 秒；U5 用屏障在订阅与首读间提交，≤250 ms 到。应用层 1…N 各一次，页面与库逐字节一致|
|A4、A5|test-conversation-redaction.mjs，`npm run e2e -- test-conversation-redaction.mjs`|主/子代理混排，根目录、工作目录、原生会话号和登记值穷举 2–3 段切点，U3 逐条与合并双跑。查 SSE、NATS、live、events、日志及按项重组，零泄露，SSE 等于库投影。尾斜杠接 5 秒工具，至下一片或结束才放出；失败只报切点|
|A6|S/worktrees/tests.rs，新增 `p1_write_commit_` 用例，见下方三库命令|真实 append_with_policy 在 840 前按任务暂停。插入后租约过期使 save_turn 失败，库、通道、SSE 均无新增；有效租约暂停 2 秒，直接查广播为空、无推送/通知，提交后才见。SQLite 勿让第二查询阻塞掩盖提前唤醒|
|A7|test-conversation-revocation.mjs，`npm run e2e -- test-conversation-revocation.mjs`|持续输出中退出、吊销设备、吊销令牌、到期、移出会话、停用账号、收回角色各 20 次，提交或到期 1 秒后零正文，流关闭，重连 401/403/404；另测登录刷新不断、跨空间与委托拒绝|
|A8|test-conversation-refresh-ui.mjs，`npm run e2e -- test-conversation-refresh-ui.mjs`|工具后 100 ms 分别触发审批、提问、结束，正常 p95 ≤500 ms；800 ms 慢读叠加 changed 不反复取消，最后快照正确|
|A9|test-conversation-backpressure.mjs，`npm run e2e -- test-conversation-backpressure.mjs`|一人停读 60 秒，另 10 人正常，服务端增量 ≤10 MB，其余 p95 达 A1，恢复不缺页|
|A10|test-conversation-proxy.mjs，`npm run e2e -- test-conversation-proxy.mjs`|默认 Caddy、Nginx 达 A1，全缓冲 25 秒内轮询。HTTP/1.1 七页隐藏六页，可见页能加载，恢复按游标续传|
|A11|扩展 e2e/cluster/test-cluster.mjs，`npm run e2e -- test-cluster.mjs`|三节点异机读写 p95 ≤250 ms，停 NATS 30 秒时 ≤2 秒，关闭观看节点重连，混跑无缺漏重复，监听主题只见编号|
|A12|test-conversation-compat.mjs，`npm run e2e -- test-conversation-compat.mjs`|同库同初始版本重放无 after 原始帧，旧 Web 真构建和新 Web 交叉验证下述矩阵。Flutter 源合入后在含 pubspec.yaml 的应用根执行 `flutter test`，当前阻塞，不能以 Web 替代|
|A13|test-conversation-sqlite.mjs，`npm run e2e -- test-conversation-sqlite.mjs`|分两个独立实例并发各 10 分钟，群聊 5 回合、5 私聊各 1，均有 2 个交替子代理、10 观看者。用 main.rs:151 回调的监控计数差值，禁数日志。无锁错或续租超时，普通 API p95 ≤200 ms，语句数 ≤P0|
|A14|S/run.rs、S/worktrees/tests.rs，`cargo test -p ferry-server p1_write_buffer_`|§3 每一分支注错，覆盖 99/100 ms、UTF-8、满界、替换、父项变化、撤租与崩溃。持租约最终字节和事件边界顺序等同逐条写；撤租/崩溃只缺最后一个缓冲，已存为前缀|
|A15|扩展 test-conversation-worktrees.mjs，`npm run e2e -- test-conversation-worktrees.mjs`|受管运行中 100 条文字前后会话/回合版本均不变，创建、冻结、收回、取消、恢复、结束逐步查列表和租约。旧网页连混合节点复跑|

A6 复用 `C/lock.rs:197–206` 的 Migrator::up，用测试专用连接选择扩展 `C/agents/tests.rs::setup` 的建库步骤，保留原 setup 默认隔离行为；U1 完成 C/agents/tests.rs 后交 U3。S/run.rs 内测试暂停点复用 membership.rs:273 的任务局部模式。三作业分别执行 `cargo test -p ferry-server p1_write_commit_sqlite`、`cargo test -p ferry-server p1_write_commit_postgres -- --ignored`、`cargo test -p ferry-server p1_write_commit_mysql -- --ignored`。后两项显式标记外库专项 #[ignore]，CI 必跑且断言匹配数非零，只读 CI 注入的 FERRY_TEST_POSTGRES、FERRY_TEST_MYSQL 连接配置，使用独立空测试库，缺配置的专项任务失败，常规无外库回归与专项任务分开。另在 Bash 且已构建 Linux 二进制的独立作业执行 `FERRY_REQUIRE_ALL=1 FERRY_BINARY=target/debug/ferry-server npm run e2e -- test-backends.sh`，三库通用脚本不能替代事务内屏障。

**混跑和回退演练**：旧 Web→新端无 after 只见原帧；新 Web→旧端即使 ready 也继续轮询；旧写→新读靠 1500 ms 周期，新写→旧读靠旧 live；新端→旧 Runner 请求字节不变。分别断流、换节点、刷新页面，比对最终库投影、执行树、审批、序号及工作树列表。任一泄露、丢重、失租或性能门槛失败停止发布。先恢复合入点 Web（嵌入式按配套包切流），排空在途回合后逐节点恢复旧服务端，不回写历史、不回滚表、不切 Runner；保留新网页标签验证回落。重跑 A2、A7 的旧端逐请求鉴权、A11、A12、A15 兼容部分。旧写节点原有逐片增版单列记录。

## 7. 实施前需回答的问题

1. §4.2 的唤醒范围是否包含 §4 的额外出口？普通 resume_waiting_while 批量更新只回行数，如何取得精确会话号？steers.create 只插 pending，不改 revision 或事件，客户端如何感知？
2. 仅文字跳过 revision 时，首条回复、新消息或独立审批/结束提交与文字同批，唤醒只有编号，如何保证 changed 不被持续文字压住？文字与工具混合且无 changed 时是否受 2 秒限制？
3. 初始游标超前时服务端截低并发 changed，客户端只增不减，如何重建？两游标同时存在但低优先级非法如何判？代理已发 ready 却一直没有 events，或重连时有 ping 无正文，何时重建？
4. 单个原生增量超过 64 KiB 时如何分割并维持计费、UTF-8 和事件语义？不同项交替、强制刷写或数据库阻塞超过 100 ms 时，≤10 次/秒和最多丢 100 ms 的统计边界是什么？已启动平台任务的异步回执可越过后来缓存的文字，A14 比较哪种顺序？
5. A7 的一秒按服务端发送还是客户端收到计？复查自身耗时、已排入网络的数据与慢读如何判？委托带 after 的确切拒绝码是什么？
6. A15 混跑是否要求旧节点实际写入也不增版本？旧代码 1070–1074 明确递增。撤租/恢复主动改变代次时，“不失去租约”是否只指合法运行期？A11 旧写无唤醒时是否仍要求 250 ms？
7. A1 如何界定提交时刻及请求计数窗口（首连、校对、补洞）？P0 数据库首次可见不等于精确提交，审批稳定性尚未达标。A4 开关是否用测试内逐条对照及分片节奏覆盖，避免新增生产配置？Flutter 源何时可用，哪些同步测试实际覆盖 A12？

## 8. 第 7 节的决定（主代理，2026-12-26；已按独立评审修订）

评审结论“修改后通过”，报告见 `%LOCALAPPDATA%/ferry-verification/codex-1226/r2.out.md`。与前文冲突时以本节为准；第 1、3、4 条同步改了设计稿。

1. **唤醒范围**：§4 必接表全部接入，“另查到的变更出口”仍靠 1500 ms 周期发现。`steers::create` 不唤醒：它不改版本也不写事件，客户端看不到变化；送达和结算时唤醒。`deliver_files`（1787）在同一事务内递增会话版本，否则给已有回复追加附件时版本字符串不变，网页不会刷新。
2. **`changed` 不被文字压住**：唤醒分“事件”和“状态”两种。回合状态、决定、消息、附件的提交发“状态”，收到后必须计算版本；`Lagged` 按“状态”处理。NATS 载荷为会话编号加一个种类字符，仍不含正文。仅文字的“事件”唤醒可跳过版本计算，但距上次满 1 秒必须计算一次。客户端把 `ready` 的版本与最后应用的快照比较，不同即读取 `/live`，避免重连间隙的变化被当作初始值。
3. **游标重置**：`after` 或 `Last-Event-ID` 任一非法都返回 400。游标大于当前序号时，服务端首个 `events` 带 `reset:true` 和当前序号。客户端只接受当前连接的重置，清空一次、作废在途旧请求，再从 0 读取。**不得**用 `/live` 的 `next` 判断：空页会原样返回请求值，慢响应也会误触发。
4. **缓存与丢失上限**：平台任务会在自己的事务里写提问、审批和回执，因此**有平台任务在途时不合并文字**，逐条写入；启动任务前先刷出缓存。这样回执不会越过更早的文字。触发刷写的新事件，等旧缓存提交后再接纳。单个增量超过 64 KiB 时先刷缓存再原样写入，不切分。丢失上限是一个缓存加一个正在处理的事件；到时刷写从最老的未提交片段计 100 ms，数据库阻塞时实际时长可能更长。
5. **每秒事务数**：每个文字项 ≤10 个只统计到时刷写，强制刷写和平台任务期间的逐条写入另计并列入报告。A14 比较 Runner 事件的到达顺序；异步回执只要求晚于自己的调用。
6. **撤权**：内容发出时，所依据的权限检查必须在 900 ms 内**开始**，超过即关闭连接；检查满 700 ms 就重新检查，先编码内容再检查。（原定“复查加写出 100 ms 硬截止”在数据库排队或整页 4 MB 时会误断，2026-12-27 端到端测试后改掉。）A7 保留客户端断言：正常网络下，撤权提交满 1 秒后客户端不再收到正文。撤权前已进入网络的字节无法收回，慢客户端用例单独记录，并确认服务端已停止写入。委托身份带 `after` 返回 403。
7. **没有 `events` 时**：连接后 25 秒内未收到首个 `events` 即转轮询，即使已有 `ready` 或 `ping`；之后 `ping` 可维持存活判断。重建按 1–30 秒退避。
8. **混跑与口径**：旧节点写入仍会递增版本，A15 对其只要求内容完整、不失去租约；A11 中旧节点写入按 ≤2 秒判断。A1 的提交时刻取事件的 `created_at`，请求数统计首段写出到末段可见的窗口。A4 的合并开关只在测试内用逐条写入对照。Flutter 部分继续受阻，待代码合入后补测。
