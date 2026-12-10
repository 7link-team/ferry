# 专项审计：API 契约与防御性安全

## 范围

- 对象：服务端 HTTP 路由（`crates/server/src`）、前端 API 调用（`src/**/*.ts(x)`）、架构文档第 4.3 节与第 6 节（`docs/architecture/platform-product-and-technical-design.md`）、认证/会话/令牌/密钥库、Agent 代行路径、桌面与 Runner 更新签名链、npm/cargo 依赖漏洞。
- 方法：静态走查和结构化盘点，加上现有控制测试的定位。本轮没有运行服务端，没有做在线探测，也没有使用攻击载荷。没有执行 cargo build/test/check。
- 排除：移动端原生更新链、Runner 协议帧安全、holes 代理细节和工作流 HTTP 节点的 SSRF 面。最后一项列为待证伪线索。

## 版本

- 候选：本地 `main` @ `bac20096`
- 基线：`v0.17.1-alpha` @ `93c8f5c9`。两者相差 33 个提交、125 个文件，新增 25 893 行。
- 本轮变化面：collaboration 路由字符串从 37 增至 73（`crates/server/src/collaboration/mod.rs`），monitoring 路由从 5 增至 8。新增能力包括测试用例/计划、自动化规则、路线图、报表、证书监控。

## 检查点与覆盖分母

| 编号 | 检查点 | 分母 | 方法 | 结果 |
| --- | --- | --- | --- | --- |
| API-01 | 机器可读契约（OpenAPI） | 1 | 查仓库 | FAIL：不存在 |
| API-02 | 服务端路由全量盘点 | 542 个静态生产 operation，另有 27 个资源的导出/导入路由在运行时生成 | 脚本解析 `.route(` 并排除测试模块 | PASS：已盘点 |
| API-03 | 前端调用 → 服务端存在性 | 227 个归一化路径模板 | 静态抽取模板字符串，与路由对账 | PASS：0 个真实缺失，15 个候选均为误报 |
| API-04 | 是否符合 `/api/workspaces/{workspace}/{resource}` 约定 | 542 | 路径分类 | 部分：82 个工作区外 operation 全部有依据。工作区内有 10 个动词尾路径、14 个连字符伪资源 |
| API-05 | 是否有客户端传入的 workspace_id | 全部 Deserialize 结构体和 Query 读取 | 脚本加 grep | PASS：工作区路由内为 0 |
| API-06 | 列表信封 `{items,total,page,page_size}` | collaboration 抽样 7 个列表 | 走查 | 部分：主列表合规，子集合只返回 `{items}` |
| SEC-01 | 工作区 handler 是否在服务端做权限检查 | 460 个工作区 operation | 脚本定位 handler 函数体中的 `require`/`authorize`，未命中的逐条人工复核 | PASS（见证据 E3） |
| SEC-02 | 新模块全量（collaboration/testing/automation/monitoring） | 104 个 operation | 全量逐条 | PASS |
| SEC-03 | 跨工作区、角色升级、无会话、PAT 越界 | 4 类策略 | 走查加现有测试定位 | PASS |
| SEC-04 | Agent 代行是否超过成员权限 | dispatch 调用点 16 个；`current_agent()` 检查共 23 处、分布在 15 个文件 | 走查 | PASS |
| SEC-05 | 密码、会话、PAT、CSRF、Cookie、登录限流 | — | 走查 | PASS，另有 S3 加固项 |
| SEC-06 | 凭据静态加密与日志泄露 | — | 走查加 grep | PASS，另有 S3 文档矛盾 |
| SEC-07 | 桌面与 Runner 更新签名链 | 2 条链，加服务端镜像 | 走查 | PASS |
| SEC-08 | npm 依赖漏洞 | 513 个生产依赖 | `npm audit --omit=dev --json` | FAIL：4 个 high 未处置 |
| SEC-09 | cargo 依赖漏洞 | — | `cargo audit --version` | NOT_RUN：命令不存在，按约束未安装 |
| SEC-10 | 漏洞披露渠道 | 1 | 查仓库 | FAIL：无 SECURITY.md 或等价说明 |
| SEC-11 | SSRF 与请求体上限 | — | 走查 | 待决：取决于多租户威胁模型 |

## 依据

- `AGENTS.md` 第 12 节：资源接口统一走 `/api/workspaces/{workspace}/{resource}`、使用共享列表信封、由工作区提取器限定范围，不接受客户端 `workspace_id`。
- 架构文档：§4.3「隔离不靠每个 handler 自觉，而靠一个提取器」（第 208–222 行）；§6.1 命名与方法（第 286–317 行）；§6.2 统一信封（第 321–331 行）。
- `.claude/skills/deep-acceptance-test/references/production-readiness.md` 的「兼容承诺」与「安全」两个维度。

## 原始证据

E1. 路由盘点
- 根路由在 `crates/server/src/main.rs:351-441`，`/api/workspaces` 在 `main.rs:441` 挂载，工作区路由由 `main.rs:763` 的 `workspace_routes()` 定义。合并进来的模块见 `main.rs:958-962` 和 `main.rs:1448-1453`。
- 生产 operation 共 542 个：GET 238、POST 169、PATCH 62、DELETE 61、PUT 12、ANY 3。另有 3 个测试内路由已排除（`deployments/mod.rs:2268-2269`、`marketplace/platform.rs:719`）。其中工作区内 460 个 operation、311 条路径；工作区外 82 个。
- 动态路由：`resources/transfers.rs:126-190` 为 27 个资源生成 `exports`、`import-template`、`imports`、`imports/{id}/commits`、`imports/{id}`。
- 未登录可达的端点约 27 个，均为设计内：status、setup、注册、找回密码、登录/挑战/OTP、runners/*、holes、`files/{token}`、external-agents 入口、repository-events、OAuth 回调。`/api/setup` 的初始化要求数据目录里的 setup-token（`accounts/platform.rs:113-118`、`:135`）。

E2. 前端对账
- 从 227 个路径模板中筛出 15 个未匹配候选，人工复核后均为误报：拼接式 `endpoint + "/messages/"`（`Conversation.tsx:793`）、Discord 外部 URL（`NotificationChannels.tsx:62`）、通用 `resource-config.tsx:315` 的 `/{resource}/{id}/renderings`（服务端在 `main.rs:1045/1087/1148/1162` 有实现），以及 ResourceTable 的 React key 等。
- 局限：`src/shared/api/resource.ts:28` 是通用资源调度，反向核对（哪些服务端路由没有 UI 调用）不可靠，因此只给正向结论。

E3. 授权
- 提取器：`accounts/workspace.rs:1010-1048`。路径中的 workspace 只接受十进制且大于 0；PAT 越出所属工作区返回 403（`:1040-1046`）；非成员返回 404，不泄露资源是否存在（`:1124-1127`）；平台超管在任意工作区获得全部权限（`:1082-1092`，属设计内，见架构文档第 119 行）。
- 脚本结果（460 个工作区 operation）：374 个在 handler 内直接检查，27 个经一层调用检查，其余 59 个人工复核。复核结论：`create`→`create_in` 链路（例如 `credentials.rs:244`、`cron_jobs.rs:370`、`deployments/mod.rs:470`、`templates.rs:1089`、`pipelines/contexts.rs:333`、`pipelines/mod.rs:433`、`workspace_admin.rs:220`）；`find(&db,&scope,..)` 内含 require（`conversations.rs:184`、`agents.rs:63`）；`owner_room`/`human`/`admin` 内含 require（`conversations/shared.rs:35-50`、`conversations/external.rs:34-39`）；脚本误解析的 `deployments/mod.rs:610`、`pipelines/mod.rs:653-656`、`marketplace/mod.rs:778-1060`。只做成员校验、不查具体权限的读接口有 4 个，均为非敏感静态或偏好数据：`maintenance/mod.rs:1338` preferences、`accounts/workspace/timezone.rs:21`、`workflows/integration.rs:1131` 与 `:1032`（代码注释写明只返回公开声明）。
- 新模块全量：`collaboration/testing.rs` 的 16 个 handler 均调用 `scope.require`（`:348-1255`），并按 `scope.workspace_id` 查询（`:203-224`、`:1260-1272`）；automation 见 `automation.rs:413-676`、`:1312-1320`；monitoring 的 8 个 operation 在 `monitoring/mod.rs:450-965`，其中 `application`（`:946`）复用 `applications`，要求 `alerts.read` 和 `deployments.read`。
- 现有测试：`collaboration/tests.rs:141` 的 viewers_cannot_write、`:174` 的 another_workspace_cannot_see_or_touch_an_item、`:1351`；`monitoring/tests.rs:4`、`:159`；testing_tests、views_tests、assist_tests 中都有 403/404 断言。
- 客户端 workspace_id：只有 `accounts/api_tokens.rs:118-124` 的 `NewToken.workspace_id` 一处，属于 `/api/profile/tokens`（非资源接口），并在 `:142` 校验成员身份。其余带 workspace 字段的 Deserialize 结构体是内部结构（`cluster.rs:83`、`workflows/journal.rs:108`）。

E4. Agent 代行
- 权限交集：`platform_tools.rs:56-76` 的 `restrict` 与 `:102-124` 的 `intersect_agent`。Agent 的有效权限等于调用者权限与 Agent 角色的交集，并强制 `is_superadmin=false`。
- 跨工作区：delegated Scope 要求路径 workspace 等于委托 workspace（`accounts/workspace.rs:1013-1028`）。
- 调用校验：`platform_tools.rs:152-182` 拒绝 `..`、`%2f`、`%5c`、`/api/` 前缀和控制字符；路由只挂工作区路由（`:349-351`）。写操作需要审批或按自动审批策略放行（`conversations/run.rs:271-285`）。
- 敏感操作禁止 Agent：`current_agent()` 检查共 23 处、分布在 15 个文件，例如 `conversations/external.rs:35`、`conversations/shared.rs:36`。
- 自动化规则以最后修改者身份运行，每次重新解析权限（`collaboration/automation.rs:1100-1101`）。
- 角色授予不能超过授予者自身权限（`accounts/workspace_admin.rs:99-107`、`:180`）。更换 Agent 角色需要 `roles.update`（`agents.rs:162-164`）。

E5. 认证与会话
- 密码：Argon2，每个密码独立盐（`accounts/auth.rs:331-348`）。会话 Cookie 是 256 位随机值，库里只存 SHA-256（`tokens.rs`、`auth.rs:164-168`）。
- Cookie 带 `HttpOnly; SameSite=Lax`，`Secure` 由配置决定（`auth.rs:279-299`）。会话 14 天（`auth.rs:116`），配有刷新令牌，可撤销（`/api/profile/sessions*`）。
- 登录限流：15 分钟窗口内 5 次失败后要求验证码（`accounts/login_guard.rs:29-30`）。找回密码有失败上限（`password.rs:27-28`）。
- CSRF：变更类请求必须带 `X-Ferry-Request: 1`，并做同源 Origin 校验（`main.rs:667-711`）。响应附带 CSP、nosniff、Referrer-Policy、no-store（`main.rs:8`、`:715-735`）。
- PAT：`fy_pat_` 前缀，库里只存哈希；校验撤销状态、过期、用户停用、成员资格（`api_tokens.rs:47-90`）。PAT 不能访问工作区外的接口（`auth.rs:143-160`）。
- 静态加密：XChaCha20-Poly1305，以行身份作 AAD，支持密钥环轮换（`vault.rs:1-20`）。抽查 tracing 调用，没有发现日志输出密码或令牌。

E6. 更新链
- 桌面：`desktop/tauri.conf.json:57` 配置 minisign 公钥，`:62` 为 `requireSignedVersion: true`。更新地址固定为配置仓库下 `github.com/.../releases/download/`，并校验清单版本与标签一致（`desktop/src/updater.rs:136-160`）。
- Runner：`ferry_protocol::release::verify_catalog` 先验证原始字节的签名，再解析 schema、协议、版本，并只允许升级（`crates/protocol/src/release.rs:59-99`）。之后校验大小和 SHA-256（`crates/runner/src/update.rs:192-225`）。公钥在编译期注入（`crates/runner/build.rs`）。
- CI：缺少签名私钥时构建失败（`.github/workflows/build.yml:714`）。服务端镜像有 cosign keyless 签名、SBOM 和 SLSA provenance（`.github/workflows/server-image.yml:92-95`、`:156-166`）。

E7. 依赖
- npm audit（第二次运行成功；第一次因 TLS 网络错误失败）：生产依赖 513 个，漏洞共 8 个——critical 0、high 4、moderate 2、low 2。
  - high：`@open-file-viewer/core` 与 `@open-file-viewer/react` 0.1.47（直接依赖），经 `ag-psd ≤31.0.0` 触发，包括 PSD 解析内存耗尽（GHSA-6w3r-6hpr-hp6p、GHSA-qfx6-q44v-9qqw），以及 `mermaid` 经 `katex` 的问题。修复需要大版本回退。
  - high：`dompurify` 3.4.17（直接依赖，`package.json:48/66` 有 override），SAFE_FOR_TEMPLATES 绕过（GHSA-qm7q-q8h9-jg8q、GHSA-hrxw-jjj6-2g2j）。`src` 中未使用 `SAFE_FOR_TEMPLATES`，按代码推断不可达，尚未运行验证。
  - moderate：`@dicebear/core` 9.4.2 SVG 注入（GHSA-gcr2-9v8m-gq45，9.4.3 已修复）。`AvatarValue` 没有 rotate 字段，按代码推断不可达。另一个 moderate 是 `monaco-editor`，经 dompurify 传递。
- cargo audit：`error: no such command: audit`，记为 NOT_RUN。
- `.github` 下没有 dependabot、cargo-deny 或 audit 门禁。

## 已核实发现

| 编号 | 建议等级 | 发现 | 证据 | 置信 |
| --- | --- | --- | --- | --- |
| AS-01 | S2 | 没有机器可读 API 契约，也没有 API 版本前缀或弃用/兼容策略；而 PAT（`fy_pat_`）已把工作区 API 开放给外部脚本。若宣布 1.0，对外 API 无法被验证，也无法承诺兼容。 | 仓库无 openapi；`accounts/api_tokens.rs:23,47-90`；docs 中没有 deprecation 或兼容策略 | confirmed |
| AS-02 | S3 | 新协作接口偏离 §6.1 约定：10 个动词尾路径（`work-items/{id}/transition`、`/rank`、`/execute`、`/join` 等，见 `collaboration/mod.rs:56-59,182-183`）；14 个连字符伪资源（`work-items-import`、`-similar`、`-overview`、`work-item-rules-draft` 等）；导入没有沿用 `/imports`+`/imports/{id}/commits` 两步形状（`mod.rs:117-122`）；子集合列表只返回 `{items}`（`collaboration/api.rs:581`、`links.rs:98`、`automation.rs:645`）。架构文档自身也有矛盾：第 304 行列出带 body 的批量 DELETE，紧接着又禁止；第 316 行写 `/commit`，实现为 `/commits`。冻结 1.0 契约前需要定稿。 | 见左 | confirmed |
| AS-03 | S2 | 4 个 high 级 npm 漏洞没有处置记录，也没有 SCA 门禁；`cargo audit` 未运行。这正好命中准入标准中「已知高危依赖未处置」一项。可达性推断偏低，但需要书面处置。 | E7 | confirmed（漏洞存在）／plausible（可达性） |
| AS-04 | S2 | 没有漏洞披露渠道（SECURITY.md 或 README 中的安全联系方式）。 | 仓库根目录、`.github`、`docs` 均无 | confirmed |
| AS-05 | S3 | 生产 compose 默认 `FERRY_SECURE_COOKIE=false` 并绑定 `0.0.0.0`；没有 HSTS；部署文档未说明该变量。quickstart 在 `--domain` 模式下会处理。 | `compose.production.yaml:19,24`；`main.rs:89-90` | confirmed |
| AS-06 | S3 | PAT 可以创建为永不过期（`expires_in_days` 可选，缺省 `expires_at=0`）。 | `api_tokens.rs:122,153-155,62` | confirmed |
| AS-07 | S3 | 桌面更新通道仍是 `includePrereleases: true`，若 1.0 不改，稳定版用户会收到预发布版本。macOS 使用 ad-hoc 签名。 | `desktop/tauri.conf.json:48,66` | confirmed |
| AS-08 | S3 | `vault.rs` 头注释说「未配置密钥则拒绝启动」，实际会在数据目录生成密钥文件，与数据库同目录，备份时一同带出。 | `vault.rs:11-13` 对比 `:60-77` | confirmed |

## 待证伪线索

- **L1（若作为多租户 SaaS 运营则为 S2）**：健康检查与证书检查从服务端连接成员提交的任意 host:port，包括回环、私网和云元数据地址，没有拒绝名单。返回的状态码和 `body_contains` 匹配结果构成探测信号（`monitoring/mod.rs:156-180`、`:687-735`）。吊销检查会请求远端证书里给出的 OCSP/CRL URL（`monitoring/revocation.rs:421-435`）。对单租户自托管的运维平台，这属于功能；需要先明确威胁模型。下一步：确认 1.0 是否支持互不信任的多工作区租户，若支持，补私网拒绝策略和防御性回归测试。
- **L2（S2/S3）**：默认没有请求体上限：`main.rs:444` 调用 `DefaultBodyLimit::disable()`，`http_body_bytes` 默认为 None（`resource_policy.rs:123`）。未登录的 JSON 端点（如 `POST /api/sessions`）会缓冲任意大小的请求体。下一步：确认部署文档是否要求反向代理限流，或给出默认上限。
- **L3（S3）**：`/api/status` 未登录即返回 `instance_id` 与版本（`main.rs:605-614`），属信息暴露，需评估是否可接受。
- **L4**：更换 Agent 角色只要求 `roles.update`，不校验该角色是否超出操作者自身权限（`agents.rs:162-173`）。因为有效权限始终是「调用者 ∩ 角色」，静态看不构成越权；但可能出现「低权成员给 Agent 配高权角色，再由高权成员调用」的意图偏差。需产品确认。
- **L5**：工作流 HTTP 节点和通知 Webhook 的出站 SSRF 面不在本轮范围，未核。

## 维度判定（供总览汇总）

- 兼容承诺（API 部分）：不满足。原因是 AS-01 与 AS-02：没有契约、没有版本与弃用策略，而 PAT 已构成对外 API 面。
- 安全：部分满足。服务端隔离、授权、Agent 交集、会话/CSRF、静态加密和更新签名链都已核实到位；未满足的是 AS-03（高危依赖未处置、cargo audit 未运行、无 SCA 门禁）、AS-04（无披露渠道），以及 L1/L2 威胁模型待决。

缺陷定稿后应链接到 `../failed/S2-medium.md` 与 `../failed/S3-low.md`，编号由总控分配。
