# S2 中

每条的完整证据在对应审计页。静态确认均由主核验者抽查关键行。

| 编号 | 缺陷 | 证据 | 影响 | 建议 | 来源 |
| --- | --- | --- | --- | --- | --- |
| DEF-003 | 版本镜像在打标签时独立发布并移动 `latest`，不等待 Build and release 门禁 | `server-image.yml:6-8`（仅 `push: tags`），`:148`；ADR 记录 v0.11.1-alpha 发布失败但镜像已推 | 失败版本的镜像成为默认部署 | 镜像发布挂到发布作业之后，或先推版本镜像、发布成功后再移动 `latest` | operations-release |
| DEF-004 | 健康检查只报进程存活；平台自身无指标导出、无告警 | `crates/server/src/main.rs:351`、`:605-614` 固定 `ok: true`；NATS 断连只记 warn（`cluster.rs:624`、`:1158`） | 数据库或 NATS 故障时编排仍判健康；T84 类问题只能人工翻日志 | 增加就绪检查（DB、NATS），基础指标与断连计数 | operations-release |
| DEF-005 | 无漏洞披露渠道；CI 无依赖扫描；`npm audit` 4 high 未处置 | 仓库无 SECURITY.md；`package.json:28-29,48` | 漏洞只能走公开 Issue；已知高危依赖无记录 | SECURITY.md；CI 加 `npm audit`/`cargo audit` 或 `cargo-deny`；逐条记录可达性 | api-security |
| DEF-006 | 对外 API 无机器可读契约、版本前缀和弃用策略，个人 API 令牌已开放给外部脚本 | `accounts/api_tokens.rs:23,47-90` | 1.0 后任何接口调整都可能破坏用户脚本 | 先定稳定面（D-02），生成 OpenAPI 并在 CI 对比基线 | api-security |
| DEF-007 | 备份恢复无演练；SQLite/桌面、JetStream、应用文件不在备份范围 | `docs/guides/compose-quickstart.md:111-146`；`scripts/test-quickstart.sh:59` 用替身 | 升级失败时恢复不确定 | 写备份恢复手册并加恢复演练测试 | sql-upgrade |
| DEF-008 | Server 与 Runner 只比较固定协议版本，无能力协商，混合版本窗口未声明 | `crates/protocol/src/lib.rs:45-46`；`hosts/runner/transport/mod.rs:186-192` | 未来协议变化时旧 Runner 断开 | 声明 N-1 兼容窗口，加入能力字段与混合版本测试 | sql-upgrade |
| DEF-009 | 无 SLO、无容量与性能基线 | 文档无可用性/P95/RTO/RPO；`scripts/chat-perf.mjs:1` 不进 CI | 无法判定生产可用目标 | 定义最小 SLO 与关键接口性能基线 | operations-release |
