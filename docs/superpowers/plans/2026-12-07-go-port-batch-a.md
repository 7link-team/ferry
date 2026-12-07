# 旧 Go 项目纳入 A 批 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 补齐 Ferry 的账号自助安全（API Token、会话列表、忘记密码、密码历史）、运维兜底（重置密码 CLI、主密钥环）与工程门禁（迁移锁、镜像签名），并让 Runner 上报 Skill/MCP 名称。

**Architecture:** 全部沿用现有机制：`accounts/auth.rs` 的 `Account` 提取器扩展 Bearer Token；`email_codes` 复用为重置码；`vault.rs` 扩成多密钥；`main.rs` 的 clap `Config` 加可选子命令；迁移锁为 server crate 内的单元测试；`Probe` 加 `serde(default)` 字段。

**Tech Stack:** Rust (axum, sea-orm 迁移, clap, argon2, XChaCha20-Poly1305)，React + Vitest，GitHub Actions + cosign。

**Spec:** `docs/superpowers/specs/2026-12-07-go-port-batch-a-design.md`

## Global Constraints
- 只新增表/列，不改写历史数据；SQLite、MySQL 8.4、PostgreSQL 均可迁移（迁移写法照 `crates/server/src/migration/session_policy.rs`：`if_not_exists` / `has_column` 守卫，可重复执行）。
- 新时间字段 `xx_at` 必须配 `xx_by BIGINT NOT NULL DEFAULT 0`（0=system），时间为毫秒 i64（`db::now()`）。
- 文案全部走 i18n，zh-CN / en-US / ms-MY 三套齐全（后端 `crates/server/src/i18n`，前端 `src/shared/i18n`）。
- 页面满足 AGENTS.md 响应式契约：1366 / 900 / 390 px 无横向滚动、核心操作可达。
- 重置码 30 分钟有效、最多试错 5 次；密码历史 5 条；Token 明文只返回一次。
- 不新增第三方 Rust 依赖。

## Review Focus
1. **Token 越权**：Bearer Token 访问别的工作区、或调用 Token/会话/密码/OTP 管理接口 → 必须 403（Task 3 测试）。
2. **撤销当前会话**：在会话列表里撤销“当前会话”→ 拒绝，提示改用退出登录（Task 2 测试）。
3. **重置码枚举**：不存在的邮箱请求重置码 → 与存在时返回同样的 JSON 与状态码，且不发信（Task 4 测试）。
4. **旧 Runner**：不带 `skills`/`mcp_servers` 字段的 Probe JSON 仍可反序列化（Task 7 测试）。
5. **旧密钥密文**：用 PREVIOUS 中的旧密钥加密的值，换新主密钥后仍能解密；旧密钥格式错误时启动失败并给出明确信息（Task 5 测试）。

---

### Task 1: 账号安全数据表

**Files:**
- Create: `crates/server/src/migration/account_security.rs`
- Modify: `crates/server/src/migration.rs`（`mod` 声明 + 列表末尾 `Box::new(account_security::Migration)`）
- Modify: `crates/server/src/entities.rs`（`sessions` 加列；新增 `api_tokens`、`password_history` 模块）

**Interfaces:**
- Produces:
  - `sessions` 新列：`ip VARCHAR(64) NOT NULL DEFAULT ''`、`user_agent VARCHAR(255) NOT NULL DEFAULT ''`
  - `api_tokens`：`id BIGINT PK`、`user_id BIGINT NOT NULL`、`workspace_id BIGINT NOT NULL`、`name VARCHAR(80) NOT NULL`、`token_hash VARCHAR(64) NOT NULL UNIQUE`、`prefix VARCHAR(16) NOT NULL`（明文前 12 位，用于列表识别）、`expires_at BIGINT NOT NULL DEFAULT 0`（0=永不过期）、`last_used_at BIGINT NOT NULL DEFAULT 0`、`created_at/created_by`、`revoked_at/revoked_by`（0=未撤销）；索引 `(user_id)`。
  - `password_history`：`id BIGINT PK`、`user_id BIGINT NOT NULL`、`password_hash VARCHAR(255) NOT NULL`、`created_at/created_by`；索引 `(user_id, created_at)`。
  - entities `api_tokens::{Entity,Model,Column}`、`password_history::{...}`，`sessions::Model` 增加 `ip: String`、`user_agent: String`。

- [ ] **Step 1:** 在 `migration.rs` 现有三库迁移测试中（搜索 `fn` 名含 `migrat` 的测试）确认新迁移被执行两次不报错（幂等）；若已有通用“重复执行全部迁移”测试，跑它即可。
- [ ] **Step 2:** 实现迁移与实体。
- [ ] **Step 3:** `cargo test -p ferry-server migration` 通过。
- [ ] **Step 4:** Commit `feat(accounts): add account security tables`.

### Task 2: 登录会话列表与撤销

**Files:**
- Create: `crates/server/src/accounts/sessions.rs`（在 `accounts/mod.rs` 注册）
- Modify: `crates/server/src/accounts/auth.rs`（`start_session` 写入 ip 与截断到 255 字符的 User-Agent；`login`/`otp::login` 调用处传入）
- Modify: `crates/server/src/main.rs`（路由）
- Test: `crates/server/src/accounts/auth/tests.rs`

**Interfaces:**
- Consumes: Task 1 列。
- Produces:
  - `GET /api/profile/sessions` → `{"items":[{"id":String,"ip":String,"user_agent":String,"created_at":i64,"seen_at":i64,"current":bool}]}`，仅本人未过期会话，按 `seen_at` 倒序。
  - `DELETE /api/profile/sessions/{id}` → 204；删除该会话及其 `session_refresh_tokens`；不是本人的会话返回 404；是当前会话返回 409（`auth.session_current`）。
  - `DELETE /api/profile/sessions` → `{"revoked":n}`，删除本人除当前外的所有会话及刷新令牌。
  - `pub(crate) async fn revoke_all(conn, user_id: Id, keep: Option<Id>) -> Result<u64>` —— Task 4、Task 5 复用。

- [ ] **Step 1:** 测试 `sessions_list_and_revoke`：两个登录会话 A、B；A 列表含两项且 A `current=true`；A 删除 B → 204，B 的 Cookie 再请求 `/api/me` 为 401，B 的刷新也失败；A 删除自身 id → 409；另一用户删除 A 的 id → 404；`DELETE /api/profile/sessions` 后只剩当前。
- [ ] **Step 2:** 运行确认失败。
- [ ] **Step 3:** 实现。
- [ ] **Step 4:** 测试通过。
- [ ] **Step 5:** Commit `feat(accounts): list and revoke login sessions`.

### Task 3: 个人 API Token

**Files:**
- Create: `crates/server/src/accounts/api_tokens.rs`
- Modify: `crates/server/src/accounts/auth.rs`（`Account` 提取器：无 Cookie 且有 `Authorization: Bearer fy_pat_…` 时走 Token；`Account` 新增 `pub token_workspace: Option<Id>`，Cookie 路径为 `None`，Token 路径 `session_id` 为 `Id::from(0)`）
- Modify: workspace `Scope` 提取器（`accounts/workspace.rs` 中构造 `Scope` 处）：`token_workspace` 存在且与路径工作区不同 → 403
- Modify: `crates/server/src/main.rs`
- Test: `crates/server/src/accounts/auth/tests.rs`

**Interfaces:**
- Produces:
  - Token 明文格式 `fy_pat_` + `tokens::secret()`；存 `tokens::fingerprint(明文)`；`prefix` = 明文前 12 位。
  - `GET /api/profile/tokens` → `{"items":[{id,name,workspace_id,prefix,expires_at,last_used_at,created_at}]}`（不含已撤销）。
  - `POST /api/profile/tokens` body `{name:String(1..=80), workspace_id:String, expires_in_days:Option<u32>(1..=365)}` → `{"token":明文, ...同列表项}`；须是该工作区的有效成员。
  - `DELETE /api/profile/tokens/{id}` → 204（写 `revoked_at/by`）。
  - 认证时：未撤销、未过期、用户 active、成员资格仍有效；`last_used_at` 至多每 60 秒写一次。
  - 以 Token 认证时拒绝（403）：`/api/profile/*`、`/api/sessions*`、`/api/me/preferences` 的写操作、`/api/workspaces` 创建。实现方式：在这些处理函数里调用 `account.require_session()?`（新增方法，Token 时返回 403）。

- [ ] **Step 1:** 测试 `api_token_lifecycle`：创建 Token 后用 Bearer 调用该工作区一个只读资源接口 → 200；调用另一个工作区 → 403；调用 `GET /api/profile/tokens` → 403；撤销后 → 401；`expires_in_days=1` 并把 `expires_at` 改到过去 → 401；`expires_in_days=0` → 400。
- [ ] **Step 2:** 运行确认失败。
- [ ] **Step 3:** 实现。
- [ ] **Step 4:** 测试通过；`cargo test -p ferry-server accounts` 全绿。
- [ ] **Step 5:** Commit `feat(accounts): personal API tokens`.

### Task 4: 忘记密码与密码历史

**Files:**
- Create: `crates/server/src/accounts/password.rs`
- Modify: `crates/server/src/accounts/auth.rs`（`register`、`update_profile` 改密码处调用历史检查与记录）
- Modify: `crates/server/src/accounts/mail.rs`（抽出可复用的“发码”内部函数，入参含 id 前缀、有效分钟数、模板用途；注册流程行为不变）
- Modify: `crates/server/src/main.rs`、i18n 三语
- Test: `crates/server/src/accounts/auth/tests.rs`

**Interfaces:**
- Consumes: Task 2 `revoke_all`。
- Produces:
  - `pub(crate) async fn ensure_not_reused(conn, user_id: Id, new_password: &str) -> Result<()>`：与当前 `password_hash` 及最近 5 条历史比较，命中返回 400 `auth.password_reused`。
  - `pub(crate) async fn remember(conn, user_id: Id, old_hash: &str, by: Id) -> Result<()>`：写入旧哈希并只保留最近 5 条。
  - `POST /api/password-reset/code` body `{email}` → 总是 `{"retry_after":60,"expires_in":1800}`；仅当用户存在且 active 且平台邮件已验证时发码（id `reset:{email}`，30 分钟）；沿用 IP/邮箱限流与 60 秒冷却。
  - `POST /api/password-reset` body `{email, code, new_password}` → 204；码错误/过期统一 400 `auth.reset_code_invalid`；成功后改密码、`remember`、`revoke_all(user, None)`。
  - `GET /api/status`（或前端已读取的公开站点配置）增加 `password_reset: bool`（平台邮件已验证即为 true）。

- [ ] **Step 1:** 测试 `password_reset_flow`：不存在邮箱与存在邮箱返回相同 JSON，且不存在时无 `email_codes` 行；错误码 5 次后正确码也失败；正确码重置成功后旧会话 401、新密码可登录；重置为当前密码 → `auth.password_reused`。
- [ ] **Step 2:** 测试 `password_history_on_change`：连续改 6 次密码，第 1 次的密码可以再用，第 2–6 次的被拒绝。（测试中邮件发送使用现有测试替身，搜索 `mail` 测试里的做法。）
- [ ] **Step 3:** 运行确认失败。
- [ ] **Step 4:** 实现。
- [ ] **Step 5:** 测试通过。
- [ ] **Step 6:** Commit `feat(accounts): password reset by email code and password history`.

### Task 5: 运维命令与主密钥环

**Files:**
- Modify: `crates/server/src/main.rs`（`Config` 加 `#[command(subcommand)] command: Option<Command>`；`Command::Admin(AdminCommand::ResetPassword { email: String })`）
- Create: `crates/server/src/maintenance/admin_cli.rs`（或 `accounts/admin_cli.rs`，就近放置）
- Modify: `crates/server/src/vault.rs`（`Vault { key, previous: Vec<[u8;32]> }`；`open` 读取 `FERRY_MASTER_KEY_PREVIOUS`；`open_bytes` 依次尝试）
- Test: `vault.rs` 内单元测试；admin CLI 单元测试

**Interfaces:**
- Produces:
  - `ferry-server admin reset-password <email>`：连接同一数据库（复用正常启动的 DB 初始化，但不启动 HTTP/调度），从 stdin 读一行新密码，校验强度 + `ensure_not_reused`，写入、`remember`、`revoke_all`，写 `activity`（actor 0=system，动作 `admin.reset_password`），退出码 0；用户不存在退出码 2。
  - `FERRY_MASTER_KEY_PREVIOUS`：逗号分隔 64 位十六进制；任一格式错误启动失败，错误信息指出第几个。

- [ ] **Step 1:** 测试 `vault_reads_previous_keys`：用 key A seal，构造 current=B、previous=[A] 的 Vault 能 open；previous 为空时 open 失败；seal 总用 B。
- [ ] **Step 2:** 测试 `admin_reset_password`：内存 SQLite 建用户与会话，执行重置函数后会话被删、新密码校验通过、activity 有记录。
- [ ] **Step 3:** 运行确认失败，实现，测试通过。
- [ ] **Step 4:** 在 `docs/` 运维文档（搜索 `FERRY_MASTER_KEY` 所在文档）补充两段用法。
- [ ] **Step 5:** Commit `feat(server): admin reset-password command and master key ring`.

### Task 6: 前端 —— 账户安全与忘记密码

**Files:**
- Create: `src/app/AccountSessions.tsx`、`src/app/AccountTokens.tsx`、`src/app/PasswordReset.tsx`（+ 同名 `.test.tsx`）
- Modify: `src/app/Account.tsx`（在 OTP 区块之后挂两个新区块）、`src/app/Entry.tsx`（登录表单“忘记密码”入口，仅 `password_reset` 为 true 时显示）
- Modify: i18n 三语资源

**Interfaces:**
- Consumes: Task 2/3/4 接口。

- [ ] **Step 1:** Vitest：会话列表渲染当前会话标记且其行无“撤销”按钮；“退出其他设备”确认后调用 `DELETE /api/profile/sessions`；Token 创建后明文只在弹窗显示一次并可复制，关闭后列表只显示 prefix；重置流程两步（发码 → 填码与新密码），后端 `auth.password_reused` 错误显示在密码字段下。
- [ ] **Step 2:** 实现（手机宽度下会话与 Token 列表为卡片式）。
- [ ] **Step 3:** `npm test -- AccountSessions AccountTokens PasswordReset` 与 `npm run typecheck` 通过。
- [ ] **Step 4:** 用真实服务端 + Chromium 在 1366/900/390 px 截图三个页面，证据放 `%LOCALAPPDATA%/ferry-verification/t37/`。
- [ ] **Step 5:** Commit `feat(web): account sessions, API tokens and password reset`.

### Task 7: Runner 上报 Skill 与 MCP 名称

**Files:**
- Modify: `crates/protocol/src/agent.rs`（`Probe` 加 `#[serde(default)] pub skills: Vec<String>`、`#[serde(default)] pub mcp_servers: Vec<String>`）
- Modify: `crates/runner/src/agent/probe.rs`
- Modify: 主机详情前端（`src/app/pages/HostDetailPage.tsx` 中展示 Agent 运行时探测结果处）
- Test: `crates/protocol` 反序列化测试；`crates/runner/src/agent/tests.rs`

**Interfaces:**
- 读取来源（只取名字，排序去重，各最多 200 个，读不到为空不报错）：
  - Claude：`~/.claude/skills/*/SKILL.md` 的目录名；`~/.claude.json` 的 `mcpServers` 键名。
  - Codex：`~/.codex/skills/*/SKILL.md` 的目录名；`~/.codex/config.toml` 的 `[mcp_servers.<name>]`。
  - `~` 指执行用户的家目录（沿用 probe 现有解析执行用户的方式）。

- [ ] **Step 1:** 测试 `probe_without_skill_fields_deserializes`（旧 JSON）与 `discovers_skill_and_mcp_names`（临时家目录放 fixture：两个 skill 目录、一个无 SKILL.md 的目录、含 2 个 MCP 的配置）→ 名称正确且不含无 SKILL.md 的目录。
- [ ] **Step 2:** 运行确认失败，实现，通过。
- [ ] **Step 3:** 前端展示两组名称（空则不显示该行），Vitest 覆盖。
- [ ] **Step 4:** Commit `feat(runner): report skill and MCP server names`.

### Task 8: 迁移锁

**Files:**
- Create: `crates/server/migration.lock`（JSON：`{"<迁移名>": "<sha256>"}`）
- Create: `crates/server/src/migration/lock_tests.rs`

**Interfaces:**
- 哈希对象：`crates/server/src/migration/*.rs` 每个文件内容（按迁移名=文件名）；`migration.rs` 中每个内联迁移的 `impl MigrationTrait for X { ... }` 代码块（按 `X`）。哈希前把 `\r\n` 统一为 `\n`。
- 规则：锁中每一项都必须存在且哈希相同；源码中存在锁里没有的迁移 → 失败并打印需要追加的行。环境变量 `FERRY_UPDATE_MIGRATION_LOCK=1` 时重写锁文件（只允许追加：已有项哈希不同仍失败）。

- [ ] **Step 1:** 写测试；首次用 `FERRY_UPDATE_MIGRATION_LOCK=1` 生成锁文件。
- [ ] **Step 2:** 手动改动一个已有迁移文件的空白之外字符 → 测试失败；还原 → 通过。
- [ ] **Step 3:** 在 `AGENTS.md` 仓库约定节加一行：新增迁移需带 `FERRY_UPDATE_MIGRATION_LOCK=1` 跑一次测试更新锁文件。
- [ ] **Step 4:** Commit `test(server): lock published migrations`.

### Task 9: 镜像 SBOM、Provenance 与 cosign 签名

**Files:**
- Modify: `.github/workflows/server-image.yml`

- [ ] **Step 1:** 推送步骤 `provenance: mode=max`、`sbom: true`。
- [ ] **Step 2:** 合并多架构清单的 job：加 `permissions: id-token: write`；`sigstore/cosign-installer@v3`；对合并后的 index digest 执行 `cosign sign --yes ghcr.io/...@<digest>`；再 `cosign verify --certificate-identity-regexp 'https://github.com/.+/.github/workflows/server-image.yml@refs/tags/.*' --certificate-oidc-issuer https://token.actions.githubusercontent.com` 作为门禁。仅标签触发时签名。
- [ ] **Step 3:** 本地 `actionlint`（若可用）或 YAML 语法检查通过；真实效果在下一个标签的 CI 验证（记录到 MEMORY.md）。
- [ ] **Step 4:** Commit `ci: sign server images with cosign and attach SBOM/provenance`.

### Task 10: 全量验证

- [ ] `cargo fmt --check`、`cargo test --workspace --locked`（Windows 需把 Git `usr/bin` 放进 PATH）。
- [ ] MySQL/PostgreSQL：`compose.mysql.yaml`、`compose.postgres.yaml` 起库后跑迁移与 accounts 测试（照 `.github/workflows/build.yml:141-275` 的做法）。
- [ ] `npm test`、`npm run typecheck`、`npm run build`。
- [ ] 更新 MEMORY.md T37 证据。
