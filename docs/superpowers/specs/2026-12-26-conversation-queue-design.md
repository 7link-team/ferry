# 会话消息队列设计（T127 · Q 期）
日期：2026-12-26 ｜ 状态：**表 `ai_chat_queue` 已通过独立评审**；复查意见 R1–R5 已并入，未实现 ｜ 前置：[实时性设计](2026-12-26-conversation-realtime-design.md) 的 P1；排在 P3、P4 之前

代码基线为 `feat/mobile-worktree-notifications`（`2257e8c6`，之后到 `634fdf4b` 会话代码未变）。`C`=`crates/server/src/conversations.rs`，`S/`=`crates/server/src/conversations/`，`W/`=`src/features/conversations/`。规则来自用户要求，行为参考 Orca 文档，不抄代码。

## 1. 结论
- 新增一张表 `ai_chat_queue`，保存私聊中等待发送的消息，最多 20 条；不改任何旧表。刷新、换设备、关闭页面都不影响。
- **发送与出队在同一个数据库事务内完成**，不存在“已领取、未发送”的中间状态。重启、多节点、取消与发送同时发生，都只有一个结果。
- 回合失败等暂停**由最近一个回合的结果推出**，避免“已失败，暂停还没写入”的空隙；用户点停止则在停止事务内把队列行标为暂停，因为回合可能恰好已成功。
- 排队消息保留入队时的智能体和选项；选项与发送时不同则暂停并说明，不替换。
- 群聊沿用现有机制：消息立即进群，回合由服务端排队，不使用本表。

## 2. 现状
| 事实 | 依据 |
|---|---|
| 私聊排队只有一条，存在页面内，关闭即失效 | `W/Conversation.tsx:444,772` |
| 回合进行中，私聊发送返回 409 `conversations.busy` | `C` 的 `send`（1230 行起）、`has_active` |
| 重复的 `client_id` 返回原消息，内容不同则 409 | `C` 的 `send`；(`conversation_id`,`client_id`) 有唯一索引 |
| 群聊发送总是入库，每个智能体按顺序执行 | `S/groups.rs` 的 `send_from`、`queue_turn` |
| 只有 Claude、Codex 且 Runner 声明支持时可插话，仅限文字 | `S/runs.rs:201`、`S/steers.rs:19` |
| 插话先发消息后改状态；`sending` 会被重发 | `S/steers.rs:249` |
| 每条消息没有任何选项（`Send` 只有文字、`client_id`、附件、引用）；智能体、CLI、模型名、读写权限、目录在建会话时固定，之后没有修改入口 | `C` 的 `Send`、`Configuration`、`for_conversation` |
| 审批方式按会话保存，空闲时可改，须有 `conversations.update`；有活动回合时返回 409 | `S/approval.rs` 的 `update` |
| 推理强度等属于模型配置 `cli_options`，不能逐条选择；每次执行读取当前值 | `crates/server/src/models.rs:883` 的 `cli_provider` |
| 回合失败后私聊变为 `interrupted`，须先恢复才能发送 | `S/run.rs` 的 `finish`；`W/Conversation.tsx` 的 `recoverInterruptedConversation` |

## 3. 交互规则
### 3.1 按键
| 情况 | Enter | Ctrl/Cmd+Enter |
|---|---|---|
| 空闲 | 发送（不变） | 不变（换行） |
| 工作中，默认设置 | 排队，显示为输入框上方的卡片 | 插话到当前回合 |
| 工作中，设置改为“插话” | 插话 | 排队 |
| 工作中，输入框为空 | 无动作 | 插话队首消息 |
- 设置名“工作中按回车”，选项为“排队”“插话”，存本机，与现有 `ui.chat.sendKey` 相同。若用户已选择“Ctrl+Enter 发送”，则 Ctrl/Cmd+Enter 执行上表 Enter 一列，Ctrl/Cmd+Alt+Enter 执行另一列。
- 触屏：点发送按设置执行；长按 400 ms 选择排队或插话，发送按钮旁另有菜单，提供同样选项。输入法组词时不触发。
### 3.2 卡片
- 内容：前两行文字、附件数、引用、状态。操作：插话、编辑、删除、移动、立即发送。
- **排序**：鼠标拖动；键盘和触屏用菜单中的“上移、下移、移到最前、移到最后”，结果用读屏播报。沿用 `BoardView.tsx` 的做法，不加拖动库。
- **编辑**：在卡片内用完整输入框（文字、附件、引用）；智能体提问或等审批时也可编辑。
- **删除**：立即生效，提示中提供“撤销”，撤销会作为新消息加到队尾。
- **全部发送**：两条及以上时可用，按顺序合并为一条，文字以空行分隔，附件依次相连。工作中点击则先合并并留在队列；空闲时立即发送。合并在一个事务内完成，合并后的消息待当前回合成功后发送（用户已认可）。不可用时说明原因：正在编辑或送达、送达结果不明、引用或选项不同、合并后超限。
- **选项**：显示入队时的审批方式；与会话当前设置不同时醒目标出，并提供“改用当前设置”，由人确认后更新该条。
### 3.3 何时发送与暂停
同时满足以下条件才自动发送**一条**队首消息：
1. 会话为 `active`，没有 `queued/running/stopping/waiting` 回合；
2. 最近一个回合（不含自我介绍）为 `completed`，或不存在；
3. 该回合没有未处理的审批或提问（复用 `admission::unresolved`，回答进行中的 `continuing` 也算未处理）；
4. 队首状态为 `queued`，且没有人在编辑；
5. 会话中没有未关联队列的 `pending/sending` 插话，即旧客户端的插话先由 `settle` 处理，不被队列抢先。

- **停止**：`cancel`、`cancel_all` 和放弃提问，在同一事务内把全部 `queued` 行改为 `paused`，原因 `stopped`；**回合刚好已结束时也执行**。`steering` 行只记原因，退回时变为 `paused`。停止到达前已经创建的下一个回合照常存在，页面对它显示“停止”；其余全部暂停。不把 `completed` 改写为 `cancelled`，历史恢复依赖它（`S/messages.rs:128`）。
- **恢复**：点“继续”、对某条点“立即发送”、直接发送新消息、回答提问、发送成果审查，都是人的操作，在自身事务内调用 `lift_stopped`（第 6 节）把 `stopped` 行改回 `queued`。“继续”和“立即发送”还会恢复所选的那条，无论何种原因，并重新检查；其余原因的 `paused` 行不变。所发回合成功后其余自动继续，再次失败则再次暂停。
- 队首为 `paused` 时，后面的消息**不越过它**。审批或提问期间回合仍在运行，不会发送；回答优先于队列。例外：人越过未答的提问直接发送新消息时，只看新回合，它成功后队列继续，旧提问仍可回答；与 Orca 一致。
- **暂停原因**由 GET 按顺序推出，页面必须显示：会话已中断（含自我介绍失败）或归档；有未处理的审批或提问；上一回合未成功；队首自身的原因。

## 4. 各项决定
| 问题 | 决定 | 理由 |
|---|---|---|
| CLI 不支持插话 | 只能排队；“插话”禁用并说明原因；Ctrl/Cmd+Enter 改为排队并提示 | 不假装送达，也不丢文字 |
| 附件、引用 | 排队支持；插话不支持，此类卡片禁用插话。空输入框快捷键遇到时提示，不跳到下一条。@ 提及按普通文字保存，私聊没有提及字段 | 现有插话协议只有文字；跳过会改变顺序 |
| 群聊 | 消息立即可见并由服务端排队。消息下显示“等待〈智能体〉空闲”，可停止该回合；不可拖动或合并。Enter 发送，Ctrl/Cmd+Enter 仅在恰好选中一个可插话的智能体时插话 | 其他成员已看到消息，不能再改序；一人的失败回合也不能拦住全群 |
| 谁可见、可操作 | 仅会话所有者本人，且需 `conversations.run`；其他人一律 404，管理员也不例外。智能体经平台接口也不能调用 | 私聊只有所有者可读（`C:191` 的 `find`） |
| 临发送时编辑 | 开始编辑先占用 60 秒，每 20 秒续期；占用期间不发送。占用与发送都在工作空间锁内，先到者生效；已发送则编辑返回 409，文字移入输入框。占用过期后发送上次保存的内容 | 设备断线不会无限拦住队列；不会发送改到一半的内容，也不会静默丢失修改 |
| 两台设备同时编辑 | 第二台看到“正在其他设备编辑”，可接管；原设备保存返回 409，保留本地文字 | 不静默覆盖 |
| 审批方式 | 服务端在入队时记录，客户端不能指定。发送和插话都要求与会话当前设置**完全相同**，更严格或更宽松都暂停（`optionsChanged`），由人点“改用当前设置” | 回合活动期间不能改审批方式（`S/approval.rs:119`），所以相等即在整个回合内有效，不必改 `ai_turns`；提问后的后续回合也不会放宽 |
| 模型及推理强度 | 入队时保存模型配置的版本 `revision_id`。发送时版本不同、已停用或已换模型则暂停（`optionsChanged`），由人改用当前设置 | 执行时读的是当前配置，不暂停就等于悄悄替换。模型配置每次保存都产生新版本，改名、停用再启用也会触发暂停；安全，但需多点一次 |
| 智能体停用或删除、权限失去 | 发送时用 `Scope::for_actor` 重新检查，失败则该条 `paused` 并记录原因；不自动重试。存储、数据库等临时故障保持 `queued`，由 5 秒巡检重试 | 与立即发送同一套检查；瞬时错误不要求人工处理 |
| 数量上限 | 每个会话 20 条未发送；单条限制与立即发送相同 | 与每回合插话上限一致（`S/steers.rs`） |
| 工作树会话 | 排队不占用工作树，不阻止查看差异、提交、移除；发送前先查工作树：正在移除、已移除、`orphaned` 则暂停；有进行中的操作则保持 `queued`，每 5 秒重试并提示“工作树操作完成后发送”；`failed`、`recycled` 且无操作则暂停；其余走现有准入。`steering` 有对应插话行，仍按 `admission.rs:331` 阻止变更 | 未发送的文字没有执行，拦住清理会形成死锁 |
| 归档会话 | 归档时全部转 `paused`；取消归档后由人继续 | 避免数周后突然执行 |

## 5. 状态
| 从 | 到 | 条件 |
|---|---|---|
| `queued` | `sent` | 与消息、回合写入同一事务 |
| `queued` | `steering` | 与 `ai_turn_steers` 新行同一事务；回合须为 `running`、可插话，且该条的审批方式等于会话当前设置 |
| `steering` | `steered` | `steers::delivered` 同一事务内更新 |
| `steering` | `queued` | 回合已结束且插话仍为 `pending`；同一事务先把插话改为终态 `returned`。原位置不变；期间点过停止则为 `paused` |
| `steering` | `paused` | 回合已结束且插话仍为 `sending`；同一事务先把插话改为终态 `unconfirmed`，原因同名 |
| `paused(unconfirmed)` | `steered` | 停顿的节点后来确认送达，且该行自那以后未被改动 |
| `queued` | `paused` | 停止、永久性拒绝、选项不可用、归档 |
| `paused` | `queued` / `sent` | 仅由人继续 |
| `queued`、`paused` | `merged` / `deleted` | 合并或删除 |

其他转换由带状态和版本的条件更新拒绝，返回 409。`sent/steered/merged/deleted` 为终态：清空文字和附件，保留 7 天，供重复请求返回原结果，随后删除。未发送的行没有期限，直到会话删除。

**插话不重发**：`paused(unconfirmed)` 只提示“可能已送达”，由人选择发送或删除。新网页的直接插话也走本表（`steer:true`）。
- `take`：回合须为 `running` 且租约属于调用者，普通会话与工作树会话相同。不满足（含停止、租约丢失、工作树准入失败）时**返回空列表，不报错**，由下次续租处理停止；只有数据库错误才上抛，否则一次普通停止会让 `execute` 直接退出，会话变成 `interrupted`。交给通道前再核对租约和 `sending`，不符则跳过该条，同样不报错。
- `release`：接受 `running`、`stopping`；租约已丢失则什么都不做。`delivered` 只从 `sending` 或 `unconfirmed` 更新，其他状态不改也不报错。
- `returned`、`unconfirmed` 都是终态，`take`、`release`、`settle` 不再处理，也不再阻止工作树提交和移除（`S/admission.rs:331`）。
- `settle` 对关联队列的插话执行上述退回，不发普通消息；未关联的（旧客户端、群聊）**默认保持今天的自动重发**。若 K3 选择不重发，只在这一处把 `sending` 改记为 `unconfirmed` 并在时间线显示“可能已送达”，不需改表或接口。
- 已知限制：`delivered` 表示已交给 Runner 通道，不是 CLI 已读取（`S/run.rs:1634`）。

## 6. 服务端
1. **发送只抽取一次**，与 [成果审查设计](2026-12-26-result-review-design.md) 第 8 节、工作包 P5 共用，名称和参数以其为准：私聊 `conversations::send_in(s, tx, scope, id, body, resources) -> Result<Sent>`，群聊 `groups::send_in(s, tx, scope, id, body, origin) -> Result<Sent>`，`Sent{created,message,turns}`。函数内读写数据库只用 `tx`，不得用 `s.db`。先做的一方抽取，另一方复用；行为不变。队列只调用私聊版本。
2. `dispatch(会话)`：事务**之前**完成所有经 `s.db` 的读取：`canonicalize`、资源策略、开放条件、`steerable`；SQLite 只有一个连接，在事务内再取会互相等待。随后取工作空间锁，重新核对第 3.3 节条件、该行 `id`、`version`、选项、权限和工作树；调用 `send_in`；该行置为 `sent` 并记 `turn_id`；提交后唤醒。核对不符则重新开始。
3. 发送使用该行的 `client_id`。锁内先查 `ai_turns` 是否已有同一编号，有则直接记为 `sent`，不比较内容。
4. 结果分类：`busy` 与进行中的工作树操作保持 `queued`；5xx 不改状态，下次巡检重试；其余 4xx 回滚后另开事务，按 `version` 置 `paused` 并记原因。
5. 触发：`execute` 返回后（`S/run.rs:450` 附近，`settle` 之后）、入队后、继续操作后，以及 `housekeeping` 每 5 秒一次。巡检只选满足第 3.3 节 1、2 的会话，每批 200 个并按编号翻页。
6. **共用函数**（`S/queue.rs`，除注明外均只用 `tx`，成果审查也调用）：
   - `pub(super) async fn blocks_send(tx: &DatabaseTransaction, c: &conversations::Model) -> Result<bool>`：未发送行是否阻止另一条消息。有 `steering` 行为真；有未发送行且队列**未**暂停为真；其余为假。暂停由 `pause_reason(tx, c) -> Result<Option<&'static str>>` 判断，与 GET 使用同一函数，含推出的暂停和队首暂停。正在编辑、等待工作树操作不算暂停，因此阻止。
   - 调用方：`POST /queue` 为真则入队，为假则立即发送；成果审查为真则返回 409。`POST /turns` 不检查，保持旧客户端行为；`settle`、回答提问也不检查。
   - `pub(super) async fn lift_stopped(tx: &DatabaseTransaction, conversation: i64) -> Result<()>`：只由第 3.3 节列出的人的操作调用。`send_in`、`settle` 不调用；现有 `send` 被 `settle` 复用，须把路由入口与内部函数分开。
   - `conversations::recover_in(tx, scope, id) -> Result<()>`：回合失败后普通私聊为 `interrupted`，`send` 会拒绝，须先恢复。从现有 `update` 抽取：所有者，且有 `conversations.update` 和 `conversations.run`；工作树会话先过 `admission::change`；清空原生会话编号，置为 `active`。已是 `active` 则不改；归档则拒绝。“继续”、空闲时的 `POST /queue` 和成果审查依次调用 `blocks_send` → `recover_in` → `lift_stopped` → `send_in`，任何一步失败都整体回滚。顺序不能变：先解除 `stopped` 会使队列看似未暂停，反而阻止这条消息。
7. **版本**：行 `version` 只在内容或状态变化时加 1；占用、续期、改序不加。`conversations.version` 在内容、状态、顺序变化及开始、释放占用时加 1，续期不加，避免整页重读和重命名误报 409。
8. 占用期限用数据库时钟比较和写入（`db::now_expr`），不用节点时钟。`delivered`、`settle` 按 `conversation_id` 加 `state='steering'` 查行，再核对 `steer_id`，使用现有顺序索引。
9. `files::remove` 增加检查：未发送队列引用的文件不能删除。删除会话时同时删除队列行；巡检清理会话已不存在的行。
### 6.1 接口
均在 `/api/workspaces/{workspace}/conversations/{id}/queue` 下；写操作成功后返回队列；附件只含名称和大小，不含内嵌文字。

| 方法与路径 | 内容 |
|---|---|
| GET | `{enabled,limit,paused,reason,items}`；页面加载和收到 `changed` 时读取，不放进 `/live` |
| POST | `client_id,prompt,attachments,reply_to,steer`；先按 `client_id` 查本表和 `ai_turns`，已有则返回原结果，不比较内容；会话空闲且 `blocks_send` 为假时立即发送，返回 `sent` |
| PATCH `/{q}` | `version,token` 及新内容；或 `use_current_options:true` |
| POST、DELETE `/{q}/editing` | `token,takeover`；占用（返回完整内容）、续期、释放 |
| DELETE `/{q}` | `version` |
| PUT `/order` | `was,order` 两个编号列表；`was` 与当前顺序不同则 409 并返回最新队列 |
| POST `/{q}/steer` | `version` |
| POST `/merge` | `ids`，须为当前可合并的全部消息；重试得 409 时页面重读，不显示错误 |
| POST `/resume` | `id` 可省略，默认队首；工作中则移到最前 |

页面显示空闲但服务端返回 409 `busy` 时，用同一 `client_id` 改投队列。队列非空且未暂停时，新消息一律投队列，避免插到前面。
### 6.2 启用条件
- 节点在 `worker_ids.info` 中报告 `"conversation_queue":1`（`crates/server/src/worker.rs:154`）。所有 30 秒内有心跳的节点都报告后才开放，做法与 `scheduler/nodes.rs:48` 的 `gate` 相同，结果缓存 5 秒。
- 未开放时 GET 返回 `enabled:false`，写接口返回 409 `conversations.queueUnavailable`，页面使用今天的本地排队并标明“仅在此页面有效”。已有队列行仍显示，新节点继续发送。
- 旧网页和当前 App：继续用本地排队和 `POST /turns`；与队列竞争时一方得到 409，不会重复。看不到服务端队列。App 接入本接口另行安排。
- **不能回退到旧程序**：迁移执行后，旧程序启动会因“迁移文件缺失”失败，这是现有规则（`sea-orm-migration` `exec.rs:78`）。已在运行的旧节点可继续到停止，但不能重启。出问题时发布修复后的新版本，或恢复备份并放弃之后的数据。

## 7. 数据模型
只新增一张表，不改旧表和旧数据，不回填。结构已通过评审，再改须重新评审。

| 字段 | 类型 | 必填 | 默认 | 约束 |
|---|---|---|---|---|
| id | BIGINT | 是 | 无 | 主键，雪花编号 |
| workspace_id、conversation_id | BIGINT | 是 | 无 | 会话须为该工作空间的私聊 |
| client_id | VARCHAR(128) | 是 | 无 | 同会话唯一 |
| position | BIGINT | 是 | 无 | 未发送消息按此排序；改序时重写为 1…n |
| state | VARCHAR(16) | 是 | 无 | 第 5 节的值 |
| reason | VARCHAR(64) | 是 | '' | 暂停原因的文案键 |
| prompt、attachments | TEXT；MySQL LONGTEXT | 是 | 无 | 与 `ai_turns` 同格式；终态为 '' 与 '[]' |
| approval_mode | VARCHAR(16) | 是 | 无 | `request`、`assisted`、`yolo` |
| model_revision_id | BIGINT | 是 | 无 | 入队时 `ai_model_profiles.revision_id` |
| reply_to、turn_id、steer_id | BIGINT | 是 | 0 | 0 为无 |
| editing_token | VARCHAR(64) | 是 | '' | 随机值 |
| editing_until | BIGINT | 是 | 0 | UTC 毫秒 |
| version | BIGINT | 是 | 1 | 内容或状态变化加 1 |
| created_at、updated_at | BIGINT | 是 | 无 | UTC 毫秒 |
| created_by、updated_by | BIGINT | 是 | 0 | 0 为系统 |

```sql
-- SQLite、PostgreSQL
CREATE TABLE ai_chat_queue (
  id BIGINT NOT NULL PRIMARY KEY, workspace_id BIGINT NOT NULL, conversation_id BIGINT NOT NULL,
  client_id VARCHAR(128) NOT NULL, position BIGINT NOT NULL, state VARCHAR(16) NOT NULL,
  reason VARCHAR(64) NOT NULL DEFAULT '', prompt TEXT NOT NULL, attachments TEXT NOT NULL,
  approval_mode VARCHAR(16) NOT NULL, model_revision_id BIGINT NOT NULL,
  reply_to BIGINT NOT NULL DEFAULT 0, turn_id BIGINT NOT NULL DEFAULT 0, steer_id BIGINT NOT NULL DEFAULT 0,
  editing_token VARCHAR(64) NOT NULL DEFAULT '', editing_until BIGINT NOT NULL DEFAULT 0,
  version BIGINT NOT NULL DEFAULT 1,
  created_at BIGINT NOT NULL, created_by BIGINT NOT NULL DEFAULT 0,
  updated_at BIGINT NOT NULL, updated_by BIGINT NOT NULL DEFAULT 0);
-- MySQL：同上，仅 prompt、attachments 改为 LONGTEXT NOT NULL，表尾加
--   CHARACTER SET utf8mb4 COLLATE utf8mb4_bin
-- 三库相同
CREATE UNIQUE INDEX uq_ai_chat_queue_client ON ai_chat_queue (conversation_id, client_id);
CREATE INDEX idx_ai_chat_queue_order ON ai_chat_queue (conversation_id, state, position);
CREATE INDEX idx_ai_chat_queue_state ON ai_chat_queue (state, updated_at);
```
没有条件唯一索引，三库无方言差异。迁移用现有 `create_table`、`long_text` 生成，索引先用 `has_index` 判断；追加 `migration.lock`。查询按 `position, id` 排序。down 与 `ai_turn_steers` 一致：拒绝自动删除，避免丢失未发送文字。

## 8. 验收测试
三库用 `e2e/cluster/test-backends.sh`，多节点用 `test-cluster.mjs`；脚本均待新增。“须抓住”列的错误实现必须使测试失败，合并前实际验证一次。

| 编号 | 操作 | 通过条件 | 须抓住 |
|---|---|---|---|
| Q1 恰好一次 | 在 `dispatch` 取锁后、`send_in` 写入后、提交后三处分别杀进程并重启，各 50 次；另让三节点同时调度同一会话 | 每条只产生 1 个回合、1 条消息；提交前被杀则仍在队列 | 拆成“先领取、后发送”，或“先发送、后标记” |
| Q2 重复请求 | 同一 `client_id` 重发 10 次，分别在排队、已发送、已插话、已删除后 | 始终返回同一条及其结果，编辑后再重试也一样；另测直接发送成功但响应超时后改投队列：不产生第二条 | 发送后直接删行；比较内容；不查 `ai_turns` |
| Q3 两设备编辑 | A 编辑时 B 编辑、B 接管、A 保存；A 断线 60 秒；编辑期间另一设备改序、续期 5 次；节点时钟相差 2 分钟 | 改序和续期不使保存失败，也不触发整页重读；第二方被提示；A 得 409 且文字保留；占用期间 0 次发送，过期后发送已保存内容 | 不核对 `token` 或 `version`；改序时增加行版本 |
| Q4 编辑对发送 | 回合结束与开始编辑同时发生，200 次 | 要么编辑成功且未发送，要么已发送且编辑 409 | 取锁后不重新核对 |
| Q5 发送中改序 | 改序、删除、合并分别与发送同时发生，各 200 次；两设备同时改序 | 发送的是提交时的队首；不丢、不重；过期顺序得 409 | 忽略 `was`，用旧列表覆盖 |
| Q6 失败后暂停 | 回合失败、停止、超时、中断，队列有 3 条；另在完成同时、完成后 100 ms 内点停止，各 200 次 | 停止先于下一回合创建时，60 秒内 0 条发送；否则至多已创建的 1 个回合，其余暂停。继续后只发 1 条，成功则余下依次发送，再失败再暂停；旧客户端插话被 `settle` 发出时不解除 `stopped` | 只检查“没有运行中的回合”；只看最近回合的状态；在 `send_in` 中解除暂停 |
| Q7 关闭页面 | 排 3 条后关闭所有页面 | 3 个回合依次完成；回合结束到下一回合创建 p95 ≤1 秒 | 由页面触发发送 |
| Q8 插话 | 在写 `pending`、改 `sending`、交给通道、记录送达后分别杀服务端；节点 A 续租后停顿 40 秒，节点 B 结束回合，A 再恢复；旧客户端插话错过回合时队列有消息；在续租与 `take` 之间停止，200 次 | 未交出的回到队列；不明的为 `paused`；除人工重发外 CLI 侧每条最多收到 1 次；工作树随后可提交和移除；旧插话先于队列发送，不记为失败；停止后回合总为 `cancelled` 或 `completed`，会话不变成 `interrupted` | 沿用旧 `settle`；`take` 不查租约或报错；不关闭插话行 |
| Q9 审批与提问 | 等审批、等回答、回合结束后仍有未答问题，同时回答与调度 | 回答的回合先于队列；未处理时 0 条发送，并显示原因；自我介绍失败时也显示 | 不检查 `unresolved` |
| Q10 权限 | 排队后移除运行权限、停用账号、删除智能体；他人读写队列 | 该条暂停且有原因，0 次执行；他人得 404 | 用入队时的权限 |
| Q11 工作树 | 排队时提交、恢复、移除工作树；操作失败 | 操作不被拦住；提交等结束后自动发送；移除则暂停，不在其他目录执行 | 绕过 `admission`；把临时冲突记为暂停 |
| Q12 混合节点 | 先启动旧节点，再升级其他节点并迁移；停止旧节点；尝试重启旧节点；旧网页并用 | 旧节点在线时不开放，停止后 35 秒内开放；旧节点重启失败且不改数据；无重复、无丢失 | 仅凭本节点版本开放 |
| Q13 合并与上限 | 合并含附件、不同引用、超限；第 21 条；删除被引用的文件 | 顺序正确；失败时原消息不变；超限和删文件被拒并说明 | 先删原消息再校验 |
| Q14 界面 | 1440、900、390、320 宽；仅键盘；读屏；触屏；六种语言 | 全部操作可完成；触控区 ≥44 px；无整页横向滚动；卡片区最高 212 px | 只有拖动能排序 |
| Q15 群聊 | 多成员、多智能体，其一失败 | 与今天相同，不进入本表 | 对群聊套用暂停规则 |
| Q16 选项 | 入队后把审批方式改严、改宽；修改、停用模型配置；换智能体的模型；再插话、继续、合并；改用当前设置 | 任何不同都暂停，0 次执行；改用后按当前设置执行；会话设置不变 | 发送时直接用会话设置；只拦更宽松的情况 |
| Q17 SQLite | 单连接下插话、发送、合并、继续各 100 次，单次限时 5 秒 | 无超时、无互相等待 | 事务内经 `s.db` 读取 |
| Q18 越过暂停 | 分别在失败（行仍为 `queued`）、队首 `paused`、`stopped`、正在编辑、等工作树、`steering` 时发送新消息和成果审查；再测无 `conversations.update` 的用户 | 前三种可发送，会话先恢复，该回合成功后队列继续、失败则仍暂停；后三种被阻止；无权限则拒绝且全部回滚 | 只按行状态判断；不恢复会话 |
| Q19 迟到回执 | Runner 已收到插话而回执丢失；标为“未确认”后回执迟到；人工重发与迟到回执同时发生 | 迟到回执只更新原条目，执行端只见一次；已人工重发的保留两条且说明 | 迟到后仍显示未确认，或再执行一次 |
| Q20 过期的“继续” | 设备 A 点“继续”但请求滞留；设备 B 随后再次暂停；A 的请求到达或重试 | “继续”带它看到的暂停版本，版本已变则返回 409，队列保持暂停；重试返回首次结果 | 旧请求解除新的暂停 |
| Q21 立即发送的次序 | 已有等待中的插话，再对某张卡片点“立即发送”；该卡片因选项变更被拒 | 先按原顺序交出插话，再发该卡片；卡片被拒时插话也不交出，零副作用 | 先交出插话后才发现卡片不能发 |

## 9. 待决定
- **K3 已定（用户 2026-12-27：参考 Orca）**：结果不明的插话不自动重发，标为“未确认”，由人决定是否重发；群聊和旧客户端在私聊的插话同样适用。两种答案都只影响 `settle` 一处，Q8、Q15 按所选答案断言。旧客户端在私聊的插话随同一答案。其余已定：K1 按键设置存本机，K2 终态行保留 7 天，K4 上限 20 条。与 Orca 仍有的差异：群聊没有卡片、改序和合并；App 本期没有卡片；旧客户端用本地排队而不是立即发送。

## 10. 评审维度
| 维度 | 内容 |
|---|---|
| 事实来源；范围 / 不做范围 | 用户 2026-12-26 要求；第 2 节代码；Orca 文档仅作行为参考。本期：私聊队列及插话确认 / 群聊改序、定时发送、新增逐条选择模型或推理强度的入口、App 接入 |
| 流程闭环 / 异常覆盖 / 状态覆盖 | 第 5 节，非法转换返回 409；未知状态只读显示；空队列不显示；上限、断线、占用、权限、故障见第 3–6 节 |
| 操作记录 / 删除保留 | 发送沿用 `run` 记录；编辑、排序、删除不记审计；日志不含正文。终态清空文字，7 天后物理删除；随会话删除 |
| 权限规则 | 工作空间＋所有者＋`conversations.run`；恢复中断会话另需 `conversations.update` |
| 模式差异 / 字段联动 / 状态操作 | 卡片：查看、编辑、正在送达（只读）、已暂停（可继续、编辑、删除）。有附件或引用时禁用插话；被回复消息撤回后按现有发送规则处理。删除可撤销为新消息；其余操作失败时保留文字并显示原因 |
| 校验规则 / 计算逻辑 / 数据模型 / 时间审计 / 索引设计 / SQL示例 | 后四项见第 7 节，每个 `xx_at` 有对应 `xx_by`。无金额；位置 1…n，上限 20。复用 `check_message`、`check_message_resources`；`token` 16–64 位可见字符 |
| 文案完整 / 配置来源 | 上限和时长为代码常量，按键由用户设置；新文案见下；zh-TW、ms-MY、ja-JP、ko-KR 待补 |
| 影响核心流程 / 影响历史数据 / 是否依赖三方 | 私聊发送、插话领取与结算；不改审批、租约规则、放置。后两项均为否；up 只新增表，down 拒绝自动删除 |
| 灰度策略 / 版本兼容 / 逻辑冲突 | 所有节点支持后自动开放；滚动升级兼容；迁移后不能回退旧程序，第 6.2 节。改变默认按键：可插话时回车由插话变为排队 |
| 可测试性 / 验收追踪 / 模糊描述 | 第 8 节；Figma 暂缺；无模糊用语 |
| 响应式交付 | Desktop：卡片与正文同宽，拖动加菜单；Pad：同布局，菜单排序；Phone：单列，默认显示首条和数量，点开全部，避开安全区与键盘。截图由 Q14 产生 |

文案（zh-CN / en-US）：排队 / Queue；插话 / Steer；已暂停：上一回合未成功 / Paused: the last turn did not succeed；继续 / Resume；全部发送 / Send all；可能已送达，请确认后再发送 / It may have been delivered. Check before sending again；正在其他设备编辑 / Being edited on another device；接管 / Take over；工作中按回车 / Enter while the agent works；已停止 / Stopped；选项已变更，请确认 / Options changed. Check before sending；改用当前设置 / Use current settings；工作树操作完成后发送 / Sends when the worktree operation finishes。

## 11. 实施计划
`feat/mobile-worktree-notifications` 合并后开始；W1、W2 可提前。同一文件任何时候只有一个包在改。R=实时性，C=Claude 逐字输出，D=队列；第三列的 A、Q 编号为两份设计的验收测试；“审查 P5/P6”见成果审查设计。

| 包 | 独占文件 | 内容与验收 | 依赖 |
|---|---|---|---|
| W1 基线 | `e2e/agents/probe-conversation-latency.mjs` | 实时性 P0 | 无，可提前 |
| W2 队列表 | 新迁移文件、`S/queue.rs` 中的纯规则 | DDL、状态、`pause_reason` 规则测试；先不注册 | 无，可提前 |
| W3 发送抽取（＝审查 P5） | `C`、`S/groups.rs` | 两个 `send_in` 和 `recover_in`，行为不变，原测试全过 | 合并 |
| R1 推送 | `S/runs.rs`、`state.rs`、`main.rs`、`cluster.rs`、`accounts/{auth,api_tokens,workspace}.rs` | 唤醒、续传、凭据复查；A2、A3、A7、A9、A10 | 合并 |
| R2 写入 | `S/{run,steers,api,questions}.rs`、`S/worktrees/worker.rs`；W3 后接管 `C`、`S/groups.rs` | 写前合并、版本修正、各唤醒点；A4–A6、A11、A13–A15 | W3；接口由 R1 先定 |
| R3 网页 | `W/use-live.ts`、`W/Conversation.tsx` | 推送接收、兜底、立即重读；A1、A8、A12 | R1；与 R2 并行 |
| C1 Runner | `crates/protocol/src/{agent,lib}.rs`、`crates/runner/src/agent/**`、`session.rs` | 能力协商、增量、两段文字夹具；A16 | 合并；与 R 并行 |
| C2 服务端 | R1 后的 `cluster.rs`、R2 后的 `S/run.rs` | 能力传递、限额计数；A5、A16 | R1、R2、C1 |
| D1 服务 | `S/queue.rs`、`worker.rs`、`entities.rs`、`migration.rs`、`migration.lock` | 接口、调度、开放条件；Q1–Q5、Q13、Q17 | W2、W3、R2 |
| D2 接入 | C2 后的 `S/{run,steers,questions}.rs`；`S/files.rs`、`C` | 停止、`take/release/settle`、触发点；Q6、Q8–Q11、Q15、Q16 | C2、D1 |
| D3 网页 | R3 后的 `W/Conversation.tsx`；`W/Composer.tsx`、新 `W/ConversationQueue.tsx`、`conversations.json` | 卡片、按键、排序；Q7、Q14 | R3、D1 |
| D4 验收 | `e2e/**` | 三库、多节点、Q12、Q18 | D2、D3；Q18 的审查部分等审查 P6 |
- 发布顺序：W3 → 实时性 P1（R1–R3）→ Claude（C1、C2）与队列（D1–D4）。若 C 延误，D2 可先做，C2 改为排在其后。审查 P6 也改 `S/run.rs`、`S/files.rs`，排在 D2 之后；`migration.lock` 由 D1 与审查 P7 先后追加。
