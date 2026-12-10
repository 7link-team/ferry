# S3 低

| 编号 | 缺陷 | 证据 | 建议 | 来源 |
| --- | --- | --- | --- | --- |
| DEF-010 | 到期规则「每个到期日只触发一次」只在应用层先查后插，`work_item_rule_runs_once` 非唯一索引。调度有领导租约，重复触发仅在手动运行与定时任务重叠或租约交接时可能（待证伪） | `migration/work_item_automation.rs:88-92`；`collaboration/automation.rs:936-945` | 对有触发键的运行加唯一约束或在事务内占位 | sql-upgrade、product-coverage；主核验者复核调度租约 `scheduler/api.rs:104` |
| DEF-011 | zh-TW 含简体字 185 处；ja/ko/ms 约 136 个键仍为英文（均为基线前既存） | `src/shared/i18n/locales/monitoring.json:10-13`；`crates/server/src/i18n/monitoring-zh-TW.json:3` | 补译并在 i18n 测试中检查简体字 | product-coverage |
| DEF-012 | 调用真实 Windows PowerShell 的 3 个 vitest 用例在全量并行时超时，单独运行通过 | [gate-vitest.log](../evidence/gate-vitest.log)、[gate-vitest-rerun.log](../evidence/gate-vitest-rerun.log) | 给这些用例单独超时或串行组，避免本地门禁假红 | 本轮执行 |
| DEF-013 | 24 份发布说明仅 2 份有已知问题、9 份无升级小节；`docs/README.md` 版本目录停在 0.10.x；残留 alpha 示例 | `docs/README.md:13-18`；`README.md:14` | 发布说明模板固定「升级」「已知问题」 | operations-release |
| DEF-014 | 生产 compose 默认 `FERRY_SECURE_COOKIE=false` 并绑定 `0.0.0.0`，无 HSTS，变量无文档 | `compose.production.yaml:19,24` | 生产默认安全 Cookie，文档说明反向代理 | api-security |
| DEF-015 | API 令牌可创建为永不过期 | `accounts/api_tokens.rs:153-155` | 默认有效期或由管理员策略限制 | api-security |
| DEF-016 | 测试计划与测试结果列表无分页上限，结果随运行增长 | `collaboration/testing.rs:859-866,1163-1169` | 走共享分页信封 | sql-upgrade |
| DEF-017 | 加密密钥注释称无密钥拒绝启动，代码实际在数据库旁生成密钥文件 | `vault.rs:11-13` 对 `:60-77` | 修正注释并在备份文档写明密钥文件 | api-security |
| DEF-018 | 第三方许可声明不完整（seccomp 无 NOTICE/修改声明，发布制品无第三方许可汇总） | `sandbox-seccomp.LICENSE` | 生成第三方许可清单随制品发布 | operations-release |
| DEF-019 | 新协作接口偏离资源约定：10 个动词路径、14 个连字符伪资源，子列表只返回 `{items}`；架构文档自相矛盾 | `collaboration/mod.rs:56-59,117,182-183`；`collaboration/api.rs:581` | 定稳定面前统一或在文档中登记例外 | api-security |
