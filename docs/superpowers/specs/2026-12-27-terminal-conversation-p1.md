# T123 · P1 终端会话

## 1. P0 门槛

【实测】E = `%LOCALAPPDATA%/ferry-verification/codex-1226/term-p0`。Windows 10.0.26300 x64 / Claude 2.1.358 / Haiku；P0 未过。

|状态|用例与证据|
|---|---|
|通过|同目录双启动相隔 39.71 ms，两个 Job 内 hook 报不同文件，正文各一条，归零。E/live-bind-2.json:2（一对）|
|无效|另一对均报 chain：是探针缺陷，附件与通知行也在同一条链上，当时未登记；修正后（probe.py 00:09）下一对通过。E/live-bind.json:2|
|通过|持句柄强杀 Claude、脱离控制台的孙进程都查到 Job 活动数 0。E/live-exit.json:2（kill、detached）|
|失败|Ctrl+C 正常退出对照超时并转强杀，最终归零。E/live-exit.json:2（normal）；本期结束定义已改为终止 Job|
|通过|一次显式终端输入后的完整用户行，观察耗时 253.69 ms。E/live-delay.json:2|
|失败|裸 Enter 曾批准并执行；忙时额外提交、已有草稿拼接；三份 guarded 均报清理失败并留原生记录。E/live-bare-1.json、live-busy-19775.json、live-draft.json、live-guarded-{11248,31064,8446}.json，均第 2 行|
|无效|race、late、typed 的批准结论为 null，或链错误导致样本不完整。E/live-race*.json、live-late*.json、live-typed-1.json:2；探针合成子进程与模型结果分开（E/README.md:14–24,42–54）|
|未测|最终参数下的实际权限/登录、链反例根因、真实服务中启动与结束故障、双节点/重启、原生入口拒绝、撤权、慢写、画面与容量。E/README.md:54 的证据边界|

S/R/P/W = `crates/server/src`、`crates/runner/src`、`crates/protocol/src`、`src/features`。【代码】静态核对；【实测】既有结果；【假设】方案，含 DDL。用户决定优先于评审和父稿 §11–14。

【用户决定】主机终端持有人可读写、执行该 OS 用户能访问的内容。P1 沿用主机环境及登录，无独立配置根或 OS 隔离。session ID、cwd、链仅检测记录异常，发现即停读。主机文件权限也可读该用户可访问的 Claude 记录，普通会话今天已有此行为（【代码】S/accounts/workspace.rs:772，S/hosts/remote.rs:480–493，R/session.rs:220–227,263–270）。接受并在新建/附着披露，不加文件守卫；会话 API 仍限本人和工作区。

【假设】Windows x64 + Claude，Web/H5 内测，默认关。一会话、一 Runner PTY、一交互根，切换、关页、Server 重启不断进程。终端输入、聊天只读。无导入/恢复/自动启动/Flutter。T122、模型评审及下列三项 P0 证据齐备后开工：

1. 已完成（2026-12-27）：最终 argv 在实际登录下启动 6 次（§3）。
2. 已完成（2026-12-27）：chain 失败为探针缺陷；另以本机 21 份真实记录、50,927 条主行核对行格式（E/chain-stats.py、chain-stats2.py，只计结构）。
3. 已完成（2026-12-27）：持 Job 句柄强制结束 8 次均归零，含脱离控制台的孙进程。

## 2. 模型、列表与迁移

【代码】旧表无 kind（S/entities.rs:534–558）；列表按成员过滤（S/conversations.rs:894–915），find 按 ID/工作区查（199–250），Inbox 直接扫旧表（S/conversations/inbox.rs:12–29）。静态扫实体/SQL 引用，非迁移/测试 27 文件。

【假设】共表改 find 后仍至少改 8 处绕行：readable_ids/audit_titles（同文件）、inbox、queue、run、worktree worker、collaboration/agent、api、overview，且须审查余下直接访问和旧二进制。独立表旧入口零 kind 守卫；正常列表只加 S/conversations.rs 和一个查询模块，网页按 kind 分流。两案同需新增监管/游标/消息、原生及绑定变更保护。选独立两表。

【假设】§5 的 Server 名册可证兼容才发 `GET /conversations?terminal_v=1`；先摘参数再校验，余项交 ListQuery（【代码】S/resources/resource.rs:82–95,171–195,209–234）。授权行 UNION ALL 后统一按 title、state、agent_id 筛选，排序（id 消歧）、计数、分页。starting/running/stopping/unknown→active，ended→archived，deleted 隐藏。仅本人有主机权限可见，kind=terminal，摘要空、未读/待办零。直链 `/{locale}/workspaces/{workspace}/conversations/terminal/{id}` 直接取详情（【代码】现页面 src/app/pages/ConversationsWorkspace.tsx:101–105,153–169,210–233）。复用 S/conversations.rs:1149 的 ID 分配器，旧详情 404。

【假设】必填无默认；可空默认 NULL。时间用 UTC Unix 毫秒，合并列表前统一旧时间单位。

|表/字段|类型、约束与默认|
|---|---|
|terminal_conversations.id, workspace_id, owner_id, login_id, host_id, agent_id, revision_id|BIGINT 必填正数；id 主键；登录和绑定固定，deleted 的四个绑定 ID 置 0|
|installation_id, title, cwd|VARCHAR(128)、VARCHAR(256)、TEXT 必填；安装 ID 非空 ASCII，标题非空无控制符，cwd 按私聊校验，非空 ≤4096 UTF-8 字节；deleted 置空串|
|request_id, native_id, request_hash|CHAR(36)、CHAR(36)、CHAR(64)，小写 UUIDv7、UUID、十六进制指纹。请求键 workspace/owner 内唯一；N 全库唯一且仅 deleted 为 NULL，deleted 指纹置空串|
|generation, phase, start_deadline|BIGINT 默认 1 且 =1；VARCHAR(16) 默认 starting，另 running/stopping/unknown/ended/deleted；BIGINT 必填 >0|
|exit_proof|VARCHAR(20) 可空；never_started/job_empty/boot_changed/confirmed，仅 ended 有值|
|record_state, record_error, file_key, next_offset, prefix_hash, chain_head|VARCHAR(12) 默认 waiting，另 reading/blocked/complete；VARCHAR(32) 可空固定原因码，仅 blocked；CHAR(64) 可空；BIGINT 默认 0 且 ≥0；CHAR(64)、CHAR(36) 可空。非零偏移必有文件身份和摘要；链无头为空|
|created_at, updated_at, ended_at 及同名前缀的 _by|BIGINT 时间非负，前两者必填，ended_at 可空，仅 ended 有值。每个 _by BIGINT NOT NULL DEFAULT 0 且 ≥0，0 为系统|
|terminal_messages.conversation_id, line_offset, block_no, source_uuid, role, body|BIGINT、BIGINT、INTEGER、CHAR(36)、VARCHAR(9)、TEXT，必填；会话 FK，偏移 ≥0，块 0–127，UUID 小写，role 为 user/assistant，正文 1–32768 UTF-8 字节|
|terminal_messages.created_at, created_by|BIGINT，时间必填非负；操作者 NOT NULL DEFAULT 0 且 ≥0|
|索引|会话见主键、请求/原生唯一键和列表、主机/Agent 查询索引；消息 PK 即分页顺序与 FK 索引，另有来源块唯一键。无条件唯一索引|

【假设】SQLite/PostgreSQL Up 如下；MySQL 8.0.16+ 两个表加 `ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin`。入口校验整数、UUID 和字符/字节边界；SQLite 各连接启用 FK（【代码】S/main.rs:607–616）；事务校验旧父资源。

```sql
CREATE TABLE terminal_conversations (
 id BIGINT NOT NULL PRIMARY KEY,
 workspace_id BIGINT NOT NULL, owner_id BIGINT NOT NULL, login_id BIGINT NOT NULL,
 host_id BIGINT NOT NULL, agent_id BIGINT NOT NULL, revision_id BIGINT NOT NULL,
 installation_id VARCHAR(128) NOT NULL, title VARCHAR(256) NOT NULL, cwd TEXT NOT NULL,
 request_id CHAR(36) NOT NULL, native_id CHAR(36) DEFAULT NULL UNIQUE, request_hash CHAR(64) NOT NULL,
 generation BIGINT NOT NULL DEFAULT 1 CHECK (generation = 1),
 phase VARCHAR(16) NOT NULL DEFAULT 'starting'
   CHECK (phase IN ('starting','running','stopping','unknown','ended','deleted')),
 start_deadline BIGINT NOT NULL CHECK (start_deadline > 0),
 exit_proof VARCHAR(20) DEFAULT NULL
   CHECK (exit_proof IN ('never_started','job_empty','boot_changed','confirmed')),
 record_state VARCHAR(12) NOT NULL DEFAULT 'waiting'
   CHECK (record_state IN ('waiting','reading','blocked','complete')),
 record_error VARCHAR(32) DEFAULT NULL,
 file_key CHAR(64) DEFAULT NULL, next_offset BIGINT NOT NULL DEFAULT 0 CHECK (next_offset >= 0),
 prefix_hash CHAR(64) DEFAULT NULL, chain_head CHAR(36) DEFAULT NULL,
 created_at BIGINT NOT NULL, updated_at BIGINT NOT NULL, ended_at BIGINT DEFAULT NULL,
 created_by BIGINT NOT NULL DEFAULT 0, updated_by BIGINT NOT NULL DEFAULT 0,
 ended_by BIGINT NOT NULL DEFAULT 0,
 UNIQUE (workspace_id,owner_id,request_id),
 CHECK ((record_state = 'blocked' AND record_error IS NOT NULL)
     OR (record_state <> 'blocked' AND record_error IS NULL)),
 CHECK (id > 0 AND workspace_id > 0 AND owner_id > 0),
 CHECK ((phase = 'deleted' AND native_id IS NULL
         AND login_id = 0 AND host_id = 0 AND agent_id = 0 AND revision_id = 0)
     OR (phase <> 'deleted' AND native_id IS NOT NULL
         AND login_id > 0 AND host_id > 0 AND agent_id > 0 AND revision_id > 0)),
 CHECK (created_at >= 0 AND updated_at >= 0 AND ended_at >= 0
        AND created_by >= 0 AND updated_by >= 0 AND ended_by >= 0),
 CHECK (next_offset = 0 OR (file_key IS NOT NULL AND prefix_hash IS NOT NULL)),
 CHECK ((phase = 'ended' AND exit_proof IS NOT NULL AND ended_at IS NOT NULL)
     OR (phase <> 'ended' AND exit_proof IS NULL AND ended_at IS NULL))
);
CREATE INDEX tc_list ON terminal_conversations(workspace_id,owner_id,updated_at,id);
CREATE INDEX tc_host ON terminal_conversations(workspace_id,host_id,phase);
CREATE INDEX tc_agent ON terminal_conversations(workspace_id,agent_id,phase);
CREATE TABLE terminal_messages (
 conversation_id BIGINT NOT NULL, line_offset BIGINT NOT NULL CHECK (line_offset >= 0),
 block_no INTEGER NOT NULL CHECK (block_no BETWEEN 0 AND 127), source_uuid CHAR(36) NOT NULL,
 role VARCHAR(9) NOT NULL CHECK (role IN ('user','assistant')), body TEXT NOT NULL,
 created_at BIGINT NOT NULL CHECK (created_at >= 0),
 created_by BIGINT NOT NULL DEFAULT 0 CHECK (created_by >= 0),
 PRIMARY KEY (conversation_id,line_offset,block_no),
 UNIQUE (conversation_id,source_uuid,block_no),
 FOREIGN KEY (conversation_id) REFERENCES terminal_conversations(id) ON DELETE CASCADE
);
```

【假设】保护谓词 `phase <> 'deleted' AND (phase <> 'ended' OR record_state IN ('waiting','reading'))`。补读结清才可确认删除（【代码】私聊 S/conversations.rs:1497–1551）。同事务删镜像、置 deleted，按字段表清绑定、N、标题/cwd/指纹，清文件身份、摘要、链头、结束时间和证明，偏移及 ended_by 归零，记录置 complete、原因置 NULL。留请求键和审计；SQL 时钟到 start_deadline+24 h 才清墓碑，期间同键返回 410。CLI 文件保留；正文/cwd 同私聊，路径（cwd 除外）、画面、JSONL、按键、环境不入库或日志。

【假设】新迁移更新 lock，零回填，MySQL 查已建对象再续（【代码】S/migration.rs:93–119）。回退先关入口、证实退出、清占用；保留数据时原生入口仍须经带守卫的路径，否则停用相关入口，验证遗留原生文件不绕行。停写、两表空且无占用才 Down，依次 `DROP TABLE terminal_messages;`、`DROP TABLE terminal_conversations;`。新增迁移独立审。

## 3. 旧入口、启动与监管

【代码 → 假设】G = 旧表查找，终端 ID 404；L = 旧集合无终端。省略工作区及会话前缀。

|现有入口|P1 处理|
|---|---|
|S/conversations.rs:65–139，`/inbox`、`/conversations` GET/POST、详情 GET/PATCH/DELETE、`/earlier`、`/message-search`、`/appearance`、`/host-releases`、`/events[/{sequence}]`、`/live`、`/changes`、`/runs`、`/approval-mode`、`/turns`、`/cancellations`、`/turns/{turn}/{question-answers,cancellations,steers,decisions,decision-resolutions}`|旧集合 L（新版见 §2）；旧 POST 拒绝 kind=terminal；详情/动作 G|
|S/conversations/{queue.rs:27–35,actions.rs:6–10,groups.rs:8–14,interactions.rs:102–116,room_agents.rs:7–20,files.rs:12–22}|queue GET/POST、order/merge/resume、/{q} 编辑/删除、editing/steer，卡片决策、messages/read/saved/members、agents/删除取消、files 及文件令牌均 G；participants L|
|S/conversations/{external.rs:10–30,shared.rs:8–33,relay.rs:14–28,introductions.rs:8–12,reminders.rs:5–9,threads.rs:12–17}|外部 Agent/credentials/rooms events、共享频道及消息/read/文件、relay/continue、reassignments、introduction-retries、reminders、resource-conversations 的详情和动作 G，集合 L|
|S/conversations/worktrees.rs:23–59,951–1033|会话 worktrees、操作查询、diff/orphan-evidence、retry/commit/recycle/restore/delete 均 G。全局 probe/create 仍属旧类；实际建树/清理与本机 cwd 占用串行，比较真实路径及祖先，重叠拒绝|
|S/conversations/imports.rs:59–104,156–193,222–263；R/agent/native_sessions.rs:29–104,207–224；R/agent/mod.rs:212–213,918,954,973|部署内共用主库 N 检查。枚举批量过滤；正文读前、导入提交前、实际 `--resume` 起进程前复查；结论不可信即拒绝。创建保留 N，删除释放。覆盖跨安装；不同部署共用账号超范围|
|S/collaboration/{agent.rs:41,128,305,362,api.rs:163,files/sources.rs:192,288,452,overview.rs:319,reviews/rounds.rs:152,worklog.rs:389}；S/conversations/{run.rs:126,review_delivery.rs:502}|工作项 execute/join、工具写工作项/评审、概览、文件、工时、投递只认旧房间；集合 L，指定 ID G|
|S/conversations/{run.rs:394–415,queue.rs:1348–1461,relay.rs:596,751,reminders.rs:191–209,threads.rs:221,admission.rs:435,488,701,worktrees/worker.rs:793–874}|派发、排队扫尾、旧 turn 恢复、relay 汇总/停滞、提醒/线程、工作树修复和旧重连全部无终端候选|
|S/agents.rs:562–627；S/hosts/mod.rs:789,906–1086；S/hosts/runner/{enrollment.rs:126,416,updates/jobs.rs:62,162}；R/runtime.rs:166–175,328–365|Agent 更新/删除、Host 改绑/删除/批删、解绑/重注册、Runner 更新入口，在同工作区锁查 §2 占用；更新派工先占已有安装升级预约，再离开事务，创建复查预约。Runner 最终升级与本机创建串行，正常停机先主动收尾并存证，未知拒绝更新|

【假设】复用【代码】S/variables.rs:94–96、S/accounts/workspace_admin.rs:27–42。创建事务在工作区锁内重验登录、权限、Agent/主机及规范 cwd，写意图、N、指纹和 SQL 执行时刻（S/db.rs:14–25）+30 s 截止。首次 UUIDv7 时间只接受过去 30 s 至未来 5 s，墓碑清除后旧键仍过期。原 POST 或同登录同键同参可推进，异参 409、越权不泄露。后台只 Attach/Stop/补读。

【假设】Runner 每会话一条执行通道，独占预约、Start、Stop 裁决。Server 只记录请求/证据并回报权限、安装、fence 和 SQL 截止事实；不消费准入或推断未建。Runner 单次询问，自单调钟发起 <500 ms 且 SQL 剩余 ≥500 ms 才受理。同一通道内持久预约、消费答复、最后判定及 CreateProcessW 不让 Stop 插入（调用点【代码】E/winjob.py:63–87）。Stop 先裁决即落墓碑拒 Start；Start 先裁决则 Stop 终止该代，重复答复只查原结果。到期先 Attach；活则保留，无实例由 Runner 封启动并证实 never_started，失联 unknown。人工确认前也须在该通道封启动。

【假设】只直接运行`%USERPROFILE%\.local\bin\claude.exe`，Windows 当前登录，规范 cwd。`lpEnvironment=NULL` 继承 Runner 实际环境（含 CLAUDE_CONFIG_DIR 或默认 ~/.claude），无 HOME/上游/凭据注入；身份、CLI、上游、生效配置须与白名单组合一致。

```text
claude.exe [--model <智能体配置的模型>] --permission-mode default --session-id <N> --settings <仅含 SessionStart 钩子的 JSON>
```

【实测 2026-12-27】上述参数（haiku，用户自己的设置、插件与全部工具）启动 6 次：钩子均在本 Job 内（3.6–5.4 s），记录归属与正文一致，强制结束后 Job 归零；Ctrl+C 正常退出 1 次，退出码 0。E/probe-product.py。原稿照搬探针参数（固定 haiku、`--tools ""`、`--setting-sources ""`）会得到没有工具的 CLI，已改。用户设置与终端里手动运行时相同；其中若把默认权限放宽，以命令行的 default 为准。

【假设】空串是实际 argv；JSON 仅 `hooks.SessionStart=[{hooks:[{type:"command",command:<固定 Runner hook 及本次标识>,timeout:18}]}]`。Agent 仅许可显式 haiku、OnRequest→default；类型、主机、目录、版本只作绑定/准入。其他模式、别名、API Agent、覆盖参数拒绝。本人处理信任，生效权限须复验。探针另有 hook（【代码】E/probe.py:104–113,138–159、winjob.py:82–84）；不走结构化改环境路径（R/agent/provision.rs:24–46、R/agent/mod.rs:311–337）。

【假设】安装根单 Runner 持锁，按 deployment/install/id/g 在连接外持有 PTY。版本化本地记录原子落盘并复读：预约（N、绑定、boot、指纹）→创建→绑定→停意→证据；PID 仅诊断。boot 用 Windows 自己的开机计数（注册表 BootId）；NtQuerySystemInformation 90 号返回的是启动项编号，实测 2025-07 起未变，不可用；开机时刻会随校时变动，也不可用。规范 cwd 与工作树操作共锁。复用排空【代码】R/session.rs:1131–1226，R/process_job.rs:18–38 的迟加入不可用。

【假设】创建同时传 JOB_LIST/PSEUDOCONSOLE 与三个空标准句柄，禁脱离、kill-on-close、句柄不继承。结束/撤权/正常停机先禁写再 TerminateJobObject，持句柄查根已退和 ActiveProcesses=0，排空、存证后报告；CLI 自退也清理后代。同 boot 崩溃且无存证为 unknown，占用至同安装同主机 boot 已换，或本人具停止权及 hosts.update 人工核对后确认（活体证据拒绝，标人工、审计）。EOF、PID、超时、关末句柄不作证明。

【假设】按代、前态、fence 提交。starting→running/unknown/stopping/ended，running→unknown/stopping/ended，unknown→running（无停意）/stopping/ended，stopping→ended，ended 仅可删。停意失联保持 stopping，重连先停。

|请求|attached|proven_absent|unknown|
|---|---|---|---|
|Start|创建成功或返回同代实例，无订阅|明确未创建且结束/已有墓碑|准入或创建未决；先独立 Attach 查，禁止另起|
|Attach|只订阅现有代|完整名册未预约或有终局证明|缺盘点/证据、错代、失联，无启动副作用|
|Stop|捉住确切同代，在终止中|持句柄 Job 空的证据，或先落禁止启动墓碑再证实从未创建|终止未证实，持久重试同代；迟到 Stop 不能作用于别代|

## 4. 记录

【假设】SessionStart 一次性握手取 OS 调用进程句柄，验同 Job、N、规范 cwd、账号及真实根内唯一记录路径。启动前 N 不存在；未建档可处理登录。换卷/文件 ID、截短或改前缀停读。通知加 250 ms 补扫。

【实测】21 份真实记录：坏行、外来 sessionId、未知父行、重复 UUID 均为 0；14 份中途进入起始目录的子目录；61 次压缩各产生新链根；7 份有回退改写造成的分叉；超过 1 MiB 的行 23 条，最大 1.6 MiB，都不含可见正文。所以“父行必须是链头”“目录必须一致”“64 KiB/行”都会误停。

【假设】每完整 LF 行核 UTF-8/JSON 与 sessionId=N；有 UUID 的行，parentUuid 为空或为已见过的 UUID，且自身未见过；首个用户行的 cwd 须为绑定目录，之后不核。按文件顺序显示 user/assistant 可见文本，含压缩与回退之前的内容；旁链、元信息、摘要、工具、推理和队列只推进字节，保留合法 `<` 文本与同文两次。未知 type 只推进字节；外来 sessionId、未知父行、重复 UUID、坏行停止。禁止猜值。

【假设】≤8 MiB/行、128 块/行、32 KiB/块（更长的正文分块）、256 MiB/文件，超限停在行首并说明；无正文的长行不入库。重连重验已提交前缀，重建全部 UUID（含无正文节点、元数据及旁链）；新偏移重号停读（【代码】旧探针 E/probe.py:67–91）。Line/Fault/Seal 按 fence、代及 `(file_key,offset,prefix_hash)` CAS。逐行事务提交正文、链头及新游标后 ACK；重传返当前游标。Fault 只在当前游标提示，不改终局，重连重报。Exit 先到也保留占用。Runner 验尾后 Seal，最终游标匹配且进程结束才结清。确证无档为空 complete；半行、超限或坏行以安全游标 blocked。重启或人工确认后仍补读可证尾部；档案无法验证时据实 Seal 为 blocked。分页严格大于 `(line_offset,block_no)`，每页 1–100 块。

## 5. 线协议、写权和撤权

【代码】P/lib.rs:64–119,129–138,244–284 为注册与帧，S/hosts/runner/transport/mod.rs:165–204、S/cluster.rs:435–489,591,1459 为归属/中继。授权 S/accounts/workspace.rs:1042–1083，Origin S/main.rs:775–783；参照 Orca 比较 §3 #1–4/#7–8。

【假设】工作区 `/terminal-conversations` POST，`/capability` GET，`/{id}` GET/DELETE，子路由 messages GET、stream WS、stops/exit-confirmations POST。旧节点能力接口 404。新建须全体存活 Server 与目标 Runner 宣告 terminal_v1，并确认能访问记录根的旧 Runner 路径已退场；未知关闭。复用实例心跳（【代码】S/accounts/platform.rs:1072–1084）。WS 验 cookie/同源 Origin；Stop 带 g 和确认，202 仅受理。任一节点可桥接，握手验安装/版本/fence，提交锁当前 fence 再验代/前态，换链废旧订阅与写权。

【假设】Runner 帧绑定 install/id/g/fence/request_id；页面帧绑定连接与 g。丢包处理如下。

|帧|接收、重试与 ACK|
|---|---|
|S→R Start/Attach/Stop；R→S 三态/Exit/盘点|Start 丢答先 Attach；同键 POST 按 §3 复核。Stop 先持久化再重试，Exit 墓碑重报至 CAS 确认，盘点缺项是 unknown|
|R→S Bound/RecordLine/RecordFault/RecordSeal；S→R RecordACK|同身份幂等，异身份停读；丢 ACK 从主库补扫，故障/收尾重报。Fault 只提示，Seal 前保持补读占用|
|页→S Subscribe(after)/Ack；R→S→页 Snapshot/Gap/Output/Resize|同代输出/实际 resize 共用单调 seq；页面应用后才 ACK，中继收包不是应用。旧订阅丢弃，缺段重附；环外发 gap + 同序快照再续，慢端单独断开|
|页→S→R Acquire/Renew/Release/Revoke、Input/Resize；反向 WriterState/InputResult|写权结果丢失先查；输入无复发。重复序号只返既有或 unknown；缺号/半写废 epoch、丢后续，页面提示查看并显式取新 epoch。丢连接/换节点相同|
|S→页 State/HistoryChanged/Revoked|失联重验后重订；详情和分页按游标重拉，HistoryChanged 只唤醒，撤权/过期清页面缓存|

【假设】VT 快照含尺寸、主备屏、光标、模式。环 2 MiB/4096 帧，快照 ≤2 MiB，以 ≤64 KiB 分片在 256 KiB 订阅预算内反压发送。快照固定同一 seq；页面收齐并应用才 ACK 水位并追下一帧；水位已脱环则发新快照。仅内存。跨帧 DSR/DA 仅由 Runner 向活代答一次；重放/查看端零答。初始 120×30，可调 20–300 列、5–120 行。

【假设】本人、工作区和绑定须匹配。读 conversations.read + hosts.terminal，创建加 conversations.create，启动/写/停加 conversations.run、ai-agents.read/use，删加 conversations.update（与普通会话相同；原稿的 conversations.delete 在系统中不存在，会使任何人都不能删除）。拒委托/令牌/访客。输出复用【代码】S/conversations/runs.rs:455–459,540–565,638–650：700 ms 后重查，从检查发起算 900 ms 硬截止，编码和等待后最后验，过期丢帧断流；HTTP 列表和正文同理。

【假设】Runner 单连接 epoch，追平才取；租约 3 s，页面每 1 s 续，超时或释放且在途结清才换端。每块交 PTY 前验安装/fence/连接/epoch/序号及主库登录/权限，绑定 Runner 单次挑战，自发起 <900 ms。UTF-8 块候选 ≤60 B，按键单独，单笔 ≤4 KiB，队列 ≤16 KiB/32 笔，超额整笔拒绝。本人 Enter 可用，无补键。已交块不可召回；单块在途，简单时才接 Windows 取消。applied 仅指 I/O 完成。

【假设】即使无人附着，活动会话每 ≤700 ms 触发创建登录及权限复查。确知撤权/退登即断流、废 epoch、清未交块，系统记录并执行持久 Stop，不依赖已失效登录；仍验安装/代/fence，重连先停。本人 Stop 仍验 §5 权限。断线/DB 超时只封读写。元数据审计（【代码】S/hosts/mod.rs:1430–1492）记人/会话/主机/代/动作结果，启停/人工确认同事务；附着披露回放可见秘密。

### 5.1 通道与归属编号（2026-12-27 补定）

第 9 包实施时发现原稿缺三处契约，定为：

- **fence**：`hosts.terminal_fence BIGINT NOT NULL DEFAULT 0`，随本期未发布的迁移一起加。Server 每次打开 Runner 终端通道，在工作区锁内验归属租约后加一，取得的数即本通道 fence；之后每次提交在同一事务验它仍等于该列。随机租约串照旧，只证明归属；不用雪花号或时钟，节点时钟倒退也不会重号。Runner 拒绝小于已见最大值的 fence。
- **单节点**：未配置集群时没有归属租约，以本机注册表中的当前连接代替租约检查，fence 照验。能力判断同样支持单节点；不得因没有集群而永远关闭。
- **通道**：每条 Runner 控制连接一条 `TerminalConversation` 会话，承载该主机全部终端会话。首帧由 Server 发 `Open{fence, installation}`，Runner 验安装后答 `Opened{native_gate}`；没有答复视为不支持。换链或归属变化即关闭，新通道先盘点再动作。
- **通道级帧**（不带会话身份，带单次 request_id）：R→S `NativeClaims{ids≤200}`，S→R `NativeClaimed{ids}`；S→R `Prepare{cwd}`，R→S `Prepared{cwd, cli_version}` 或 `Refused{reason}`。创建接口先 Prepare 取得规范目录，再进入创建事务；事务内不等 Runner。
- **封启动**：S→R `Seal`（带会话身份）由该会话执行通道裁决。未预约或只预约未创建：先落禁止启动墓碑，答 `Sealed{alive:false}`；有活体证据答 `Sealed{alive:true}`，人工确认被拒绝；证据不足但本机找不到该 Job 时答 `alive:false`，并同样落墓碑。人工确认只在本次 `Sealed{alive:false}` 后、同一 fence 内写入。
- **冲突不等于撤权**：权限复查只有 401、403、404 及登录失效算“确知撤权”；409、超时、数据库错误为 unknown，只封读写。

## 6. 实施包

【假设】每包约一小时。1–2 写模块声明及共享契约，空壳可编译且默认拒绝；一次移交空壳，随后各文件仅由表中归属包实现。

|包与前置|文件与验收|
|---|---|
|1 · 无|S/{main,terminal_conversations,entities,migration}.rs、S/migration/terminal_conversations.rs、migration.lock。声明 Server 模块、存储契约；三库约束/Down|
|2 · 1|P/{lib,terminal_conversation}.rs、R/{session,agent/mod,session/terminal}.rs、S/hosts/runner/transport/mod.rs。声明 Runner/中继模块，帧与准入/原生检查接口，含真实 --resume 前检查|
|3 · 2|R/session/terminal/{windows,journal}.rs。创建时 Job、原子落盘、boot/崩溃证据|
|4 · 3|R/session/terminal/owner.rs、R/runtime.rs。准入/Stop 竞态、重连、停机及升级|
|5 · 4|R/session/terminal/{input,output}.rs。单写、限额、VT 查询及快照|
|6 · 3|R/agent/{terminal_hook,terminal_record}.rs。精确参数、绑定、半行及逐行归属|
|7 · 2,6|S/conversations/{imports,admission,worktrees}.rs、R/agent/{native_sessions,terminal_native_gate,worktree/journal}.rs。部署 N 检查，枚举、读、导入、续接、清理竞态|
|8 · 1,7|S/terminal_conversations/store.rs、S/agents.rs、S/hosts/{mod.rs,runner/enrollment.rs,runner/updates/jobs.rs}。锁、过期、停机、守卫与删除|
|9a–9c · 5,7,8|S/terminal_conversations/{api,stream}.rs、S/conversations/runs.rs、S/cluster.rs、S/hosts/runner/transport/{control,terminal_conversation}.rs。能力屏障、fence、900 ms|
|10 · 9|S/conversations.rs、S/terminal_conversations/list.rs、W/conversations/{TerminalConversation,TerminalView,TerminalHistory}.tsx、src/app/{App.tsx,pages/ConversationsWorkspace.tsx}、src/shared/i18n/locales/conversations.json。列表、直链、双视图、三语|
|11 · 4–10|无独占文件；集成验收，默认关；workspace check/test、typecheck/build。入口【代码】R/main.rs:8,16、S/main.rs:5|
|12 · 11|e2e/terminal-conversation/，`npm run e2e -- terminal-conversation`。确保只拦 find、删后能重播、分页跳尾块三种错误实现均失败|

## 7. 放行与页面评审

正式二进制默认关闭。验收通过后，在每个共享同一数据库的 Server 进程启动时设置 `FERRY_TERMINAL_CONVERSATIONS=true` 或加 `--terminal-conversations`，并使用原数据目录有序重启。名册中的每个新鲜 worker 都须明确上报支持，混入旧版本或关闭开关的 worker 时停止接入。Windows x64 Claude Runner 前台同样用 `--terminal-conversations` 启动。Windows 服务用原服务名、服务范围、Server 地址和状态目录重新执行 `ferry-runner service install` 并加 `--terminal-conversations`，安装配置会保留该值，服务重启及更新后继续生效。验收环境启用现有 `terminal-conversation-test` 构建特性仍可注入故障，发布二进制禁止该特性。

关闭 Server 开关前先结束终端会话并核对退出证明。曾启用的 Runner 通过安装标记持续保护 Claude 原生会话，关闭开关后的原生会话查找在缺少受信查询通道时失败关闭。保留其状态目录和数据库中的原生会话声明，回滚到不懂该声明的版本须另行完成兼容验收。

【假设】以下为开关前集成清单，区别于 §1 三项开工前实测。每组合每分支 ≥20 次；额定 2 会话 × 2 查看者，p99 输出/输入 ≤250 ms、镜像/附着 ≤1 s。

|验收|步骤与判定|
|---|---|
|生命周期/退出|双节点、丢回执、旧 fence、过期无重试、删后重播；暂停在最后检查与创建间，同时投 Stop。切 10 次、关页 5 分钟、Server 重启同根同 N。强杀/断电/嵌套/脱离；持句柄证退残留 0，未知不解锁。|
|归属与权限|跨安装真实读/导入、排队后迟到的 --resume、旧端退场与回退。外来行、无正文重复、缺字段、替换/分叉、半行/超长、跨页尾块、末 ACK 丢失、Exit 先到、旧 Fault；合法记录零串漏重乱。跨用户/空间、令牌、Origin、慢 HTTP/PTY、无人附着时退登/撤权。|
|输入显示|双页查询一次，重放/退出零次；快照 >256 KiB 且 ≤2 MiB、IME、备屏、快慢端、缺号/半写、换权、超限。非本人操作引发的误提交/批准及自动重发均 0。|
|页面与状态|Desktop ≥1200 常驻栏/可见焦点；Pad 768–1199 抽屉/换行/44 px 触控；Phone 320–767 单列抽屉。切换、取权、结束可达；局部滚动/安全区/键盘/旋转。1440/900/390/320 截图，Figma 暂缺。|

【假设】复用组件。Agent→主机→cwd，换前项清后项，创建后只读。加载、空态、占用、未知、停读及结束走 zh-CN/en-US/ms-MY，长文换行，缺译待补。无时区表单、金额、门店。§2–5 为评审规则，§7 为验收；无额外待决。

## 8. P2 · 聊天侧发送（2026-12-28 定稿草案，待实测与评审）

目标：聊天与终端两边都能输入；第 7 节实测与本节全部通过后才对用户开放。替代父稿 §5.2–5.4 中“识别屏幕判断能否发送”的做法。与父稿 §13 冲突时以本节为准：规则 1、2、4 保留（确认文字在输入框内才写回车；从不单独写回车；草稿、菜单、不明时不发），规则 3 的 PreToolUse 钩子锁取消，钩子一律不阻塞，写入期间出现审批按第 6 点处理。

**依据改变**：终端按键全部经过 Runner，因此“是否有未提交的字”由 Runner 记账，不靠看屏幕；“是否空闲”由 Claude 自己的钩子给出，不靠猜。

1. **钩子**：启动参数的 `--settings` 在 SessionStart 之外增加 `UserPromptSubmit`、`Stop`、`PermissionRequest`、`Notification`、`PreToolUse`、`PostToolUse`、`SessionEnd`，同一固定子命令，只上报事件名、会话编号、提示词的摘要（SHA-256）与类型，不上报正文；沿用命名管道与同 Job 验证。钩子失败或超时不影响 CLI。钩子是否存在按 CLI 版本实测，缺任何一个则只读。
2. **状态**（每代一份，仅内存；Runner 重启后为“未知”）：`idle`＝已绑定，最近一次为 SessionStart 或 Stop，其后无 UserPromptSubmit、PreToolUse、未了结的 PermissionRequest；或其后记录出现“被用户中断”行；`draft`＝上次提交或清空之后有过可见字符、粘贴或历史翻找键；Ctrl+C、Ctrl+U、Esc 不当作清空证明，仍算 `draft`。终端里提交后随 UserPromptSubmit 归零。
3. **可发条件**：无未了结的 PermissionRequest、无 `draft`、写权空闲或属本人、画面主屏、无待确认的上一笔，且状态为 `idle`。`busy` 见第 6 点；`unknown` 不写。不能发时说明原因：等你确认、终端里有未发的字、状态未知。
4. **写入**：取临时写权→再核状态→**逐段键入**（每段 ≤48 字节、按完整字符切，段间约 12 ms；换行发 LF 即 Ctrl+J；去除其他控制字符；≤16 KiB）→在 **vt100 当前画面**（不是累计输出）确认：光标紧跟在末行末 14 个可见字符之后（不足 14 个则全部），且光标所在行属于带 `❯` 的输入区、其下没有补全菜单的选中行→写回车。末尾为 `@词` 时先补一个空格关闭补全，并以补后的文字比对。确认不到就不写回车，标 `draft` 并让用户去终端看。任何情况不单独补回车。**不用括号粘贴**：超过约 3 行或较长时 Claude 会把内容包进 `<pasted_content>`，模型当作外部资料而不是本人的话。
   首字符：`/` 一律拒绝并说明“命令请到终端输入”（加空格、加换行都仍被当作命令）；`!` 会直接执行系统命令，前面补一个空格再发，并在确认时按补后的文字比对；`#`、`@` 按普通文字。
5. **确认**：同一代内 UserPromptSubmit 的摘要与所发一致即“已送达”；3 秒内没有则“未确认”，只等记录补证，不重发；记录中出现同文新用户行也算送达。未确认期间不接受下一笔。
6. **忙时**：不写终端。消息以“等它说完再发”的气泡留在页面（本会话、本代、本标签页，可取消、可改），转为 `idle` 后按顺序逐条发出；页面关闭即不发，重开后回到输入框。理由：空闲时没有工具在运行，不会弹出审批，回车不可能落在审批菜单上；忙时直接入队虽经 P0 实测未误批准，但只有 6 次，且依赖画面与钩子的先后。后台任务结束可能使 Claude 自行开始新一轮，因此写入途中收到任何非 `idle` 事件即停止、不写回车、标 `draft`。
7. **等待卡**：PermissionRequest 与 Notification 只显示“终端里在等你确认”，按钮切到终端并取写权；聊天不代答。符合“必须能自己输入”：终端本身即自由输入。
8. **不变**：一次一个写者、fence、900 ms 权限复查、正文以原生记录为准；聊天显示的“已发送”气泡在记录行到达后由其替换，不重复。

同账号、同 Job 的进程可以仿冒钩子，因为它已经可以直接向控制台输入。

**已实测（2026-12-28，Claude 2.1.358，haiku，ConPTY，各 1 次）**：UserPromptSubmit 在回车后 91–147 ms 到达，摘要与逐段键入的原文完全一致（多行、中文、表情、2023 字符）；每轮以 Stop 结束；审批依次出现 PreToolUse、PermissionRequest、Notification(permission_prompt)；**审批时按 Esc 之后没有任何钩子**，但记录立即出现“[Request interrupted by user …]”用户行，因此 `idle` 还须接受这一行；逐段键入以 `!` 开头会执行命令，粘贴时不会。探针：E/chat-send*.py。

**开放前实测（每项 ≥20 次，真实 Claude）**：空闲单行、多行、中文、表情、以 `/`、`!`、`#`、`@` 开头及以 `@路径` 结尾（补全菜单打开时回车不得误选）；按普通文字送达或明确拒绝；忙时等待、空闲后按序发出；终端已有草稿；审批弹出的同一瞬间发送；粘贴确认失败；断线、换节点、Runner 重启各发生在粘贴后、回车后、确认前。判定：误批准 0，重复 0，丢失而不提示 0，与草稿粘连 0。
