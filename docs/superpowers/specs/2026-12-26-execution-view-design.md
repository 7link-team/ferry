# 执行过程显示设计（T135）
日期：2026-12-26 ｜ 状态：**第二轮阻断项已修订并通过独立静态复核；未实现** ｜ 关联：[实时性](2026-12-26-conversation-realtime-design.md)、[消息队列](2026-12-26-conversation-queue-design.md)、[执行树](2026-12-03-live-execution-tree-design.md)
- **代码基线**：`feat/mobile-worktree-notifications` 的 `634fdf4b`。缩写：`R/`=`crates/runner/src/agent/`，`S/`=`crates/server/src/conversations/`，`C`=`crates/server/src/conversations.rs`，`W/`=`src/features/conversations/`。
- **证据标记**：无标记为读码得出；【夹具】仓库内真实 CLI 记录；【模式】本机 `codex-cli 0.179.0` 导出的接口模式；【未核实】没有运行证据，实施前须实测。没有运行过 Ferry 或任何模型。Orca 只作行为参考，不抄代码。评审原文 `%LOCALAPPDATA%/ferry-verification/design-review/execution-view.md`，第 9 节用其编号。
## 1. 结论
- 首要规则：**今天看得到的内容不得消失**。外层把两段文字之间的步骤合并成带数量的行，点开是 Ferry 现有的逐步详情，并补上完整命令等目前看不到的内容。逐项去向见 4.1，并作为验收测试。
- 等人处理、正在执行、最近完成（含输出）、失败的步骤始终露在外面。回合结束后收成一行，下面最多保留 3 条失败。
- 分组是**不依赖界面的纯函数**，网页（TypeScript）和 App（Dart）各实现一份，用同一组 JSON 样例验证；函数只返回种类和数量，不返回文字或翻译键。
- 第 1 期只改网页，修好现有缺口：**私聊回合结束后，命令输出、耗时、思考在页面上没有入口**（2.3）。
- **后台任务今天不能活过回合**：回合结束时 Runner 结束 CLI 进程组。后台命令是否仍在运行今天无从得知，第 1 期只写“状态未上报”，不写“运行中”或“已完成”。
- 逐项停止不在本设计内，留作以后单独的事项；现有“停止”仍停止整个回合。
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
| 后台命令 | 启动时立即返回，被记为“完成”，之后的 `system/task_*` 消息**全部忽略**（`:816`）；这些消息含 `is_backgrounded`、`task_id`、状态【夹具】；现有夹具里 `is_backgrounded` 全为 `false`，没有真实后台样本 | 后台终端接口仅在实验模式中【模式】；Ferry 未启用 | 不上报；Grok 的扩展通知被忽略（`acp.rs:70`） | 无 |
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
### 2.4 由其他事项处理
- **T138（Codex 子智能体审批）**：子线程的审批请求在检查请求编号之前就落入空分支（`R/protocol.rs:542-556` 早于 `:578`），不显示也不回复。转给 T138 的评审意见：子线程结束时清除其未决审批，否则主回合会因 `:628-631` 失败；`Approval` 需可选 `parent_item_id`。第 3 节已支持该字段。
- **T139（先截断后脱敏）**：Runner 先截断（`R/output.rs:8-31`），服务端只替换完整路径（`S/worktrees.rs:1493-1498`），切点处会残留半截路径。由 worktree 负责人处理，本设计不改 `clip_output`，所需接口见 5.1。
- 在本设计第 2 期修正：Codex 的 `wait`、`sendInput` 把子线程改挂到自己名下（`:370-376` 用 `insert` 覆盖），同一子智能体的步骤被拆开。
### 2.5 回合结束后的后台命令
收到结束消息后，Runner 关闭输入，正常完成时等待最多 2 秒，然后结束整个进程（Windows 用作业对象，Unix 用进程组，`R/mod.rs:984-1010`）；停止、超时则不等待。Unix 上自建进程组的子进程能否逃逸【未核实】。因此后台命令在回合结束后仍写“状态未上报”，不写“已完成”，也不写“已终止”。
## 3. 分组模型（网页与 App 共用）
分两步，都不读时钟、不存储、不翻译、不修改输入：`buildIndex(input) -> index` **每回合一次**，完成去重、合并、归属、状态与分别计数；`nodeView(index,node_id,names) -> view` 由索引推出某个节点的显示内容。样例对两步的组合求值。根视图的 `node_id` 为 `turn:<turn.id>`，本节样例均使用 `turn:1`。所有以编号或名称为键的表用 `Map`（TypeScript），不用普通对象，避免名为 `constructor` 的工具命中继承属性。
### 3.1 输入
全部来自现有接口，字段名保持原样，未知字段忽略。活动状态为 `queued,running,stopping,held,waiting`，其余为已结束；下文“活动”指回合处于活动状态。
| 字段 | 来源 | 缺失时 |
|---|---|---|
| `turn.id,state,decisions` | 会话详情 | `decisions` 为 `{}` |
| `events[]`：`sequence,turn_id,created_at,event`；`event` 含 `type,item_id,name,state,input,output,duration_ms,parent_item_id,text,replace,steer_id,request_id,tool,allowed,call,result` | `/live`、`/events`、推送 | 空数组 |
| `has_more` | **该回合**可能还有未读事件：从开始读取到读完最后一页为真；上次读完时已结束的回合保持为假。`useLive` 须新增返回此值 | `false` |
| `nodes[]`：`id,agent_name` | `/live`、`/runs` | 名称依次取 `input.subagent_type`、`description`、工具名 |
| 第 2 期：`event.tool_kind,workdir,background` | 新 Runner | 用 3.2，不推测 |
### 3.2 种类
有已知的 `tool_kind` 时采用；否则按名称**精确、区分大小写**匹配；都不符合归 `other` 并显示原名。ACP 在第 2 期前几乎都归 `other`，不从标题猜测。对应表存为样例目录的 `kinds.json`，两端都读它核对。
| 种类 | Claude | Codex | ACP `kind`（第 2 期） |
|---|---|---|---|
| `command` | `Bash`,`PowerShell` | `commandExecution` | `execute` |
| `background_command` | 上一行且 `input.run_in_background===true`，或有 `background` | 仅 `background` | 不上报 |
| `subagent` | `Task`,`Agent` | `spawnAgent` | 不上报 |
| `agent_control`（不算子智能体） | `TaskStop`,`TaskOutput`,`BashOutput`,`KillShell`,`SendMessage` | `sendInput`,`resumeAgent`,`wait`,`closeAgent`,`sendMessage`,`followupTask`,`interruptAgent`,`listAgents` | 无 |
| `read`；`search`；`web` | `Read`；`Glob`,`Grep`；`WebFetch`,`WebSearch` | 前两类经命令完成，计为命令；`web` 不上报 | `read`；`search`；`fetch` |
| `edit` | `Edit`,`MultiEdit`,`Write`,`NotebookEdit` | `fileChange` | `edit`,`delete`,`move` |
| `platform`；`mcp` | `mcp__ferry__ferry_*`、`ferry_*`；其余 `mcp__*` | 第 2 期前都是 `mcpToolCall`，归 `mcp` | 同名规则；不上报 |
| `thinking` | `thinking` | `thinking` | `think` |

请求另有 `approval`（CLI 审批）、`question`（`ferry_ask_user`）两类，不计入数量；`ferry_` 开头的审批和所有平台结果归 `platform`。
### 3.3 合并规则（buildIndex）
1. **顺序**：只取本回合事件，按 `sequence` 升序，相同序号取第一条。键带前缀：工具 `t:<item_id>`，请求 `r:<request_id>`，文字 `m:<item_id>:<段号>`，插话 `s:<steer_id>`（没有时 `s:#<sequence>`，同一编号后到的状态覆盖先到的）。没有编号的工具、文字、请求事件忽略。
2. **步骤**：一个 `item_id` 是一个步骤，与事件条数无关；重新执行有新编号，算两个；一次 `fileChange` 含多个文件算一次。非空新值覆盖旧值；名称 `tool` 不覆盖已有名称；`parent_item_id` 取第一个非空值；`output_sequence` 取最后一条带输出的事件。
3. **步骤状态**：空、`running`、`started` 为 `running`；`finished,completed` 为 `finished`；`failed,error` 为 `failed`；其他值为 `unknown`，原文存入 `raw_state` 并照原文显示。先读取 `event.output.exit_code`，非 0 归为 `failed`，再锁定首个完成或失败的终态。非终态可被后来的值覆盖。
4. **回合已结束**：仍是 `running` 的步骤，`has_more` 为真时为 `loading`（正在载入，不露出、不计入异常），为假时为 `unknown`（未返回结果）。
5. **归属**：父步骤由 `parent_item_id` 决定，不使用节点的 `parent`。父步骤缺失时生成占位子智能体（`placeholder`，序号取首个子步骤，计为 1）。沿父链遇到环时，**环中序号最小的成员**改为没有父级；自己指向自己同样处理。
6. **后台**：下列任一成立则 `background:true`：`input.run_in_background===true`；有 `background` 字段；子智能体自身到终态后其后代仍有事件；名称为 `spawnAgent`（其完成只表示已启动，【未核实】）。后台项启动失败为 `failed`；启动完成后，活动期间有子步骤在运行或等待则为 `running`，否则为 `not_reported`，回合结束后仍为 `not_reported`。占位子智能体同样处理。第 2 期有 `background.state` 时以它为准，`stopped` 记为 `unknown` 并保留原文。
7. **请求**：审批、`decision_sent`、平台结果共用 `request_id`，**合成一个步骤**，序号取首个事件；决定以 `turn.decisions` 为先，其次 `decision_sent.allowed`；单独的 `decision_sent` 忽略。状态依次判断：①有审批且未决定（提问即使已有平台结果也按此判断）：回合为 `running` 且无 `resolved` 则 `waiting`，有 `resolved` 则 `finished`，否则 `undecided`；②有平台结果：`ok===false` 或 `status>=400` 为 `failed`，否则 `finished`；③已决定的 CLI 审批为 `finished`；④平台操作尚无结果：活动期间 `running`，结束后按第 4 条。
8. **平台记录**：平台请求与平台工具步骤没有共同编号。两种记录分别计数和展示。按相同 `request_id` 合并请求，按相同 `item_id` 合并工具。提问不计入平台请求。保留每条失败记录及入口，失败数按记录统计。平台请求行仍沿用 `kind:platform`，计数依据 `r:` 和 `t:` 键分别记入 `platform_request` 和 `platform`。
9. **文字**：同一父级、同一 `item_id` 为一项，由一段或多段组成。文字行键在节点内唯一，索引与缓存以回合、节点和行键的元组定位。
   - 追加：空文字忽略；接在该项最后一段之后。仅当 `item_id` 恰为 `assistant`（ACP 回退值）且该段之后同一节点首次插入步骤、请求或插话时，另起一段。已有记录的状态更新不触发切段。
   - 整段替换：该项只有一段则就地换内容、**位置不变**；没有则新建；有多段时，内容等于各段相连则不变，否则全部放入第一段并删除其余。
   - 只含空格、制表、回车、换行的段**不显示、不隔断**，内容保留；位置取首次变为非空白时的序号，被替换为空白后重新计算。
10. **耗时**：有 `duration_ms` 记 `reported`；否则开始与终态是两条事件时取 `created_at` 之差，记 `measured`，界面加“约”；其余为空。后台项和请求不给耗时。节点为回合时 `elapsed_ms` 是首个事件到 `finished` 事件之差；缺 `finished` 或 `has_more` 为真则为空，界面省略该段。
审批与提问卡片复用现有决定列表、可操作条件与权限；组内状态只决定步骤的呈现。提问分类优先于平台工具名称匹配。
### 3.4 分行（nodeView）
- 只含该节点的直接子项；没有父级的请求归回合。界面行按序号排列；文字和插话各自成行，并把其余内容隔成**段**。`decisions` 中等待处理但没有事件的项排在最后，各自成行，`sequence` 为空，按编号的 UTF-16 码元升序（JS `<`、Dart `compareTo`）。
- 一段内分三类：`background`（后台命令）、`subagents`、`activity`（其余）。某类中审批和提问以外的步骤达到 2 个才成组；不足时逐行显示，所以“一个命令加它的审批”是两行，不成组。各行按首项序号排列；审批不隔断段。
- 组编号 `g:<node_id>|<段内首项键>|<类型>`，后续事件不会改变它。组内按时间排列。
- 数量按固定次序输出：命令、修改、读取、搜索、网页、MCP、平台工具、平台请求、智能体协调、其他、思考、子智能体、后台命令。`failed`、`unknown` 只计直接子项；`failed_inside` 计**全部后代**中的失败步骤，显示在组标题和子智能体行上。
- 组状态取首个出现者：`waiting,running,failed,unknown,not_reported,loading`，否则 `finished`。
- 每组露出 `pinned`：①全部 `waiting`；②最近开始的 3 个 `running`，余数 `more_running`；③活动期间，该节点最近到终态的一个步骤，在所属组露出（不含思考、审批、提问）；④排除③后，选最近 3 个 `failed` 或 `unknown`，余数 `more_failed`。②④按首序号选取，③按终态序号选取。合并去重后按步骤首序号升序显示。
- 回合结束后，`failed_rows` 取该节点与全部后代最近 3 条失败记录，按终态序号选取，再按终态序号升序显示，元素为 `{node_id,step_id}`。其余条数存 `failed_more`。
- 子智能体步骤给出 `current`：最近开始且仍运行的直接子步骤。`children` 是直接子步骤数。
### 3.5 输出
`rows` 的元素：`{type:text,id,sequence,text}`、`{type:steer,id,sequence,text,state}`、`{type:step,id,sequence}`、`{type:group,id,group,sequence,state,steps,pinned,more_running,more_failed,counts,failed,failed_inside,unknown}`。
`steps` 是“键→步骤”，只含该节点的直接子项：`kind,name,agent_name,title,state,raw_state,sequence,started_at,finished_at,duration_ms,duration_source,exit_code,output_sequence,output_truncated,node_id,children,current,failed_inside,placeholder,background,decision,workdir`。`title` 不截断、不翻译：输入为字符串取其本身；子智能体取 `description`、`prompt`；否则依次取 `command`（数组以空格相连）、`file_path`、`path`、首个字符串值（跳过纯数字键）；请求取 `method path`，CLI 审批取 `command`；思考为空。`node_id` 仅子智能体或有子步骤者给出。
视图另有 `version:1,node_id,found,partial`（等于 `has_more`）、`waiting`、`counts,failed,failed_inside,unknown,failed_rows,failed_more,elapsed_ms`，以及仅回合节点给出的 `active`（全部层级中运行中或 `not_reported` 的子智能体和后台命令，仅活动期间）与 `subagents`（`{node_id,parent,step}`，全部层级，供面板导航）。找不到节点时 `found:false`，其余取默认值。
**默认值**：数字计数为 0，数组和表为空，`found` 为真，其他布尔为假，`name,title,text` 为空串，其余为空值。样例的 `expected` 可省略等于默认值的字段，测试比对时按默认值补齐，**多出的非默认字段算失败**。
### 3.6 难例的期望输出
样例目录 `src/features/conversations/fixtures/execution-view/`，每例 `{name,input,expected}`；App 从 `mobile/` 以 `../src/…` 读取，两端遍历全部文件（跳过 `kinds.json`），App 的 CI 触发路径须含此目录。下列为定稿内容，编码前先入库；期望值按规则人工核对，并用仓库外的独立草稿程序核对过一次，**不得由正式实现生成**。
约定：回合编号 `1`；事件序号为 1、2、3…；`created_at`＝序号×1000；`T(x,状态)` 为工具事件，`Bash` 等为名称，`^y` 表示父级；`expected` 省略默认值以及可直接推出的 `started_at,finished_at`（入库文件须写全）。
```text
acp-text   completed: 文字 assistant"A"; T(c1,running,ls); 文字 assistant"\n"; T(c1,completed,tool); 文字 assistant"B"; 文字 assistant"C"
 {"rows":[{"type":"text","id":"m:assistant:0","sequence":1,"text":"A"},{"type":"step","id":"t:c1","sequence":2},{"type":"text","id":"m:assistant:1","sequence":5,"text":"\nBC"}],"steps":{"t:c1":{"sequence":2,"kind":"other","name":"ls","state":"finished","duration_ms":2000,"duration_source":"measured"}},"counts":{"other":1}}
blank-and-late-text   completed: 文字 m1""; T(c1,finished,Bash); 文字 m1" "; T(c2,finished,Bash); 替换 m1"Done"; T(c3,finished,Bash); 替换 m1"Done."
 {"rows":[{"type":"group","id":"g:turn:1|t:c1|activity","group":"activity","sequence":2,"state":"finished","steps":["t:c1","t:c2"],"counts":{"command":2}},{"type":"text","id":"m:m1:0","sequence":5,"text":"Done."},{"type":"step","id":"t:c3","sequence":6}],"steps":{"t:c1":{"sequence":2,"kind":"command","name":"Bash","state":"finished"},"t:c2":{"sequence":4,"kind":"command","name":"Bash","state":"finished"},"t:c3":{"sequence":6,"kind":"command","name":"Bash","state":"finished"}},"counts":{"command":3}}
platform-approval-failed   running, decisions q1=true: T(p1,running,mcp__ferry__ferry_request); 审批 q1 ferry_request{POST /pipelines}; 决定 q1 true; 结果 q1{status:500,ok:false}; T(p1,failed)
 {"rows":[{"type":"group","id":"g:turn:1|t:p1|activity","group":"activity","sequence":1,"state":"failed","steps":["t:p1","r:q1"],"pinned":["t:p1","r:q1"],"counts":{"platform":1,"platform_request":1},"failed":2}],"steps":{"t:p1":{"sequence":1,"kind":"platform","name":"mcp__ferry__ferry_request","state":"failed","duration_ms":4000,"duration_source":"measured"},"r:q1":{"sequence":2,"kind":"platform","name":"ferry_request","title":"POST /pipelines","state":"failed","decision":true,"output_sequence":4}},"counts":{"platform":1,"platform_request":1},"failed":2}
platform-many   completed: T(p1,running,同上); T(p2,running,同上); 结果 q1{status:200}; T(p1,finished); 结果 q2{status:200}; T(p2,finished); 结果 q3{status:404}（均无 call）
 {"rows":[{"type":"group","id":"g:turn:1|t:p1|activity","group":"activity","sequence":1,"state":"failed","steps":["t:p1","t:p2","r:q1","r:q2","r:q3"],"pinned":["r:q3"],"counts":{"platform":2,"platform_request":3},"failed":1}],"steps":{"t:p1":{"sequence":1,"kind":"platform","name":"mcp__ferry__ferry_request","state":"finished","duration_ms":3000,"duration_source":"measured"},"t:p2":{"sequence":2,"kind":"platform","name":"mcp__ferry__ferry_request","state":"finished","duration_ms":4000,"duration_source":"measured"},"r:q1":{"sequence":3,"kind":"platform","state":"finished","output_sequence":3},"r:q2":{"sequence":5,"kind":"platform","state":"finished","output_sequence":5},"r:q3":{"sequence":7,"kind":"platform","state":"failed","output_sequence":7}},"counts":{"platform":2,"platform_request":3},"failed":1,"failed_rows":[{"node_id":"turn:1","step_id":"r:q3"}]}
finished-has-more   completed, has_more: T(c1,running,Bash)
 {"partial":true,"rows":[{"type":"step","id":"t:c1","sequence":1}],"steps":{"t:c1":{"sequence":1,"kind":"command","name":"Bash","state":"loading"}},"counts":{"command":1}}
unknown-states   cancelled: T(c1,started,Bash); T(c2,cancelled,Bash); finished 事件
 {"rows":[{"type":"group","id":"g:turn:1|t:c1|activity","group":"activity","sequence":1,"state":"unknown","steps":["t:c1","t:c2"],"pinned":["t:c1","t:c2"],"counts":{"command":2},"unknown":2}],"steps":{"t:c1":{"sequence":1,"kind":"command","name":"Bash","state":"unknown"},"t:c2":{"sequence":2,"kind":"command","name":"Bash","state":"unknown","raw_state":"cancelled"}},"counts":{"command":2},"unknown":2,"elapsed_ms":2000}
cycle-and-self   completed: T(a,finished,Agent)^b; T(b,finished,Agent)^a; T(c,finished,Agent)^c
 {"rows":[{"type":"group","id":"g:turn:1|t:a|subagents","group":"subagents","sequence":1,"state":"not_reported","steps":["t:a","t:c"],"counts":{"subagent":2}}],"steps":{"t:a":{"sequence":1,"kind":"subagent","name":"Agent","agent_name":"Agent","state":"not_reported","background":true,"children":1,"node_id":"sub:1:a"},"t:c":{"sequence":3,"kind":"subagent","name":"Agent","agent_name":"Agent","state":"finished","node_id":"sub:1:c"}},"subagents":[{"node_id":"sub:1:a","parent":"turn:1","step":"t:a"},{"node_id":"sub:1:b","parent":"sub:1:a","step":"t:b"},{"node_id":"sub:1:c","parent":"turn:1","step":"t:c"}],"counts":{"subagent":2}}
background-command   running: T(c1,running,Bash,{command:"npm run dev",run_in_background:true}); T(c1,finished,输出"…with ID: x")
 {"rows":[{"type":"step","id":"t:c1","sequence":1}],"steps":{"t:c1":{"sequence":1,"kind":"background_command","name":"Bash","title":"npm run dev","state":"not_reported","background":true,"output_sequence":2}},"active":["t:c1"],"counts":{"background_command":1}}
background-subagent   running: T(s1,running,Agent,{subagent_type:"explorer",description:"map"}); T(s1,finished); T(k1,running,Bash)^s1
 {"rows":[{"type":"step","id":"t:s1","sequence":1}],"steps":{"t:s1":{"sequence":1,"kind":"subagent","name":"Agent","agent_name":"explorer","title":"map","state":"running","background":true,"children":1,"current":"t:k1","node_id":"sub:1:s1"}},"active":["t:s1"],"subagents":[{"node_id":"sub:1:s1","parent":"turn:1","step":"t:s1"}],"counts":{"subagent":1}}
nested-failure   running: T(s1,running,Agent,同上); T(s2,running,Agent,同上)^s1; T(k1,failed,Bash,exit 2)^s2; T(k2,running,Read,{file_path:"a.rs"})^s2; T(s3,running,Agent,同上)
 {"rows":[{"type":"group","id":"g:turn:1|t:s1|subagents","group":"subagents","sequence":1,"state":"running","steps":["t:s1","t:s3"],"pinned":["t:s1","t:s3"],"counts":{"subagent":2},"failed_inside":1}],"steps":{"t:s1":{"sequence":1,"kind":"subagent","name":"Agent","agent_name":"explorer","title":"map","state":"running","children":1,"current":"t:s2","failed_inside":1,"node_id":"sub:1:s1"},"t:s3":{"sequence":5,"kind":"subagent","name":"Agent","agent_name":"explorer","title":"map","state":"running","node_id":"sub:1:s3"}},"active":["t:s1","t:s2","t:s3"],"subagents":[{"node_id":"sub:1:s1","parent":"turn:1","step":"t:s1"},{"node_id":"sub:1:s2","parent":"sub:1:s1","step":"t:s2"},{"node_id":"sub:1:s3","parent":"turn:1","step":"t:s3"}],"counts":{"subagent":2},"failed_inside":1}
running-pins   running, decisions q1=null(Bash),q0=null(Write): T(c1…c5,running,Bash); T(c1,finished); T(c2,failed); 审批 q1 Bash{command:"rm x"}
 {"rows":[{"type":"group","id":"g:turn:1|t:c1|activity","group":"activity","sequence":1,"state":"waiting","steps":["t:c1","t:c2","t:c3","t:c4","t:c5","r:q1"],"pinned":["t:c2","t:c3","t:c4","t:c5","r:q1"],"counts":{"command":5},"failed":1},{"type":"step","id":"r:q0","sequence":null}],"steps":{"t:c1":{"sequence":1,"kind":"command","name":"Bash","state":"finished","duration_ms":5000,"duration_source":"measured"},"t:c2":{"sequence":2,"kind":"command","name":"Bash","state":"failed","duration_ms":5000,"duration_source":"measured"},"t:c3":{"sequence":3,"kind":"command","name":"Bash","state":"running"},"t:c4":{"sequence":4,"kind":"command","name":"Bash","state":"running"},"t:c5":{"sequence":5,"kind":"command","name":"Bash","state":"running"},"r:q1":{"sequence":8,"kind":"approval","name":"Bash","title":"rm x","state":"waiting"},"r:q0":{"sequence":null,"kind":"approval","name":"Write","state":"waiting"}},"waiting":["r:q1","r:q0"],"counts":{"command":5},"failed":1}
running-last-output   running: T(c1…c3,running,Bash); T(c1,finished); T(c2,finished); T(h1,finished,thinking,输出"x")
 {"rows":[{"type":"group","id":"g:turn:1|t:c1|activity","group":"activity","sequence":1,"state":"running","steps":["t:c1","t:c2","t:c3","t:h1"],"pinned":["t:c2","t:c3"],"counts":{"command":3,"thinking":1}}],"steps":{"t:c1":{"sequence":1,"kind":"command","name":"Bash","state":"finished","duration_ms":3000,"duration_source":"measured"},"t:c2":{"sequence":2,"kind":"command","name":"Bash","state":"finished","duration_ms":3000,"duration_source":"measured"},"t:c3":{"sequence":3,"kind":"command","name":"Bash","state":"running"},"t:h1":{"sequence":6,"kind":"thinking","name":"thinking","state":"finished","output_sequence":6}},"counts":{"command":3,"thinking":1}}
```
另需入库：`codex-kinds`、`codex-wait`、`unknown-kind`、`empty`、`exit-code`、`retry`、`failed-more-than-three`、`approval-decided`（决定前后组编号相同）、`single-command-approval`、`question`、`missing-parent`、`missing-fields`、`terminal-then-running`、`subagent-node`、`node-not-found`、`constructor-name`、`steer-state`、`many-steps`（`generate:{count:5000,template}`，`{n}` 换为序号，只比对 `counts` 和行数）。两端另做通用检查：把每例事件打乱并随机重复，输出不变。
### 3.7 缓存
- 索引键：回合编号、回合状态、`decisions` 内容、去重后的事件条数、首末序号、`has_more`。条数能识别“中间补上缺口”；同一序号的内容不会改变。视图键：索引、`node_id`、名称。已结束回合命中缓存不重算；会话切换时清空。
- 新事件序号都大于末序号时可在索引上续算，结果必须与重算相同；否则重算。
## 4. 界面（第 1 期）
### 4.1 今天的细节去了哪里（即验收 V2 的核对表）
“露出”指不点击就能看到；“一次”“两次”为点击次数。桌面与手机的输出默认展开规则沿用今天。
| 今天可见 | E1 运行中 | E1 结束后 |
|---|---|---|
| 正文、插话及先后次序 | 露出，次序相同 | 正文露出；与步骤交错的次序一次（文字以一行摘录显示，点击看全文，避免与正文重复） |
| 工具名、80 字摘要、状态 | 等待、执行中（最近 3 个）、最近完成、失败（最近 3 个）露出；其余一次。新增完整命令 | 失败最近 3 个露出；其余一次（今天私聊只能在弹窗中看到名称、参数、状态） |
| 输出预览（桌面默认展开） | **最近完成的步骤露出**；更早的成功步骤一次 | 两次以内；私聊今天看不到 |
| 差异、耗时、非 0 退出码 | 随所在步骤；失败的露出 | 同左；私聊今天看不到 |
| “展开全部输出” | 步骤内 | 步骤内 |
| 思考首行及全文 | 一次、两次；标题计数 | 同左；私聊今天看不到 |
| 审批、提问卡片 | 露出 | 未决定的审批卡片、提问卡片露出，与今天相同 |
| 200 步以前的步骤 | 组内“显示更多”，每次 100 步 | 同左 |
| 每个子智能体的当前步骤、步数、状态 | 露出：执行树行和子智能体行都显示工具名、摘要、步数 | 步数在执行树面板与子智能体行 |
| 执行树：**私聊有子智能体时、群聊始终** | 保留，不变 | 保留“执行完成”行，不变 |
| 右侧面板：树、步骤、插话、排队、停止、重新指派 | 保留，步骤用同一分组 | 保留 |
| “执行详情”弹窗：参数、原始数据、平台结果、决定、用量 | 保留 | 保留 |
| 页头“进行中”、回合状态、失败原因 | 保留 | 保留 |
| 面板中合并的读取（今天不显示文件名） | 逐个列出 | 逐个列出 |

合并必然带来的唯一变化是：运行中“更早的成功步骤”及其思考由露出变为点一次，这是用户要求的合并本身。桌面用户可在组上点开，状态会保留；是否另加“始终全部展开”见 X3。
### 4.2 组、详情与子智能体
- **结束后**：正文上方一行分别显示本层失败及内部失败数量。下方露出最多 3 条失败记录，每条可定位到该步骤所在节点，更多记录显示数量，展开可查看完整时间线。耗时来自 `elapsed_ms`，缺值时省略；`partial` 时显示“已加载部分，至少：”。
- **每种步骤**都显示：完整输入（可复制，非命令类显示全部参数）、开始时间、状态、耗时、输出、差异。命令另有退出码，没有则写“此工具未上报”；有 `workdir` 才显示目录。中间被截断时，第 2 期前沿用输出正文里的省略标记，之后写“中间 N 字节未保存”，不写“全部”。
- **子智能体行**：名称、当前步骤、步数、内部失败数；展开显示任务、最近 3 步、结果（步骤输出，没有则取其最后一段文字）。“查看全过程”打开现有面板；面板的子智能体列表取自 `subagents`，不再依赖服务端节点，因此没有内部步骤或嵌套的子智能体也能打开；事件未载入的回合仍用服务端节点。`openRun` 接受这两种来源的编号。
- **后台横条**：输入框上方、排队卡片之上，仅当 `active` 非空时出现，例如“1 个子智能体执行中 · 1 个后台命令：已在后台启动，状态未上报”。展开为列表，点击跳到该步骤；没有停止按钮。收起 44 px，展开不超过 30% 屏高，与排队卡片合计不超过 45%。
### 4.3 展开状态、位置与规模
- 展开记录按“用户＋会话”存 `sessionStorage` 一项，最多 200 个“回合、节点、行键”元组，超出删最早的。没有记录才用默认值；组内有用户展开的步骤时该组默认展开。最近完成的步骤让位后，用户未操作过的步骤恢复收起。
- 展开、收起时保持被点标题的位置，误差 ≤2 px，并停止自动跟随；实时性 P3 上线后改用其跟随控制。面板按节点记住滚动位置；关闭（返回键、Escape、按钮）后恢复会话位置和焦点；键入中按 Escape 不关闭。
- 收起的组只渲染 `pinned`，展开每次增加 100 步。输出全文打开时才取，存在步骤内，收起即释放。
- 目标（本机 Node 或 Dart 发布模式）：5000 步、15,000 条事件重算 p95 ≤30 ms；1000 个子智能体建一次索引加全部视图 p95 ≤100 ms；65,000 条以文字为主的事件，每来一批的续算 p95 ≤16 ms；5000 个已结束命令连续成组且只有一段文字时，收起的回合 DOM ≤300 个节点。事件常驻内存的问题留到 E5。
### 4.4 布局、键盘与读屏
| 设备 | 布局 | 操作与数据 | 滚动、安全区 |
|---|---|---|---|
| Desktop ≥1200 | 标题单行；面板 32rem 右侧 | 悬停或聚焦出现复制；状态、耗时靠右 | 输出在自身容器内横向滚动 |
| Pad 768–1199 | 标题可换两行 | 触控区 ≥44×44；横竖屏保留展开状态 | 同上 |
| Phone 320–767 | 标题换行，耗时第二行；面板全屏 | 操作常显；输出默认收起 | 避开安全区与键盘；无整页横向滚动 |
- 组标题是带 `aria-expanded`、`aria-controls` 的按钮，回车和空格切换；状态同时用图标和文字。仅“等人处理”和“失败”用 `aria-live="polite"` 播报，5 秒内合并。字体 200% 不裁切；减少动态效果时图标不旋转。原生 App 的布局由 App 会话决定，本文只约束第 3 节。
## 5. Runner、协议与服务端
### 5.1 第 2 期：补齐事实
`Event::Tool` 增加可选字段。`Event` 没有 `deny_unknown_fields`（`crates/protocol/src/agent.rs:319-321`），旧服务端忽略它们，**无需协商**。
- `tool_kind`：由 Runner 将 ACP `kind`、Codex 条目类型映射到 3.2 的统一枚举，无法映射时省略。客户端遇到未知枚举时按原名匹配，再回退到 `other`。
- `workdir`：命令目录相对会话目录的路径，目录本身为 `.`；在会话目录之外则**不发送**。不用 `cwd` 这个名字，因为工作树会话会删除所有名为 `cwd` 的键，不论内容（`S/worktrees.rs:1466-1470`）。
- `background:{state:running|finished|failed|stopped}`：对应事件的 `state` 仍为 `finished`，旧页面不会重新转圈。**受阻**：须先有真实录制，包含一个后台命令和一个后台子智能体，各有正常结束、失败、回合先结束三种情况；录制会使用已安装的 Claude CLI 和用户账号，须用户同意，未同意前不录、不开工，E1 的“状态未上报”继续有效。实现要点：`task_updated` 只有 `task_id`【夹具】，因此由 `task_started` 建立 `task_id → tool_use_id` 对应，后续消息经它查找，查不到则忽略；`task_progress` 不转发；`output_file` 是真实路径，不得转发。
- 其余：Claude 退出码只在失败且结果首行恰为 `Exit code N` 时读取；Codex 子线程只归第一个 `spawnAgent`，MCP 名称改为 `mcp__服务__工具` 并带结果和错误；ACP 保留类别、思考、`rawOutput`，缺标题、缺状态时沿用上次的值。`subAgentActivity`、`webSearch` 取得真实夹具后再接。

**需要 T139 提供**：`ToolOutput{text,truncated,omitted_bytes?}`；①任一切点附近不残留路径或其他登记秘密的片段，包括 JSON 转义写法，对旧 Runner 的输出也成立；②**不能只按整行截断**：评审指出单行 1 MB 输出会因此一个字节都不留，而今天保留 16 KiB。单行时首尾各保留不少于 8 KiB 减去最长秘密的长度；③省略标记的格式保持不变。评审给出的做法是附近有换行则在换行处切，否则行内切，再由服务端在标记两侧去掉“秘密的开头”和“秘密的结尾”；由 T139 决定。
### 5.2 第 3 期：实时输出
- **来源**：Codex 的 `outputDelta`；ACP 运行中的更新（启用后不再逐条写成事件）。Claude 未发现命令输出片段【未核实】，显示“命令结束后显示输出”。
- **协商**：Runner 在 `Hello` 声明 `supports_agent_live_output`；服务端仅向支持者发 `Request.live_output=true`，并在回合元数据提供可选的 `live_output:true`。Runner 只在协商成功时发 `Event::ToolOutputs{items:[{item_id,text,truncated}]}`；客户端只对明确支持的回合轮询。
- **不写入 `ai_events`**，以免长命令永久占用大量行和序号；改用只存“当前尾部”的 `ai_step_outputs`：
  1. **唯一的间隔是 1 秒**：Runner 每回合每秒至多发一个事件，每批至多 8 项，按首次开始序号选择本回合前 8 个命令。每项先去 ANSI，只发完整行（以 LF 或 CR 结尾），文本最多 8 KiB。丢旧行或把超过 4 KiB 的单行替换为固定说明时设置 `truncated:true`。保留现有帧上限及累计输出限额。
  2. 服务端在 `execute` 循环内**收到即写，不另设间隔，不另起任务**。已脱敏的尾部保存在该循环的内存里：对整行执行 `worktrees::public_event` 同一套替换 → 追加 → 保留末 200 行且 ≤8 KiB。Windows 终端若把长路径硬折行【未核实】，工作树会话不开放实时输出，直到 V9 通过。
  3. `execute` 按 `item_id` 记录已开始的命令与已终态的命令。首写和更新都仅接受已开始且未结束的命令。一个批次的首次插入和更新共用一个 `leased` 事务，要求回合仍处于 `running,stopping`，租约归本节点且未过期（按数据库时钟）。每行的截断状态是原值、Runner 标记与此次保留尾部时截断三者的逻辑或。
  4. **删除**：收到步骤终态即停止接收该编号并丢弃待写输出，步骤终态事件写入的同一事务删除该行；`finish` 删除该回合全部行。**清扫**：`housekeeping` 每 5 秒删除“对应回合不存在，或状态不是 `running,stopping`”的行。不按时间判断，所以长时间安静的命令不受影响；租约过期（`S/run.rs:498-520`）、工作树提前返回（`:1213-1219`）都在回合离开这两个状态后被清扫，之前页面标明“截至某时的输出”。
  5. 读取：`GET …/turns/{turn}/step-outputs` 返回单一快照 `{items:[{item_id,text,truncated,updated_at}]}`，最多 8 项，每项文本最多 8 KiB。每回合仅允许一个轮询请求在途。用响应替换缓存，缺失项从缓存移除。切换回合、停止轮询或已收到终态时忽略相应在途数据。没有实时行时显示最终输出，尚无则显示“等待完整一行”。权限与 `/events` 相同。
  6. 页面仅在有展开且运行中的命令时，每回合每秒请求一次，同时最多 2 个回合，页面隐藏时停止。实时输出不计入服务端 `agent_turn_output_bytes`。
- **延迟**：等待 Runner 间隔 0–1 秒，加等待页面间隔 0–1 秒，加处理与网络预留 0.5 秒。两段均匀等待之和的 p95 为 1.68 秒，所以目标为 p95 ≤2.2 秒、最长 ≤3 秒（局域网）。
- **负载**【估算】：每个运行回合 ≤1 个写事务/秒；每个观看者每回合 1 次请求/秒，输出正文每次最多 64 KiB。每次请求除读表外还有登录、用户、权限、会话成员检查（`accounts/workspace.rs:1043-1079`、`C:191-201`），目标每次 ≤10 条语句，先测基线，达不到则回到设计，不放宽上限。
- **复审后的修正（2026-12-27，与上文冲突时以此为准）**：
  - **不轮询，用现有实时流**。写入后唤醒，`/live` 在每次送出前的权限复查之后附带当前回合的有界快照（同第 5 点的内容）；页面声明展开了哪些命令才发送其正文，最多 2 个回合。重连先发最新快照。旧网页忽略该字段。目标改为 p95 ≤1.2 秒、最长 ≤2.5 秒。
  - **Runner 间隔改为 500 ms**，仅在内容有变时发送；服务端每回合每秒最多 2 次写入，5 个回合合计仍须符合 V11 的写入上限，达不到则合并为 1 秒并如实改目标。
  - V14 十分钟内收到全部 6000 条样本。Runner 发包与 Server 落库各有 1 秒限速，送达 p95 为 1759 ms。Runner 改为仅在内容变化时分批发送，间隔至少 125 ms，空闲后的首批等待 100 ms。Server 每回合仍每秒最多落库一次，提交后通过 SSE 推送。复验 V10 延迟和 V11 读写上限。
  - **先脱敏再裁剪**：脱敏跨片段进行，复用工作树现有的有状态过滤；无法判定的结尾先留着，有上限；丢过数据的边界整行丢弃。ANSI、CR、折行、UTF-8 断字、JSON 转义都在脱敏前还原。
  - **终态优先**：终态事件与删除同事务；之后到达的旧片段、旧租约节点的写入、乱序的响应都不能恢复旧尾部，页面以终态序号判断。
  - **ACP** 运行中的更新在协商成功后不再写成历史事件；Claude 仍只在命令结束后显示输出。

### 5.3 兼容
| 组合 | 行为 |
|---|---|
| 新网页或 App → 旧服务端或旧 Runner | 缺字段显示“此工具未上报”；无实时输出 |
| 旧网页、旧 App → 新服务端 | `/live`、`/events`、序号规则不变；新增字段被忽略 |
| 新 Runner → 旧服务端 | 可选字段被忽略；没有 `live_output` 就不发新事件 |
## 6. 数据模型（第 3 期，须复审）
| 字段 | 类型 | 必填 | 默认 | 约束 |
|---|---|---|---|---|
| turn_id、item_id | BIGINT、VARCHAR(256) | 是 | 无 | 联合主键；编号更长的命令不提供实时输出 |
| workspace_id、conversation_id | BIGINT | 是 | 无 | 与回合一致 |
| body、truncated | TEXT、BOOLEAN | 是 | 无、false | 已脱敏，≤8 KiB；是否截断旧行、替换超长行或裁减输出尾部 |
| created_at、updated_at；created_by、updated_by | BIGINT | 是 | 无；0 | UTC 毫秒；0 为系统 |
```sql
CREATE TABLE ai_step_outputs (turn_id BIGINT NOT NULL, item_id VARCHAR(256) NOT NULL, workspace_id BIGINT NOT NULL,
  conversation_id BIGINT NOT NULL, body TEXT NOT NULL, truncated BOOLEAN NOT NULL DEFAULT FALSE,
  created_at BIGINT NOT NULL, created_by BIGINT NOT NULL DEFAULT 0, updated_at BIGINT NOT NULL, updated_by BIGINT NOT NULL DEFAULT 0,
  PRIMARY KEY (turn_id, item_id));
CREATE INDEX idx_ai_step_outputs_conversation ON ai_step_outputs (conversation_id);
```
上文仅说明结构。迁移必须用现有 `create_table`（已含“不存在才建”和 MySQL 的 `utf8mb4_bin`）与 `SchemaStatement::Index`（内部先查 `has_index`，`crates/server/src/migration.rs:90-118`），不手写 SQL，因此中断后可重跑；追加 `migration.lock`。`C:1138` 起的删除会话在同一事务内按 `conversation_id` 删除本表的行。down 删表，只丢临时内容。不改旧表。
## 7. 分期与分工
| 期 | 内容 | 文件归属 | 时机与条件 |
|---|---|---|---|
| E1a | 样例与 `kinds.json` 先入库，再写函数与测试 | 新文件 `W/execution-view.ts`、`fixtures/execution-view/` | 第 3 节复审通过后；可与所有包并行，此后 App 开始移植 |
| E1b | 分组行、详情、展开记录、面板、横条 | 新文件 `W/{ExecutionRows,BackgroundStrip,execution-open}`；改 `W/{StepRow,NodeTimeline,RunThreadPanel}.tsx` | E1a 后 |
| E1c | 接入、`has_more`、文案 | `W/Conversation.tsx`、`W/use-live.ts`、`conversations.json` | **串行**：实时性 P1 网页部分合并后；与队列网页部分不同时改。完成即可单独发布 |
| E2 | 5.1 | `R/protocol.rs`、`R/protocol/acp.rs`、`crates/protocol/src/agent.rs` | 与实时性 P2、T138 改同一文件，同一代理负责或前后排队；`background` 部分受阻于录制 |
| E3 | 5.2、第 6 节 | 新文件 `S/step_outputs.rs`；`S/run.rs`、`C`、迁移、`crates/protocol` | 实时性 P1、T139 之后；表复审通过；迁移锁只由主代理注册 |
| E5 | 按回合分页读取事件 | `C` 的 `history_page`、`W/use-live.ts` | 实时性 P3 之后；保留现有连续序号读法（E4 已移出） |
## 8. 验收测试
脚本均待新增；“须抓住”的错误实现应使测试失败，合并前验证一次。
| 编号 | 操作 | 通过条件 | 须抓住 | 期 |
|---|---|---|---|---|
| V1 | `npx vitest run src/features/conversations/execution-view.test.ts`，App 跑同一目录；另测缓存：两个子节点复用 assistant、两回合复用步骤号、同一索引取两个节点、补上中间缺口、`has_more` 变化、改名、逐条续算 | 全部样例逐字段相同；打乱、重复不变；每步缓存结果等于重算 | 期望值由实现生成；缓存键缺节点或条数 | E1 |
| V2 细节不减少 | 逐行执行 4.1 的表：私聊、群聊、面板，桌面与手机，运行中与结束后；**先断言不点击时可见的内容，再计点击次数** | 每行与表相同；改动前可取得的字段一个不少；命令成功后，桌面输出预览零点击，手机步骤可见且点击一次看输出，直到下一步完成；群聊、私聊的执行树都在 | 把内容全部移到点击之后 | E1 |
| V3 不隐藏 | 收起时依次失败 5 次、等审批、提问、并行 5 步、平台操作返回 500、停止回合、孙节点失败、并行平台调用交错及结果先于工具事件 | 3.4 的 `pinned` 可见；结束后 3 条失败行与“还有 2 个”可见；内部失败可定位；各平台失败记录仍可见；没有旋转图标 | 只显示数量 | E1 |
| V4 历史载入 | 已结束回合分 3 页到达，每页延迟 1 秒；运行中结束时最后一页迟到 | 任何时刻都不出现“未返回结果” | `has_more` 恒为假 | E1 |
| V5 展开与位置 | 展开后追加 200 条事件、决定审批、刷新、换用户登录；顶部、中部、底部各展开一次；打开嵌套子智能体面板再返回 | 状态不变且不串用户；标题移动 ≤2 px；会话位置误差 ≤8 px；打开的是所点的节点 | 数组下标作键；找不到节点时取第一个 | E1 |
| V6 规模 | 4.3 的三种数据，含 65,000 条文字片段逐批到达；单步 16 KiB 输出 | 4.3 目标；未展开时不请求全文 | 每批整体重算；每个节点各算一次索引 | E1 |
| V7 界面 | `npm run e2e -- test-execution-view-ui`：1440、900、390、320 宽，六种语言，字体 200%，仅键盘，读屏名称 | 操作可完成；触控区 ≥44 px；无整页横向滚动；数量为 0、1、2 时英文正确；页面不出现翻译键原文 | 固定单复数；键用点号 | E1 |
| V8 Runner 事实 | 各 CLI **真实录制**；新旧 Runner 与服务端四种组合；工作树会话的 `workdir` | 5.1 各字段正确；旧组合正常；工作树中相对目录可见；后台录制中只有 `task_id` 的更新也能对应 | 用自造消息代替录制；仍名为 `cwd` | E2 |
| V9 脱敏 | 目录名含**随机标记**，置于每个切点、行首尾、ANSI 之间、超长单行、折行处，另含 JSON 转义写法 | 事件、接口、数据库、日志中搜不到标记的任何 6 字符片段；1 MB 单行输出仍保留首尾 | 先截断后脱敏；整行丢弃 | T139、E3 |
| V10 实时输出 | 10 分钟、每秒 1 MB；半行；进度条；重连；停止；杀服务端后重启；安静 10 分钟的命令；最终事件与尾部写入同时发生、终态后首包迟到、并行命令最后一条删除后再启动新命令、终态先于在途响应处理；高吞吐样本配置足额限额，另测低限额 | 完整行延迟达到 5.2 目标；每命令 1 行且 ≤8 KiB；`ai_events` 只多最终一条；步骤结束后该行为 0；重启后回合离开活动状态起 10 秒内清空；安静命令的行仍在；Runner 丢行时截断标记可见 | 按时间清扫；迟到写入重建行 | E3 |
| V11 负载 | SQLite：5 个回合各 2 个命令，10 人各展开 1 个回合，10 分钟；用现有 `set_metric_callback` 计数；PostgreSQL、MySQL 各一遍 | 读取接口合计 ≤100 条语句/秒，实时输出新增写入 ≤5 个事务/秒（续租、普通事件及清扫分开统计）；无锁错误，续租不超时，普通接口 p95 ≤200 ms | 每个命令单独请求 | E3 |
| V12 迁移 | 三种数据库：在建表后、建索引前中断，再启动；重复启动；删除会话 | 重跑成功，结构相同；删除后无残留行 | 直接执行第 6 节 SQL | E3 |
## 9. 评审意见处理
| 编号 | 处理 |
|---|---|
| H1、H2、M7 | 采纳：露出最近完成的步骤及其输出，增加 `current`，明确私聊执行树保留，结束后保留 3 条失败（3.4、4.1、4.2） |
| H3、H4、H5、M4、M5、M6、L6 | 采纳：3.3 第 3、5、7、8、9 条，3.4；期望输出见 3.6 |
| H6、H7 | 采纳：`loading` 状态、`has_more` 定义、3.7；`use-live.ts` 已列入 E1c |
| H8、H9、M3 | 采纳：转 T139、T138，附接口要求（2.4、5.1）；`cwd` 改为 `workdir` |
| H10、M10、M11、M12、M13、L2 | 采纳：5.2、第 6 节、V10–V12。索引只留会话一项，清扫按回合状态，不需要时间索引 |
| M1 | 采纳，并补充一条：子智能体自身完成后仍有后代事件即视为后台，因为不能依赖启动参数。Codex 的 `spawnAgent` 同样处理 |
| M2 | 采纳：经 `task_id` 对应；录制列为受阻 |
| M8、M9、L1、L3、L4、L5 | 采纳：4.1、4.2、3.5、第 10 节、3.3 第 10 条、第 3 节开头 |
| 删减建议 | 采纳：移除逐项停止及其列、文案、测试；改返回数量；单一间隔；每会话一项展开记录；去掉输出缓存 |

**待决定**：X1 后台任务是否允许活过回合，建议另立事项，因为要 Runner 常驻会话并影响目录锁、租约和升级；X2 单步输出保存上限是否高于 16 KiB，建议不提高；X3 是否增加“运行中始终全部展开”的个人设置，建议先不加，由用户看过 4.1 的唯一变化后决定；X4 **是否同意用已安装的 Claude CLI 录制后台任务**，同意前 E2 后台部分受阻。
第二轮复审后新增用例：ACP 子节点复用 assistant、暂停审批和仍待答提问、跨节点平台记录与后代失败定位、迟到首包、实时输出缓存删除与截断传播。新文案“平台请求”/“平台工具”及“内部失败”三语待补。

## 10. 文案
写入 `src/shared/i18n/locales/conversations.json`，列序为 en-US、zh-CN、zh-TW、ja-JP、ko-KR、ms-MY。下表每格用换行分隔多个键，次序一致。带 `*` 的键存 `_one` 和 `_other` 两条，参数名固定为 `count`；英文两条不同，其余语言两条内容相同，以满足 App 生成脚本“六种非空、参数一致”的检查。网页经 `commonText("conversations:<键>",{count})` 取值（写成 `conversations.<键>` 会原样显示），i18next 按 `count` 选后缀；App 规则：英文且 `count==1` 用 `_one`，其余用 `_other`。多个数量用“ · ”连接，不写进同一句。种类到键：command→execCommands，background_command→execBackground，subagent→execSubagents，edit→execEdits，read→execReads，search→execSearches，web→execWeb，mcp→execMcp，platform→execPlatform，agent_control→execControl，other→execOther，thinking→execThoughts。目录、执行中、标题复用 `directory`、`running`、`runThread`。日、韩、马来文为本文草拟，**待母语校对**。
| 键 | en-US | zh-CN | zh-TW | ja-JP | ko-KR | ms-MY |
|---|---|---|---|---|---|---|
| execCommands*<br>execBackground*<br>execSubagents*<br>execEdits*<br>execReads*<br>execSearches* | {{count}} command / commands<br>{{count}} background command / commands<br>{{count}} subagent / subagents<br>{{count}} edit / edits<br>{{count}} read / reads<br>{{count}} search / searches | {{count}} 个命令<br>{{count}} 个后台命令<br>{{count}} 个子智能体<br>修改 {{count}} 次<br>读取 {{count}} 次<br>搜索 {{count}} 次 | {{count}} 個命令<br>{{count}} 個背景命令<br>{{count}} 個子智慧體<br>修改 {{count}} 次<br>讀取 {{count}} 次<br>搜尋 {{count}} 次 | コマンド {{count}} 件<br>バックグラウンドコマンド {{count}} 件<br>サブエージェント {{count}} 件<br>編集 {{count}} 回<br>読み取り {{count}} 回<br>検索 {{count}} 回 | 명령 {{count}}개<br>백그라운드 명령 {{count}}개<br>하위 에이전트 {{count}}개<br>편집 {{count}}회<br>읽기 {{count}}회<br>검색 {{count}}회 | {{count}} arahan<br>{{count}} arahan latar<br>{{count}} sub-ejen<br>{{count}} suntingan<br>{{count}} bacaan<br>{{count}} carian |
| execWeb*<br>execMcp*<br>execPlatform*<br>execControl*<br>execOther*<br>execThoughts* | {{count}} web request / requests<br>{{count}} MCP call / calls<br>{{count}} platform operation / operations<br>{{count}} agent coordination step / steps<br>{{count}} other tool / tools<br>{{count}} thought / thoughts | 访问网页 {{count}} 次<br>{{count}} 次 MCP 调用<br>{{count}} 个平台操作<br>智能体协调 {{count}} 次<br>{{count}} 个其他工具<br>{{count}} 段思考 | 存取網頁 {{count}} 次<br>{{count}} 次 MCP 呼叫<br>{{count}} 個平台操作<br>智慧體協調 {{count}} 次<br>{{count}} 個其他工具<br>{{count}} 段思考 | Web アクセス {{count}} 回<br>MCP 呼び出し {{count}} 回<br>プラットフォーム操作 {{count}} 件<br>エージェント調整 {{count}} 回<br>その他のツール {{count}} 件<br>思考 {{count}} 件 | 웹 요청 {{count}}회<br>MCP 호출 {{count}}회<br>플랫폼 작업 {{count}}개<br>에이전트 조정 {{count}}회<br>기타 도구 {{count}}개<br>생각 {{count}}개 | {{count}} permintaan web<br>{{count}} panggilan MCP<br>{{count}} operasi platform<br>{{count}} langkah penyelarasan ejen<br>{{count}} alat lain<br>{{count}} pemikiran |
| execFailed*<br>execNoResult*<br>execWaiting*<br>execMoreRunning*<br>execOmitted*<br>execFailedInside*<br>execMoreFailed* | {{count}} failed / failed<br>{{count}} without a result / without results<br>{{count}} needs you / need you<br>{{count}} more running / more running<br>{{count}} byte was not saved / bytes were not saved<br>{{count}} failed inside / failed inside<br>{{count}} more failed or without a result / more failed or without results | {{count}} 个失败<br>{{count}} 个未返回结果<br>{{count}} 个等待处理<br>还有 {{count}} 个执行中<br>中间 {{count}} 字节未保存<br>内部 {{count}} 个失败<br>还有 {{count}} 个失败或未返回结果 | {{count}} 個失敗<br>{{count}} 個未傳回結果<br>{{count}} 個等待處理<br>還有 {{count}} 個執行中<br>中間 {{count}} 位元組未儲存<br>內部 {{count}} 個失敗<br>還有 {{count}} 個失敗或未傳回結果 | 失敗 {{count}} 件<br>結果なし {{count}} 件<br>対応待ち {{count}} 件<br>ほか {{count}} 件実行中<br>途中の {{count}} バイトは未保存<br>内部の失敗 {{count}} 件<br>ほか {{count}} 件が失敗または結果なし | 실패 {{count}}개<br>결과 없음 {{count}}개<br>처리 대기 {{count}}개<br>{{count}}개 더 실행 중<br>중간 {{count}}바이트 저장 안 됨<br>내부 실패 {{count}}개<br>실패 또는 결과 없음 {{count}}개 더 | {{count}} gagal<br>{{count}} tanpa hasil<br>{{count}} menunggu tindakan<br>{{count}} lagi berjalan<br>{{count}} bait tidak disimpan<br>{{count}} gagal di dalam<br>{{count}} lagi gagal atau tanpa hasil |
| execAbout<br>execPartial<br>execNotReported<br>execBackgroundUnknown<br>execResultUnknown<br>execOutputLater | about {{time}}<br>Partly loaded; at least:<br>Not reported by this tool<br>Started in background; status not reported<br>No result was returned<br>Output appears when the command ends | 约 {{time}}<br>已加载部分，至少：<br>此工具未上报<br>已在后台启动，状态未上报<br>未返回结果<br>命令结束后显示输出 | 約 {{time}}<br>已載入部分，至少：<br>此工具未回報<br>已在背景啟動，狀態未回報<br>未傳回結果<br>命令結束後顯示輸出 | 約 {{time}}<br>一部のみ読み込み済み。最低：<br>このツールは報告していません<br>バックグラウンドで開始、状態は未報告<br>結果が返されていません<br>出力はコマンド終了後に表示 | 약 {{time}}<br>일부만 로드됨, 최소:<br>이 도구가 보고하지 않음<br>백그라운드에서 시작됨, 상태 미보고<br>결과가 반환되지 않음<br>명령이 끝나면 출력 표시 | kira-kira {{time}}<br>Dimuat sebahagian; sekurang-kurangnya:<br>Tidak dilaporkan oleh alat ini<br>Dimulakan di latar; status tidak dilaporkan<br>Tiada hasil dikembalikan<br>Output dipaparkan selepas arahan tamat |
| execWaitingLine<br>execOpenFull<br>execLoading<br>execOutputAt | Waiting for a complete line<br>View full process<br>Loading history<br>Output as of {{time}} | 等待完整一行<br>查看全过程<br>正在载入历史<br>截至 {{time}} 的输出 | 等待完整一行<br>查看完整過程<br>正在載入歷史<br>截至 {{time}} 的輸出 | 1 行分の出力を待機中<br>全過程を表示<br>履歴を読み込み中<br>{{time}} 時点の出力 | 한 줄이 완성되기를 기다리는 중<br>전체 과정 보기<br>기록 불러오는 중<br>{{time}} 기준 출력 | Menunggu baris lengkap<br>Lihat proses penuh<br>Memuatkan sejarah<br>Output setakat {{time}} |
## 11. 评审维度
| 维度 | 内容 |
|---|---|
| 事实来源；本期范围 / 不做范围 | 用户 2026-12-26 要求与第 2 节代码；E1、E2、E3、E5 / 逐项停止、后台任务跨回合、终端交互、MCP 应用、工作流内部执行、原生 App 布局 |
| 灰度策略；版本兼容；是否依赖三方；配置来源 | 按期发布，E3 按 Runner 能力开放；兼容升级；依赖各 CLI 上报，缺失即写明；上限和间隔为代码常量，不新增设置 |
| 流程闭环；状态操作；状态覆盖；异常覆盖 | 步骤状态见 3.3，未知值按原文显示；无新增状态操作；空回合不显示；读取失败可重试且保留已有内容 |
| 操作记录；删除保留；权限规则 | 查看不记录；实时输出用后即删，事件沿用现有规则；沿用会话可见性，工作空间隔离 |
| 计算逻辑；校验规则；字段联动；模式差异 | 第 3 节，无金额；仅在协商成功后轮询，并校验回合路径编号；目录随 Runner 字段出现；私聊、群聊、面板用同一分组，归档会话只读 |
| 数据模型；时间审计；索引设计；SQL示例；影响历史数据 | 第 6 节；E1、E2 不改库；历史事件直接适用，缺失字段显示未上报 |
| 影响核心流程；逻辑冲突；文案完整 | 不改审批与停止规则；取代 `mergeReads`；后台横条与排队卡片共用高度上限；文案见第 10 节，三种语言待校对 |
| 可测试性；验收追踪；响应式交付；模糊描述 | 第 8 节：分组 V1，细节 V2–V4，位置 V5，规模 V6，布局 V7（产出截图），Runner V8，安全 V9，实时 V10–V12；设计稿暂缺；无模糊用语 |
