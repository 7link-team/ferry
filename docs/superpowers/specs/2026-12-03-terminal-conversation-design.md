# 终端会话（Terminal Conversation）设计

日期：2026-12-03 ｜ 事项：MEMORY.md T18 ｜ 状态：设计待批准

## 1. 意图与原因

用户在工作时间用电脑，在某台固定主机上长时间使用 Claude Code / Codex 的原生 TUI；外出或其他时间用手机查看进度、下发新指令。要求：

- 会话创建时可选“终端会话”类型，绑定**主机**与 **CLI**；
- 两种视图：**TUI**（原生终端界面）和 **WebUI**（类似 Codex App / Claude Desktop 的对话页），可随时切换；
- 关闭网页后会话在主机上继续运行，任意设备可随时恢复；服务端保存对话记录。

参考实现：Happy Coder（`slopus/happy`，`packages/happy-cli/src/claude/loop.ts`、`claudeLocalLauncher.ts`、`claudeRemoteLauncher.ts`）——两个视图不同时驱动同一进程，而是**交接控制权**；TUI 运行期间通过扫描 CLI 原生会话记录文件把对话实时镜像给 App。

## 2. 目标 / 非目标 / 反目标

**目标**
1. 新会话类型 `terminal`，创建时选择 Agent（仅 Claude、Codex 运行时）、主机（必选，固定）、工作目录。
2. 常驻 PTY：runner 在主机上运行 CLI 原生 TUI，浏览器断开不结束进程；重新连接时回放最近输出，再接续实时流；多个浏览器可同时连接同一 PTY。
3. 记录镜像：TUI 运行期间，runner 读取 CLI 原生会话记录，转换成会话消息写入服务端；WebUI（含手机）实时可见。
4. 控制权交接：任一时刻只有一个“控制方”（TUI 或 WebUI）。WebUI 发消息 → 结束 TUI → 以同一原生会话 ID 走现有无界面 Agent 运行；点“回到终端” → 以 `--resume` / `codex resume` 重新启动 TUI。
5. 手机端默认 WebUI 视图，可切到 TUI 视图；桌面默认 TUI 视图。

**非目标（本期不做）**
- Gemini / Qwen / Kimi 等其他 CLI（二期，按各自会话文件格式逐个接入）。
- 两个视图同时向同一进程输入；把 WebUI 输入当按键打进 TUI。
- 服务端持久化原始终端输出（只在 runner 内存保留回放缓冲）。
- runner 重启后保留 TUI 进程（进程随 runner 结束；会话可通过原生会话 ID 恢复）。
- 依赖 tmux / screen。
- 终端会话改成群聊、或自动迁移到其他主机。

**反目标（即便能跑也算失败）**
- 关网页 / 断网 / 手机锁屏导致 CLI 进程被杀。
- 对话记录丢失或重复（镜像消息必须去重）。
- 两个视图各自跑出分叉的原生会话（同一原生会话 ID 不能同时被两个进程持有）。
- 交接时静默丢掉用户已发出的消息。

## 3. 约束

- 复用现有：会话（`crates/server/src/conversations*`）、Agent 运行与 `native_session_id` 续接（`crates/runner/src/agent/mod.rs` 中 Claude `--resume`、Codex `app-server` `thread/resume`）、运行环境隔离（`provision::Environment`，TUI 必须使用与无界面运行**同一套** executable/home/env，否则会话文件和 resume 对不上）、主机终端（`HostTerminal.tsx`、`hosts/remote.rs`、runner `session.rs` 中 portable_pty、`transport/pty.rs`）。
- 现有 runner 会话模型是“一条连接一个会话”，PTY 生命周期绑定连接；本功能需要 runner 内一个**超出连接生命周期**的 PTY 注册表（按会话 ID 索引），连接只做 attach/detach。
- 须同时支持 Linux / macOS / Windows runner（portable_pty / ConPTY），不引入 tmux。
- 新 runner 能力需按现有方式做能力声明；旧 runner 不支持时创建入口给出明确提示，不可创建。
- 全部文案走 i18n，覆盖仓库现有 6 个语言（zh-CN/zh-TW/en-US/ms-MY/ja-JP/ko-KR）。
- 遵守 AGENTS.md 的资源约定、响应式契约（Desktop/Pad/Phone）。

## 4. 方案比较（已选 A）

| 方案 | 内容 | 取舍 |
|---|---|---|
| **A. 交接控制权（已选）** | 常驻 PTY 跑 TUI + 会话文件镜像；WebUI 发消息时结束 TUI、以同一原生会话走无界面运行；回到终端时 resume TUI | 两视图都随时可看、记录完整；代价是每种 CLI 要解析其会话文件格式；同一时刻只有一方可操作 |
| B. 仅常驻终端 | 只有 TUI，手机也看 xterm | 最省事；手机输入/确认体验差，不符合“手机下发指令” |
| C. WebUI 输入注入 TUI 按键 | 不切进程 | 看似实时，但回复靠抓屏、多行输入与确认框易错，不可靠 |

用户于 2026-12-03 选择 A。

## 5. 已定的设计

### 5.1 数据与状态

- 会话 `kind` 新增取值 `terminal`（与 `private`、`group` 并列）。终端会话为创建者私有，可见性与 `private` 相同。
- 会话配置（现有 `Configuration`）增加：
  - `control`: `"tui" | "web"` —— 当前控制方；新建为 `tui`。
  - `terminal_state`: `"starting" | "running" | "exited" | "host_offline"` —— TUI 进程状态（由 runner 上报，服务端缓存，仅用于展示与判定）。
- 主机在创建时即确定（`host_id` 写入、`pinned_directory = true`），不参与现有“首条消息分配主机 / 释放主机”逻辑。
- 镜像消息写入现有消息表，标记来源 `terminal`，以 CLI 原生消息 ID（Claude jsonl `uuid`、Codex rollout 条目 ID 或行号+哈希）去重。
- 原始终端输出不入库。

### 5.2 runner

- **PTY 注册表**：键为会话 ID；值为 PTY 进程、回放环形缓冲（我定 2 MiB 原始字节）、当前尺寸、已附着连接列表。
- 新协议帧（追加式，不改现有帧）：`ConversationTerminalAttach { conversation, runtime, native_session_id?, cwd, binding, cols, rows }`（不存在则启动、存在则附着并先发回放）、`ConversationTerminalStop { conversation }`（交接或用户结束）、以及 runner→server 的状态与镜像消息事件。
- 启动命令：Claude `claude [--resume <id>] [--model ..]`；Codex `codex [resume <id>] [-m ..]`；环境经同一 `provision::Environment` 应用。
- **会话 ID 获取**：新会话首轮之前没有原生 ID——runner 监视该环境 home 下的会话目录（Claude `projects/<cwd编码>/*.jsonl`，Codex `sessions/**/rollout-*.jsonl`），以 cwd 与启动时间匹配到新文件，即为原生会话 ID，上报服务端写回 `native_session_id`。
- **镜像**：tail 该会话文件，把用户消息 / 助手文本 / 工具调用摘要转成现有消息结构上报；断线期间的增量在重连后按偏移补发。
- **空闲判定**：Claude 以 assistant 消息 `stop_reason` 为 `end_turn` 等结束标记；Codex 以 rollout 中 turn 完成事件；用于交接时判断“TUI 是否在执行中”。
- 进程退出（用户在 TUI 里 `/exit` 或崩溃）→ 状态 `exited`，保留缓冲供查看，不自动重启。
- 每台主机同时运行的终端会话上限：我定 8 个，超出时创建/恢复返回明确错误。

### 5.3 服务端

- REST（遵循 `/api/workspaces/{workspace}/conversations/...` 约定）：
  - 创建：现有 create 接口接受 `kind: "terminal"`，`host_id` 与 `cwd` 必填，Agent 运行时必须是 Claude 或 Codex，否则 400。
  - `GET .../conversations/{id}/terminal`：WebSocket，桥接到 runner PTY（复用 `HostTerminal` 的线协议：二进制为按键/输出，文本为 resize/closed/error）。
  - `POST .../conversations/{id}/control`：`{ "to": "tui" | "web" }` 切换控制方。
- **WebUI 发消息（control = tui 时）**：
  - TUI 空闲：结束 PTY → `control = web` → 按现有流程运行该轮（带 `native_session_id`）。
  - TUI 执行中：前端弹出选择“排队，等终端这一轮结束后发送”（默认）或“中断终端并立即发送”。排队消息在 TUI 空闲时执行交接；排队期间可取消。
- **回到终端（control = web 时）**：若 WebUI 有正在运行的轮次，按钮不可用并提示等待；否则 `control = tui`，以 resume 启动 TUI。
- 主机离线：状态 `host_offline`，WebUI 可读历史，发送与回到终端均不可用并提示原因；主机恢复后由用户点“恢复终端”重新 resume。
- 权限：创建、附着 PTY、切换控制方均需 `conversations.create` 对应会话权限 **且** 该主机的 `hosts.terminal` 权限；附着与切换写入操作记录（复用 `hosts::activity`，动作 `terminal-conversation-open` / `control-switch`）。

### 5.4 前端

- 新建会话对话框增加类型选项“终端会话”；选择后：Agent 列表仅显示 Claude/Codex 运行时，主机与目录必填；并选择审批模式（见 §5.6）；显示一行提示：“终端模式可执行命令（含 Bash），按所选审批模式确认。”
- 会话页顶部视图切换：`终端 | 对话`（只切换视图，不改控制方）。控制方以徽标显示（“终端控制中” / “对话控制中”）。
- 终端视图复用 `HostTerminal` 组件（新增按会话附着的数据源）；对话视图复用现有消息流，镜像消息带“来自终端”小标。
- 默认视图：Phone 布局为“对话”，Desktop/Pad 为“终端”；用户选择按会话记住（本地存储）。
- 手机端终端视图提供常用键条（Esc、Tab、Ctrl-C、方向键），满足 44px 触控目标。

### 5.5 审阅后补充的决定（设计者决定，可被用户推翻）

- **记录去重**：会话文件不是唯一记录源。WebUI 轮次照现有方式由无界面流写入消息；镜像**只在 control = tui 期间**进行，且从 TUI 启动时会话文件的末尾偏移开始读，因此 resume 时重放的历史不会再次写入。
- **执行记录**：TUI 轮次不创建执行（turn/execution）记录、不计入用量配额与运行历史，只产生镜像消息；WebUI 轮次照旧。
- **自定义上游与 Ferry 工具**：TUI 与无界面运行一样经 `provider::prepare` 获得上游配置与密钥（运行在用户自己的主机上，生命周期随 PTY）。Ferry 平台工具桥（`--mcp-config`）本期**不在 TUI 中提供**，只在 WebUI 轮次可用。
- **可见性**：终端会话仅创建者可查看与附着；工作区管理员即使有 `hosts.terminal` 也不能附着他人的终端会话。
- **排队消息**：复用现有 `turns.state = "queued"` 持久化，服务端/runner 重启不丢；用户手动结束 TUI 时，排队消息立即按 WebUI 交接执行；用户可取消排队。

### 5.6 权限与审批模式（用户要求“一样要有审批模式”，档位规则为设计者决定）

- 仅 `permission = on_request` 的 Claude/Codex Agent 可创建终端会话；`read_only` 不可选（创建接口返回 400，前端不列出）。TUI 不施加 Ferry 的工具白名单，可运行 Bash；创建时明确提示。
- 终端会话沿用现有会话审批模式字段 `approval_mode`（`request` / `assisted` / `yolo`），创建时选择、会话中可改，**两种控制方都生效**：

| 审批模式 | WebUI 轮次 | TUI（Claude） | TUI（Codex） |
|---|---|---|---|
| request（逐项审批） | 现有 Ferry 审批 | 默认权限模式；每个需确认的操作同时出现在终端与 Ferry 审批卡片 | `--ask-for-approval untrusted` |
| assisted | 现有规则 | `--permission-mode acceptEdits`（改文件自动，命令仍需确认并同步到 Ferry） | `--ask-for-approval on-request`，`--sandbox workspace-write` |
| yolo | 现有规则 | `--dangerously-skip-permissions` | `--dangerously-bypass-approvals-and-sandbox` |

- **TUI 审批同步到 Ferry**：TUI 等待确认时，WebUI（含手机）出现与现有一致的审批卡片并推送通知，可在任一端处理，先处理的生效，另一端随之消失。
  - Claude：runner 为 TUI 注入 Claude Code 的权限钩子（PermissionRequest/PreToolUse hook），钩子把请求转给 runner → 服务端审批，等待结果后回传 allow/deny；终端中用户直接确认也同样生效。
  - Codex：TUI 没有外部审批接口时，runner 识别等待确认状态（会话文件/输出），在 Ferry 显示“终端等待确认”卡片，处理方式为向 PTY 发送对应按键；若实测无法可靠识别，则 Codex TUI 的审批仅在终端内处理，Ferry 只推送“终端等待确认”通知（降级须在 spike 结论中写明并回报用户）。
- 审批决定写入现有审批记录，标记来源（终端 / 网页）。

## 6. AGENTS.md 评审维度（摘要）

| 维度 | 内容 |
|---|---|
| 事实来源 | 会话/Agent/主机终端/原生会话续接均为项目现有能力；CLI 会话文件格式、`codex resume` 行为以实测为准（见 §7 第 1 项） |
| 灰度 | 依赖 runner 能力声明；旧 runner 不可创建 |
| 流程闭环 | control 仅 tui⇄web；web 轮次运行中禁止切到 tui；tui 执行中 web 发送需选择排队或中断；exited/host_offline 只可读或手动恢复 |
| 异常 | 主机离线、runner 重启、CLI 未登录、会话文件找不到、上限 8、超长输出（2 MiB 回放截断时显示“已截断较早输出”） |
| 操作记录 | 附着与切换控制方记入主机操作记录 |
| 删除保留 | 删除会话 = 现有会话删除规则 + runner 结束对应 PTY |
| 权限 | conversations 权限 + hosts.terminal；工作区隔离沿用 Scope |
| 影响历史数据 | 无既有数据改动；`kind` 新取值与配置字段为追加，旧会话缺省视为非终端 |
| 版本兼容 | 服务端与 runner 均需升级；协议帧追加式 |
| 是否依赖三方 | 依赖 Claude Code / Codex CLI 的会话文件格式与 resume 参数（非公开契约，需版本兼容测试） |
| 可测试性 | 见 §8 |

## 7. 留给实现者的事项

1. **先做验证性 spike**：在 Linux 与 Windows 上实测 Claude、Codex 当前版本——会话文件位置与格式、新会话 ID 的获取、`claude --resume <id>` 与 `codex resume <id>` 能否接上无界面运行（Claude `--print` / Codex `app-server` `thread/resume`）产生的会话，反之亦然。若某一 CLI 不能双向续接，该 CLI 本期移出范围并回报。同时验证 §5.6 中各审批模式的启动参数与 Claude 权限钩子、Codex 等待确认识别。
2. PTY 注册表、帧定义、镜像消息结构的具体代码组织。
3. 镜像时工具调用如何摘要（遵循现有消息展示组件能表达的结构）。
4. 会话文件监视实现（轮询或文件通知）。

## 8. 验收

- 桌面打开终端会话 → 在 TUI 中对话 → 关闭浏览器 5 分钟 → 重新打开：进程仍在、回放可见、对话视图有完整记录。
- TUI 空闲时手机发消息 → TUI 结束、WebUI 运行该轮且上下文连续（能引用 TUI 中的前文）→ 桌面点“回到终端” → TUI 中能看到手机那一轮。
- TUI 执行中手机发消息 → 出现排队/中断选择，两种路径均正确。
- request 模式下 TUI 要执行命令 → 手机收到审批卡片与通知 → 手机批准后 TUI 继续；终端内先确认时手机卡片消失。三种审批模式在 TUI 与 WebUI 下行为符合 §5.6 表。
- 主机离线、runner 重启、上限、旧 runner 均给出明确提示。
- 1440 / 900 / 390 / 320 宽度与 6 个语言下界面无溢出，核心操作可达。
