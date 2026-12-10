# 已通过

| 编号 | 验证层 | 依据 | 关键观察 | 证据 | 局限 |
| --- | --- | --- | --- | --- | --- |
| TC-G01 | 本地自动 | AGENTS.md §12 | fmt 无差异 | [gate-fmt.log](../evidence/gate-fmt.log) | — |
| TC-G02 | 本地自动 | 生成物规则 | platform-tools 无漂移 | [gate-platform-tools.log](../evidence/gate-platform-tools.log) | — |
| TC-G03 | 本地自动 | AGENTS.md §12 | 类型检查通过 | [gate-typecheck.log](../evidence/gate-typecheck.log) | — |
| TC-G05 | 本地自动 | AGENTS.md §12 | 前端构建通过 | [gate-build.log](../evidence/gate-build.log) | — |
| TC-G06 | 本地自动 | AGENTS.md §12 | 1781 通过、0 失败，含迁移锁 | [gate-cargo-test.log](../evidence/gate-cargo-test.log) | SQLite；MySQL/PostgreSQL 需 CI |
| TC-G07 | 本地自动 | CI 同款 | 全目标检查通过 | [gate-cargo-check-all.log](../evidence/gate-cargo-check-all.log) | — |
| TC-S01 | 静态全量 | 资源约定 | 工作区写操作均有服务端权限检查；非成员 404 | [api-security](../audits/api-security.md) | 静态，未实跑越权用例 |
| TC-S02 | 静态 | 安全参考 | Agent 权限为调用者与角色交集，去管理员 | [api-security](../audits/api-security.md) | 静态 |
| TC-I01（完整性） | 脚本 | i18n 规则 | 前后端无缺键空值 | [product-coverage](../audits/product-coverage.md) | 未查语义质量 |
