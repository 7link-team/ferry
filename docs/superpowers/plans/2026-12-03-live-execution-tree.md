# 会话执行过程实时显示 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 会话中 Agent 的执行过程按时间实时显示，挂在根消息下成树（Agent 轮次 / 中继 / CLI 子代理），底部进行中状态条 + Thread 面板可切换节点并插话/排队/停止，含步骤输出与手机 App 适配。

**Architecture:** runner 把 CLI 流中的子代理归属、工具结果与耗时以追加字段写入现有 `agent::Event`；服务端存储事件（输出截断+预览）、计算节点树并通过单一 `/live` 接口按需加快拉取；前端用纯函数把节点+事件构造成树和时间线，三个视图（摘要块、状态条、Thread 面板）共用。

**Tech Stack:** Rust（ferry-protocol / ferry-runner / ferry-server，sea-orm 迁移），React + TypeScript + vitest，Playwright 浏览器验收，Tauri 移动壳（加载同一 Web UI）。

**Spec:** `docs/superpowers/specs/2026-12-03-live-execution-tree-design.md`

## Global Constraints

- 协议只追加字段（`#[serde(default, skip_serializing_if = "Option::is_none")]`）；不改 `agent::Request`（`deny_unknown_fields`）。
- `Input::Steer` 只发给 `Hello.supports_agent_steer == true` 的 runner。
- 步骤输出存储上限：`output.text` 16 KiB（开头 8 KiB + 结尾 8 KiB，中间省略标记），`diff` 16 KiB；列表事件内只带预览（前 10 行且 ≤1 KiB）。
- 刷新：有运行中/等待中节点 0.5s，空闲 3s，页面隐藏停止；单页面每秒请求 ≤4。
- 停止/审批/插话权限 = 轮次 owner + `conversations.run`；不改现有权限规则。
- 新文案全部走 i18n，6 个语言：zh-CN/zh-TW/en-US/ms-MY/ja-JP/ko-KR（`src/shared/i18n/locales/conversations.json`；服务端错误键在 `crates/server/src/i18n/conversations-*.json`）。
- 响应式三档：Desktop ≥1200、Pad 768–1199、Phone 320–767；触控 ≥44px；页面无横向滚动。
- 迁移带 up/down；新表时间列配 `xx_by BIGINT NOT NULL DEFAULT 0`。
- 遵守 AGENTS.md：先读后改、复用现有组件、不扩范围；提交用 LF；提交信息结尾带 `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`。

## Review Focus

1. **长时间运行、步骤上千的轮次**：时间线仍流畅——Thread 面板对单节点超过 200 步时只渲染最近 200 步 + “显示更早的步骤”。测试放 Task 11。
2. **App 切后台 10 分钟后回来**：立即刷新一次、继续 0.5s 节奏、无白屏、未插话的草稿保留。测试放 Task 14。
3. **两个 Agent 同时运行、用户在上方阅读旧消息**：视口不移动。测试放 Task 12。
4. **插话发出瞬间轮次结束**：插话转成排队消息并在时间线标“已改为排队”，不丢。测试放 Task 8。
5. **工具输出含超长单行/二进制乱码/ANSI 颜色码**：截断按 UTF-8 边界，ANSI 码剥离，不撑破布局。测试放 Task 3（截断）与 Task 11（布局）。

---

### Task 1: Spike —— 采集真实 CLI 流并记录结论

**Files:**
- Create: `crates/runner/src/agent/fixtures/claude-subagent.jsonl`、`claude-tool-result.jsonl`、`codex-command-output.jsonl`、`codex-file-change.jsonl`（真实输出脱敏）
- Modify: `docs/superpowers/specs/2026-12-03-live-execution-tree-design.md` §7

- [ ] **Step 1:** 在本机用当前版本 Claude Code 以 runner 相同参数（`crates/runner/src/agent/mod.rs` `command_with` 中 Claude 分支）运行一个会触发 Task 子代理和 Bash 的提示，保存 stdout stream-json；确认 `parent_tool_use_id`、`tool_result`（`is_error`、content 结构）字段。
- [ ] **Step 2:** 同一进程运行中向 stdin 再写一条 `{"type":"user",...}`，记录是否被当前轮次接收（插话可行性）。
- [ ] **Step 3:** Codex：用 `codex app-server` 跑命令与改文件，保存 `item/completed`（`commandExecution.aggregatedOutput`/`exitCode`、`fileChange.changes`）；查 app-server 方法列表是否有 turn steer，记录方法名与参数；记录是否存在子代理事件。
- [ ] **Step 4:** ACP（任选一个已安装引擎）记录 `tool_call_update.content` 结构。
- [ ] **Step 5:** 把结论写入 spec §7（每个 CLI：子代理字段、输出字段、插话方法或“不支持”）。若 Claude 或 Codex 的插话不可行，`steer=false` 并在交付说明中回报用户。
- [ ] **Step 6:** Commit `chore: capture CLI stream fixtures for live execution tree`

### Task 2: 协议追加字段

**Files:**
- Modify: `crates/protocol/src/agent.rs`（`Event`、`Input`、新 `ToolOutput`）、`crates/protocol/src/lib.rs`（`Hello`）

**Interfaces — Produces:**
- `Event::Tool { item_id, name, state, input, parent_item_id: Option<String>, output: Option<ToolOutput>, duration_ms: Option<u64> }`
- `Event::Text { item_id, text, replace, parent_item_id: Option<String> }`
- `pub struct ToolOutput { pub text: String, pub truncated: bool, pub exit_code: Option<i32>, pub diff: Option<String> }`
- `Input::Steer { text: String }`
- `Hello.supports_agent_tree: bool`、`Hello.supports_agent_steer: bool`（`#[serde(default)]`）

- [ ] **Step 1: 失败测试** `tool_and_text_extensions_are_optional_and_round_trip`：旧 JSON `{"type":"tool","item_id":"t","name":"Read","state":"running"}` 解析后三新字段为 None 且序列化回原样；带 `parent_item_id:"p"`, `output:{text:"ok",truncated:false,exit_code:0}`, `duration_ms:12` 的 JSON 往返相等。另 `hello_without_tree_flags_defaults_false`。
- [ ] **Step 2:** `cargo test -p ferry-protocol` → FAIL（字段不存在）。
- [ ] **Step 3:** 实现字段；修正所有构造 `Event::Tool`/`Event::Text` 的位置（`cargo build --workspace` 报错处补 `..: None`）。
- [ ] **Step 4:** `cargo test -p ferry-protocol` PASS；`cargo build --workspace` 通过。
- [ ] **Step 5:** Commit `feat(protocol): tool output, parent item and steer`

### Task 3: runner —— Claude 映射（子代理、工具结果、耗时、插话）

**Files:**
- Modify: `crates/runner/src/agent/protocol.rs`（Claude 分支，约 440–480 行）、`crates/runner/src/agent/mod.rs`（Input 处理）
- Create: `crates/runner/src/agent/output.rs`
- Test: `crates/runner/src/agent/tests.rs`

**Interfaces — Produces:**
- `pub(crate) fn clip_output(raw: &str) -> (String, bool)`：剥离 ANSI 转义；>16 KiB 时取开头 8 KiB + `\n…[省略 N 字节]…\n` + 结尾 8 KiB，按 UTF-8 字符边界切；返回 (文本, truncated)。
- runner `Hello` 设 `supports_agent_tree: true`；`supports_agent_steer` 按 Task 1 结论。

- [ ] **Step 1: 失败测试**
  - `claude_subagent_events_carry_parent_item_id`：用 `fixtures/claude-subagent.jsonl` 喂 Protocol，断言子代理内的 Tool/Text 事件 `parent_item_id == Some(<Task 工具的 id>)`，主线程事件为 None。
  - `claude_tool_result_completes_tool_with_output`：fixture 中 Bash 的 tool_result → 同 item_id 的 `Tool{state:"completed", output: Some(text 含 fixture 输出)}`，`is_error:true` → `state:"failed"`；`duration_ms` 为 Some。
  - `clip_output_keeps_head_and_tail_on_char_boundaries`：输入 40 KiB 含多字节中文与 `\x1b[31m`，结果 ≤16 KiB+标记长度、无 ANSI、`truncated==true`、为合法 UTF-8、以原文前缀开头并以原文后缀结尾。
  - （若可插话）`claude_steer_writes_user_message_to_stdin`：发 `Input::Steer{text:"stop and use pnpm"}` → `step.writes` 含 `{"type":"user","message":{"role":"user","content":"stop and use pnpm"},...}`。
- [ ] **Step 2:** `cargo test -p ferry-runner claude_` → FAIL。
- [ ] **Step 3:** 实现：在 Protocol 内记 `started: HashMap<item_id, Instant>` 求耗时；`user` 消息的 `tool_result` 生成完成事件；从消息顶层 `parent_tool_use_id` 取父 id。
- [ ] **Step 4:** `cargo test -p ferry-runner` 全部 PASS。
- [ ] **Step 5:** Commit `feat(runner): claude subagents, tool output and steer`

### Task 4: runner —— Codex / ACP / Pi 输出映射

**Files:**
- Modify: `crates/runner/src/agent/protocol.rs`（Codex `item/started|item/completed`，约 333–360 行；steer 方法）、`crates/runner/src/agent/protocol/acp.rs`（`tool_call_update`）、`crates/runner/src/agent/protocol/pi.rs`
- Test: `crates/runner/src/agent/tests.rs`

- [ ] **Step 1: 失败测试**
  - `codex_command_completion_carries_output_and_exit_code`（fixture codex-command-output）：`output.text` 含输出、`exit_code==Some(<fixture 值>)`、非 0 → `state:"failed"`。
  - `codex_file_change_carries_diff`：`output.diff` 为 Some 且含 fixture 中的文件路径。
  - `acp_tool_update_content_becomes_output`：`tool_call_update` 带 text content → `output.text`。
  - （若 Task 1 证实 Codex 可插话）`codex_steer_uses_turn_steer_method`：写出的请求 method 等于 Task 1 记录的方法名。
- [ ] **Step 2:** `cargo test -p ferry-runner codex_ acp_` → FAIL。
- [ ] **Step 3:** 实现映射，所有文本经 `clip_output`。不支持插话的协议收到 `Input::Steer` 返回错误 `"steer unsupported"`（服务端已按能力位拦截，此为兜底）。
- [ ] **Step 4:** `cargo test -p ferry-runner` PASS。
- [ ] **Step 5:** Commit `feat(runner): tool output for codex, acp and pi`

### Task 5: 服务端迁移与实体

**Files:**
- Create: `crates/server/src/migration/live_execution.rs`
- Modify: `crates/server/src/migration.rs`（注册在 `room_threads::Migration` 之后）、`crates/server/src/entities.rs`（`ai_chat_turns.caller_turn_id`，新 `ai_turn_steers`）、`crates/server/src/conversations/relay.rs`（写 `caller_turn_id = turn.id`；hold 恢复时保留）
- Test: `crates/server/src/migration.rs` 的 `schema_tests`；`crates/server/src/conversations/tests.rs`

- [ ] **Step 1: 失败测试**
  - `live_execution_migration_up_down`：up 后 `ai_chat_turns` 有 `caller_turn_id`（默认 0）且 `ai_turn_steers` 存在含 spec §5.7 全部列与索引 `idx_ai_turn_steers_turn_state`；down 后均移除。三种数据库方言按现有 schema_tests 方式。
  - `relay_records_caller_turn`：Agent A 轮次中继给 B → B 的 `ai_chat_turns.caller_turn_id == A.turn_id`；hold 后恢复，`hop==0` 且 `caller_turn_id` 不变。
- [ ] **Step 2:** `cargo test -p ferry-server live_execution_migration relay_records_caller_turn` → FAIL。
- [ ] **Step 3:** 实现（DDL 严格按 spec §5.1、§5.7）。
- [ ] **Step 4:** 测试 PASS。
- [ ] **Step 5:** Commit `feat(server): caller turn link and steer table`

### Task 6: 服务端事件存储（输出预览、子代理文字不进回复）

**Files:**
- Modify: `crates/server/src/conversations/run.rs`（`append`，约 499 行起）、`crates/server/src/conversations.rs`（`history` 返回预览；新路由 `GET /{workspace}/conversations/{id}/events/{sequence}`）
- Test: `crates/server/src/conversations/tests.rs`

**Interfaces — Produces:**
- `fn preview(output: &ToolOutput) -> ToolOutput`：text/diff 各取前 10 行且 ≤1 KiB，`truncated = 原 truncated || 被截`。
- `GET .../events/{sequence}` → 单个完整事件 `{ sequence, payload }`；不存在 404。

- [ ] **Step 1: 失败测试**
  - `subagent_text_does_not_join_reply`：append `Text{parent_item_id:Some("task1"),text:"inner"}` 与 `Text{parent_item_id:None,text:"outer"}` → 回复消息文本为 `"outer"`；两条事件均存储。
  - `event_list_carries_output_preview_and_detail_full`：存储 30 行输出 → `events?after=0` 中该事件 `output.text` 为前 10 行；`events/{sequence}` 返回完整 30 行。
  - `tool_output_input_is_still_redacted`：input 中 `api_key` 被 redact（回归）。
- [ ] **Step 2:** FAIL。
- [ ] **Step 3:** 实现。
- [ ] **Step 4:** `cargo test -p ferry-server conversations` PASS。
- [ ] **Step 5:** Commit `feat(server): store tool output with previews`

### Task 7: 服务端执行树与 `/live`、`/runs`

**Files:**
- Create: `crates/server/src/conversations/runs.rs`
- Modify: `crates/server/src/conversations.rs`（路由 `GET /{workspace}/conversations/{id}/live`、`GET /{workspace}/conversations/{id}/runs`）
- Test: `crates/server/src/conversations/runs_tests.rs`

**Interfaces — Produces（JSON 字段名即前端契约）:**
- `RunNode { id, kind: "turn"|"subagent", parent: Option<String>, root_message_id: Id, turn_id: Id, agent_name, state, current: Option<{tool, summary}>, waiting: Option<"approval"|"question">, steps: u32, started_at, updated_at, steer: bool }`
- `GET .../live?after=<seq>` → `{ nodes, revision, events, next, has_more }`：nodes = 运行中/等待中节点及其祖先；events 同 `history`（预览）。
- `GET .../runs?root=<messageId>` → 该根下全部节点；无 root 参数 → 共享列表信封按根倒序分页，默认 50 根。
- `fn revision(c, max_message_id, max_message_change, max_turn_updated) -> String` = 四者以 `:` 拼接。
- 节点 id：`turn:<id>` / `sub:<turnId>:<toolItemId>`；`summary` 规则：命令取 `command` 前 80 字符，文件类取 `path`/`file_path`，否则第一个字符串参数，再否则空。
- `steer` = 轮次运行中 && 主机 runner `supports_agent_steer` && 运行时在 Task 1 结论支持列表中。

- [ ] **Step 1: 失败测试**
  - `private_turn_root_is_user_message`
  - `relay_turn_parent_is_caller_turn_and_root_is_human_message`（A→B 中继：B.parent = `turn:A`，B.root = 人发的消息）
  - `legacy_relay_without_caller_is_own_root`（caller_turn_id=0）
  - `subagent_node_from_parent_item_id`（`sub:<turn>:task1`，parent=`turn:<turn>`，steps 计入子代理）
  - `live_returns_only_active_nodes_and_ancestors`
  - `revision_changes_on_new_message_edit_retract_and_turn_state`
  - `live_is_scoped_to_conversation_visibility`（非成员 404）
- [ ] **Step 2:** FAIL。
- [ ] **Step 3:** 实现（只读查询；`active` 节点集按 `ai_turns.state in (queued,running,stopping,held)` 或有未决 decision）。
- [ ] **Step 4:** PASS。
- [ ] **Step 5:** Commit `feat(server): run tree and live endpoint`

### Task 8: 服务端插话

**Files:**
- Create: `crates/server/src/conversations/steers.rs`
- Modify: `crates/server/src/conversations.rs`（路由 `POST /{workspace}/conversations/{id}/turns/{turn}/steers`）、`crates/server/src/conversations/run.rs`（派发循环中发送 pending 插话；轮次结束时转排队）、`crates/server/src/i18n/conversations-*.json`（`conversations.steerUnsupported`）
- Test: `crates/server/src/conversations/steers_tests.rs`

**Interfaces — Produces:** 202 `{ id, state: "pending" }`；409 `conversations.steerUnsupported`；`steer` 事件 payload `{type:"steer", steer_id, text, state:"delivered"|"queued"}`。

- [ ] **Step 1: 失败测试**
  - `steer_requires_turn_owner_and_running`（非 owner 404/403 与现有 cancel 一致；非运行中 409）
  - `steer_rejected_when_runner_lacks_capability`（409，不发送）
  - `pending_steer_is_delivered_as_input_and_evented`（fake host 收到 `Input::Steer`，状态 delivered，事件存在）
  - `steer_pending_when_turn_ends_becomes_queued_message`（Review Focus 4：轮次在送达前结束 → state=queued，生成一条排队轮次，事件 state:"queued"）
  - `steer_text_limits`（空或 >63 KiB → 400）
- [ ] **Step 2:** FAIL。
- [ ] **Step 3:** 实现（复用 decisions 的派发轮询路径与 `send` 的排队逻辑，不另写排队）。
- [ ] **Step 4:** `cargo test -p ferry-server` 全量 PASS。
- [ ] **Step 5:** Commit `feat(server): mid-turn steering with queue fallback`

### Task 9: 前端树与时间线纯函数

**Files:**
- Create: `src/features/conversations/run-tree.ts`、`run-tree.test.ts`

**Interfaces — Produces:**
- `type RunNode`（与 Task 7 JSON 一致）
- `buildForest(nodes: RunNode[]): Map<string /*root_message_id*/, TreeNode[]>`，`TreeNode = RunNode & { children: TreeNode[] }`
- `nodeTimeline(nodeId: string, events: ActivityEvent[]): TimelineEntry[]`，`TimelineEntry = { kind:"text", itemId, text } | { kind:"step", itemId, name, summary, state, durationMs?, output? } | { kind:"steer", text, state }`；按事件 sequence 排序；Text 按 item_id 合并增量；归属规则：`parent_item_id` 匹配子代理节点，否则归 `turn:<turn_id>`。
- `mergeReads(entries): TimelineEntry[]`：连续 Read/Glob/Grep 合并为 `{kind:"step", name:"read-group", summary:"<n>"}`（仅用于已结束轮次的消息流内显示）。
- `stepSummary(name, input): string`（规则同 Task 7）

- [ ] **Step 1: 失败测试**：森林父子与多根；子代理归属；文字增量合并与 replace；乱序事件按 sequence；mergeReads 仅合并连续读取；summary 截 80 字符。
- [ ] **Step 2:** `npx vitest run src/features/conversations/run-tree.test.ts` FAIL。
- [ ] **Step 3:** 实现。
- [ ] **Step 4:** PASS。
- [ ] **Step 5:** Commit `feat(web): run tree and timeline model`

### Task 10: 前端刷新循环改用 `/live`

**Files:**
- Modify: `src/features/conversations/Conversation.tsx`（约 415–480 行刷新 effect）
- Create: `src/features/conversations/use-live.ts`、`use-live.test.ts`

**Interfaces — Produces:** `useLive(endpoint): { nodes: RunNode[]; events: Event[]; revision: string; connection: string }`；内部：有 active 节点 500ms，否则 3000ms；`document.hidden` 停；`watchPageResume` 立即刷新；`revision` 变化时调用现有 `fetchConversation`；保留现有 401/403/404 处理与 `decisionRevision` 防旧响应逻辑。

- [ ] **Step 1: 失败测试**（fake timers + mock api）：有 active 节点时 1 秒内 `/live` 2 次、无时 3 秒 1 次；隐藏时 0 次；revision 不变不取详情、变化取 1 次；pageshow 后立即一次；1 秒内请求总数 ≤4。
- [ ] **Step 2:** FAIL。
- [ ] **Step 3:** 实现并把 Conversation.tsx 的旧循环替换为 `useLive`。
- [ ] **Step 4:** `npx vitest run src/features/conversations` 全部 PASS（现有测试同步更新 mock 路径）。
- [ ] **Step 5:** Commit `feat(web): adaptive live polling`

### Task 11: StepRow 与单聊时间线

**Files:**
- Create: `src/features/conversations/StepRow.tsx`、`NodeTimeline.tsx`、`NodeTimeline.test.tsx`
- Modify: `src/features/conversations/Conversation.tsx`（单聊回复处：用 NodeTimeline 替换“运行中小点 + 单块回复”的运行中显示；“执行详情”保留）、`src/shared/i18n/locales/conversations.json`

**Interfaces — Consumes:** `nodeTimeline`、`mergeReads`、现有 `PendingDecisionCard`/`QuestionCard`。**Produces:** `<NodeTimeline nodeId events decisions turn live owner onDecide onAnswer />`、`<StepRow entry />`（输出预览默认：桌面展开前 10 行，手机折叠；“展开全部”调用 `events/{sequence}`）。

- [ ] **Step 1: 失败测试**：文字与步骤按序交替；审批卡出现在对应 tool 之后；`state:"failed"` 显示失败样式与 exit code；输出含长单行时容器 `overflow-x:auto` 不撑宽（Review Focus 5）；超过 200 步只渲染最近 200 并有“显示更早的步骤”（Review Focus 1）；结束后连续读取合并为“读取 N 个文件”。
- [ ] **Step 2:** FAIL。
- [ ] **Step 3:** 实现；新文案 6 语言。
- [ ] **Step 4:** PASS。
- [ ] **Step 5:** Commit `feat(web): inline step timeline`

### Task 12: 摘要块、状态条与滚动规则

**Files:**
- Create: `src/features/conversations/RunTreeBlock.tsx`、`RunStatusBar.tsx`、对应 `.test.tsx`
- Modify: `src/features/conversations/Conversation.tsx`（根消息下插入 RunTreeBlock；输入框上方插入 RunStatusBar；自动滚动只在“位于底部且变化的是最后一条”时生效）、`src/features/conversations/MemberActivity.tsx`（移除与状态条重复的运行中展示）

**Interfaces — Produces:** `<RunTreeBlock roots={TreeNode[]} group={boolean} onOpen(nodeId) />`、`<RunStatusBar nodes={RunNode[]} compact={boolean} onOpen(nodeId) />`。

- [ ] **Step 1: 失败测试**：群聊 >3 节点显示前 3 + “还有 N 个”；结束后一行“执行完成 · N 个 Agent · M 步”；状态条等待审批/提问的节点排最前且醒目；无运行中节点不渲染状态条；compact 模式渲染“N 个进行中”胶囊并弹出列表；用户滚动在上方时上方消息变长 `scrollTop` 不变（Review Focus 3）；位于底部时最后一条变长跟随。
- [ ] **Step 2:** FAIL。
- [ ] **Step 3:** 实现。
- [ ] **Step 4:** PASS。
- [ ] **Step 5:** Commit `feat(web): run tree block and status bar`

### Task 13: Thread 面板

**Files:**
- Create: `src/features/conversations/RunThreadPanel.tsx`、`RunThreadPanel.test.tsx`
- Modify: `src/features/conversations/Conversation.tsx`（URL 参数 `run`、`node` 打开/关闭面板）

**Interfaces — Consumes:** `buildForest`、`NodeTimeline`、`GET .../runs?root=`、`POST .../turns/{turn}/steers`、`POST .../turns/{turn}/cancellations`、`POST .../turns`。

- [ ] **Step 1: 失败测试**：URL 带 `?run=&node=` 打开并选中节点，关闭时移除参数（history.back 兼容）；树导航切换节点；运行中 `steer=true` 按钮为“插话”，409 时自动改为排队发送并提示；`steer=false` 按钮为“排队”；“停止”调用 cancellations；非 owner 无插话/停止；选中子代理时输入框对父 Agent 并显示说明；已结束节点发送为新消息（群聊带 @该 Agent）；向上翻看时停止跟随并出现“回到最新”。
- [ ] **Step 2:** FAIL。
- [ ] **Step 3:** 实现（桌面右侧面板；Pad 抽屉 ≤80% 宽；Phone 全屏页，沿用 T12 全屏聊天页返回样式）。
- [ ] **Step 4:** PASS。
- [ ] **Step 5:** Commit `feat(web): run thread panel`

### Task 14: 手机 App / 手机浏览器适配与浏览器验收

**Files:**
- Modify: 上述组件的响应式样式；`src/features/conversations/Conversation.tsx`（App 返回键：先关面板/弹层）
- Create: `e2e/agents/test-live-execution-ui.mjs`（Playwright，沿用 scripts/test-*-ui.mjs 现有风格，如 test-auto-refresh-ui.mjs）

- [ ] **Step 1: 编写浏览器验收脚本**：1440/900/390/320；zh/en/ms；200% 字体；深色；键盘视口 360px；`data-native-client="mobile"`。断言：无页面横向滚动；状态条/胶囊/面板/输入框可达且 ≥44px；手机面板全屏、返回关闭；隐藏页面 10 分钟（fake clock）后 pageshow 立即刷新、无白屏、插话草稿保留（Review Focus 2）；运行中 1 秒请求 ≤4。截图存 `.tmp/e2e/live-execution/`。
- [ ] **Step 2:** 运行 → 记录失败项。
- [ ] **Step 3:** 修样式/交互至全部通过。
- [ ] **Step 4:** `node e2e/agents/test-live-execution-ui.mjs` 全部 PASS，截图逐张查看。
- [ ] **Step 5:** Commit `feat(web): mobile and app adaptation for live execution`

### Task 15: 全量验证与交付记录

- [ ] **Step 1:** `cargo test --workspace` PASS；`npm test` PASS；`npm run build` PASS。
- [ ] **Step 2:** 本地起服务 + 真实 runner，用 Claude 与 Codex 各跑一轮含子代理/命令/改文件的任务，私聊与群聊（含中继）各一次，人工核对 spec §8 每条，记录证据位置。
- [ ] **Step 3:** 更新 MEMORY.md T22 为“待验证”，写入提交范围、验证证据、未覆盖边界（推送/CI/发版由用户决定）。
- [ ] **Step 4:** Commit `docs: record live execution tree verification [skip ci]`
