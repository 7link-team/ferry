# 05 执行记录

| 项 | 内容 |
| --- | --- |
| 源提交 | `bac200962b4f1eef59163cf1f376e015f29b822b`；工作区仅 `.gitignore`、`MEMORY.md`、技能目录改动，不影响构建 |
| 环境 | Windows 11 Enterprise 10.0.26300；本地 Rust/Node；4291 开发服务器在门禁期间停止，结束后重启 |
| 开始 | 2026-12-10T10:24:12+08:00 |

| 批次 | 命令 | 退出码 | 耗时 | 输出 |
| --- | --- | --- | --- | --- |
| 1 | `cargo fmt --all -- --check` | 0 | 6 s | [gate-fmt.log](evidence/gate-fmt.log) |
| 2 | `python scripts/generate-platform-tools.py --check` | 0 | 17 s | [gate-platform-tools.log](evidence/gate-platform-tools.log) |
| 3 | `npm run typecheck` | 0 | 20 s | [gate-typecheck.log](evidence/gate-typecheck.log) |
| 4 | `npm test` | 1 | 123 s | [gate-vitest.log](evidence/gate-vitest.log)：180 文件，1251 通过，3 失败，1 跳过 |
| 4r | `npx vitest run src/features/hosts/RunnerConnection.test.tsx src/app/tests/resource-i18n.test.tsx` | 0 | — | [gate-vitest-rerun.log](evidence/gate-vitest-rerun.log)：36 通过，1 跳过 |
| 5 | `npm run build` | 0 | 165 s | [gate-build.log](evidence/gate-build.log) |
| 6 | `cargo test --workspace --locked` | 0 | 1091 s | [gate-cargo-test.log](evidence/gate-cargo-test.log)：8 个二进制，1781 通过，0 失败，30 忽略 |
| 7 | `cargo check --workspace --all-targets --locked` | 0 | 92 s | [gate-cargo-check-all.log](evidence/gate-cargo-check-all.log) |
| 审计 | 四路只读审计（子代理），主核验者复核关键结论 | — | — | [audits/](audits/) |

重试与环境：批次 4 的失败用例均为启动原生 PowerShell 的测试，全量并行时超过 5 s/20 s 超时；单独运行全部通过，判为环境负载导致的波动（DEF-012），不影响业务结论。

未执行：CI 工作流（候选未推送）、浏览器端到端、多数据库、`cargo audit`（未安装，未擅自安装）、压测与故障演练（未授权）。
