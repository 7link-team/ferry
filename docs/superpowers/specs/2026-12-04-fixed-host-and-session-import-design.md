# 固定主机模型与导入 CLI 原生会话（T21）设计

日期：2026-12-04 ｜ 事项：MEMORY.md T21 ｜ 状态：用户已确认方案（“全部实现”）

## 1. 目标

1. CLI 模型增加主机模式：
   - **动态主机**（默认，现状）：执行主机为偏好列表，空 = 任一在线 Runner；主机不可用时换主机，靠 Ferry 记录接续。
   - **固定主机**：只绑定一台主机，可选工作目录；所有轮次只在该主机运行，原生 CLI 会话始终续接；不换主机。
2. 固定主机离线时，新消息不失败：轮次进入“等待主机”状态，会话显示“等待主机 X 上线”，可取消；主机上线后自动执行。
3. 导入主机上已有的 Claude / Codex 原生会话为 Ferry 会话（仅固定主机模型），导入后续接该原生会话；历史消息只读展示；不修改主机文件。

## 2. 不做

- Gemini 等其他 CLI 的会话导入；群聊导入；导入后与主机 TUI 实时同步（导入是一次性的快照）。
- 工作流节点的离线等待（工作流照旧报错，仅主机候选按固定主机收窄）。
- 等待中的轮次之外的多条消息排队：一个会话同一时刻仍只有一个进行中的轮次（沿用现有规则与页面内排队）。

## 3. 数据

`ai_model_profiles` 新增列（迁移 `model_host_mode`，仅加列，`down` 不做破坏性回滚，与仓库惯例一致）：

| 列 | 类型 | 默认 | 约束 |
|---|---|---|---|
| host_mode | VARCHAR(16) NOT NULL | 'dynamic' | 'dynamic' \| 'fixed'；API 模型只能为 dynamic |
| cwd | VARCHAR(1024) NOT NULL | '' | 仅 fixed 可非空；绝对路径，≤1024，不含控制字符 |

校验：fixed 时 `hosts` 必须恰好 1 台（`models.fixedHostRequired`）；dynamic 时 cwd 必须为空（`models.cwdFixedOnly`）；cwd 非绝对路径 `models.cwdInvalid`。

轮次状态新增 `waiting`（等待主机）：属于进行中（会话忙、可取消），调度器不领取。`turn.error` 存本地化消息 `conversations.waitingHost{host}` 供展示。

## 4. 行为

### 4.1 主机选择（`agent_hosts::candidates`、`placement::place`）
- 固定模型：候选只有该主机（忽略创建时指定主机、旧 Agent 绑定、在线兜底）。会话已绑定到其他主机（模型改了固定主机）时视为需要迁移，在固定主机上重新绑定（原生会话清空，Ferry 记录接续）。
- 固定主机离线 / 不可达（含 20 秒重连宽限后仍失败）：会话轮次返回 `conversations.waitingHost`，执行器把轮次置为 `waiting`；其他原因（CLI 未登录、版本等）照旧失败。
- 新会话目录：会话未指定目录且 Agent 无目录时，使用固定模型的 cwd（并视为指定目录，pinned）。

### 4.2 等待与恢复
- `waiting` 轮次在以下时刻重新排队（置回 `queued`）：任一 Runner 上线（控制连接 hello 后）；以及每 30 秒一次兜底。主机仍离线时会再次回到 `waiting`（不新增消息、不重复提示）。
- 取消：与排队中的轮次相同，直接变为 `cancelled`。

### 4.3 导入原生会话
- Runner 新能力 `supports_native_sessions`，会话类型 `native_sessions`：
  - `NativeSessions{runtime, limit}` → 按修改时间新→旧的会话列表（id、标题、目录、更新时间）。
  - `NativeTranscript{runtime, session_id}` → 该会话目录与消息（user/assistant 纯文本，最多最近 200 条、每条 ≤20000 字符）。
  - 读取位置：Claude `CLAUDE_CONFIG_DIR` 或 `~/.claude/projects/*/*.jsonl`；Codex `CODEX_HOME` 或 `~/.codex/sessions/**/rollout-*.jsonl`（标题取 `session_index.jsonl`）。Runner 开启配置隔离时拒绝（`agents.nativeSessionsIsolated`）。只读，不写任何文件。
- 服务端：
  - `GET /api/workspaces/{ws}/native-sessions?agent_id=` 列表（列表信封）；需要 `conversations.create` 与 `hosts.update`；Agent 的模型须为固定主机且 CLI 为 Claude/Codex，否则 409 `conversations.importNeedsFixedHost`；已被本人导入或使用的会话带 `conversation_id`。
  - `POST /api/workspaces/{ws}/conversations` 增加 `native_session_id`：仅单聊；读取会话记录并在该目录探测主机得到绑定；会话直接绑定该主机与目录（pinned），`native_session_id` 设为原会话；标题默认取原会话标题；历史写为只读消息（不进入轮次、不作为 Ferry 恢复上下文）；不生成开场介绍。
- 前端：新建会话表单在单聊且选了 Agent 时显示“从主机导入 CLI 会话（可选）”，列出会话（标题、时间、目录），选中即导入；非固定主机模型显示原因。模型表单增加主机模式切换、固定主机单选与工作目录。会话中 `waiting` 轮次显示“等待主机 X 上线”与停止按钮。

## 5. 兼容

- 旧 Runner 无导入能力：列表接口返回 `runner.agentUpgrade` 提示升级；其余功能不受影响。
- 旧模型默认 dynamic，行为不变。

## 6. 测试

- 服务端：模型校验（fixed 需 1 台、cwd 规则）；候选主机收窄；固定主机离线 → `waiting`，主机上线 → 重新排队并执行；取消 waiting；导入创建会话（绑定、native_session_id、历史消息、无介绍）；列表权限与非固定模型 409。
- Runner：Claude/Codex 会话文件解析（列表排序、标题、过滤元消息/子代理、截断）、隔离配置拒绝。
- 前端：模型主机模式表单；导入选择器；waiting 显示与停止。
- 真实验证：本机 Runner + 本机 Claude/Codex 会话，导入后发送一条消息确认续接原生会话。
