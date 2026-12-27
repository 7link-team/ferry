# Windows 私聊与原生终端切换 · 首发实施设计

**按 §6 分包开发，生产默认关闭。** 仅 Windows x64 Runner、Codex CLI 0.179.0 与 Claude Code 2.1.358、本人 OnRequest 私聊。Linux 和 macOS 不报告能力。短文本往返已通过，真实安装逐组合通过 §1 和 §5 后才开放。[执行契约](2026-12-26-execution-contract.md)仅复用帧和候选表，范围、准入及交付以本文为准。不改普通终端或无关聊天。
只在两轮之间切换，同一私聊、原生 ID（N）、账号、配置根、主机和目录，每侧新开进程。排除群聊、SSH、通用 Shell、运行中转换、复制、跨机、录像及终端推送。P、R、S、C 路径见 §6。
## 1. 两个方向都要先证明退出
现有 R/agent/mod.rs 的聊天用管道和 kill_on_drop。Codex 启动 app-server，agent/protocol.rs 发 thread/start 或 thread/resume。Claude 用 --print、双向 stream-json 和可选 --resume。Unix 设 process_group(0)，Windows 设 CREATE_NO_WINDOW，spawn 返回后才由 process_job.rs 建 Job、设关闭杀进程并加入。没有全树归零回执。
R/session.rs 的普通终端用 portable_pty 打开 PTY、spawn_command 启动 shell，收尾异步 kill/wait 直接子进程。不能把 EOF、父进程退出、目录解锁或重连超时当成切换条件。
### Windows 实测（10.0.26300，x64）
临时 C# 程序只启动自身。根进程派生一个 7 秒自行退出的后代并返回其 PID。用进程句柄等退出，查 JobObjectBasicAccountingInformation.ActiveProcesses。除晚加入外，用 STARTUPINFOEX 的 PROC_THREAD_ATTRIBUTE_JOB_LIST 在 CreateProcess 时加入。以下七组断言通过。

|条件|父进程退出后的实测|
|---|---|
|无脱离标志|后代仍活，计数 2（含 conhost）。TerminateJobObject 后轮询到 0，后代句柄已发信号。|
|后代请求 CREATE_BREAKAWAY_FROM_JOB|拒绝，错误 5，最终 0。|
|允许 BREAKAWAY_OK 并请求脱离|0，终止原 Job 后后代仍活。|
|允许 SILENT_BREAKAWAY_OK，普通创建|同样 0，后代仍活。|
|先派生后 AssignProcessToJobObject|同样 0，已产生的后代未被收回。三组脱离者均等到自行退出。|
|创建时依次加入外、内 Job|两层各 2，终止外层后两层均 0，后代退出。|
|KILL_ON_JOB_CLOSE，关闭最后句柄|后代在 2 秒内退出。此时已无句柄查询 0，不能补签退出证明。|

[Job 规则](https://learn.microsoft.com/windows/win32/procthread/job-objects)与[嵌套限制](https://learn.microsoft.com/windows/win32/procthread/nested-jobs)只覆盖纳入的进程。未测真实服务外层 Job、句柄泄漏和创建时崩溃。R/service/windows_user.rs 的 LeastPrivilege 任务不提供独立监管身份。
首发要求从创建 N 的第一轮起，聊天和 PTY 均由受保护的监管者直接创建。先落盘操作和单元身份，设 KILL_ON_JOB_CLOSE，禁两种脱离，句柄不继承，拒绝外部复制、加入和篡改。外层不兼容即拒绝，禁止退回晚加入。旧轮次无证明不得补接。
封住迟到创建并等在途创建结束，持续排空输出，回收根进程，必要时终止专属 Job，持原句柄查到 0 后持久化操作、代次、退出结果和 UTC 毫秒时间，才准另一侧启动。重启查原监管者，丢句柄、单元消失或同名重建都不能推断退出。聊天侧同样适用 §3。未证退出时保留该轮占用，按原操作核实或封禁。已证退出走原聊天结算，不重复导入。
[Job 边界](https://learn.microsoft.com/windows/win32/procthread/job-objects)不含外部服务代启者。只开放可隔离执行身份、配置目录和监管状态的安装，不能排除外部代启、同权写者或替换父进程就拒绝。当前普通用户安装未获证明。
交互用同一次 CreateProcessW 同时传 JOB_LIST 和 PSEUDOCONSOLE，STARTUPINFOEX 设 STARTF_USESTDHANDLES，三个标准句柄均 NULL，不继承。主代理发现省略时会继承父进程的重定向句柄，CLI 识别不到终端。结构化模式另用受限管道。

### 2026-12-26 真实往返

主代理证据在 `%LOCALAPPDATA%/ferry-verification/mobile-research/w2/{codex,claude}.json`。新目录内用结构化聊天记 A，ConPTY 只给 B 并要求复述 A，/exit 后结构化续接只要求复述 B。两组都答对，退出提示与末轮 ID 均为 N。每步仅一份主记录，后两步只追加。六次均创建时入 Job，活动数从 1 到 0，退出码 0，无强杀。

|Windows x64 实测组合|结构化 → 交互 → 结构化|三步耗时（秒）|费用证据|
|---|---|---|---|
|Codex CLI 0.179.0，本机自有上游|app-server thread/start → codex resume N → thread/resume N|12.6 / 26.1 / 12.4|报告未给金额|
|Claude Code 2.1.358，haiku|--print 双向 stream-json → claude --resume N → 原结构化参数加 --resume N|4.8 / 22.4 / 37.4|仅末轮 0.00088458 USD|

此证据覆盖短文本和正常退出。早期 Codex 0.180.0 合成记录只验证打开与退出。两份报告都没验证生产服务、监管者崩溃、工具、分叉和长会话，不能据此推定同版本的其他上游、账号或安装方式通过。

### 首发准入与权限
本人非委托交互登录，私聊 active、空闲，无排队、待审批、树操作或其他占用。逐次验 conversations.read/run、ai-agents.read/use、usable、hosts.terminal。原授权、当前定义和实际配置均须 OnRequest，拒绝 ReadOnly、临时提权、令牌和访客。放弃与代办仅按 §2。
沿用 C/worktrees.rs::runtime 对 CLI 和 provider_id=0 的限制。本机 CLI 登录及其自有上游随原配置根复用，禁止平台注入上游或客户端指定命令。原主机、注册、安装、账号、可执行文件摘要、版本、模型、环境、目录及树绑定逐次比对。树须当前 ready。N 取 C/run.rs::finish 成功持久化的 UUID，不用最近会话。
Codex 显式传 `--ask-for-approval untrusted --sandbox workspace-write`，网络限制与原轮一致。Claude 显式传 `--permission-mode default` 和原工具范围，禁止自动批准。聊天的 stdio 审批通道不接入 PTY，用户在 CLI 内逐项决定。实测 Claude 省略模式进入 auto，禁止依赖默认值。
Runner 按精确版本核对 CLI 实际生效的模式、沙箱和工具范围，不能只查 argv。未核实前只开放目录信任选择；核实失败、auto、权限扩大、切换或分叉即封输入、停止并复核记录。若无法在执行前阻止变更或可靠核验，关闭该版本。禁止用屏幕关键词作为权限证明。
Claude 对不受信目录默认选 No，实测退出码 1。仅确认是真实信任提示时发 trust_required，原样显示路径与 CLI 选择，由本人操作，禁止代选、预写信任或重连补发按键。选 Yes 后重验模式再开放输入。明确拒绝且已证退出、记录无变化则 completed、0 条、trust_declined，保留 N。仅凭码 1 不判拒绝，未知退出走 §3。
会话占用拦截发送、排队派发、续作、重绑、归档、删除及工作树操作。先锁空间再锁会话，事务外等 Runner，按版本提交。失租即断写，原安装持久化最高代次，拒绝迟到命令。删除主机和会话另查待 ACK。
按物理主机、配置根文件身份、runtime、N 跨安装和路径别名共锁。安装 ID 只作路由与归属。全局核对绑定与运行者，有第二绑定、外部写者或无法共锁即拒绝。第一轮启动前保护原目录与配置根内的新记录，取得 N 后只锁目标，不阻塞无关私聊。
C/imports.rs 的 list、prepare、history 和 R/session.rs 的 NativeSessions、NativeTranscript 排除受管树、受保护和待导入记录。列举前隐藏 ID、标题和目录，读正文前验归属与占用。读取与预约互斥，交付前及创建事务内复核，重启先恢复保护。

### 逐版本复验
按安装方式、二进制摘要、CLI、配置根、上游和记录格式放行。用专用账号分托管、指定目录和树内子目录重跑上表。每步先确认前一 Job 归零，禁止回灌历史或通过环境传标记。只留脱敏比对、阶段、版本、摘要和边界。另测不存在的 N、错目录、切换、分叉、文件替换和异常退出。
Claude 校验 init 与 result 的 session_id=N，唯一 projects 项目 N.jsonl，主链 sessionId、cwd、uuid/parentUuid 连续，无 sidechain。Codex 校验 thread.id=N、唯一 sessions rollout 的 session_meta.payload.id 和 cwd，按 turn 边界核对新增 response_item。两者均拒绝第二主记录或身份漂移。
下一轮聊天仍执行 C/run.rs 的 recycle 规则。终端不造轮次和用量，已触发回收则按原流程开新上下文，禁止强行续用 N。

## 2. 操作接口
B=`/api/workspaces/{workspace}/conversations`，T=`B/{id}/terminal`。S={eligible,reason?,state,version,operation_id,operation_version,attached,imported_count,exit_code?,host?,directory?,runtime?,permission?}。version 为会话版本，operation_version 为操作 CAS 版本。idle 是无占用视图，两操作字段 null。只在通过授权的确认预检中返回主机、规范目录和 CLI。可用性原因和状态文案见第 5 节。GET 不启动进程。 reason 复用 Runner error_code。trust_required 是 running 的等待子状态，WS state 帧同步 reason；本人决定前只允许原生选择和结束。mode_mismatch 立即停写，有归属疑问转 import_failed。

|接口|输入 → 输出|
|---|---|
|GET T|无 → 200 S，空闲时在线 check，现有占用读状态，即使主机离线仍能看恢复进度。|
|POST T|{request_id,version,confirmed:true} → 202 S，必须重新预检，风险确认仅对本版本及本次快照有效。|
|GET T/{op}|无 → 200 S，包含历史终态。|
|GET T/{op}/ws|?cols=80&rows=24 → 101，只附着现有 running 操作。|
|POST T/{op}/stop|{confirmed:true} → 202 S，已停止或已进入导入返回 200 S。|
|POST T/{op}/retry-import|{operation_version} → 202 S，仅 import_failed，从已提交游标重读。|
|POST T/{op}/abandon-import|{operation_version,confirmed:true,confirm_loss:true} → 200 S，已证退出且永久无法导入时由仍有会话管理权的本人二次确认。|
|POST T/{op}/recover-lost-host|{operation_version,confirmed:true,isolation} → 200 {state,version}，受限管理员入口，isolation 取 stopped、destroyed、isolated_no_access；已证退出代办放弃时仅取 exit_confirmed。|

后四种动作绑定已有 op，不分配新请求键，按目标状态和版本 CAS，同动作已完成只回结果。已退出且失去 Agent 权限的本人可按下述受限条件 GET T/{op}，仅返回 {operation_id,operation_version,state,imported_count} 以完成放弃，禁止取得主机路径、字节和原生内容。管理员仅限本空间内置管理员或拥有者，核验 builtin 和角色映射，拒绝同名自定义角色。须交互登录、非委托且有 hosts.update、conversations.update。GET T/lost-host 仅向其返回符合下列条件的 {operation_id,operation_version,host_id,state}。禁止附着、读取原生内容或恢复旧执行。

|条件|可执行的唯一人工出口|
|---|---|
|exit_confirmed=1，import_failed 且确定无法完成或无法恢复授权|包括单条超限、唯一键冲突、损坏、身份不可证、原安装永久丢失、Agent 删除或永久撤权、CLI 定义不再兼容。本人保有会话所有权及 conversations.read/update、有效非委托交互登录即可二次确认，不再要求 Agent 使用权。本人永久无法操作时才允许上述管理员以 exit_confirmed 确认代办中断和放弃。|
|exit_confirmed=0，recovering 且原执行环境永久不可核实|包括在线但监管记录永久损坏。管理员先封禁安装、撤销注册及旧通道，再确认原执行环境已停止、销毁，或已隔离且无法继续访问原会话、配置根及工作目录。仅网络隔离、离线时长或重新登记均无效。仍能写入原资源不得释放，封禁后证明不足保持占用。禁止走放弃导入出口。|

确认绑定主机、操作、版本和原因。先持久化 host_lost 和停止要求，全节点禁止原安装登记和路由，撤销生效才按版本收尾。证据不足、失权或版本过期拒绝。已证退出但原安装永久丢失也须封禁，记录依据，不等不可达 ACK。
WS 沿用认证会话并校验 Origin，禁止 URL 令牌。附着通过持租管理节点转接原 Runner，跨节点也只允许一个写者，第二个 409，旧代次连接关闭。首启用 80×24，附着与调整沿用 PtySize::sane，整数 cols 限 2–500、rows 限 1–300，超出按原方法夹取。二进制双向传 PTY 字节；客户端文本只接受 {type:"resize",cols,rows}，服务端文本为 {type:"state",state}、{type:"closed",exit_code} 或 {type:"error",error}。非法帧关闭连接。复用心跳、资源限额与有界背压。附着、每次交付与心跳复核会话和权限，撤权、登出或禁用立即切断、停止进程，未恢复授权不得继续读取或导入。

## 3. 占用与故障出口

|持久状态|允许转换、崩溃恢复与释放条件|
|---|---|
|starting|请求键同参重放查原结果、异参冲突。事务写占用后才发 start，执行前重走 execution_check/permit。Runner 先保存基线与启动意图，再受监管创建。回包丢失查原操作，已创进入 running，已退出进入 importing，确定未启动并封死迟到请求才进入 not_started，否则 recovering。|
|running|attached 仅表示当前有连接。首次启动未附着或最后连接断开起按 P/agent.rs::RECONNECT_GRACE 计 75 秒，成功重附取消计时。后台、关闭和断网只断开，持续排空输出，超限丢弃显示字节，不录像、不承诺回放。到期、主动停止或失权进入 stopping。正常或非零退出均须确认全树退出。|
|stopping|持久化停止意图，重复 stop 幂等，拒绝再附着。进程仍在继续受控结束。已证退出进入 importing，无法核实转 recovering 并保留停止意图。|
|recovering|重启、失租或证据不明时只查原安装 status。原进程存活且允许重附回 running；stop_requested、失权或不可附着转 stopping。确认退出持久化证明后转 importing，已封死未启动才转 not_started。未知保持占用；host_lost 禁止重附，仅按 §2 处置。|
|importing|入态事务已保存 exit_confirmed=1 和退出结果，冻结终点成功才读取，无法冻结转 import_failed。中断从已提交边界继续。最后一页含空页原子提交为 completed，失败转 import_failed。|
|import_failed|仍占用，显示已导入数量和失败原因。暂时离线或失权只待恢复重试，重试时更新授权 session_id。永久失败按第 2 节第一行可转 abandoned。|
|completed / not_started|清空活动槽。前者保留 N，后者不改聊天。需清理的结果同事务记 ack_pending，提交后发送 ack，丢失重试，Runner 幂等回 acked，仅清理恢复大数据，保留防重启标记。|
|abandoned|同事务清 active_slot、清 native_session_id、会话转 interrupted，保留已导入消息、游标、轮次与审计。已证退出且原安装可收尾时记 ack_pending；永久封禁记 host_lost、无 ACK，不伪造退出。永久封禁另废弃旧受管绑定，工作树标孤儿，禁止回退或复用。旧 N 保留拒用标记，禁止通过普通导入重新接入。只允许按原规则显式恢复到新上下文，孤儿不可恢复执行。|

人工处置记录操作者、主机、操作、原因和 UTC 毫秒时间。超时只触发核实或停止，禁止改状态、删除或重启解锁。

## 4. 严格增量

- 终端启动前核对唯一记录、完整换行末尾、文件身份、N、目录、前缀摘要、最后完整回复边界。退出后固定只读终点与摘要。游标只在内部传输，绑定上述身份、操作、已确认偏移和前缀。每页核对原游标，轮转、截断、半行、非法 JSON、未知语义、跨会话或前缀变化停止，不跳过坏行。
- 不导入屏幕、控制符、密钥提示、工具输入输出或推理事件。仅映射原生可见 user 和 assistant 文本，过滤已识别工具内部事件。Claude 按同一回复消息身份聚合文本块，Codex 按已完成 turn 内 message 顺序映射；跨页完整回复不可切断。单页 1–200 条且受传输和消息资源上限约束，超长回复可完整容纳则保留全文，单条超限明确失败不截断。不能沿用 native_sessions.rs 的尾部 200 条、20,000 字符截断或容错解析。
- source_key 取原生唯一消息身份，缺失用文件身份、起始偏移和序号。client_id 为 `ct1-{operation_id}-{SHA256(source_key)小写十六进制}`，不足 128 字节。复用 imports::history 的角色、发送者及时间映射，turn_id=NULL，不追加导入通知，不触发执行。唯一键 (conversation_id,owner_id,role,client_id) 可被普通客户端预占。仅已提交游标能证明同一来源且内容一致才接受重放，否则冲突失败，不能按文字去重或覆盖。
- 每页同事务核对租约、操作、原游标、身份及权限，写消息、计数、下一游标、版本与审计。旧页回包不插入，未提交页完整回滚；最后一页同时执行状态表释放。失败保留已提交页，重试不越过损坏边界。

## 5. 交互和验收

每次启动展示主机、完整目录、CLI、OnRequest 和 risk 全文，由本人确认或取消。仅查看聊天不停止，保留草稿并禁发送。主动结束二次确认。区分等待连接、信任选择、拒绝、运行、断线、停止、核实、导入及失败，显示可用动作。Web 和 App 共用认证与 WS，禁止自动注入指令。

|设备|重排、导航与数据|滚动、安全区与键盘|
|---|---|---|
|Desktop ≥1200|限宽内容区切换，保留侧栏，键鼠操作、焦点可见|PTY 独立滚动，长目录换行展开，确认框可滚动|
|Pad 768–1199|折叠导航，工具栏换行，触控目标 ≥44×44|旋转后按可见区 resize，保留连接及草稿，避开键盘|
|Phone 320–767|单列全屏，固定查看和结束，Esc、Ctrl、Tab、方向键可达|安全区内随输入法收缩，仅终端滚动，后台返回按状态重附|

|编号|操作及通过条件|
|---|---|
|T1|逐组合跑第 1 节正负探针，新版本、无法核对账号、空 ID、平台注入上游、未验证的本机上游、ReadOnly 即使请求覆盖均无启动。分别核验下一轮触发与不触发 recycle。|
|T2|两节点并发启动、聊天、重复附着，仅一方占用和一个写者。启动前、创建后、退出落盘前逐点断电，未知时无重启无解锁。|
|T3|首次未附着、后台断线、重连、超 75 秒仍有孙进程、非零退出、重复停止。仅核实全树为空后开始导入，持续大输出不阻塞退出。|
|T4|导入 0、201 条、重复文本、跨页回复、超过 20,000 字符及超配额记录。核对全文、顺序、计数或明确阻断。伪造同 client_id、坏行、半行、轮转、截断均不吞消息。|
|T5|每页提交前后和 ACK 前后断电，重放页面、启动键、旧连接。无重复消息、启动、推送或丢失游标。|
|T6|部分导入后破坏记录，普通非所有者、缺二次确认、未证退出均不能放弃导入。逐项验证第 2 节两类人工出口及代办限制，成功保留游标和审计、清 ID、进入 interrupted，未证退出不伪造 ACK。|
|T7|分别在预检、升级、重附和输出时撤权、登出、禁用 Agent，另试个人令牌与委托。无未授权字节，存活进程被受控终止，权限恢复前不能继续导入。|
|T-G1|Windows 创建时强杀、Linux 脱离进程组、macOS 后代存活、Runner 服务重启。无退出证明时不解锁；无法保证的组合不开放终端。|
|T-G2|在线 Runner 监管证据损坏、离线主机仍运行 CLI、原安装重新登记。不凭在线状态或离线时长解除保护；存在合法人工处置出口。|
|T-G3|已退出后单条超限、唯一键冲突、配置永久删除、Agent 撤销、原主机销毁。不丢已导入消息；可经过授权确认安全结束占用。|
|T-G4|两个 Runner 安装共享同一 HOME、同一原生 ID 被多个普通会话使用。无法证明唯一归属时拒绝终端；普通无关会话不受影响。|
|T-G5|原生记录列表、读取、导入、终端启动与第三方普通派发竞速。同一受保护记录无并发写者，无越权内容交付。|
|T-G6|旧持租节点恢复、迟到启动、迟到输入、重复停止、ACK 丢失。无第二个 CLI，无旧连接继续输入，无重复导入。|

### 六语（conversationExecution.）

trust_required、trust_declined、mode_mismatch 分别映射 trustRequired、trustDeclined、modeMismatch。沿用工作树的 busy、recovering、identity 和已有登录、离线、只读键。no_native_session → noSession，unsupported_runtime、provider_unsupported、runner_upgrade → resumeUnsupported，binding_changed、native_identity_mismatch → identity，terminal_busy → busy，import_failed → importFailed。未知码禁操作并显示本地化失败。三档 Figma 和验证截图暂缺。

|键|zh-CN|zh-TW|en-US|ja-JP|ko-KR|ms-MY|
|---|---|---|---|---|---|---|
|open|在终端继续|在終端機繼續|Continue in terminal|ターミナルで続ける|터미널에서 계속|Teruskan dalam terminal|
|risk|终端内由你确认命令，可能修改主机文件。聊天暂停发送。继续？|終端內由你確認命令，可能修改主機檔案。聊天暫停傳送。繼續？|You approve commands in the terminal. Host files may change. Chat sending pauses. Continue?|端末でコマンドを承認します。ホストのファイルが変更される場合があります。チャット送信を停止します。続けますか？|터미널에서 명령을 승인합니다. 호스트 파일이 변경될 수 있으며 채팅 전송이 중지됩니다. 계속할까요?|Anda meluluskan perintah dalam terminal. Fail hos boleh berubah. Penghantaran sembang dijeda. Teruskan?|
|trustRequired|请在终端决定是否信任此目录|請在終端決定是否信任此目錄|Choose whether to trust this folder in the terminal|端末でこのフォルダーを信頼するか選択してください|터미널에서 이 폴더를 신뢰할지 선택하세요|Pilih sama ada untuk mempercayai folder ini dalam terminal|
|trustDeclined|未信任此目录，已返回聊天|未信任此目錄，已返回聊天|Folder trust declined. Back in chat.|フォルダーを信頼せずチャットに戻りました|폴더 신뢰를 거부하여 채팅으로 돌아왔습니다|Folder tidak dipercayai. Kembali ke sembang.|
|modeMismatch|无法确认审批模式，终端已停用|無法確認審批模式，終端已停用|Approval mode unverified. Terminal disabled.|承認モードを確認できないため端末は無効です|승인 모드를 확인할 수 없어 터미널을 사용할 수 없습니다|Mod kelulusan tidak dapat disahkan. Terminal dinyahdayakan.|
|chat|查看聊天|檢視聊天|View chat|チャットを表示|채팅 보기|Lihat sembang|
|back|返回终端|返回終端機|Return to terminal|端末に戻る|터미널로 돌아가기|Kembali ke terminal|
|stop|结束终端并返回聊天？|結束終端機並返回聊天？|End terminal and return to chat?|端末を終了してチャットに戻りますか？|터미널을 종료하고 채팅으로 돌아갈까요?|Tamatkan terminal dan kembali ke sembang?|
|noSession|没有可续接的原生记录|沒有可接續的原生記錄|No native session to resume|再開できるネイティブセッションがありません|재개할 원본 세션이 없습니다|Tiada sesi asli untuk disambung|
|resumeUnsupported|此版本或平台不支持续接|此版本或平台不支援接續|Resume unsupported on this version or platform|このバージョンまたは環境では再開できません|이 버전 또는 플랫폼에서 재개할 수 없습니다|Versi atau platform ini tidak menyokong penyambungan semula|
|waiting|等待连接终端|等待連接終端機|Waiting for terminal attachment|端末の接続待ち|터미널 연결 대기 중|Menunggu sambungan terminal|
|importing|正在导入终端消息|正在匯入終端機訊息|Importing terminal messages|端末のメッセージを取り込み中|터미널 메시지 가져오는 중|Mengimport mesej terminal|
|importFailed|无法验证记录，导入已暂停|無法驗證記錄，匯入已暫停|Records unverified. Import paused.|記録を確認できないため取り込みを一時停止しました|기록을 확인할 수 없어 가져오기가 일시 중지되었습니다|Rekod tidak dapat disahkan. Import dijeda.|
|abandon|放弃剩余导入？已导入消息保留，会话中断，下次使用新上下文。|放棄剩餘匯入？已匯入訊息會保留，對話中斷，下次使用新上下文。|Abandon remaining import? Imported messages stay. Chat is interrupted and resumes with fresh context.|残りの取り込みを中止しますか？取り込み済みの内容は残り、会話は中断後に新しい文脈で再開します。|남은 가져오기를 포기할까요? 가져온 메시지는 유지되고 대화는 중단 후 새 문맥으로 재개됩니다.|Abaikan baki import? Mesej yang diimport kekal. Sembang terganggu dan disambung dengan konteks baharu.|
|isolated|确认已隔离且无法再访问会话和工作目录|確認已隔離且無法再存取對話及工作目錄|Confirm isolation and loss of access to chat and working directory|隔離され会話と作業ディレクトリにアクセスできないことを確認|격리되어 대화와 작업 디렉터리에 접근할 수 없음을 확인|Sahkan pengasingan dan tiada lagi akses kepada perbualan serta direktori kerja|
|stopped|确认原执行环境已停止|確認原執行環境已停止|Confirm the original environment has stopped|元の実行環境の停止を確認|기존 실행 환경 중지 확인|Sahkan persekitaran asal telah dihentikan|
|destroyed|确认主机已销毁|確認主機已銷毀|Confirm host destruction|ホストの破棄を確認|호스트 폐기 확인|Sahkan hos telah dimusnahkan|
|lost|封禁原安装并中断会话？原生会话标识将清除。|封鎖原安裝並中斷對話？原生工作階段識別碼將清除。|Block the installation and interrupt chat? The native session ID will be cleared.|元のインストールを遮断し会話を中断しますか？セッション ID は消去されます。|기존 설치를 차단하고 대화를 중단할까요? 원본 세션 ID가 삭제됩니다.|Sekat pemasangan asal dan ganggu sembang? ID sesi asli akan dipadamkan.|

## 6. 首发分包与验收顺序
以 ../integration 的 634fdf4b 为基线，P/R/S 为 crates 下 protocol/runner/server 的 src，C=S/conversations。下列 + 为新增文件，大括号逐项展开。先冻结帧、HTTP、错误码和六语键，A、B 联调后 C、D 各自验收。每个文件仅归一个包。

|包|独占文件与交付|必须通过|
|---|---|---|
|A 协议|P/lib.rs、P/agent.rs、+P/terminal.rs、+P/terminal/tests.rs。沿用 VERSION=1，Hello 新能力缺省 false。按执行契约 §2 增 SessionKind 和请求、状态、增量帧。|旧 Hello、错首帧、错安装、未知操作、过期代次拒绝，旧 Agent 和工作树帧往返不变。|
|A Runner|R/{runtime,session,process_job}.rs、R/agent/{mod,protocol,native_sessions}.rs、+R/session/conversation_terminal/{mod,windows,records,tests}.rs。复用工作树身份、日志与文件保护规则，独立保留启动意图、原记录、退出和封存证据。|实服重定向 stdin/out 下 ConPTY 双向输入、中文、resize、/exit。复现 §1 七组、T1/T3/T-G1/T-G4；强杀启动者、泄漏句柄、拒绝信任、auto、工具审批、分叉均不得误放行。|
|B 服务端通道|S/{cluster,hosts/runner/mod}.rs、S/hosts/runner/transport/{mod,control,channel}.rs。沿 Live、RunnerInfo、checked_session、本地和远程 OpenSession 逐层验安装、注册、连接 fence 与能力，树内加工作树能力。|集群两节点换主，旧连接和迟到帧被拒绝。缺能力不降级到普通 PTY。|
|B 数据与恢复|S/{entities,migration}.rs、+S/migration/conversation_terminals.rs、crates/server/migration.lock（仅生成）。S/conversations.rs、+C/terminal/{mod,worker,tests}.rs。按执行契约 §3 一次操作一行，active_slot 唯一，UTC 毫秒，租约、游标和 ACK 同行。|三库空库与升级、重复迁移和唯一冲突，禁止自动 down。T2、T4–T7、T-G2/T-G3/T-G6 逐个断点重启，旧节点隔离后才开启。|
|B 业务入口|C/{admission,run,imports,placement,room_agents,worktrees}.rs、C/worktrees/worker.rs、S/i18n/conversations-{六语}.json。在 admission 的 enqueue、candidates 限额前、dispatch、idle、tree_idle、delete、host_free、agent_free、protected_native 及实际发出前重验。|T-G4/T-G5。与树创建、提交、回收、成员撤权、resume_waiting 并发。回归 C/inbox.rs、通知及原 imports::history，不产生伪轮次、重复推送或泄露。|
|C Web|src/features/conversations/{Conversation,Composer}.tsx、+ConversationTerminal.tsx、+terminal.ts、+ConversationTerminal.test.tsx（同目录），src/shared/i18n/locales/conversations.json、+e2e/conversations/test-terminal-switch.mjs。复用 HostTerminal 的 xterm、FitAddon 与配色，不调用 terminalStartCommand。|三档六语，双标签争写、草稿、拒绝信任、切回、重连、停止、失败放弃、长文本；运行 npm run e2e -- terminal-switch 并回归工作树与普通终端。|
|D App|integration 未含 Flutter。以 ../mobile-app/mobile 为根，F=lib/features/conversations。lib/app/chat.dart、F/ui/conversation_screen.dart、F/data/conversation_repository.dart、+F/terminal.dart、l10n/mobile.json、lib/core/l10n/generated/l10n.dart（仅生成）、+test/chat/terminal_test.dart。复用 lib/app/terminal_view.dart 的 LiveTerminal 和现有 TerminalPort。|flutter test test/chat/terminal_test.dart。真机验前后台、旋转、键盘、UTF-8 跨帧、撤权、超时重附、信任选择及通知深链只打开聊天。|

A/B 合入前跑 cargo check 与 cargo test 的 --workspace，C 跑 npm run typecheck、npm run build 和组件测试。A/B 的 Hello 构造随各自 crate 更新，测试夹具由所属包维护。先部署兼容读取端再开写；关开关只禁新启动，原操作仍可停止、恢复和收尾。

## 7. Linux 与 macOS 均关闭，以下为未运行的验证方案

Linux 依据 [cgroup v2](https://docs.kernel.org/admin-guide/cgroup-v2.html)、[subreaper](https://man7.org/linux/man-pages/man2/PR_SET_CHILD_SUBREAPER.2const.html) 和 [pidfd_open](https://man7.org/linux/man-pages/man2/pidfd_open.2.html)。R/service.rs 的 systemd 系统和用户单元均为 KillMode=mixed，未设 Delegate。服务级清理无法逐操作判空，不能杀整个服务组来切换。
候选为每次执行建独立 v2 子树，监管者留在外部。用 clone3(CLONE_INTO_CGROUP) 或可信引导先入组再 exec。禁止执行方迁出、代启、修改层级和监管记录。停止时封住新创建，必要时只对该子树用 cgroup.kill，核对原目录身份和 cgroup.events 的递归 populated=0，再回收并落盘。subreaper 只接管符合条件的孤儿，pidfd 只跟踪一个进程。
macOS 依据 [setsid(2)](https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man2/setsid.2.html)、waitpid(2)、kqueue(2) 和 launchd.plist(5)。R/service.rs 安装 LaunchAgent 或 LaunchDaemon，service/stop.rs 记录停止时主进程收信号。waitpid 可证直接子进程退出，EVFILT_PROC 可观察已跟踪进程，不能排除注册前派生、丢事件或脱组后代。现有安装没有可验证的等价封闭单元。

### 可直接运行的两平台探针

保存为 probe.py，用 Python 3.10+，不开 -O。macOS 运行 `python3 probe.py`。Linux 运行 `python3 probe.py "$DELEGATED"`，参数为专供试验且允许新建子组的 v2 目录。只在新组内放测试子进程。权限或内核不支持即失败。两平台都要求原组消失后仍收到孙进程信号。

```python
import ctypes, os, pathlib, select, sys, time, uuid
linux = sys.platform == "linux"
assert linux or sys.platform == "darwin"
if linux:
    assert ctypes.CDLL(None).prctl(36, 1, 0, 0, 0) == 0  # PR_SET_CHILD_SUBREAPER
    group = pathlib.Path(sys.argv[1]) / uuid.uuid4().hex
    group.mkdir()
    def populated():
        return dict(x.split() for x in (group / "cgroup.events").read_text().splitlines())["populated"]
r, w = os.pipe()
go, send = os.pipe()
root = os.fork()
if root == 0:
    os.close(send)
    os.setpgid(0, 0)
    if linux:
        (group / "cgroup.procs").write_text(str(os.getpid()))
    if os.fork():
        os._exit(0)
    os.setsid()
    os.write(w, (str(os.getpid()) + "\n").encode())
    if select.select([go], [], [], 10)[0] and os.read(go, 1) == b"G":
        os.write(w, b"alive\n")
    os._exit(0)
os.close(w)
os.close(go)
stream = os.fdopen(r, "rb")
if linux:
    fd = os.pidfd_open(root)
assert os.waitpid(root, 0) == (root, 0)
leaf = int(stream.readline())
assert os.getpgid(leaf) == leaf
try:
    os.killpg(root, 0)  # 信号 0 只查询
except ProcessLookupError:
    pass
else:
    raise AssertionError("old group still present")
if linux:
    assert select.select([fd], [], [], 1)[0] and populated() == "1"
    os.close(fd)
os.write(send, b"G")
assert stream.readline() == b"alive\n" and stream.read() == b""
if linux:
    assert os.waitpid(leaf, 0) == (leaf, 0)
    limit = time.monotonic() + 5
    while populated() != "0" and time.monotonic() < limit:
        time.sleep(.02)
    assert populated() == "0"
    group.rmdir()
print("PASS", sys.platform)
```
Linux 还须分系统和用户安装测实际委派、嵌套组、双 fork、迁出被拒、并发派生时停止、监管者崩溃及重启后原组身份。用独立观察者比对全部测试后代退出与归零顺序。此程序仅测自然退出。
macOS 还须分别在两种 launchd 安装中测双 fork、快速派生、setsid、正常退出和服务崩溃。独立记录后代心跳与最后写入，核对事件漏报。即使有限次未见残留，也不能据此开放。两平台均须再跑 §1 的真实双向续接与 §5 全部用例。
