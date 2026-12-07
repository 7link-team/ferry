# 协作模块（一期）设计

状态：方案由用户 2026-12-07 选定（方案①，“you call，评审下没问题就开工”）。来源：MEMORY.md T38；旧 Go 项目 7link-platform 的 delivery/yunxiao/planning 仅作结构参考，功能与字段以本文为准。

## 1. 意图
团队里“人看、Agent 做”：人在一个页面一眼看清整体**状态、进度、卡点、工作量**；具体任务可以交给 Ferry 里的 AI Agent 执行，Agent 的执行状态自动反映到任务上。

成功标准：打开“协作 ▸ 总览”，不翻页就能回答——整体完成多少、什么在进行、什么卡住了以及为什么、什么逾期、谁（人或 Agent）负载过高。

## 2. 目标 / 非目标 / 反目标
**一期目标**
- 顶栏新增“协作”，位于“会话”与“应用”之间。
- 统一工作项：目标、任务、缺陷。
- 同一页四个视图：总览（关键数字 + 按目标的甘特 + 负载）、看板、日历、列表，共用筛选。
- 任务/缺陷可指派给人或 Agent；对 Agent 可“交给 Agent 执行”，自动建会话并回写状态。
- 卡住自动识别：Agent 等审批、Agent 提问待答、Agent 执行失败；另可人工标记卡住并填原因。

**非目标（后续期）**
- 二期：迭代/里程碑、工时登记、Codeup 提交 `#编号` 关联工作项。
- 三期：知识库（放在协作菜单内）。
- 不做：自定义状态与流转规则、自定义字段、评论区（讨论走会话）、站内通知/邮件提醒、Excel 导入导出、云效双向同步。

**反目标**（技术上可用但算失败）
- 总览需要横向滚动整页或在手机上看不到卡住项。
- 指派给 Agent 后自动开跑、未经人点击就产生费用。
- Agent 状态与任务状态不一致（例如 Agent 在等审批但任务显示“进行中”无卡住标记）。

## 3. 数据模型
### 3.1 `work_items`
| 字段 | 类型 | 必填/默认 | 约束 |
|---|---|---|---|
| id | BIGINT PK | snowflake | |
| workspace_id | BIGINT | 必填 | |
| number | BIGINT | 必填 | 工作区内自增，唯一 `(workspace_id, number)`；事务内取 max+1，冲突重试 3 次 |
| kind | VARCHAR(16) | 必填 | `goal` / `task` / `defect` |
| parent_id | BIGINT | 0 | 0=无；task/defect 的父只能是 goal；goal 的父只能是 goal，层级 ≤3；禁止成环 |
| title | VARCHAR(200) | 必填 | 去首尾空白后 1–200 字符 |
| description | TEXT | '' | Markdown，≤20000 字符 |
| status | VARCHAR(16) | `todo` | 见 §4 |
| priority | VARCHAR(8) | `medium` | `urgent`/`high`/`medium`/`low` |
| severity | VARCHAR(8) | '' | 仅 defect 必填：`critical`/`major`/`minor`；其他 kind 必须为空 |
| assignee_kind | VARCHAR(8) | '' | ''/`user`/`agent`；goal 只能 ''/`user`（负责人） |
| assignee_id | BIGINT | 0 | 与 kind 对应；user 须为工作区有效成员，agent 须为本工作区未停用 Agent |
| start_date | VARCHAR(10) | '' | `YYYY-MM-DD`，按工作区时区理解；可空 |
| due_date | VARCHAR(10) | '' | 同上；两者都有时 start ≤ due |
| estimate_minutes | INT | 0 | 0–100000；goal 不填（汇总子项） |
| blocked_reason | VARCHAR(500) | '' | 非空=人工标记卡住 |
| conversation_id | BIGINT | 0 | 交给 Agent 执行后关联的会话 |
| rank | VARCHAR(32) | 必填 | 看板列内排序（字典序 rank，插入取相邻中点） |
| created_at/created_by, updated_at/updated_by, closed_at/closed_by, deleted_at/deleted_by | BIGINT | 0 | 0=未发生/system；毫秒 |

索引：`(workspace_id, number)` 唯一；`(workspace_id, deleted_at, status)`；`(workspace_id, parent_id)`；`(workspace_id, assignee_kind, assignee_id)`；`(conversation_id)`。

### 3.2 `work_item_events`（操作记录，只增不改）
`id`、`workspace_id`、`work_item_id`、`action`（created/updated/status/assigned/blocked/unblocked/agent_started/agent_finished/deleted/restored）、`detail` TEXT(JSON：变更前后值)、`created_at/created_by`（Agent 回写时 created_by=0）。索引 `(work_item_id, created_at)`。

### 3.3 数据库方言
三库同一 DDL；唯一索引不使用条件索引（MySQL 不支持），逻辑删除行仍占用 number。

## 4. 状态与流转
| 状态 | 含义 |
|---|---|
| todo 待办 | |
| in_progress 进行中 | |
| review 待验收 | 做完待人确认 |
| done 已完成 | 缺陷显示为“已修复” |
| closed 已关闭 | 不做了/重复/无效 |

允许：todo→in_progress/closed；in_progress→todo/review/closed；review→in_progress/done；done→in_progress（重开）；closed→todo（重开）。其他返回 409 `collaboration.transition_invalid`。目标（goal）也用同一组状态，但只允许人改，不受子项自动影响；其**进度**由子项计算。

**卡住**不是状态，是计算属性 `blocked`：
1. `blocked_reason` 非空（人工）；
2. 关联会话最新一轮 `ai_turns` 处于等待：`waiting(turn)=="approval"` → “等待审批”；`=="question"` → “等待回答”；
3. 最新一轮为 failed/timed_out/interrupted → “执行失败”；为 cancelled → “已停止”。
状态为 done/closed 时不计卡住。

**进度**：goal 进度 = 子树中 task/defect 的 `done` 数 ÷（总数 − `closed` 数）；无子项为 0%。子项有 estimate 时按 estimate 加权（全部为 0 时按个数）。
**逾期**：`due_date < 工作区今天` 且状态不在 done/closed。

## 5. 交给 Agent 执行
以下均为 Claude 的取值（用户授权“you call”），经构建者评审后定稿。

- **会话形态：群聊**。私聊只有创建人可见，其他人无法查看、审批或回答 Agent 提问，与“人看、Agent 做”相悖。执行时建群聊会话：成员=点击人 + 工作项创建人（去重），Agent=指派的 Agent，标题 `#编号 标题`。详情里提供“加入会话”，任何有 `collaboration.update` 与 `conversations.read` 的成员可加入成为群成员，然后即可查看、审批、回答。群聊消息通过 `groups::send_message` 的 `agents` 参数显式点名该 Agent。
- **权限**：执行需 `collaboration.update` + `conversations.create`（首次建会话）+ `conversations.run`（发消息）；Agent 须对点击人可用（沿用会话创建校验）。
- **步骤与失败处理**（会话代码各自提交事务，无法合并为一个事务，按以下顺序保证可重试）：
  1. `conversation_id` 为 0 或该会话已删除/归档时：建群聊会话（提交）→ 立即写回 `conversation_id`（提交），记事件 agent_started；
  2. 发送消息：首次为任务模板（三语，按点击人语言；含编号、标题、描述、截止日期、“完成后请总结改动与验证结果”），之后为“继续处理 #编号”加可选附言；
  3. 发送成功后：状态 todo/review → in_progress（review 被重新执行视为返工）；
  4. 第 2 步失败：工作项保留 `conversation_id`、状态不变，接口返回错误原文；再次点击复用同一会话（幂等）。Agent 正忙（`conversations.busy`）返回 409 并提示“Agent 正在处理，可进入会话查看”，不排队。
- **改派**：assignee 变更（换 Agent、改为人或清空）时清空 `conversation_id`，旧会话 id 写入 assigned 事件以便追溯；旧会话之后的结束回调因 id 不再匹配而忽略，卡住计算只看当前 `conversation_id`。
- **回写**：在 `conversations::run::finish` 末尾调用 `collaboration::on_turn_finished(conversation_id, state)`（失败只记日志，不影响会话结束）：
  - completed 且工作项为 in_progress → review，事件 agent_finished；
  - failed/timed_out/interrupted → 状态不变，卡住显示“执行失败”；
  - cancelled（人手动停止）→ 状态不变，卡住显示“已停止”；
  - 不自动置 done，验收必须是人。
- 会话被删除时详情显示“会话已删除”，再次执行会新建会话。
- 因此 §10“逻辑冲突”修正为：会话侧新增 `run::finish` 一处回调与一个供协作模块调用的 `pub(crate)` 建会话/发消息包装，其余不变。

## 6. 工作量
负载格子按“人/Agent × 日”，范围随筛选（本周/本月）。
- 人：每个未完成（非 done/closed）任务/缺陷的 `estimate_minutes`，平均摊到 `start_date..due_date` 的工作日（周一至周五）；只有 due 时全部算在 due 当天；都没有则不计入格子，单列“未排期 N 项”。
- Agent：关联会话中当天结束的 `ai_turns` 的 `updated_at − created_at` 之和（实际执行时长，按工作区时区归日）。
- 颜色阈值：人 >8h/日为过载（红），4–8h 正常，<4h 浅；Agent 只显示时长不判过载。（Claude 的取值，可改）

## 7. 页面
菜单：`协作`（nav group key `collaboration`），子项：总览（默认）、看板、日历、列表；同一资源 `work-items`，以 `?view=` 切换，筛选（目标、负责人、类型、优先级、时间范围 本周/本月/自定义）存 URL。

**总览**（Desktop ≥1200）：
```
[完成 62%][进行中 14][卡住 3][逾期 2][本周到期 9]   ← 点击即筛选列表
时间轴：行=目标(可折叠)→其下任务/缺陷；条=start..due，颜色=状态，卡住条带红边+原因提示；今天竖线
负载：行=人/Agent，列=日；格子显示小时数
```
- 无日期的项在时间轴底部“未排期”分组列出。
- 时间轴自绘（CSS grid），不引入甘特库；超过 200 行时按目标折叠并提示用筛选缩小。
- Pad（768–1199）：关键数字两行；时间轴容器内横向滚动，左侧标题列固定；负载同样容器内滚动。
- Phone（<768）：关键数字 2×3 网格；时间轴改为“目标卡片列表”（进度条、到期、卡住数），点开看子项列表；负载改为“本周每人合计小时”列表。

**看板**：列=五个状态；卡片显示编号、类型图标、标题、负责人头像、到期（逾期红）、卡住标记。拖拽换列即状态流转（非法目标列置灰）；列内拖动调整 rank。HTML5 原生拖拽，不加依赖。Phone：顶部状态切换标签，一次一列；卡片菜单“移动到…”替代拖拽。

**日历**：月视图，按 due_date 落格，格内最多 3 条 + “+N”；Phone 改为按日分组的列表。

**列表**：沿用资源列表框架（搜索、筛选、分页、行菜单）。

**详情/编辑**：抽屉（Phone 全屏）。字段按 kind 显示；底部“操作记录”。

所有日期显示用 `src/shared/timezone.tsx`。刷新：总览/看板/日历 `useAutoRefresh` 30 秒；详情中有 Agent 执行时 5 秒。

## 8. 接口
`/api/workspaces/{ws}/work-items`：GET（列表，支持筛选与分页）、POST；`/{id}`：GET、PATCH、DELETE（逻辑删除）；`/{id}/transition` POST `{to}`；`/{id}/rank` POST `{before_id?, after_id?}`；`/{id}/execute` POST；`/{id}/events` GET；`/work-items-overview` GET `?from&to&goal&assignee` → `{stats, timeline, workload, unscheduled}`。

## 9. 权限
新增 `collaboration.read/create/update/delete`，加入 `prepare_permissions` 前缀列表；内置角色：owner/admin 全部；developer、operator 全部；viewer 只读。Agent 回写以 system 身份，不走权限。Bearer API Token（A 批）可调用这些接口。

## 10. 评审维度
| 维度 | 内容 |
|---|---|
| 事实来源 | 本文与用户 2026-12-07 对话；会话/审批状态来自 `conversations/runs.rs` `waiting()` 与 `run::finish` |
| 本期范围/不做 | §2 |
| 灰度策略 | 无；随版本发布，菜单受 `collaboration.read` 控制 |
| 流程闭环 | §4 流转表；非法 409 |
| 异常覆盖 | 空态（无工作项：引导新建目标/任务）；加载骨架；接口错误提示+重试；超长标题截断显示全称悬浮；>200 行折叠提示；Agent 已停用/会话已删除提示 |
| 操作记录 | `work_item_events`，详情内可查 |
| 删除保留 | 逻辑删除；有未删除子项的目标拒绝删除（409，提示数量）；删除后 number 不复用；不提供物理删除 |
| 权限规则 | §9；按工作区隔离，所有查询带 workspace_id |
| 计算逻辑 | 进度、逾期、负载见 §4、§6；无金额 |
| 模式差异 | 列表/新增/编辑/查看沿用资源框架；看板/日历/总览为查看+快捷流转 |
| 字段联动 | kind 决定 severity 必填、estimate/assignee 可选范围；切换 kind 时清空不适用字段；parent 只列可选目标 |
| 状态操作 | 流转按钮只显示合法目标；“交给 Agent 执行”仅 assignee_kind=agent 且状态非 done/closed 可用；失败 toast 显示后端信息 |
| 校验规则 | §3.1 约束列 |
| 数据模型 | §3 |
| 时间审计 | 每个 xx_at 配 xx_by BIGINT NOT NULL DEFAULT 0 |
| 索引设计 | §3.1、§3.2 |
| SQL 示例 | 由迁移代码生成，计划中给出 DDL |
| 文案完整 | 全部 i18n，zh-CN/en-US/ms-MY；ms-MY 无源翻译标“待补”并由维护者确认 |
| 配置来源 | 状态/优先级/严重度为硬编码枚举；负载阈值硬编码 |
| 状态覆盖 | 未知状态值读取时按 todo 显示并记日志 |
| 影响核心流程 | `run::finish` 增加一次回调（失败不影响会话结束，只记日志） |
| 影响历史数据 | 否；仅新增两张表（up 建表，down 删表） |
| 依赖三方 | 否 |
| 版本兼容 | 兼容升级 |
| 逻辑冲突 | 会话侧新增 `run::finish` 回调与建会话/发消息包装（§5）；其余不变 |
| 可测试性 | 服务端：流转表、进度/逾期/负载计算、卡住识别、执行回写、权限与隔离、number 并发；前端：四视图三尺寸截图与核心操作 |
| 验收追踪 | 无 Figma，标“暂缺”；以三尺寸真实浏览器截图为准 |
| 响应式交付 | §7 Desktop/Pad/Phone |
| 模糊描述 | 无 |

## 11. 方案选择
- ① 一张总览页 + 同页切换视图（**选用**）：满足“一眼看出”。
- ② 每种视图独立页面：需跳页拼全局，违背目标。
- ③ 卡片式驾驶舱：只见统计，看不出时间上的依赖与拖延。
卡住用计算属性而非状态：Agent 等待是瞬时的，写成状态会和人工流转互相覆盖。

## 12. 留给实现者
模块文件组织、rank 算法细节、甘特像素比例、颜色 token 取值（沿用现有设计变量）、首条消息模板措辞。
