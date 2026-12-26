# 移动端后台推送实施设计

本文定义二期增量契约。服务端路径相对 `crates/server/src/`。部署方自持发行身份和密钥，服务器直连 APNs、FCM 或 UnifiedPush。仅发送第 3 节事件，保留现有前台同步、SSE、邮件和 Webhook。无中继、厂商 SDK 扩展、跨渠道切换、历史补发、通知历史页或锁屏业务操作。Push 不修改 Runner、协议或主机传输层。

## 1. 平台开关与凭据

### 1.1 启动边界

新库、空配置、配置损坏、未知渠道均按关闭处理。仅当总开关开启、渠道开启、所需凭据齐备且未暂停时，渠道才可用。没有可用渠道时能力固定为 `{"enabled":false,"providers":[]}`。

- App 先用当前工作区会话查询能力。默认不订阅，关闭 FCM 自动初始化和原生自动注册。用户选定可用渠道和至少一个分类并明确订阅后，才申请系统权限、初始化该渠道、获取令牌并 PUT。拒绝授权不注册。空分类不启动 SDK，已绑定用户可全部关闭。冷启动先读安全存储中的订阅意愿并复核能力，收到通知只暂存随机标识。切换档案、退订或获知关闭时停止对应监听，移除最后一个订阅后停止渠道运行。无推送时进入前台、恢复和重连均拉取最新状态。
- 服务端仅保留现有路由、数据库配置读取及生命周期检查。设置保存只做本地校验和加密。仅在明确订阅且渠道可用的 PUT 中校验所选端点的 DNS。仅有可用渠道和有效非空订阅时启动该渠道投递，首个可发任务才创建供应商客户端、签名或换取访问令牌。由已有周期任务跨节点复查条件，关闭或无订阅时停用并释放缓存。无订阅不入队、不访问供应商。撤销、清理和配置读写不依赖投递进程。
- 关闭总开关或单一渠道时在设置事务内更换受影响渠道的 `epoch`，取消其非终态任务，保留订阅。清除凭据或更换发行身份同时撤销受影响绑定，重新发行后重新安装、登录并订阅。单纯同身份换密钥保留绑定。每次变更取全新正 Snowflake 代次，永不复用，损坏配置恢复时全部换代并撤销无法确认身份的绑定。重新开启只接收新事件。并发晚提交的旧代行即使漏过批量取消也永远不能发送或解析。

### 1.2 HTTP 与存储

复用 `main.rs` 的 `GET/PATCH /api/platform/settings/1`、`accounts/platform.rs::{get_settings,update_settings}`。仅 Admin，事务内锁定单例、复查管理员和版本，冲突 409，成功写活动记录并返回 `{"id":"1","version":8}`。GET 在原响应增加以下只读视图，示例为初始状态。

```json
{"push":{"enabled":false,"fcm":{"enabled":false,"configured":false,"paused":false},"apns":{"enabled":false,"configured":false,"paused":false},"unifiedpush":{"enabled":false}}}
```

PATCH 在 `SettingsUpdate` 显式接收可选 push，先于 flatten oauth 分离。示例中凭据值表示输入类型，其他设置沿用原表单。

```json
{
  "version":7,"registration_enabled":false,
  "push":{
    "enabled":true,
    "fcm":{"enabled":true,"service_account_json":"<服务账户 JSON 字符串>"},
    "apns":{"enabled":true,"key":"<p8 内容>","team_id":"ABCDEFGHIJ","key_id":"0123456789","bundle_id":"org.example.app","environment":"production"},
    "unifiedpush":{"enabled":false}
  }
}
```

省略 push 原样保留配置字节。省略渠道或开关保留旧值。拒绝显式 null、未知 push 字段和回传只读状态。FCM、APNs 各自整组替换或全部省略。清除用 `enabled:false,clear:true`，不得同时替换。开启凭据渠道要求配置完整，总开关开启要求至少一个可用渠道。用户可随时关闭总开关。认证暂停只由重新提交该渠道有效凭据解除。

|渠道|本地校验与固定出站|
|---|---|
|FCM|仅 service_account，提取 project_id、client_email、private_key，验证非空合法项目标识、邮箱及可解析 RSA 私钥。拒绝非标准 token_uri，忽略其余非必要字段。仅向 https://oauth2.googleapis.com/token 换取 messaging 授权，调用 https://fcm.googleapis.com/v1/projects/{project_id}/messages:send ，项目 ID 按单路径段编码。项目变更视为换身份。|
|APNs|p8 为 P-256 签名私钥，team_id 和 key_id 各匹配 `^[A-Z0-9]{10}$`，bundle_id 为点分非空 ASCII 字母数字或连字符段。sandbox、production 分别固定 api.sandbox.push.apple.com 和 api.push.apple.com 的 HTTPS 443 HTTP/2 POST /3/device/{token}。topic 使用 bundle_id。团队、包名或环境变更即换身份。|
|UnifiedPush|无平台密钥，端点和兼容性见第 5 节。|

`platform_state.push_config` 保存总开关及各渠道 enabled、epoch，凭据渠道另存 paused 和整组必要字段的密文，configured 由是否具有完整配置派生。用 `vault::aad` 生成平台记录 1 与渠道、工作区与设备行 ID 各自独立的 AAD，调用 `seal/open_secret`。密文为十六进制封装，最终配置、令牌密文和 source_ref 各自按 UTF-8 校验 ≤65535 字节，超限禁止截断。原始凭据和令牌不得进入 SQL；摘要和密文只允许以绑定参数写入和查询规定字段，禁止拼接 SQL 或记录参数值。原始凭据、路径、URL、令牌、摘要、密文、请求响应体、认证头和原始异常链不得进入响应、日志、跟踪、审计和客户端持久化缓存。禁用敏感请求调试输出。供应商失败仅输出固定码、HTTP 状态和内部事件 ID，禁止将异常交给保留路径的 `error::redact_urls` 或记录 context 的 `internal_fault`。设置审计只增加变更渠道、开关和操作类型。

## 2. 工作区订阅与点击

前缀 `W=/api/workspaces/{workspace}`。全部接口要求真实 Account、`require_session()` 和同用户 Scope，拒绝 PAT、DelegatedScope 和 `platform_tools::current_agent()`。只取路径解析的工作区和服务端账户、会话。HTTP 要求有效 access。后台按 `accounts/sessions::active` 语义检查账户启用、同一 session 仍属本人、access 或对应 refresh 至少一个未过期，不刷新、不续期。复用 `Scope::for_actor_in` 重新计算工作区权限。

|方法与路径|成功响应与条件|
|---|---|
|GET W/push-capabilities|200，例 `{"enabled":true,"providers":["fcm","apns","unifiedpush"]}`，只列可用渠道|
|PUT W/push-devices/{installation_id}|200，完整替换本人当前会话偏好、注册或轮换。仅可用渠道接受注册和更新，首次注册分类不能为空|
|GET W/push-devices/{installation_id}|200，当前会话的 active 绑定，其他情况 404。关闭期间仍可查和退订|
|DELETE W/push-devices/{installation_id}|204，仅撤销本人当前会话匹配行，无匹配亦 204|
|GET W/push-events/{event_id}|200，返回第 3 节 kind 与 target，例 `{"kind":"approval","target":{"conversation_id":"101","turn_id":"102","request_id":"103"}}`|

PUT 全字段必传，禁止额外归属字段。GET 设备和 PUT 成功均返回下例去掉 token、增加 `binding_id` 与 `state:"active"` 的实际保存值。

```json
{"platform":"android","provider":"fcm","token":"<设备令牌>","locale":"zh-CN","timezone":"Asia/Kuala_Lumpur","categories":["approval","question","conversation","pipeline_failure","pipeline_approval","workflow_failure","alert"],"quiet_start":1320,"quiet_end":420}
```

- installation_id 为安全存储中的规范小写 UUIDv4，同安装跨账户共用。binding_id、event_id 分别用独立随机 128 位小写十六进制。iOS 用 `ios/apns`，Android 有 GMS 用 `android/fcm`，无 GMS 用 `android/unifiedpush`。token 为 1–4096 字节，拒绝控制字符和空白，APNs 用偶数位十六进制规范为小写，FCM 保持大小写，端点按第 5 节规范化。token_hash 为规范值 SHA-256 小写十六进制。
- locale 取第 6 节六值，timezone 必选有效 IANA 名称，检测仅作建议。分类按示例顺序分别占位 1、2、4、8、16、32、64，去重，未知拒绝，告警须明确勾选。已绑定时空数组停发并取消未发任务。静默起止同为 null 或均为不同的 0–1439 整数。
- 锁顺序固定为 平台单例 → 工作区 → 账户 → 会话 → 成员 → 设备（按 ID 升序），只取需要的锁但不得逆序；已持工作区锁后禁止再取平台锁。PUT 先完成 DNS 校验，再取平台单例锁复核渠道代次与发行身份，然后依次取其余锁并持有至提交；更换身份、关闭渠道和撤销沿用同一顺序，因此旧身份的绑定不会晚于撤销提交。唯一键兜底。每工作区一个安装或一个规范化令牌只允许一个有效绑定，跨渠道也不例外。跨账户、跨会话、换渠道或令牌被另一安装占用均 409，先撤销旧绑定，不自动抢占。代次已变更则拒绝本次注册。同绑定相同请求幂等，改偏好保留 binding，取消已移除类别的任务。轮换只更新令牌、摘要并递增 token_version。撤销后复用安装行生成新 binding，重置撤销审计，递增 token_version。唯一冲突不得泄露原账户。
- 深链按工作区、本人、原会话、当前 binding、渠道代次、分类、24 小时有效期及最新业务授权解析。只接受已开始尝试且未取消、未死亡的行，允许供应商接受至回写间点击。App 用 b 唯一匹配本地服务器档案和工作区，解锁、鉴权后用 e 查询。无法匹配直接丢弃，失效或已处理刷新列表，禁止自动审批、回答或执行。
- 复用 ApiError 的 `{"error":"本地化文案"}` 和现有 X-Error-Code 白名单。400 参数或凭据错误，401 登录失效，403 身份或入口权限不足，404 不存在、跨租户、非本人或目标不可见，409 绑定或设置版本冲突，503 渠道不可用。

### 撤销入口

统一在原事务删除会话或成员前按相同筛选集撤销，保留原有 keep 例外。无事务入口补显式事务。设备 active → revoked，供应商确认失效则 active → invalid。两者立即清空 token_sealed、token_hash，写撤销审计，按旧 binding 取消 pending/leased 并使租约失效。账户停用覆盖所有绑定。设备操作只记录操作者、设备行 ID 和状态。自然过期及历史遗漏由周期扫描补偿。

|accounts/ 文件及函数|范围|
|---|---|
|auth.rs · Account::resolve、logout、refresh、update_profile|分别为无有效续期或停用时确实删除的会话、登出 ID 集、失效 grant 对应会话、邮箱或密码变更后的其他会话。resolve 在事务内复核 token hash，防止误撤轮换后的会话|
|sessions.rs · revoke_one、revoke_all|覆盖 revoke、revoke_others 两个直接使用数据库连接的入口及平台 update_user、update_user_security、密码重置和管理 CLI 调用|
|otp.rs · changed；platform.rs · initialize|OTP 变更撤其他会话；初始化接管既有账户撤全部会话|
|workspace_admin.rs · delete_member|删除前由成员行读取 user_id，仅撤该工作区该用户；成员 ID 不作用户 ID|

## 3. 业务触发与入队

所有触发只认业务状态实际转换成功，写入点均在外层提交前。入队、发送前、点击解析三次按同一规则复核设备、权限与目标，缺失或未知值拒绝。所有查询限定 workspace_id，无该列的子表经受限父表关联。下表 target 各字段均为字符串，数字 ID 用十进制，request_id 和 job_key 原样保留。

|kind|现有函数与触发条件|接收人和复核条件|target|
|---|---|---|---|
|approval|conversations/run.rs · platform_call_with_slots 在 append 前计算 approval::mode、automatic，显式传递人工标记。普通命令在 append 写完 YOLO 决策后判定。仅新增人工未决项，排除自动、已决定和 ferry_ask_user|回合 owner，复用 conversations::decide，running 且租约有效、decision 为空、未 ended_undecided|conversation_id, turn_id, request_id|
|question|conversations/questions.rs · record 仅记录。下述回合结束点逐项检查 pending 的 ferry_ask_user，不用包含 paused 的 awaiting_worker_answer|回合 owner，复用 questions::answer 的 continue 前提，非活动、可回答、未暂停、未回答、未放弃。mark_ended_undecided 也标记提问，不能据此排除|conversation_id, turn_id, request_id|
|conversation|回合结束点实际转为 completed、failed 或 timed_out。存在可回答问题时抑制结果|仅可证明的真实发起人，复用 conversations::find 的 conversations.read 与可见范围|conversation_id, turn_id|
|pipeline_failure|pipelines/runs.rs · finish_in 更新行数为 1 且 failed|有效 triggered_by，scoped(Operation::View) 校验 pipelines.read 及 access::require_pipeline|pipeline_id, run_id|
|pipeline_approval|pipelines/actions_run.rs · execute_reserved 分派到 actions_run/job.rs · wait_for_approval 或 wait_for_environment，首次进入 waiting|复用 runs::approve，scoped(Operation::Run) 校验 pipelines.run 及资源 Run，运行仍 running、快照存在该 Job、Job 仍 waiting|pipeline_id, run_id, job_key|
|workflow_failure|workflows/run.rs · finish 最终带执行权条件的更新影响一行且 failed，排除转换成 cancelled 的分支|有效 triggered_by，workflows.read 及 authorized 中的 access::require(Operation::View)|workflow_id, run_id|
|alert_firing / alert_recovered|notifications/alerts.rs · evaluate 的 transition 为 Some，按 recovered 区分首次触发和恢复|主动订阅 alert 的成员，复用 detail 的 alerts.read 和工作区限制，事件仍处于对应状态|alert_event_id|

- 回合结束点为 `conversations/run.rs::{finish,claim}`（含租约过期 interrupted、提前失败）、`conversations/api.rs::{checkpoint,execute}`（最终完成和错误收尾）及 `conversations.rs::apply_cancellation` 实际结束分支。中间 checkpoint 和 stopping 不触发。每个结束点检查可回答问题，取消和中断不发结果。介绍、历史导入、终端同步和工作树操作均排除。审批和提问还须 conversations.run、find、find_turn、owner 一致、groups::execution 和 usable 通过。
- 私聊按 `send → messages::insert_private` 的同回合用户消息取 owner_id。群聊按 `groups::send_message → queue_turn` 的 ai_chat_turns.id → message_id → ai_chat_messages.id，验证同工作区、同会话、直接用户消息（role=user、agent_id=0、无调用方）和唯一正用户 ID。代理转发、外部或系统来源缺乏确证时不发。禁止拿群聊 Agent 的 added_by、relay 的 caller.added_by、回合 owner 或最后发言人补猜。其他系统发起的失败亦不广播。
- 两个等待函数共用事务化写入，替换各自 `job_state(...,"waiting",...)`。保留 pipeline_fence、run_id、job_key 和 started_at，检查父运行仍 running，CAS 仅 queued → waiting。已 waiting 继续轮询，已 approved 沿用批准分支，终态、取消或失去执行权禁止覆盖，按原取消或 ownership_lost 退出。仅成功转换一次才入队。acquire_job_group 在审批之后处理并发，写 pending，永不触发审批。
- source_id 依次取 turn_id、run_id 或 alert_event_id。source_ref 仅审批与提问的 request_id、流水线审批的 job_key，其他 NULL。dedup_key 为紧凑 UTF-8 JSON 数组 `[kind,"十进制来源ID",source_ref或null]` 的 SHA-256 小写十六进制，统一用 serde_json 序列化。每 binding 唯一；告警恢复复用事件 ID，由 kind 分开。禁止按更新时间、重试数、版本生成键。

### 保存点与损失边界

业务写成功后在同一 `DatabaseTransaction` 上调用 `TransactionTrait::begin(&tx)`，所有推送专用读取、选人、生成 ID 和插入只用子事务连接。不要对连接池 begin。将只暴露 ConnectionTrait 的写入点传入真实事务或在持有事务的调用方接收实际变更结果；例如 finish_in 返回实际转换信息给 finish，工作流 finish 透传现有 ID 生成能力。禁在事务中发网络请求。

同一事件的候选设备在一个保存点内写入：选中后按设备 ID 升序锁定，重新读取当前绑定、分类和渠道代次，不再符合的跳过，持锁至外层提交。偏好修改在同一设备锁下取消已移除分类的全部非终态任务，因此重新开启分类不会恢复旧任务。已存在的 binding 与 dedup_key 跳过。并发唯一冲突须先显式 await 子事务 rollback，再识别确为 ux_po_dedup 的冲突，必要时重新选取未写入者。禁止 INSERT IGNORE 或在 PostgreSQL 已失败子事务继续查询。成功 await 子事务 commit，随后由原业务路径决定外层提交或回滚。仅当子事务显式 rollback 成功且外层事务仍有效时，才吞掉入队错误：记录固定码 `push_enqueue_failed`，不改变业务结果，未写入的通知会丢失，不补发。保存点建立、释放或回滚失败，或数据库已回滚整笔事务时，立即终止外层事务并向业务返回失败，禁止继续提交。禁止依赖 Drop 回滚子事务。外层回滚后无任务。

静态依据为 Cargo.lock 的 SeaORM 2.0.4 与 SQLx 0.9.0。SeaORM `src/database/transaction.rs` 的 DatabaseTransaction::begin 复用同一连接，三后端分别调用 TransactionManager。SQLx 的 mysql、postgres `src/transaction.rs` 和 sqlite `src/connection/worker.rs` 使用 core `src/transaction.rs` 深度分支，嵌套开始为 SAVEPOINT，成功为 RELEASE SAVEPOINT，失败为 ROLLBACK TO SAVEPOINT。SQLite 顶层事务模式不用于嵌套。此保证限于可恢复的语句错误。断连、MySQL 死锁整笔回滚、SQLite 自动回滚等使外层事务失效时按上述规则让业务失败并由调用方原有重试处理，禁止伪报成功。三库运行行为待故障注入验证。

## 4. 增量数据模型

按 `conversation_worktrees → conversation_terminals → mobile_push` 串行追加迁移。沿用 migration/session_policy.rs 的 SeaQuery 方式，以下 SQL 同时定义字段、类型、可空、默认值及约束。三库应用生成正 Snowflake 主键，时间为 UTC 毫秒，所有新增 xx_at 配 xx_by，0 为系统，用户操作写实际操作者。应用层关联，无级联删除。历史 platform_state.geoip_requested_at 缺少 by，本次不改历史字段。

```sql
ALTER TABLE platform_state ADD COLUMN push_config TEXT NULL;

CREATE TABLE push_devices (
 id BIGINT NOT NULL PRIMARY KEY,
 workspace_id BIGINT NOT NULL,
 user_id BIGINT NOT NULL,
 session_id BIGINT NOT NULL,
 installation_id VARCHAR(36) NOT NULL,
 binding_id VARCHAR(32) NOT NULL,
 platform VARCHAR(16) NOT NULL,
 provider VARCHAR(16) NOT NULL,
 token_sealed TEXT NULL,
 token_hash VARCHAR(64) NULL,
 token_version BIGINT NOT NULL DEFAULT 1,
 locale VARCHAR(16) NOT NULL,
 timezone VARCHAR(64) NOT NULL,
 categories INTEGER NOT NULL DEFAULT 0,
 quiet_start INTEGER NULL,
 quiet_end INTEGER NULL,
 state VARCHAR(16) NOT NULL,
 created_at BIGINT NOT NULL,
 created_by BIGINT NOT NULL DEFAULT 0,
 updated_at BIGINT NOT NULL,
 updated_by BIGINT NOT NULL DEFAULT 0,
 revoked_at BIGINT NULL,
 revoked_by BIGINT NOT NULL DEFAULT 0,
 CHECK (id > 0 AND workspace_id > 0 AND user_id > 0 AND session_id > 0 AND token_version > 0),
 CHECK ((platform='ios' AND provider='apns') OR
        (platform='android' AND provider IN ('fcm','unifiedpush'))),
 CHECK (locale IN ('zh-CN','zh-TW','en-US','ja-JP','ko-KR','ms-MY')),
 CHECK (categories BETWEEN 0 AND 127),
 CHECK ((quiet_start IS NULL AND quiet_end IS NULL) OR
        (quiet_start IS NOT NULL AND quiet_end IS NOT NULL AND
         quiet_start BETWEEN 0 AND 1439 AND quiet_end BETWEEN 0 AND 1439
         AND quiet_start <> quiet_end)),
 CHECK ((state='active' AND token_sealed IS NOT NULL AND token_hash IS NOT NULL
         AND revoked_at IS NULL) OR
        (state IN ('revoked','invalid') AND token_sealed IS NULL AND token_hash IS NULL
         AND revoked_at IS NOT NULL))
);
CREATE UNIQUE INDEX ux_pd_install ON push_devices(workspace_id,installation_id);
CREATE UNIQUE INDEX ux_pd_binding ON push_devices(binding_id);
CREATE UNIQUE INDEX ux_pd_token ON push_devices(workspace_id,token_hash);
CREATE INDEX ix_pd_session ON push_devices(session_id);
CREATE INDEX ix_pd_members ON push_devices(workspace_id,state,user_id);
CREATE INDEX ix_pd_retention ON push_devices(state,updated_at);

CREATE TABLE push_outbox (
 id BIGINT NOT NULL PRIMARY KEY,
 workspace_id BIGINT NOT NULL,
 device_id BIGINT NOT NULL,
 binding_id VARCHAR(32) NOT NULL,
 channel_epoch BIGINT NOT NULL,
 event_id VARCHAR(32) NOT NULL,
 kind VARCHAR(32) NOT NULL,
 source_id BIGINT NOT NULL,
 source_ref TEXT NULL,
 dedup_key VARCHAR(64) NOT NULL,
 state VARCHAR(16) NOT NULL,
 attempts INTEGER NOT NULL DEFAULT 0,
 next_at BIGINT NOT NULL,
 next_by BIGINT NOT NULL DEFAULT 0,
 expires_at BIGINT NOT NULL,
 expires_by BIGINT NOT NULL DEFAULT 0,
 lease_owner VARCHAR(64) NULL,
 lease_until BIGINT NOT NULL DEFAULT 0,
 version BIGINT NOT NULL DEFAULT 0,
 last_code VARCHAR(64) NULL,
 created_at BIGINT NOT NULL,
 created_by BIGINT NOT NULL DEFAULT 0,
 updated_at BIGINT NOT NULL,
 updated_by BIGINT NOT NULL DEFAULT 0,
 sent_at BIGINT NULL,
 sent_by BIGINT NOT NULL DEFAULT 0,
 CHECK (id > 0 AND workspace_id > 0 AND device_id > 0 AND source_id > 0 AND channel_epoch > 0),
 CHECK (kind IN ('approval','question','conversation','pipeline_failure',
                 'pipeline_approval','workflow_failure','alert_firing','alert_recovered')),
 CHECK (state IN ('pending','leased','sent','cancelled','dead')),
 CHECK (attempts BETWEEN 0 AND 6 AND version >= 0 AND expires_at > created_at),
 CHECK ((kind IN ('approval','question','pipeline_approval')
         AND source_ref IS NOT NULL AND source_ref <> '') OR
        (kind NOT IN ('approval','question','pipeline_approval') AND source_ref IS NULL)),
 CHECK ((state='leased' AND lease_owner IS NOT NULL AND lease_until > 0) OR
        (state<>'leased' AND lease_owner IS NULL AND lease_until=0)),
 CHECK ((state='sent' AND sent_at IS NOT NULL) OR (state<>'sent' AND sent_at IS NULL))
);
CREATE UNIQUE INDEX ux_po_event ON push_outbox(event_id);
CREATE UNIQUE INDEX ux_po_dedup ON push_outbox(binding_id,dedup_key);
CREATE INDEX ix_po_binding ON push_outbox(device_id,binding_id,state);
CREATE INDEX ix_po_due ON push_outbox(state,next_at,id);
CREATE INDEX ix_po_lease ON push_outbox(state,lease_until,id);
CREATE INDEX ix_po_retention ON push_outbox(state,updated_at);
```

- 安装键不含用户，令牌唯一键允许多个 NULL。binding 和 event 用于绑定定位与深链；session、members、binding 分别支持撤会话、选人和取消；due、lease、retention 支持领取、接管、分批清理。不依赖条件唯一索引或 JSON 查询。MySQL InnoDB 按 utf8mb4 最长声明键为 ux_po_dedup 384 字节，ux_pd_token 264 字节，ux_pd_install 152 字节，均低于 767 字节。使用规范 ASCII 标识并严格比较，应用层对三库统一执行长度、枚举和 CHECK，覆盖 SQLite 宽度及 MySQL 8.0.16 之前 CHECK 不生效的情况。
- 依次核对表、列、约束、索引定义，缺失才创建，同名异构停止，允许 MySQL 部分 DDL 成功后重入。评估 ALTER 锁。不改已发布迁移，不回填。混跑保持关闭，全节点升级后可启用。降级先关闭、停止投递并取消剩余任务，保留结构，自动 down 明确拒绝删除。

## 5. 投递与网络边界

### 状态机

新行 pending，next_at 为创建时间，expires_at 为创建后 24 小时，固定 device_id、binding_id、channel_epoch 和 event_id。使用 `db::now_expr` 的数据库时钟。每轮按到期时间、ID 最多扫描 100 个候选 ID，有执行槽才逐条领取。所有转换 CAS 校验 ID、原状态和 version，成功恰好一行并递增 version，更新审计。退出 leased 清空 owner、lease_until 归零。

|原状态 → 新状态|条件和动作|
|---|---|
|pending / leased → leased|next_at 到期或原租约过期，未超 TTL 和预算。写唯一进程实例 owner 和 30 秒租期。禁止批量预租|
|pending / leased → cancelled|过期、关闭、代次不符、绑定变更、撤权、分类关闭或业务目标不再有效。晚提交旧行由清理任务收敛|
|leased → pending|静默期、暂停或临时失败，按下文重排|
|leased → sent|供应商接受，记录 sent_at|
|leased → dead|永久拒绝或六次预算耗尽。确认令牌无效时本条死亡，其余非终态取消|
|过期 leased → dead|独立收尾 CAS：state=leased、version 匹配、lease_until ≤ 数据库当前时间且 attempts=6。无须原 owner 或有效租约，清空租约、递增 version，禁止再次发送|

1. 发送前和回写均要求 leased、owner、最新 version、lease_until 大于数据库当前时间、当前绑定和代次一致。发送前复核第 3 节及 token_version，剩余租期不足完整请求时先 CAS 续至 30 秒，失败放弃。静默按设备时区当地分钟左闭右开，跨午夜用两段并集，从当前 UTC 时刻向后找首个非静默真实分钟，逐次复核 DST 跳时和重复小时。静默不计次数，达到 TTL 取消。
2. 每次尝试开始前 CAS 持久化 attempts+1，最多 6 次。计数后发包前崩溃也消耗预算。整次 DNS、鉴权和请求共限 10 秒，供应商可设置的 TTL 不超过剩余寿命。超时、429、5xx 取 `min(30×2^(n−1),3600)` 秒加 0–1 秒随机抖动，与合法 Retry-After 取更晚时刻，超 TTL 取消。永久错误不重试。
3. FCM UNREGISTERED、APNs 410、UnifiedPush 404/410 仅按发送快照的设备、binding 和 token_version 条件失效，旧响应不得修改新令牌。FCM/APNs 确证平台认证失败时按发送时设置版本和代次在平台锁内持久化 paused、递增设置版本，所有节点停止该渠道，未耗尽任务回 pending，暂停期间不领取，恢复后仍受 TTL 限制。设备不撤销。其他端点拒绝不得暂停全平台。
4. sent、dead、cancelled 不再激活。每日分批物理删除终态满 7 天的任务和撤销或失效满 30 天的设备。供应商接受不代表送达，关闭无法撤回已发请求。接受后回写前崩溃会导致重发。App 按服务器档案、binding_id、event_id 去重，系统先展示时仍会出现重复锁屏通知。

### 载荷与 UnifiedPush

业务数据严格固定为 `{"v":"1","b":"<binding_id>","e":"<event_id>"}`。FCM data 或 APNs 自定义字段承载该三项，系统展示仅用设备语言的 push.notice。UnifiedPush 只允许接受 HTTPS POST 原始 UTF-8 JSON（application/json、上述三个字段、2xx 接受）并原样转交 App 的分发器，App 本地展示相同文案。禁止业务名称、内容、命令、账户、URL 和操作按钮。要求 Web Push 密钥、加密封装或其他格式的分发器不支持。发行端只列入通过此契约真机验证的分发器，未验证时不提供该选项。目前无已验证分发器，后台唤醒、离线保留和各系统展示均待验证。

- 注册和每次投递均解析绝对 HTTPS URL，只允许默认或显式 443、合法完整 DNS 主机，拒绝 IP 字面量及其非常规数字写法、用户信息、片段、反斜杠、控制字符、空白及本地或保留域名。统一 URL 解析器规范化主机和默认端口，保留区分大小写的路径与查询串。规范化前后均 ≤4096 字节。
- 重新解析完整 A/AAAA 和别名链。只接受全部地址均为全球可路由单播。按 IANA 特殊用途网段拒绝未指定、环回、私网、共享、链路本地、文档、基准、保留、组播、广播、IPv4 映射、NAT64、6to4、Teredo 等转换地址。空集、部分解析错误或混合结果均不连接。DNS 超时可重试，违规地址永久拒绝。GeoIP 的 public、Webhook 的 URL 校验和隧道的 private_target 均不足以承担此检查，保持原行为。
- 复用 reqwest/rustls 建立独立受限连接，套接字只连接本轮校验过的地址，保留原主机 Host、SNI、证书链和名称校验。禁止二次 DNS、未验证连接池复用、重定向、系统或环境代理、Cookie、认证头和内部请求头转发。失败关闭，禁止回退到普通客户端。APNs 须在服务器依赖中启用 HTTP/2 能力。

## 6. 界面与六语文案

Web 在 `src/app/Platform.tsx` 的 settings.sections 增加推送分组，沿用共享表单 switch、secret、select、custom、stored、replaceOnEdit、保存和冲突处理。总开关下按渠道显示开关和状态，FCM 输入 JSON，APNs 输入整组字段，环境显式选择，UnifiedPush 仅开关。私钥和 JSON 为遮蔽的多行替换输入，其他凭据字段也不回填。关闭保留，清除须先关渠道并确认，保存前可撤销。提交仅组装有变更的 push 字段，禁止提交视图状态。加载时禁用，错误可重载，保存中防重复，校验失败定位字段，409 提示重新加载，成功重读。离开、提交结束或冲突均擦除秘密输入。旧表单省略 push 可照常保存。

App 通知设置按档案和工作区展示可用渠道、订阅、分类、静默起止、时区建议和权限状态。无可用渠道展示停用原因，已绑定仍可退订。无绑定时分类全空，静默关闭，检测时区需确认。失败保留非秘密编辑值，重试前重新查能力。沿用现有设计系统、导航和通用加载、保存、取消、确认、重试、权限及版本冲突文案。

|尺寸|布局与导航|数据、操作与滚动|
|---|---|---|
|Desktop ≥1200|Web 常驻导航、限宽双列表单，App 宽屏同分组|开关与状态同行，长输入跨两列，键盘顺序与视觉一致、焦点可见，内容区纵滚|
|Pad 768–1199|折叠导航或抽屉，宽度不足双列时改一列|工具条换行，触控 ≥44×44，旋转保留编辑状态，表单纵滚、键盘弹出滚至焦点|
|Phone 320–767|抽屉、单列，渠道顺序不变|状态与按钮换行，触控 ≥44×44，底部保存、确认和退订避开安全区与键盘，焦点和错误可滚入视口|

三档均禁止整页横滚，长标签、放大字体可折行，超长密钥仅输入框内滚动，操作不被遮挡。无新增列表页。新增键统一加 `push.` 前缀，Web 使用 resource-domain 命名空间。渠道名、Team ID、Key ID、Bundle ID、IANA 标识为原样技术值。服务端错误、App 和 Web 按使用位置取同一行译文。

|键后缀|zh-CN|zh-TW|en-US|ja-JP|ko-KR|ms-MY|
|---|---|---|---|---|---|---|
|title|移动推送|行動推播|Mobile push|モバイルプッシュ通知|모바일 푸시|Pemberitahuan tolak mudah alih|
|enabled|启用推送|啟用推播|Enable push|プッシュ通知を有効にする|푸시 사용|Aktifkan pemberitahuan tolak|
|channel|推送渠道|推播管道|Push channel|通知チャネル|푸시 채널|Saluran pemberitahuan|
|configured|已配置|已設定|Configured|設定済み|설정됨|Dikonfigurasi|
|missing|未配置|尚未設定|Not configured|未設定|미설정|Belum dikonfigurasi|
|paused|认证失败，已暂停|驗證失敗，已暫停|Paused after authentication failure|認証失敗のため一時停止中|인증 실패로 일시 중지됨|Dijeda kerana pengesahan gagal|
|account|服务账户 JSON|服務帳戶 JSON|Service account JSON|サービスアカウント JSON|서비스 계정 JSON|JSON akaun perkhidmatan|
|key|签名私钥 (.p8)|簽署私鑰 (.p8)|Signing key (.p8)|署名秘密鍵 (.p8)|서명 개인 키 (.p8)|Kunci peribadi tandatangan (.p8)|
|environment|推送环境|推播環境|Push environment|通知環境|푸시 환경|Persekitaran pemberitahuan|
|sandbox|沙盒|沙盒|Sandbox|サンドボックス|샌드박스|Kotak pasir|
|production|生产|正式|Production|本番|운영|Pengeluaran|
|replace|留空保留凭据，替换时填全组|留空保留憑證，更換時填寫整組|Leave blank to keep credentials. Replace the whole set together.|空欄で保持。変更時はすべて入力してください|유지하려면 비워 두세요. 교체 시 모두 입력하세요|Biarkan kosong untuk kekal. Isi semua medan untuk menggantikan kelayakan.|
|clear|清除凭据|清除憑證|Clear credentials|認証情報を削除|인증 정보 삭제|Padam kelayakan|
|confirmClear|清除凭据并撤销该渠道的订阅？|清除憑證並撤銷此管道的訂閱？|Clear credentials and revoke subscriptions for this channel?|認証情報を削除し、このチャネルの登録を解除しますか？|인증 정보를 삭제하고 이 채널의 구독을 취소할까요?|Padam kelayakan dan batalkan langganan saluran ini?|
|invalid|请检查推送设置|請檢查推播設定|Check push settings|通知設定を確認してください|푸시 설정을 확인하세요|Semak tetapan pemberitahuan|
|conflict|请先解除原绑定|請先解除原綁定|Remove the previous binding first|先に以前の登録を解除してください|기존 연결을 먼저 해제하세요|Nyahpaut peranti terdahulu dahulu|
|unavailable|推送渠道不可用|推播管道無法使用|Push channel unavailable|通知チャネルを利用できません|푸시 채널을 사용할 수 없습니다|Saluran pemberitahuan tidak tersedia|
|subscribe|订阅推送|訂閱推播|Subscribe to push|通知を登録|푸시 구독|Langgan pemberitahuan|
|unsubscribe|取消订阅|取消訂閱|Unsubscribe|登録解除|구독 취소|Batalkan langganan|
|denied|通知权限未开启|未開啟通知權限|Notifications are not allowed|通知が許可されていません|알림 권한이 없습니다|Kebenaran pemberitahuan tidak diberikan|
|categories|通知类别|通知類別|Notification categories|通知の種類|알림 유형|Kategori pemberitahuan|
|approval|人工审批|人工審批|Manual approval|手動承認|수동 승인|Kelulusan manual|
|question|智能体提问|智慧代理提問|Agent question|エージェントからの質問|에이전트 질문|Soalan ejen|
|conversation|会话结果|對話結果|Conversation result|会話の結果|대화 결과|Hasil perbualan|
|pipeline_failure|流水线失败|管線失敗|Pipeline failure|パイプラインの失敗|파이프라인 실패|Kegagalan saluran paip|
|pipeline_approval|流水线审批|管線審批|Pipeline approval|パイプラインの承認|파이프라인 승인|Kelulusan saluran paip|
|workflow_failure|工作流失败|工作流程失敗|Workflow failure|ワークフローの失敗|워크플로 실패|Kegagalan aliran kerja|
|alert|告警触发与恢复|警示觸發與復原|Alerts and recoveries|アラートと復旧|경보 및 복구|Amaran dan pemulihan|
|quietStart|静默开始|靜音開始|Quiet hours start|通知停止の開始|알림 중지 시작|Mula waktu senyap|
|quietEnd|静默结束|靜音結束|Quiet hours end|通知停止の終了|알림 중지 종료|Tamat waktu senyap|
|timezone|时区（必选）|時區（必選）|Time zone (required)|タイムゾーン（必須）|시간대(필수)|Zon waktu (wajib)|
|detected|检测到的时区|偵測到的時區|Detected time zone|検出したタイムゾーン|감지된 시간대|Zon waktu yang dikesan|
|notice|你有一条新通知|你有一則新通知|You have a new notification|新しい通知があります|새 알림이 있습니다|Anda menerima pemberitahuan baharu|

## 7. 实施包与验收

每行独占所列文件，共享文件由所属包串行合入，先冻结模型与接口，再接业务、客户端和生命周期，最后跨库验收。下列为实施归属，mobile/ 为规划工程。

|包|文件与职责|
|---|---|
|迁移|migration/mobile_push.rs、migration.rs、entities.rs、../migration.lock，按第 4 节顺序登记和生成锁|
|设置和撤销|accounts/{platform,auth,sessions,otp,workspace_admin}.rs、push/settings.rs，设置与第 2 节撤销调用|
|投递|push/{mod,devices,access,outbox,worker}.rs，绑定、授权、保存点、租约和清理|
|出站|push/providers.rs、../Cargo.toml，受限网络、签名和错误分类|
|会话|conversations.rs、conversations/{run,api,questions}.rs，统一回合结束判断与审批策略|
|执行与告警|pipelines/{runs,actions_run}.rs、pipelines/actions_run/job.rs、workflows/run.rs、notifications/alerts.rs，状态转换与授权复用|
|集成|main.rs、仓库根 Cargo.lock、服务端 i18n/{locale}.json，路由、生命周期、依赖锁和消息|
|Web|仓库根 src/app/Platform.tsx、src/shared/i18n/locales/resource-domain.json，平台表单和六语|
|App|仓库根 mobile/{lib,android,ios}/ 和 mobile/pubspec.yaml，按发行配置接入、订阅、深链和本地化|
|验收|服务端各包随模块维护测试，仓库根 e2e/push/ 维护端到端脚本，公共代码放 e2e/lib/，入口 npm run e2e -- push|

以下为实施后通过条件。每例独立准备两个工作区、不同账户及可控供应商，默认关闭例从空库开始。计数按每个合格绑定计算。

|编号|操作|通过条件|
|---|---|---|
|01|分别在空配置、损坏、仅开平台未订阅、拒绝系统权限、空分类下触发全部事件|无新任务、供应商 DNS、认证或发送；未明确订阅时无 SDK 初始化、取令牌或权限请求；前台同步、SSE、邮件和 Webhook 正常|
|02|Admin 保存凭据、旧 Web 省略 push 更新、并发旧版本写入、非 Admin 写入、清除与替换同传|旧配置逐字保留，后三者依次 409、403、400；清除确认后仅目标渠道撤销。测试秘密在所有响应、审计、跟踪、异常和持久缓存中检索为零|
|03|以 PAT、代理、跨用户或过期 access 调接口；保留有效 refresh 后触发事件，再令两者到期|非法身份拒绝，过期 access 返回 401；后台仅首次有效，期限不变。跨工作区解析 404|
|04|双账户并发 PUT 同安装不同令牌、不同安装同令牌（含跨渠道）；重放、轮换后注入旧 410、解绑再注册|每组仅一方成功，另一方 409；重放 binding 不变，新令牌有效，新 binding 不收旧任务、旧链接 404|
|05|逐一执行撤销表入口及账户停用，重复 DELETE，检查保留会话与其他工作区|目标秘密和摘要立即为空，任务取消，重复 204；保留范围不受影响，清理到期才物理删除|
|06|分别触发普通人工、平台人工、YOLO、自动批准、已决定、直接提问；用 CLI、API 和租约恢复结束回合|人工每请求一条，其余审批零条。未决可答问题每请求一条并抑制结果；暂停、已答、放弃零条|
|07|私聊和群聊由非 sponsor 用户发起，覆盖三种结果、取消、中断、介绍、来源不明和历史同步|仅三种有效结果发给真实用户，其他结果零条。撤权或处理后发送取消、解析 404|
|08|人工和环境关卡各进入并恢复 waiting，再并发排队；分别执行流水线、工作流失败和取消、告警触发与恢复|两种关卡各一次，排队零次；失败各一条给有权发起人，取消零条。告警同 ID 两种键各一次，未勾选者零条|
|09|三库分别强制外层回滚、子事务约束失败后继续业务写入并提交、并发重复键|外层回滚零任务；子事务失败业务两次写入均保留、无部分任务、只记脱敏码；重复键仅一条，其他异常不被吞掉|
|10|双节点争抢超百行，分别在领取后、计数后、供应商接受后杀进程，推进数据库时间|只按空闲槽领取，每租约一位持有者，过期可接管，旧回写零行，重试 event_id 不变且最多六次|
|11|并发入队和关闭再开启、换发行身份；模拟认证失败、429、5xx、超时与跨午夜及 DST|旧代零新发，认证暂停跨节点且不删设备，重配恢复。遵守退避、静默和 24 小时上限，静默不计次|
|12|构造非 443、混合 A/AAAA、特殊地址、重绑定、代理、302、证书错名和路径秘密|非公网、代理、重定向目标连接均为零；只用已验证地址，错名不发送 HTTP 数据，秘密无泄漏|
|13|SQLite、PostgreSQL、MySQL 分别空库、存量、重复升级、部分 DDL、同名异构及降级；验证 4096/4097 字节、密文上限、静默 -1/0/1439/1440 和未知枚举|原数据与历史锁不变，兼容结构可续建，异构阻断，降级不删表；合法边界通过，非法值拒绝|
|14|六语言在 1280、900、320 像素及横竖屏、放大字体、软键盘下操作配置、订阅、清除和冲突重载，逐类截图|无缺键、整页横滚、裁切或操作丢失。旧 Web、App、Runner 与升级服务器可用，无新协议帧|
|15|真机覆盖 APNs 两环境、FCM、无 GMS 分发器，锁屏、冷启动、多档案、重复点击和过期链接|系统仅展示通用译文，载荷严格三字段，定位正确且重新鉴权，无自动操作。未通过的分发器不得列为支持|

交付证据尚缺三库迁移和保存点实测、双节点故障注入、供应商凭据联调、Flutter 工程及真机结果、三档 Figma Screen/variant 和六语截图。以上用例均为验收标准，未执行。
