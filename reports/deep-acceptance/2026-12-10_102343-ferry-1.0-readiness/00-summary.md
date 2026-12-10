# 00 总览：Ferry 生产 1.0.0 准入评审（第 1 轮）

**结论：不通过。** 当前候选不能去掉 alpha 发布 1.0.0。工程主体（门禁、隔离、认证、签名更新）扎实，但 1.0 承诺所需的发布通道、现场版本升级验证、新模块真实端到端证据尚不具备，许可证、稳定面、探测范围与版本命名已于同日定案（见下文「决定」）。建议先发 `v0.18.0-alpha` 收拢已完成功能，再进入有退出条件的 1.0 收敛阶段（见文末）。

| 项 | 内容 |
| --- | --- |
| 对象 | Ferry 全仓（服务端、Runner、协议、前端、桌面/移动、发布工程） |
| 候选 | 本地 `main` `bac200962b4f1eef59163cf1f376e015f29b822b`（未推送，未经 CI） |
| 基线 | `v0.17.1-alpha` `93c8f5c9`（已发布，CI 与标签流水线全绿）；生产现网 `v0.16.7-alpha` |
| 时间／时区 | 2026-12-10，UTC+08:00 |
| 环境 | Windows 11 本机；Rust/Node 本地工具链；未连接生产，未做压测或故障演练 |
| 范围 | 正式版准入八维度 + 本地强制门禁 + 四路静态审计（接口与安全、SQL 与升级、运行与发布、产品闭环覆盖） |
| 抽样 | 接口授权：工作区路由 460/460 结构化核对，新模块 104/104 全量；SQL：14 条查询抽样；产品：72 个菜单入口 → 39 条 AC |
| 未覆盖 | CI 专属门禁（多数据库、e2e 矩阵、桌面/移动构建）对候选未运行；浏览器真实操作未执行；`cargo audit` 未安装 |
| 判定标准 | 技能 [正式版准入](../../../.agents/skills/deep-acceptance-test/references/production-readiness.md)、`AGENTS.md` 门禁与交付契约、项目 CI 配置 |

## 门禁与执行

| 门禁 | 结果 | 证据 |
| --- | --- | --- |
| `cargo fmt --check`、`generate-platform-tools.py --check`、`npm run typecheck`、`npm run build`、`cargo check --workspace --all-targets --locked` | PASS | [evidence/gates-summary.txt](evidence/gates-summary.txt) |
| `cargo test --workspace --locked` | PASS：1781 通过，0 失败，30 忽略（8 个测试二进制，1091 s） | [evidence/gate-cargo-test.log](evidence/gate-cargo-test.log) |
| `npm test`（vitest） | FAIL→波动：全量 1251 通过／3 失败（Windows PowerShell 用例超时）；单独复跑 36/36 通过 | [gate-vitest.log](evidence/gate-vitest.log)、[gate-vitest-rerun.log](evidence/gate-vitest-rerun.log)、DEF-012 |
| CI（多后端、e2e 矩阵、桌面、移动、发布） | NOT_RUN（候选未推送） | [02-gaps.md](02-gaps.md) G-01 |

## 准入维度

| 维度 | 状态 | 依据 |
| --- | --- | --- |
| 兼容承诺 | 不满足／待决 | 无 OpenAPI、无 API 版本与弃用策略（DEF-006）；协议固定 `VERSION=1` 无能力协商、混合版本窗口未声明（DEF-008）；1.0 稳定面未定义（D-02） |
| 升级与数据 | 不满足 | 升级测试只从 v0.1.0-alpha.1/alpha.34、Runner 从 v0.8.1 起，现网 v0.16.7 → 候选无验证（DEF-002）；无恢复演练（DEF-007） |
| 核心功能与稳定性 | 部分满足 | 本地 1781 个 Rust 测试全绿；32 条必验 AC 中 6 条仅单元测试、4 条仅本地脚本，新模块无浏览器 E2E（G-02）；开放项 T84 待现网复查 |
| 安全 | 部分满足 | 工作区隔离、Agent 权限收敛、Argon2、会话哈希、CSRF、签名更新均成立；无漏洞披露渠道与依赖扫描、npm 4 个 high 未处置（DEF-005）；服务端探测内网的威胁模型待定（D-03） |
| 运行与可观测 | 不满足 | `/api/status` 只报存活；无指标导出、无平台自身告警（DEF-004）；无 SLO 与容量数据（DEF-009）；断线重连与集群故障测试良好 |
| 发布工程 | 不满足 | 无稳定通道：桌面/移动 `includePrereleases: true`、安装脚本与 `latest` 镜像不区分预发布（DEF-001）；签名、校验和、SBOM、cosign 已具备 |
| 文档与支持 | 部分满足 | 无 SECURITY.md、支持期/EOL、集群运维手册；发布说明目录过期（DEF-013） |
| 许可与合规 | 部分满足 | 保留 PolyForm Noncommercial，商业用途需另行授权（D-01 已定）；第三方声明不完整（DEF-018） |

## 缺陷计数

| 等级 | 数量 | 文件 |
| --- | --- | --- |
| S0 | 0 | [failed/S0-critical.md](failed/S0-critical.md) |
| S1 | 2 | [failed/S1-high.md](failed/S1-high.md) |
| S2 | 7 | [failed/S2-medium.md](failed/S2-medium.md) |
| S3 | 10 | [failed/S3-low.md](failed/S3-low.md) |

阻断项：DEF-001、DEF-002（S1），G-01、G-02（必验证据缺口）。D-01～D-04 已定。

## 决定（2026-12-10 用户确认，记入 ADR.md）

| 编号 | 决定 |
| --- | --- |
| D-01 | 保留 PolyForm Noncommercial 1.0.0：任何商业用途需另行取得商业授权（README:148 已写明经 Issues 申请；审计原称「无获取方式」不准确，已更正）。待补：专用商务联系邮箱 |
| D-02 | 1.0 首批稳定承诺：数据升级路径、Runner 协议 N-1 兼容、工作区 REST 资源与个人 API 令牌；其余标实验性 |
| D-03 | 自托管单组织部署接受服务端探测任意地址，需写入文档；多租户托管前须加地址策略 |
| D-04 | 收敛阶段版本用 vX.Y.Z-beta（无 .n），之后 v1.0.0 |

## 推荐路径与退出条件

1. 推送本地 main，跑通 CI，发 `v0.18.0-alpha`（功能版本，不改承诺）。
2. 1.0 收敛（建议 2–3 轮）：分离稳定/预发布通道并测试；镜像发布挂到发布门禁之后；CI 增加从 v0.16.7、v0.17.1 带数据升级到候选；新模块补浏览器 E2E 与真实 MySQL/PostgreSQL 覆盖；就绪检查与基础指标；SECURITY.md、依赖扫描；D-01/D-02 定案。
3. 退出条件：上述 S1 关闭、S2 有处置或批准豁免；候选制品上 CI 全绿且连续多次不靠重跑；生产升级到候选后 T84 类错误复查无复发。

## 复测顺序

DEF-001 → DEF-002 → G-01/G-02 → DEF-004/005/006 → 其余 S2 → S3。

## 产物

[01-coverage](01-coverage.md)｜[02-gaps](02-gaps.md)｜[03-acceptance-checklist](03-acceptance-checklist.md)｜[04-test-cases](04-test-cases.md)｜[05-execution](05-execution.md)｜[06-regression-scope](06-regression-scope.md)｜审计：[接口与安全](audits/api-security.md)、[SQL 与升级](audits/sql-upgrade.md)、[运行与发布](audits/operations-release.md)、[产品覆盖](audits/product-coverage.md)｜[passed](passed/results.md)
