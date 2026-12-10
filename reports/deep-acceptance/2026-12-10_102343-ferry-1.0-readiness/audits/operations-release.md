# 专项审计：运行质量、发布工程、文档支持与许可

## 范围与版本

- 候选：本地 `main` bac20096（比已发布基线 v0.17.1-alpha=93c8f5c9 多 33 个提交，+25,893/-195 行，新增 7 个迁移）。生产：v0.16.7-alpha，集群模式 + NATS。
- 审计时间：2026-12-10（UTC+8）。方式：纯静态（`git show/grep bac20096:…`、`git log`），未调用 GitHub API，未构建、未运行测试，未接触生产。
- 依据：`references/operational-quality.md`、`production-readiness.md`、`ferry-profile.md`、`reporting.md`；`AGENTS.md`、`MEMORY.md` 当前事项清单、`docs/releases/*.md`。
- 覆盖分母：14 个工作流文件全部枚举；更新通道 4 条（桌面、移动、Runner、服务端镜像/quickstart）全部核对；可观测性 6 项（日志、指标、健康检查、告警、集群断连、Runner 重连）；文档 7 项；许可 4 项。
- 未覆盖：CI 实际运行记录与失败率（受 API 限额约束，只能用提交历史推断）；Cargo 依赖的许可证清单（需 `cargo metadata`/`cargo-about`，本轮未跑）；真实故障注入；容量压测。

## 检查点与状态

| 编号 | 检查点 | 状态 | 证据 |
|---|---|---|---|
| OR-01 | 发布门禁完整且标签前全量运行 | PASS（静态） | build.yml:822 `release.needs: [checks, preview-domains, storage, backends, e2e, desktop, runner-linux-arm64, runner-services, mobile]` |
| OR-02 | 服务端镜像发布受同一门禁约束 | FAIL（静态确认） | server-image.yml:8 只要 `tags: ["v*"]` 就触发，与 build.yml 无依赖；:148 同时推送 `$IMAGE:$RELEASE_TAG` 和 `$IMAGE:latest`；ADR.md:1430 记录过 v0.11.1-alpha 发布失败但 GHCR 镜像已推出 |
| OR-03 | 稳定版与预发布通道分离 | FAIL（静态确认） | build.yml:882 `prerelease: ${{ contains(github.ref_name, '-') }}`（只有标签有区分）；desktop/tauri.conf.json:66 `"includePrereleases": true` 写死；desktop/src/updater.rs:89-92、desktop/src/mobile_update.rs:33-36 按配置决定是否接收预发布版本；scripts/quickstart.sh:156-172 按 releases.atom 取最新的已签名版本，不区分预发布；compose.yaml:4 默认使用 `ferry-server:latest` |
| OR-04 | alpha 客户端在 1.0.0 发布后的行为 | PASS（迁移方向），见 DEF-OR-02 | semver 规则下 1.0.0 > 0.17.1-alpha；updater.rs:92 `version <= current` 会被过滤；includePrereleases=true 时稳定版 1.0.0 能通过筛选，alpha 桌面/移动端会升级到 1.0.0。Runner 按服务端版本升级，只升不降（crates/server/src/hosts/runner/updates/policy.rs:40-47 `older_version`） |
| OR-05 | 写死的 `-alpha` 字符串 | 部分 | 产品版本只集中在 Cargo.toml:6、package.json:3、desktop/Cargo.toml:3、desktop/tauri.conf.json:4，未写进 UI 代码。仍有残留：README.md:14 写着“alpha pre-release”；docs/guides/compose-quickstart.md:23、:118 的示例版本是 `v0.1.0-alpha.29`；marketplace/index.json:312 等处 `ferry: 0.3.0-alpha.18` 是验证记录；src/features/hosts/HostTerminal.tsx:26 的旧版正则是兼容逻辑，可以保留 |
| OR-06 | 升级门禁覆盖现场版本 | FAIL（静态确认） | build.yml:300-316 从 `v0.1.0-alpha.1` 升级，:289 从 `v0.1.0-alpha.34` 升级；runner-services.yml:130 `RUNNER_UPGRADE_FROM: v0.8.1-alpha`。没有一项从生产所用的 v0.16.7-alpha 或最新发布的 v0.17.1-alpha 升级到候选版本（另见 sql-upgrade 专项） |
| OR-07 | 集群/HA 验收是否属于发布门禁 | 部分 | build.yml:505-523 在 e2e(build-ui) 中运行 `scripts/test-cluster.mjs`，覆盖 NATS leader 停机、SQL 停机、S3 停机（test-cluster.mjs:121-132、:233-256）；`ha-topology-acceptance.yml`、`pxc-acceptance.yml`、`ferry-dependency-acceptance.yml` 只能手动触发或在 ci/* 分支运行；`deployment-ha.yml` 按路径在 main 上触发，不在标签门禁内 |
| OR-08 | 结构化日志 | 部分 | crates/server/src/main.rs:117-123 使用 `tracing_subscriber::fmt()` 文本格式，没有 JSON 输出选项；cluster.rs:51-56 的诊断带静态字段 transport/phase/reason 并已脱敏；全仓找不到 request-id/trace-id 中间件（`git grep -i "x-request-id\|TraceLayer\|SetRequestId"` 无命中） |
| OR-09 | 指标导出 | FAIL | 没有 Prometheus/OpenTelemetry（`git grep -il "prometheus\|opentelemetry\|otlp" crates` 只命中 blueprint 应用模板）；platform_monitor.rs:1 只提供界面内的 HTTP/SQL 观测，存在库里，没有外部导出 |
| OR-10 | 健康/就绪检查 | 部分 | main.rs:351 `/api/status`、:605-614 固定返回 `"ok": true`，不检查 DB 和 NATS；Dockerfile:72-73 与 compose.production.yaml:39-44 以它作健康检查，因此只能说明进程存活，不能说明服务就绪 |
| OR-11 | 平台自身故障告警 | FAIL | 现有告警针对用户的应用和主机（crates/server/src/monitoring/）；platform_monitor 中没有 alert 引用；NATS 断连只记 warn 日志（cluster.rs:624-627、:1158-1160），没有计数指标，也没有告警。T84 的“约 3% 首次握手失败”是靠人工查日志得出的 |
| OR-12 | NATS 断连与 Runner 重连 | PASS（静态） | async-nats 默认自动重连；断连时 rpc 快速返回 503 `runner.clusterUnavailable`（cluster.rs:38-43、:624）；Runner 主连接按 1/3/5/10/15/30s 退避加抖动重连（runtime.rs:395-401）；会话拨号按 0.3/1/2/4s 重试（session.rs:24-27，a60e8ce0）；Agent 20s ping、75s 判定失联（session.rs:305-308）。初次连接 NATS 不重试（cluster.rs:472-476），靠 compose 的 `depends_on: service_healthy` 兜底 |
| OR-13 | SLO/可用性目标 | FAIL | docs/README/ADR 中找不到 SLO、P95/P99、RTO/RPO；compose-quickstart.md:146 明确说明“不是跨宿主机高可用方案” |
| OR-14 | 容量/性能数据 | FAIL | 只有 scripts/chat-perf.mjs（第 1 行注明 “Not part of CI”，无阈值）和 test-yaml-editor-performance.mjs（build.yml:492，只做功能断言，没有时延预算）；没有服务端负载或容量测试，也没有记录过数值 |
| OR-15 | CI 健康 | 部分 | 见下节 |
| OR-16 | 安装/升级/备份文档 | PASS（单机） | compose-quickstart.md:111-136 记录了升级、自动 dump 备份和回滚命令；README.md:14、:83 提到主密钥备份 |
| OR-17 | 集群部署/运维手册 | FAIL | docs/guides 中没有多节点、NATS 集群部署指南（只有 README.md:81 一段）；生产实际使用集群模式；README.md:142 的 Runner 运维指向 docs/plans/t16-runner-lifecycle.md（是计划文档，不是指南） |
| OR-18 | 支持矩阵 | 部分 | README.md:73 写“MySQL 8+ and PostgreSQL”，但 CI 只测 mysql:8.4 和 postgres:17（build.yml:142、:151）；PG 没写最低版本；没有 OS/浏览器矩阵 |
| OR-19 | 支持期/EOL 与安全披露 | FAIL | 仓库根目录没有 SECURITY.md，也没有 EOL/LTS 文字；README.md:150 让用户通过公开 Issues 报告问题，没有私密漏洞通道 |
| OR-20 | 变更记录与已知问题 | 部分 | docs/releases 有 24 份说明，但只有 2 份提到 known issue/limitation；9 份（v0.10.12–v0.15.1）没有升级小节；docs/README.md:13-18 的版本目录停在 0.10.x；候选的 33 个提交还没有发布说明；没有 CHANGELOG 汇总 |
| OR-21 | 许可证与目标人群 | 待决 | LICENSE.md 为 PolyForm Noncommercial 1.0.0；README.md:148 规定商业使用需另行取得许可，但没有公布商业许可渠道 |
| OR-22 | 第三方许可证义务 | 部分 | sandbox-seccomp.LICENSE 是 Apache-2.0 全文，但没有 Moby NOTICE，也没有修改声明（Apache §4(b)(d)）；docs/reference/avatar-artwork-notices.md 列出了 CC BY 4.0 署名；发布资产、桌面安装包和镜像里没有汇总第三方许可证；仓库中没有 cargo-about/cargo-deny/license-checker，也没有 `cargo audit`/`npm audit` 门禁。npm 直接依赖为 MIT 36、Apache-2.0 2、ISC 2、MPL-2.0/Apache-2.0 1、MIT+CC-BY-4.0 2，没有 GPL/AGPL |
| OR-23 | n8n 参考数据 | PASS（低风险） | docs/reference/n8n-2.45.7/ 只有自行整理的节点清单和统计（5 个文件），不含 n8n 源码 |

## CI 健康（由提交历史推断）

- 最近 150 个提交（2026-12-04 至 12-10）中，`ci:`/`test:` 类提交有 16 个。2026-11-10 以来共 584 个提交，其中 79 个为 `ci`/`test`，约 20 个是明确的稳定性修复（等待、竞态、配额、超时）。有 cherry-pick 重复，例如 394d7202/ce7e97ff、0a310a34/7168dff4。
- 反复出现的不稳定区域：
  1. 镜像仓库配额：372e8256、52d76bc1/fea6166b、b23e3d37；build.yml 中 e2e 的 env 注释也提到 mirror.gcr.io 每分钟配额。
  2. 时序固定等待：394d7202 租约续期等待 75ms、f9fb66d5 沙箱语法检查、ed5193ce 饥饿检查、dbd1d437 调度器。
  3. 部署/NATS/Swarm：40784c3f、3fd229a1、1aae286d，以及 ADR.md:496 记录的 Swarm 夹具竞态重跑。
  4. 浏览器验收等待：a95b2256、12481084、829208f5、0714db07、108ee361、8d09168c。
  5. 作业时长或容量：6a5be59d、0a310a34（runner 分轮）、b23e3d37（macOS 容量）；MEMORY T4 提到 Android 首次超时后重跑。
  6. MEMORY T3 记录 e2e-build-ui 色相断言失败，判为偶发且未修。
- 修复方式多为改成条件等待，未放宽断言，方向正确。但目前没有失败率、重跑次数这类数据，“主干连续全绿”无法验证。
- 本轮本地门禁（evidence/gates-summary.txt）中 vitest 失败 3 项，都是 Windows 原生 PowerShell 命令解析测试（RunnerConnection、resource-i18n）。CI 的 `checks` 在 ubuntu 上运行，这类 Windows 专属断言可能不在 CI 门禁内。属于待证伪线索，交由代码/门禁专项确认。

## 已核实发现

- **DEF-OR-01（S1，发布工程）没有稳定通道，1.0 之后的预发布版会推送给稳定用户。** tauri.conf.json:66 将 includePrereleases 写死为 true；quickstart.sh:156-172 自动选取最新版本，包括预发布；server-image.yml:148 对每个 `v*` 标签都移动 `latest`；compose.yaml:4 默认使用 latest。后果：发布 1.0.0 后，任何 1.1.0-alpha 都会被桌面端、移动端、quickstart 和 latest 镜像当作更新。建议：1.0 构建设为 includePrereleases=false（或在运行时选择通道）；quickstart 默认跳过带 `-` 的版本；预发布标签不移动 latest；补 select_release 在 1.0.0 当前版本下遇到 1.1.0-alpha 的用例。置信度：高。
- **DEF-OR-02（S2，发布工程）服务端镜像绕过发布门禁。** server-image.yml 在推送标签时独立运行，只做镜像冒烟测试（:81）就发布版本镜像并移动 latest；版本镜像不可重指（ADR.md:1430 已发生过）。建议：改为在 build.yml 的 release 成功后触发（workflow_run，或合并为 needs），或者延后移动 latest。置信度：高。
- **DEF-OR-03（S1，升级与数据，与 sql-upgrade 专项同因）升级门禁不覆盖现场版本。** 见 OR-06。置信度：高。
- **DEF-OR-04（S2，运行与可观测）平台自身没有指标和告警，健康检查只表示进程存活。** 见 OR-09、OR-10、OR-11。T84 这类集群连接失败只能事后翻日志。置信度：高。
- **DEF-OR-05（S2，运行与可观测）没有 SLO，也没有容量数据。** 见 OR-13、OR-14。置信度：高。
- **DEF-OR-06（S2，文档与支持）缺少安全披露通道、支持期/EOL、集群运维手册，支持矩阵与 CI 不一致。** 见 OR-17、OR-18、OR-19。置信度：高。
- **DEF-OR-07（S3，文档）发布说明与目录不完整。** 见 OR-05、OR-20。置信度：高。
- **DEF-OR-08（S3，许可）第三方声明不完整。** 见 OR-22。置信度：中，因为 Cargo 依赖清单未扫描。
- **待决-OR-A（许可与合规）PolyForm Noncommercial 与“生产 1.0”的目标人群冲突。** 企业内部运维属于商业使用，按此许可证不被允许，而仓库没有商业许可的获取方式。需要产品决策：明确 1.0 面向非商业用户，或者提供商业许可/双许可。置信度：高。
- **待决-OR-B** 候选比已发布版多 33 个提交，`MEMORY.md` 中 T62–T84 大多为“待验证”，T67/T71/T72/T80 注明“未浏览器点测”，T84 需要生产部署并升级 Runner 后复查。1.0 候选不宜直接包含这批未验收功能。

## 维度结论（本专项部分）

| 维度 | 状态 | 要点 |
|---|---|---|
| 核心功能与稳定性（CI 部分） | 部分满足 | 门禁完整、修复方向正确，但约 20 个稳定性修复每月，缺少失败率数据；候选的主干 CI 结果未知 |
| 运行与可观测 | 不满足 | 没有指标、自身告警、SLO 和容量数据；集群断连能自动恢复，这部分满足 |
| 发布工程 | 不满足 | 稳定/预发布通道没有分离（阻断）；镜像绕过门禁；签名、校验和、SBOM、cosign 已具备 |
| 文档与支持 | 部分满足 | 单机安装、升级、备份文档较好；缺少安全披露、EOL、集群手册、准确的矩阵 |
| 许可与合规 | 待决 | 非商业许可与正式版目标人群之间需要产品决定；第三方声明需补齐 |

建议路径：先发 `1.0.0-rc` 或 beta 收敛。退出条件：通道分离已实现并测试；镜像发布挂到门禁之后；从 v0.16.7/v0.17.1 带数据升级进入门禁；补 `/api/ready` 与基础指标；补 SECURITY.md、支持期和集群手册；许可证决策完成；主干连续 N 次全绿且无重跑记录。
