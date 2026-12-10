# 专项审计：SQL、迁移、数据完整性、升级路径与组件兼容

## 范围

- 迁移定义与锁：`crates/server/src/migration.rs`、`crates/server/src/migration/*.rs`、`crates/server/migration.lock`、`migration/lock_tests.rs`。
- 新功能数据模型（抽样）：`crates/server/src/collaboration/{testing,worklog,views,import,automation,schemes}.rs`，`crates/server/src/monitoring/{mod,certificate}.rs`。
- 升级路径：`scripts/test-upgrade.py`、`test-runner-upgrade.py`、`test-updater.py`、`test-typed-maintenance-upgrade.py`、`test-workflow-storage-upgrade.py`、`test-quickstart.sh`、`.github/workflows/{build,runner-services}.yml`、`docs/releases/*.md`。
- 组件兼容：`crates/protocol/src/lib.rs`、`crates/server/src/hosts/runner/transport/mod.rs`、`crates/runner/src/runtime.rs`、`desktop/MOBILE.md`。
- 备份恢复：`docs/guides/compose-quickstart.md`、`scripts/quickstart.sh`、`ADR.md`。
- 不在范围：查询成本实测、真实方言执行（受“不运行 cargo/不碰 data/”约束）。

## 版本

- 候选：本地 `main` @ `bac20096`；比较基线 `v0.17.1-alpha` = `93c8f5c9`（累计 33 提交）。
- 现场版本：生产运行 `v0.16.7-alpha`（任务给定）。
- 证据层级：全部为**静态**（源码/配置/文档/git diff），未实跑。

## 检查点与覆盖分母

| 编号 | 检查点 | 分母 | 已核对 | 状态 |
| --- | --- | --- | --- | --- |
| SQL-01 | 支持方言 | 3（SQLite/MySQL/Postgres） | 3 | PASS（静态） |
| SQL-02 | 新增迁移方言正确性（类型、默认值、NOT NULL、索引、唯一） | 7 个新迁移 | 7 | 部分 FAIL（见 F1） |
| SQL-03 | 新迁移写入 lock | 7 | 7 | PASS |
| SQL-04 | 前滚/回滚策略 | 7 | 7 | PASS（仅前滚，见 F5） |
| SQL-05 | 新表查询 workspace 作用域 | 6 个模块中抽样 14 处查询 | 14 | PASS（1 处仅靠上游校验） |
| SQL-06 | 唯一性由 DB 约束保证 | 6 个业务唯一键 | 6 | 5 PASS / 1 FAIL（F1） |
| SQL-07 | 多行写事务 / 并发 | 抽样 worklog、views、import、testing、schemes、automation | 6 | 5 PASS / automation 无事务（F1） |
| SQL-08 | 排序稳定性 / 分页 | 抽样 12 处 order_by | 12 | 排序 PASS；部分列表无分页（F6） |
| UPG-01 | 从现场版本（v0.16.7、v0.17.x）到候选的实测升级 | 现场 1 个版本 + 最近 3 个 | 0 | FAIL（F2） |
| UPG-02 | 降级声明 | 24 份 release notes | 24 | 部分（F5） |
| CMP-01 | 协议版本协商 | 1 | 1 | 部分（F3） |
| CMP-02 | 桌面/移动与服务端 API 兼容 | 1 | 1 | PASS（UI 由服务端下发） |
| BAK-01 | 备份恢复文档与演练 | 3 种部署形态（SQLite 单机/桌面、Compose PG/MySQL、集群） | 1 有文档 | 部分（F4） |

抽样依据：新增迁移全量；collaboration 模块按“新增表的读写入口”抽样，未抽 `assist.rs`、`rule_text.rs`、`filter_text.rs`、`reports.rs`（主要是解析/聚合，无新增表写入）。

## 依据

- `AGENTS.md` §12：已发布迁移锁定、只能新增迁移。
- `.claude/skills/deep-acceptance-test/references/production-readiness.md`：“升级与数据”“兼容承诺”维度的阻断标准。
- `ADR.md:606`：quickstart 升级顺序与“迁移只向前”决定。

## 原始证据

1. 方言：`crates/server/Cargo.toml:29-30` 启用 `sqlx-sqlite`、`sqlx-postgres`、`sqlx-mysql`；`crates/server/src/db.rs:18-24` 分方言分支；CI 用 `mysql:8.4`、`postgres:17`（`.github/workflows/build.yml:141-164`），`FERRY_REQUIRE_ALL=1` 强制三方言跑 `scripts/test-backends.sh`。
2. 迁移帮助函数：`migration.rs:105-113` `create_table` 带 `IF NOT EXISTS`，MySQL 指定 `utf8mb4_bin`；`migration.rs:115-124` MySQL 长文本用 `longtext`；`migration.rs:85-103` 注释说明 MySQL DDL 非事务，索引/列存在性检查使重试安全。
3. 新增迁移（`git diff 93c8f5c9..bac20096`）：`work_item_worklogs`、`work_item_views`、`milestone_release_notes`、`work_item_automation`、`work_item_imports`、`test_management`、`work_item_schemes`；注册于 `migration.rs:277-283`，lock 新增 7 条（`migration.lock` diff 共 +7 行）。lock 测试 `migration/lock_tests.rs:101-120` 对已锁条目改动/删除直接失败。
4. 对已有表的变更仅两处：`milestones.release_notes` 可空长文本（`milestone_release_notes.rs:11-20`）；`work_items.stage VARCHAR(40) NOT NULL DEFAULT ''`（`work_item_schemes.rs:61-73`）——三方言下对存量行均可加列，安全。
5. DB 唯一约束：`test_plan_cases_once (plan_id, case_id)` unique（`test_management.rs` 索引表）；`work_item_imports_key (workspace_id, source, external_key)` unique；`work_item_view_defaults_user (workspace_id, user_id)` unique；`work_item_schemes_kind (workspace_id, kind)` unique；`work_item_worklogs_turn (turn_id)` unique 且列可空（`work_item_worklogs.rs:50-65`，三方言均允许多 NULL）。
6. `work_item_rule_runs_once (rule_id, work_item_id, trigger_key)` **未加 unique**（`work_item_automation.rs:88-102`，循环里没有 `.unique()`）。
7. 写事务：`variables.rs:94-98` `transaction()` = `begin` + `lock_workspace`（`accounts/workspace_admin.rs:27-43`，用空更新取工作区行锁）；worklog（`worklog.rs:197/295/343/419`）、views（`views.rs:305/336`）、import（`import.rs:1046`）、testing（`testing.rs:433…1256`）、schemes（`schemes.rs:631`）均使用。automation 的规则写入与运行记录直接用 `s.db`（`automation.rs:549-550, 598, 611, 993-1009`），无事务。
8. 自动化去重：`automation.rs:936-945` 先 `count` 运行记录，再执行动作（`automation.rs:966-985`），最后插入运行记录（`automation.rs:993-1009`）——检查后执行、无锁、无唯一约束。调度为 leader 租约下每小时一次（`scheduler/registry.rs:129`）。
9. 作用域抽样：`testing.rs:184-186, 247-249, 813-815, 1163-1165`，`views.rs:110-113, 137-139, 198-200`，`import.rs:1049-1051` 均带 `WorkspaceId`；`testing.rs:983-985` 仅按 `PlanId` 过滤，依赖上游 `find_plan(scope.workspace_id, …)` 校验。
10. 软删：`test_cases`/`test_plans` 用 `deleted_at = 0` 哨兵（`testing.rs:186, 192, 519, 1110`）；worklog、views、rules 为硬删除。
11. 证书监控无新表/迁移：新增字段写入既有 `checks.settings` JSON，`Settings` 为 `#[serde(default)]`（`monitoring/mod.rs:60-61`），旧行读出取默认；旧版本 `Settings` 无 `deny_unknown_fields`（`git show 93c8f5c9:…/monitoring/mod.rs`），新字段对旧服务端可忽略。
12. 升级测试来源版本：`build.yml:289-299` 从 `v0.1.0-alpha.34` 升级（typed maintenance，三方言）；`build.yml:306-315` 从 `v0.1.0-alpha.1` 升级（`test-upgrade.py`，三方言）；`runner-services.yml:130` Runner 从 `v0.8.1-alpha` 升级；`test-updater.py` 仅验证更新包签名（`build.yml:83`）；`test-workflow-storage-upgrade.py` 未被任何 workflow 引用（`grep` 无结果）。脚本与 workflow 中无 `v0.16.x`/`v0.17.x` 来源。
13. 迁移执行：`main.rs:556` 启动时 `Migrator::up(&db, None)`；无跨节点迁移锁（`grep GET_LOCK|pg_advisory` 无结果）。
14. 协议：`crates/protocol/src/lib.rs:45-46` `VERSION: u32 = 1`，“任一方拒绝不匹配的对端”；服务端 `hosts/runner/transport/mod.rs:186-192` 不等即 `Rejected`；兼容依赖可选字段与 `supports_resource_policy` 等能力标志（`hosts/runner/updates/jobs.rs:58`）及 Runner 自动升级（`older_version`，`hosts/mod.rs:481`）。Runner 控制循环对未知 `Control` 帧 `serde_json::from_str::<wire::Control>(&text)?` 直接报错断开（`crates/runner/src/runtime.rs:315`），协议测试明确“未知帧是错误”（`lib.rs:768-773`）。本次累计差异未改 `crates/protocol`、`crates/runner`。
15. 桌面/移动：`desktop/MOBILE.md:4-8` 单 webview、加载服务端 UI，连接设置含客户端版本检查；前端由服务端内嵌，API 与 UI 同版本。
16. 备份恢复：`docs/guides/compose-quickstart.md:111-136` 升级前 `pg_dump`/`mysqldump` + 配置备份，拒绝降级，失败给出回滚命令；`:146` 明确“上线仍需数据库定期备份和恢复演练”；`:193-207` 停机 tar 整目录迁移。`scripts/quickstart.sh:603-620` 实现 dump；`scripts/test-quickstart.sh:59` 用桩替换 `pg_dump|mysqldump`，**无真实恢复演练**。SQLite 默认/桌面部署无备份指引或命令。
17. 降级声明：24 份 release notes 中 5 份提及（v0.10.7–v0.10.11）；`v0.15.0-alpha.md:76-79` 声明滚动升级支持、回退需停整个集群；`v0.17.0/0.17.1` 只写升级顺序。候选（33 提交、7 个迁移）尚无 release notes。

## 已核实发现

| ID | 建议等级 | 发现 | 证据 | 置信度 |
| --- | --- | --- | --- | --- |
| F1 | S2 | 自动化“到期”规则的“每个到期日只触发一次”仅靠应用层先查后做；`work_item_rule_runs_once` 未声明 unique，动作在写运行记录前执行且无事务/锁。调度器重叠运行、手动触发或集群租约切换时可能重复执行动作（重复指派/通知/状态变更）。同时违反“业务唯一键靠数据库约束”判据 | 证据 6、7、8 | 约束缺失 confirmed；重复触发 plausible |
| F2 | S1（1.0 准入阻断） | 无从现场版本到候选的实测升级路径：服务端升级测试只从 v0.1.0-alpha.1 / alpha.34 起步，只断言早期功能数据；v0.16.7（生产）、v0.17.0/0.17.1 的存量数据（协作、文件库、账号安全等）到候选的升级未覆盖；`test-workflow-storage-upgrade.py` 不在 CI | 证据 12 | confirmed |
| F3 | S2 | 协议只有固定 `VERSION=1` 严格相等，无能力协商；新增 `Control` 帧会让旧 Runner 解析失败断线重连。目前靠“先升服务端再升 Runner”的文档约定和自动升级兜底，1.0 未声明混合版本兼容窗口 | 证据 14、17 | confirmed（机制）；实际断线 plausible（本次未改协议） |
| F4 | S2 | 备份恢复只覆盖 Compose（PG/MySQL）升级前导出，测试用桩，无恢复演练；SQLite/桌面部署无备份指引；JetStream 与应用文件不在 SQL 备份中（文档自述） | 证据 16 | confirmed |
| F5 | S3 | 迁移仅前滚：新迁移 `down` 有 6 个为空 `Ok(())`、1 个返回错误，不一致；`down` 无入口调用，实际不可用。降级声明零散，候选无 release notes 写明 7 个新迁移与升级顺序 | 证据 3、17；`milestone_release_notes.rs:25-29`、`test_management.rs:169`、`work_item_schemes.rs:78` | confirmed |
| F6 | S3 | 测试计划、测试结果列表 `.all()` 无分页上限，结果按执行累加无界增长；与共享列表信封的分页约定不一致 | `testing.rs:859-866, 1163-1169` | confirmed（静态） |

## 待证伪线索

- L1：多节点同时启动时都执行 `Migrator::up`（证据 13），无迁移锁；新迁移幂等（`IF NOT EXISTS`/存在性检查），但 `seaql_migrations` 记录插入可能冲突导致一个节点启动失败。需在集群拓扑实测。
- L2：升级后旧二进制重启会因“已应用迁移文件缺失”被 sea-orm-migration 拒绝（库行为，未在本仓库验证）。对降级是保护，对滚动升级期间旧节点重启是可用性风险；与 `v0.15.0-alpha.md:79` 声明一致。
- L3：滚动升级窗口内 v0.17.1 节点改 `work_items.status` 不会同步 `stage`，启用工作流方案的条目可能出现 status/stage 不一致。
- L4：`testing.rs:983-985` 仅按 `plan_id` 查询成员，依赖调用方已做工作区校验；建议补 `WorkspaceId` 作纵深防御。
- L5：sea-orm 2.0.4 / sqlx 0.9 在 MySQL 8.4、PG 17 之外的版本（如 MySQL 5.7、PXC）未在本次核对。

## 准入维度结论（本专项部分）

- 兼容承诺（协议/存储部分）：**部分满足**。存储 JSON 向后兼容、迁移锁有测试保护；但协议无协商与混合版本窗口声明，1.0 稳定面未定义（产品决策待决）。
- 升级与数据：**不满足**。三方言前滚在 CI 有覆盖（从 alpha.1），但现场版本 v0.16.7→候选无实测；无恢复演练；回退仅“停机+导入 dump”。

缺陷分级定稿时链接至 `../failed/` 对应文件。
