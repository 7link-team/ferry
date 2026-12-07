# 协作模块一期 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 新增“协作”顶栏（会话与应用之间）：目标/任务/缺陷工作项，总览（关键数字+甘特+负载）、看板、日历、列表四视图，任务可交给 Agent 在群聊会话中执行并自动回写状态。

**Architecture:** 服务端新模块 `crates/server/src/collaboration/`（`model.rs` 纯计算、`api.rs` 接口、`agent.rs` 执行与回写、`migration.rs` 迁移）；会话侧只增加 `pub(crate)` 建群聊/发消息包装与 `run::finish` 回调。前端新 feature `src/features/collaboration/`，在 `App.tsx` 为资源 `work-items` 挂自定义页面，四视图用 `?view=` 切换。

**Tech Stack:** Rust (axum, sea-orm)，React + Tailwind + Vitest，Playwright/Chromium 截图验收。无新依赖。

**Spec:** `docs/superpowers/specs/2026-12-07-collaboration-design.md`

## Global Constraints
- 无新增第三方依赖（甘特、看板拖拽、日历均自绘；拖拽用 HTML5 原生）。
- 迁移三库兼容、可重复执行；每个 `xx_at` 配 `xx_by BIGINT NOT NULL DEFAULT 0`；时间毫秒 i64；日期字段 `YYYY-MM-DD` 字符串，按工作区时区。
- 新增迁移后按 A 批约定更新 `crates/server/migration.lock`（`FERRY_UPDATE_MIGRATION_LOCK=1`）。本计划在 A 批合入 main 之后执行。
- 文案 zh-CN/en-US/ms-MY 齐全；1366/900/390 px 无整页横向滚动，核心操作可达。
- 所有查询带 `workspace_id`；工作项逻辑删除后对所有接口不可见。
- 状态枚举 `todo/in_progress/review/done/closed`；优先级 `urgent/high/medium/low`；严重度 `critical/major/minor`；负载阈值 >480 分钟/日过载、240–480 正常。

## Review Focus
1. **跨工作区**：用工作区 A 的工作项 id 调用工作区 B 的任一接口 → 404（Task 3 测试）。
2. **并发编号**：同一工作区并发创建 20 个工作项 → number 1..20 无重复无缺失（Task 3 测试）。
3. **改派后旧会话回调**：Agent 执行中改派给人，随后旧会话 turn completed → 工作项状态不变（Task 6 测试）。
4. **成环/层级**：把目标 A 的父设为其后代、或第 4 层目标 → 400（Task 3 测试）。
5. **时区边界**：工作区时区 Asia/Kuala_Lumpur、UTC 时间 16:30 时，due_date=当地“今天”不算逾期、昨天算逾期（Task 2 测试）。

---

### Task 1: 表、实体与权限

**Files:**
- Create: `crates/server/src/collaboration/mod.rs`、`crates/server/src/collaboration/migration.rs`
- Modify: `crates/server/src/main.rs`（`mod collaboration;`）、`crates/server/src/migration.rs`（列表末尾加 `Box::new(crate::collaboration::migration::Migration)`）、`crates/server/src/entities.rs`（`work_items`、`work_item_events`）、`crates/server/src/accounts/workspace.rs`（`PERMISSIONS` 加 `collaboration.read/create/update/delete`，`builtin_permissions` 中 developer、operator 加全部四项、viewer 自动得 read；`prepare_permissions` 前缀列表加 `"collaboration."`）、i18n 权限分组/动作文案、`crates/server/migration.lock`

**Interfaces:**
- Produces: 表结构严格按设计 §3.1/§3.2（列名、类型、默认值、索引名 `work_items_number`(唯一)、`work_items_status`、`work_items_parent`、`work_items_assignee`、`work_items_conversation`、`work_item_events_item`）。

- [ ] **Step 1:** 测试 `collaboration_permissions_seeded`：新建工作区后 developer 角色含 `collaboration.update`；viewer 只有 `collaboration.read`；已有工作区经 `prepare_permissions` 后内置 developer 角色获得四项。
- [ ] **Step 2:** 运行确认失败；实现迁移、实体、权限。
- [ ] **Step 3:** 现有三库迁移测试 + 新测试通过；更新迁移锁。
- [ ] **Step 4:** Commit `feat(collaboration): work item tables and permissions`.

### Task 2: 纯计算规则

**Files:**
- Create: `crates/server/src/collaboration/model.rs`（含 `#[cfg(test)] mod tests`）

**Interfaces:**
- Produces:
  - `enum Status { Todo, InProgress, Review, Done, Closed }`，`fn parse(&str)->Status`（未知值→Todo）、`fn as_str`。
  - `fn can_transition(from: Status, to: Status) -> bool`（设计 §4 表）。
  - `enum Blocked { Manual(String), Approval, Question, Failed, Stopped }`；`fn blocked(status: Status, manual: &str, latest_turn: Option<TurnView>) -> Option<Blocked>`，`struct TurnView { state: String, waiting: Option<&'static str> }`（`waiting` 为 `runs::waiting()` 的结果）。
  - `fn progress(children: &[(Status, i32 /*estimate*/)]) -> u8`（0–100，规则见 §4）。
  - `fn overdue(status: Status, due: &str, today: &str) -> bool`。
  - `fn workdays(start: &str, due: &str) -> Vec<String>`（周一至周五，含首尾；只有 due 时返回 `[due]`）。
  - `fn spread(estimate_minutes: i32, start: &str, due: &str) -> Vec<(String, i32)>`（整数分摊，余数加到最后一天）。
- [ ] **Step 1:** 测试：流转表全部 25 组合；blocked 各分支（done/closed 时恒 None；cancelled→Stopped）；progress（无子项 0、全 closed 0、混合按 estimate 加权、estimate 全 0 按个数）；overdue 含 Review Focus 5 的时区用例（`today` 由调用方按工作区时区算，测试中给出算 today 的辅助 `fn today_in(tz: &str, now_ms: i64) -> String` 一并覆盖）；spread（跨周末、余数）。
- [ ] **Step 2:** 失败 → 实现 → 通过。
- [ ] **Step 3:** Commit `feat(collaboration): status, progress, blocking and workload rules`.

### Task 3: 工作项 CRUD 与操作记录

**Files:**
- Create: `crates/server/src/collaboration/api.rs`、`crates/server/src/collaboration/tests.rs`
- Modify: `crates/server/src/main.rs`（`workspace_api` 合并 `collaboration::routes()`）、i18n 错误文案

**Interfaces:**
- Produces（全部在 `/api/workspaces/{ws}` 下）：
  - `GET /work-items?kind&status&assignee_kind&assignee_id&parent_id&q&page&page_size` → `{items:[Item], total}`；`Item` = 表字段（id/父 id 为字符串）+ `blocked: Option<{kind, reason}>` + `progress`（仅 goal）+ `overdue: bool` + `assignee: {kind,id,name,avatar}`。
  - `POST /work-items` → `Item`；`GET/PATCH/DELETE /work-items/{id}`；`GET /work-items/{id}/events`。
  - number 分配：事务内 `max(number)+1`，唯一冲突重试 3 次，仍失败 409。
  - 校验按设计 §3.1；kind 变化时清空不适用字段；目标删除时有未删除子项 → 409 `collaboration.goal_has_children`（附数量）。
  - 每次写入记 `work_item_events`（detail 为变更前后 JSON）。
  - 改派时清空 `conversation_id`，并把旧值写进 assigned 事件。
- [ ] **Step 1:** 测试：创建/读取/更新/删除；权限（viewer 写 403）；Review Focus 1、2、4；defect 缺 severity 400、task 带 severity 400；改派清空会话并有事件。
- [ ] **Step 2:** 失败 → 实现 → 通过。
- [ ] **Step 3:** Commit `feat(collaboration): work item API with history`.

### Task 4: 流转与排序

**Files:**
- Modify: `crates/server/src/collaboration/api.rs`、`tests.rs`

**Interfaces:**
- `POST /work-items/{id}/transition {to}` → `Item`；非法 409 `collaboration.transition_invalid`；进入 done/closed 写 `closed_at/by`，重开时清零。
- `POST /work-items/{id}/rank {before_id?, after_id?}` → `Item`；rank 为 base62 字符串，取两邻居中点，无空间时对该列重排。
- [ ] **Step 1:** 测试：合法/非法流转；closed_at 写入与清零；rank 连续插入 50 次同一位置后顺序正确。
- [ ] **Step 2:** 失败 → 实现 → 通过。
- [ ] **Step 3:** Commit `feat(collaboration): transitions and board ordering`.

### Task 5: 总览接口

**Files:**
- Create: `crates/server/src/collaboration/overview.rs`
- Modify: `tests.rs`

**Interfaces:**
- `GET /work-items-overview?from&to&goal&assignee_kind&assignee_id` → `{stats:{done_percent, in_progress, blocked, overdue, due_this_week}, timeline:[{goal: Item, items:[Item]}], unscheduled:[Item], workload:[{assignee, days:[{date, minutes}], unscheduled_count}]}`。
- 人员负载用 `model::spread`；Agent 负载 = 关联会话中 `ai_turns` 在 [from,to] 内结束（终态）的 `updated_at-created_at` 按工作区时区归日求和。
- 卡住需要最新 turn：一次查询取所有相关 `conversation_id` 的最新 `ai_turns`（按 created_at），不得逐项查询。
- [ ] **Step 1:** 测试：构造 2 个目标、6 个子项（含逾期、卡住、未排期、Agent 已完成 turn），断言 stats 与 workload 精确数值。
- [ ] **Step 2:** 失败 → 实现 → 通过。
- [ ] **Step 3:** Commit `feat(collaboration): overview statistics, timeline and workload`.

### Task 6: 交给 Agent 执行与回写

**Files:**
- Create: `crates/server/src/collaboration/agent.rs`
- Modify: `crates/server/src/conversations.rs`（新增 `pub(crate) async fn create_group_for(s, scope: &Scope, title: String, agent_id: Id, member_ids: Vec<Id>) -> Result<Id>`，内部复用 `create_conversation`）、`crates/server/src/conversations/groups.rs`（新增 `pub(crate) async fn post_to_agent(s, scope: &Scope, conversation_id: Id, agent_id: Id, prompt: String, client_id: String) -> Result<()>`，复用 `send_message` 主体）、`crates/server/src/conversations/run.rs`（`finish` 末尾调用 `crate::collaboration::agent::on_turn_finished(&s, conversation_id, &state).await`，错误只 `tracing::warn!`）
- Modify: i18n（首条消息模板三语、错误文案）、`tests.rs`

**Interfaces:**
- `POST /work-items/{id}/execute {note?: String(≤2000)}` → `Item`：步骤、权限、幂等与失败处理严格按设计 §5。`client_id` 用 `"wi-{id}-{events 数}"` 保证重复点击不重复发。
- `POST /work-items/{id}/join` → 204：把当前用户加入关联群聊（需 `collaboration.update` + `conversations.read`）。
- `pub(crate) async fn on_turn_finished(s: &AppState, conversation_id: Id, state: &str) -> Result<()>`。
- [ ] **Step 1:** 测试（用现有会话测试的假 Runner/turn 夹具，搜索 `conversations/tests.rs` 中把 turn 置为 completed 的辅助函数）：首次执行建群聊、成员含点击人与创建人、写回 conversation_id、状态 in_progress；turn completed→review；failed→状态不变且 blocked=Failed；cancelled→Stopped；review 中再执行→in_progress 且复用会话；Agent 忙→409；Review Focus 3；发送失败时 conversation_id 保留、状态不变、再次执行复用会话；非成员调用 join 后可读会话。
- [ ] **Step 2:** 失败 → 实现 → 通过；`cargo test -p ferry-server conversations` 全绿（回归）。
- [ ] **Step 3:** Commit `feat(collaboration): hand work items to agents and reflect their state`.

### Task 7: 前端骨架、列表与详情

**Files:**
- Create: `src/features/collaboration/{api.ts, types.ts, CollaborationPage.tsx, WorkItemList.tsx, WorkItemDrawer.tsx, WorkItemForm.tsx, StatusBadge.tsx, AssigneePicker.tsx}` 及 `*.test.tsx`
- Modify: `src/app/nav.ts`（在 `conversations` 组之后插入 `{key:"collaboration", items:[overview, board, calendar, list]}`，四项 resource 均为 `work-items`，`params:{view}`，permission `collaboration.read`）、`src/app/App.tsx`（`work-items` → `<CollaborationPage/>`）、`src/app/MobileNavigation.tsx`（若菜单顺序需显式声明）、i18n 三语

**Interfaces:**
- `CollaborationPage` 读 `view`（overview|board|calendar|list，默认 overview）与筛选 URL 参数（目标、负责人、类型、优先级、时间范围 本周/本月/自定义），渲染顶部视图切换 + 筛选条 + 对应视图；总览/看板/日历用 `useAutoRefresh(30, …)`。空态引导“新建目标/任务”。
- `WorkItemDrawer`：Desktop/Pad 右侧抽屉，Phone 全屏；字段随 kind 显隐；流转按钮只显示合法目标；Agent 指派时显示“交给 Agent 执行/继续执行”“加入会话”“打开会话”；底部操作记录；执行中 5 秒刷新。
- [ ] **Step 1:** Vitest：菜单顺序为 …会话、协作、应用…；kind 切换清空 severity；非法流转按钮不出现；执行按钮在 assignee 非 Agent 时不出现；409 忙碌提示文案。
- [ ] **Step 2:** 实现 → 测试与 typecheck 通过。
- [ ] **Step 3:** Commit `feat(web): collaboration menu, list and work item drawer`.

### Task 8: 看板

**Files:**
- Create: `src/features/collaboration/BoardView.tsx` + test

- [ ] **Step 1:** Vitest：五列；拖到非法列时该列置灰且不发请求；合法拖动调用 transition 与 rank；Phone 下显示状态标签与“移动到…”菜单。
- [ ] **Step 2:** 实现 → 通过。
- [ ] **Step 3:** Commit `feat(web): collaboration board`.

### Task 9: 总览

**Files:**
- Create: `src/features/collaboration/{OverviewView.tsx, Timeline.tsx, Workload.tsx, StatTiles.tsx}` + tests

- [ ] **Step 1:** Vitest：关键数字点击后跳列表并带对应筛选；时间轴今天线位置；卡住条有原因提示；>200 行时折叠提示；Phone 宽度下渲染目标卡片列表与本周合计负载而非时间轴网格。
- [ ] **Step 2:** 实现（时间轴 CSS grid，左列固定、容器内横向滚动）→ 通过。
- [ ] **Step 3:** Commit `feat(web): collaboration overview`.

### Task 10: 日历

**Files:**
- Create: `src/features/collaboration/CalendarView.tsx` + test

- [ ] **Step 1:** Vitest：按 due_date 落格（工作区时区）；单格超过 3 条显示 “+N”；Phone 为按日分组列表。
- [ ] **Step 2:** 实现 → 通过。
- [ ] **Step 3:** Commit `feat(web): collaboration calendar`.

### Task 11: 全量验证与验收证据

- [ ] `cargo fmt --check`、`cargo test --workspace --locked`；MySQL/PostgreSQL 跑迁移与 collaboration 测试。
- [ ] `npm test`、`npm run typecheck`、`npm run build`。
- [ ] 真实服务端 + 真实 Runner + Chromium：建目标与任务 → 指派 Agent → 执行 → 观察进行中/等待审批显示卡住 → 审批 → 完成后进入待验收 → 人工完成；四视图在 1366/900/390 px 截图。证据 `%LOCALAPPDATA%/ferry-verification/t38/`。
- [ ] 更新 MEMORY.md T38。
