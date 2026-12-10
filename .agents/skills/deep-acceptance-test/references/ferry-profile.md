# Ferry 项目专项

目标是本仓库（Ferry）时使用。以下是仓库现行事实，执行前以当前文件为准复核。

## 规则来源

- 先读 `AGENTS.md`（含页面与功能设计评审门槛、响应式契约、交付格式）、`ADR.md`、`MEMORY.md` 顶部「当前事项清单」和 `docs/architecture/platform-product-and-technical-design.md`（资源接口、列表信封、共享列表与表单组件的权威定义）。发布说明在 `docs/releases/`。
- 版本号：预发布 `vX.Y.Z-alpha`，1.0 收敛期 `vX.Y.Z-beta`，正式版 `vX.Y.Z`，都不加 `.n`（ADR「1.0 readiness decisions」）；只给主干 CI 全绿的提交打标签；GHCR 版本镜像不可重指，已推的标签不能移动。

## 组件与兼容面

| 组件 | 位置 | 兼容关注点 |
| --- | --- | --- |
| 服务端 | `crates/server`（axum，原生 SQL 经 `db.rs`，迁移在 `migration.rs`） | 已发布迁移由 `crates/server/migration.lock` 锁定；多数据库方言；集群模式经 NATS |
| 代理 Runner | `crates/runner` | 与服务端经 `crates/protocol` 通信；混合版本、断线重连、会话拨号重试 |
| 协议 | `crates/protocol` | 两端共用，帧类型不得复制到单侧 |
| 前端 | `src`（React/TS），构建产物嵌入服务端 | i18n 六种语言（en、zh-CN、zh-TW、ja、ko、ms）；不使用 `<form>` |
| 桌面／移动 | `desktop`（Tauri，服务端作 sidecar）、移动客户端 | 自动更新清单 `latest.json`、`runner-update.json` 及签名 |

资源接口统一为 `/api/workspaces/{workspace}/{resource}`，返回共享列表信封，由工作区提取器限定范围，不接受客户端传入的 `workspace_id`。仓库**没有 OpenAPI 规范**：接口契约核对改为服务端路由注册、前端 API 客户端、架构文档三方对账，并把缺少机器可读契约记为发布准入的缺口。

## 门禁与测试入口

- 本地基本门禁（仓库根目录）：`cargo fmt --all -- --check`、`cargo check --workspace --all-targets`、`cargo test --workspace --locked`、`npm run typecheck`、`npm test`、`npm run build`、`python scripts/generate-platform-tools.py --check`。
- CI：`.github/workflows/build.yml`（checks、preview-domains、backends、e2e 测试矩阵、desktop、runner、mobile、release）及 `sandbox-container.yml`、`server-image.yml`、`mobile-client.yml`、`deployment-ha.yml`、`storage.yml`、`database-monitor.yml`；手动扩展套件在 `extended-acceptance.yml`（pipeline-editing、dependencies、ha-topologies、pxc、desktop-updater）。打标签前查看该提交上的全部运行。
- 场景测试在 `scripts/test-*.py|mjs|sh`：升级 `test-upgrade.py`、`test-runner-upgrade.py`、`test-updater.py`；平台 `test-platform.py`；多后端 `test-backends.sh`；界面 `test-*-ui.mjs`（列表高度 `test-list-fill-ui.mjs`）。

## 本机执行注意

- Windows：`python3` 是应用商店占位程序，用 `python`；Git Bash 的 curl 会损坏中文请求体，`test-backends.sh` 在本机不可用，可直接运行对应 Python 脚本。
- 前端在构建时嵌入：先 `npm run build` 再 `cargo build -p ferry-server`。运行中的服务端会锁住 `target/debug/ferry-server.exe`，构建前先停止。
- 本地开发服务端：`FERRY_DATA_DIR=data/dev-backend FERRY_BIND=0.0.0.0:4291 ./target/debug/ferry-server`。不要对生产实例做写操作或压测。
- 不保存或输出用户的本地登录凭据；测试账号使用脚本自建的合成账号。
