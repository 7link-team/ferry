# Ferry 与 Raft 源码对照评审

2026-12-05 · Raft `8a89bcc6d014470aabf413f457b42b8e77909458` · Ferry `7c80dbb7` 及当前本地会话改动

## 给产品决策的摘要

Ferry 和 Raft 都支持跨天、跨轮次协作。Ferry 可以在已有群聊继续讨论和派工，借助原生 CLI 续接恢复上下文，并用执行树追踪工具调用和审批。Raft 在频道和线程中的任务归属、领取冲突、Agent 唤醒与收件箱投递方面有更细的规则。Ferry 的工程治理优势体现在主机绑定、工作区角色、运维审批、流水线、应用部署和工作流的联动。源码对照无法给出吞吐、费用或可靠性排名。

Ferry 当前最值得补齐三件事。第一，让平台区分值得开启新轮次的派工与只需记录的回报。第二，给新会话和迁移后的会话提供有来源、有预算的记忆索引。第三，让聊天、侧栏和断线恢复共享可验证的服务端读取边界。这三项直接对应用户遇到的重复调度、上下文消耗和未读不同步。

## 证据范围

Raft 使用本地完整快照，核对了实现、测试代码和手册。Ferry 对照正式发布提交及当前本地会话修改，涉及本地增强之处单独注明。第三方测试、跨平台真机、双机部署和同模型用量对比属于待验证项。文件中出现功能开关或试验分支时，只能确认相关实现存在，公开部署的开关状态仍需实测。

## 能力矩阵

| 维度 | Raft | Ferry | 判断 |
|---|---|---|---|
| 团队协作 | 持久参与者身份，频道和线程内协作，任务有领取冲突和状态约束 | 持久会话、群聊、原生 CLI 续接、显式目标、Agent 中继及根消息执行树 | 两者均可跨天协作。Raft 有更细的任务跟踪规则，Ferry 可沿执行树定位日志和审批，派工与回报的独立状态仍可补齐 |
| Agent 唤醒与收件箱 | 运行时感知忙碌、会话就绪和退避。App 事件可唤醒、仅进收件箱或隐藏 | 群聊中继可按目标排队，超过跳数或关闭中继时暂缓 | Raft 更细致控制 Agent 何时被打断。Ferry 已有用于托管派工与待处理的基础 |
| 记忆与连续性 | 新会话可从工作目录读取有预算的 `MEMORY.md` 头部。收件箱另有模型已看边界和补齐逻辑 | 原生 CLI 会话续接与固定主机导入，重绑时可将已完成对话作为历史上下文。长期知识与学习已有 PRD | Raft 的会话启动记忆更明确。Ferry 的原生续接能保留工具环境与会话历史，跨会话受控记忆仍有缺口 |
| 主机与执行来源 | Computer 与 daemon 承载 Agent 进程，适合长期运行、通知注入和运行时差异处理 | CLI 模型可固定主机，离线时等待。另有按节点授权的主机命令 | Ferry 更贴合明确的目标主机需求。双方都需要清楚显示进程所在机与工具实际操作的目标机 |
| 实时与未读 | Socket.IO，活跃度同步契约，客户端追赶边界及服务端读取游标 | 活跃轮询 500 ms、空闲轮询 3 s，序列补拉事件，列表独立轮询。当前本地分支已补读取回执联动 | Raft 的恢复语义更完整。Ferry 的轮询容易运维，优先解决状态一致性，再评估推送成本 |
| 权限与副作用 | Agent 能力范围、Computer 凭证代理、部分写操作先核对模型是否看到最新目标上下文 | 工作区角色、平台工具授权、执行绑定、按需审批与运行审计 | Ferry 保留现有权限体系。可借鉴目标版本与已读上下文的差异检查 |
| 工作流与任务 | 任务有归属和状态。工作流服务支持模板、实例、步骤完成并推进 | 图式工作流、版本、执行日志和面向交付的流水线与部署 | Raft 任务更适合人和 Agent 共同推进。Ferry 更适合有可重复输入输出的自动化 |
| 可观测性与恢复 | 待交付重试、终态 outbox、上下文压缩失败投影 | 执行树、细粒度工具事件、工作流执行 journal、调度租约、部署协调 | Ferry 有运维底座。值得补 Agent 级别的投递原因、恢复结果和用量归因 |
| 部署、通知和资产 | 源码含面向协作的通知与活动同步基础设施 | 主机与部署、内容资产配额和清理、通知中心、分布式调度 | 首选在 Ferry 已有设施上扩展。引入对方基础设施会增加部署、排错与升级成本 |
| UI 与客户端 | 频道、线程、Inbox 等入口围绕人与 Agent 的注意力组织 | 资源管理、会话和运维入口覆盖桌面及移动布局，已有 Raft 新粗野主义适配 | 可借鉴统一「待处理」以及按任务查看细节。主题沿用已接入的 Raft Design 体系 |

## 逐项功能评分表

共 57 项，按场景分组。Ferry 与 Raft 采用同一能力量表，借鉴价值按 Ferry 当前需求独立评分。评分是源码与文档评审判断，未采用运行时性能、成本或满意度数据。

| 分数 | 产品能力 | 对 Ferry 的借鉴价值 |
|---|---|---|
| 5 | 有完整的产品流程、状态和异常处理，相关实现与覆盖可定位 | 优先纳入，直接解决当前问题并能复用 Ferry 现有能力 |
| 4 | 有明确可用流程，边界、覆盖或可运维性仍有补充空间 | 值得纳入后续设计，价值明确，依赖前置决策或基础能力 |
| 3 | 有基础实现，部分场景依赖手工或缺少闭环 | 作为候选，需要使用数据或试点验证 |
| 2 | 有相邻能力或局部实现 | 参考交互或测试方式，近期收益有限 |
| 1 | 仅定位到设计或手工路径 | Ferry 已有满足当前需求的路径，优先投入其他项 |
| ？ | 现有证据不足以判断 | 借鉴价值仍可依据 Ferry 的缺口评估 |

`*` 表示 Ferry 分数包含当前工作区的本地实现，公开部署状态需另行核对。Raft 功能受开关影响时在行内标注。各项评分用于定位差异，用户场景权重尚未定义，因此采用逐项分数和建议优先级。

**借鉴价值分布**　5 分 10 项，4 分 12 项，3 分 14 项，2 分 9 项，1 分 12 项。

### 聊天、协作与注意力

| 功能 | Ferry / 5 | Raft / 5 | 借鉴价值 / 5 | 判断与落点 |
|---|---:|---:|---:|---|
| 跨天续聊与历史保持 | 4 | 4 | 1 | 两边均可长期协作，Ferry 已有原生会话续接 |
| 私聊与群聊 | 4 | 5 | 2 | Raft 有更细的参与关系和频道规则 |
| 线程内协作 | 3 | 5 | 4 | Ferry 已有回复与运行线程，借鉴稳定的任务讨论入口 |
| @ 提及与指定 Agent | 4 | 5 | 3 | 借鉴按参与范围控制消息交付 |
| 收藏与消息操作 | 4 | 4 | 2 | 双方有收藏，按交互细节取用 |
| 会话与消息搜索 | 3 | 4 | 3 | 借鉴按频道、线程、发件人收窄结果 |
| 发布后本地发送状态 | 4\* | ？ | 2 | Ferry 本地已有待发、失败与同 ID 重试，Raft 未细评 |
| 任务负责人、领取和转交 | 2 | 5 | **5** | 先给根任务补负责人、领取冲突和结果证据 |
| 派工与进度回报分流 | 2 | 4 | **5** | 参考 Raft 的选择性交付，自建任务级去重和完成汇总 |
| 忙碌或未就绪时的交付 | 3 | 5 | **5** | 按运行时能力缓冲，记录延后原因 |
| Agent 投递去重 | 2 | 4 | **5** | 借鉴按消息标识去重，另补 Ferry 的任务级幂等 |
| 人的待处理与 Agent 收件箱 | 3 | 5 | **5** | 优先聚合审批、人工输入和阻塞，收件与唤醒分开 |
| 任务阻塞与人工接手 | 3 | 4 | 4 | 沿用执行树，标清等待谁以及可以怎么继续 |
| 运行树与工具调用定位 | 5 | ？ | 2 | Ferry 有根消息、代理链和工具执行详情 |
| 全部停止与删除前确认 | 4\* | ？ | 1 | Ferry 本地已有批量取消及运行退出确认 |

[Ferry 会话](../../src/features/conversations/Conversation.tsx) · [Raft 消息](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/manual/agent-knowledge/message.md) · [Raft 线程](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/manual/agent-knowledge/thread.md) · [Raft 任务](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/server/src/services/taskService.ts) · [Raft 收件箱](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/web/src/store/inboxStore.ts) · [Ferry 中继](../../crates/server/src/conversations/relay.rs) · [Raft 唤醒](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/daemon/src/agentProcessManager.ts)

### 记忆、上下文与恢复

| 功能 | Ferry / 5 | Raft / 5 | 借鉴价值 / 5 | 判断与落点 |
|---|---:|---:|---:|---|
| 本机原生 CLI 续接 | 5 | 4 | 2 | Ferry 已有绑定和续接，Raft 有按运行时恢复 |
| 已有原生会话导入 | 4 | ？ | 1 | Ferry 支持固定主机导入，Raft 同类导入待核实 |
| 会话恢复时的历史上下文 | 4 | 4 | 3 | 双方有恢复基础，借鉴明确显示恢复来源 |
| 有预算的启动记忆索引 | 1 | 4 | **5** | 在新会话按权限注入小索引，显示截断与来源 |
| 跨会话可维护记忆 | 1 | 3 | 4 | Ferry 有 PRD，Raft 已核对文件式索引 |
| 共享知识、来源授权与撤回 | 1 | ？ | 3 | 沿用 Ferry 既有 PRD，把授权和失效作为设计门槛 |
| 自动学习与向量召回 | 1 | ？ | 2 | Ferry 有规划，现有证据不足以给 Raft 同类实现打分 |
| 按模型已看位置补齐消息 | 2 | 5 | **5** | 记录模型实际看见的消息边界，避免跳过未见上下文 |
| 压缩、超限和恢复原因 | 3 | 4 | 4 | 借鉴结构化失败原因和输入预算记录 |

[Ferry 历史恢复](../../crates/server/src/conversations/messages.rs) · [Ferry 知识 PRD](../prd/agent-knowledge-learning-and-collaboration-prd.md) · [Raft 启动记忆](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/daemon/src/startupMemoryBlock.ts) · [Raft 压缩状态](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/daemon/src/runtimeCompactionProjection.ts) · [Raft 已读边界](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/daemon/src/agentInboxStateMachine.ts)

### 实时、未读与通知

| 功能 | Ferry / 5 | Raft / 5 | 借鉴价值 / 5 | 判断与落点 |
|---|---:|---:|---:|---|
| 会话实时更新 | 3 | 4 | 4 | Ferry 先验证实际延迟，再考虑用推送通知变化 |
| 断线续拉与去重 | 3 | 5 | **5** | 借鉴按权威序号追赶，验证重复事件和游标回退 |
| 列表、详情与多端已读一致 | 3\* | 4 | **5** | 先用现有回执测试多设备及逆序更新 |
| 消息通知与静音偏好 | 2 | 5 | 4 | 借鉴关注、仅提及和静音，沿用已有会话通知入口 |
| 应用事件的差异化唤醒 | 2 | 4 | 4 | 借鉴唤醒或仅入收件箱，Raft 部分路径受开关约束 |
| 运维通知渠道与告警投递 | 5 | ？ | 1 | Ferry 已有工程告警与统一通知服务 |

[Ferry 轮询](../../src/features/conversations/use-live.ts) · [Ferry 已读](../../crates/server/src/conversations/interactions.rs) · [Ferry 通知](../../crates/server/src/notifications/center.rs) · [Raft 同步契约](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/sync-core/contracts/activity-v1/README.md) · [Raft 通知](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/manual/agent-knowledge/notifications.md) · [Raft 唤醒规则](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/server/src/services/appNotificationWakeRules.ts)

### 运行时、权限与治理

| 功能 | Ferry / 5 | Raft / 5 | 借鉴价值 / 5 | 判断与落点 |
|---|---:|---:|---:|---|
| 运行时与模型配置 | 4 | 5 | 3 | 借鉴运行时能力矩阵，避免统一假设支持中途投递 |
| 固定 CLI 主机与离线等待 | 5 | ？ | 1 | Ferry 已实现，Raft Computer 绑定与同等离线语义待核实 |
| CLI 所在机与工具目标区分 | 3 | ？ | **5** | Ferry 已有两条路径，优先在同一执行详情标明来源 |
| 主机终端与文件操作 | 5 | ？ | 1 | Ferry 已有指定节点和独立主机权限 |
| Runner 或 Computer 生命周期 | 4 | 4 | 3 | 双方有主机代理，借鉴升级与可用性诊断 |
| 工作区角色与 Agent 能力范围 | 4 | 4 | 3 | 借鉴面向 Agent 的可读能力说明 |
| 工具权限与审批 | 5 | 4 | 3 | Ferry 复用现有审批链，Raft 的行动卡可作交互参考 |
| 批准后写入新鲜度检查 | 3 | 4 | 4 | 对有副作用的操作检查目标版本和已看上下文 |
| 凭证隔离及代理 | 4 | 4 | 3 | 参考以能力限定交付范围，保留 Ferry 凭证体系 |
| 执行终态送达与续传 | 3 | 4 | 4 | 借鉴可靠终态事件与可追踪的重试 |
| Agent 分支耗时与用量归因 | 3 | ？ | 4 | Ferry 可从现有执行树扩展模型、主机和工具次数 |

[Ferry 模型](../../crates/server/src/models.rs) · [Ferry 调度](../../crates/server/src/conversations/placement.rs) · [Ferry 主机命令](../../crates/server/src/hosts/remote.rs) · [Ferry 审批](../../crates/server/src/conversations/approval.rs) · [Raft 运行时](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/manual/agent-knowledge/runtime-support-matrix.md) · [Raft Computer](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/manual/agent-knowledge/computer.md) · [Raft 权限](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/manual/agent-knowledge/scopes-and-permissions.md) · [Raft 终态投递](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/daemon/src/runtimeOutcomeOutbox.ts)

### 工作流、交付与平台运维

| 功能 | Ferry / 5 | Raft / 5 | 借鉴价值 / 5 | 判断与落点 |
|---|---:|---:|---:|---|
| 任务模板与人工步骤推进 | 3 | 4 | 4 | 借鉴轻量步骤交接，将复杂任务接到已有工作流 |
| 图式工作流与条件数据流 | 5 | 2 | 1 | Ferry 图执行能力清楚，Raft 已核对模板实例与步骤推进 |
| 工作流发布、版本与执行追溯 | 5 | 3 | 2 | Ferry 有发布及执行日志，Raft 有实例快照 |
| CI/CD 流水线 | 5 | ？ | 1 | Ferry 保留工程执行优势 |
| 应用部署、协调和故障恢复 | 5 | ？ | 1 | Ferry 保留部署控制面 |
| 定时任务与集群调度 | 5 | ？ | 1 | Raft 有提醒能力，分布式工程调度待核实 |
| 主机、数据库和平台监控 | 5 | ？ | 1 | Ferry 标准运维能力，Raft 同类控制面待核实 |
| 代码洞察与贡献分析 | 4 | ？ | 1 | Ferry 已有代码分析视图与同步 |
| 应用集成与 Agent 可用操作 | 4 | 5 | 4 | 借鉴按意图暴露命令，提供可点选的人工接手入口 |
| 模板与应用市场 | 4 | 4 | 3 | Ferry 模板市场和 Raft 应用市场定位各异，借鉴权限展示 |
| 产物管理与分享 | 4 | 4 | 3 | 借鉴在任务或会话内保留可审核的结果引用 |

[Ferry 工作流](../../crates/server/src/workflows.rs) · [执行日志](../../crates/server/src/workflows/journal.rs) · [Ferry 流水线](../../crates/server/src/pipelines/runs.rs) · [部署](../../crates/server/src/deployments/mod.rs) · [调度](../../crates/server/src/scheduler/leader.rs) · [监控](../../crates/server/src/platform_monitor.rs) · [代码洞察](../../src/features/code-insights/config.tsx) · [Raft 工作流](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/server/src/services/workflowService.ts) · [Raft 应用](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/manual/agent-knowledge/app.md) · [Raft 集成](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/manual/agent-knowledge/integration.md)

### 客户端与交互

| 功能 | Ferry / 5 | Raft / 5 | 借鉴价值 / 5 | 判断与落点 |
|---|---:|---:|---:|---|
| 桌面与移动使用 | 4 | 4 | 3 | 比较真实任务流程，优先验证消息、审批和恢复入口 |
| 会话操作与移动入口组织 | 4\* | 4 | 3 | Ferry 本地已将执行项移至顶部，借鉴按上下文收纳操作 |
| 多语言与长文案适配 | 4 | 4 | 2 | 两边支持多语言，按三端实测保留各自词汇体系 |
| 主题与设计系统 | 4 | 4 | 2 | Ferry 已使用独立 Raft Design 适配 |
| 数据导出与迁移体验 | 3 | 4 | 3 | Raft 手册记录个人与服务器导出，Ferry 可评估细化自助入口 |

[Ferry 主题](../../src/shared/theme/raft/NOTICE.md) · [Ferry 语言配置](../../src/shared/i18n/locale.ts) · [Raft 客户端](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/manual/agent-knowledge/mobile-vs-desktop.md) · [Raft 产品能力说明](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/manual/agent-knowledge/what-raft-doesnt-have.md)

### 建议先评审的三组

1. **少触发一轮 Agent**。合并评审派工与回报分流、任务领取、忙碌时延后投递、投递幂等、双主机来源。用双主机任务回放验证两个方向各派一次，核对工具调用次数和实际执行位置。
2. **少丢一条消息**。合并评审待处理入口、权威读取边界与断线追赶。用断线、双设备和逆序回执证明计数收敛。
3. **少塞一段上下文**。合并评审启动记忆预算和模型已看位置。用新会话、长记忆、撤权和重复投递用例评估结果质量与输入 token。

## 评分表之外的 Raft 能力

以下为补充核查，沿用原报告的借鉴价值量表。Raft 能力由固定提交的源码或随附手册佐证。Ferry 栏描述源码搜索范围内未定位到的同等产品入口。上线状态仍以实际部署为准。

| 能力 | Raft 的实际行为 | Ferry 现状 | 借鉴价值 / 5 |
|---|---|---|---:|
| 可收回的 Worker 委派 | 把指定线程或任务交给运行中的 Worker，逐个收回，也可只给发言权限。 | Ferry 有 Agent 派工与执行树，本次未定位到同一 Worker 持有多个会话并逐个收回的产品入口。 [Raft 依据](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/manual/agent-knowledge/worker.md#L101) | 4 |
| 外部 Agent 接入 | 外部运行时接入 Raft，并上报自己的运行状态。 | Ferry 可配置模型及 Runner，本次未定位到独立 Agent 以外部参与者身份加入并上报状态的同类入口。 [Raft 依据](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/manual/agent-knowledge/external-agent.md#L65) | 4 |
| Agent 提议、用户一键提交 | Agent 发出操作卡，人可直接创建频道、安装应用或同意集成登录。 | Ferry 有工具审批，尚未定位到同等覆盖的结构化提议卡。 [Raft 依据](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/manual/agent-knowledge/action-cards.md#L154) | 4 |
| Slack 频道桥接 | 源码包含频道桥接的配置路由及消息投递测试。 | Ferry 有通知投递，本次未定位到 Slack 频道桥接。Raft 部署可见性未实测。 [Raft 依据](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/server/src/routes/slackBridge.ts) | 3 |
| 跨服务器共享频道 | 保留各自服务器账号，将部分成员接入同一个 External Channel，包含跨服务器提及和未读说明。 | Ferry 有工作区隔离和成员权限，本次未定位到跨工作区共享会话。 [Raft 依据](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/manual/agent-knowledge/joint-channel.md#L74) | 2 |
| Agent 自设提醒及稍后提醒 | Agent 设置提醒，稍后处理或查看触发记录，手册记载离线过期后本地补触发。 | Ferry 已有定时任务，尚未定位到等价的个人提醒生命周期。 [Raft 依据](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/manual/agent-knowledge/reminder.md#L59) | 3 |
| Passkey 登录管理 | Web 设置中可管理通行密钥。 | Ferry 源码搜索未定位到 Passkey 或 WebAuthn 登录入口。 [Raft 依据](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/web/src/components/settings/PasskeysSection.tsx) | 3 |

优先详细评估 Worker 委派、外部 Agent 接入和可提交的操作卡。三项分别解决长任务交接、接入自有 Agent、把人工决策变成可追踪操作。评分为本次评审建议，原 57 项评分保持独立。

## 多 Agent 协作

### Raft 的真实优势与代价

`agentProcessManager` 根据运行时能力决定如何交付提及。按轮次运行的进程在忙碌时先收件，会话未就绪时延后交付，支持运行时通知的分支可提示当前进程。待投递队列用消息 ID 或序号识别重复。App 事件的唤醒决策还受事件关系、关注、静音、声明的投递方式和灰度阶段影响。普通群聊中继与 App 事件有各自的决策路径。 [普通提及](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/daemon/src/agentProcessManager.ts#L13010) · [待投递去重](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/daemon/src/agentInboxDeliveryDebt.ts#L50) · [App 唤醒](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/server/src/services/appNotificationWakeRules.ts#L70)

Raft 的任务服务显式处理任务领取冲突和状态流转，协调者手册强调一个负责人汇总并让成熟的协作者直接交接。任务状态和交付状态分开能解释「为什么现在没有执行」，代价是更多运行时分支、重试和运维数据。 [领取与状态](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/server/src/services/taskService.ts#L343) · [协调者手册](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/manual/recipes/owners/coordinator.md)

### Ferry 的落点

Ferry 已有中继链接、根消息执行树和任务暂缓，适合作为新规则的基础。建议给每个根任务明确负责人，并区分派工、状态更新、结果、请求人工介入。只有显式派工产生新执行。协调者提交一次汇总，分支进度在执行树展开。使用稳定的根任务、接收 Agent、子任务标识识别重复派工。消息是否成功送达与任务是否已执行分别记录。 [中继实现](../../crates/server/src/conversations/relay.rs#L64) · [执行树投影](../../crates/server/src/conversations/runs.rs)

对双主机场景，派工前核对两个固定主机 ID。执行记录同时保存本轮 CLI 绑定和每个节点工具调用的目标 ID，详情展示两者。公开会话截图中的 Mac mini 命令结果只能证明对应命令的目标，当前证据不足以认定生产环境发生过错误调度。 [固定主机](../../crates/server/src/conversations/placement.rs#L84) · [主机命令](../../crates/server/src/hosts/remote.rs#L48)

验收使用同一个根请求回放双向任务，每个方向只有一次有效派工。重复投递和服务重启后的重复请求都返回原任务。进度更新不增加执行轮次。目标固定主机离线时仍显示该主机的等待状态。记录执行轮次、工具调用数和各分支用量，以相同模型、相同输入和相同验收结果作前后对照。没有提供用量的模型标为缺失。

## 记忆、知识和上下文

| 层次 | Raft 已核对 | Ferry 已核对 | 建议 |
|---|---|---|---|
| 同一会话 | 按运行时恢复或重启，待收件延后交付 | 原生会话续接及历史恢复，固定主机可导入原生会话 | 保留原生续接，界面显示恢复来源及是否创建了新会话 |
| 新会话记忆 | 启动时读取 `MEMORY.md` 头部，以字节近似控制预算，并标记完整或截断情况 | 长期记忆、召回和写入规则已有 PRD，运行路径中已确认的是历史恢复与群聊上下文 | 先做可审计、少量、用户可编辑的索引，内容按来源权限读取 |
| 跨 Agent 共享 | 频道和任务作为共享上下文。写操作前有模型已看边界检查 | 群聊上下文和回复引用已实现。知识资产、召回和学习闭环有独立设计 | 任务纪要与团队共享知识应明确所有者、授权范围、可见来源、版本和失效规则 |
| 上下文超限 | 源码对压缩失败、输入过大等情况有结构化投影 | 会话有历史恢复和长度控制，Agent 运行有用量和失败状态 | 将输入预算、截断与恢复原因显示在执行详情。先测量实际输入，再决定压缩策略 |

Raft 的启动记忆通过文件路径读取，注入在新会话路径上，预算使用字节近似 token，且有缺文件、空文件、截断及标签边界测试。Ferry 的工作区文件与记忆资产需要明确隔离，设计时可复用现有资产授权和版本规则。跨工作区禁止读取。来源撤权后，新轮次必须重新计算可读上下文，历史内容已经交给模型时需按现有 PRD 确定是否废弃原生会话。 [Raft 启动记忆](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/daemon/src/startupMemoryBlock.ts#L119) · [实际调用](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/daemon/src/wakeSessionRecycle.ts#L930) · [压缩失败投影](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/daemon/src/runtimeCompactionProjection.ts) · [Ferry 历史恢复](../../crates/server/src/conversations/messages.rs#L116) · [Ferry 既有 PRD](../prd/agent-knowledge-learning-and-collaboration-prd.md)

验收覆盖索引缺失、空、超长、截断、同名跨工作区、来源撤权、主机迁移和提示注入文本。记录注入项 ID、版本与预算，避免运行日志保存记忆正文。按需召回、向量检索、自动提取学习、技能资产沿用既有 PRD 的产品决议顺序，先验证小规模索引有实际收益。

## 实时投递、未读和恢复

Raft 的客户端通过权威活动序列追踪断线缺口，Agent 收件箱另外处理模型实际看过哪些消息。Ferry 已有事件 `after`、详情 revision 和读取回执。建议将服务端消息边界用在列表和详情的未读投影上，分开维护用户读到的位置、Agent 收到的位置和模型已看的位置。当前本地分支已有读回执后刷新列表以及把读状态纳入详情 revision 的修改。进一步的断线追赶和一致性需要独立验收。 [Raft 追赶边界](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/web/src/store/inboxStore.ts#L602) · [Raft 模型已看边界](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/daemon/src/agentInboxStateMachine.ts#L317) · [Ferry 会话轮询](../../src/features/conversations/use-live.ts) · [Ferry 已读接口](../../crates/server/src/conversations/interactions.rs#L135)

验收覆盖切换标签页、后台再回前台、两个设备交替阅读、断线期间新增消息、回执逆序到达和最新消息删除。计数最终一致，较旧回执不能覆盖较新边界，用户滚离最新消息后仍保留未读。若实测轮询延迟持续影响协作，评估只推送会话变更通知，再沿用现有 HTTP 补齐状态。

## 权限、任务、运维与可观测性

- **写操作新鲜度**。Raft 在某些写入前比较目标消息和模型已看边界。Ferry 可先在会产生外部副作用的操作上复用已存在的资源版本和审批校验：批准后检查目标版本是否变动，发现变更时重新提供上下文。验收覆盖审批后变更、重复请求和权限撤销。 [Raft 状态机](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/daemon/src/agentInboxStateMachine.ts#L128) · [Raft 相应测试](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/daemon/src/agentInboxStateMachine.test.ts#L265) · [Ferry 审批](../../crates/server/src/conversations/approval.rs)
- **任务交接**。借鉴明确的负责人、领取冲突和完成证据。Ferry 先把这些信息挂到协作根任务上，人工参与复杂流程时再与既有工作流衔接。验收覆盖两人并发领取、负责人转交、分支异常及一键停止。 [Raft 任务服务](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/server/src/services/taskService.ts#L703) · [Raft 工作流步骤推进](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/server/src/services/workflowService.ts#L210) · [Ferry 执行 journal](../../crates/server/src/workflows/journal.rs)
- **交付结果的可靠记录**。Raft daemon 有运行结果 outbox 和服务端收件处理。Ferry 可以先记录派工或结果的稳定 ID、待送达、已确认、失败原因、重试次数，借用现有调度和审计能力。验收覆盖执行后回执丢失、节点重启和重复送达。对已经产生外部副作用的未知结果，保留证据供用户确认再重试。 [Raft Outbox](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/daemon/src/runtimeOutcomeOutbox.ts) · [服务端接收](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/packages/server/src/runtimeOutcomeOutboxIngest.ts) · [Ferry 调度租约](../../crates/server/src/scheduler/leader.rs)
- **执行与成本归因**。在现有运行树显示主机、模型、触发原因、等待时间、重试及已知用量。工作流、流水线、部署和通知继续负责工程操作生命周期。验收使用同一根任务关联执行、审计和部署日志，并验证无权限的浏览者只看到授权范围内字段。 [Ferry 运行树](../../crates/server/src/conversations/runs.rs) · [部署协调](../../crates/server/src/deployments/reconciler.rs) · [通知中心](../../crates/server/src/notifications/center.rs)
- **注意力入口**。Raft Inbox 把未读、提及、任务提醒和应用事件汇在同一视图。Ferry 建议先扩充已有「待处理」，显示审批、需要人工输入与真正阻塞的任务。高频进度保留在执行详情里。验收覆盖 Desktop、Pad、Phone，以及 zh-CN、en-US、ms-MY 的长文案和操作可达性。 [Raft Inbox](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/manual/agent-knowledge/inbox.md) · [Ferry 会话页](../../src/features/conversations/Conversation.tsx)

## 纳入顺序与决策

| 优先级 | 纳入内容 | 前置和交付门槛 |
|---|---|---|
| P0 | 区分派工与回报，按子任务去重，展示双主机来源 | 先确认旧会话兼容方式与回报唤醒时机。用双主机场景重放并提交用量对照 |
| P0 | 未读、读游标和断线追赶 | 复用现有回执和事件补拉。通过跨设备、回执逆序、重连用例 |
| P1 | 有预算的记忆索引、来源和授权 | 以现有 PRD 为准，先确认写入主体、保留、撤权和迁移规则。用连续任务及冷启动测收益 |
| P1 | 任务领取、阻塞、结果凭证、用量归因 | 复用执行树与审计。补充并发和异常回退测试 |
| P2 | 跨会话 Inbox、技能与学习、变更推送 | 依赖前两期的事件语义与权限规则。先通过使用数据验证收益 |

建议采用按会话启用的兼容切换。落地前需确定何种回报允许唤醒、任务的稳定标识如何生成、谁可修改记忆、读取哪些数据以及保留多久。设计阶段仍按仓库门槛补权限、历史兼容、消息及任务状态、验收测试和三端布局矩阵。Figma 屏和生产指标目前待补。

Raft 平台采用带额外条件的源码可见许可证。Ferry 现有 Raft Design 主题来自独立仓库，使用自身许可证。建议借鉴行为和测试思路，采用 Ferry 自有实现。 [Raft 平台许可证](https://github.com/botiverse/raft-source/blob/8a89bcc6d014470aabf413f457b42b8e77909458/LICENSE) · [Ferry 主题来源](../../src/shared/theme/raft/NOTICE.md)
