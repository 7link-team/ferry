# 成果审查与批注 · 设计（T128）
**状态：独立评审结论为“修改后通过”，本版已逐条处理；表结构经复审通过，以 §10 为准。P1、P2、P4 编码中。** 评审原文 `%LOCALAPPDATA%/ferry-verification/design-review/annotations.md`，下文用其编号（H、M、L、T，第二轮为 N）。
- 路径简写：S=`crates/server/src`，C=`S/conversations`，K=`S/collaboration`，W=`src/features`。
- T122 事实只取自 `D:/Projects/github/ferry/.claude/worktrees/integration`（分支 `feat/mobile-worktree-notifications`，提交 aaed4bf0，未发布）。
- 标“未验证”的内容只是推断，实施前须实测。其余现状描述来自读代码，没有运行过。
## 1. 范围
**目标**：在一份成果上留多条批注，一次发给智能体；智能体修改并逐条答复；批注跟随到新版本；由人逐条解决或重开；接受后把结果写回工作项。

| 首期做 | 首期不做 |
|---|---|
| Markdown：知识库文档；会话里智能体交付的 `.md` 文件 | 图片区域、音视频时间点、表格单元格的界面（模型留扩展位） |
| 代码差异：T122 工作树的文件、旧/新侧、行范围 | 普通目录、PR、外部仓库的差异；把批注同步到代码平台 |
| 单一审查页；入口在文档页、文件卡、工作树面板、工作项 | 新菜单、审查列表页、指派审查人、多人会签、通知推送；自动提交、合并、发布文档 |
| 每轮发给一个智能体 | 一轮发多个智能体；向运行中的轮次插话（steer）发送批注；文件树里的普通 `.md` |

不复活 `S/pipelines/reviews`。它占用表 `code_reviews`、`code_review_runs`、`code_review_findings` 和权限前缀 `code-reviews.`，预览隧道占用路由 `/holes/{id}/reviews`。本项统一用 `result_review*`、`/result-reviews`、`resultReview.`，三者都不冲突。
## 2. 现状与复用
| 已有能力 | 用法或限制 |
|---|---|
| `K/knowledge.rs` update、keep_version | 智能体经平台工具 `PATCH /knowledge-docs/{id}` 改文档，沿用原审批。旧版本只留 50 份，所以审查必须自存快照。该接口**没有版本检查**，智能体可能盖掉别人刚做的修改（旧文仍在历史中）；这是现有问题，本项不改，单独上报 |
| `C/files.rs` produced、`S/workflows/agent_files.rs` | 智能体写入 `./output/` 的文件成为会话文件，随后从主机删除。没有“版本”概念，每次交付都是新文件 ID。固定目录的会话（含工作树）不走这条交付路径，且只有 Codex 与 Claude Code 能交付文件 |
| `S/content_assets.rs` Store | 快照存这里：加密、去重、计入空间用量。`attach_metadata` 的 owner_kind 是白名单，需加一项 `result_review` |
| `C/groups.rs` send_from（T122 分支）、`S/conversations.rs` send | 附件准备之后全是同一事务内的数据库操作，可抽出供本项在自己的事务中调用（§8）。私聊忙时返回 409，群聊排队 |
| `C/run.rs` platform_call_with_slots | `work-items`、`action-cards` 是“会话内动作”，免审批，且校验当前轮次。逐条答复照此新增一个 |
| `K/agent.rs` execute、on_turn_finished、item_of | 发回修改时 review → in_progress；轮次完成后自动回到 review。`K/schemes.rs` resolve、`K/api.rs` apply_move：接受时完成工作项，沿用自定义流程与自动化 |
| `W/conversations/ConversationMarkdown.tsx` | 原文直接交给 react-markdown，块带正确源行号（评审已实测，含 CRLF、BOM、表情）。原始 HTML 块和自动生成的脚注区没有位置，不可批注。知识库文档须用 `RichText.tsx`，因为本组件不显示图片 |

Orca 只参考交互：选行弹出输入框，未发送数量常驻，发送前预览，发送失败时批注不丢。它的批注只在新侧；本设计支持两侧，并增加逐条答复和跨版本定位。
## 3. T122 差异接口是否够用
`GET …/conversations/{id}/worktrees/{wt}/diff` 返回 `{head_oid,index_token,files:[{path,kind,binary,patch?}],truncated}`。

**结论：对已提交内容，勉强够做行批注；对“智能体的整份成果”不够。** 补丁带行号和两侧文本，可解析出锚点。缺口如下：

| # | 缺口（依据 `runner/src/agent/worktree/diff.rs`、`C/worktrees.rs`） | 影响 |
|---|---|---|
| 1 | 没有“基线 → 当前工作区”的合并差异，只有 cumulative、staged、unstaged 三层 | 同一处改动分散在多层，同一行号在各层含义不同 |
| 2 | untracked 只有路径，没有内容 | 智能体新建但未 `git add` 的文件无法批注 |
| 3 | 只有 HEAD 是冻结的。`index_token` 不含未暂存内容和未跟踪文件 | 工作区变了却看不出来，不能当版本标识 |
| 4 | 响应不含基线 OID（`start_oid` 只在服务端 `source_json`） | 客户端无法标明对比基线 |
| 5 | 不能按任意 OID 重取旧差异；离线、有轮次在跑或工作树已回收时取不到 | 旧版本必须由本项存快照 |
| 6 | 全部文件共用 200 项和 1 MiB 上限，cumulative 先占额度，没有分页 | 大改动后面的文件整个缺失 |
| 7 | 上下文固定 3 行；`--no-renames` | 块外的行无法定位；改名显示为一删一增 |

**请 T122 增加（只增不改）**：`GET …/diff?view=result`，返回 `{base_oid,result_oid,files:[{path,status,binary,patch?}],truncated}`。Runner 用临时索引收入工作区与未跟踪文件（遵守忽略规则），`write-tree` 得到 `result_oid`，再对比 `start_oid..result_oid`。已有的 `git::write_tree` 正是用临时索引，不碰真实索引，但会把未跟踪内容写进仓库对象库。这会改变 T122“未跟踪只显示摘要”的约定，须由 T122 一方同意并重新评审（待决 1）。首期接受上限和改名两条限制，只如实提示。
## 4. 模型
```
审查 review ─┬─ 版本 revision：1、2、3… 不可变快照
             ├─ 批注 comment：原始锚点（不变）+ 当前位置
             └─ 轮次 round：一次发送 = 一条会话消息 ── 条目 item：当时的批注正文 + 智能体答复
```
| subject_kind | subject_id | 版本来源 | 所属会话 |
|---|---|---|---|
| `knowledge_doc` | 文档 ID | 文档当前正文 | 无，每轮发送时选择 |
| `chat_file` | 首个文件 ID | 见下 | 文件所在会话，固定 |
| `worktree` | `ai_chat_worktrees.id` | `view=result` 的响应 | 工作树所在会话，固定 |
- **chat_file 的新版本**：在最近一轮回复的附件中找与当前版本同名的文件。恰好一个则采用；没有则提示“没有新版本”；多个则由人选择。人也可指定同会话、同名、比当前版本更新的文件。不按相似名称猜测。
- 同一对象同时只有一个进行中的审查，再次发起时打开已有的那个。用会话文件发起时，先按版本表 `source_id` 找，再按“该文件属于某一轮的回复且同名”找（文件 → 助手消息的 turn_id → 轮次），找到就打开原审查并载入该文件（H4）。会话里另有同名文件的进行中审查但不来自轮次时，界面先问是打开它还是新建。
- 版本按需生成：打开审查生成第 1 版；轮次结束后页面自动请求一次；用户也可手动刷新。内容哈希相同则不新增。GET 不写库。文本先把 `\r\n` 和单独的 `\r` 都转成 `\n`，再存储、算哈希、编行号。
- 快照上限：Markdown 1 MiB 且为合法 UTF-8；差异沿用 T122 上限。超出则拒绝发起，并说明上限。旧版本只显示当时在该版本创建的批注，不重算历史位置。
## 5. 锚点与重新定位
两种成果都以“文本行范围”为锚，只需一套算法。以后的图片、时间点、单元格新增 `anchor_kind` 即可，表不变；旧客户端遇到未知类型，只显示引用文字和“此类位置需要更新客户端”，禁止改位置。
```json
{"v":1,"path":"src/a.rs","side":"new","start":12,"end":15,"quote":"原文行","before":["…"],"after":["…"],"headings":["## 甲"]}
```
- `anchor_kind="lines"`。Markdown 的 `path` 为空，`side` 固定 `new`；选择单位是块（段落、标题、列表项、代码块、表格），换算为源行号。
- 差异中 `side` 为 `old` 或 `new`，范围须在同一文件、同一侧、同一差异块内。`path` 为仓库相对路径，不接受绝对路径。二进制文件不可批注。范围 1–200 行，引用 ≤8 KiB。`quote`、`before`、`after` 由服务端从快照切取，不信任客户端文本；客户端只交 `path、side、start、end`。
- `before` / `after` 为相邻最多 3 个非空行，不足 3 个时加文件头或文件尾标记。按整行比较，忽略行尾空白，重叠出现也计数，不做模糊匹配。差异块边缘不是文件边界，不加标记；某一侧没有可见行则为 `lost`。
- `headings`（仅 Markdown，差异省略）为位置上方的标题链，如 `# 方案` → `## 甲` → `### 状态`，由服务端计算，比较级别与文字。只认代码围栏外的 `#` 标题；遇到同级或更高级标题时替换（N1）。位置上方的标题链在新旧版本中还必须各自唯一：同一上级下有两个同名标题时位置有歧义，一律 `lost`。
- **重新定位**：从版本 n 到 n+1，在事务外计算，写入时复核审查版本（M13）。按顺序判断，**任何歧义都是 `lost`**。

| 顺序 | 条件 | 结果 `position_state` |
|---|---|---|
| 1 | 差异旧侧、基线 OID 未变：原行仍在补丁中且文字相同（冻结文本上的坐标，没有歧义）；原行已不显示则为 `lost`，不再按 2、3 找别处 | `exact` |
| 2 | 引用连同**前后两侧**上下文在新旧文本中各恰好出现一次；Markdown 另须标题链相同 | 行号未变 `exact`，变了 `moved` |
| 3 | 引用已完全不存在；前后上下文在新旧文本中各恰好出现一次、顺序正确；中间有 1 至 min(200, max(20, 原行数×3)) 个**非空**行，且总长 ≤200 行、≤8 KiB；Markdown 另须标题链相同 | `changed`：指向中间区域（去掉首尾空行），并排显示原引用 |
| 4 | 其他：删除、改名、重复、只有一侧相符、标题链不同、超出补丁、全文替换 | `lost`，附原因 |
- `changed` 是持续的：后续版本中位置可以更新，状态仍为 `changed`，直到人重新选行或解决（M2）。它只说明原文变了，不代表问题已解决。
- `lost` 不自动恢复，也不推荐“最像”的位置。批注固定在页面顶部，可看原版本原文；批注作者或审查发起人可重新选行，结果为 `manual`，以后照常定位。
- 位置状态不影响批注状态，仍可解决、重开、发送；`lost` 发送时注明“原位置已不存在”。
- **已知限制**：不用 `#` 标题分节（如加粗文字、下划线式标题）时，标题链分不清重复模板，仍可能误判为 `moved` 或 `exact`。界面始终并列显示原引用和当前位置，供人核对。
- 代价：标题改名会使其下批注 `lost`；3 行内的邻近文字被改，未改的批注也会 `lost`。这是有意取舍；首期统计 `lost` 比例，过高时再考虑“建议位置，须人确认”。文档编辑器保存时会改写列表符号等格式，也会造成 `changed` 或 `lost`，界面给出说明（L4）。
- **模拟记录**（Python 脚本 `design-review/anchor-sim.py`，与评审原文同目录；不是产品代码，差异未模拟）：32 项全部符合预期，其中 2 项是已知限制（同名标题一项写于标题链唯一规则之前，现为 `lost`）。评审另做 2 万次随机编辑：错位由 196 次降为 0，`lost` 由 8,150 次增为 8,364 次。

| 用例 | 原规则 | 本版规则 |
|---|---|---|
| H1-A 模板行在文件末尾，新增同文小节；H1-B 后面另接未改附录 | 两例都 `moved` 到“乙”（错） | 两例都 `lost` |
| H1-C 末尾列表项改写，后面新增同文项 | `moved` 到新项（错） | `lost` |
| N1 小节含 `### 状态` 与六个字段：甲改后新增乙；同上加附录；甲乙互换；甲删除只剩乙 | 前三例 `moved`、第四例 `exact`，都落到乙（错） | 四例都 `lost` |
| M1 删除空行之间的段落 | `changed` 指向空行（错） | `lost` |
| M2 v2 改动、v3 未动 | v3 为 `exact`（警告消失） | v3 仍为 `changed` |
| M3 单独的 `\r` | 目标在第 3 行，解析器为第 4 行（错） | 第 4 行 |
| N1 限制：加粗标题 | `moved` | 仍为 `moved` |
| 同一上级下有同名标题；N7 单行 9 KiB | `moved`；`changed`（错） | 都 `lost` |
| 未改、整体下移、CRLF；整块重复、一侧被改、全文替换 | — | `exact`、`moved`、`exact`；后三例均 `lost` |
## 6. 状态与非法流转
- **审查**：`open` ⇄ `accepted`。**发送轮次**没有自己的状态：发送要么整体成功，要么不留记录。“进行中”= 对应 ai_turns 仍为 queued、running、waiting、held、stopping，实时计算；轮次记录已不存在按结束处理。属于本轮的续接轮次（§8）仍在运行，或其中有未回答、已暂停、已回答但尚无 `receipt` 的提问，也算进行中（N2）；人可回答或放弃提问来解除。
- **批注**：`open`（待发送）→ `sent` → `replied` → `resolved`。

| 从 → 到 | 谁 | 条件 |
|---|---|---|
| open → sent | 人 | 被本轮选中；没有进行中的轮次 |
| sent → replied | 智能体 | 只能由该轮或其续接的运行中轮次提交 |
| sent → sent（原文再发） | 人 | 轮次已结束且该条没有答复，例如主机离线、取消、漏答；直接选入新一轮，不必重写（M4） |
| sent / replied → open（重开） | 人 | 轮次已结束；`replied` 须填写新的说明，`sent` 可沿用原文 |
| open / sent / replied → resolved | 人 | 该批注不在进行中的轮次里 |
| resolved → open（重开） | 人 | 审查为 open；须填写新的说明，从未发送过的可沿用原文 |
| 删除 | 批注作者 | 从未发送过；物理删除 |
- 正文只能在 `open` 时编辑（M5）。以下一律返回 409 且不改数据：审查已接受后增改批注；有进行中的轮次时再次发送、接受；还有未解决批注时接受；基于非最新版本新建批注、重新选行或接受；重新打开时同一对象已有另一个进行中的审查（返回它的 ID，M12）；智能体对非本轮批注答复。未知状态按只读显示。
- **接受**：所有批注已解决、没有进行中的轮次、`revision_id` 是最新版本。Markdown 另在同一事务内核对源内容哈希与该版本一致，不一致返回 409 并要求先载入新版本。差异以快照为准，界面写明“接受第 N 版，不提交也不合并代码”。重新打开审查只恢复 `open`，不回退工作项。
## 7. 权限
| 对象 | 读 | 写（批注、解决、重开、接受） |
|---|---|---|
| knowledge_doc | `collaboration.read` 且文档可读（受限文档按 Access） | 读 + `collaboration.update` |
| chat_file | `conversations.read` 且是会话成员；会话文件各版本单独判断撤回（见下） | 读 + `conversations.run` |
| worktree | 复用 `C/worktrees.rs::manage(…,"diff")`：仅树的发起人，且有 `hosts.update`、`hosts.files` | 读 + `conversations.run` |
- 每次请求都按上表重新鉴权，快照不能绕过后来收紧的权限。无权时返回“不存在”。
- 编辑正文、删除仅限作者。发起人重开时可填写新的说明，界面注明“正文由谁填写”；从未发送过的批注没有其他副本，非作者只能按原文重开。解决、重开、重新选行限批注作者或审查发起人。接受限有写权限的人。
- **撤回**：对每个版本的 `source_id` 做 `C/files.rs::download` 同样的检查。引用它的消息全部撤回后，隐藏该版本正文，以及取自它的引用、位置和对应轮次的条目（M8）。最新版本被隐藏时不能新建、发送、接受。
- 发送另需 `conversations.run` 和目标会话成员身份；知识库文档只能选自己可用的会话。关联（含发起时）、更换、完成工作项都需 `collaboration.update`，且工作项须属于本空间、未删除。
- 全部接口只接受登录会话。复用 T122 `notifications/preferences.rs::Personal` 的做法，拒绝平台委托、智能体和个人令牌；它限制查询参数，所以另写提取器 `ReviewerScope`，不直接用。
- **智能体**：`/result-reviews` 全部接口返回 403，也不进平台工具目录。智能体唯一的写入口是 §8 的答复，只能写本轮条目，免审批，因为不影响任何其他数据。**智能体不能解决、重开、接受**：它说“已修改”只是声明，是否合格由人判断；这与 `K/agent.rs` 不许智能体把工作项设为 done 一致。
- 发送会让会话全体成员看到引用。三种对象的预览都写明；受限文档另外明确提示“会话成员可能无权阅读原文”（M7）。
## 8. 发给智能体与逐条答复
**一个事务完成**（H2）。事务外只读资源策略。事务内：锁工作空间 → 重新鉴权 → 按 `request_id` 查重 → 核对 V 与下列条件 → 渲染消息 → 写会话消息和 ai_turns → 写轮次与条目、批注转 `sent` → 工作项转换与事件 → 提交。之后才执行 `automation::settle`。任何失败都整体回滚，批注仍为原状态，没有“发送中”可卡住。
- 同一 `request_id`：参数相同返回已有轮次，不同返回 409；此检查先于 V。响应丢失、页面关闭、服务重启都只有“已提交”或“没发生”两种结果。
- 条件（预览与发送都检查，不满足时说明原因）：没有进行中的轮次；私聊空闲，且（排队功能上线后）事务内 `queue::blocks_send(tx, c)` 为假：队列已暂停（含由上一回合失败推出的暂停）不阻塞，正在送达或未暂停的排队消息阻塞（N6）；上一回合失败后私聊为 `interrupted`，发送前在同一事务内调用 `conversations::recover_in(tx, scope, id)` 恢复，需 `conversations.update`，无权限则提示“请先恢复会话”并整体回滚；随后调用 `queue::lift_stopped(tx, 会话)` 解除“已停止”的暂停；目标成员启用且未移除；智能体有平台角色，否则 `authorized_scope` 会拒绝答复和保存文档（M9）。该函数走 `s.db`，事务内改用 `S/platform_tools.rs::intersect_agent(&tx, …)`，由 P6 改为 `pub(crate)`（N4）；目标智能体的赞助人能读并能改该文档；会话文件的目标须是能交付文件的 CLI，且会话不是固定目录。
- 工作项只在同时满足时由 review 转 in_progress：`conversation_id` 是本会话、不指派给人、`attention` 为空，即 `on_turn_finished` 能转回的条件（M10）。否则只记事件。
- **现有发送代码的改动**（对照 integration aaed4bf0；行为、签名、返回码均不变）：

| 文件 | 改动 |
|---|---|
| `C/groups.rs` | `send_from`（597 行起）保留前半：鉴权、限制、`files::canonicalize`、排序去重、开事务、提交、组装响应。从 `let mut c = find(&tx…)` 到 `activity_in` 移入新函数 `pub(super) async fn send_in(s, tx, scope, id, body, origin) -> Result<Sent>`；收集 `queue_turn` 已返回的轮次 ID。`Sent{created,message,turns}`；`created=false` 即重放，映射为原来的 200 |
| `S/conversations.rs` | `send`（1230 行起）同样拆分：从事务内 `find` 到 `activity_in` 移入 `pub(super) async fn send_in(s, tx, scope, id, body, resources) -> Result<Sent>`，此时 `message = turns[0]`。排队设计 `2026-12-26-conversation-queue-design.md` 也要抽取这一段，**只做一次、两处共用**，条件见下。另加 `mod review_delivery;` 和 `remove` 中一行清理 |
| 不改的调用方 | `send_message`、`post_to_agent`、`api.rs`、`steers.rs`、`questions.rs`、`interactions.rs` |
- **共用的私聊发送抽取 `conversations::send_in` 须满足四个条件**：
  1. 开启、提交事务和提交后的动作（如 T127 唤醒）都留给调用方。
  2. 保留原错误键：排队把 `conversations.busy` 当作“稍后再试”，其他 4xx 当作“暂停”。
  3. 调用方不得再保存调用前读到的会话行，因为 `send_in` 会写整行并增加版本。
  4. 事务内取权限用 `Scope::for_actor_in(&tx, …)`，不用走 `s.db` 的 `for_actor`。
- 重放判断仍在归档、忙检查之前。抽出的函数内只能用传入的 `tx`，不能用 `s.db`：SQLite 连接池为 1，事务中再取连接会互相等待。本项调用放在新文件 `C/review_delivery.rs`：群聊用 `agents:[chat_agent_id]`，不能用 `post_to_agent`（它按智能体 ID 查，同一智能体被两人各加入一次时可能选错）。client_id 为 `result-review-{round_id}`；若返回 `created=false`，说明有人抢先占用，回滚并返回 409。
- 一轮 1–50 条，渲染后 ≤48 KiB。超出则拒绝并提示减少条数，不截断、不自动拆分。
- 消息为普通 Markdown，跟随发送者语言：
```
请按以下审查意见修改《发布说明》（第 2 版）。审查轮次 123456
### 批注 3 · src/a.rs 第 12–15 行（新侧）
> 原文引用
意见：这里没有处理超时。
……
改完后调用 ferry_request，POST /conversations/{会话}/review-replies，对每条批注给出结果。没有改的也要说明原因。
```
交付方式按对象给出：文档写明文档 ID，用 PATCH 保存；会话文件给出读取接口 `GET /conversations/{id}/files/{file}`，要求以**同名**文件写入 `./output/`；工作树只写仓库相对路径。引用按数据处理，围栏长度大于引用内最长的反引号串。
- **答复动作**：`POST /conversations/{id}/review-replies`
```json
{"round_id":"123456","replies":[{"comment":3,"outcome":"fixed","note":"已加 5 秒超时"}]}
```
- `outcome` 为 `fixed`、`not_fixed`、`question`；`note` 1–2000 字。`comment` 是批注编号，须属于本轮。任一条无效则整批拒绝。同轮次内重复提交以最后一次为准。
- 归属看当前轮次 ID 是否等于 `round.turn_id` 或其续接轮次，且会话相同，并沿用 `run::leased` 检查。轮次与消息同一事务提交，`turn_id` 必定已写入，不再用可由调用者伪造的 client_id 判断（M6）；转派出去的子轮次 ID 不同，自然不能代答。
- **续接轮次**（N2）：智能体用 `ferry_ask_user` 提问后，人的回答可能产生新轮次。从 `round.turn_id` 起，沿 `decisions[…].receipt.id` 逐级查找：私聊它就是轮次 ID；群聊它是消息 ID，再取回应该消息且 `chat_agent_id` 与本轮相同的轮次。`questions.rs` 在发送之后才写 `receipt`，所以找不到但有已回答而无 `receipt` 的提问时，答复动作在事务外短暂重读（最多 2 秒），仍没有则返回可重试的 409。不改 `questions.rs`。
- 智能体没有逐条答复时，不从自由文本猜测。批注保持 `sent`，显示“未逐条答复”，并链接到整条回复。
- **路径脱敏**：T122 在写库和推送前去除真实目录，且能处理跨片段拆分。本项同样只用公开相对路径：
- 工作树快照在存入前、批注正文和完整消息在保存前、`note` 在写库前，都经同一组敏感文字过滤。只要目标会话带工作树就过滤，知识库文档的审查也不例外。这些都是完整字符串，没有跨片段问题。
- `worktrees::scrub` 会整个删除名为 `patch` 的字段，不能直接套在快照上；须在 `C/worktrees.rs` 增加只替换文字的 `public_text(tree, 可选 turn, text)`。`with_secrets` 必须有 turn，而快照没有（L9），所以先把树级的目录、登记值、安装号拆成单独函数，两处共用；有 turn 时再加原生会话号。替换不增减行，行号不受影响。
- 活动记录、事件、日志只写 ID、数量、状态，不写引用、路径、标题、正文。
## 9. 并发与版本
- 锁顺序与 T122 一致：先用 `S/variables.rs::transaction` 锁工作空间，再会话，再审查。锁内不访问网络、Runner 或对象存储；差异和快照在事务外准备，回到事务内重新鉴权并核对审查版本。
- `result_reviews.version` 在本审查任何写入时加 1；发送、载入版本、接受、关联、删除审查带它，不符返回 409。修改、删除批注用批注自己的 `version`；重新选行还须带最新的 `revision_id`，且载入新版本会重新定位**全部**批注（含已解决），并把每条的 `version` 加 1（H3、N3）。
- 新增批注只核对 `revision_id` 是最新版本，并带客户端生成的 `client_key`；同键同内容重试返回原批注，不同内容返回 409（M11）。两人同时批注互不阻塞。
- 重新定位把行转成整数后用线性匹配，在阻塞线程池执行。模拟中 20 万相同行、200 行引用每条约 0.47 秒（Python）；R9 对上限规模计时。计算期间审查有变化则重算，最多 3 次，之后返回 409。
- 客户端遇 409 时重新读取并保留输入，由人再次提交，不自动重放。审查期间文档被别人改动：旧快照不变，页面提示“已有新版本”，载入后才重新定位。
- 会话删除时，同一事务删除其 chat_file、worktree 审查并解除快照引用。knowledge_doc 审查保留，历史轮次显示“会话已删除”。
- **文档删除时**，`K/knowledge.rs::remove` 在同一事务删除它的全部审查并解除快照引用（T3）。文档目前没有恢复功能，所以不会丢失可恢复的数据。
## 10. 数据模型
单一迁移 `result_reviews`，只增 5 张表，不改旧表、不回填；ID 由 `next_id` 分配，时间为 UTC 毫秒，`xx_by=0` 表示系统，时间 `0` 表示未发生。无外键，与现有表一致。以下 SQL 即字段约束表。
- **可重复执行**（T1）：同 `S/migration/collaboration_goals.rs`，表用 `IF NOT EXISTS`；下面每条索引先查 `has_index` 再建。MySQL 每条 DDL 自动提交，中途失败后重跑即可补齐。`down` 返回错误，拒绝删除审查记录。
- SQLite 与 PostgreSQL 原样使用；MySQL 把 `TEXT` 换为 `LONGTEXT`，建表结尾加 `DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin`。`live_slot` 用“唯一索引允许多个 NULL”代替条件唯一索引，三库行为相同。`TEXT` 列没有默认值，插入时必须给值。
```sql
CREATE TABLE IF NOT EXISTS result_reviews (
 id BIGINT NOT NULL PRIMARY KEY, workspace_id BIGINT NOT NULL,
 subject_kind VARCHAR(24) NOT NULL, subject_id BIGINT NOT NULL, -- knowledge_doc | chat_file | worktree
 conversation_id BIGINT NOT NULL DEFAULT 0, work_item_id BIGINT NOT NULL DEFAULT 0, -- knowledge_doc 的会话为 0
 live_slot SMALLINT NULL, state VARCHAR(16) NOT NULL DEFAULT 'open', -- open 时为 1；accepted 时为 NULL
 accepted_revision_id BIGINT NOT NULL DEFAULT 0, version BIGINT NOT NULL DEFAULT 1,
 created_at BIGINT NOT NULL, created_by BIGINT NOT NULL DEFAULT 0, updated_at BIGINT NOT NULL, updated_by BIGINT NOT NULL DEFAULT 0, accepted_at BIGINT NOT NULL DEFAULT 0, accepted_by BIGINT NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX ux_rr_live ON result_reviews(workspace_id,subject_kind,subject_id,live_slot);
CREATE INDEX ix_rr_item ON result_reviews(workspace_id,work_item_id); CREATE INDEX ix_rr_conversation ON result_reviews(workspace_id,conversation_id);
CREATE TABLE IF NOT EXISTS result_review_revisions (
 id BIGINT NOT NULL PRIMARY KEY, workspace_id BIGINT NOT NULL, review_id BIGINT NOT NULL, number INTEGER NOT NULL, -- 从 1 起
 source_id BIGINT NOT NULL DEFAULT 0, source_key VARCHAR(160) NOT NULL DEFAULT '', -- 文件 ID；base_oid:result_oid
 content_hash VARCHAR(64) NOT NULL, asset_id BIGINT NOT NULL, -- 快照 SHA-256；content_assets.id
 truncated SMALLINT NOT NULL DEFAULT 0, created_at BIGINT NOT NULL, created_by BIGINT NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX ux_rrv_number ON result_review_revisions(review_id,number); CREATE INDEX ix_rrv_source ON result_review_revisions(workspace_id,source_id);
CREATE TABLE IF NOT EXISTS result_review_comments (
 id BIGINT NOT NULL PRIMARY KEY, workspace_id BIGINT NOT NULL, review_id BIGINT NOT NULL, number INTEGER NOT NULL, -- 审查内编号，给人和智能体看
 client_key VARCHAR(36) NOT NULL, state VARCHAR(16) NOT NULL DEFAULT 'open', body TEXT NOT NULL, body_by BIGINT NOT NULL DEFAULT 0, -- 防重键；open | sent | replied | resolved；当前正文的填写人
 anchor_kind VARCHAR(24) NOT NULL, anchor_revision_id BIGINT NOT NULL, anchor_json TEXT NOT NULL, -- 原始锚点，不变
 position_revision_id BIGINT NOT NULL, position_state VARCHAR(16) NOT NULL, -- exact | moved | changed | manual | lost
 position_json TEXT NOT NULL, version BIGINT NOT NULL DEFAULT 1, -- 当前锚点；lost 时为 {"reason":…}
 created_at BIGINT NOT NULL, created_by BIGINT NOT NULL DEFAULT 0, updated_at BIGINT NOT NULL, updated_by BIGINT NOT NULL DEFAULT 0, resolved_at BIGINT NOT NULL DEFAULT 0, resolved_by BIGINT NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX ux_rrc_number ON result_review_comments(review_id,number); CREATE UNIQUE INDEX ux_rrc_client ON result_review_comments(review_id,created_by,client_key);
CREATE TABLE IF NOT EXISTS result_review_rounds (
 id BIGINT NOT NULL PRIMARY KEY, workspace_id BIGINT NOT NULL, review_id BIGINT NOT NULL, number INTEGER NOT NULL,
 request_id VARCHAR(36) NOT NULL, revision_id BIGINT NOT NULL,
 conversation_id BIGINT NOT NULL, chat_agent_id BIGINT NOT NULL DEFAULT 0, agent_id BIGINT NOT NULL, -- 私聊的 chat_agent_id 为 0
 message_id BIGINT NOT NULL, turn_id BIGINT NOT NULL, -- 同一事务写入，之后整行不变
 created_at BIGINT NOT NULL, created_by BIGINT NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX ux_rrr_number ON result_review_rounds(review_id,number); CREATE UNIQUE INDEX ux_rrr_request ON result_review_rounds(workspace_id,created_by,request_id);
CREATE INDEX ix_rrr_turn ON result_review_rounds(workspace_id,turn_id);
CREATE TABLE IF NOT EXISTS result_review_round_items (
 id BIGINT NOT NULL PRIMARY KEY, workspace_id BIGINT NOT NULL, round_id BIGINT NOT NULL, comment_id BIGINT NOT NULL, body TEXT NOT NULL,
 outcome VARCHAR(16) NOT NULL DEFAULT '', reply TEXT NOT NULL, -- 空 | fixed | not_fixed | question；未答复为空串
 replied_at BIGINT NOT NULL DEFAULT 0, replied_by BIGINT NOT NULL DEFAULT 0 -- 智能体答复记 0，具体身份见轮次
);
CREATE UNIQUE INDEX ux_rri_comment ON result_review_round_items(round_id,comment_id); CREATE INDEX ix_rri_history ON result_review_round_items(comment_id);
```
相对评审前：轮次表去掉 `state`、`error_code`、`prompt`、`updated_at`、`updated_by`（消息正文就在会话消息里），增加按 turn 的索引；批注表增加 `client_key`。数量上限：每审查 200 条批注、100 个版本、100 轮。正文 1–2000 字符、去首尾空白、无 NUL。没有发送过任何轮次的审查，发起人可物理删除；其余保留至所属会话或文档删除。
## 11. 接口
前缀 `/api/workspaces/{ws}/result-reviews`，ID 为字符串，列表用统一分页格式。V 为审查版本。

| 方法与路径 | 请求 → 响应 |
|---|---|
| GET `/` | 须带 `subject_kind+subject_id`、`work_item_id`、`conversation_id` 之一 → 只含有权读取的项 |
| POST `/` | `{subject_kind,subject_id,work_item_id?}` → 201 新建，或 200 返回进行中的审查。工作项缺省取文档的 `source_item_id`（L8）或 `item_of(会话)`；缺省关联只在有权限且存在时采用 |
| GET `/{id}` | 审查、版本列表、批注、轮次与答复、`capabilities`、`source_changed`（worktree 为 null，不访问主机）。带 `?known_version=V` 且版本未变时，只返回 `{version,unchanged:true,turn_state,source_changed,hidden_revisions}`（L2）；`hidden_revisions` 是因撤回而隐藏的版本号，含最新版本，有变化时页面清除已显示内容并完整重读（N5） |
| PATCH、DELETE `/{id}` | `{version:V,work_item_id}` → 200；`{version:V}` → 204 |
| GET `/{id}/revisions/{n}` | Markdown `{text}`；差异 `{base_oid,result_oid,files,truncated}` |
| POST `/{id}/revisions` | `{version:V,source_id?}` → 201 新版本与重新定位结果，或 200 `{unchanged:true}` |
| POST `/{id}/comments` | `{client_key,revision_id,anchor:{path,side,start,end},body}` → 201，重放 200 |
| PATCH `/{id}/comments/{c}` | `{version:批注版本}` 加 `body`、`state:"resolved"`、`{state:"open",body?}`、`{revision_id,anchor}` 之一 → 200；DELETE 同路径 `{version:批注版本}` → 204 |
| POST `/{id}/rounds/preview` | `{version:V,comment_ids,conversation_id,chat_agent_id}` → 完整消息、字节数、可见范围提示、`blocked` 原因列表，不写库 |
| POST `/{id}/rounds` | 同上加 `request_id` → 201 轮次，重放 200；同键异参 409 |
| POST `/{id}/decisions` | `{version:V,decision:"accept"\|"reopen",revision_id?,complete_item?}` → 200 |
- **写回工作项**（与接受同一事务）：有关联工作项就记 `review_accepted`，含审查 ID、版本号、轮次数、批注数。`complete_item=true` 时经 `schemes::resolve` 和 `apply_move` 转 done，提交后执行 `automation::settle`；流程不允许则整体 409，用户可取消勾选后再接受。工作项不在 review 时不显示该选项。发送记 `review_sent`，重开审查记 `review_reopened`。现有 `propose_from` 会在完成时生成知识草稿，保持不变。
## 12. 界面
路由 `/workspaces/{ws}/result-reviews/{id}`，从入口跳转。同一页面按 `subject_kind` 显示正文或差异。

| 设备 | 布局与导航 | 批注操作 | 滚动、安全区与键盘 |
|---|---|---|---|
| Desktop ≥1200 | 三栏：文件列表（仅差异）、内容、批注栏 360px；顶栏为版本、状态、接受 | 悬停或聚焦行号/块出现“批注”；拖动或 Shift 选范围；底部常驻“发送 N 条” | 三栏各自滚动；差异只在代码容器横滚；全键盘可用 |
| Pad 768–1199 | 内容满宽；文件与批注为抽屉，横竖屏切换保留草稿和选择 | 点行号选起点，再点选终点；按钮 ≥44×44 | 抽屉内滚动；底栏随键盘上移 |
| Phone 320–767 | 单列；“内容 / 批注 (N)”两个标签；文件用底部选择器；长路径换行 | 同 Pad；输入用底部弹层，显示引用前 6 行；发送、接受固定在底栏 | 代码默认折行，可切换横滚；避开安全区与键盘 |
- 批注卡片：编号、状态、位置状态、引用、正文、各轮答复，以及解决/重开。顶部依次为“位置已丢失”和未解决；已解决折叠。
- 全状态：加载骨架；空态说明怎样选择；差异截断时提示“仅显示部分文件”；主机离线仍可看旧快照，只有载入新版本不可用；发送失败保留批注并给原因；无权限不显示内容。批注一保存就在服务端成为“待发送”，刷新、换设备不丢。正在输入的文字只留在页面内存，离开前提示，不写浏览器存储（与现有会话草稿约定一致）。有轮次进行时每 3 秒重读，会话文件在空闲时每 15 秒重读（发现撤回），页面隐藏时停止。T127 推送可用（收到首个 `events`）且用户是该会话成员时，改为在 `changed` 或含工具结果的批次后重读，推送中断恢复轮询；不另建通道，也不推送审查正文。
- Markdown 用对象自己的渲染组件：文档用 `RichText`，会话文件用 `ConversationMarkdown`，两者加同一个可选属性标出源行号。1 MiB 文档渲染约 2 秒（评审实测），先显示骨架。差异逐文件展开才渲染；补丁按纯文本显示，不执行 HTML。

| 键 `resultReview.` | zh-CN | zh-TW | en-US | ja-JP | ko-KR | ms-MY |
|---|---|---|---|---|---|---|
| title | 审查成果 | 審查成果 | Review result | 成果をレビュー | 결과 검토 | Semak hasil |
| add | 添加批注 | 新增批註 | Add comment | コメントを追加 | 댓글 추가 | Tambah ulasan |
| send | 发送 {{count}} 条给智能体 | 傳送 {{count}} 條給智能體 | Send {{count}} to agent | {{count}} 件をエージェントに送信 | {{count}}개를 에이전트에 보내기 | Hantar {{count}} kepada ejen |
| open | 待发送 | 待傳送 | Not sent | 未送信 | 보내지 않음 | Belum dihantar |
| sent | 已发送 | 已傳送 | Sent | 送信済み | 보냄 | Dihantar |
| replied | 已答复 | 已回覆 | Replied | 返信あり | 답변함 | Dibalas |
| resolved | 已解决 | 已解決 | Resolved | 解決済み | 해결됨 | Selesai |
| reopen | 重开 | 重新開啟 | Reopen | 再オープン | 다시 열기 | Buka semula |
| fixed | 智能体称已修改 | 智能體稱已修改 | Agent says fixed | エージェントは修正済みと回答 | 에이전트가 수정했다고 답변 | Ejen menyatakan telah dibaiki |
| notFixed | 未修改 | 未修改 | Not changed | 未修正 | 수정하지 않음 | Tidak diubah |
| question | 需要说明 | 需要說明 | Needs clarification | 確認が必要 | 설명 필요 | Perlu penjelasan |
| noReply | 未逐条答复 | 未逐條回覆 | No reply to this comment | 個別の返信なし | 개별 답변 없음 | Tiada balasan untuk ulasan ini |
| changed | 原文已改动 | 原文已變更 | Original text changed | 元の文が変更されました | 원문이 변경됨 | Teks asal telah berubah |
| lost | 位置已丢失 | 位置已遺失 | Position lost | 位置が見つかりません | 위치를 찾을 수 없음 | Kedudukan hilang |
| reattach | 重新选择位置 | 重新選擇位置 | Choose position again | 位置を選び直す | 위치 다시 선택 | Pilih semula kedudukan |
| newVersion | 已有新版本，载入 | 已有新版本，載入 | New version available. Load | 新しい版を読み込む | 새 버전 불러오기 | Versi baharu tersedia. Muatkan |
| accept | 接受第 {{number}} 版 | 接受第 {{number}} 版 | Accept version {{number}} | 第 {{number}} 版を承認 | 버전 {{number}} 승인 | Terima versi {{number}} |
| acceptCode | 不会提交或合并代码 | 不會提交或合併程式碼 | Code is not committed or merged | コードのコミットやマージは行いません | 코드를 커밋하거나 병합하지 않습니다 | Kod tidak dikomit atau digabungkan |
| visible | 会话成员会看到引用内容 | 工作階段成員會看到引用內容 | Conversation members will see the quoted text | 会話の参加者に引用が表示されます | 대화 참여자에게 인용문이 표시됩니다 | Ahli perbualan akan melihat petikan |
| restricted | 会话成员可能无权阅读原文 | 工作階段成員可能無權閱讀原文 | Some members may not have access to the document | 文書の閲覧権限がない参加者がいる可能性があります | 일부 참여자는 문서 열람 권한이 없을 수 있습니다 | Sesetengah ahli mungkin tiada akses kepada dokumen |
| noRole | 该智能体没有平台角色，无法逐条答复 | 該智能體沒有平台角色，無法逐條回覆 | This agent has no platform role and cannot reply | このエージェントにはプラットフォームロールがなく、返信できません | 이 에이전트는 플랫폼 역할이 없어 답변할 수 없습니다 | Ejen ini tiada peranan platform dan tidak dapat membalas |

译文为草稿，除中英文外待母语审校；其余提示和错误文案在实施时补齐六语，保存、取消、重试、离线等复用现有键。
## 13. 冲突与待决
**与 T122 的改动重叠**（对照 integration 相对 fdc19367 的差异）：

| 文件 | 本项改动 | 处理 |
|---|---|---|
| `S/conversations.rs`、`C/groups.rs` | §8 的两处抽取；声明一个模块；`remove` 加一行清理 | T122 都改过，须在其合入后做，由该分支负责人确认 |
| `C/run.rs` platform_call_with_slots | 动作说明加一项、拦截 `review-replies` | T122 改了同一函数的准入与审批段；加在 `work-items` 分支旁，位于其准入检查之后 |
| `C/worktrees.rs` | 公开 `manage`，抽出 diff 主体，新增 `public_text` | 须在 T122 合入后做。前两项属第 2 期；`public_text` 由第 1 期与 T122 中后合入的一方接上，否则工作树会话的答复会带出真实目录 |
| `S/entities.rs`、`S/migration.rs`、`migration.lock`、`platform_tools_catalog.json`、`scripts/generate-platform-tools.py`、`platform-read-operations.json`、`src/app/App.tsx` | 末尾追加、重新生成、加页面路由 | 生成脚本按 `ReviewerScope` 排除本项接口，同 T122 排除 `Personal`。迁移排在 `conversation_worktrees`、`notification_service` 之后；目录文件以重新生成为准 |
| `W/conversations/ConversationWorktrees.tsx` | 仅第 2 期：加入口 | T122 新文件 |
| `C/questions.rs`、`Conversation.tsx` | 不改 | 文件入口放在 `ConversationReport.tsx`，T122 未改它 |
| T127、T121 | 不改 | T127 若提供推送，只需换掉 3 秒轮询；移动 App 首期不含本页，可打开网页版 |

- **待决（1 项，属第 2 期）**：T122 是否增加 `view=result`，让发起人看到未跟踪文件内容。建议同意：发起人本来就有主机文件权限，不加则只能审查已提交内容。不阻塞第 1 期。
- **已决**：接受时默认不勾选“完成工作项”；有未解决批注不能接受；只许登录会话，个人令牌不可用（代价是外部脚本不能审查）；首期不含文件树中的 `.md`；接受草稿文档不同时发布；有 T127 推送就用，否则轮询。
## 14. 分期与验收
**第 1 期 · Markdown**（功能不依赖工作树，但 P5 至 P7 与 T122 改同一批文件，须等其合入）：建全部 5 张表，知识库文档与会话文件，发送、答复、重新定位、接受与写回。
**第 2 期 · 代码差异**：前提是 T122 已发布且待决 1 有结论。只加 `worktree` 读取、差异界面和脱敏，不改表。

| 编号 | 期 | 可执行测试 | 通过标准 |
|---|---|---|---|
| R1 | 1 | `cargo test -p ferry-server result_review`：§5 模拟表全部用例，含 N1 四例、围栏内的 `#`、N7 单行 9 KiB，加标题链重复（只在新版、只在旧版、两版都有、上级标题重复、不同上级下同名）、重叠重复、文件头尾、编辑器改写列表 | 与 §5 一致；H1 三例、N1 四例必须为 lost；限制用例按记录断言 |
| R2 | 1 | 同上：§6 每条合法与非法流转；已有进行中审查时重开；三库空库、升级、重复迁移、每条 DDL 后中断再跑 | 非法一律 409 且数据不变；旧表不变；中断可补齐 |
| R3 | 1 | 同上：提交前每一步注入失败后**无人重试**；首个请求慢、重试先到；提交后响应丢失；私聊忙；同一智能体两次加入；提问未答、暂停、续接运行时再次发送或接受；排队仅有 `paused` 项；原有发送测试全部重跑 | 消息、轮次、批注、工作项同成同败；至多一条消息，发给指定成员；没有卡住的审查；提问未了结时返回 409，`paused` 排队不阻塞 |
| R4 | 1 | 同上：以智能体身份调用全部审查接口；答复他人轮次、非本轮批注、已结束轮次；抢占 `client_id`；转派子轮次；无平台角色；提问后续接轮次（私聊、群聊、连续两次提问、`receipt` 尚未写入） | 前六种全部拒绝；本轮和续接轮次答复成功 |
| R5 | 1 | 同上：受限文档收回权限、受限文档发往群聊、只撤回第 2 版（页面已打开）、文档删除、跨空间、非成员 | 快照与引用均不可读；预览有提示；文档删除后无残留行和引用 |
| R6 | 1 | 同上：两人同时发送、接受时文档被改、同一批注同时编辑、载入版本时重新选行；已解决批注在载入新版本后重开并发送；两人同时新增批注 | 前四种一个成功其余 409，不丢输入；重开的批注使用新版本位置；新增两条都成功，同键重试不重复 |
| R7 | 1 | 同上：接受写回，含自定义流程拒绝、工作项不在 review、指派给人、等待人工 | 转换与事件同成同败；拒绝时审查仍为 open |
| R8 | 1 | `npm run e2e -- test-result-review-document`：3 条批注 → 发送 → 测试智能体改 2 条、反问 1 条 → 新版本 → 解决 2 条、重开 1 条 → 第 2 轮 → 接受；会话文件另跑一遍，第 2 轮**从新文件卡片**进入 | 打开的是原审查；编号与答复一一对应；工作项事件正确；1440、900、320px 截图无重叠、无整页横滚 |
| R9 | 1 | 同上脚本：六语、键盘操作、断网重试、刷新后的待发送批注、离开提示、0 条与 200 条批注、2000 字正文、1 MiB 文档；推送可用与不可用 | 核心操作可达，已保存的批注不丢；上限规模载入新版本 ≤3 秒 |
| R10 | 2 | `npm run e2e -- test-result-review-diff`：旧侧与新侧批注、未跟踪新文件、提交前后、改名、截断、二进制、主机离线 | 内容相同时提交不产生新版本；改名为 lost；离线可看旧版 |
| R11 | 1、2 | 服务端测试：真实目录出现在补丁、答复、用户正文中；知识库文档审查发往工作树会话；非发起人、失去 `hosts.files` 的发起人读取 | 数据库、消息、事件、接口响应中均不出现真实目录；无权者读不到审查与快照 |

每期另跑 `cargo check --workspace`、`cargo test --workspace`、`npm run typecheck`、`npm run build`。新脚本放 `e2e/collaboration/` 与 `e2e/agents/`。Figma 暂缺，截图由 R8 至 R10 产出。
### 第 1 期工作包
“现在”= 可在基于 main 的独立分支完成并测试，不碰 `feat/mobile-worktree-notifications` 改过的文件（已对照其改动清单）。整条分支待 T122 合入后再合，避免 main 上有未启用代码。

| 包 | 独占文件 | 内容 | 时机与依赖 |
|---|---|---|---|
| P1 锚点 | `K/reviews/anchor.rs`；先在 `K/mod.rs`、`K/reviews/mod.rs` 声明模块，之后两文件归 P3 | 规范化、切取、定位，纯函数；R1 | 现在 |
| P2 迁移与实体 | `K/reviews/migration.rs`、`K/reviews/entities.rs` | §10 全部 DDL，直接调用 `up` 测试；R2 迁移部分 | 现在 |
| P3 服务（文档） | `K/mod.rs`、`K/reviews/{mod,snapshot,service,api}.rs`、`K/knowledge.rs`、`S/content_assets.rs`、`S/platform_monitor/catalog.rs`（L5）、`S/i18n.rs`、新 `S/i18n/result-review-*.json` | 发起、版本、批注、解决、接受、写回、文档删除；处理函数直接测试，**先不挂路由**；R2、R5、R6、R7 的文档部分 | 现在；依赖 P1、P2 |
| P4 界面组件 | 新 `W/result-review/**`、新 `locales/result-review.json`、`src/shared/i18n/i18n.ts`、`RichText.tsx`、`ConversationMarkdown.tsx` | 页面、选行、批注卡、发送预览、三档布局；按 §11 用模拟数据测试 | 现在；只依赖 §11 |
| P5 发送抽取 | `C/groups.rs`、`S/conversations.rs` | §8 表中两处抽取，并从 `update` 抽取 `recover_in`，无行为变化；与排队设计（包 W3）合并为一次改动 | **等合入**，或由 T122 负责人在其分支直接做 |
| P6 发送、答复、会话文件 | `C/review_delivery.rs`、`C/run.rs`、`C/files.rs`、`C/worktrees.rs`（只加 `public_text`）、`S/platform_tools.rs`（只改可见性）、`K/reviews/service.rs` | 单事务发送、答复动作、文件版本与撤回检查；R3、R4、R5、R7 其余部分 | **等合入**；依赖 P3、P5 |
| P7 接线 | `S/migration.rs`、`S/migration/result_reviews.rs`（由 P2 移入）、`migration.lock`、路由、生成脚本与目录、`App.tsx` | 注册迁移、开放接口与页面 | **等合入**；依赖 P3、P4、P6 |
| P8 入口与验收 | `KnowledgeView.tsx`、`WorkItemDrawer.tsx`、`Timeline.tsx`、`locales/collaboration.json`、`ConversationReport.tsx`、`e2e/collaboration/**` | 四处入口、事件文案；R8、R9 | 文件不重叠，但**须等 P7** |

P1 先提交模块声明，然后 P1、P2、P4 可并行；P3 随后。迁移放在 `S/migration/` 会立即触发锁检查，所以注册前先放在 `K/reviews/`。生成目录、锁文件只由 P7 更新。
## 15. 评审维度补充
| 维度 | 结论 |
|---|---|
| 操作记录、保留 | 发起、发送、解决、重开、接受写现有活动记录，只含 ID 与数量；工作项另记事件。删除见 §6、§9、§10；快照随引用解除由现有回收清理 |
| 模式差异、字段联动 | 旧版本与已接受为只读；最新版本可批注。对象决定会话是否可选；换会话时清空已选智能体 |
| 配置、计算、三方、时区、核心流程 | 上限为代码常量，无用户配置；枚举见 DDL 注释。只有重新定位一种计算，无金额；不新增依赖；无时区字段。仅在消息轮次中增加一个可选动作；不使用时行为不变 |
| 灰度、历史数据、版本兼容 | 无开关，两期分别发布；不影响历史数据；兼容升级。旧服务端返回 404 时隐藏入口。旧版本忽略新表，回退后数据保留 |
