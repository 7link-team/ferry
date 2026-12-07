# 旧 Go 项目纳入 · A 批（账号安全与工程门禁）

状态：用户 2026-12-07 批准（“you call 都要”）。来源：7link-platform 对比结论（MEMORY.md T36）。

## 意图
下线旧 Go 项目 7link-platform 前，把 Ferry 缺失且投入小的能力补上：账号自助安全、运维兜底、供应链与迁移门禁。

## 范围
1. **个人 API Token**：权限等同本人在该工作区的权限；可选过期；明文仅创建时显示一次；只存哈希（复用 `tokens.rs` 指纹）；可撤销；记录最后使用时间。请求头 `Authorization: Bearer`，不经过会话 Cookie。
2. **登录会话列表**：本人可见设备（User-Agent 摘要）、IP、创建/最后活跃时间、当前会话标记；可撤销单个会话、可“退出其他所有设备”。撤销同时作废对应刷新令牌。
3. **忘记密码**：邮件发 6 位重置码（Claude 的取值：复用现有 `email_codes` 验证码机制与限流，id 前缀 `reset:`，不另做链接），30 分钟有效、单次使用、最多试错 5 次、只存哈希；重置成功后该账号所有会话与刷新令牌作废。未配置平台邮件时登录页不显示入口。无论邮箱是否存在，接口返回相同结果（防枚举），并受现有登录限流约束。
4. **密码历史**：禁止复用最近 5 次密码（修改与重置都校验），历史只存 Argon2 哈希。
5. **运维命令**：`ferry-server admin reset-password <邮箱>`（新密码从 stdin 读取，作废该账号会话）。仅服务器本机执行，不开 HTTP 接口，执行写入 activity 审计。
   **主密钥轮换（调整）**：原定 `rewrap-vault` 需要逐一登记约 20 处加密字段及其绑定的 AAD，漏登一处即导致数据永久不可读，风险高于收益。改为密钥环：新增 `FERRY_MASTER_KEY_PREVIOUS`（逗号分隔的旧密钥），加密只用当前密钥，解密依次尝试当前与旧密钥。轮换=设新密钥、旧密钥放入 PREVIOUS；旧密文在下次被写入时自然换成新密钥。全量重加密不做。
6. **镜像签名**：`server-image.yml` 开启 SBOM 与 provenance，按 digest 用 cosign keyless 签名；从下一个标签生效，已发布镜像不动。
7. **迁移锁**：CI 校验已发布迁移未被修改。锁文件记录每个迁移（按迁移名）的源码哈希；新增迁移须同时更新锁文件，修改已有条目 CI 失败。
8. **Runner 上报 Skill/MCP 名称**：`Probe` 新增 `skills`、`mcp_servers` 名称列表（`serde(default)`，旧 Runner 兼容），只读名称不读内容；主机详情页展示。

## 不做
SSO、Passkey、出站 Webhook、预算（B 批，暂缓）；短信登录；SCIM；审计哈希链。

## 约束
- 只新增表/列，无历史数据改写；老版本可直接升级；SQLite/MySQL/PostgreSQL 三库迁移测试覆盖。
- 文案 zh-CN/en-US/ms-MY 齐全；页面满足 Desktop/Pad/Phone 响应式契约。
- 默认值（30 分钟、5 次）为 Claude 的取值，用户可改。

## 方案选择
逐项沿用 Ferry 现有机制（`tokens.rs` 指纹、`accounts/mail.rs` 发信、`session_policy`、`vault.rs`），不引入 Go 版的通用 step-up 框架与 IAM 分层；理由：A 批目标是补缺口，不是重构账号体系。

## 留给实现者
表结构命名、Token 前缀格式、锁文件格式与 CI 脚本位置、会话设备摘要的解析方式。
