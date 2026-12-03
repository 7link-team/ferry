# 会话执行过程实时显示（执行树 / 状态条 / Thread 面板）设计

日期：2026-12-03 ｜ 事项：MEMORY.md T22 ｜ 状态：设计待批准

## 1. 意图与原因

现在 Agent 执行时，正文只有“运行中”小点，读文件、跑命令、改代码等步骤折叠在“执行详情”弹窗里；文字与步骤的先后顺序丢失。用户希望像 Happy Coder 与官方 CLI（Claude Code TUI 底部的子代理树）那样：

- 实时滚动看到每一步；
- 实时过程挂在**发起它的那条消息**下；多 Agent 并行、Agent 中继、CLI 子代理形成**树**，根节点是那条消息；
- 会话窗口有一个**进行中状态区**，列出每个正在执行的节点，点击切换查看，并可介入对话（类似 channel thread）；
- 手机 App 同样好用。

用户于 2026-12-03 确认：全部做（执行树、状态条、Thread 面板、CLI 子代理、步骤输出、中途插话），并对 App 做适配；实时传输选 A（按需加快的拉取）。

## 2. 目标 / 非目标 / 反目标

**目标**
1. 执行树：根 = 会话中的消息（人发的消息，或无调用方轮次的中继消息）；子节点 = 该消息触发的 Agent 轮次、这些轮次中继出去的 Agent 轮次、轮次内的 CLI 子代理。
2. 消息流内：根消息下方显示“执行树摘要块”，运行中每个节点显示当前一步，结束后收成一行。
3. 底部“进行中”状态条：列出整个会话所有运行中节点（跨根消息），点击打开 Thread 面板定位到该节点。替代现有成员活动栏的“运行中”展示，不重复。
4. Thread 面板：树导航 + 选中节点的完整实时过程（文字与步骤按时间交替、审批/提问卡片在原位）+ 针对该节点的输入框（排队 / 中途插话 / 停止）。
5. 步骤输出：每步显示结果状态、耗时、输出摘要（命令输出、文件改动差异），可展开全文。
6. 中途插话：对支持的 CLI 在执行中直接把消息送进当前轮次；不支持时自动退回排队并明确提示。
7. 实时性：有运行中节点时 0.5 秒刷新，空闲 3 秒，页面隐藏时停止。
8. 手机 App（Tauri 移动壳加载同一 Web UI，`data-native-client="mobile"`）与手机浏览器专门适配。

**非目标**
- 服务器推送（SSE/WebSocket）；逐字流式。以后单独评估。
- 移动端系统推送通知（现无推送通道）。
- 修改审批规则、权限模型、Agent 中继规则。
- 介入 CLI 子代理本身（子代理只读；输入框对其父 Agent）。
- 旧版 runner 补发子代理/输出数据（旧 runner 只显示其已有信息）。
- 工作流/流水线内部 Agent 执行（`workflows/agent.rs`，不在 ai_turns）不进执行树。
- API 直连模型（`conversations/api.rs`）不提供步骤输出与插话（`steer=false`），其平台工具步骤照常显示。
- 不修改“谁能停止/审批/插话”的规则：沿用轮次 owner（群聊 Agent 轮次的 owner 为该 Agent 的添加者）。

**反目标**
- 群聊里多 Agent 并行时刷屏，或运行中内容把用户从正在阅读的位置拉走。
- 刷新加快导致服务端或手机流量明显上升（须有量化上限，见 §5.6）。
- 再次出现后台恢复后空白/白屏（T1/T17 的回归）。
- 中途插话静默丢失，或在不支持的 CLI 上假装成功。
- 步骤输出撑爆事件表或页面（须截断）。

## 3. 约束

- 复用：`Conversation.tsx` 刷新循环与 `watchPageResume`、`TurnActivity.tsx` 的 `ExecutionTimeline`/`PendingDecisionCard`/`QuestionCard`、`MemberActivity.tsx`、事件增量接口 `GET .../conversations/{id}/events?after=`、轮次停止 `POST .../turns/{turn}/cancellations`、发送 `POST .../turns`（运行中即排队）。
- 协议改动只追加字段，旧 runner/旧服务端互通（`serde(default)`）。
- 数据库：遵循 AGENTS.md 时间审计与 DDL 规则；up/down 迁移。
- 文案走 i18n，覆盖仓库现有 6 个语言（zh-CN/zh-TW/en-US/ms-MY/ja-JP/ko-KR）。
- 响应式按 AGENTS.md 三档（Desktop ≥1200、Pad 768–1199、Phone 320–767）。

## 4. 方案比较

**实时传输（已选 A）**

| 方案 | 取舍 |
|---|---|
| **A. 按需加快的拉取（已选）** | 运行中 0.5s、空闲 3s；复用现有增量事件与后台恢复逻辑；延迟 ≤0.5s，文字分段出现 |
| B. 服务器推送 | 逐字、请求少；需多实例事件转发、断线补齐，App 后台恢复风险高 |
| C. 推送为主 + 拉取兜底 | 体验最好，两套都要维护 |

**呈现方式（用户提出并确认）**：实时过程挂在根消息下（而非全局一条流）+ 全局进行中状态条 + 可切换节点的 Thread 面板。被否决：全局单一滚动流（多 Agent 并行时混杂）。

## 5. 已定的设计

### 5.1 数据模型

**节点**（服务端计算，不建表）：
```
RunNode {
  id: string            // "turn:<turnId>" 或 "sub:<turnId>:<toolItemId>"
  kind: "turn" | "subagent"
  parent: string | null // 根轮次为 null（其根消息见 root_message_id）
  root_message_id: Id
  turn_id: Id
  agent_name: string    // 子代理为其类型/描述（Claude Task 的 subagent_type/description）
  state: string          // 原样使用 ai_turns.state：queued/running/stopping/held/completed/failed/cancelled/interrupted/timed_out 等；子代理节点：running/completed/failed
  current: { tool: string, summary: string } | null   // 当前一步
  waiting: "approval" | "question" | null   // question 对应现有 awaiting_user / ferry_ask_user
  steps: number         // 已执行步数
  started_at, updated_at: i64
  steer: boolean        // 该节点当前是否支持中途插话
}
```

**父子关系来源**
- 人发消息触发的轮次：`ai_chat_turns.message_id` = 根消息，`parent = null`。私聊（无 `ai_chat_turns` 行）：轮次的回复消息对应的用户消息为根。
- 中继轮次：`ai_chat_turns` **新增列 `caller_turn_id BIGINT NOT NULL DEFAULT 0`**，中继时写入调用方轮次 ID；`parent = "turn:<caller_turn_id>"`，`root_message_id` 沿父链取根。历史数据为 0 → 以中继消息自身为根显示（不回填）。
- 子代理：事件中的 `parent_item_id`（§5.3）指向父轮次内的 Task/子代理工具步骤；子代理节点 id = `sub:<turn>:<该工具 item_id>`；子代理内的步骤归该节点。

**迁移 DDL（MySQL/PostgreSQL/SQLite 同义）**
```sql
-- up
ALTER TABLE ai_chat_turns ADD COLUMN caller_turn_id BIGINT NOT NULL DEFAULT 0;
CREATE INDEX idx_ai_chat_turns_caller_turn ON ai_chat_turns (caller_turn_id);
-- down
DROP INDEX idx_ai_chat_turns_caller_turn;   -- MySQL: DROP INDEX ... ON ai_chat_turns
ALTER TABLE ai_chat_turns DROP COLUMN caller_turn_id;
```
（该表无 xx_at 字段，不涉及时间审计列。）

### 5.2 服务端接口

- `GET /api/workspaces/{workspace}/conversations/{id}/runs?active=1|0`：返回 `{ items: RunNode[], revision: i64 }`。`active=1` 只返回运行中/等待中节点及其祖先（供状态条与 0.5s 刷新）；`active=0` 返回全部（分页沿用共享列表信封，按根消息倒序，默认 50 个根）。轻量：不含步骤明细。
- 事件仍走现有 `events?after=` 增量；客户端按 `turn_id` + `parent_item_id` 归入节点。
- 会话详情整份快照：仅当 `runs.revision` 变化或轮次状态变化时再取（客户端判断），不再每秒取。
- 中途插话：`POST .../conversations/{id}/turns/{turn}/steers` `{ text }`。轮次运行中且 runner 声明支持且该 CLI 支持 → 送入当前轮次，返回 202；否则返回 409 `conversations.steerUnsupported`，前端改为排队发送并提示。插话的存储与送达见 §5.7。
- 权限：查看沿用会话可见性；插话、停止仅该轮次的 owner（与现有停止/审批一致），且需 `conversations.run`。

### 5.3 协议与 runner

`ferry_protocol::agent::Event` 追加字段（均 `#[serde(default, skip_serializing_if)]`）：
- `Tool { .., parent_item_id: Option<String>, output: Option<ToolOutput>, duration_ms: Option<u64> }`
- `Text { .., parent_item_id: Option<String> }`
- `ToolOutput { text: String, truncated: bool, exit_code: Option<i32>, diff: Option<String> }`
- 新输入：`agent::Input::Steer { text: String }`。
- runner 能力：在 `ferry_protocol::Hello`（`crates/protocol/src/lib.rs`，与 `supports_agent` 并列）追加 `supports_agent_tree: bool`、`supports_agent_steer: bool`。`agent::Input` 为封闭枚举，旧 runner 收到 `Steer` 会失败，所以服务端**只在 `supports_agent_steer=true` 时发送**。`agent::Request` 带 `deny_unknown_fields`，本设计不改 Request。

各 CLI 映射：
- **Claude**（stream-json）：`assistant`/`user` 消息上的 `parent_tool_use_id` → `parent_item_id`；`user` 消息里的 `tool_result` → 同一 `item_id` 的 `Tool { state: completed|failed, output }`；插话 = 向 stdin 写入一条 user 消息（stream-json 输入）。
- **Codex**（app-server）：`item/completed` 的 `commandExecution.aggregatedOutput`/`exitCode`、`fileChange` 的变更 → `output`；子代理/协作事件若存在则映射 `parent_item_id`；插话用 app-server 的 turn steer 能力（若当前版本无此方法则 `steer=false`）。
- **ACP 类（Gemini/Qwen/Kimi/OpenCode 等）**：`tool_call_update` 的 content → `output`；无子代理、`steer=false`（除非 ACP 实现支持向进行中的 prompt 追加）。
- **Pi**：按其 rpc 事件映射输出；`steer=false`。
- 实现前做 spike：实测 Claude、Codex 当前版本的子代理事件、tool_result 结构、插话方法；结论写入本文 §7 并回报，不支持的项按上面的降级规则处理。

**输出截断**：每个步骤存储 `output.text` 最多 16 KiB（保留开头 8 KiB + 结尾 8 KiB，中间标注省略），`diff` 最多 16 KiB；超出 `truncated=true`。界面默认显示前 10 行，可展开到存储的全文。

### 5.4 前端

**组件**（`src/features/conversations/` 下新增，复用现有卡片）：
- `run-tree.ts`：由 `RunNode[]` + 事件构造树与每节点的时间线（文字段与步骤交替）。纯函数，可单测。
- `RunTreeBlock.tsx`：根消息下的摘要块。
- `RunStatusBar.tsx`：底部进行中状态条。
- `RunThreadPanel.tsx`：Thread 面板（树导航 + 节点时间线 + 输入框）。
- `StepRow.tsx`：一步一行（图标、工具名、关键参数摘要、状态、耗时、输出预览、展开）。

**消息流内的摘要块**
- 运行中：每个节点一行“● Agent 名 · 当前一步摘要 · 状态”，子节点缩进；群聊超过 3 个节点时显示前 3 个 + “还有 N 个”。
- 结束：收成一行“执行完成 · N 个 Agent · M 步”（失败/取消显示对应状态），点击打开 Thread 面板。
- 单聊（只有一个节点、无子代理）：不显示树，直接在回复上方按时间交替显示步骤（运行中全部展开，结束后保留，连续同类读取合并为“读取 N 个文件”）。
- Agent 最终回复仍按现有方式作为消息显示。
- “执行详情”弹窗保留（完整参数与原始数据）。

**底部状态条**
- 位于输入框上方，仅在有运行中/等待中节点时出现。每个节点一个标签：“● 名称 · 当前一步”，等待审批/提问的标签醒目并排在最前。
- 点击标签 → 打开 Thread 面板并选中该节点。
- 现有成员活动栏中与之重复的“运行中”信息移除，保留其它信息。

**Thread 面板**
- 顶部：根消息摘要（可点回消息位置）；树导航（节点标签，可横向滚动；子代理在其父后以“›”显示）。
- 主体：选中节点的时间线；审批与提问卡片在触发步骤下方；运行中且用户位于底部时自动跟随，向上翻看时停止跟随并显示“回到最新”按钮。
- 底部输入框：对选中节点说话。运行中：`steer=true` 时按钮为“插话”，否则为“排队”；另有“停止”。已结束：发送即为对该 Agent 的新消息（群聊自动 @ 该 Agent）。选中子代理时，输入框对其父 Agent，并显示一行说明。
- 面板状态写入 URL 查询参数（`?run=<rootMessageId>&node=<nodeId>`），可分享链接、刷新保留、Android 返回键关闭面板。

**滚动规则**：只有当用户位于消息流底部且变长的是最后一条消息时才自动滚动；其它位置内容变长不移动视口。

### 5.5 手机 App / 手机浏览器适配

| 形态 | 摘要块 | 状态条 | Thread 面板 |
|---|---|---|---|
| Desktop ≥1200 | 如上 | 输入框上方一行标签，溢出横向滚动 | 右侧面板（最大 3xl 宽），消息流保留可见 |
| Pad 768–1199 | 如上 | 同上 | 右侧抽屉覆盖，宽度 ≤ 屏宽 80% |
| Phone 320–767 / App | 节点行单行截断 | 收成“N 个进行中”胶囊，点击从底部弹出节点列表；等待审批时胶囊变为醒目色并显示“待审批” | 全屏页面，左上返回（沿用 T12 全屏聊天页模式），顶部节点标签横向滚动，输入框贴底并避让安全区与键盘 |

- 触控目标 ≥44×44；字体放大 200% 不重叠；深色主题；页面无横向滚动。
- App 内（`data-native-client="mobile"`）：系统返回手势/返回键先关闭弹层与 Thread 面板，再返回列表；切到后台时停止刷新，回到前台立即刷新一次（复用 `watchPageResume`）。
- 步骤输出在手机上默认折叠，只显示状态与一行摘要；展开后在容器内横向滚动（长行不撑破页面）。

### 5.6 刷新策略与上限

- 有运行中/等待中节点：每 0.5s 请求 `runs?active=1` + `events?after=`；无：每 3s；页面隐藏：停止。
- 整份详情仅在 `runs.revision` 或轮次状态变化时请求。
- 上限：单页面每秒请求数 ≤ 4；`runs?active=1` 响应 ≤ 32 KiB（超出截断节点列表并返回 `truncated`）。

### 5.7 审阅后补充的决定（设计者决定）

- **子代理文字**：带 `parent_item_id` 的 `Text` 事件**不追加**到轮次的最终回复消息（`run.rs::append` → `messages::append_text` 需按 `parent_item_id` 过滤），只出现在子代理节点时间线。主节点时间线中的文字来自事件，回复消息只在消息流里显示；同一节点时间线不再重复显示回复消息。
- **插话存储与送达**：新表 `ai_turn_steers`，字段 `id BIGINT PK, workspace_id BIGINT NOT NULL, conversation_id BIGINT NOT NULL, turn_id BIGINT NOT NULL, text TEXT NOT NULL, state VARCHAR(16) NOT NULL`（pending/delivered/queued），`created_at BIGINT NOT NULL, created_by BIGINT NOT NULL DEFAULT 0, updated_at BIGINT NOT NULL, updated_by BIGINT NOT NULL DEFAULT 0`；索引 `(turn_id, state)`。接口 202 = 已持久化。轮次派发循环（与现有 decisions 相同的轮询方式）把 pending 的插话以 `Input::Steer` 发给 runner 后置 delivered，并写一条 `steer` 事件（含文字）供时间线显示。若轮次在送达前结束，该插话自动转为一条普通排队消息（state=queued），时间线显示“已改为排队”。不会静默丢失。
  ```sql
  -- up
  CREATE TABLE ai_turn_steers (id BIGINT PRIMARY KEY, workspace_id BIGINT NOT NULL, conversation_id BIGINT NOT NULL, turn_id BIGINT NOT NULL, text TEXT NOT NULL, state VARCHAR(16) NOT NULL, created_at BIGINT NOT NULL, created_by BIGINT NOT NULL DEFAULT 0, updated_at BIGINT NOT NULL, updated_by BIGINT NOT NULL DEFAULT 0);
  CREATE INDEX idx_ai_turn_steers_turn_state ON ai_turn_steers (turn_id, state);
  -- down
  DROP TABLE ai_turn_steers;
  ```
- **单一实时接口**（替代 §5.2 中 `runs?active=1` + `events?after=` 两个请求）：`GET .../conversations/{id}/live?after=<sequence>` 返回 `{ nodes: RunNode[], revision: string, events: Event[], next: i64, has_more: bool }`。0.5s 刷新时每次 1 个请求；`revision` 变化时再取 1 次详情。每秒 ≤ 4 请求的上限因此成立。`runs?active=0`（全部节点，分页）保留，用于打开历史根消息的 Thread。
- **revision 含义**：服务端计算的字符串 = `conversations.version` + 最大消息 id + 最大消息 `edited_at`/`retracted_at` + 最大轮次 `updated_at` 拼接。任何新消息、编辑、撤回、轮次状态变化都会改变它。
- **历史加载**：事件列表中的 `output.text`/`diff` 只带预览（前 10 行，≤1 KiB），完整输出按需 `GET .../conversations/{id}/events/{sequence}` 获取。现有从 `after=0` 加载事件的方式不变。
- **中继恢复**：被 hold 的中继恢复时 `hop` 重置为 0，但保留 `caller_turn_id`，节点仍在原树中。

## 6. AGENTS.md 评审维度（摘要）

| 维度 | 内容 |
|---|---|
| 事实来源 | 轮次/中继/事件/审批/停止/排队均为现有能力；CLI 子代理、tool_result、插话以 spike 实测为准 |
| 灰度 | runner 能力位 `supports_agent_tree`/`supports_agent_steer`；旧 runner 只显示已有信息、插话退回排队 |
| 流程闭环 | 插话仅运行中且支持时允许，否则 409→排队；停止沿用现有状态流转；已结束节点输入即新消息 |
| 异常 | 空态（无运行中节点不显示状态条）、超长输出截断、节点过多（摘要块前 3 + N）、历史中继无 caller_turn_id、网络错误沿用现有提示 |
| 操作记录 | 插话写入消息与事件；停止/审批沿用现有记录 |
| 删除保留 | 无新增删除；输出随事件按现有保留规则 |
| 权限 | 查看=会话可见性；插话/停止=轮次 owner + conversations.run |
| 影响历史数据 | 新增列 caller_turn_id 默认 0（§5.1）与新表 ai_turn_steers（§5.7），均有 up/down；旧数据不回填 |
| 版本兼容 | 协议字段追加；服务端与 runner 均需升级才有子代理/输出/插话 |
| 依赖三方 | Claude Code / Codex 的流式输出结构（非公开契约） |
| 文案 | 6 语言，新增键在 `src/shared/i18n/locales/conversations.json` |

## 7. 留给实现者的事项 / Spike 结论区

1. Spike 结论（2026-12-03，Claude Code 2.1.335、codex-cli 0.172.0）：
   - **Claude**（实测，fixture `crates/runner/src/agent/fixtures/claude-stream.jsonl`）：子代理工具名为 `Agent`（旧版为 `Task`）；子代理内的 assistant/user 消息顶层带 `parent_tool_use_id` = 该 Agent 工具的 id。工具结果在 `user` 消息 content 的 `tool_result` 块：`tool_use_id`、`is_error`（true/false/缺省）、`content` 为字符串或 text 块数组。**插话可行**：运行中向 stdin 再写一条 `{"type":"user",...}`，被同一轮吸收（最终回复包含插话要求，只有一个 `result`）。
   - **Codex**（按 `codex app-server generate-json-schema` 的 v2 schema；fixture `codex-items.jsonl` 依 schema 编写，未实跑）：`commandExecution` 有 `aggregatedOutput`、`exitCode`、`durationMs`、`status`；`fileChange.changes[]` 有 `path`、`kind`、`diff`。子代理 = `collabAgentToolCall` 项（`receiverThreadIds`），子线程的 item 通知带不同 `threadId`，据此映射 `parent_item_id`。**插话可行**：`turn/steer`，参数 `{threadId, expectedTurnId, input}`。
   - **ACP 类**：本机未安装，按 ACP 规范实现：`tool_call_update.content[]` 中 `{type:"content",content:{type:"text",text}}` → 输出文本，`{type:"diff",path,oldText,newText}` → diff；`steer=false`。
   - **Pi**：不改，`steer=false`。
   - 工具完成状态沿用现有值 `finished`（而非 `completed`），失败为 `failed`。
2. 各组件内部结构、刷新循环如何在 `Conversation.tsx` 中拆分。
3. 工具参数摘要规则（命令取 command 前 80 字符；文件类取路径；其它取第一个字符串参数）。

## 8. 验收

- 私聊：Agent 执行时步骤与文字按顺序实时出现（≤0.5s 延迟），每步有状态、耗时、输出摘要；结束后保留。
- 群聊（停止/插话按钮仅对轮次 owner 即该 Agent 的添加者可用）：@两个 Agent，其中一个中继第三个 → 根消息下树正确（含中继子节点）；状态条列出 3 个节点；点击切换查看各自过程；用户在上方阅读时不被拉走。
- Claude 使用子代理 → 子代理作为子节点出现，其步骤归入该节点。
- 插话：Claude 运行中插话被当前轮次接收；不支持的 CLI 返回排队并提示。
- 审批：等待审批的节点在状态条置顶醒目；非 owner 只见“等待 X 审批”。
- 手机 App 与手机浏览器：390/320 宽度、200% 字体、深色、键盘弹出、返回键关闭面板、后台恢复后继续刷新且无白屏。
- 刷新上限：运行中单页面每秒请求 ≤4；空闲 3s 一次；隐藏时为 0。
- 6 语言无溢出。
