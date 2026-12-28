# Orca 与 Ferry 深入对比（T141）

日期：2026-12-27。Orca `3a03665`（MIT，Copyright (c) 2026 Lovecast Inc.），Ferry `981912c9`。用户要求：能用的代码逻辑都吸收，但不生搬硬套，按 Ferry 的架构融合或优化。

**做法**：逐领域读双方源码，每条给出 采用 / 改造后采用 / 不采用。由 Codex `gpt-6.2-sol` 只读对照，主代理汇总和取舍；原始报告在 `%LOCALAPPDATA%/ferry-verification/codex-1226/oc1–oc4.out.md`。直接移植的代码必须保留 Orca 的版权和许可声明；只借鉴思路的在提交说明中注明。涉及 `mobile/` 的结论交 App 任务。

## 1. 实施顺序

| 批次 | 事项 | 来源 | 状态 |
|---|---|---|---|
| 一 | 全会话搜索，可跳到未加载的消息，区分“没找到”和“没搜完” | 会话 3 | 已合入 main 7a6ece4d |
| 一 | 插话结果不明时不自动重发，迟到回执可结算；旧“继续”请求不解除新的暂停；立即发送时已等待的插话先行 | 会话 1、2、5 | 已随消息队列合入 main（2026-12-27） |
| — | 主动停止与真实故障分开显示 | 会话 4 | **核实后不需要**：`crates/runner/src/agent/mod.rs:984` 收到停止即以“已取消”结束，不等 CLI 上报；原生会话保留（`run.rs` 的 `finish`）。停止之前已发生的故障仍显示为失败 |
| 二 | 上下文剩余量；较早内容是否被压缩 | 会话 6 | 已合入 main 7a6ece4d |
| — | 回执显示处理人和答案 | 会话 7 | **核实后不需要**：审批已显示处理人，提问已显示答案（`TurnActivity.tsx` 的 `UserQuestion`、`decisionBy`）；提问只能由发起人回答，不必再写回答者 |
| 二 | 重复启动、查询回包、旧代误停三类故障；输入限长分块；草稿识别 | 终端 1–4、9 | 写入终端视图设计第 14 节，随 T123 实施 |
| 二 | 历史按字节分页；原生记录按文件代次和行边界读取 | 会话 8、9 | 前者已合入 main c0789dd6；后者随 T123 |
| 三 | 额度用完显示恢复时间，人工继续；自动续跑另行评审 | 会话 11、CLI 10 | 已合入 main c0789dd6，只读 CLI 自己发来的时间，不额外查询 |
| 三 | 原生会话失效时从固定停止点续写；会话目标只读显示；上传取消与引用竞态；生成图归位 | 会话 10、12–14 | 当前候选已接入。已有真实 Codex 缺失会话续写、原生目标隔离和真实 HTTP 附件竞态证据。生成图已有 Web/App 定向回归。最终候选复验随 MEMORY 清单 |
| 一 | 普通终端：未读取的输入设 16 MiB 上限，超出即结束会话，不静默丢字 | 终端 4 | 已合入 main 7a6ece4d |
| 二 | 普通终端：进入指定目录。**优化**：不等就绪再打字，改为启动 shell 时直接指定目录；SSH 主机仍用命令 | 终端 5 | 候选已接入，`terminal-directory` 实测通过 Windows 特殊字符路径。其余平台沿发行清单验收 |
| 三 | 普通终端：快慢查看者隔离；画面快照；Linux 与 macOS 后代清理 | 终端 6–8、10、11 | 待实施 |
| 四 | 不中断会话的 Runner 升级；键盘与输入法 | 终端 13、17 | 单独评审 |

| 一 | 大文件超限时仍能查看其他改动并提交；丢失的工作树说明哪些内容还能找回 | 工作树 1、2 | 已合入 main c0789dd6 |
| 二 | 起点建议与精确查找；检出耗时测量后再决定是否并行 | 工作树 3、4 | 前者已合入 main c0789dd6；后者待测量 |
| 二 | 界面内暂存与取消暂存；差异打不开时仍显示有无冲突、暂存、未跟踪 | 工作树 5、7 | 候选已接入，索引回退保护定向测试通过。标准包开放需实际功能及 Linux 签名安装、升级、回退矩阵通过 |
| 三 | `.worktreeinclude`、PR 关联的细则并入 T131；LFS 指针识别；冲突只读展示；初始化脚本；Windows 支持 | 工作树 6、8–12 | 并入 T131 或单独立项 |

| 一 | Claude 用自带工具提问时可在会话里回答，不再使回合失败 | CLI 9 | 已合入 main c0789dd6，真实 Claude 端到端通过 |
| 一 | Claude 登录、网关、组织错误分开说明；Codex 启动失败分类；CLI 启动阶段假死检测 | CLI 1–3 | 已合入 main c0789dd6；启动时限定为 120 秒，避免慢主机误判 |
| 二 | 模型支持的推理强度；Claude 按帮助文本判断是否支持该参数 | CLI 4（部分）、5 | `5122c9cb` 已进入 `main` 历史。已有真实 CLI 验收和 Windows 旧 Runner 的自定义 Responses 切换证据 |
| 二 | 按账号区分参数支持的缓存；供应商额度查询 | CLI 4（其余）、10 | 前者暂无已知故障，不做；恢复时间已随会话 11 合入，不额外查询 |
| 二 | 上下文总量按实际答复的模型精确匹配，不取最大值兜底 | CLI 18 | 已随 feat/context-usage 实现 |
| 三 | 流式块归属、后台任务终态、子智能体唤醒的回放用例 | CLI 6、12、17 | 流式块归属已随 T127 P2 合入 c0789dd6；其余并入 T135 E2 |
| 三 | 终端启动引号、退出证明、钩子归属；WSL 诊断 | CLI 7、8、11、14 | 并入 T123；WSL 单独立项 |
| 三 | 换账号后续接的识别；接收与入库之间崩溃的恢复 | CLI 15、16 | 先做故障注入确认，再设计 |

四个领域记录 73 条候选，其中 55 条在核对现有覆盖后进入采用或改造清单，2 条已有覆盖，16 条不采用。实施和验证进度以各条状态和下方验收证据为准。

## 2. 会话

对照了 Orca `3a03665daa935c4ad60e339295e480e0b48ff496` 和 Ferry `981912c9` 加当前工作树中的本地改动。表内按价值÷工作量排序，已有计划只列值得吸收的差异。「没有」指本次核对范围内未找到对应实现。Orca 文件按文件名和行号引用，Ferry 的 `S/` 指 `crates/server/src/conversations/`，`W/` 指 `src/features/conversations/`。

| 编号 | Orca 做法（文件:行） | Ferry 现状（文件:行，或“没有”） | 用户能感受到的差别 | 结论 | 价值 1–5 | 工作量 1–5 | 风险 |
|---|---|---|---|---|---:|---:|---|
| 1 | 投递异常可记为未知，迟到回执可结算；明确未投递才退回队列。`structured-agent-session-handover-dispatch.ts:27、72–90`，`structured-agent-session-late-dispatch.ts:15–80` | 普通消息已有 `client_id` 幂等；Web 发送异常统一显示错误。插话结算仍可能把 `sending` 转成新消息。`conversations.rs:1265`，`S/groups.rs:664`，`W/Conversation.tsx:794–820`，`S/steers.rs:251–273`。T127 已决定插话未知不自动重发。 | 断线后能区分「发送失败」和「可能已送达」，迟到确认能消掉疑问。 | **采用，补 T127 回执验收** | 5 | 1 | 误判重发会重复执行 |
| 2 | 恢复队列的回执和效果一起提交，重试旧操作不会解除更新的暂停。重启、关闭、删除、拆分留下不同暂停原因。`structured-agent-session-queued-resume.ts:1–19`，`journal-domain-queue-reopen-cause.test.ts:20–21、99–106` | Web 目前只有页面级私聊队列。Q 已设计持久队列、暂停、编辑占用及版本。`W/Conversation.tsx:444、681–694`，`2026-12-26-conversation-queue-design.md:52–64、106`。 | 双设备操作时，旧「继续」请求迟到也不会把用户刚停下的消息发出。 | **改造后采用，补 Q 的恢复竞态** | 5 | 2 | 旧请求解除新暂停 |
| 3 | 全会话查找支持按锚点找下一处，逐行缓存计数，明确区分读不全与零命中。`structured-agent-session-find.ts:32–53、123–150、168–215`，`structured-agent-session-find.performance.test.ts:12` | 列表搜标题；会话内对已载入正文做子串过滤。`conversations.rs:608`，`W/Conversation.tsx:1269–1274`。 | 打开长会话即可找到未加载的旧消息，能直接跳到命中。 | **改造后采用** | 5 | 2 | 群聊、共享、撤权后的结果泄露 |
| 4 | 按用户 Stop 的目标和时间界定终态；Stop 前已发生的失败、很晚才发生的失败和系统停止保留原义。`journal-stop-turn-end.ts:3–5、69–82`，`journal-stop-turn-end.test.ts:106–145` | 已有停止中、取消和 Runner 停止链路；结束时按结果映射状态。`conversations.rs:1521–1545`，`S/run.rs:1295–1296、1810–1867`。 | 主动停止不会误显示为失败，真正的故障也不会被一次后来点击遮掉。 | **改造后采用** | 4 | 2 | 完成与停止并发时误改终态 |
| 5 | 已等待的适用插话先于「立即发送」，按原顺序交接；普通卡片、其他设置及暂停卡片保留，目标卡被拒时不先发插话。`structured-agent-session-queued-steer-ahead.ts:56–105`，`structured-agent-session-steer-order.test.ts:89–130` | 插话按 ID 领取；Q 已明确旧客户端插话不能被队列抢先，且限制群聊改序。`S/steers.rs:112–129`，队列设计 `:50、62、77–92`。 | 连续补充的约束按顺序到达，点一张不能发送的卡片不会带出别的文字。 | **改造后采用，补 Q 的交接边界** | 4 | 2 | 不同成员或目标的插话串线 |
| 6 | 上下文环采用最近有效占用；压缩边界使旧用量失效；有来源才展示压缩前后值。压缩命令交接与实际完成分开。`native-chat-context-usage.ts:16–26`，`native-chat-context-usage-summary.ts:24–50、100–101`，`structured-conversation-compaction.ts:39–40` | 有回合用量明细，未见上下文占用和压缩边界投影。`W/Conversation.tsx:97、1489、1556`。 | 用户能看出还剩多少上下文，以及压缩究竟有没有完成。 | **改造后采用** | 4 | 2 | 把计费用量当上下文占用 |
| 7 | 回执可显示提交者和答案；区分空答案与读不到答案；系统审批文案按语言重显，供应商原文保留。`native-chat-resolution-receipt.ts:29–58`，`native-chat-approval-journal-copy.ts:1–3、67–90` | 已有持久人类提问、选择或自由回答、暂停和放弃；审批已显示处理人。`S/questions.rs:136–150、220–245`，`W/TurnActivity.tsx:541–542`。T138 已跟踪子线程审批。 | 换设备打开旧对话时，能核对由谁处理、选了什么，旧系统提示跟随界面语言。 | **采用，补回执语义** | 3 | 2 | 向无权成员暴露答案或审批详情 |
| 8 | 原生记录按字节页读，单条记录派生的兄弟消息同页；未写完的尾行与坏记录分开；检测文件换代或改写。`transcript-tail-reader.ts:103–176、204–238`，`transcript-file-version.ts:59–86` | Runner 导入读取有限历史，服务端有截断提示。T123 已规划原生记录生成聊天。`crates/runner/src/agent/native_sessions.rs:285、969`，`S/imports.rs:314`，终端视图设计 §4。 | 写到一半、记录轮换或恰好分页时，历史少丢行，也少重复。 | **改造后采用，补 T123 读取契约** | 4 | 3 | 轮换后复用旧偏移 |
| 9 | 历史页在同一读快照内拿正文、游标与待办，按实际输出字节预算选行，计入删除 ID 和回执。`journal-domain-history-page.ts:97–150`，`agent-session-history-page-bounds.ts:23–53、80–98` | 消息页按 ID、每页 200 条；Web 加载后直接渲染时间线。执行树另有字节裁剪。`S/groups.rs:194–225`，`W/Conversation.tsx:1274`，`S/runs.rs:740–755`。T127 已规划阅读位置。 | 几条超长输出也不会把打开对话拖得很慢；滚动翻页时更容易稳住位置。 | **改造后采用** | 4 | 3 | 裁剪推进游标导致漏行 |
| 10 | 恢复使用续写请求；有带游标的上下文快照，大工具输出可流式写入文件。长工具尾部的测试覆盖找回更早用户意图。`structured-agent-session-restart-resume-runner.ts:1、42–79`，`structured-agent-session-continuation-context.ts:55–64、186–228`，`journal-sql-continuation-context.performance.test.ts:232` | 有同一执行重连、会话恢复和重试上一轮；私聊恢复上下文取最近 20 条。`MEMORY.md:43–47`，`W/Conversation.tsx:787–792、1593–1598`，`S/messages.rs:116–136`。 | 原生会话无法续接时，用户可继续已有进度，避免再次执行原指令或忘掉早期约束。 | **改造后采用** | 4 | 3 | 把终止点之后的内容带入新会话 |
| 11 | 区分模型与账号额度窗口；按有效重置时间续跑；测试覆盖重启、重复扫描、取消与手动继续竞态。`structured-agent-session-usage-limit-account-verdict.ts:39–65、240–278`，`structured-agent-session-usage-limit-reset-supplied.test.ts:78`，`structured-agent-session-usage-limit-continue-cancel-race.test.ts:94–115` | Runner 已分类额度和限速故障，群聊 relay 能提示挂起；没有发现按供应商额度自动续写。`crates/runner/src/agent/protocol.rs:1038–1040`，`S/relay.rs:443、504–507`。 | 可看到等待原因和已知恢复时间；选择自动继续后，额度恢复只续一次。 | **改造后采用** | 5 | 4 | 超额、误续、跨租户混用凭据 |
| 12 | 分块限制在途数并检查偏移；取消等待写入结算；回收前先标记，竞争中的引用会被拒绝。`agent-session-attachment-pipelining.test.ts:66、109`，`agent-session-attachment-upload-abort.test.ts:81、108`，`agent-session-attachment-sweep.test.ts:95–121` | 已有会话文件、上传中提示、引用校验和未发送附件删除。`S/files.rs:46、267–347`，`W/Composer.tsx:107–110、171–191`。 | 上传中取消或断线后，不会留下半个文件、复活已取消上传或误删已发送图片。 | **改造后采用** | 3 | 3 | 清理与发信同时争用文件 |
| 13 | 生成图片按完成回合投影到回答，保留查看过的输入图，不重写日志。`native-chat-generated-image-answers.ts:113、125、191–192` | 已有会话产物文件和图片预览。`S/files.rs:129–137`，`W/AttachmentView.tsx:38–47`。 | 回答里只出现一次生成图，上传和查看过的原图仍在原位置。 | **改造后采用** | 2 | 2 | 把输入图误归为生成图 |
| 14 | 有独立会话目标，重复操作更新同一目标；区分可由主机控制和只能由 Agent 控制；配额续跑尊重人手动暂停。`structured-agent-session-thread-goal.ts:67–72、186–187`，`native-chat-thread-goal-rows.ts:81–92`，`structured-agent-session-usage-limit-goal-resume.ts:116–117` | Ferry 有协作目标，也有群聊代表团的任务与总结跟进；没有发现会话级原生目标映射。`MEMORY.md:8–12、73–82`，`S/groups.rs:1149`。 | 可在同一会话里看到 Agent 正追踪的目标，并理解为何等待、暂停或结束。 | **改造后采用** | 3 | 4 | 把会话目标与 OKR、群任务或控制权限混在一起 |
| 15 | 结构化日志以序号为准；只有缺少可靠 ID 的原生投影才按边界和出现次数匹配。测试覆盖相同文字和粘连回显跨分页。`native-chat-transcript-projection.ts:43–45、226–227`，`native-chat-pending-sends.test.ts:63、90–115` | SSE 已按连续序号拒绝重复与缺口，普通发送按 `client_id`，历史按消息 ID 合并。`W/use-live.ts:100–125`，`W/history-pages.ts:17–36`，`conversations.rs:1265`。 | 结构化会话已有稳定身份；按文字去重会误吞用户有意发送的第二条相同消息。 | **不采用结构化会话的文本匹配** | 2 | 3 | 假阳性吞消息 |
| 16 | 挂掉的回合可依据归属、代次、同一回合及迟到证据，修正此前的临时中断结论；人 Stop 或清上下文会取消修复。另有本地旧库对账。`structured-agent-session-pending-gone-run-commit.ts:59–113、142–151`，`journal-legacy-reconcile.test.ts:100、249` | 有租约保护、断线恢复和消息回填。`S/run.rs:696、1265`，`S/messages.rs:273`，`MEMORY.md:43–47`。 | 有明确证据时，用户能看到真正的中断原因；仅凭主机本地日志改服务端历史可能推翻已看到的状态。 | **不采用本地日志驱动的终态修复** | 2 | 4 | 旧 Runner 或旧节点改写新回合 |
| 17 | 已核实的是内部续写快照，可流式导出工具正文并标注截断。`structured-agent-session-continuation-context.ts:98、186–228`。面向用户的整会话下载未知。 | 没有查到会话下载入口；T123 明确限制终端内容经导出泄露。`conversations.rs:85–118`，终端视图设计 `:34`。 | 内部快照包含执行上下文；直接交给用户下载会扩大敏感信息的可见范围。 | **不采用内部快照作为用户导出** | 2 | 4 | 泄露工具参数、路径和历史凭据 |

### 采用项的落点与验收

- **1–2 · 投递与恢复。** 复用 Q 的事务、`client_id`、队列版本和授权。旧恢复请求关联它观察到的暂停版本，节点 B 重试时返回原结果。第一步给 `S/steers.rs` 和 Q 的验收补两个场景：Runner 已收到而回执丢失，随后迟到确认只更新原条目；设备 A 的旧继续请求在设备 B 新暂停后重放。两种情况下执行端都只见一次。普通消息通过现有 `client_id` 对账。**移植思路。**
- **3 · 会话内搜索。** 在 `S/groups.rs` 的消息读取上加按会话授权、有界的查找，返回稳定消息 ID 和定位游标，由 `W/Conversation.tsx` 打开对应页。首步只搜调用者可见的持久正文，数据库保有顺序和可见性，各节点都可接请求。验收覆盖未加载页、多个命中、撤权后下一页及过期请求返回。**移植思路。**
- **4–5 · 停止与插话。** 在 `S/run.rs`、`S/steers.rs` 沿用当前回合、工作区写入规则与 Runner 确认，以持久停止事实及租约代次判定。先补目标回合的终态矩阵和「立即发送」准入用例。验收覆盖先失败后点停、点停后供应商报中断、切换节点，以及目标卡被拒时零副作用。群聊已公开消息维持原定顺序，其他人的文字不能被当前操作带出。**移植思路。**
- **6–7 · 显示事实。** Runner 有结构化来源时，先经现有事件链路投影压缩完成和用量；Web 用当前会话权限读取。回执复用 `S/questions.rs` 的处理者身份，由 `TurnActivity.tsx` 显示已获授权的结果，系统文案用 i18n 键。验收覆盖缺窗口、只有压缩开始、压缩后暂缺用量、不同成员同时作答和切换语言。`formatContextTokenCount` 这类纯格式函数可近原样移植，**复制时保留 Orca 的 MIT 版权与许可声明**；状态和权限逻辑按 Ferry 实现。原生 App 展示与读屏 **交 App 任务**。
- **8–9 · 历史读取。** T123 的 Runner 游标绑定已获授权的会话、文件代次和行边界，服务端继续校验原有主机与会话归属。普通会话先给 `S/groups.rs` 历史页加字节预算和稳定详情引用，再用实测决定 Web 是否需要可变高度虚拟化。验收覆盖半行续写、坏行、同路径换文件、同源行多条消息、单条超大输出和翻页时并发写入，换节点继续读也无丢重。**移植思路。** 手机端历史载荷与视口 **交 App 任务**。Orca 可读的 `mobile-transcript-wire-diet.performance.test.ts:85、128、208` 可作验收参考，覆盖按需取全文、保留语义事件及传输预算。
- **10–11 · 继续执行。** 手动续写先在 `S/messages.rs`、`S/run.rs` 用原生会话优先，其次读取固定停止点之前可见的用户意图、未完成事项和必要摘要，通过现有准入创建一轮。额度先做结构化原因、可靠重置时间和人工继续，再评审自动执行。自动领取用数据库时钟、租约和唯一操作身份绑定工作区、会话、停止回合及凭据作用域，重查执行人权限。验收覆盖原生会话失效、长工具尾部、过期账号读数、用户取消、主动换账号、两节点争抢及人工操作竞争。**移植思路。**
- **12–13 · 文件和图片。** 先验证 `S/files.rs` 现有存储的取消与引用竞态，清理前查已提交消息、产物和 Q 队列引用。生成图在 `AttachmentView` 的调用侧按持久文件 ID 和回合归位，沿用会话文件读取授权。验收覆盖跨用户引用、取消与提交竞争、同一产物同时出现在 Markdown 和附件、两张同名不同 ID 图片。**移植思路。** App 上传进度、取消及图片查看 **交 App 任务**。
- **14 · 会话目标。** 首步通过支持目标的 Runner 发布只读目标，存储按会话、原生线程和 Agent 隔离，网页复用会话读取授权。暂停与恢复接口等能力和操作者权限确认后再接。验收覆盖换节点、重复目标事件、两个 Agent 的目标隔离，以及用户暂停后额度恢复仍保持暂停。**移植思路。**

### 执行过程逐行对照

本节固定 Orca `70ee5d12abd7de10111f1f0f0ac6844fde1baad7`。路径和行号指向该提交，Ferry 路径指向本轮候选。事件通过 Runner、服务端已有会话授权和 Web/App 步骤投影。

| 行为 | Orca 源码 | Ferry 对照和处理 | 验收 |
|---|---|---|---|
| 工具结果归属 | `src/shared/native-chat/tools/native-chat-tool-pairing.ts:20–32` 调用 `native-chat-tool-pairs.ts:57–112,115–150`，有 ID 的结果匹配该 ID 的最早调用，缺 ID 的结果匹配最早未结调用。`native-chat-tool-run-rows.ts:64–124` 消费已匹配的结果。 | `src/features/conversations/execution-view.ts` 与 `mobile/lib/features/conversations/data/execution_view.dart` 按工具 ID 更新同一行，继续使用原生 ID 映射和子代理父步骤。 | Web V2 展开中的 MCP 和失败动态工具各保留一行，完成后仍展开。 |
| MCP 与动态工具 | `src/main/codex/structured/items/codex-structured-item-translation.ts:143–176` 提取服务或命名空间、工具、调用身份与状态。`codex-item-result-readers.ts:28–51` 提取文本。 | `crates/runner/src/agent/protocol.rs` 接入 MCP 和动态工具详情。文本输出先脱敏再截断。动态工具的图片和音频载荷省略。内置 MCP 桥沿用服务端记录。 | Runner 断言正常、失败、同一 ID、脱敏和内置桥路径，Web V2 验证完成事件替换正在运行的详情。 |
| 计划、搜索和文件修改 | `codex-structured-item-translation.ts:105–139,179–211,257–312` 分别处理补丁、搜索动作、计划终帧与过程流。 | 命令、文件完成差异和推理摘要沿用现有处理。计划接入 Codex schema 的最终 `text`。网页搜索接入 schema 的动作字段。草稿流、补丁流和搜索仍需原生事件验收。 | Runner 回放覆盖计划非空终帧、空计划和早期草稿，Web V2 用键盘打开并显示计划正文。网页搜索完成态和动作详情通过 Web 定向测试。 |
| 生命周期与迟到事件 | `src/main/native-chat/agent-session-timeline/provider-timeline-item-decisions.ts:27–83` 按条目身份收束终态与后续更新。`claude-streamed-block-identity.ts:68–79` 区分会话、父调用及块身份。 | Ferry 保留已经完成的步骤状态，并依靠回合与父步骤映射处理子代理。未知事件只在有明确定义的投影后展示。 | Web V3、Flutter 执行投影夹具与 Runner 子线程回归。真实退出和重连矩阵单独记录。 |
| 展开状态与虚拟列表 | `src/renderer/src/components/native-chat/messages/disclosure/native-chat-disclosure-store.ts:38–117` 和 `mobile/src/session/native-chat/transcript/viewport/mobile-native-chat-disclosure-store.ts:55–156` 在生命周期较长的会话对象中保留展开状态。 | Web `execution-open.ts` 已按用户、会话和步骤保存。Flutter `conversation_screen.dart` 在最近 32 个房间中按服务、账号、工作区和共享模式记住分组与子代理，原有单房间记录有界。 | Flutter 实测 500 步滚动卸载后重挂、切房返回、同 ID 跨服务器隔离、共享模式隔离。 |
| 长输出和读者位置 | `mobile/src/session/native-chat/transcript/tool-results/use-mobile-native-chat-full-tool-output.ts:56–170` 以预览、请求目标及生命周期守住按需加载。 | `StepRow.tsx` 和 Flutter `rendering/runs.dart` 已按需读取输出并做序号校验。Flutter 的同序号预览变化、旧弹层生命周期和补载历史时分组 ID 改变仍需专项复验。 | Web V2 确认点击前零全文请求，点击后一次读取。真实读屏和设备键盘验收待跑。 |

### 证据边界与验收

- **文件边界**：`codex-file-change-patch.ts:16–43,46–65` 为多文件补丁建立文件头，区分整文件增删和修改。Ferry `codex-items.jsonl:3–4` 记录的修改帧只含 hunk。原先 Runner 只补 `---`，而 `mobile/lib/rendering/diff.dart:22–43` 需要成对文件头才会分文件。候选为已确认的 `update` hunk 补 `--- a/` 和 `+++ b/`，复用原裁剪和展示。Runner 单文件和双文件回放、Web V2 文件头及 hunk 断言、Flutter 双文件折叠和行号用例均通过。整文件增删、重命名和增量仍需对应原生帧。
- **长输出生命周期**：Orca `use-mobile-native-chat-full-tool-output.ts:44–54,81–133,153–171` 比较会话、条目、预览与状态，旧读取失效后忽略回包。Ferry `conversations.rs:2023–2039` 按会话与事件序号读单条记录。Web 以请求路径（含序号）定位全文并取消旧读取，保留原滚动区；Flutter 详情依据事件序号重建，切房时关闭旧路由弹层，读取使用发起时的房间。Web 16 项和 Flutter 48 项定向回归通过，覆盖迟到成功、迟到失败和 A→B→A。
- **同回合历史前插**：Orca `NativeChatToolRun.tsx:89–101` 从消息的披露标识派生工具组展开键。`use-native-chat-transcript-window.ts:68–114,176–190,241–291` 区分订阅更新、顶部前插、跳转和读者接管，按行键补偿视口上方增量。`MobileNativeChatView.tsx:244–306` 在移动端复用前插锚点。Ferry 的投影仍根据步骤生成临时组 ID，但 Web `execution-open.ts:57–69` 和 Flutter `ui/history.dart:183–208` 已按同节点、同类和所含原步骤恢复展开状态。`NodeTimeline.test.tsx:42` 与 Flutter `chat_test.dart:868` 有前插事件的组件回归用例。按房间补齐实时事件的接口仍沿用原游标。E5 同回合历史接口上线前需验证真实旧页前插，并复用 `use-reading-place.ts:33–59,78–95,122–138` 和 Flutter `ui/history.dart:291–344` 校验视口位置。
- **长工具组的可见区与焦点**：Orca 固定提交的 `use-native-chat-tool-run-window.ts:57–106,128–139` 按稳定行键测量，隐藏时保留已绘制范围，仅在读者位于组内时补偿上方行的高度变化。`use-native-chat-tool-run-pins.ts:39–81,90–119` 保留键盘前后可聚焦行、跳转目标和选择区间。Ferry `ExecutionRows.tsx:110–137` 逐批展示成员，点击展开和查看更多时保留当前操作位置。E5 的真实长历史验收需同时测 Tab、跨行复制、展开期间继续输出和视口偏移，再据测量决定是否需要窗口化。
- **E5 Orca 分页链路**（同一固定提交，源码已读）：`src/main/native-chat/agent-session-journal/history/journal-domain-history-page.ts:98–156` 在同一个读事务取得 head、历史页与可选的当前工作状态。`:188–239` 区分初次载入、实时补读与旧页，校验 epoch 和超前游标。`:242–317` 用排他的旧序号选窗，分别报告两端剩余记录。`journal-domain-history-window.ts:98–109,119–128,169–177` 限制读取窗口并保持同序号组完整。`src/main/native-chat/agent-session-wire/publication/history/agent-session-history-page-result.ts:7–31` 分开返回历史窗口游标与实时 head，当前回合的起点在页外也能独立报告。
- **E5 Orca 请求及前插消费**：`src/renderer/src/runtime/native-chat/session-read/structured-agent-session-older-page-loader.ts:28–66` 合并并发旧页请求并按读代次结算。同目录 `structured-agent-session-older-page-read.ts:24–67` 在前插前复核最老锚点，受窗口裁切影响时至多尝试三次。`mobile/src/session/native-chat/transcript/ingestion/use-mobile-older-page-loader.ts:4–7,25–71` 给单次动作共享 15 秒、最多八页的预算，允许跨过无可展示内容的页，忽略已失效窗口的回包。Ferry 可复用合并请求、作废旧响应、区分页失败与耗尽及保留锚点的行为。
- **E5 Ferry 游标与查询证据**：`src/features/conversations/Conversation.tsx:523–529` 以渲染事件的末序号保存恢复游标，`use-live.ts:235–275,302–324` 仅接受连续实时序号，断档经房间级 `after` 补齐。Flutter `mobile/lib/features/conversations/data/sync.dart:214–217,254–286` 同样按 `cursor + 1` 接收事件，`mobile/lib/core/storage/local_store.dart:234` 原子保存事件和实时游标。按回合的稀疏旧页需用独立游标。现有 `crates/server/src/migration/conversations.rs:103–114` 仅按 `(conversation_id, sequence)` 为事件建索引。SQLite 内存探针插入同房间 250,000 条交错事件，目标回合占 1/1000，取倒序 201 条。两种索引均返回从 250,000 到 50,000 的同一页。现有索引执行至少 1,000,800 条 SQLite 虚拟机指令，候选 `(conversation_id, turn_id, sequence)` 至少 1,400 条。两者均是每百条指令采样的下界。探针没有修改项目数据库。PostgreSQL 16 的临时表用同样分布，新增索引前顺序扫描过滤 249,750 行，单次 23.165 ms。新增索引后倒扫复合索引取得 201 行，单次 0.754 ms。MySQL 8.4.8 新增索引前按房间索引倒扫 200,001 行，单次 48.4 ms，新增索引后覆盖索引扫描 201 行，单次 0.0631 ms。两库分别返回 201 行，序号从 50,000 到 250,000。这是隔离实例的临时表执行计划，生产模型的锁、恢复和跨版本验证仍待完成。
- **E5 候选设计，待实现及验收**：复用会话与回合授权、预览、条数和字节上限，为 `/events` 增加 `turn` 和排他 `before`。从回合尾页起请求，页内升序并回显分页模式与回合身份。旧客户端继续走连续 `after`，新客户端校验回显再合并历史页。切到有界初次回放前，服务端须提供与初始页一致的已提交实时水位，独立覆盖待审批与活跃工具，再从该水位恢复连续实时读取。Web 和 Flutter 按房间与登录身份隔离请求及缓存，用全局序号去重，沿用展开状态，在同节点、同类别且共享步骤的组中定位前插后的视口。组拆分规则、并发追加、撤权、切房和旧服务端重连兼容待验证。复合索引作为追加迁移候选，先核对三库执行计划与安装、升级、回退影响，再评审。此处为设计证据，项目数据库没有写入。
- **E5 Ferry 接入条件**：`history_snapshot`（`crates/server/src/conversations.rs:530–544`）可让成员权限、回合归属、已提交水位和旧页处于同一读快照。`crates/server/src/conversations/run.rs:1229–1244` 在写入事件时推进房间全局序号。旧页先按回合、`sequence <= head` 和 `sequence < before` 倒序扫描，再把结果按序号升序交给客户端。遇到条数或字节上限时，用最旧的已返回事件推进 `before`。现有会话历史只在同一快照能返回待答请求和活跃工具、并经断线补读验收后才切换为有界回放。Web 和 Flutter 当前已能通过既有步骤识别前插后仍属同一组的展开状态，分别通过 46 项和 30 项定向验证。同回合真实分页和滚动位置仍待实测。
- **E5 当前工作状态的复用边界**：Orca `journal-domain-history-page.ts:112–146` 在同一事务调用 `readJournalSqlWork`，用逻辑游标和物理游标同时判断状态能否复用。Ferry `crates/server/src/conversations/runs.rs:110–121,237–272` 从已选回合的事件推导正在运行的步骤，当前返回每线程最后一个运行工具的名称和摘要，查询走独立的 `s.db`。这可以复用步骤归属和终态判断，现有响应无法恢复同线程的并发工具或客户端展开行，也不具备与初始页一致的水位。初次回放切换前需要验证：最早的活动工具落在尾页之前、另一线程同时活动、其中一个在取页后完成时，初次快照仍有完整的可见活动行，随后实时事件只收束对应工具。待答审批沿用回合已有的服务端状态。
- **E5 索引上线条件**：Ferry 的 PostgreSQL 迁移在事务内持有所有权锁，普通建索引会挡事件写入。并发建索引需要由持有同一所有权锁的专用会话在事务外创建并验证有效性，处理取消后留下的无效索引。MySQL 独立实例需验证在线建索引的元数据锁等待和断线接管，PXC 另按实际模式验证。SQLite 需测独占升级耗时、崩溃后重跑和版本回退。三库都需对大房间中的稀疏回合核对新旧查询计划和结果，并保留房间实时路径的现有唯一索引。Codex 和 Claude 的独立评审均已返回，当前方案未通过。PostgreSQL 现有迁移在事务内，需验证专用会话所有权及无效索引恢复。MySQL 需限制元数据锁等待，PXC 需按三节点实际模式测量写入停顿。SQLite 需验证超过 70 秒的成功迁移不会被等待分支误报。分页还需以同一快照恢复活跃工具，并实测旧节点的实时游标回退和跨版本兼容。本项尚未添加或执行迁移。
- **折叠和可达性**：Orca `MobileNativeChatToolRun.tsx:237–300,303–317` 保留同一个折叠按钮，发布展开状态，并在需要时挂载成员列表。`native-chat-tool-line-identity.ts:9–32` 用调用 ID 与出现次数区分重复 ID。Ferry Web `StepRow.tsx:180–216` 以按钮和 `aria-expanded` 公开状态，Flutter `ui/execution_history.dart:131–180` 以 `Semantics` 和可聚焦控件公开状态。候选继续采用 Ferry 的步骤 ID 与请求绑定。两端自动化通过，实体读屏的聚焦顺序与运行中播报待验。
- **从链接关闭过程面板后恢复焦点**：Orca 固定提交的 `src/renderer/src/components/native-chat/tools/tasks/dock/worker-dock-focus-return.ts:6–18,26–44` 在面板卸载后检查焦点，回到原入口或同一会话内可聚焦的目标。Ferry `Conversation.tsx` 现在也记录从 URL 打开的过程面板，关闭时优先保留用户已聚焦的控件，其次回到原入口，直接链接则回到消息区。回归先复现焦点落到 body，再验证消息区及现有控件分别接管焦点。浏览器 V5 覆盖键盘关闭、鼠标关闭和刷新的链接。
- **Claude 推理展示**：Orca `claude-streamed-block-identity.ts:156–218,220–283` 用会话、父调用、原生消息和块索引区分主流、子流及迟到的结束帧。`claude-streamed-thinking.ts:45–94,96–169` 维护同一行的暂存内容与终态，终帧没有正文时保留预览，流结束时仅清理本流。Ferry `protocol.rs:658–681` 在最终助手消息里给每个非空推理块分配递增 ID。`protocol.rs:1486,1534–1542,1664,1860` 只让主流进入增量路径。`protocol/claude_text.rs:54–120` 只投影普通正文。`fixtures/claude-partials-tools.jsonl:15` 已有一条思考增量，`tests.rs:2898–2955` 当前以剔除流消息后终态一致为准。录制里的流式正文与终帧摘要不同，另外有签名增量。Ferry 在已绑定主流的身份可证实后，用同一 Thinking 步骤显示运行状态和已有 CLI 最终摘要。不会写入流式思考正文和签名。Runner Claude 定向 36 项通过，覆盖录制回放、重复帧、晚到终帧、无正文时收尾和子流隔离。子流沿用最终摘要，流式身份仍缺实际录制。Orca 把根流关闭与全部关闭拆开（`claude-streamed-thinking.ts:157–165`），同流新消息只结束同一会话及父工具下的旧块（`:25–32,82–115`）。核对 `claude-partials-subagent.jsonl` 共 18 帧，带父工具的只有一条 `user`，没有子流增量。子流验收须覆盖两个父工具的块索引相同、根流先完成、终帧缺失和重复终帧。
- **搜索入口**：Orca `NativeChatRailSearch.tsx:39–86` 在组合输入结束后才响应查找快捷键，用活动选项及状态向辅助技术报告位置。Ferry `MessageSearch.tsx:80–111` 已用活动选项和方向键，原先外层 Escape 仍会在输入法选词时关闭面板。候选补上组合输入检查，复用现有键盘回归测试。Orca `session-search-engine.ts:110–178,224–255` 是跨会话检索，游标冻结检索窗口并回报候选不完整。Ferry `conversations/search.rs:96` 属于已授权会话的有界查找。跨会话全文索引属于独立需求，当前保留项目原有授权及会话入口。

- **代码已核实**：表内 Orca 行为以可读实现和测试断言为依据。Ferry 的实时事件、普通发送幂等、历史分页、提问审批和附件权限均核对了源码。T127 已确认群聊未知插话由人处理，覆盖了队列设计第 198 行的旧待决说明。
- **推断**：Ferry 的竞态表现、性能收益和工作量是基于静态路径的判断。第 15 项的出现次数测试可供 T123 原生回显参考，文本相同本身不足以确认投递。第 16 项如果将来需要修正终态，应先有服务端可审计的证据与授权。
- **Codex 网页搜索补查**：`src/main/codex/structured/items/codex-structured-item-translation.ts:181–211` 用查询、地址和匹配词描述动作，以动作是否存在推断 Orca 日志条目的状态，并可显示独立搜索结果。Ferry `crates/runner/src/agent/protocol.rs:810–831,937–991` 用 App Server `item/started` 和 `item/completed` 判定状态，沿用 `WebSearch` 分类及原生 ID。动作详情显示安装版 `ItemCompletedNotification.json` 定义的查询、地址、匹配词和动作类型。独立搜索的结果数组在此 schema 中是任意 JSON，当前显示范围只包括已定义的动作字段。`src/features/conversations/NodeTimeline.test.tsx` 通过展开中的同一行转为完成态并显示 `openPage` 的测试。Runner 有查询、打开页面、页内查找的 schema 夹具。真实探针因上游 HTTP 401 没拿到搜索事件，原生端到端待验。
- **浏览器复验**：`e2e/agents/test-execution-view-ui.mjs` V2 在 1440、900、390px 的私聊与群聊打开搜索详情，模拟完成事件，检查同一行维持展开并展示动作。生产 Web 的 V2/V3/V5/V7 全部通过。该用例通过 API 夹具供给事件。
- **Flutter 全文换序号补验**：Orca `mobile/src/session/native-chat/transcript/tool-results/use-mobile-native-chat-full-tool-output.ts:44–54,81–133,153–169` 在请求目标失效后拒绝迟到的内容；Ferry `mobile/lib/rendering/runs.dart:267–297,490–514` 让打开的详情接收行更新、按事件序号重建正文，并在旧正文卸载后丢弃响应。`mobile/test/render/rendering_test.dart:130` 实测先请求旧输出，打开的详情收到新序号，再请求并显示新输出，旧成功响应最后回到也不会覆盖。渲染套件 19 项通过，含新搜索步骤的本地化标签。
- **待实测**：已从固定 Orca 提交补齐搜索、桌面视口与手机会话入口源码。真实辅助技术、实体设备、整会话用户导出，以及同回合前插事件后的视口和分组行为仍缺验收证据。

## 3. 终端与长期进程

Orca 对照提交为 `3a03665daa935c4ad60e339295e480e0b48ff496`。最值得带进 Ferry 的是四个具体机制：**按进程代次收口附着和清理、只允许一个终端查询应答者、按查看者隔离背压、按同一输出边界恢复画面和接续流**。T123 已设计常驻 PTY、只附着、单写者、断线回放、退出核验和未知投递处理。下表比较的是这些设计还可以从 Orca 补到的实现细节。

**证据**　【实】本次读到的源码或测试断言，测试未运行；【推】对 Ferry 的影响或拟议实现；【未知】本地缺源码，或尚无运行证据。按价值÷工作量排序，同分优先安全与正确性。表中 `D` 指 Orca `src/main/daemon`，`T` 指 Orca `src/shared/terminal`，`R` 指 Ferry `crates/runner/src`，`S` 指 Ferry `crates/server/src`，`W` 指 Ferry `src/features/hosts`，`稿` 指 T123 设计。

| 编号 | Orca 做法（文件:行） | Ferry 现状（文件:行，或“没有”） | 用户能感受到的差别 | 结论：采用 / 改造后采用 / 不采用 | 价值 1–5 | 工作量 1–5 | 风险 |
|---|---|---|---|---|---:|---:|---|
| 01 | 【实】`D/terminal-host/terminal-host-session-create.ts:33–96` 等旧进程清理完成；只附着请求遇到退出竞态立即失败。`D/providers/routing/daemon-attach-owner-lookup.test.ts:218,292,311` 覆盖旧代仍存活、各代均确认无主、某代盘点失败。 | 【实】普通终端每次连接创建 PTY，断开后重连是新 shell。`S/hosts/remote.rs:233–245`，`R/session.rs:1109–1126`，`W/HostTerminal.test.tsx:44–58`；稿:40–49,185 已规划 T123 所有者。 | 【推】重连遇到失联或迟到响应时，用户看到核对状态，避免重复启动。 | 改造后采用 | 5 | 2 | 旧代仍在运行或写入 |
| 02 | 【实】`T/pty/ingress/pty-startup-ingress.ts:19–24,284–321` 主机答部分查询并剥离，避免查看端重复应答；询问进程已消失时吞掉过期查询，防止回包落进后继 shell。 | 【实】`W/HostTerminal.tsx:122,131–134` 直接把 xterm `onData` 送回 PTY，特意允许 ConPTY 启动查询回包；稿:70 已把提示响应纳入独占写权。 | 【推】两端同时打开 TUI 时只回一次；历史重放不会在当前提示符里打出旧回包。 | 改造后采用 | 5 | 2 | 重复回包、回放写入或启动卡住 |
| 03 | 【实】`D/terminal-host/terminal-host-fenced-termination.ts:28–95` 校验进程代次、启动预约、Agent 归属、附着和可选空闲证据；异步探测前先占住确切实例。 | 【实】`R/session.rs:1217–1226` 普通终端按连接清理；稿:47–49,185–187 已要求退出证明、撤权及旧代拒绝。 | 【推】迟到的关闭、清理或管理员操作不会杀掉后来启动的实例。 | 改造后采用 | 5 | 2 | 把“请求已受理”误报为“已退出” |
| 04 | 【实】`T/input/terminal-input.ts:35–72` 按 UTF-8 字节限长及分块；`T/input/terminal-bracketed-paste-text.ts:4–34` 处理内嵌 ESC，记录无包裹长输入可能被截断，以及 ConPTY TUI 可能将裸 LF 当提交。 | 【实】`W/HostTerminal.tsx:131–134` 编码后直接发送；`R/session.rs:1145–1150,1197–1199` 写队列无界。稿:72,192 已定拒绝控制序列、首发单行、多行后置。 | 【推】长输入或慢写入不会堆满 Runner；中文和 emoji 不会在文本分块时损坏。 | 改造后采用 | 5 | 2 | 半笔写入、换行误提交 |
| 05 | 【实】`D/sessions/session-shell-ready-barrier.ts:245–300` 区分进入行编辑器与等待超时；同名测试 `:48,63` 覆盖 rc 文件仍读 stdin、用户已按回车两种情况。 | 【实】`W/HostTerminal.tsx:94–104` 主机元数据返回后直接发目录初始化命令；`R/session.rs:1097–1122` 启动登录 shell。 | 【推】慢启动或 rc 文件提问时，Ferry 的目录命令不会被当成问题答案。 | 改造后采用 | 4 | 2 | shell 集成失败时错误代填 |
| 06 | 【实】`D/sessions/session-output-plane.ts:168–172` 将 resize 记入输出应用顺序；`D/emulation/conpty-reflow-viewport.ts:121–171` 只修普通缓冲的 ConPTY 视口，应用自有滚动区交给应用重绘。 | 【实】`W/HostTerminal.tsx:136–149` fit 后上报；`S/hosts/remote.rs:359–365` 和 `R/session.rs:1012–1018,1201–1207` 转发、限尺寸并调整 PTY。稿:40,70 已划定写者控制尺寸。 | 【推】窄窗口只读查看不会挤乱操作者的画面；重连恢复后软换行和光标一致。 | 改造后采用 | 4 | 2 | 依赖 xterm 私有缓冲结构 |
| 07 | 【实】`D/transport/stream/daemon-stream-backpressure.ts:195–270` 停滞卸压、换代清状态；同名测试 `:31,54,78,141` 覆盖洪泛不拖累邻居、持续打字也不延长停滞期限、同 ID 重生、无查看者跳过暂停。`daemon-stream-keep-tail-drop.ts:34–136` 保尾并发缺口。 | 【实】已有有界输出队列、双向分流和心跳优先，`S/hosts/remote.rs:300–383`，测试 `:828,871,896`；`R/session.rs:1131–1169`。稿:40,45,130 已定有界回放和截断提示。 | 【推】慢手机或挂起标签页只落后自己的画面，其他查看者和前台任务仍能继续。 | 改造后采用 | 5 | 3 | 全局暂停导致 TUI 不读键；缺口被当成连续数据 |
| 08 | 【实】`D/sessions/session-output-plane.ts:202–220` 解析屏障与输出序号；`D/emulation/headless-emulator-snapshot.ts:29–53`、`terminal-frame-restore-sequences.ts:13–90` 保存主屏／备用屏、绝对和保存光标、模式及制表位。`D/sessions/suspended-emulator-checkpoint.test.ts:13,83,134` 覆盖半截转义、Kitty 模式栈、滚动区和组合字符。 | 【实】`W/HostTerminal.tsx:75–83,111–122` 只有页面内 5,000 行和实时字节；`R/session/agent_reconnect.rs:268–340` 的序号、ACK 和去重用于结构化 Agent 事件。稿:40–45 已规划 PTY 内存回放。 | 【推】输出环已覆写时，重连仍能恢复当前 TUI 画面，避免只收到最后几段控制字节。 | 改造后采用 | 5 | 3 | 快照边界错位、终端查询副作用 |
| 09 | 【实】`T/input/terminal-composer-draft.ts:184–280` 用边框、光标、占位样式、页脚和软换行识别草稿。Codex 超高草稿只露尾巴时，完整文本读取返回 `null`；Claude 隐藏光标要有额外边框证据。【未知】完整提交状态机缺源码。 | 【实】普通终端无检测；稿:70–75,198–205 已有空输入、重验、只发一次和原生记录确认，`MEMORY.md:217` 记有误批准对照。 | 【推】长草稿、建议文本、重绘或审批插入时，聊天端更可靠地禁发。 | 改造后采用 | 5 | 3 | `null` 被误当空白；画面与实际 stdin 状态有竞态 |
| 10 | 【实】`D/process-scopes/terminal-slice-binding.ts:32–85` 建 `BindsTo`／`After` 的 slice 并核对已有绑定；`terminal-scopes-runtime.ts:196–250` 给终端单独 scope，发现原 slice 消失时避免悄悄重建失去约束的同名 slice。 | 【实】`R/session.rs:1121,1223–1226` 普通 PTY 杀并等待根；稿:93,186 已要求验证 cgroup v2、禁止迁出；`MEMORY.md:213` 是服务停止验证。 | 【推】后代脱离进程组后仍能按终端归属收尾；监管不可用时明确拒绝 T123 启动。 | 改造后采用 | 5 | 3 | scope 归属错误、权限委派失效或后代迁出 |
| 11 | 【实】`D/terminal-host/terminal-host-session-shutdown.ts:65–101` 等活的物理实例收尾，已退出的只释放句柄，避免 PID 复用误杀；`D/sessions/terminal-descendant-shutdown.ts:17–87` 合并进程表探测，发信号前核验身份，给脚本保留 TERM 宽限。【未知】原生扫描依赖缺失。 | 【实】`R/session.rs:1217–1226` 后台杀根及回收；稿:47,93,186 已要求退出不明时隔离，macOS 未证明前不上线。 | 【推】正常关停能报告清理未核实，减少残留后台任务和误杀。 | 改造后采用 | 4 | 3 | 漏掉扫描前已脱离的进程；PID 被复用 |
| 12 | 【实】`D/pty-subprocess/daemon-pty-physical-owner.ts:61–87` 请求终止 Job 和 ConPTY，并区分发出请求与进程退出；`D/terminal-host/terminal-host-handover.ts:70–72` 拒绝交接不可释放的 Windows 宿主 Job。【未知】原生创建、嵌套 Job 和句柄次序。 | 【实】`R/process_job.rs:18–38` 是启动后加入；普通 PTY 不走该路径，`R/session.rs:1177–1185,1217–1226` 已有退出轮询、排空和后台关闭。稿:27,93,186 已要求创建时入 Job；`MEMORY.md:219` 已记录旧 ConPTY 卡死修复。 | 【推】现有排空路径继续防止关终端卡死；当前 Orca 证据不足以给 Ferry 更可靠的 Windows 创建方案。 | 不采用 | 5 | 4 | 过早关闭 Job 句柄后失去退出核验能力 |
| 13 | 【实】`D/launch/daemon-live-handover.ts:201–301` 启候选、导出、导入、退休、换端点；同目录 `daemon-live-handover-rollforward.test.ts:31,193` 覆盖认领前保旧、认领后前滚。`D/terminal-host/terminal-host-handover.ts:65–101` 要求独立宿主并拒绝过渡中的会话。 | 【实】`R/runtime.rs:121–177,328–365` 控制连接重连，Runner 升级则停止接单、等在途结束再激活；`MEMORY.md:213` 已有有界停机。稿:46–47 区分服务端重启和 Runner 重启。 | 【推】未来兼容升级可以保留同一 PID、PTY 和 TUI；会话进行中遇到不兼容升级时继续由旧宿主管理。 | 改造后采用 | 5 | 5 | 双所有者、跨版本状态损坏、宿主逃离服务清理边界 |
| 14 | 【实】`D/history/storage/terminal-history-session-writer.ts:62–119` 私有 checkpoint、代次日志、替换后轮换，Windows 临时 EPERM 有重试测试 `:53`。`D/providers/adapter/daemon-pty-cold-restores.ts:27–52` 可给新进程恢复历史，之后先提交其新屏幕再追加记录。 | 【实】稿:47,49,81 规定 Runner 崩溃时内存回放丢失，保留占用和监管身份，原生记录归 CLI；支持核实后人工恢复。 | 【实】Orca 可恢复旧屏幕内容；【推】Ferry 照搬会额外保留可能含密钥的终端画面。 | 不采用 | 3 | 3 | 敏感输出落盘；旧画面被误认成原进程仍存活 |
| 15 | 【实】`D/terminal-host/terminal-host-session-create.ts:61–71` 重附先解除旧客户端；`D/server/daemon-session-attachments.ts:39–83` 每会话记录一个流客户端；`daemon-request-router.ts:237–278` 写和 resize 路由没有检查该附着 token。 | 【实】`S/hosts/remote.rs:233–260,355–369` 普通终端是单连接授权和 I/O；稿:34,70,187,190 已定多端可看、带代次单写、逐次鉴权。 | 【推】Ferry 多端能同时看；接权前旧端在途操作结清，旧端尺寸请求被拒绝。 | 不采用 | 4 | 4 | 照搬会踢旧查看者，或把流客户端身份当写授权 |
| 16 | 【实】`D/process-scopes/macos-login-session-death-watch.ts:195–272,303–324` 先有成功登录探测，再依据连续明确拒绝和解析器故障退休；超时是未知。 | 【实】`MEMORY.md:213` 已记录 launchd 注销前先通知 Runner 并等待；稿:93,186 仍要求后代监管证据。 | 【推】桌面登录探测适用于 Orca 的用户会话；Ferry 服务账号可能没有桌面登录，对它使用这套判断会误停。 | 不采用 | 2 | 3 | 把登录会话异常当作 Runner 树退出 |
| 17 | 【实】`T/protocol/input-modes/terminal-modified-enter-encoding.ts:12–34` 按 Kitty／modifyOtherKeys 能力编码组合回车；`T/input/terminal-composer-draft.ts:294–307` 记录 IME 预编辑覆盖层丢失单元格样式的边界。【未知】桌面 IME 去重和移动提交实现。 | 【实】`W/HostTerminal.tsx:80–83,122–134` 走 xterm 原生输入；对应测试 mock 了 `onData`。稿:93,192 要求真机中文输入，Flutter 后置。 | 【推】可按浏览器和 CLI 复现候选确认多发 Enter、重复提交字或错误换行，再针对性补齐。 | 改造后采用 | 3 | 2 | 全局截键破坏 IME、无障碍或普通 shell |

### 落地与验收

沿用 T123 的授权和绑定。服务端按 `workspace + 本人 + conversation + host/install` 鉴权，Runner 实际执行处再核对进程代次和写权代次。同一部署的多台服务端使用同一份权威写权状态，其他部署、安装及用户无法凭终端 ID 附着。原始字节、快照和草稿遵守稿的保留边界。下列“移植”只针对经过核对的小段实现。

- **01／03 · 附着与清理** — 在 `R/session/` 的 T123 所有者和 `crates/protocol` 中分开 `start`、`attach`、`stop` 的结果。首步补“已存在／已证无／未知”及清理预约，复用 `agent_reconnect.rs` 按已有执行查找的结构。Orca 的本地探测换成安装绑定和 Runner 证据。验收为两台服务端并发启动、丢回执、旧代迟到 `attach/stop` 及盘点失败，始终只有一个根实例，未知时无新建、无误杀。**仅思路。**
- **02 · 单一查询应答** — 在 Runner 的终端流区分用户输入、终端协议回包和快照。首步只覆盖已复现的 ConPTY 启动查询，Web 只读端和回放只渲染，活跃查询由唯一获准路径应答。验收为两个浏览器、部分查询跨帧、快照重放及应答前询问者退出，分别得到一次、一次、零次、零次写回。**纯查询解析测试或小段扫描器可近移植；权限、路由和时序按 Ferry 实现。**
- **04 · 编码与输入压力** — 在 `R/session.rs:1145` 的实际写队列设字节预算，协议明确超限与部分写入；`HostTerminal` 继续传二进制，文本提交单独使用 UTF-8 校验。首步测慢 PTY 下队列限额，以及输入拒绝与控制通路。验收覆盖分块中文、emoji、ESC、CRLF、恰好上限及超一字节，另外验证断在部分写入时没有补 Enter。Orca 的 LF→CR 仅作为 ConPTY 版本测试项，Ferry 正文仍依稿规范化。**纯 UTF-8 分块可近移植；拒绝规则沿用 Ferry。**
- **05 · Shell 就绪** — `HostTerminal` 的自动目录命令等 Runner 发出受支持 shell 的就绪事件；手工按键仍走现有终端权限，超时提示手动进入目录。首步只做一个已有登录 shell，用 rc 文件先读输入、再进入行编辑器复现。验收为就绪前命令写入数为零，就绪后至多一次，超时无 Ctrl+U、无自动提交。**仅思路。**
- **06 · Resize 顺序** — `HostTerminal` 上报合并后的尺寸，`crates/protocol` 与 Runner 输出序列记录实应用尺寸，只认当前写者代次。首步做 resize 与输出交错的回放测试；出现 ConPTY 偏差再移植视口修复思路。验收为双端大小不同、写权交接、快速缩放、长中文软换行和备用屏下，实际 PTY 尺寸与回放一致，旧写者及只读端调尺寸均失败。**仅思路。**
- **07／08 · 流控和快照** — `R/session/` 维护按代次索引的有界输出，`remote.rs` 所在服务端中继按订阅者隔离积压，`HostTerminal` 在 xterm 应用完成后回 ACK。首步做一个慢查看者、一个快查看者和显式缺口；第二步加入含尺寸及模式的内存快照，以同一水位接增量。验收同时覆盖同 ID 换代、无人查看、持续洪泛、快速重连、溢出、备用屏及拆开的 UTF-8／CSI／OSC，且 Ctrl+C、心跳、退出仍可达。Orca 暂停生产者的规则不能直接约束 Ferry 的其他在线查看者。**流控与快照格式仅取思路，纯转义边界扫描和测试可近移植。**
- **09 · 草稿与安全提交** — 在 `R/session/` 所有者内按 CLI 版本从已追平的终端模型生成“空／有草稿／未知”证据，服务端仍按原生记录确认。首步把已读 Orca 草稿样例用作**只读观测和禁发**，先测 Windows Claude；完整提交继续卡在 T123 的 P0 门槛。验收覆盖隐藏光标、超高截断草稿、占位文字与用户同文、审批在写入和 Enter 之间出现、回执丢失及同文两次提交。任何误批准或错误确认都阻断放行。**识别测试和纯单元格逻辑可近移植；提交状态机仅按 Ferry 现有设计。**
- **10／11 · Linux 与 macOS 清理** — 在 `R/session/` 实现平台监管单元，由 `runtime.rs` 关停汇总，服务端存退出证明引用。Linux 首步探测系统／用户服务中的 scope 真实绑定和迁出限制；对 T123，探测失败直接不准入。macOS 首步验证正常关停的身份核验和残留报告，将脱离后代测试失败保留为上线阻塞。验收为双 fork、`setsid`、脚本 TERM trap、创建中强杀、旧 PID 复用，以及退出证据缺失时操作状态保持隔离。**仅思路。**
- **13 · 升级** — 排在 T123 生命周期验证之后，作为独立设计评审。按安装保留本机 PTY 宿主，`runtime.rs` 和服务启动器仍负责升级，协议用版本能力和移交回执约束唯一认领者。首步只做兼容性预检及带会话延后升级，再选一个平台验证同宿主交接。验收注入候选起不来、认领前失败、认领后回执丢失和输出恢复失败，分别验证保旧或前滚，并核对同一 PID、原生 ID 与零重复输入。**仅思路。**
- **17 · 键盘与 IME** — Web 从真实浏览器验收起步，保留 xterm 原生组合输入，按当前终端模式只修复已复现的组合键。验证中文候选回车只选字、下一次明确回车才发送，日韩组合与远端 RTT 下无重复字，备用屏切换时旧模式不残留。**纯组合键编码可近移植；IME 桥接仅取验收思路。交 App 任务**：Flutter 键盘、预编辑、候选确认、旋转和辅助键，独立真机验收。

### 证据缺口与交付

- **未知**　未检出且本地 Git 无内容的关键文件包括 `native/orca-terminal-host/src/{windows_conpty,unix_pty,pty_session,server}.rs`、`src/main/windows/windows-pty-job.ts`、`config/patches/node-pty@1.1.0.patch` 和 `src/main/pty/process-retirement/pty-descendant-termination.ts`。Orca 的原生创建时 Job、跨进程句柄和脱离后代保证无法从现有外层代码确认。
- **未知**　`src/main/runtime/terminal/input/{agent-composer-draft-reader,agent-prompt-writer,agent-prompt-submit-delivery,agent-prompt-submission-verification}.ts` 缺内容。桌面 `terminal-ime-composition-tracker.ts`、`mobile/src/terminal/input-delivery/mobile-terminal-input-owner.ts`、`mobile/src/terminal/live-input/terminal-live-preedit-mirror.ts` 和 `mobile-native-chat-send.ts` 也缺失。T123:13–16 保留了既有 App 调研，不能据此确认 Orca 当前提交状态机或多端互斥。**交 App 任务**。
- **许可**　Orca 本地 Git 中的 `LICENSE` 已核对为 MIT，`Copyright (c) 2026 Lovecast Inc.`。近移植代码或测试时，随所用内容保留完整版权及许可声明。
- **验收**　直接完成只读源码对照与原请求核对。未取缺失文件、未启动子代理、未构建或运行测试、未修改文件。以上验收均为后续实现的通过条件，本次无新增接口、部署或样例。

## 4. 工作树、Git 与审查

表中路径省略共同前缀。Orca 的 `G`、`W` 分别是 `src/main/git/`、`src/main/workspaces/`。Ferry 的 `R`、`S` 分别是 `crates/runner/src/agent/worktree/`、`crates/server/src/conversations/`，`Web` 是 `src/features/conversations/ConversationWorktrees.tsx`。采用项按价值／工作量降序排列，同分优先保护数据。**已核实**指已读实现或测试源码，**推断**指预期收益，**未知**指缺关键源码或需要实测。

| 编号 | Orca 做法（文件:行） | Ferry 现状（文件:行，或“没有”） | 用户能感受到的差别 | 结论：采用 / 改造后采用 / 不采用 | 价值 1–5 | 工作量 1–5 | 风险 |
|---|---|---|---|---|---:|---:|---|
| 01 | **已核实**。按文件读差异，限制 blob 读取与渲染，超限返回文件元数据。区分可预览图片／PDF、文本指针和普通二进制。`G/source-control/diffs/{file-diff.ts:40,git-blob-read.ts:149,diff-result.ts:103}` | `R/diff.rs:48–104` 先读文件或捕获单文件补丁，再检查整个响应的 200 项／1 MiB 上限。超限时后续组也停止，`R/commit.rs:22` 拒绝截断预览。 | 大文件会遮住后续小改动，也会阻断提交。现有响应上限只约束传回的数据。 | 改造后采用 | 5 | 2 | 把局部预览误当作完整暂存清单 |
| 02 | **已核实**。按登记项处理缺失 checkout，最多重试一次。测试覆盖锁、子模块存储、原路径被占、相邻失踪工作树、以及有独有提交的既有分支。`G/worktrees/creation/worktree-add-missing-registration.ts:137`、同名测试 `:86–155` | `S/worktrees.rs:1035` 可标记 `orphaned`。`R/remove.rs:86` 的仅复核要求相关位置及登记消失，保留分支必须覆盖已记录提交。 | 用户能知道树已失联，目前难以区分目录被移走、分支仍在、路径被替换或证据不足。 | 改造后采用 | 5 | 2 | 同路径被重用，误指向别人的树 |
| 03 | **已核实**。显式选择优先，可用的仓库配置优先于探测默认值，过时配置回落，查不到时引导手选。远端刷新失败时可退到精确本地分支并给提示。`W/creation/worktree-create-base.ts:11–41`、`W/creation/local/local-create-settlement.ts:28–105` | `R/git.rs:343–357,400–428` 支持 HEAD、完整 OID、本地和远端跟踪引用，候选最多 200 个。`S/worktrees.rs:594` 保存选定引用及冻结 OID。 | 默认项更好找，离线或引用失效时更容易判断实际从哪次提交开始。 | 改造后采用 | 4 | 2 | 选定后分支移动，候选列表漏掉精确匹配 |
| 04 | **已核实**。默认尝试 `checkout.workers=4`，尊重有效 Git 配置。创建时记录并发 checkout 与预备任务的竞争。`G/worktrees/creation/checkout-workers-git-args.ts:9,54–77`、`W/creation/worktree-create-concurrency.ts:47–74` | `R/create.rs:47–79` 已把登记锁缩到登记阶段，再执行 `read-tree`、`checkout-index` 和文件验证。 | **推断**。大仓库单次 checkout 有提速机会，多智能体并发时也可能被磁盘争用抵消。 | 改造后采用 | 4 | 2 | 固定开四线程拖慢整台 Runner |
| 05 | **已核实**。按路径暂存／取消暂存，批量路径经 NUL 分隔的 stdin，减少命令行长度和反复写索引。`G/source-control/mutations/staging.ts:29,115–155,193–208` | `S/worktrees.rs:22–54` 有预览和提交，暂无暂存操作。`R/commit.rs:16–90` 校验索引与 HEAD，再按旧 OID 更新引用。 | 用户可在 Ferry 选好提交内容，混合了暂存和未暂存改动的文件也能明确处理。 | 改造后采用 | 5 | 3 | `git add` 可能调用过滤器，批量误选或覆盖并发暂存 |
| 06 | **已核实**。`.worktreeinclude` 支持仓库根相对路径、BOM、glob 和否定规则。只收集 Git 已忽略的路径，字面量优先，排除其他工作树，并限制扫描和复制预算。`G/worktrees/content-paths/worktree-include-file.ts:13–20,57–76,119–180`、`W/linked-paths/worktree-include-copy-budget.ts:150` | **已规划**。T131 和会话工作树设计 `:322` 已定义可选能力、逐次确认、群成员可见性、摘要与恢复。 | Orca 补足了宽 glob 吞掉预算、目录内嵌另一棵树、Windows BOM 等兼容细节。 | 改造后采用 | 5 | 3 | 被忽略文件含密钥，或同目录混有已跟踪文件 |
| 07 | **已核实**。流式收集状态，区分未跟踪和冲突。过早截断时额外读取索引，避免暂存或冲突行被淹没。`G/source-control/status/{status-porcelain-stream.ts:181–200,status-read.ts:125–183}` | `R/diff.rs:10,48–104` 在索引有未合并项时拒绝快照，四组差异共用截断上限。`Web:329–340` 显示已返回项目数。 | 即使差异打不开，用户仍能看到树是否有待提交、未跟踪或冲突项，以及结果是否完整。 | 改造后采用 | 4 | 3 | 扫描中改动导致混合快照，截断被误读成干净 |
| 08 | **已核实**。先识别 Git 操作和当前停点，再按精确路径解析冲突。测试覆盖同一 rebase 终止重开后旧凭据失效、`git am`、残留冲突标记和 autostash 回放冲突。`G/source-control/mutations/{staging.ts:47–104,git-conflict-operation.ts:39–100,continue-rebase-real-git.test.ts:222–282}` | `R/diff.rs:10` 拒绝未合并索引。`R/recycle.rs:261` 检查未结束操作，`S/worktrees.rs:22–54` 无冲突处理入口。 | 用户能看懂卡在哪类操作、哪个文件。将来才能安全地逐文件确认解决。 | 改造后采用 | 5 | 4 | rebase 改写 HEAD，与现有托管提交和恢复凭据冲突 |
| 09 | **已核实**。将发布目标与起始上游分开，首发竞态有远端保护，远端 URL 参与 PR head 身份。`G/remotes/{remote.ts:64–104,remote-push-upstream-guard-real-git.test.ts:158,259,review-head-remote-identity.ts:10–31}`。PR 创建／审查提交核心源码缺失。 | **已规划**。`MEMORY.md:226` 的 T131 已含 PR 关联。`R/git.rs:187–208` 的托管 Git 禁用网络与凭据助手。 | 从上游分支开工、向 fork 发布时，不会仅因分支同名就关联到别人的 PR。 | 改造后采用 | 5 | 4 | 归错仓库、误用 Runner 凭据、向上游误推 |
| 10 | **已核实**。Windows Git 命令统一处理长路径。清理期间绑定 `.git` 标记身份，Windows 短暂锁错误重试前重新核实目录链。`G/command-runner/host-routing/{git-command-resolution.ts:50–64,wsl-command-resolution.test.ts:133–136}`、`G/worktrees/removal/windows-worktree-removal.ts:48–102`、`W/removal/worktree-trash.test.ts:190–236` | `R/mod.rs:333–335` 只开放 Linux worktree 能力。 | 将来支持 Windows 时，长路径能正常使用，文件占用后的重试也不会误操作替换目录。 | 改造后采用 | 4 | 4 | 文件共享模式、junction、大小写别名、Git 子进程寿命 |
| 11 | **已核实**。LFS 图片预览只读本地缓存，校验大小、图片尺寸和对象摘要。缓存不足时返回空，不触发 smudge。`G/source-control/diffs/git-lfs-image.ts:31–49,79–94,123–148` | `R/git.rs:187–218` 禁网络并收紧 Git 配置。`R/diff.rs:77–91` 没有 LFS 指针分类。T128 首期只审文本差异和 Markdown。 | 用户能区分「这是 LFS 指针」和普通文本改动，后续才有必要加本地图片预览。 | 改造后采用 | 2 | 2 | 对象存储跨用户、指针误识别 |
| 12 | **已核实**。从目标 checkout 重新读取 setup。目标命令与批准内容不一致时跳过执行，命令标签页也不执行。`W/creation/local/local-create-setup.ts:46–106,123`、`local-create-terminals.ts:93–112,146–174` | 会话工作树设计 `:15` 排除安装脚本，`R/git.rs:199–218` 禁 Git hooks，暂无 worktree setup 接口。 | 需要初始化步骤的仓库可以知道实际要跑什么，分支换掉脚本后须重新审核。 | 改造后采用 | 3 | 4 | 脚本权限、环境变量、重复执行 |
| 13 | **已核实**。生成名可加后缀，支持显式复用既有分支，精确命名碰撞时拒绝，避开同名 tag。`W/creation/{local/local-create-name.ts:107–205,worktree-create-exact-name.ts:40–59,worktree-create-branch.ts:67–108}` | `S/worktrees.rs:586–608` 生成带会话、成员及树 ID 的分支。`R/create.rs:14–39` 用零旧值原子创建引用。`Web:261–264` 已同时显示智能体名和分支。 | Orca 更适合用户挑分支名。Ferry 的托管分支和展示身份已有各自用途。 | 不采用 | 2 | 3 | 重名后误接管他人分支，恢复时丢失归属 |
| 14 | **已核实**。预建 checkout 按仓库、宿主、根目录和起点匹配。另有 CoW 模板及 sparse checkout，测试拒绝模板篡改、已初始化子模块和已存在目标。`W/creation/preparation/worktree-create-preparation-claim.ts:109–154`、`G/worktrees/creation/{worktree-cow-clone.test.ts:101,168,worktree-sparse-add.ts:30–79}` | `R/create.rs:3–79` 按操作写阶段凭据，校验目标尚不存在，并验证完整 checkout。 | **推断**。预建和 CoW 可缩短部分仓库的等待。稀疏检出会改变智能体能看到的目录。 | 不采用 | 3 | 5 | 跨租户预热、残留模板、恢复复杂度、漏文件 |
| 15 | **已核实**。子模块区分 gitlink 与内部差异。删除前检查子模块本地历史、忽略文件和内部改动，进入删除阶段再查。`G/source-control/submodules/submodule-diff.ts:31,64`、`G/worktrees/removal/worktree-removal-preflight.ts:153–175,225–251` | `R/git.rs:430–459` 只允许普通 blob 模式，拒绝 gitlink。`R/recycle.rs:261` 和 `R/tests.rs:1043` 已区分主 checkout 子模块和 linked worktree 的状态。 | Orca 能审查含子模块的项目。Ferry 当前对这类起点明确拒绝。 | 不采用 | 3 | 5 | 跨仓库权限、递归更新、丢失未推送历史 |
| 16 | **已核实**。清理候选结合活跃度和 Git 证据，保留可能丢失的忽略文件；可按确切 OID 证明合入后删分支。孤立 HEAD 可另建分支保住，测试覆盖列表刷新后新增提交、救援分支名已占。`W/cleanup/scan/workspace-cleanup-candidate.ts:273–293`、`G/worktrees/removal/{worktree-at-risk-local-files.ts:48–72,worktree-branch-removal.ts:102–150,detached-worktree-removal-real-git.test.ts:62–115}` | `R/recycle.rs:598–684` 有原位可恢复的回收过程。`R/remove.rs:86–115` 仅复核且保留分支。`MEMORY.md:226` 要求人确认删除。 | Orca 能释放磁盘并收尾分支。Ferry 当前优先保留未提交内容、索引和分支。 | 不采用自动删除，恢复线索见 02 | 3 | 4 | squash 合入、游离提交、私有文件被永久清除 |
| 17 | **已核实**。取消调用后继续跟踪 Git 写进程。对目录已失、锁原因为 `initializing` 或本机预备所有者已退出的登记可解锁。`G/command-runner/git-writer-lifetime.ts:3–26`、`W/removal/died-worktree-add-lock.ts:10–45` | `R/git.rs:139–165,235–249` 将写锁传给子进程。`S/worktrees/worker.rs:213–256,793–871` 以数据库版本和租约协调接管。`R/tests.rs:756,1384,1421,1708` 覆盖并发、存活写进程与接管。 | Ferry 已覆盖多个智能体、多个服务节点下的写入所有权。失联时仍可能需要人工核实。 | 不采用 Orca 的解锁条件 | 4 | 4 | 把断线、租约过期或锁文本当作写进程退出 |
| 18 | **未知**。Orca 文档称支持选行批注、成批发送、改后复看。相关发送组件缺失。`docs/site/content/docs/review/annotate-ai-diff.mdx:15–38` | **已规划**。T128 成果审查设计 `:28–42,60–92,122–169` 已覆盖两侧锚点、重新定位、逐条答复和批次并发。 | Orca 文档中的交互已被 T128 纳入参考；没有源码证据证明 Orca 的重定位更可靠。 | 不采用其批注实现 | 3 | 4 | 用文档替代实现证据，或用工作树提交令牌充当审查版本 |

### 采用项的落地与验收

共用边界。主机上的 Git 和文件操作由绑定 Runner 执行。服务端沿用工作区、会话、工作树、Runner 安装和发起人校验。新写操作复用现有独占检查、操作许可、版本及 Runner 日志。两台服务实例收到重复请求时只允许一个写入。响应沿用现有路径脱敏边界。以下各项均建议借鉴思路、用 Rust／React 重写。若后续直接移植 Orca 源码或测试，须取得并保留原版权和 MIT 许可声明。

1. **01 · 差异预算。** 先改 `R/diff.rs` 和 `R/git.rs`，限制单文件读取和 Git 输出。协议增加单文件内容状态，`Web` 显示超限原因。若以后把清单和补丁拆开分页，提交仍须验证完整暂存清单及原索引令牌。接入 T128 已规划的成果版本接口时复用这一预算。验收用一个超限二进制、一个超限文本和其后一个小暂存文件。小文件仍可见，超限项可辨，清单不完整时提交被拒绝。
2. **02 · 丢失树诊断。** 扩展 Runner 的核实结果和 `S/worktrees.rs` 的 `orphaned` 摘要，只读报告原位／回收位、登记及已保留分支的可证状态。首步显示「分支及最新已证实 OID 仍可找到」或「证据不足」。验收覆盖移走目录、原位换入同名目录、断开 Runner 及同仓两棵失踪树。只输出有权限查看的目标证据，任何文件、引用、登记均不变动。
3. **03 · 起点建议。** 在 `R/git.rs::refs` 和现有 `/worktrees/probe` 增加本地可证的推荐引用、来源说明和精确查找。首步从已存在的远端默认引用和本地 HEAD 给建议，保留显式选择及 OID 冻结。验收覆盖第 201 个引用、默认引用失效、同名 tag、确认后引用移动。用户已确认的起点只能以该 OID 创建，失效时要求重新预览。
4. **04 · 创建性能。** 在 `R/create.rs` 先测登记、物化、验证各段耗时，再在同一 Runner 上对照当前 checkout 与 Git 并行配置。按主机预算控制并发，保留现有阶段凭据及中断恢复规则。验收比较冷、热缓存下一个与多个智能体的总耗时及尾延迟，并核对文件、索引和中断重试结果。收益待实测。
5. **05 · 暂存。** 在 `S/worktrees.rs` 与 `R/git.rs` 先支持显式路径的暂存和取消暂存。请求带树版本、HEAD、索引基线和路径；Runner 复核精确路径、索引锁及可能执行过滤器的配置，批量路径走 NUL stdin。验收覆盖特殊文件名、部分暂存、已忽略目录、并发外部 `git add` 和两服务重复提交。同一操作只写一次，工作区正文仍在。
6. **06 · 忽略文件。** 把 Orca 的解析、匹配和预算案例纳入 T131。首步仅预览根相对字面量，逐文件复核 ignored、已跟踪状态和目录身份，列出确认后会复制的项目及跳过原因。Runner 绑定源与目标凭据，沿用 T131 的成员可见性确认。验收覆盖 `.env`、混合已跟踪目录、嵌套 worktree、路径替换、超限及重试。确认范围以外零复制。
7. **07 · 脏状态。** 给 `R/diff.rs` 增加有界的状态摘要，经授权后的 `/diff` 返回，再由 `Web` 显示已暂存、未暂存、未跟踪、冲突及完整性。首步在补丁失败时返回可证摘要，截断时优先保留冲突与索引信号。验收用数千未跟踪项、一个冲突和一个暂存项，扫描中再改变索引。界面须显示冲突、截断或要求刷新。
8. **08 · 冲突。** 在 Runner 复用回收预检已有的 Git 操作证据，经 `/diff` 先展示操作类型、冲突路径、当前停点。若后续批准写操作，再在托管锁内重新核对精确路径、停点和提交身份。验收覆盖 rebase 中止后以相同提交重开、修改／删除冲突、已有的合法分隔文本和 `git am`。旧确认失效，识别不出的操作保持只读。
9. **09 · PR。** 在 T131 的树关联里保存代码平台、仓库标识、PR 编号及已核对的 head 提交，区分 base 与 head 仓库。首步做权限受控的手动关联和只读核对，使用与操作者绑定的代码平台身份。验收用两个 fork 的同名分支、PR head 更新、他人凭据和双节点重复提交。仅正确目标能关联，过期 head 明确提示。**交 App 任务**处理原生 PR 入口和视图。
10. **10 · Windows。** 把生产方案纳入 Windows 能力交付。首步建立 Runner 实机验证，覆盖进程级长路径配置、目录句柄或文件 ID、以及重试前身份复核。服务端按 Runner 能力展示操作。用超 260 字符的 checkout、另一个进程占用文件、占用解除后的目录替换及 junction 测试。只有身份一致的原目标可以重试。
11. **11 · LFS。** 先在 `R/diff.rs` 和 `Web` 返回并呈现 LFS 指针摘要。图片阶段再使用绑定 Runner 可证明归属的本地对象存储，校验尺寸、大小和摘要。用合法指针、看似指针的普通文本、缺缓存和损坏对象验收。读取过程不联网，也不执行过滤器。**交 App 任务**处理原生媒体预览。
12. **12 · Setup。** 若单独立项，先在 Runner 读取已冻结 checkout 的候选命令，经服务端向有权限的发起人显示内容与摘要。执行阶段再绑定本次同意、脚本摘要、Runner、用户及工作树阶段，单独记录结果。验收在批准后替换脚本、撤销权限并从第二服务实例重试。过期批准拒绝，初始化失败有可核实的独立状态。

### Notes

- **不采用的理由**。13 的分支复用触及托管归属，保留现有 ID 命名。14 的预建、CoW 与 sparse checkout 暂无 Ferry 性能数据支撑，先做 04。15 要把子仓库纳入权限、生命周期和恢复契约，当前 gitlink 拒绝规则有明确保护作用。16 的自动删除与现行人工确认及保留规则不相容。17 应沿用 Ferry 的持久凭据与进程持锁。18 按 T128 交付，**交 App 任务**处理原生批注与重审交互。
- **本地缺件**。本报告用到但 checkout 缺少的 Orca 文件包括 `LICENSE`、`src/main/workspace-hooks/created-worktree-setup-trust.ts`、`src/shared/git/compatibility/windows-long-path-git-args.ts`、`src/main/github/client/create/{create-github-pull-request,submit-pr-review,add-pr-review-comment}.ts`、`src/main/github/pull-requests/start-points/pr-head-tracking-ref.ts`、`src/renderer/src/components/editor/review-note-delivery/{SendNotesButton,NotesSendMenu}.tsx`，以及 `mobile/src/source-control/review/pull-request/sheets/PrCreateSheet.tsx` 和 `mobile/src/source-control/review/review-notes/MobileSessionDiffLineRow.tsx`。PR 写入、批注重定位和 App 行为的细节仍待源码核实。
- **执行与验收**。直接执行，只读源码、设计、待办和测试。未运行测试或构建，未拉取缺件，未启动子代理。已核对主题覆盖、证据与推断的标记，以及 T122、T128、T131 的交付边界。工作树状态检查为空。

## 5. 驱动智能体 CLI

表中路径按目录缩写。Orca 的 `C`、`D`、`H`、`Q` 分别为 `src/main/codex`、`src/main/claude`、`src/main/agent-hooks`、`src/main/rate-limits`，`L`、`S` 分别为 `src/shared/agent-launch`、`src/shared/agent-status`。Ferry 的 `R`、`P`、`F` 分别为 `crates/runner/src`、`crates/protocol/src/agent.rs`、`crates/server/src`。表内行为是代码所见，测试描述是已阅读的断言。价值、工作量、方案和预期效果是推断，按价值÷工作量排序。

| 编号 | Orca 做法（文件:行） | Ferry 现状（文件:行，或“没有”） | 用户能感受到的差别 | 结论 | 价值 1–5 | 工作量 1–5 | 风险 |
|---:|---|---|---|---|---:|---:|---|
| 1 | 区分 Claude 本地未登录、组织拒绝、第三方网关 401、上游非鉴权错误。兼容 `apiErrorStatus` 和旧字段，隔离前一回合的凭证重试。`D/structured/journal/claude-auth-error-classification.ts:122–155`、`claude-auth-retry.test.ts:75,134` | 预检读 `auth status --json`。回合失败主要用 `result` 文本分类。`R/agent/probe.rs:299–319`、`R/agent/protocol.rs:967–1059` | 公司网关 403、子智能体 403 或配额错误有明确提示，减少无效重登 | 改造后采用 | 5 | 2 | 把组织策略误判为可重试错误 |
| 2 | 按 RPC 方法、错误码和结构化原因识别 Codex 临时启动失败。覆盖过载、关闭中的线程、工作区变化、云策略超时，同时区分明确要求重登。`C/app-server/codex-startup-outcome.ts:41–95` | `initialize`、`thread/start`、`thread/resume` 的 RPC 错误走通用拒绝；已有完成事件的结构化失败分类。`R/agent/protocol.rs:552–595,999–1029` | 原生线程正在关闭时，用户能看到原因，明确未发出提示词时可以有限重试 | 改造后采用 | 5 | 2 | 不确定是否送达时重试会重复执行 |
| 3 | Codex 有未应答请求且 120 秒无任何帧才回收；计时扣除读端暂停。清理后下一条消息用新进程。`C/app-server/shared-servers/codex-shared-server-hang-watch.ts:8–95` | 已有 Runner 连接保活、取消、整回合时限和清理。CLI 驱动循环未见按 RPC 阶段判定静默。`R/agent/mod.rs:634–699,969–1015`、`R/session/agent_reconnect.rs:366–382` | Runner 在线但 CLI 卡在握手时，能识别卡点并回收目录占用 | 改造后采用 | 5 | 2 | 人工审批、安静长命令、背压被误杀 |
| 4 | Claude 能力分支持、拒绝、未知。版本探测有短等待及硬截止，按二进制修改时间、cwd、启动前缀缓存；组织禁用按账号过期。另有钩子事件版本表。`D/cli-capabilities/claude-cli-flag-support.ts:54–86,152–194,225–251,271–331`、`claude-hook-event-versions.ts:12–55,85–120` | 已有二进制版本探测、固定版本安装、`--thinking-display` 支持检查。`R/agent/probe.rs:272–296`、`R/agent/provision.rs:70–94`、`R/agent/mod.rs:445–458,487–515` | 升级或切账号后，参数兼容结果能恢复，未知版本也有明确状态 | 改造后采用 | 4 | 2 | 降级丢失必要权限或工具配置 |
| 5 | Codex 模型目录保留每模型默认及支持的 effort、服务档、隐藏项和完整性。Claude 通过控制帧读模型、设置和登录状态，回复可分批到达。`C/structured/catalog/codex-structured-model-catalog.ts:56–150`、`D/model-catalog/claude-model-catalog-probe.ts:214–284` | Codex 已读本地缓存或分页 RPC，能挡重复游标，返回 ID 列表。Claude 无原生模型目录。自定义 Codex 上游已有主／子智能体 effort 配置。`R/agent/probe.rs:421–523`、`R/agent/provider.rs:192–238` | 配置时可辨认该模型真正支持的推理强度，目录探测不完整时有提示 | 改造后采用 | 4 | 2 | 把缓存或另一账号的能力当成当前事实 |
| 6 | Claude 流式块按消息和块索引归属，处理续接、索引漂移和最终消息覆盖。测试覆盖硬崩溃、ACK 前刷新和合并缓存淘汰。`D/structured/journal/claude-streamed-block-identity.ts:68–79,161–275`、`claude-streamed-text-checkpoints.test.ts:75,104` | 当前按 `assistant` 全量文本替换。流式已列 T127 P2。`R/agent/protocol.rs:867–903`、`MEMORY.md:222` | 流式持续追加，最终帧到达时避免重复一段、挂错子任务或丢尾字 | 改造后采用 | 4 | 2 | 流式块与最终回复对应错误 |
| 7 | PowerShell 5.1 对末尾引号参数专门处理，识别 `.cmd` 引号奇偶、末尾反斜杠、`--%` 及解析不一致。`L/startup/windows-powershell-prompt-quotes.ts:51–105` | 结构化驱动用 argv、stdio 和 Node 直启，已有 UTF-8。T123 的交互式 PTY 是另外的入口。`R/agent/mod.rs:162–209,289–334`、终端视图设计 §13 | Windows 交互启动遇到引号、空格和中文时，提示词仍按原文交付 | 改造后采用 | 4 | 2 | 把一段数据误变成 shell 语法 |
| 8 | 退出证明区分根退出、后代退出与无法观察；测试覆盖 PID 重用、后代换进程组、快照时间倒退。信号退出保留续接，明确退出钩子可退休续接身份。`D/child-process/claude-child-exit-proof-ladder.ts:8–26`、`claude-child-tree-reaper-unobservable.test.ts:31,45,89`、`H/server/testing/presence/server-signal-exit-keeps-resume.test.ts:114,209` | 已有 Job Object／进程组、锁、退出诊断，工作树有恢复日志。T76、T78 已登记。`R/agent/mod.rs:405–424,943–1025`、`F/conversations/worktrees/worker.rs:793–874` | 异常退出后能区分可续接和清理尚未证实，减少目录被活进程占用时再次启动 | 改造后采用 | 4 | 2 | 误认旧 PID、过早释放运行记录 |
| 9 | `AskUserQuestion`、`ExitPlanMode` 和 `requiresUserInteraction` 必须人工答。按回调请求登记，撤回时关闭卡片且不写响应；MCP 表单单列。`D/structured/permissions/claude-prompt-registry.ts:105–158`、`claude-structured-inbound-control.ts:55–63,111–153` | Claude 原生 `AskUserQuestion` 明确拒绝，Codex 不支持的原生输入也会失败。服务端已有平台提问记录和作答。`R/agent/protocol.rs:652–678,848–865`、`F/conversations/questions.rs:68–138` | Agent 原生提问可以在会话里回答，自动审批模式也不会替人选答案 | 改造后采用 | 5 | 3 | 回答发往错误回合，或被自动审批吞掉 |
| 10 | Codex 用 `account/rateLimits/read`，按窗口时长归类。Claude 合并实时与轮询读数，区分 OAuth 缺 scope，保留同账号未过期窗口；请求合并、凭证变化、`Retry-After` 参与调度。`Q/providers/codex/codex-rpc-rate-limit-probe.ts:258–280`、`codex-rate-limit-window-classification.ts:41–84`、`Q/service/service-live-merge.ts:15–99`、`failure-backoff.ts:19–32` | 当前上报回合 token、缓存和上下文量，失败分类能识别限额。按凭证限额已有 T35 未覆盖项。`P:260–296,374–380`、`R/agent/protocol.rs:973–987`、`MEMORY.md:117` | 看得到供应商额度何时恢复，切账号后旧读数不会覆盖新账号，多个页面打开也不会多次探测 | 改造后采用 | 5 | 3 | 串账号额度、重复轮询、扩大令牌暴露面 |
| 11 | 钩子先查归属、再接纳。落盘回放拒绝旧 launch token、忽略能证明在退出前的旧记录、等待完整行。Windows 测试拒绝嵌套 Agent 或重用 PID 冒充根。`H/server/ingest/spool-hook-replay.ts:62–118`、`H/server/testing/replay/spool.test.ts:22,51,74`、`H/observations/windows-hook-root-evidence.test.ts:32` | 结构化回合已校验 thread、turn；T123 已有 PTY 钩子证明记录归属的实验，仍是设计。`R/agent/protocol.rs:630–670`、终端视图设计 §13 | 终端恢复后，旧 `StopFailure` 或同目录另一个 Agent 不会覆盖当前会话状态 | 改造后采用 | 5 | 3 | 伪造状态、错误绑定记录、权限旁路 |
| 12 | Claude 后台任务迟到的普通 `task_updated` 不能复活终态，权威 roster 可以，另测 Monitor/Bash 重用 task ID。Codex 对照终端清单，仅结算发查询前已圈定的命令，保留可能仍在等审批的迟到启动。`D/background-tasks/claude-background-task-tracker.test.ts:5,45`、`claude-monitor-task-admission.test.ts:82`、`C/structured/background-work/codex-background-command-tracker.ts:54–104,135–176` | Claude 主要投影 tool use/result，收到 `result` 即结束本轮。T135 E2 已计划后台状态，跨回合存活另待定。`R/agent/protocol.rs:905–991`、执行过程设计 §5.1、§9 | 后台命令不会在结束后重新转圈，新任务也不会被旧清单误结算 | 改造后采用 | 5 | 3 | 按错任务结算、误把待批当运行 |
| 13 | 移动端分屏拒绝整标签的状态回退，Claude 管理标题隐藏旧 Agent 状态。`S/mobile-terminal-status-shaping.ts:5–22` | 当前工作树无受 Git 跟踪的 `mobile/`，T121/T123 已登记。`MEMORY.md:215,217` | 切分屏或进入登录管理页时，不显示另一会话的工作状态 | 改造后采用 · **交 App 任务** | 3 | 2 | 移动端取错 pane 或会话 |
| 14 | WSL 续接优先用原始 cwd 判断 OS，区分 Git Bash `/c/`、钩子 `/C:/`、WSL UNC。WSL relay 检查发行版停止与任务销毁，避免后台安装把它唤醒。`L/startup/agent-resume-recorded-os.ts:7–47`、`H/wsl-relay/wsl-hook-relay-launch.ts:149–230` | Runner 按本机执行身份、可执行文件、规范目录绑定续接。指定区域未见原生 Windows Runner 按发行版代理 CLI。`R/agent/mod.rs:395–423`、`R/agent/native_sessions.rs:207–243` | 同时有 Windows、Git Bash 和 WSL 时，续接失败能指出实际运行环境 | 改造后采用 | 4 | 3 | 错投其他发行版、误启动、路径别名串会话 |
| 15 | 续接钉住实际 `CODEX_HOME`，按运行环境选择并查实际归属；Claude 检查被登出账号、当前 home 及登录归属。`C/configuration/homes/codex-pane-launch-account.ts:22–85`、`D/structured/launch/claude-launch-account.ts:105–172` | 已有隔离 home、工作空间 API 凭证和执行身份校验。原生 probe 的身份哈希基于系统用户／home，未绑定供应商登录身份。`R/agent/provision.rs:18–46`、`R/agent/probe.rs:202–227,299–319`、`F/models.rs:883–931` | 管理员在同一主机切账号后，旧会话能识别账号变化，用户能理解为何续接暂停 | 改造后采用 | 5 | 4 | 续接跨账号历史，撤权后旧节点仍可执行 |
| 16 | Claude relay 保留未闭合工具和输出块的重放下界，避免重放旧 `result` 结束新流。落盘测试覆盖半行、长多字节行、重连与中途压缩。`D/relay/claude-relay-ack-floor.ts:142–174,195–284`、`claude-relay-ack-floor.test.ts:23–78`、`provider-relay-spool.test.ts:17–121` | Runner 已有序号、输入去重与有界重放。服务端 ACK 在送入内存通道后发出，代码未在该点确认入库。`R/session/agent_reconnect.rs:277–340,374–409`、`F/hosts/runner/transport/channel/agent_reconnect.rs:204–218` | 节点在接收与提交之间崩溃时，能识别哪段需要恢复，降低尾部或终态丢失 | 改造后采用 | 5 | 4 | 重放重复审批／工具副作用，混淆传输与提交水位 |
| 17 | Claude 子任务通知后推测已结束的父子智能体被唤醒，限时等待真实运行证据，超时恢复。Codex 对含糊的子智能体 effort 有界查询 `thread/read`。`D/child-work/claude-child-wake-lease.ts:52–93`、`C/structured/background-work/codex-subagent-effort.ts:52–69` | 当前工作树已有 T138 新旧子线程格式及审批路由；执行过程展示属 T135。`R/agent/protocol.rs:439–478,630–681`、`R/agent/tests.rs:2050–2079`、`MEMORY.md:228–229` | 父子智能体不会因一次通知永久显示运行，可区分配置值与实际已知的 effort | 改造后采用 | 3 | 3 | 推测状态被当成事实，探测挤占原生会话 |
| 18 | Claude 区分真实主线程模型与 init 模型，处理 `opusplan` 和 `[1m]`，从 `modelUsage` 匹配窗口。`D/context-usage/claude-context-usage.ts:59–111` | 已避免使用子线程的 token 更新主线程占用，统计主线程输入及缓存。`R/agent/protocol.rs:872–882,973–982` | 计划模型与实际答复模型不同时，上下文占用比例更可信 | 改造后采用 | 3 | 3 | 模型匹配失败却给出精确百分比 |
| 19 | POSIX shell 家目录探测只补 `GROK_HOME`、`KIRO_HOME` 缺项，区分 `sh/dash -c` 与其他 shell `-lc`。Claude 启动还清理 Windows 大小写变体的继承凭据和其他会话环境。`H/installation/agent-home-login-shell.ts:39–83`、`D/child-process/claude-child-process-environment.ts:21–81` | 已有有限时的登录 shell PATH 探测与 `env_clear` 白名单。`R/agent/paths.rs:17–48,171–208`、`R/agent/mod.rs:289–334` | CLI 可发现性已有相应机制，Ferry 服务进程的环境边界更明确 | 不采用 | 2 | 3 | shell 初始化副作用、继承错误凭据 |
| 20 | Codex 在明确启用自动切换且符合历史共享条件时，可按额度／登出换账号；迁移处理压缩与未压缩记录、回退分段、失败还原。`C/history/resume/codex-resume-account-eligibility.ts:120–151,225–300`、`codex-thread-account-move.test.ts:44–99` | 已有绑定主机、导入权限和受保护记录。`F/conversations/placement.rs:350–377`、`R/agent/native_sessions.rs:36–113,167–205` | 不会因生产账号耗尽而自动用另一身份执行原会话 | 不采用 | 2 | 4 | 跨租户历史、账单与审计归属错误 |
| 21 | Codex 共享 app-server 按启动规格分池，Orca 可保持进程和多个线程。Claude、Codex 的额度重置另有会扣用 grant／credit 的请求。`C/app-server/shared-servers/codex-shared-server-key.ts:84–124,164–193`、`Q/providers/claude/claude-reset-grant-client.ts:85,200`、`Q/providers/codex/codex-reset-credit-client.ts:226–250` | Runner 以回合启动和回收 CLI，已有受限重连。未见供应商额度重置入口。`R/agent/mod.rs:385–480,989–1043`、`R/session/agent_reconnect.rs:366–409` | 共享池可能缩短冷启动，跨回合任务能继续；额度重置会改变外部账号状态 | 不采用 | 2 | 5 | 进程、权限、配置和账单边界扩大 |

## 落地与验收

所有建议维护 Ferry 现有权限模型。Runner 做原生解码和进程归属验证，服务端按工作空间、主机、执行身份、会话及当前租约验收结果，Web/App 只读授权后的投影。扩展协议优先用可选字段或能力协商，禁止把原始 stderr、登录材料、原生文件路径或任意 launch 参数送到客户端。以下验收均为建议，**本次未执行**。

1. **Claude 错误分类。** 在 `R/agent/protocol.rs` 先实现有类型字段的分类，兼容旧拼写，通过 `P` 的粗粒度原因交给现有错误展示。用本地主登录 401、网关 401、组织 403、子智能体 403、上一回合迟到的重试各跑一条回放，只有真实缺登录的主会话出登录指引。**分类规则和测试可近移，需 MIT 声明。**
2. **Codex 启动拒绝。** 在 `protocol.rs` 给 `initialize`、`thread/start|resume`、`turn/start` 分阶段记录，先做诊断和明确发送前的有限重试。复用服务端当前执行归属，节点切换后旧节点不能再投递。验收临时拒绝及 `turn/start` 已写出但回执丢失两组，后者投递一次并标未确认。**错误匹配规则可近移，需 MIT 声明。**
3. **假死检测。** `R/agent/mod.rs::drive` 先覆盖等待 `initialize` 应答，复用 trace、任务时限和回收；Runner 上报类别，服务端保留已认可的会话绑定。验收 Runner 保活正常但 CLI 静默、审批等待、长 Bash、输出阻塞，只有首例触发握手超时。**借思路。**
4. **能力探测。** 扩 `R/agent/probe.rs`，统一已有 Claude thinking 探测，先加一个可选旗标的三态缓存。按实际二进制、启动前缀、配置作用域和账号代次隔离，权限相关字段拒绝时关闭该路径。验收旧版、进程超时、同路径升级、同二进制的两账号策略不同、策略恢复。**版本表和拒绝解析可近移，需 MIT 声明。**
5. **模型与 effort。** 给 `P::Probe` 增可选的模型能力元数据，先用 Codex RPC 补 `defaultEffort`、候选档和 `complete`，挂在已有模型检查入口，按获授权的主机与账户读取。Claude 控制目录随后复用该形状。能力展示和保存沿用模型配置，遵守 T127 已定的配置版本语义。验收隐藏行、重复游标、坏页、账号切换与旧 Runner。**Codex 行映射可近移，需 MIT 声明。**
6. **T127 P2 的回放增量。** 先给 `R/agent/protocol.rs` 加块漂移、断线重放、最终消息替换和缓存淘汰样本。Runner 形成稳定事件键，服务端沿用入库后发布及会话权限。验收同一片段晚到、重复到、先于最终帧到达，各投影一次且保留完整正文。**只借块归属和测试设计。**
7. **T123 的 Windows 启动增量。** 先用现有 argv 入口和新 PTY 的交付边界验证 PowerShell 5.1、7 和 `.cmd` shim；可走专用 stdin/PTY 输入时让用户文字作为输入数据。验收空格、嵌套引号、`--`、尾反斜杠、中英文均逐字到达，`&` 等字符不形成额外命令。**边界样例可近移，需 MIT 声明。**
8. **T76/T78/T123 的退出增量。** 在 Runner 现有退出／恢复记录里证明根与后代清理，先补三态诊断和 PID 重用用例。跨实例仍按原目录锁及执行代次核验，能力不足时保持“未证实”。验收根先退、采样失败、PID 重用和明确退出，核对误判与续接记录。**借思路。**
9. **结构化人工答复。** 复用 `F/conversations/questions.rs` 的权限与审计，在 `P::Input/Event` 区分“回答”“批准”“已撤回”，由 Runner 绑定原生请求 ID、父步骤和运行代次。首步只做 Claude `AskUserQuestion`，实际帧和回答形状先以录制核实。验收自动审批开启仍等人、未经授权用户答不了、撤回和节点换主后旧答复不触达 CLI。**借思路。**
10. **T35 的额度增量。** 首步让 Runner 在选定 Codex 原生账号上走一次只读 RPC。按被授权的凭证引用、运行环境和凭证代次汇报窗口、来源、时间及错误类别，服务端同账号请求去重，额度与实际 token 用量分别存取。Claude 实时读数和轮询合并随后进入同一接口。验收双节点并查、账号轮换故意晚回、缺 scope、窗口翻转和 429；手动刷新也受服务端预算约束。**窗口归类和 `Retry-After` 上界规则可近移，需 MIT 声明。**
11. **T123 的钩子增量。** 先给专用 PTY 接入补启动代次、根进程归属和单一 `StopFailure` 回放用例。钩子配置限 Runner 管理范围，沿用 T123 的会话/主机权限。若需写持久配置，吸收 Orca 的 CAS、原子发布和原字节备份，覆盖并发编辑、Windows 文件占用、`.bak` 为目录。另验旧回放、双 CLI 同目录、半行和 PID 重用。**测试与原子发布规则可借，桌面安装器重写。**
12. **T135 的后台增量。** 从现有 E2 录制开始，把 `task_id → tool_use_id`、发生次序与来源权威性固定到回放，用公开事件投影“未证实”。Codex 的清单结果仅结算发请求时已存在的那批。验收迟到 `task_updated`、ID 重用、清单在途新增、回合结束时仍待批。跨回合存活继续走 T135 X1 的产品决策。**状态转移与夹具可近移，需 MIT 声明。**
13. **交 App 任务。** 在 T121/T123 的 `mobile/` 会话视图用确切的会话和 pane 身份读公开状态，先补分屏和管理界面的降级规则。验收切换前后快速连发旧状态、退出登录后状态归属不越界。**条件判断可近移，需 MIT 声明。**
14. **WSL 诊断。** 先在 `R/agent/native_sessions.rs` 的续接入口识别 Windows／MSYS／WSL 路径和运行域，提示选择正确 Runner。WSL 运行保持发行版内 Runner 的权限边界，服务端绑定主机与执行域。验收 `C:\…`、`/C:/…`、`/c/…`、两种 UNC 和两个发行版，纯探测不拉起停止的发行版。**路径用例可近移，需 MIT 声明。**
15. **账号绑定。** 在 `Probe` 和会话绑定上先增加 Runner 提供的不可逆、不可跨工作空间关联的账号标识，启动前复核。规则沿 `F/models.rs` 的凭证可用性与主机授权，账号变更给明确诊断。验收同一 OS 用户的 A/B 登录、会话切换、旧节点迟到、用户失权。发起登录的交互流程待补证据。**借思路。**
16. **提交与确认边界。** 先针对 `events.send` 成功到 DB 提交之间杀进程做故障注入。若证实会丢，保留现有传输 ACK，另研究由当前租约确认的提交水位、有限本机保留和幂等提交。验收跨节点接手时工具结果和终态不重放成第二次决定，撤权后旧执行者不能接回。**借思路，工作量取决于跨节点恢复范围。**
17. **T135 子智能体增量。** 保留 T138 审批路由。先加父任务被通知、未真正醒来和到期恢复的回放；子线程 effort 只在授权的绑定会话内查询，超时显示未知。验收工作树已删、孙任务迟到、原生会话被替换三种情形。**借思路。**
18. **Claude 上下文窗口。** `protocol.rs` 先提取可精确匹配到主线程模型的上限，通过 `P::Usage` 可选字段输出。保留 Orca 的模型匹配，舍弃匹配失败时取最大窗口的兜底。验收 `opusplan`、`[1m]`、同一回合子智能体窗口更大、旧 Runner 四组。**匹配逻辑可近移，需 MIT 声明。**
19. **保留 Ferry 环境构造。** Orca 的登录 shell 补探只针对两个供应商的 home。Ferry 的直接启动和环境白名单适合服务部署，Windows 引号边界已经纳入第 7 项。
20. **保留账号显式边界。** Orca 的迁移防护适合一个人控制的多个 home。Ferry 若允许历史换账号，需要先定义授权、计费和审计归属。当前只吸收第 15 项的实际账号核验。
21. **共享池和供应商写操作各自暂缓。** 共享池要证明进程内权限、配置、目录和生命周期能逐会话隔离，跨回合后台存活另有 X1。额度重置需要明确账号操作者、授权和外部副作用，先落地只读额度。

### 验收与未知

- **已核实。** 指定 Orca 目录中用于表格的实现和测试均从本地读取。`LICENSE` 在 Git 本地对象可读，含 `Copyright (c) 2026 Lovecast Inc.`。近移实现或测试时保留版权与完整 MIT 许可声明。
- **缺失。** 下列登录实现既不在工作目录，也无法从已有本地对象读取。未抓取。设备码、浏览器回调、刷新暂存和取消行为因此仍未知。
  - `src/main/codex-accounts/login/codex-login-session.ts`
  - `src/main/codex-accounts/login/codex-device-auth-prompt.ts`
  - `src/main/claude-accounts/sign-in/claude-login-session.ts`
  - `src/main/claude-accounts/sign-in/claude-reauth-staging.ts`
  - `src/main/claude-accounts/sign-in/claude-sign-in-browser.ts`
- **自审与交付。** 直接执行，只读，未改文件、未运行构建或测试、未启动子代理。已复核现有事项和代码引用。排序是静态评估，线上故障频率、真实 CLI 版本兼容和双节点恢复仍待实测。
