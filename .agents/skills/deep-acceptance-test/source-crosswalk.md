# 来源整合与去重对照

逐项按来源登记，随后映射到一个主定义。`7link 专项`保留附件的项目约定和数值。复用既有编号和项目规则的决策见技能入口。源页面的站点导航、作者/更新时间、示例实体数据及排版文案是出处信息，业务测试使用实际项目证据。

## 用户验收要求

| 要求 | 合并后归属 |
| --- | --- |
| 通用、全面、深度测试与发布/验收体检 | [技能入口](SKILL.md)的选范围、分层、适用性矩阵与退出条件 |
| 设计规范、易用性、兼容性、功能、流程、真实 E2E、跨端闭环 | [设计与 E2E](references/design-e2e.md)，[用例设计](references/test-design.md)，[高危模式](references/risk-patterns.md) |
| 代码走查、架构、可维护性、复用性、SQL 与迁移 | [代码与数据](references/code-data.md) |
| API、OpenAPI、接口文档和安全控制审计 | [接口与防御性安全](references/api-security.md) |
| 性能、稳定性、可监控性、发布门禁 | [运行质量](references/operational-quality.md) |
| 核心验收清单 → 详细用例 → 生成脚本 → 调试 → 完整执行 → 报告 | [技能入口](SKILL.md)和[脚本与执行](references/automation.md)，报告产物的关联字段见[报告规范](references/reporting.md) |
| 代码、SQL 与 API/OpenAPI 文档走查并行 | [技能入口](SKILL.md)的并行审计、共享资源与汇合规则 |
| 上线前通常 2–3 轮且须通过，按代码变更、修复和影响范围选择全量或增量 | [分轮与回归范围](references/release-regression.md)、[报告规范](references/reporting.md)的跨轮证据 |
| 日期目录，通过与失败子目录，缺陷按等级分文件，描述、步骤、证据、建议 | [报告规范](references/reporting.md) |
| 判断能否去掉 alpha、达到生产 1.0 | [成熟度与正式版准入](references/production-readiness.md)，结论写入[报告规范](references/reporting.md)的总览 |
| 导入 Ferry 仓库使用 | [Ferry 专项](references/ferry-profile.md)，规则以仓库 `AGENTS.md` 等为准 |

## 三份附件

| 来源条目 | 合并后归属 |
| --- | --- |
| **《原型与 PRD 规约》** 版本范围、事实边界、灰度与历史影响、三方依赖、兼容、配置、操作留痕、删除保留、冲突与评审门禁 | [设计与 E2E](references/design-e2e.md)的设计输入；具体门禁见[7link 专项](references/7link-profile.md) |
| 页面状态、响应式、术语、i18n、时区选择器、设计系统 | [设计与 E2E](references/design-e2e.md)；平台约定见[7link 专项](references/7link-profile.md) |
| 可判定值域、精度、时区，PRD—原型—任务—用例—代码追踪 | [用例设计](references/test-design.md)、[设计与 E2E](references/design-e2e.md)；原编号约定见[7link 专项](references/7link-profile.md) |
| 模式、字段、状态操作、计算、接口契约表，触发→结果→异常，可推导性 | [设计与 E2E](references/design-e2e.md)、[用例设计](references/test-design.md) |
| 字段表与 DDL、时间操作者配对、索引及 SQL 方言 | [代码与数据](references/code-data.md)、[7link 专项](references/7link-profile.md) |
| 总览/分端、图表一致、ASCII 原型、组件与翻译标注、高保真 Figma 流转 | [设计与 E2E](references/design-e2e.md)、[7link 专项](references/7link-profile.md) |
| **《PRD 模板》** 总览 1–5 节，更新、目标、范围、术语、角色 | [设计与 E2E](references/design-e2e.md)的输入与版本核对 |
| 总览 6–9 节，数据、状态、跨端、业务规则与单一事实来源 | [设计与 E2E](references/design-e2e.md)、[代码与数据](references/code-data.md) |
| 总览 10–15 节，数据及依赖影响、灰度、验收标准、分端索引、自查、Q/ADR | [设计与 E2E](references/design-e2e.md)、[7link 专项](references/7link-profile.md) |
| 分端通用与 1–4 节，技术形态、端内流程、页面/路由、全局组件与局部组件 | [设计与 E2E](references/design-e2e.md)、[7link 专项](references/7link-profile.md) |
| 分端第 5 节，模式、组件、字段、操作、状态、动效、校验、计算、响应式、权限、i18n、原型及用例追踪 | [设计与 E2E](references/design-e2e.md)、[用例设计](references/test-design.md)、[7link 专项](references/7link-profile.md) |
| 分端 6–8 节，鉴权及响应体、接口方法路径与错误、实时主题、后台作业、空态与差异验收 | [接口与防御性安全](references/api-security.md)、[高危模式](references/risk-patterns.md)、[设计与 E2E](references/design-e2e.md) |
| 7link 特例，克隆、列表框架、Loading、导航、时区与设备等 | [7link 专项](references/7link-profile.md) |
| **《测试规约》** 单一用例库、优先级、冒烟、L1/L2/L3、自动化、用例字段与编号 | [用例设计](references/test-design.md)、[报告规范](references/reporting.md)、[7link 专项](references/7link-profile.md) |
| 等价类、边界、错误推测、组合、状态、列表/增删、通用列表基线和差异 | [用例设计](references/test-design.md)、[7link 专项](references/7link-profile.md) |
| 弱网、语言、时区、术语、权限、幂等、跨端同步、脱敏、提示与恢复 | [高危模式](references/risk-patterns.md)、[设计与 E2E](references/design-e2e.md)、[接口与防御性安全](references/api-security.md) |
| SQL 命名、类型、隔离、审计字段、索引和业务唯一性 | [代码与数据](references/code-data.md)、[7link 专项](references/7link-profile.md) |
| 单接口 P95、压测场景和阈值 | [运行质量](references/operational-quality.md)、[7link 专项](references/7link-profile.md) |
| 响应式支持矩阵、DPI、浏览器和系统兼容、提测与交付门禁、端缩写 | [设计与 E2E](references/design-e2e.md)、[7link 专项](references/7link-profile.md) |

## GitHub 参考

源版本固定为 `7e5fd48a57a21e4204361e4dbb90b8049c6fd1f1`。 [源目录](https://github.com/7link-team/7link-platform/tree/7e5fd48a57a21e4204361e4dbb90b8049c6fd1f1/.agents/skills)

| 文件与方法 | 合并后归属 |
| --- | --- |
| `deep-review/SKILL.md`：以变更切范围，正向派视角，反向查高危；用事实证伪，真/假/误诊、归类扫类、可达与可逆；OpenAPI 门禁、用户授权后修复、回归与 CI | [技能入口](SKILL.md)、[报告规范](references/reporting.md)、[高危模式](references/risk-patterns.md)、[脚本与执行](references/automation.md)、[运行质量](references/operational-quality.md) |
| `deep-audit/SKILL.md`：全仓建地图、Git 变化压力、有纪律采样、依赖清单、规范符合与结构成本、API 结构全量、采样边界、分级和处理顺序 | [代码与数据](references/code-data.md)、[接口与防御性安全](references/api-security.md)、[报告规范](references/reporting.md) |
| `deep-test/SKILL.md`：测试地图、独立预期、验证断言敏感性、抓住/未抓住/偶然覆盖、维度缺口、回归基线与 SLO、冻结门禁和复跑 | [脚本与执行](references/automation.md)、[用例设计](references/test-design.md)、[运行质量](references/operational-quality.md)。原仓的专门测试有效性审计仍有独立任务入口 |
| `references/perspectives.md`：并发、SQL/NULL、数值、存量、API 契约、Swagger、架构、复用、依赖、命名注释、跨平台、分布式 | [代码与数据](references/code-data.md)、[接口与防御性安全](references/api-security.md)、[高危模式](references/risk-patterns.md) |
| `references/perspectives.md`：性能资源、可测性、运维可观测、产品闭环 | [运行质量](references/operational-quality.md)、[脚本与执行](references/automation.md)、[设计与 E2E](references/design-e2e.md) |
| `references/perspectives.md` 与 `boundaries.md`：文本、输入与身份安全组 | [接口与防御性安全](references/api-security.md)保留保护目标与安全复核方式，[用例设计](references/test-design.md)保留普通输入边界 |
| `references/boundaries.md`：登记顺序、输入来源与字段角色、九类字段、三类整功能场景、闰年与远期时间列、范围说明与可证伪豁免 | [用例设计](references/test-design.md)、[代码与数据](references/code-data.md) |
| `references/failure-patterns.md`：A1–A8 的技术触发、失效机理与逐项证据，B 类可恢复的体验/交互/身份/导入导出 | [高危模式](references/risk-patterns.md)，各例由领域参考提供执行证据 |
| `references/test-design.md`：五维正向加一维反查、六法、单项独立执行、期待值与未覆盖留痕 | [用例设计](references/test-design.md) |
| `references/openapi.md`：最终规范/路由/运行行为/发布基线四方对账、HTTP 语义和兼容、operation 集合级约束 | [接口与防御性安全](references/api-security.md) |
| `references/method.md`：证据阶梯、现场复核、同类搜索、独立预期与集合断言、隔离验证、完整 CI 图与冻结产物、注释真实性 | [报告规范](references/reporting.md)、[脚本与执行](references/automation.md)、[运行质量](references/operational-quality.md)、[代码与数据](references/code-data.md) |

## 归并决策

| 重叠或冲突 | 统一口径 |
| --- | --- |
| 相同领域在多个来源重复出现 | 核心流程引用所属参考。高危表只保留触发、风险和最小观察点。来源文件可由本表反查 |
| 通用审计与产品特定门禁混在一起 | 项目事实和已批准门禁优先，7link 数值、命名、流程及 UI 约定在专项中呈现，示例值注明示例身份 |
| 关注当前 diff、对全仓抽样或审计测试有效性 | 入口由用户任务决定，公共证据标准相同。完整业务验收按需求／流程闭环，脚本断言准入测试针对本轮用例 |
| 并行扫描、代码变异、修复或发布 | 并行集中在独立产物和已授权检查，脚本验证使用隔离数据与构建，修改业务代码、持久化测试、CI 和发布按任务授权 |
| 自动化比例、数量、SLO 与严重等级 | 分别记录项目指标、覆盖分母和证据，用例优先级、缺陷严重度与发布结论各有口径 |
