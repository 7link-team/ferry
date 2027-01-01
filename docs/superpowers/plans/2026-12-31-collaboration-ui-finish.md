# Collaboration UI finish Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 完成工作项报表、自动化、Agent 撰写及 OKR 团队入口整改，并在现有 4297 预览验收。

**Architecture:** 共用一个仅负责呈现的代写浮层；自动化独立装载规则与执行记录；OKR 团队管理移动到现有工作区导航分组并复用操作组件及权限。

**Tech Stack:** React、TypeScript、Radix、Tailwind、Vitest、Playwright、现有 Rust 嵌入式 preview。

**Spec:** `docs/superpowers/specs/2026-12-31-collaboration-ui-finish-design.md`

## Global Constraints

- 只在 main 执行；按变更隔离验证。提交／推送／发版遵循已有版本任务门禁，UI 验收不是发布授权。
- 沿用所有 API、统计口径、角色、草稿启用和成员可见性；无新的数据迁移、依赖及真实 Agent 派发。
- 修改后的客户端必须嵌入 Server 后再刷新 4297，保持 `.tmp/v030-copied-preview.7KPOAD`。原测试库只保留既有快照，不重新覆盖副本。
- 通过 zh-CN/en-US/ms-MY，保留其他已支持翻译；图标按钮有可访问名称，触屏命中至少 44px；验证 1440/900/390/320px。

## Review Focus

1. 打开浮层、Esc、重开以及点击其他表单按钮不能误派单或清空输入（任务 1、2）。
2. 日志错误不阻塞首次规则列表；迅速换规则时旧响应不能覆盖当前详情（任务 2）。
3. 日期切换、零样本、统计值和迭代事项打开行为不能因重排改变（任务 3）。
4. 迁移团队管理入口不能附加 `settings.update` 或绕开 `okr.manage`，两个权限分开验证（任务 4）。
5. 已构建不代表线上本机可用；旧 Web JS 或初始化过的空库均判验收失败（任务 5）。

### Task 1: Shared Agent writing popover

**Files:** 新增 `src/features/collaboration/AgentWritingPopover.tsx` 及同名 `.test.tsx`；修改 `ReleaseNotes.tsx`、`RequirementTests.tsx`、`Assist.tsx` 及相邻测试、`src/shared/i18n/locales/collaboration.json`。

**Interface:** `AgentWritingPopover({ label, children }: { label: string; children: ReactNode })`；调用侧原封保留执行、选择、权限、输入和错误状态。Assist 的 `HandToAgent` 以原 label 作浮层名称，将触发器置于各来源区标题右上角。

- [ ] 写测试：初始找不到选择控件，打开后选 Agent、Esc 后原内容不变，打开和关闭次数不增加 POST，显式提交仅有一个 POST。修改 ReleaseNotes 测试先打开触发器再断言选择器。
- [ ] 运行 `npm test -- src/features/collaboration/ReleaseNotes.test.tsx src/features/collaboration/Assist.test.tsx`，确认新增断言因内联控件失败。
- [ ] 参考 `src/shared/forms/FieldHelp.tsx` 的 Radix Portal，增加有名称和焦点恢复的按钮及按视口碰撞定位的浮层；无权限时不渲染按钮。移除各区域内联选择行，不改接口。
- [ ] 定向测试转绿，并覆盖无 Agent、请求处理中与失败后恢复。

### Task 2: Automation list, rule details and draft entry

**Files:** `AutomationView.tsx`、`AutomationView.test.tsx`、协作翻译；复用 `automation-api.ts` 和 `AgentWritingPopover`。

**Interface:** 继续使用 `automationApi.list`、`runs(workspace, ruleId)` 和既有写接口。使用 `useQueryValue("rule", "")`，例 `?view=automation&rule=42`；没有规则参数显示规则列表。

- [ ] 加测试：初始列表显示规则 `42`；`runs` 返回 500 时仍看得到规则，单独展示日志错误。点击规则后 `rule=42` 且调用 `work-item-rule-runs?rule_id=42`，可返回；快速切换隔离过期响应。没有写权限时可打开详情但无启停或编辑按钮。
- [ ] 运行 `npm test -- src/features/collaboration/AutomationView.test.tsx`，确认缺详情／日志耦合失败。
- [ ] 将新建移至工具栏；自然语言起草改由工具栏打开悬浮输入面板，打开不挤动列表。魔法棒在规则描述标题旁；只在显式发送时发起提案；保留切换启用确认语义。独立错误、加载、空态、重试；处理无效／已删除 ID，不回显上一条记录。复用当前规则编辑器及删除确认。
- [ ] 同命令转绿，并保留原有编辑、草稿和日志回归。

### Task 3: Reports reading order

**Files:** `ReportsView.tsx`、`ReportsView.test.tsx`、协作翻译；复用 `Assist.Standup` 和 `AgentWritingPopover`。

- [ ] 加断言：关键数字在摘要与趋势前；趋势后才是迭代明细和站会；首次渲染不显示解读 Agent 选择器；打开浮层后原解读任务附带同一日期及数字。覆盖自定义日期、零数据及选中迭代的事项打开。
- [ ] `npm test -- src/features/collaboration/ReportsView.test.tsx`，确认布局与浮层期望先红。
- [ ] 设置概览、趋势、迭代、工具区的独立语义标题与间距；移动摘要与主要数字的层次，不更改 SVG 数据计算。两列仅在空间足够时成立；小屏顺序保持一致。解读表单归入概览标题右侧浮层。
- [ ] 同命令转绿，原有指标、筛选和下钻结果保持不变。

### Task 4: Move OKR teams out of the objective page

**Files:** `src/features/collaboration/goals/{GoalsPage,OkrTeamsSettings}.tsx`；`src/app/{App,nav,router}.ts[x]`、`src/app/{App,router}.test.ts[x]`；`e2e/collaboration/{test-collaboration-goals,probe-goal-teams}.mjs` 检查并更新旧导览。

**Interface:** 在工作区管理分组注册资源 `okr-teams`、权限 `okr.manage`；`OkrTeamsSettings({ workspace, me }: { workspace: string; me: string })` 只在 shell 通过权限后挂载。使用现有团队及成员 API；旧 `goals_view=teams` 按有效权限走新入口或普通列表。

- [ ] 添加 app 路由/权限测试：manage 非 settings.update 的角色可以打开团队管理；仅 read/write 角色不能读取管理入口或发送团队相关写请求；OKR 列表和对齐树仍可手动新建。
- [ ] `npm test -- src/app/App.test.tsx src/app/router.test.ts`，确认旧代码缺移动后的入口。
- [ ] 提取原 `TeamsView` 和加载逻辑到管理页并整理列表、表单及错误状态。OKR 不渲染旧团队 Tab；团队选择仍读已有数据。处理旧地址，不追加历史跳转环；新增文案走 i18n。
- [ ] 同命令转绿；检查改造后的 OKR 浏览器用例能修改成员并继续创建团队目标。

### Task 5: Verify and refresh the local preview

**Files:** 新增 `e2e/collaboration/test-collaboration-ui-finish.mjs`；更新 repo `MEMORY.md` 的现有事项，不新建进度清单。

- [ ] 复用 `e2e/lib/env.mjs` 与 `test-collaboration-ui.mjs` 的走真实路由、模拟 API 的方式；按四个宽度验证无横向滚动、规则深链和日志失败、魔法棒键盘开关、报表空态及 OKR 角色入口，保存截图。执行手动目标新建测试仅用隔离数据。
- [ ] 在 main 执行 `npm test`、`npm run build`、`node e2e/collaboration/test-collaboration-ui-finish.mjs` 和 `git diff --check`。只在新 Server 产物准备就绪后停止旧预览，避免 Windows 运行时 EXE 文件锁；启动新二进制时用同一数据库副本与既有 flag。
- [ ] 浏览器／HTTP 核对 `4297` 实际 hash、保留原账号、规则旧链接与新深链、Web 不出现客户端更新、会话无顶部栏。无法使用真实登录态时明确记录，不能用 HTTP 200 代替登录态验收。记录通过项、失败项及剩余发布门禁。
