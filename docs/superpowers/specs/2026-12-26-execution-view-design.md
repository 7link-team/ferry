# 执行过程显示设计（T135）
日期：2026-12-26 ｜ 状态：**待独立评审，未实现** ｜ 关联：[实时性](2026-12-26-conversation-realtime-design.md)、[消息队列](2026-12-26-conversation-queue-design.md)、[执行树](2026-12-03-live-execution-tree-design.md)
- **代码基线**：`feat/mobile-worktree-notifications` 的 `634fdf4b`。缩写：`R/`=`crates/runner/src/agent/`，`S/`=`crates/server/src/conversations/`，`C`=`crates/server/src/conversations.rs`，`W/`=`src/features/conversations/`。
- **证据标记**：无标记为读码得出；【夹具】仓库内真实 CLI 记录；【模式】本机 `codex-cli 0.179.0` 导出的接口模式；【未核实】没有运行证据，实施前须实测。没有运行过 Ferry 或任何模型。Orca 只作行为参考，不抄代码。
## 1. 结论
- 外层把两段回复之间的步骤合并成带数量的行，如“5 个命令 · 读取 3 次”“2 个子智能体”“1 个后台命令”；点开后是 Ferry 现有的逐步详情，并补上目前看不到的内容。失败、等人处理、正在执行的步骤始终露在外面。
- 分组是**不依赖界面的纯函数**，网页（TypeScript）和 App（Dart）各实现一份，用同一组 JSON 样例验证。
- 第 1 期只改网页，就能修好一个现有缺口：**私聊回合结束后，命令输出、耗时、思考在页面上没有入口**（第 2.3 节）。
- **后台任务今天不能活过回合**：回合一结束，Runner 就结束 CLI 进程组。所以“仍在运行的后台任务”只能在回合内显示，不照搬 Orca 的“停止后继续运行”。
- 实时输出、逐项停止需要 Runner 新版本，分别在第 3、4 期；CLI 不上报的内容写明“未上报”，不推测数量。
## 2. 现状
### 2.1 各 CLI 取得了什么
API 直连模型（`S/api.rs`）只有文字和平台操作，没有步骤。Codex 其余条目（`webSearch`、`plan`、`subAgentActivity`、`dynamicToolCall` 等）也被忽略（`R/protocol.rs:377-382`）。
| 内容 | Claude | Codex | ACP 类（Gemini、Qwen、OpenCode、DSH、Kimi、Grok、Copilot、CodeBuddy） | Pi |
|---|---|---|---|---|
| 命令与参数 | 完整 `input`（`R/protocol.rs:729-742`） | 命令是字符串；**目录 `cwd` 丢弃**（`:428-436`） | 仅 `rawInput`；名称是自由标题，**类别 `kind` 丢弃**（`R/protocol/acp.rs:175-191`） | 工具被禁用，出现即报错（`pi.rs:89`） |
| 输出 | 结束后一次到达（`:746-789`） | 结束后一次到达；**实时片段 `item/commandExecution/outputDelta` 被忽略**（`:606,647`）【模式】 | 每次更新带来的当前全文都存一条事件，可在结束前出现；`rawOutput` 丢弃 | 无 |
| 退出码 | **恒为空**（`:784`），但输出以 `Exit code 3` 开头【夹具】 | 有（`:393`） | 无（`acp.rs:33`） | 无 |
| 耗时 | Runner 计时（`:283,769`） | CLI 上报（`:445`） | 无（`acp.rs:188`） | 无 |
| 思考 | 整段；仅自带登录且 CLI 支持时（`R/mod.rs:448-458`） | 摘要，缺摘要时用原文，整段（`:345-368`） | **丢弃**（`acp.rs:193`） | 不读取 |
| 文件修改 | 输入参数 | 差异（`:397-418`） | 差异块（`acp.rs:16`） | 无 |
| MCP | 名称 `mcp__服务__工具` 与结果 | **服务名、工具名、结果、错误全部丢弃**，只剩 `mcpToolCall` 和参数（`:386-436`） | 标题 | 无 |
| 子智能体 | 任务、步骤、文字、结果，按 `parent_tool_use_id` 归属 | 由线程归属（`:538-557`）；`agentsStates` 丢弃，结果只能看其最后一段文字 | 不上报，全部显示在主线程 | 无 |
| 后台命令 | 启动时立即返回，被记为“完成”，之后的 `system/task_*` 消息**全部忽略**（`:816`）；这些消息含 `is_backgrounded`、`task_id`、状态【夹具】 | 有后台终端列表与终止接口，仅在实验模式中【模式】；Ferry 未启用 | 不上报；Grok 的扩展通知被忽略（`acp.rs:70`） | 无 |
| 用量 | 回合合计；子智能体用量忽略 | 只保留最后一次 `last`（`:609-622`），是否为回合合计【未核实】 | 无 | 仅最后一条消息 |
### 2.2 途中的截断
| 位置 | 限制 | 影响 |
|---|---|---|
| Runner `clip_output`（`R/output.rs:4-31`） | 每步输出、差异各留首尾 8 KiB | 中间部分**从未保存**，“展开全部输出”也取不回 |
| 事件列表 `preview`（`C:1401-1433`） | 10 行且 1 KiB | 全文须取 `/events/{sequence}` |
| 命令摘要（`S/runs.rs:63`、`W/run-tree.ts:161`） | 80 字 | **步骤行里看不到完整命令**，悬停提示也是截断后的 |
| `/live` 节点（`S/runs.rs:13,466`） | 32 KB，超出丢弃并置 `truncated` | 页面提示“还有未显示” |
| 资源策略（`R/mod.rs:657`、`S/run.rs:1398`） | 按回合累计字节 | 超出则回合失败；默认不限 |
### 2.3 页面缺口
1. **私聊回合结束后细节消失**：运行中才渲染 `NodeTimeline`（`W/Conversation.tsx:1506`）；结束后只剩“执行详情”弹窗，它不含输出、耗时、差异（`W/TurnActivity.tsx:378-380,503-512`）；没有子智能体的私聊也没有执行树入口（`W/RunTreeBlock.tsx:37`）。
2. 回合停止后，未返回的步骤在面板里**一直转圈**（`W/StepRow.tsx:18` 只看步骤状态）。
3. 已展开的步骤状态在组件内，刷新即丢（`StepRow.tsx:13`）；面板切换节点会重建并丢失位置（`W/RunThreadPanel.tsx:202`）。
4. 嵌套子智能体一律挂在回合下（`S/runs.rs:312`）；没有内部步骤的子智能体不成为节点（`:293-302`）；其开始时间误用回合时间（`:324`）；等待状态恒为空（`:322`）。
5. ACP 更新缺标题时名称变成 `tool`，缺状态时变回“运行中”（`acp.rs:177,185`）。
6. 网页打开会话后读取**全部**事件并常驻内存（`W/use-live.ts:78`、`Conversation.tsx:563`）；每来一批就重建所有回合的索引。
### 2.4 需单独登记的问题
- **Codex 子智能体的审批可能无人看见**：子线程的审批请求落入空分支，既不显示也不回复（`R/protocol.rs:542-556`）。Codex 是否以子线程编号发送【未核实】；若是，子智能体会一直等待。第 2 期第一项。
- Codex 的 `wait`、`sendInput` 会把子线程改挂到自己名下（`:370-376` 用 `insert` 覆盖），同一个子智能体的步骤被拆到多处。
- **脱敏边界**：Runner 先截断再由服务端脱敏，8 KiB 切点若落在路径中间，残留的半截路径匹配不到完整路径。第 2 期改为按整行截断。
### 2.5 回合结束后的后台命令
收到结束消息后，Runner 关闭输入，正常完成时等待最多 2 秒，然后结束整个进程（Windows 用作业对象，Unix 用进程组，`R/mod.rs:984-1010`）；停止、超时则不等待。Unix 上自建进程组的子进程能否逃逸【未核实】。因此回合结束后后台命令的结果写“未知”，不写“已完成”，也不写“已终止”。
## 3. 分组模型（网页与 App 共用）
函数 `executionView(input) -> output`：无时钟、无存储、无翻译、不修改输入。`now` 不是输入，界面自行用 `started_at` 计时。
### 3.1 输入
全部来自现有接口，字段名保持原样；未知字段忽略。回合的活动状态为 `queued,running,stopping,held,waiting`，其余为已结束。
| 字段 | 来源 | 缺失时 |
|---|---|---|
| `node_id`；`turn.id,state,decisions` | `turn:<回合>` 或 `sub:<回合>:<item_id>`；会话详情 | 必填；`decisions` 为 `{}` |
| `events[]`：`sequence,turn_id,created_at,event`；`event` 含 `type,item_id,name,state,input,output,duration_ms,parent_item_id,request_id,call,result` | `/live`、`/events`、推送 | 空数组；字段缺失按 3.3 |
| `nodes[]`：`id,agent_name,state` | `/live`、`/runs` | 名称改用步骤输入 |
| `has_more` | 尚有事件未读完 | `false` |
| 第 2 期：`event.tool_kind,cwd,background` | 新 Runner | 用 3.2 名称表，不推测 |
### 3.2 种类与名称对应
有 `tool_kind` 时直接采用；没有时按名称**精确、区分大小写**匹配；都不符合归 `other`，仍显示原名。ACP 在第 2 期前几乎都归 `other`，显示“N 个其他工具”，不从标题猜测。名称表是数据，两端都从样例目录的 `kinds.json` 核对。
| 种类 | Claude | Codex | ACP `kind`（第 2 期） |
|---|---|---|---|
| `command` | `Bash`,`PowerShell` | `commandExecution` | `execute` |
| `background_command` | 同上且 `input.run_in_background===true`，或 `background` 存在 | 仅第 2 期 `background` | 不上报 |
| `subagent` | `Task`,`Agent` | `spawnAgent` | 不上报 |
| `agent_control`（不算子智能体） | `TaskStop`,`TaskOutput`,`BashOutput`,`KillShell`,`SendMessage` | `sendInput`,`resumeAgent`,`wait`,`closeAgent`,`sendMessage`,`followupTask`,`interruptAgent`,`listAgents` | 无 |
| `read` / `search` | `Read` / `Glob`,`Grep` | 通过命令完成，计为命令 | `read` / `search` |
| `edit` | `Edit`,`MultiEdit`,`Write`,`NotebookEdit` | `fileChange` | `edit`,`delete`,`move` |
| `web` | `WebFetch`,`WebSearch` | 不上报 | `fetch` |
| `platform` | `mcp__ferry__ferry_*`、`ferry_*` | 第 2 期前无法与其他 MCP 区分 | 名称为 `ferry_*` |
| `mcp` | 其余 `mcp__*` | `mcpToolCall` | 不上报 |
| `thinking` | `thinking` | `thinking` | `think` |
### 3.3 归并与计数
1. 按 `sequence` 升序；相同 `sequence` 只取第一条；忽略其他回合及没有 `item_id` 的工具事件。
2. **一个 `item_id` 算一个步骤**，无论有多少条事件。`a && b` 是一个命令；CLI 重新执行会产生新编号，算两个，不标“重试”，因为 CLI 不上报重试关系。一次 `fileChange` 含多个文件仍算一次修改。
3. 合并字段：非空新值覆盖旧值；名称 `tool` 不覆盖已有名称；`parent_item_id` 取第一个非空值；`started_at`、`finished_at` 取首个事件和首个终态事件的 `created_at`；`output_sequence` 取最后一条带输出的事件。
4. 状态：`running` 或空为运行中；`finished,completed` 为完成；`failed,error` 为失败；`exit_code` 非 0 也为失败；有 `background.state` 时以它为准。**终态之后再来的 `running` 忽略。** 回合已结束而步骤仍运行中，记为 `unknown`（“未返回结果”），不算失败。
5. 归属：`parent_item_id` 指向的步骤即父步骤，据此推出嵌套，不使用节点的 `parent`（2.3 第 4 点）。`node_id` 的行只含直接子步骤。遇到循环时断开并归到回合。
6. 父步骤缺失但有子步骤时，生成占位子智能体（`placeholder:true`）并计为 1，因为子步骤证明它存在；不推测其任务和结果。
7. 外层数量只计直接子步骤；嵌套数量另放 `nested_subagents`。子智能体内部的失败不算外层失败，但在其行上显示 `children_failed`。`agent_control` 有子步骤时仍可打开查看，不计入子智能体。
8. 平台操作按 `request_id` 计。同一节点已有 `platform_result` 时，名称为 `platform` 的工具步骤计数为 0，但仍列出，避免重复。Codex 的 `mcpToolCall` 在第 2 期前可能与平台操作并列出现，这是已知限制。`platform_result` 没有父级，一律归回合。
9. `has_more` 为真时 `partial:true`，界面写“已加载部分”，数量前加“至少”。
10. 耗时：有 `duration_ms` 记 `reported`；否则首尾事件都有则取差值，记 `measured`，界面加“约”；再缺则为空。后台命令不显示启动调用的耗时。
### 3.4 分行与顺序
- 文字、插话各自成行，并把步骤隔成**段**。一段内按类型分为至多三行：`background`（后台命令）、`subagents`、`activity`（其余，含思考与已决定的审批）。每行按首个步骤的 `sequence` 排序；段内只有一个同类步骤时，直接显示该步骤，不套分组。
- `activity` 的标题按固定次序列出数量：命令、修改、读取、搜索、网页、MCP、平台操作、智能体协调、其他、思考。组内按时间排列，并显示开始时间。
- 审批事件不隔断段，否则决定前后分组会变，展开状态会丢。
- 组编号 `g:<node_id>:<段内首项>:<类型>`；首项为 `item_id` 或 `request_id`，后续事件不会改变它。
### 3.5 永不折叠
收起时，以下内容以完整步骤行露在组标题下方（`pinned`），依次为：
1. **等人处理**：`decision===null` 且回合为 `running`；全部显示，不设上限，沿用现有审批、提问卡片。没有对应事件的待处理项放在最后一行之后。
2. **正在执行**：最近 3 个；其余给出“还有 N 个执行中”。
3. **失败与未返回结果**：最近 3 个；其余给出数量。组标题始终显示失败数。回合失败原因、结束时未决定的审批沿用现有卡片，不进分组。
### 3.6 输出
```json
{"version":1,"node_id":"turn:10","partial":false,"waiting":[],"background":[],
 "rows":[{"type":"text","id":"m1","sequence":1},{"type":"step","id":"t1","sequence":6},
  {"type":"group","id":"g:turn:10:c1:activity","group":"activity","sequence":2,"state":"failed","steps":["c1","c2"],"pinned":["c2"],"more":[],
   "parts":[{"key":"conversations.execCommands","params":{"count":2}}],"badges":[{"key":"conversations.execFailed","params":{"count":1}}]}],
 "steps":{"c1":{"kind":"command","name":"Bash","title":"npm test","state":"finished","sequence":2,"started_at":1000,"finished_at":3400,
   "duration_ms":2400,"duration_source":"reported","exit_code":0,"output_sequence":3,"output_truncated":false,"parent":null,"node_id":null,
   "children":0,"children_failed":0,"nested_subagents":0,"placeholder":false,"background":null}},
 "summary":{"state":"failed","parts":[],"badges":[]}}
```
（示意字段，省略了其余步骤；`rows` 实际按 `sequence` 排序。）`rows.type` 为 `text`、`steer`、`step`、`group`、`approval`；`waiting` 是请求编号；`more` 与 `badges` 同形；`summary.parts` 合计该节点全部直接子步骤，次序为后台命令、子智能体，再按 3.4 的次序。
- 界面文字一律是键加参数；键不带复数后缀，由界面按 `count` 选择。`title` 是完整命令、路径或首个文字参数，不截断，由界面省略；它是数据，不翻译。文字和输出正文不复制，按编号去取。
- 组状态取最严重者：`waiting > running > failed > unknown > finished`。`background` 为仍需在横条显示的步骤编号，含仍运行的子智能体与后台命令；回合结束即为空。
- 后台状态：没有 `background.state` 时为 `unreported`（“已转入后台，状态未上报”），启动失败则为 `failed`。
### 3.7 共用样例
目录 `src/features/conversations/fixtures/execution-view/`，每例一个文件 `{name,input,expected}`。网页用 `execution-view.test.ts` 读取；App 从 `mobile/` 以 `../src/features/conversations/fixtures/execution-view/` 读取，与现有翻译生成脚本读法一致。两端都遍历整个目录，新增样例无需改测试；App 的 CI 触发路径须包含此目录。`kinds.json` 是名称对应表，不是样例，遍历时跳过。两端另做一项通用检查：把每例事件打乱并随机重复后，输出必须相同。
| 样例 | 要点 |
|---|---|
| `mixed-kinds`、`codex-kinds`、`acp-names`、`unknown-kind`、`empty` | 各 CLI 名称对应；一段三行；ACP 与未知种类归 `other`；空输入 |
| `running`、`running-many`、`failed`、`exit-code`、`ended-without-result` | 露出当前步骤，5 个并行时露 3 个并给余数；状态失败；完成但退出码非 0；回合停止后为 `unknown` |
| `waiting-approval`、`waiting-question`、`approval-decided` | 露出；决定前后组编号不变；缺审批事件仍露出 |
| `nested-subagents`、`codex-wait`、`background`、`platform-dedupe`、`retry` | 三层嵌套；`wait` 不计为子智能体；仅有启动标记、第 2 期状态、回合结束；不重复计；同一命令两次计 2 |
| `missing-parent`、`missing-fields`、`partial`、`duplicate-and-late` | 占位；无名称、耗时、时间；部分加载；重复序号、乱序、终态后再来 `running` |
| `many-steps` | 用 `generate:{count:5000,template}` 展开（`{n}` 换为序号），`expected` 只比对 `summary` 和行数 |
## 4. 界面
### 4.1 组与详情
- 运行中：组标题一行，下接露出的步骤。**结束后**：回复正文上方显示一行“执行过程 · 12 个命令 · 2 个子智能体 · 1 个失败 · 3 分 12 秒”，点开为完整分组时间线。现有“执行详情”弹窗保留，用于原始数据、用量、审批记录。群聊同样显示，另保留执行树。
- **命令**：完整命令（可复制）、目录、开始时间、状态、退出码、耗时、输出、差异。`truncated` 且 Runner 已截断时写“中间 N 字节未保存”，不写“全部输出”；第 2 期前没有 N，沿用输出正文里的省略标记。没有退出码写“未上报”。无子目录信息则不显示目录行。
- **子智能体**：就地展开显示任务、最近 3 步、结果（步骤输出；没有则取其最后一段文字）；“查看全过程”打开现有面板，面板内用同一分组，顶部显示层级路径，可逐级返回。
- 步骤输出保持现有默认：桌面展开预览，手机和思考收起。
### 4.2 展开状态与阅读位置
- 键为组编号或步骤编号，值为展开或收起；没有记录才用默认值；组内有用户已展开的步骤时，该组默认展开，避免正在看的内容被新步骤收进组里。存 `sessionStorage`，每个会话最多 200 项、最多 20 个会话，按最近使用淘汰；只存编号，不存正文。存储不可用时只在内存中保存。
- 展开、收起前记录被点击标题相对滚动区顶部的距离，布局后恢复，误差 ≤2 px。展开即停止自动跟随，并显示“回到最新”。实时性 P3 上线后改用其跟随控制，不并存两套。
- 面板按节点记住滚动位置。打开面板前记录会话位置，关闭（返回键、Escape、按钮）后恢复并把焦点还给原来的行；键入中按 Escape 仍不关闭。
### 4.3 大量步骤
- 分组结果按“回合编号＋最后序号＋回合状态＋决定”缓存，已结束回合不重算。收起的组不渲染内部步骤；展开后每次渲染 100 步，“显示更多”追加；输出打开时才取全文，收起即释放，全文缓存最多 20 份。
- 目标：5000 步、15000 条事件，一次计算 p95 ≤30 ms；收起时该回合的 DOM 节点 ≤300。
- 第 5 期才能减少事件常驻内存；在此之前如实保留现状。
### 4.4 仍在运行的后台任务
输入框上方（排队卡片之上）一行，仅当 `background` 非空时出现：“2 个子智能体、1 个后台命令仍在运行”，展开为列表：名称、状态、已用时间；点击跳到该步骤。高度收起 44 px，展开不超过 30% 屏高，与排队卡片合计不超过 45%。
- 第 1 期**没有停止按钮**，附说明“停止回合会结束全部任务”。第 4 期仅当 `background.stoppable===true` 且本人可停止该回合时显示。
- 页头现有“进行中”保留，它按智能体列出，用途不同。
### 4.5 布局、键盘与读屏
| 设备 | 布局 | 操作与数据 | 滚动、安全区 |
|---|---|---|---|
| Desktop ≥1200 | 标题单行；面板 32rem 右侧 | 悬停或聚焦出现复制；状态、耗时靠右 | 输出在自身容器内横向滚动 |
| Pad 768–1199 | 同上，标题可换两行 | 触控区 ≥44×44；横竖屏保留展开状态 | 同上 |
| Phone 320–767 | 标题换行，耗时移到第二行；面板全屏 | 操作常显，不依赖悬停；输出默认收起 | 避开底部安全区与键盘；无整页横向滚动 |
- 组标题是带 `aria-expanded`、`aria-controls` 的按钮，回车和空格切换；内部为列表。状态同时用图标和文字。
- 数量变化不播报；仅“等人处理”和“失败”用 `aria-live="polite"` 播报，5 秒内合并一次。实时输出区不设播报。字体放大 200% 不裁切；减少动态效果时不旋转图标。
- 原生 App 的布局由 App 会话决定，本文只约束第 3 节。
## 5. Runner、协议与服务端
### 5.1 第 2 期：补齐事实
`Event::Tool` 增加可选字段。`Event` 没有 `deny_unknown_fields`（`crates/protocol/src/agent.rs:319-321`），旧服务端会忽略它们，**无需协商**。
| 字段 | 内容 |
|---|---|
| `tool_kind` | 第 3.2 节种类；只在 CLI 明确给出时填写（ACP `kind`、Codex 条目类型） |
| `cwd` | 相对会话目录的路径；在目录之外才是绝对路径，工作树会话中服务端删除绝对值 |
| `background` | `{state:running\|finished\|failed\|stopped,stoppable}`；对应事件的 `state` 仍为 `finished`，避免旧页面重新转圈 |
- Claude：`task_started`（`is_backgrounded:true`）、`task_updated`、`task_notification` 按 `tool_use_id` 映射，每个任务最多 3 条；`task_progress` 不转发；`output_file` 是真实路径，**不得转发**。退出码只在失败且结果以 `Exit code N` 独占首行时读取。
- Codex：审批支持子线程；子线程只归第一个 `spawnAgent`；名称改为 `mcp__服务__工具` 并带结果和错误；`subAgentActivity`、`webSearch` 取得真实夹具后再接。
- ACP：保留类别、思考、`rawOutput`；缺标题、缺状态时沿用上次的值。
- `clip_output` 改为按整行截断；切点所在的行整行省略，并在 `ToolOutput` 增加可选的 `omitted_bytes`（同样无需协商）。
### 5.2 第 3 期：实时输出
- **来源**：Codex 有 `outputDelta`；ACP 用运行中的更新，启用后中间全文不再逐条写成事件。Claude 的流没有发现命令输出片段，后台输出文件只在本机，均【未核实】，本期 Claude 显示“此工具在命令结束后才提供输出”。
- **协商**：Runner 在 `Hello` 声明 `supports_agent_live_output`；服务端只对其发送 `Request.live_output=true`（`Request` 拒绝未知字段）；Runner 仅在收到该值时发送新事件 `Event::ToolOutput{item_id,text}`，因为旧服务端无法解析未知事件类型。
- **不写入 `ai_events`**：否则 10 分钟的命令会留下大量重复内容并永久占用序号。改用一张只存“当前尾部”的表：
  1. Runner 去除 ANSI，**只发送完整行**（`\n` 或 `\r` 结尾），每个命令每秒最多一次、每次 ≤8 KiB；超出丢弃旧行并标记。单行超过 4 KiB 用固定说明替换。CLI 只写半行时，页面显示“等待完整一行”。
  2. 服务端先对整行执行 `worktrees::public_event` 同一套替换，再追加到尾部，**最后**保留末 200 行且 ≤8 KiB。先脱敏后截断，且路径不跨行，因此不会露出半截路径。Windows 终端是否会把长路径硬折行【未核实】，E3 测试覆盖；不通过则工作树会话不开放实时输出。
  3. 写入是一条带租约条件的更新，不取工作空间锁，不改会话或回合版本，不发唤醒。频率 1 秒；运行超过 1 分钟改为 2 秒，超过 10 分钟改为 5 秒。步骤或回合结束时，在写入最终事件的事务内删除该行；巡检清理遗留行。
  4. 读取：`GET …/turns/{turn}/step-output?item_id=&version=`，返回 `{version,text,truncated,updated_at}`，未变化返回 304；权限与 `/events` 相同。**只有展开且运行中的命令**每秒读取一次，页面隐藏时停止。
  5. 实时输出不计入服务端 `agent_turn_output_bytes`；最终输出照旧计入。
- **负载**【估算】：每个运行中的命令 ≤1 次写/秒，每个展开者 ≤1 次按主键读/秒；数据库最多增加“运行中命令数 × 8 KiB”。SQLite 只有一个连接，E3 按实时性设计 A13 的方法测量。若超标，先把写入间隔改为 2 秒。不经 SSE 推送：避免改动实时性 P1“只推送 `ai_events`”的约束，并且不展开就没有流量。
### 5.3 第 4 期：逐项停止
| CLI | 依据 | 条件 |
|---|---|---|
| Claude | 本机 2.1.358 程序含 `stop_task` 控制请求字样；参数和效果【未核实】 | 夹具证明只停一项且回合继续 |
| Codex | 后台终端：`thread/backgroundTerminals/terminate`，仅实验模式【模式】；子智能体：`turn/interrupt` 可指定线程，对子线程的效果【未核实】 | 同上；且启用实验能力不改变其他事件 |
| ACP、Pi | 没有逐项停止 | 永不显示 |
- 实现前提：Claude 收到第二个 `control_response` 会判为初始化失败（`R/protocol.rs:662-668`），Codex 收到未知响应编号会使回合失败（`:527`），两处须先支持独立编号。
- 协商 `supports_agent_step_stop` 后才发送 `Input::StopStep{item_id}`（`Input` 是封闭枚举）。接口 `POST …/turns/{turn}/step-stops`，权限与停止回合相同；不可停返回 409。跨节点沿用执行循环的 500 ms 读取，在 `ai_turns` 增加可空列 `step_stops TEXT`。
- 只有 CLI 确认后才显示“已停止”；10 秒未确认显示“未确认已停止，可停止整个回合”。
### 5.4 兼容
| 组合 | 行为 |
|---|---|
| 新网页 → 旧服务端或旧 Runner；App | 缺字段按第 3 节规则显示“未上报”；无实时输出、无逐项停止。App 自行实现第 3 节，第 3、4 期接口可选用 |
| 旧网页、旧 App → 新服务端 | `/live`、`/events`、序号规则不变；新增字段被忽略 |
| 新 Runner → 旧服务端 | 可选字段被忽略；没有 `live_output` 就不发新事件 |
## 6. 数据模型（第 3、4 期，开工前独立评审）
| 字段 | 类型 | 必填 | 默认 | 约束 |
|---|---|---|---|---|
| turn_id、item_key | BIGINT、VARCHAR(64) | 是 | 无 | 联合主键；`item_key` 为 `item_id` 的 SHA-256 十六进制 |
| workspace_id、conversation_id | BIGINT | 是 | 无 | 与回合一致 |
| body | TEXT | 是 | 无 | 已脱敏，≤8 KiB |
| truncated、version | BOOLEAN、BIGINT | 是 | false、1 | 丢过旧行；每次写入加 1 |
| created_at、updated_at | BIGINT | 是 | 无 | UTC 毫秒 |
| created_by、updated_by | BIGINT | 是 | 0 | 0 为系统 |
```sql
CREATE TABLE ai_step_outputs (turn_id BIGINT NOT NULL, item_key VARCHAR(64) NOT NULL, workspace_id BIGINT NOT NULL,
  conversation_id BIGINT NOT NULL, body TEXT NOT NULL, truncated BOOLEAN NOT NULL DEFAULT FALSE,
  version BIGINT NOT NULL DEFAULT 1, created_at BIGINT NOT NULL, created_by BIGINT NOT NULL DEFAULT 0,
  updated_at BIGINT NOT NULL, updated_by BIGINT NOT NULL DEFAULT 0, PRIMARY KEY (turn_id, item_key));
CREATE INDEX idx_ai_step_outputs_conversation ON ai_step_outputs (conversation_id);
CREATE INDEX idx_ai_step_outputs_updated ON ai_step_outputs (updated_at);
ALTER TABLE ai_turns ADD COLUMN step_stops TEXT NULL; -- 第 4 期
```
无条件唯一索引，三库写法相同。down：删表（只有临时内容）、删列。随会话物理删除。
## 7. 分期与分工
| 期 | 内容 | 文件归属 | 时机 |
|---|---|---|---|
| E1a | 纯函数、`kinds.json`、样例、TS 测试 | 新文件 `W/execution-view.ts`、`fixtures/execution-view/` | 立即，可与所有包并行；冻结后 App 开始移植 |
| E1b | 分组行、步骤详情、展开状态、面板位置、后台横条 | 新文件 `W/{ExecutionRows,BackgroundStrip,execution-open}`；改 `W/{StepRow,NodeTimeline,RunThreadPanel}.tsx` | E1a 后；这些不在实时性和队列的冲突文件中 |
| E1c | 接入与文案 | `W/Conversation.tsx`、`conversations.json` | **串行**：在实时性 P1 网页部分合并后，队列网页部分之前或之后，不同时改。E1 完成即可单独发布，每期可独立回退 |
| E2 | 5.1 | `R/protocol.rs`、`acp.rs`、`output.rs`、`crates/protocol/src/agent.rs` | 与实时性 P2 改同一文件，由同一代理负责或前后排队 |
| E3 | 5.2 | `S/step_output.rs`（新）、`S/run.rs`、迁移、`crates/protocol` | 实时性 P1 之后；迁移锁只由主代理注册 |
| E4 | 5.3 | `R/protocol.rs`、`S/run.rs` | E2、E3 之后；夹具不通过的 CLI 不做 |
| E5 | 按回合分页读取事件，已结束回合按需加载 | `C` 的 `history_page`、`W/use-live.ts` | 实时性 P3 之后；接口须保留现有连续序号读法 |
## 8. 验收测试
脚本均待新增；“须抓住”的错误实现应使测试失败，合并前验证一次。
| 编号 | 操作 | 通过条件 | 须抓住 | 期 |
|---|---|---|---|---|
| V1 | `npx vitest run src/features/conversations/execution-view.test.ts`；App 运行同一目录 | 第 3.7 节全部样例逐字段相同；打乱、重复后不变 | 按到达顺序归并；按事件计数 | E1 |
| V2 细节不减少 | 同一组事件，在改动前后收集运行中、已结束页面及弹窗可取得的字段 | 改动后包含改动前全部字段；已结束私聊可取得输出、退出码、耗时、差异、思考、完整命令 | 结束后只留摘要 | E1 |
| V3 不隐藏 | 收起时依次失败、等审批、提问、并行 5 步、停止回合 | 第 3.5 节内容可见；停止后没有旋转图标 | 只在标题显示数量 | E1 |
| V4 展开状态 | 展开后追加 200 条事件、决定审批、刷新、切换会话再返回 | 状态不变；其他用户登录后不沿用 | 用数组下标作键 | E1 |
| V5 阅读位置 | 在顶部、中部、底部展开和收起；期间追加 200 条事件；打开面板再返回 | 标题移动 ≤2 px；返回后会话位置误差 ≤8 px，焦点回到原行 | 展开后仍跟随到底部 | E1 |
| V6 规模 | 5000 步、单步 16 KiB 输出、1000 个子智能体 | 第 4.3 节目标；未展开时不请求输出全文 | 渲染隐藏内容 | E1 |
| V7 界面 | `npm run e2e -- test-execution-view-ui`：1440、900、390、320 宽，六种语言，字体 200%，仅键盘，读屏名称 | 全部操作可完成；触控区 ≥44 px；无整页横向滚动；`count` 为 0、1、2 时英文正确 | 固定单复数 | E1 |
| V8 Runner 事实 | 各 CLI 真实夹具；新旧 Runner 与服务端四种组合 | 5.1 各字段正确；旧组合正常运行；子线程审批可见并可回复 | 推测缺失字段 | E2 |
| V9 脱敏 | 工作树会话：根目录、工作目录、会话编号置于每个切点、行首尾、ANSI 之间、超长行、折行处 | 事件、输出接口、数据库、日志均不含任一秘密，也不含长度 ≥8 的秘密片段 | 先截断后脱敏 | E2、E3 |
| V10 实时输出 | 持续 10 分钟、每秒 1 MB 的命令；半行；进度条；断线重连；停止；杀服务端 | 新行 p95 ≤2.5 秒可见；表中每命令 1 行且 ≤8 KiB；`ai_events` 只多最终一条；结束后 0 行 | 每片段存一条事件 | E3 |
| V11 负载 | SQLite，5 个回合各 2 个命令，10 人展开，10 分钟；另在 PostgreSQL、MySQL 运行 | 无锁错误，续租不超时，普通接口 p95 ≤200 ms | 每次写入取工作空间锁 | E3 |
| V12 停止 | 每个支持的 CLI 同时运行 3 项，停 1 项，50 次；CLI 不响应；无权限者；旧 Runner | 只停该项，回合与另两项继续；不响应时不显示“已停止”；其余组合没有按钮，接口返回 403 或 409 | 发送后即显示成功 | E4 |
## 9. 待决定
| 编号 | 问题 | 建议 |
|---|---|---|
| X1 | 后台任务是否允许活过回合 | **本项不做**。它要求 Runner 常驻会话，影响目录锁、租约、工作树、审批归属和 Runner 升级，应单独立项；先如实显示“结果未知” |
| X2 | 结束后默认收成一行还是保持分组 | 收成一行，在正文上方，点开即全部；失败数留在外面 |
| X3 | 后台横条是否与页头“进行中”合并 | 不合并；上线两周后按使用情况再定 |
| X4 | 输出保存上限是否提高到 16 KiB 以上 | 不提高；只注明未保存的字节数。确有需要再存为文件 |
| X5 | 是否为 Claude 读取本机后台输出文件 | 不读；路径来自 CLI 文本且格式未承诺 |
| X6 | 是否启用 Codex 实验接口 | 仅 E4 且夹具通过后启用；否则不提供该项停止 |
## 10. 文案
写入 `src/shared/i18n/locales/conversations.json`，列序为 en-US、zh-CN、zh-TW、ja-JP、ko-KR、ms-MY。下表每格用换行分隔多个键，次序一致。带 `*` 的键存 `_one` 和 `_other` 两条，参数名固定为 `count`；英文两条不同，其余语言两条内容相同，以满足 App 生成脚本“六种非空、参数一致”的检查。网页由 i18next 按 `count` 选后缀；App 规则：英文且 `count==1` 用 `_one`，其余用 `_other`。多个数量用“ · ”连接，不写进同一句。“目录”复用现有 `directory`。日、韩、马来文为本文草拟，**待母语校对**。
| 键 | en-US | zh-CN | zh-TW | ja-JP | ko-KR | ms-MY |
|---|---|---|---|---|---|---|
| execCommands*<br>execBackground*<br>execSubagents*<br>execEdits*<br>execReads*<br>execSearches* | {{count}} command / commands<br>{{count}} background command / commands<br>{{count}} subagent / subagents<br>{{count}} edit / edits<br>{{count}} read / reads<br>{{count}} search / searches | {{count}} 个命令<br>{{count}} 个后台命令<br>{{count}} 个子智能体<br>修改 {{count}} 次<br>读取 {{count}} 次<br>搜索 {{count}} 次 | {{count}} 個命令<br>{{count}} 個背景命令<br>{{count}} 個子智慧體<br>修改 {{count}} 次<br>讀取 {{count}} 次<br>搜尋 {{count}} 次 | コマンド {{count}} 件<br>バックグラウンドコマンド {{count}} 件<br>サブエージェント {{count}} 件<br>編集 {{count}} 回<br>読み取り {{count}} 回<br>検索 {{count}} 回 | 명령 {{count}}개<br>백그라운드 명령 {{count}}개<br>하위 에이전트 {{count}}개<br>편집 {{count}}회<br>읽기 {{count}}회<br>검색 {{count}}회 | {{count}} arahan<br>{{count}} arahan latar<br>{{count}} sub-ejen<br>{{count}} suntingan<br>{{count}} bacaan<br>{{count}} carian |
| execWeb*<br>execMcp*<br>execPlatform*<br>execControl*<br>execOther*<br>execThoughts* | {{count}} web request / requests<br>{{count}} MCP call / calls<br>{{count}} platform operation / operations<br>{{count}} agent coordination step / steps<br>{{count}} other tool / tools<br>{{count}} thought / thoughts | 访问网页 {{count}} 次<br>{{count}} 次 MCP 调用<br>{{count}} 个平台操作<br>智能体协调 {{count}} 次<br>{{count}} 个其他工具<br>{{count}} 段思考 | 存取網頁 {{count}} 次<br>{{count}} 次 MCP 呼叫<br>{{count}} 個平台操作<br>智慧體協調 {{count}} 次<br>{{count}} 個其他工具<br>{{count}} 段思考 | Web アクセス {{count}} 回<br>MCP 呼び出し {{count}} 回<br>プラットフォーム操作 {{count}} 件<br>エージェント調整 {{count}} 回<br>その他のツール {{count}} 件<br>思考 {{count}} 件 | 웹 요청 {{count}}회<br>MCP 호출 {{count}}회<br>플랫폼 작업 {{count}}개<br>에이전트 조정 {{count}}회<br>기타 도구 {{count}}개<br>생각 {{count}}개 | {{count}} permintaan web<br>{{count}} panggilan MCP<br>{{count}} operasi platform<br>{{count}} langkah penyelarasan ejen<br>{{count}} alat lain<br>{{count}} pemikiran |
| execFailed*<br>execNoResult*<br>execWaiting*<br>execMoreRunning*<br>execOmitted* | {{count}} failed / failed<br>{{count}} without a result / without results<br>{{count}} needs you / need you<br>{{count}} more running / more running<br>{{count}} byte was not saved / bytes were not saved | {{count}} 个失败<br>{{count}} 个未返回结果<br>{{count}} 个等待处理<br>还有 {{count}} 个执行中<br>中间 {{count}} 字节未保存 | {{count}} 個失敗<br>{{count}} 個未傳回結果<br>{{count}} 個等待處理<br>還有 {{count}} 個執行中<br>中間 {{count}} 位元組未儲存 | 失敗 {{count}} 件<br>結果なし {{count}} 件<br>対応待ち {{count}} 件<br>ほか {{count}} 件実行中<br>途中の {{count}} バイトは未保存 | 실패 {{count}}개<br>결과 없음 {{count}}개<br>처리 대기 {{count}}개<br>{{count}}개 더 실행 중<br>중간 {{count}}바이트 저장 안 됨 | {{count}} gagal<br>{{count}} tanpa hasil<br>{{count}} menunggu tindakan<br>{{count}} lagi berjalan<br>{{count}} bait tidak disimpan |
| execAbout<br>execPartial<br>execNotReported<br>execBackgroundUnknown<br>execResultUnknown<br>execOutputLater | about {{time}}<br>Partly loaded; at least:<br>Not reported by this tool<br>Moved to background; status not reported<br>Reply ended; result unknown<br>Output appears when the command ends | 约 {{time}}<br>已加载部分，至少：<br>此工具未上报<br>已转入后台，状态未上报<br>回合已结束，结果未知<br>命令结束后显示输出 | 約 {{time}}<br>已載入部分，至少：<br>此工具未回報<br>已轉入背景，狀態未回報<br>回合已結束，結果未知<br>命令結束後顯示輸出 | 約 {{time}}<br>一部のみ読み込み済み。最低：<br>このツールは報告していません<br>バックグラウンドへ移動、状態は未報告<br>応答終了、結果は不明<br>出力はコマンド終了後に表示 | 약 {{time}}<br>일부만 로드됨, 최소:<br>이 도구가 보고하지 않음<br>백그라운드로 전환됨, 상태 미보고<br>응답 종료, 결과를 알 수 없음<br>명령이 끝나면 출력 표시 | kira-kira {{time}}<br>Dimuat sebahagian; sekurang-kurangnya:<br>Tidak dilaporkan oleh alat ini<br>Dipindahkan ke latar; status tidak dilaporkan<br>Balasan tamat; hasil tidak diketahui<br>Output dipaparkan selepas arahan tamat |
| execWaitingLine<br>execStillRunning<br>execStopAll<br>execOpenFull<br>execStopPending | Waiting for a complete line<br>Still running<br>Stopping the reply ends all of these<br>View full process<br>Stop not confirmed. You can stop the whole reply. | 等待完整一行<br>仍在运行<br>停止回合会结束全部任务<br>查看全过程<br>未确认已停止，可停止整个回合 | 等待完整一行<br>仍在執行<br>停止回合會結束全部任務<br>查看完整過程<br>未確認已停止，可停止整個回合 | 1 行分の出力を待機中<br>実行中<br>応答を停止するとすべて終了します<br>全過程を表示<br>停止を確認できません。応答全体を停止できます | 한 줄이 완성되기를 기다리는 중<br>계속 실행 중<br>응답을 중지하면 모두 종료됩니다<br>전체 과정 보기<br>중지가 확인되지 않았습니다. 응답 전체를 중지할 수 있습니다 | Menunggu baris lengkap<br>Masih berjalan<br>Menghentikan balasan menamatkan semuanya<br>Lihat proses penuh<br>Henti belum disahkan. Anda boleh menghentikan seluruh balasan. |
## 11. 评审维度
| 维度 | 内容 |
|---|---|
| 事实来源；本期范围 / 不做范围 | 用户 2026-12-26 要求与第 2 节代码；E1–E5 / 后台任务跨回合、终端交互、MCP 应用、工作流内部执行、原生 App 布局 |
| 灰度策略；版本兼容；是否依赖三方；配置来源 | 按期发布，E3、E4 按 Runner 能力开放；兼容升级；依赖各 CLI 上报，缺失即写明；上限为代码常量，不新增设置 |
| 流程闭环；状态操作；状态覆盖；异常覆盖 | 步骤状态见 3.3；停止：可用→等待确认→已停止或未确认，不可逆；未知状态按原文显示；空回合不显示；读取失败可重试且保留已有内容 |
| 操作记录；删除保留；权限规则 | 查看不记录，逐项停止记录操作者、回合、步骤编号，不含命令正文；实时输出用后即删，事件沿用现有规则；查看沿用会话可见性，停止与停止回合相同，工作空间隔离 |
| 计算逻辑；校验规则；字段联动；模式差异 | 第 3 节，无金额；`item_id` 1–256 字符；目录、停止按钮随 Runner 字段出现；私聊、群聊、面板用同一分组，归档会话只读 |
| 数据模型；时间审计；索引设计；SQL示例；影响历史数据 | 第 6 节；E1、E2 不改库；历史事件直接适用，缺失字段显示未上报 |
| 影响核心流程；逻辑冲突；文案完整 | E1、E2 仅改显示与事实采集，审批只新增子线程；取代 `mergeReads`；后台横条与排队卡片共用高度上限；文案见第 10 节，三种语言待校对 |
| 可测试性；验收追踪；响应式交付；模糊描述 | 第 8 节：分组 V1，细节 V2，不隐藏 V3，位置 V4–V5，规模 V6，布局 V7（产出截图），Runner V8–V12；设计稿暂缺；无模糊用语 |
