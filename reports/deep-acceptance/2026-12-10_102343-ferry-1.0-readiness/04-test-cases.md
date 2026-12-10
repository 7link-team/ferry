# 04 本轮用例

本轮以门禁与审计为主，用例为门禁级检查点。产品闭环用例沿用项目既有脚本（映射见 [产品覆盖审计](audits/product-coverage.md) §2），本轮未在候选上执行浏览器用例。

| TC | RC/AC | 方法 | 命令／检查 | 独立预期 | 实际 | 结果 |
| --- | --- | --- | --- | --- | --- | --- |
| TC-G01 | RC-01 | 自动 | `cargo fmt --all -- --check` | 退出码 0 | 0 | PASS |
| TC-G02 | RC-01 | 自动 | `python scripts/generate-platform-tools.py --check` | 生成物无漂移 | 0 | PASS |
| TC-G03 | RC-01 | 自动 | `npm run typecheck` | 0 | 0 | PASS |
| TC-G04 | RC-01 | 自动 | `npm test` | 全部通过 | 3 失败（超时），单独复跑通过 | FAIL（波动，DEF-012） |
| TC-G05 | RC-01 | 自动 | `npm run build` | 0 | 0 | PASS |
| TC-G06 | RC-01 | 自动 | `cargo test --workspace --locked`（含 migration_lock） | 0 失败 | 1781 通过／0 失败／30 忽略 | PASS |
| TC-G07 | RC-01 | 自动 | `cargo check --workspace --all-targets --locked` | 0 | 0 | PASS |
| TC-G08 | RC-01 | CI | build.yml 等全部工作流 | 全绿 | 候选未推送 | NOT_RUN |
| TC-I01 | AC-37 | 脚本 | [scripts/i18n_audit.py](scripts/) 前后端六语言 | 无缺键空值 | 缺键 0；简体残留与未译见 DEF-011 | PASS（完整性）／FAIL（质量，S3） |
| TC-R01 | RC-06 | 静态 | 更新通道配置与筛选代码 | 正式用户只收稳定版 | 固定含预发布 | FAIL（DEF-001） |
| TC-R02 | RC-02 | 静态 | 升级测试起点 | 含现网版本 | 仅 alpha.1/alpha.34/v0.8.1 | FAIL（DEF-002） |
| TC-S01 | RC-05 | 静态 | 工作区路由授权 460/460 | 每个写操作有服务端权限检查 | 成立 | PASS |
| TC-S02 | RC-05 | 静态 | Agent 权限收敛 | 不超过调用成员 | 成立 | PASS |
| TC-S03 | RC-05 | 工具 | `npm audit --omit=dev` | 无未处置 high | 4 high | FAIL（DEF-005） |
| TC-S04 | RC-05 | 工具 | `cargo audit` | 运行 | 未安装 | NOT_RUN |
| TC-O01 | RC-07 | 静态 | `/api/status` 是否检查依赖 | 就绪检查 DB/NATS | 固定 ok | FAIL（DEF-004） |
