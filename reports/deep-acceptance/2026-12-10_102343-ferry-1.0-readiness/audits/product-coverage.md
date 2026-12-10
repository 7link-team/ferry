# 专项审计：产品核心旅程、E2E/测试覆盖、i18n 与响应式契约

- 对象：Ferry 本地 `main` @ `bac20096`（较已发布基线 `v0.17.1-alpha` = `93c8f5c9` 新增 33 个提交）
- 问题：能否去掉 alpha 发布 1.0.0
- 时间：2026-12-10（+08:00）；方式：只读静态审阅 + 本轮脚本（未构建、未启动服务、未改 git 状态）
- 依据：`.claude/skills/deep-acceptance-test/references/{design-e2e,test-design,risk-patterns,ferry-profile,reporting}.md`；`AGENTS.md` 顶部设计评审门槛与「全端响应式交付契约」（L3–L66）、§12
- 本轮产物：`scripts/i18n_audit.py`、`scripts/zh_tw_simplified.py`、`scripts/i18n_used_keys.py`；输出 `evidence/i18n-audit.txt|json`、`evidence/i18n-zh-tw-simplified.txt`、`evidence/i18n-used-keys.txt`

## 0. 关键前提

1. **候选提交没有任何 CI 运行**：`origin/main` = `93c8f5c9`，`git rev-list --count origin/main..bac20096` = 33。下文“CI 覆盖”指脚本已登记在 `.github/workflows/build.yml`，**不代表在 bac20096 上跑过并通过**。按 `ferry-profile.md`「只给主干 CI 全绿的提交打标签」，当前所有 CI 层证据对候选均为 `NOT_RUN`。
2. `33` 个新提交 **未修改 `scripts/` 与 `.github/`**（`git diff --stat 93c8f5c9..bac20096 -- scripts .github` 为空）：新增模块没有新增任何浏览器 E2E 或 API 场景脚本。
3. 本地已有门禁证据（`evidence/gates-summary.txt`）：vitest `3 failed | 1251 passed | 1 skipped`，3 个失败为 Windows PowerShell 解析/超时类（`RunnerConnection.test.tsx`、`resource-i18n.test.tsx`），非本专项范围，交由门禁审计定性。

## 1. 模块地图（来源 `src/app/nav.ts`）

菜单 7 组、72 个条目（19 个 hidden 子页，53 个可见入口），另有平台管理 `/platform/*`（`src/app/Platform*.tsx`）与登录/初始化/账户页。

| 组 | 条目（hidden 子页以 › 标注） | 资源 |
| --- | --- | --- |
| 仪表盘 | overview | dashboard |
| 会话 | conversations | conversations |
| 协作 (nav.ts:51) | overview, board, calendar, **reports**（新）, roadmap（**缩放/平移**新）› milestones › iterations, goals, requirements, tasks, defects, knowledge, files, **testing**（新）, **automation**（新）, **customize**（新：自定义字段/状态流） | work-items?view= |
| 应用/部署 | apps › revisions › config-templates, app-templates, marketplace, marketplace-sources, credentials, variables, health-checks（**证书监控**新）› health-observations, alerts, alert-events, cron-jobs › cron-runs | 多资源 |
| 工作流 | workflows › workflow-groups › workflow-templates, pipelines › pipeline-groups › pipeline-environments › environment-variables › pipeline-templates, credentials › integration-credentials, artifacts, runs, variables, cron-jobs › cron-runs | 多资源 |
| 代码仓库 | repositories, repository-events, code-insights, credentials | 多资源 |
| 运维 | workspace-settings；通知 email/sms/platforms › templates › deliveries；ai-agents、members、roles；ai-models；hosts › holes › host-groups、credentials、tags、cron-jobs › cron-runs；variables、settings、dictionaries、activity | 多资源 |

新功能中没有独立菜单的：工时（工作项抽屉 `WorkItemTime.tsx`）、保存视图/自然语言过滤（`SavedViews.tsx`）、发布说明（`ReleaseNotes.tsx`）、AI 拆解/分诊/站会（`Assist.tsx`）、Jira/PingCode 导入（`ImportDialog.tsx`）。

## 2. 验收清单草案（AC）与覆盖映射

覆盖口径：
- **CI-E2E**：在 CI 中登记、真实服务端 + 浏览器（或真实 API 场景脚本）；
- **CI-E2E(mock)**：CI 中浏览器但 API 被 `page.route` 替身；
- **UNIT**：仅 Rust 单测 / vitest（jsdom），无浏览器、无真实多后端；
- **LOCAL**：脚本存在但未登记 CI；**NONE**：无测试。
- 必验 = 1.0 发布必须有当前候选上的通过证据。

| AC | 旅程（入口 → 交接 → 终态） | 必验 | 现有测试 | 覆盖 |
| --- | --- | --- | --- | --- |
| AC-01 | 首次初始化 → 管理员 → 建工作区 → 登录/守卫/登出 | 是 | test-quickstart.sh、test-platform-auth-ui、test-login-guard-ui、test-workspace-admin(-ui) | CI-E2E |
| AC-02 | 账户安全：TOTP 绑定、登录会话撤销、偏好 | 是 | test-account-otp.mjs、test-login-sessions.mjs（LOCAL）；test-account-preferences（CI） | 部分 LOCAL |
| AC-03 | 成员/角色/权限与工作区隔离（拒绝后状态） | 是 | test-workspace-admin.py×3 后端、-ui（CI）；test-resource-policy.mjs（LOCAL）；各模块 Rust 权限用例 | CI-E2E（部分） |
| AC-04 | 仪表盘加载与跳转 | 否 | list-fill 遍历、test-locale-ui | CI（弱） |
| AC-05 | 会话：新建 → 指派 Agent → 发送 → 回复/挂起/转发 | 是 | test-new-conversation-ui（CI）；test-conversations/chat/conversation-pending/relay/work（LOCAL） | CI 部分，主要 LOCAL |
| AC-06 | 工作项：新建需求/任务/缺陷 → 编辑 → 流转 → 筛选 | 是 | test-work-items-ui（CI，真实服务端，1366/900/390） | CI-E2E |
| AC-07 | 看板拖拽、日历、总览「我的待办」 | 是 | test-work-items-ui、test-knowledge-ui（CI） | CI-E2E |
| AC-08 | 路线图：里程碑/迭代规划、依赖冲突；**缩放/平移（新）** | 是 | test-planning-ui（CI，1280/390）；缩放仅 Planning.test.tsx（8 例） | CI-E2E；缩放 UNIT |
| AC-09 | 知识库富文本、文件上传/下载/回收 | 是 | test-knowledge-ui（CI） | CI-E2E |
| AC-10 | 工作项交给 Agent 执行/加入 | 是 | test-collaboration-ui（CI，**API 全替身**）；Rust agent 测试 | CI-E2E(mock) |
| AC-11 | **工时**：记录/修改/删除 → 汇总 → Agent 自记 | 否（建议） | worklog.rs 2 例；WorkItemDrawer.test.tsx | UNIT |
| AC-12 | **保存视图 + 自然语言过滤** | 否（建议） | views_tests.rs 4；SavedViews.test.tsx 4 | UNIT |
| AC-13 | **报表**：速度/流动/周期时间 → Agent 解读 | 是 | reports_tests.rs 7；ReportsView.test.tsx 3 | UNIT |
| AC-14 | **里程碑发布说明**：草拟 → 编辑 → 保存 | 否 | ReleaseNotes.test.tsx 2；release.rs 0 例（集成在 tests.rs） | UNIT |
| AC-15 | **测试管理**：用例库 → 计划 → 记录结果 → 失败建缺陷 → 需求覆盖 | 是 | testing_tests.rs 4；TestingView.test.tsx 4 | UNIT |
| AC-16 | **自动化规则**：手写/一句话生成 → 启用 → 变更触发 → 到期调度 → 运行日志；Agent 提议 | 是 | automation_tests.rs 9；AutomationView.test.tsx 2 | UNIT |
| AC-17 | **自定义字段与状态流**：按类型配置 → 非法流转被拒 → 旧工作项兼容 | 是 | schemes.rs 4 + tests.rs；Schemes.test.tsx 6 | UNIT |
| AC-18 | **导入 Jira/PingCode**：上传 → 预览/映射 → 导入 → 重复导入幂等 → 错误行 | 是 | import_tests.rs 7（UTF-8 BOM/GBK、列猜测、日期）；ImportDialog.test.tsx 2 | UNIT |
| AC-19 | **AI 辅助**：拆解、缺陷分诊、站会 | 否 | assist_tests.rs 8；Assist.test.tsx 6 | UNIT |
| AC-20 | 部署：建应用 → 部署（docker/native/stack/groups）→ 修订 → 回滚 | 是 | deployments* harness ×3 轮、test-manifest-ui ×3（CI） | CI-E2E |
| AC-21 | 应用模板/配置模板/应用市场安装与源 | 是 | test-templates(-ui)、marketplace(-ui)、blueprint-wizard-ui（CI）；marketplace-platform-ui（LOCAL） | CI-E2E |
| AC-22 | 凭据/变量（多作用域）CRUD、脱敏 | 是 | variables-ui harness、typed-values-ui、test-value-files（CI） | CI-E2E |
| AC-23 | 健康检查 HTTP/TCP → 观测 → 状态 → 告警 | 是 | test-monitoring-health.mjs（**LOCAL**）；monitoring/tests.rs 31 | UNIT + LOCAL |
| AC-24 | **证书监控**：HTTPS/TLS 证书到期、链、私有 CA、CRL/OCSP 吊销 → 告警 | 是 | monitoring/tests.rs（fixtures 链/OCSP）；前端 `src/features/monitoring` **无任何 vitest** | UNIT（仅后端） |
| AC-25 | 告警规则 → 告警事件 → 通知投递 | 是 | test-alerts.py ×3 后端、test-alerts-ui（CI） | CI-E2E |
| AC-26 | 定时任务（3 作用域）→ 运行 → 历史 | 是 | test-cron.py ×3、test-cron-ui（CI） | CI-E2E |
| AC-27 | 工作流（节点）编辑 → 运行 → 执行视图；草稿 | 是 | build-ui harness、workflow-editor-ui、workflow-execution-view（CI）；test-workflow-drafts.py 等 10 个 workflow-* （LOCAL） | CI-E2E（草稿 LOCAL） |
| AC-28 | 流水线 YAML/画布 → 运行 → 制品 → 人工审批 → 详情 | 是 | pipelines harness、actions-ui/canvas、manual-approval、pipeline-run-detail-ui（CI） | CI-E2E |
| AC-29 | 仓库连接（OAuth/令牌）→ 事件 → 批量克隆 | 是 | test-repository-auth(.py/-ui)、connection-monitor-ui（CI）；batch-clone、connection-reuse（LOCAL） | CI 部分 |
| AC-30 | 代码洞察/贡献分析 | 否 | test-code-insights.py（CI 真实）；-ui、contribution-ui（CI mock） | CI-E2E(API)+mock UI |
| AC-31 | 主机：SSH/Runner 接入 → 终端/文件 → 预览穿透 | 是 | ssh、runner harness、host-workspace(-ui)、preview-holes（CI）；host-upload（LOCAL） | CI-E2E |
| AC-32 | 通知渠道 email/SMS/平台 → 模板 → 投递记录 | 是 | test-notification-center、test-notification-sms、test-mail-template-workspace-ui（**全部 LOCAL**） | LOCAL |
| AC-33 | AI 智能体与模型配置 → 运行时 | 是 | test-ai-agents、test-models、test-agent-runtime、test-agent-platform-tools（**LOCAL**）；new-conversation-ui 间接 | LOCAL（CI 间接） |
| AC-34 | 工作区设置/系统设置/字典/标签/操作记录 | 否 | test-maintenance(.py/-ui)、platform-activity-ui（CI）；site-settings（LOCAL） | CI-E2E |
| AC-35 | 平台管理：用户/工作区/节点/监控/调度/迁移导入导出 | 是 | test-platform(.py/-ui)、transfers(.py/-ui)、database-monitor-ui、cluster（CI）；platform-file-catalog-ui（LOCAL） | CI-E2E |
| AC-36 | 从旧版升级保留数据（SQLite/MySQL/PG）、Runner 混合版本 | 是 | test-upgrade.py×3、typed-maintenance-upgrade×3、runner-upgrade（CI） | CI-E2E |
| AC-37 | 六语言：全部页面文案、切换、服务端错误本地化 | 是 | language-switcher-ui、locale-ui、execution-locale-ui、test-i18n-http.py（CI）；本轮静态审计（§4） | CI 部分；新模块无界面多语言证据 |
| AC-38 | 响应式 Desktop/Pad/Phone：无整页横滚、核心操作可达 | 是 | list-fill（1280/900，仅共享列表）；46 个 CI 脚本含手机宽度（§5） | 部分；新模块 NONE |
| AC-39 | 桌面端/移动端/自动更新 | 是 | 另由发布/桌面审计负责 | 范围外，引用 |

**覆盖计数（分母 39 个 AC；必验 32 个）**

| 口径 | 全部 AC | 必验 AC |
| --- | --- | --- |
| CI-E2E（真实服务端，含“部分”） | 23 | 20 |
| CI-E2E(mock) 为主 | 1（AC-10） | 1 |
| 仅 UNIT | 10（AC-11~19、24） | 6（AC-13、15、16、17、18、24） |
| UNIT + LOCAL / 主要 LOCAL | 4（AC-02、23、32、33 中 AC-02 部分 CI） | 4 |
| 范围外 | 1（AC-39） | 1 |
| 当前候选 bac20096 上实跑过 CI | **0** | **0** |

**新模块（93c8f5c9..bac20096）结论**：报表、测试管理、自动化规则、自定义字段/状态流、导入、AI 辅助、工时、保存视图、发布说明、证书监控 —— **没有一个有浏览器 E2E 或真实服务端 API 场景脚本**；路线图缩放只有 jsdom 单测。Rust 单测与 vitest 存在（Rust 新模块测试文件中 `#[test]`/`#[tokio::test]` 标注：automation 9、assist 8、import 7、reports 7、testing 4、views 4、schemes 4、worklog 2、monitoring/tests.rs 31；前端 8 个新测试文件 29 例），但均不触达真实 MySQL/PostgreSQL（`collaboration/*_tests.rs` 无 `DATABASE_URL`），也不触达真实浏览器布局与多语言。

## 3. A1–A8 适用性（Ferry）

| 编号 | 适用 | 理由 / 最小观察点 | 现有证据 | 状态 |
| --- | --- | --- | --- | --- |
| A1 草稿/暂存 | 适用 | 工作流草稿、富文本描述、保存视图；中断/刷新后以服务端持久化为界 | test-workflow-drafts.py **LOCAL**；保存视图仅 UNIT | 证据不足 |
| A2 上传/导入/批量 | 适用（高） | 导入上限 `MAX_FILE_BYTES=20MiB`、`MAX_ROWS=5000`（`collaboration/import.rs:38-39`）；需真实体量、超限反馈、部分成功、重导入幂等（唯一键 `work_item_imports_key(workspace_id,source,external_key)`，`migration/work_item_imports.rs:37-47`）；知识库附件 | 导入仅 UNIT（小样本 fixtures）；知识库上传 CI-E2E；host-upload LOCAL | 导入：NOT_RUN |
| A3 状态机 | 适用（高） | 自定义状态流非法流转拒绝、测试计划/结果、流水线审批、部署修订回滚；退出重进一致 | 流水线/部署 CI-E2E；状态流与测试计划仅 UNIT | 新状态机：NOT_RUN |
| A4 角色/工作区 | 适用（高） | 新增接口均挂在 `/{workspace}/…`（`collaboration/mod.rs:49-227`）；导出/报表/导入/Agent 代执行入口需跨工作区拒绝 | workspace-admin CI；新接口仅 Rust 权限用例；resource-policy LOCAL | 部分 |
| A5 金额/单位 | 部分适用 | 无金额；工时单位换算与报表聚合（速度、周期时间）需独立计算对账；`MAX_ESTIMATE=100000`（import.rs:43） | reports_tests 7、worklog 2（UNIT） | 待独立对账 |
| A6 幂等/重试 | 适用 | 自动化规则“每条规则对每项每个到期日只触发一次”依赖**先查后插**（`automation.rs:936-945`），索引 `work_item_rule_runs_once` **非唯一**（`migration/work_item_automation.rs:79-92`）；通知投递、Webhook 重投 | automation_tests 单实例；无并发/重跑用例 | **待证伪线索** |
| A7 结构变更/旧数据/混合版本 | 适用（高） | 新增 7 个迁移（自定义字段、视图、工时、测试管理、自动化、导入、发布说明）；旧工作项在新状态流下的读改删 | test-upgrade.py×3 后端（CI，**未在候选上运行**）；旧数据 × 新状态流无专门用例 | NOT_RUN |
| A8 定时/跨实例 | 适用（高） | `collaboration.automation` 每小时（`scheduler/registry.rs:129-130`）、证书检查、cron；集群/租约过期后的重复执行、迟到执行、时区（工作区时区 `today_in`） | test-cron.py、cluster CI；自动化与证书调度仅 UNIT | NOT_RUN |

## 4. i18n 完整性（本轮脚本实测）

命令：`python -I -X utf8 scripts/i18n_audit.py D:/Projects/github/ferry --json evidence/i18n-audit.json`（rc=0）

| 项 | 前端（20 个目录：数组 6 语言、insight 5+zh、按语言字典、`<locale>.json`） | 服务端（14 个命名空间 × 6 语言） |
| --- | --- | --- |
| 键数 | 5,970（35,820 单元） | 2,221（13,326 单元） |
| 缺失键 / 缺语言文件 | **0** | **0** |
| 空值 | **0** | **0** |
| 数组长度错误 | **0** | — |
| 占位符不一致 | 3（均为良性：`collaboration.json plan.dependencyConflict` ms-MY 少一次重复 `{{from}}`；`notifications.json templateHelp` zh-CN/zh-TW 示例变量名被翻译） | 0 |
| 非英语值与英文相同（启发式，含空格的长句） | 397 单元 / 136 个键；集中在 `resource-domain.json monitor.*`（ja/ko/ms 各 56）、`platform.*`（ja/ko 24、ms 19）、`workflow-domain.json integration.*/execution.*`（ja/ko/ms 各 23） | 14 |

补充检查：
- `scripts/zh_tw_simplified.py`：zh-TW 中含**简体专用字**的值 **185** 条：`resource-domain.json` 57、`monitoring.json` 53（如 `overview`=“应用健康”，`monitoring.json:10-13`）、服务端 `monitoring-zh-TW.json` 53（`:3`）、`workflow-domain.json` 20、服务端 auth 1、execution 1。监控 53 条**均为基线前已存在**（新增 84 个监控键无此问题）。
- 新增证书监控键 `method-ocsp`、`method-crl` 在 ja/ms 与英文相同（专有名词，可接受）。
- `scripts/i18n_used_keys.py`：协作/监控源码中 146 个可静态解析的字面键，**目录缺失 0**（动态模板键未计入）。
- 结论：**键覆盖完整（0 缺失/0 空）**；存在“已占位但未翻译”的质量缺口（ja/ko/ms 英文残留 ≈136 键、zh-TW 简体残留 ≈185 值），均非新模块引入。

## 5. 响应式证据

- `scripts/test-list-fill-ui.mjs` **已进 CI**（`build.yml:547`），但只测 **1280×800 与 900×600**（`test-list-fill-ui.mjs:82`）、仅 zh-CN、仅含 `[data-resource-list]` 的共享列表页。**Phone（320–767）不在其中**；AGENTS.md:63 也只声明这两个尺寸。
- 含手机宽度（320–767）视口的脚本 73 个，其中 **46 个在 CI**（工作项、规划、知识库、协作(mock)、平台、CRUD 详情/布局、定时任务、市场、模板、工作流编辑器、流水线、代码洞察、语言切换、登录守卫、主机工作台、预览穿透、主题、类型值、表格布局等）；27 个仅本地（会话、AI 智能体/模型、通知、健康检查、账户 OTP/会话、富文本编辑器等）。
- 工作项/规划/知识库在 390 宽度断言 `scrollWidth <= innerWidth`（`test-work-items-ui.mjs:77`、`test-planning-ui.mjs:245`、`test-knowledge-ui.mjs:268`），规划脚本覆盖 roadmap/milestones/iterations/requirements/tasks/defects。
- **新模块（测试管理、自动化、自定义、报表、导入对话框、证书监控表单）在任何尺寸都没有浏览器证据**；它们不使用共享 `ResourceTable`（TestingView/AutomationView/SchemesView/ReportsView 中无 `ResourceTable`/`data-resource-list`），所以 list-fill 遍历到菜单也不会检查。
- 告警页 `test-alerts-ui.mjs` 无手机宽度；健康检查页唯一的手机证据 `test-monitoring-health.mjs:84,95` 不在 CI。

## 6. 发现（待主报告统一编号定级）

| # | 建议严重度 | 发现 | 证据 | 置信度 |
| --- | --- | --- | --- | --- |
| F1 | S1（发布门禁） | 候选 bac20096 未推送，33 个新提交**没有任何 CI 运行**；所有 CI-E2E 覆盖对候选为 NOT_RUN | `origin/main`=93c8f5c9；`git rev-list --count origin/main..bac20096`=33 | 高 |
| F2 | S1（必验缺口） | 新增 6 个必验旅程（报表、测试管理、自动化规则、自定义字段/状态流、Jira/PingCode 导入、证书监控）**无浏览器 E2E、无真实多数据库 API 场景**，只有 Rust 单测（SQLite）与 jsdom；新提交未改动 `scripts/`、`.github/` | `git diff --stat 93c8f5c9..bac20096 -- scripts .github` 为空；`nav.ts:51,74`；`collaboration/*_tests.rs` 无 DATABASE_URL | 高 |
| F3 | S2 | 响应式契约要求三类尺寸“逐类截图并走通核心流程”，但新模块无任何尺寸证据；list-fill 只测 1280/900 且只覆盖共享列表，新视图不走共享列表因此被跳过 | `AGENTS.md:53-63`；`test-list-fill-ui.mjs:82,74` | 高 |
| F4 | S2 | 多个必验旅程的验收脚本存在但未进 CI：通知渠道/模板/投递、健康检查、AI 智能体/模型、账户 OTP/登录会话、工作流草稿、资源策略 | `scripts/test-notification-center.mjs`、`test-notification-sms.mjs`、`test-mail-template-workspace-ui.mjs`、`test-monitoring-health.mjs`、`test-ai-agents.mjs`、`test-models.mjs`、`test-account-otp.mjs`、`test-login-sessions.mjs`、`test-workflow-drafts.py`、`test-resource-policy.mjs`；未登记 CI 共 45 个 | 高 |
| F5 | S2（待证伪） | 自动化到期触发“每项每到期日一次”靠先查后插，`work_item_rule_runs_once` 为非唯一索引；调度租约过期重跑或集群并发时可能重复执行动作（含交给 Agent） | `crates/server/src/collaboration/automation.rs:936-945`；`crates/server/src/migration/work_item_automation.rs:79-92`；`scheduler/registry.rs:129` | 中-低（需看调度器租约语义） |
| F6 | S3 | zh-TW 含简体专用字 185 条（监控、资源域、工作流域、服务端监控） | `src/shared/i18n/locales/monitoring.json:10-13`；`crates/server/src/i18n/monitoring-zh-TW.json:3`；`evidence/i18n-zh-tw-simplified.txt` | 高 |
| F7 | S3 | ja/ko/ms 英文残留约 136 键（数据库监控 `monitor.*`、平台 `platform.*`、工作流执行位置/集成） | `evidence/i18n-audit.txt`；`resource-domain.json:690` 起 | 中（启发式） |
| F8 | S3 | 证书监控前端 `src/features/monitoring/resource-config.tsx`（+78 行）无 vitest，亦无 E2E | `ls src/features/monitoring` 仅 1 个文件 | 高 |
| F9 | S3（观察） | 协作 Agent 交接的 CI 浏览器脚本全部替身 API，不证明真实服务端链路 | `scripts/test-collaboration-ui.mjs:11-40`（`page.route("**/api/**")`） | 高 |

## 7. 本专项结论

**待验／证据不足（倾向不通过）**：i18n 键完整性通过（0 缺失/0 空）；但候选无 CI 运行（F1），新增必验旅程缺少真实 E2E（F2），响应式三尺寸证据不覆盖新模块（F3）。建议发布前：推送候选并取得全绿 CI；为 AC-13/15/16/17/18/24 各补一条真实服务端 + 浏览器旅程（含 390 宽度与 1 个非中文语言），并在 MySQL/PG 上跑新接口；将 F4 列出的脚本进 CI 或给出豁免授权；对 F5 做并发/重跑实验。
