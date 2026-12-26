# 通知服务设计

2026-12-26 · 实施规格，尚未部署。服务端文件相对 `crates/server/src/`。四期依次增量上线，每期完成自己的迁移、权限、客户端和验收后即可使用。后期能力默认关闭，不预建表、不注册占位路由。第 1–7 节完整定义第一期。

|阶段|独立迁移|可交付结果|
|---|---|---|
|一期|notification_service|默认发行应用的内部事件推送和个人站内信，两者可单独订阅|
|二期|notification_direct|外部系统按成员直发，分应用和类别订阅、逐人结果与可配置限制|
|三期|notification_distribution|主题、角色授权广播、排期、取消和用量|
|四期|notification_channels_opt_in|营销同意与退订、WhatsApp 模板、推送失败后的限额短信|

**原有中心边界。** 保留 notification_channels、notification_templates、notification_deliveries、告警配置和原路由。普通发送走 notifications/center.rs 的 send_message → send_message_with_files → authorize → send_authorized，message 在 send_authorized 事务内调用。系统告警沿用配置时授权，send_system_notice 检查渠道启用，以系统身份调用 send_authorized。notifications/alerts.rs 的独立旧 Webhook 仍由 deliver 解密发送。evaluate 仅在 transition 为 Some 时于提交前追加新事件物化，原提交后 deliver 条件和次数不变。保留原 SMTP、附件、短信、机器人、Webhook 的角色、幂等、发送结果和恢复逻辑，移动任务不重试这些调用。沿用前台同步、SSE、Runner 和协议，无中继、历史补发或锁屏业务操作。

## 1. 平台开关与凭据

### 1.1 启动边界

新库、空配置、配置损坏、未知渠道均按关闭处理。仅当总开关开启、渠道开启、所需凭据齐备且未暂停时，渠道才可用。没有可用渠道时能力固定为 `{"enabled":false,"providers":[]}`。

- App 先用当前工作区会话查询能力。默认不订阅，关闭 FCM 自动初始化和原生自动注册。用户选定可用渠道和至少一个分类并明确订阅后，才申请系统权限、初始化该渠道、获取令牌并 PUT。拒绝授权不注册。空分类不启动 SDK，已绑定用户可全部关闭。冷启动先读安全存储中的订阅意愿并复核能力，收到通知只暂存随机标识。切换档案、退订或获知关闭时停止对应监听，移除最后一个订阅后停止渠道运行。无推送时进入前台、恢复和重连均拉取最新状态。
- 服务端仅保留现有路由、数据库配置读取及生命周期检查。设置保存只做本地校验和加密。仅在明确订阅且渠道可用的 PUT 中校验所选端点的 DNS。仅有可用渠道和有效非空订阅时启动该渠道投递，首个可发任务才创建供应商客户端、签名或换取访问令牌。由已有周期任务跨节点复查条件，关闭或无订阅时停用并释放缓存。无推送订阅不写移动任务、不访问供应商。撤销、清理和配置读写不依赖投递进程。
- 关闭总开关或单一渠道时在设置事务内更换受影响渠道的 `epoch`，取消其非终态任务，保留订阅。清除凭据或更换发行身份同时换代、取消非终态任务并撤销受影响绑定，重新发行后重新安装、登录并订阅。单纯同身份换密钥保留绑定和代次。上述换代取全新正 Snowflake 代次，永不复用，损坏配置恢复时全部换代并撤销无法确认身份的绑定。重新开启只接收新事件。并发晚提交的旧代行即使漏过批量取消也永远不能发送或解析。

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

省略 push 原样保留配置字节。省略渠道或开关保留旧值。拒绝显式 null、未知 push 字段和回传只读状态。FCM、APNs 各自整组替换或全部省略。清除用 `enabled:false,clear:true`，不得同时替换。开启凭据渠道要求配置完整，总开关由关转开要求至少一个可用渠道。用户可随时关闭总开关。认证暂停只由重新提交该渠道有效凭据解除。

|渠道|本地校验与固定出站|
|---|---|
|FCM|仅 service_account，提取 project_id、client_email、private_key，验证非空合法项目标识、邮箱及可解析 RSA 私钥。拒绝非标准 token_uri，忽略其余非必要字段。仅向 https://oauth2.googleapis.com/token 换取 messaging 授权，调用 https://fcm.googleapis.com/v1/projects/{project_id}/messages:send ，项目 ID 按单路径段编码。项目变更视为换身份。|
|APNs|p8 为 P-256 签名私钥，team_id 和 key_id 各匹配 `^[A-Z0-9]{10}$`，bundle_id 为点分非空 ASCII 字母数字或连字符段。sandbox、production 分别固定 api.sandbox.push.apple.com 和 api.push.apple.com 的 HTTPS 443 HTTP/2 POST /3/device/{token}。topic 使用 bundle_id。团队、包名或环境变更即换身份。|
|UnifiedPush|无平台密钥，端点和兼容性见第 5 节。|

`platform_state.push_config` 保存总开关及各渠道 enabled、epoch，凭据渠道另存 paused 和整组必要字段的密文，configured 由是否具有完整配置派生。用 `vault::aad` 生成平台记录 1 与渠道、工作区与设备行 ID 各自独立的 AAD，调用 `seal/open_secret`。密文为十六进制封装，最终配置、令牌密文和 source_ref 各自按 UTF-8 校验 ≤65535 字节，超限禁止截断。原始凭据和令牌不得进入 SQL；摘要和密文只允许以绑定参数写入和查询规定字段，禁止拼接 SQL 或记录参数值。原始凭据、路径、URL、令牌、摘要、密文、请求响应体、认证头和原始异常链不得进入响应、日志、跟踪、审计和客户端持久化缓存。禁用敏感请求调试输出。供应商失败仅输出固定码、HTTP 状态和内部事件 ID，禁止将异常交给保留路径的 `error::redact_urls` 或记录 context 的 `internal_fault`。设置审计只增加变更渠道、开关和操作类型。

## 2. 工作区订阅与点击

前缀 `W=/api/workspaces/{workspace}`。本节接口要求真实 Account、`require_session()` 和同用户 Scope，拒绝 PAT、DelegatedScope 和 `platform_tools::current_agent()`。只取路径解析的工作区和服务端账户、会话。HTTP 要求有效 access。后台按 `accounts/sessions::active` 语义检查账户启用、同一 session 仍属本人、access 或对应 refresh 至少一个未过期，不刷新、不续期。复用 `Scope::for_actor_in` 重新计算工作区权限。

**身份门槛。** accounts/workspace.rs::resolve_user 对超级管理员直接返回全部权限，workspace_admin.rs::authorize 也有管理员分支。Scope 和权限均不能证明在组。个人 HTTP、选人、收件、发送前、点击和后台清理复核均独立查 workspace_members，要求 workspace_id、user_id 匹配、state=active、账户启用。平台管理员无例外。偏好、设备、历史收件还要匹配原 member_id，退组重加不得继承。站内收件无需在线会话，推送还要求设备原会话有效。仅默认应用，拒绝 app_id 和外部类别。

ID 除随机标识外为正十进制字符串，时间为 UTC 毫秒。拒绝重复 JSON 键、未知字段及客户端指定归属。列表统一 resources/resource.rs 的 Spec、ListQuery、list 和 `{items,total,page,page_size}`，page、page_size 默认 1、20，正整数，页长封顶 200，默认 sort=-created_at、同向 id 破同值。过滤、鉴权在计数和分页之前完成，列表与计数共享同一可见集合。

|方法与路径|成功响应与条件|
|---|---|
|GET W/push-capabilities|200，例 `{"enabled":true,"providers":["fcm","apns","unifiedpush"]}`，只列可用渠道|
|PUT W/push-devices/{installation_id}|200，完整替换本人当前会话偏好、注册或轮换。仅可用渠道接受注册和更新，首次注册分类不能为空|
|GET W/push-devices/{installation_id}|200，当前会话的 active 绑定；没有本人有效绑定时 200 `{"state":"none","version":"…"}`，规则见下文。关闭期间仍可查和退订|
|DELETE W/push-devices/{installation_id}|带 `?version=`；200 `{"state":"none","version":"…"}` 无有效绑定也换新版本并返回，版本不匹配或他人有效绑定 409|
|GET W/push-events/{event_id}|200，返回第 3 节 kind 与 target，例 `{"kind":"approval","target":{"conversation_id":"101","turn_id":"102","request_id":"103"}}`|

PUT 全字段必传，禁止额外归属字段。**每个 PUT 必带 `version`**，取自最近一次 GET、PUT 或 DELETE 的响应；首次注册和明确重新订阅不带 `binding_id`，更新已有绑定（改偏好、轮换令牌）必须同时带 `binding_id`。GET 设备和 PUT 成功均返回下例去掉 token、增加 `binding_id`、`version` 与 `state:"active"` 的实际保存值。

```json
{"platform":"android","provider":"fcm","token":"<设备令牌>","locale":"zh-CN","timezone":"Asia/Kuala_Lumpur","categories":["approval","question","conversation","pipeline_failure","pipeline_approval","workflow_failure","alert"],"quiet_start":1320,"quiet_end":420}
```

- installation_id 为安全存储中的规范小写 UUIDv4，同安装跨账户共用。binding_id、event_id 分别用独立随机 128 位小写十六进制。iOS 用 `ios/apns`，Android 有 GMS 用 `android/fcm`，无 GMS 用 `android/unifiedpush`。token 为 1–4096 字节，拒绝控制字符和空白，APNs 用偶数位十六进制规范为小写，FCM 保持大小写，端点按第 5 节规范化。token_hash 为规范值 SHA-256 小写十六进制。
- locale 取第 6 节六值，timezone 必选有效 IANA 名称（≤64 字节），检测仅作建议。分类按示例顺序分别占位 1、2、4、8、16、32、64，去重，未知拒绝，告警须明确勾选。已绑定时空数组停发并取消未发任务。静默起止同为 null 或均为不同的 0–1439 整数。
- 锁顺序固定为 平台单例 → 工作区 → 账户 → 会话 → 成员 → 偏好 → 设备 → 通知父行 → 收件行 → 任务 → 尝试（同级按主键升序），只取需要的锁但不得逆序；已持工作区锁后禁止再取平台锁。PUT 先完成 DNS 校验，再取平台单例锁复核渠道代次与发行身份，然后依次取其余锁并持有至提交；更换身份、关闭渠道和撤销沿用同一顺序，因此旧身份的绑定不会晚于撤销提交。唯一键兜底。每工作区一个安装或一个规范化令牌只允许一个有效绑定，跨渠道也不例外。跨账户、跨会话、换渠道或令牌被另一安装占用均 409，先撤销旧绑定，不自动抢占。代次已变更则拒绝本次注册。**版本与订阅。** 每个安装行的 version 是全新 Snowflake，每次变更（注册、改偏好、轮换、撤销、失效）都换新值，永不复用，清理重建后也不会重复。GET 无行时在事务内插入 state=revoked 的占位行（platform、provider、令牌为 NULL，locale=en-US，timezone=UTC）并返回其版本；并发插入由唯一键兜底后重读。没有本人有效绑定时，GET 一律返回 `{"state":"none","version":"…"}`，不披露原归属，任何有权成员都可凭该版本明确订阅，因此换账号可以正常订阅。PUT 禁止在无行时创建，版本不等于当前值即 409。不带 binding_id 表示用户刚刚明确订阅，只在行无有效绑定时成功；带 binding_id 表示更新，须匹配本人、原会话、active 与 binding，绝不创建绑定、恢复已撤销绑定或覆盖更新后的偏好。他人的有效绑定使订阅得到 409，文案只提示此设备已有订阅。DELETE 必带 version：版本匹配且无有效绑定时仍原子换新版本并返回 200；匹配本人当前会话的有效绑定则撤销并换版；他人有效绑定或版本不匹配返回 409，禁止撤销后来的新绑定。任何请求响应丢失或得到 409 后，App 先 GET，再按本地当前意愿用新版本处理。开启以 GET 显示本人期望的有效绑定为完成；**关闭只以 DELETE 返回 200 为完成**，GET 显示 none 不算，因为此前的注册可能仍在途中。意愿已关闭时只会发 DELETE。关闭之前发出的请求版本必然过期，不能恢复订阅。占位行与其他撤销行一样 30 天后清理。改偏好保留 binding，取消已移除类别的任务。轮换只更新令牌、摘要并递增 token_version。撤销后仅由上述明确订阅复用安装行，生成新 binding，重置撤销审计，递增 token_version。App 在本地意愿已关闭时收到注册成功，或前台 GET 发现仍有有效绑定，立即 DELETE，不恢复订阅。唯一冲突不得泄露原账户。
- 深链按工作区、本人、原会话、当前 binding、渠道代次、分类、24 小时有效期及最新业务授权解析。只接受已开始尝试且未取消、未死亡的行，允许供应商接受至回写间点击。App 用 b 唯一匹配本地服务器档案和工作区，解锁、鉴权后用 e 查询。无法匹配直接丢弃，失效或已处理刷新列表，禁止自动审批、回答或执行。
- 复用 ApiError 的 `{"error":"本地化文案"}` 和现有 X-Error-Code 白名单。400 参数或凭据错误，401 登录失效，403 身份或入口权限不足，404 不存在、跨租户、非本人或目标不可见，409 绑定或设置版本冲突，503 渠道不可用。

### 个人站内信与移动记录

|方法与路径|请求、结果和边界|
|---|---|
|GET、PUT W/notification-preferences/1|200 `{version,categories}`，缺行 0 和 []。PUT 传这两项，按上述七类全量替换站内位图，缺行仅接受版本 0，写入版本加一，冲突 409。告警同样要求主动选择。关闭只影响将来收件，不改设备和历史信件|
|GET W/notification-inbox、GET W/notification-inbox/{id}|200，列表可筛 unread=true/false、category 单类。详情和列表项均为 `{id,kind,created_at,read_at,title,body,target}`，id 为父通知 ID，未读 read_at=null。标题用第 6 节对应类别译文（告警分触发、恢复），正文用 push.notice，target 见第 3 节。GET 不写状态|
|GET W/notification-inbox-count/1|200 `{unread}`，本人未删、未读、当前仍有权且目标有效的总数|
|POST W/notification-inbox-reads|传 `{"ids":["101"]}`（原数组 1–100 项，按 ID 去重）或 `{"all":true}` 二选一，200 `{updated,unread}`。锁定成员后首个一致性快照固定可见未读集合，全读仅覆盖该集合。限定本人并 CAS read_at IS NULL，保留首次时间，忽略不可见项，返回实际变更数及事务内剩余数|
|DELETE W/notification-inbox/{id}|204 幂等，不存在或非本人也不改任何行。仅本人可见行首次写 deleted_at/by，不改业务状态或独立内部推送|
|GET W/notification-push-deliveries、GET W/notification-push-deliveries/{id}|本区 notifications.read 且有来源查看权，按当前查看者的资源 View 范围过滤，不借收件人身份。200，按 notification_id、state、kind、provider 筛选。返回任务 id、notification_id、kind、provider、state、attempts、last_code、created_at、sent_at。详情附按 attempt_no 升序的 history（序号、outcome、http_status、reason_code、duration_ms、started_at、finished_at）。不含人员、正文、来源键、设备、绑定、令牌或租约|

本人收件箱列表、详情、计数和写操作逐次按第 3 节复核，失效立即排除，详情 404。站内阅读不检查推送开关、设备或移动 TTL。标读与删除不互相隐含。偏好、设备、标读、删除及后期提交和取消的实际变更同事务用 hosts::activity_in，限定操作者、动作、对象 ID、状态和变化字段名。沿用平台活动权限及保留期。

### 撤销入口

统一在原事务删除会话或成员前按相同筛选集撤销，保留原有 keep 例外。无事务入口补显式事务。设备 active → revoked，供应商确认失效则 active → invalid。两者立即清空 token_sealed、token_hash，写撤销审计，按旧 binding 取消 pending/leased 并使租约失效。账户停用覆盖所有绑定。设备操作只记录操作者、设备行 ID 和状态。自然过期及历史遗漏由周期扫描补偿。退组同事务物理删除该成员偏好、逻辑删除其收件行，普通退出保留站内信与偏好。

|accounts/ 文件及函数|范围|
|---|---|
|auth.rs · Account::resolve、logout、refresh、update_profile|分别为无有效续期或停用时确实删除的会话、登出 ID 集、失效 grant 对应会话、邮箱或密码变更后的其他会话。resolve 在事务内复核 token hash，防止误撤轮换后的会话|
|sessions.rs · revoke_one、revoke_all|覆盖 revoke、revoke_others 两个直接使用数据库连接的入口及平台 update_user、update_user_security、密码重置和管理 CLI 调用|
|otp.rs · changed；platform.rs · initialize|OTP 变更撤其他会话；初始化接管既有账户撤全部会话|
|workspace_admin.rs · delete_member|删除前由成员行读取 user_id，仅撤该工作区该用户；成员 ID 不作用户 ID|

## 3. 业务触发与入队

所有触发只认业务状态实际转换成功，写入点均在外层提交前。入队、发送前、点击解析均按同一规则复核权限与目标，移动路径另验设备，缺失或未知值拒绝。所有查询限定 workspace_id，无该列的子表经受限父表关联。下表 target 各字段均为字符串，数字 ID 用十进制，request_id 和 job_key 原样保留。

|kind|现有函数与触发条件|接收人和复核条件|target|
|---|---|---|---|
|approval|conversations/run.rs · platform_call_with_slots 须把现有 append 后的判定前移，在 append 前计算 approval::mode、automatic，显式传递人工标记。普通命令在 conversations/run.rs::append 写完 YOLO 决策后判定。仅新增人工未决项，排除自动、已决定和 ferry_ask_user|回合 owner，复用 conversations::decide，running 且租约有效、decision 为空、未 ended_undecided|conversation_id, turn_id, request_id|
|question|conversations/questions.rs · record 仅记录。下述回合结束点逐项检查 pending 的 ferry_ask_user，不用包含 paused 的 awaiting_worker_answer|回合 owner，复用 questions::answer 的 continue 前提，非活动、可回答、未暂停、未回答、未放弃。mark_ended_undecided 也标记提问，不能据此排除|conversation_id, turn_id, request_id|
|conversation|回合结束点实际转为 completed、failed 或 timed_out。存在可回答问题时抑制结果|仅可证明的真实发起人，复用 conversations::find 的 conversations.read 与可见范围|conversation_id, turn_id|
|pipeline_failure|pipelines/runs.rs · finish_in 更新行数为 1 且 failed|有效 triggered_by，scoped(Operation::View) 校验 pipelines.read 及 access::require_pipeline|pipeline_id, run_id|
|pipeline_approval|pipelines/actions_run.rs · execute_reserved 分派到 actions_run/job.rs · wait_for_approval 或 wait_for_environment，首次进入 waiting|复用 runs::approve，scoped(Operation::Run) 校验 pipelines.run 及资源 Run，运行仍 running、快照存在该 Job、Job 仍 waiting|pipeline_id, run_id, job_key|
|workflow_failure|workflows/run.rs · finish 最终带执行权条件的更新影响一行且 failed，排除转换成 cancelled 的分支|有效 triggered_by，workflows.read 及 authorized 中的 access::require(Operation::View)|workflow_id, run_id|
|alert_firing / alert_recovered|notifications/alerts.rs · evaluate 的 transition 为 Some，按 recovered 区分首次触发和恢复|主动订阅 alert 的成员，复用 detail 的 alerts.read 和工作区限制，事件仍处于对应状态|alert_event_id|

- 回合结束点为 `conversations/run.rs::{finish,claim}`（含租约过期 interrupted、提前失败）、`conversations/api.rs::{checkpoint,execute}`（最终完成和错误收尾）及 `conversations.rs::apply_cancellation` 实际结束分支。中间 checkpoint 和 stopping 不触发。每个结束点检查可回答问题，取消和中断不发结果。介绍、历史导入、终端同步和工作树操作均排除。审批和提问还须 conversations.run、find、find_turn、owner 一致、groups::execution 和 usable 通过。
- 私聊按 `send → messages::insert_private` 的同回合用户消息取 owner_id。群聊按 `groups::send_message → queue_turn` 的 ai_chat_turns.id → message_id → ai_chat_messages.id，验证同工作区、同会话、直接用户消息（role=user、agent_id=0、无调用方）和唯一正用户 ID。代理转发、外部或系统来源缺乏确证时不发。禁止拿群聊 Agent 的 added_by、relay 的 caller.added_by、回合 owner 或最后发言人补猜。其他系统发起的失败亦不广播。
- 两个等待函数共用事务化写入，替换各自 `job_state(...,"waiting",...)`。保留 pipeline_fence、run_id、job_key 和 started_at，检查父运行仍 running，CAS 仅 queued → waiting。已 waiting 继续轮询，已 approved 沿用批准分支，终态、取消或失去执行权禁止覆盖，按原取消或 ownership_lost 退出。仅成功转换一次才入队。acquire_job_group 在审批之后处理并发，写 pending，永不触发审批。
- source_id 依次取 turn_id、run_id 或 alert_event_id。source_ref 仅审批与提问的 request_id、流水线审批的 job_key，其他 NULL。dedup_key 为紧凑 UTF-8 JSON 数组 `[kind,"十进制来源ID",source_ref或null]` 的 SHA-256 小写十六进制，统一用 serde_json 序列化。父行按工作区与此键唯一，每 binding 每父行唯一；告警恢复复用事件 ID，由 kind 分开。禁止按更新时间、重试数、版本生成键。

### 事务与损失边界

业务包从上述私有函数抽取事务内共用判定，原入口与通知调用同一实现。新增 notifications::events::publish_in(s: &AppState, tx: &DatabaseTransaction, event: Event) 接收封闭枚举、来源 ID、必要子键和发起人证据，不接受业务方指定任意文本、地址或接收人。流水线 finish_in 返回实际变更给持有事务的 finish，保留取消调用的返回语义。工作流 finish 透传 ID 生成能力。

内部业务成功后、外层提交前用 `TransactionTrait::begin(&tx)` 建保存点。包括配置读取、选人、ID 分配、偏好复核及本事件全部行都只用该子连接，禁止从池新开事务或事务中联网。只有 ConnectionTrait 的位置把实际更新结果交给持有真实事务的调用方。按第 2 节锁序锁定复读至外层提交。没有合格收件偏好不写个人行，没有合格推送订阅不写任务，两者皆空不存内部事件。仅推送时也写逻辑父记录，不强造站内信。

同区 dedup_key 已有父行时跳过整个事件，不为后来订阅者补发。并发唯一冲突先显式 await 子 rollback，再精确识别 ux_nr_key、notification_recipients 主键或 ux_po_dedup 及对应原值，确认父行已存在则整事件结束，禁止对已有父行追加后来订阅者；禁止 INSERT IGNORE 或在已失败 PostgreSQL 子事务中继续查询。正常显式 await 子 commit。仅显式回滚成功且外层确认有效的普通通知错误可记固定码 push_enqueue_failed 后丢弃整事件，不补发。建立、释放、回滚失败，断连、整笔死锁回滚或外层有效性不明立即让业务失败，禁止依赖 Drop。外层回滚不得残留记录。

偏好缺行由成员锁保护。业务已持上游锁时只读平台快照，不逆序加锁。多事件写入先合并锁集合排序；SQLite 沿用串行写事务，PostgreSQL、MySQL 用行锁与条件更新，过时快照中止，不以进程锁替代。锁后重读成员、授权、偏好、绑定、分类和代次。一次事件写一个父行，每位站内订阅者一行，每个合格绑定一任务。仅移动时无收件行，仅站内时无任务。关闭推送不阻断站内物化。晚提交旧代只允许取消。领取和重查分开短事务，禁止持任务锁回取设备或平台。认证暂停另从平台锁开始。

## 4. 一期最终迁移

migration/notification_service.rs 在集成时串行追加至 migration.rs 实际登记末尾（核对时为 login_records），不依赖工作树、终端或另一套推送迁移。沿用 SeaQuery，以下为 SQLite、PostgreSQL、MySQL 三库共用的完整 DDL，字段类型、可空性、默认、检查与索引以此为准。正 Snowflake 由应用生成。每个新增 `*_at` 配 `*_by BIGINT NOT NULL DEFAULT 0`，系统写 0，用户操作写真实用户。所有引用按工作区和主键在应用内校验，不级联。设备可换绑，任务的成员、用户和供应商保留原值用于历史隔离与排障。

```sql
ALTER TABLE platform_state ADD COLUMN push_config TEXT NULL;

CREATE TABLE notification_preferences (
 workspace_id BIGINT NOT NULL, member_id BIGINT NOT NULL, user_id BIGINT NOT NULL,
 categories INTEGER NOT NULL DEFAULT 0, version BIGINT NOT NULL DEFAULT 1,
 updated_at BIGINT NOT NULL, updated_by BIGINT NOT NULL DEFAULT 0,
 PRIMARY KEY (workspace_id,member_id),
 CHECK (workspace_id>0 AND member_id>0 AND user_id>0 AND version>0),
 CHECK (categories BETWEEN 0 AND 127)
);

CREATE TABLE notification_requests (
 id BIGINT NOT NULL PRIMARY KEY, workspace_id BIGINT NOT NULL,
 kind VARCHAR(32) NOT NULL, source_id BIGINT NOT NULL, source_ref TEXT NULL,
 dedup_key VARCHAR(64) NOT NULL,
 finished_at BIGINT NULL, finished_by BIGINT NOT NULL DEFAULT 0,
 created_at BIGINT NOT NULL, created_by BIGINT NOT NULL DEFAULT 0,
 CHECK (id>0 AND workspace_id>0 AND source_id>0),
 CHECK ((kind IN ('approval','question','pipeline_approval')
         AND source_ref IS NOT NULL AND source_ref<>'') OR
        (kind NOT IN ('approval','question','pipeline_approval') AND source_ref IS NULL))
);
CREATE UNIQUE INDEX ux_nr_key ON notification_requests(workspace_id,dedup_key);
CREATE INDEX ix_nr_time ON notification_requests(finished_at,id);

CREATE TABLE notification_recipients (
 workspace_id BIGINT NOT NULL, notification_id BIGINT NOT NULL,
 member_id BIGINT NOT NULL, user_id BIGINT NOT NULL,
 created_at BIGINT NOT NULL, created_by BIGINT NOT NULL DEFAULT 0,
 read_at BIGINT NULL, read_by BIGINT NOT NULL DEFAULT 0,
 deleted_at BIGINT NULL, deleted_by BIGINT NOT NULL DEFAULT 0,
 CHECK (workspace_id>0 AND notification_id>0 AND member_id>0 AND user_id>0),
 PRIMARY KEY (notification_id,member_id)
);
CREATE INDEX ix_nt_box ON notification_recipients(workspace_id,member_id,deleted_at,created_at,notification_id);
CREATE INDEX ix_nt_unread ON notification_recipients(workspace_id,member_id,deleted_at,read_at);

CREATE TABLE push_devices (
 id BIGINT NOT NULL PRIMARY KEY,
 workspace_id BIGINT NOT NULL,
 member_id BIGINT NOT NULL,
 user_id BIGINT NOT NULL,
 session_id BIGINT NOT NULL,
 installation_id VARCHAR(36) NOT NULL,
 binding_id VARCHAR(32) NOT NULL,
 platform VARCHAR(16) NULL,
 provider VARCHAR(16) NULL,
 token_sealed TEXT NULL,
 token_hash VARCHAR(64) NULL,
 token_version BIGINT NOT NULL DEFAULT 1,
 version BIGINT NOT NULL,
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
 CHECK (id > 0 AND workspace_id > 0 AND member_id > 0 AND user_id > 0 AND session_id > 0 AND token_version > 0 AND version > 0),
 CHECK ((platform IS NOT NULL AND provider IS NOT NULL AND
         ((platform='ios' AND provider='apns') OR
          (platform='android' AND provider IN ('fcm','unifiedpush'))))
        OR (state<>'active' AND platform IS NULL AND provider IS NULL)),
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
 notification_id BIGINT NOT NULL,
 member_id BIGINT NOT NULL, user_id BIGINT NOT NULL,
 provider VARCHAR(16) NOT NULL,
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
 CHECK (id > 0 AND workspace_id > 0 AND device_id > 0 AND notification_id > 0 AND channel_epoch > 0),
 CHECK (member_id>0 AND user_id>0 AND provider IN ('apns','fcm','unifiedpush')),
 CHECK (state IN ('pending','leased','sent','cancelled','dead')),
 CHECK (attempts BETWEEN 0 AND 6 AND version >= 0 AND expires_at > created_at),
 CHECK (state<>'pending' OR attempts<6),
 CHECK ((state='leased' AND lease_owner IS NOT NULL AND lease_until > 0) OR
        (state<>'leased' AND lease_owner IS NULL AND lease_until=0)),
 CHECK ((state='sent' AND sent_at IS NOT NULL) OR (state<>'sent' AND sent_at IS NULL))
);
CREATE UNIQUE INDEX ux_po_event ON push_outbox(event_id);
CREATE UNIQUE INDEX ux_po_dedup ON push_outbox(binding_id,notification_id);
CREATE INDEX ix_po_binding ON push_outbox(device_id,binding_id,state);
CREATE INDEX ix_po_due ON push_outbox(state,next_at,id);
CREATE INDEX ix_po_lease ON push_outbox(state,lease_until,id);
CREATE INDEX ix_po_retention ON push_outbox(state,updated_at);
CREATE INDEX ix_po_parent ON push_outbox(notification_id,state,id);
CREATE INDEX ix_po_list ON push_outbox(workspace_id,created_at,id);

CREATE TABLE notification_attempts (
 outbox_id BIGINT NOT NULL, attempt_no INTEGER NOT NULL,
 token_version BIGINT NOT NULL, outcome VARCHAR(16) NOT NULL,
 http_status INTEGER NULL, reason_code VARCHAR(64) NULL, duration_ms INTEGER NULL,
 started_at BIGINT NOT NULL, started_by BIGINT NOT NULL DEFAULT 0,
 finished_at BIGINT NULL, finished_by BIGINT NOT NULL DEFAULT 0,
 PRIMARY KEY (outbox_id,attempt_no),
 CHECK (outbox_id>0 AND attempt_no BETWEEN 1 AND 6),
 CHECK (token_version>0),
 CHECK (http_status BETWEEN 100 AND 599 AND duration_ms>=0),
 CHECK (outcome IN ('started','accepted','temporary','permanent','unknown')),
 CHECK ((outcome='started' AND finished_at IS NULL)
     OR (outcome<>'started' AND finished_at IS NOT NULL))
);
```

- kind 由应用严格限定为第 3 节八值。规范 ASCII 标识严格比较，三库都在应用校验全部宽度、枚举和 CHECK，覆盖 SQLite 宽度与旧 MySQL 忽略 CHECK 的差异。MySQL 用 InnoDB、utf8mb4，索引均小于 767 字节。安装键不含用户，令牌唯一索引允许多个 NULL，三库无需条件索引。收件行以通知和原成员联合主键唯一标识，移动尝试由任务关联供应商。不得把业务正文复制到内部通知。
- 逐一比较列、表、约束和索引，完整则跳过，缺表或缺索引才创建，平台缺列才追加，异构停止。MySQL 部分 DDL 提交后可续建。评估 ALTER 锁，保持历史迁移及哈希，生成新增锁条目，不回填旧事件。每期新增结构先独立评审，混跑期间不开放该期写入和执行，所有节点兼容后开放。
- **四期统一回退规则。** main.rs 启动执行 Migrator::up，Cargo.lock 锁定的 sea-orm-migration 2.0.4 在 migrator/exec.rs 拒绝数据库已应用而程序缺失的迁移。先关闭该期入口、停领取、排空在途并取消剩余任务，保留表、列和迁移记录，自动 down 拒绝破坏性回退。仅能启动含全部已应用迁移登记、兼容读取新增结构且关闭该期功能的兼容版本。禁止直接换回缺登记旧二进制。每期三库均须实际启动兼容回退版。

## 5. 投递与网络边界

### 状态机

数据库时间用 db::now_expr。新任务 pending、next_at=创建时刻、expires_at=父行 created_at 加 24 小时，已过期不插入。每轮按到期时间与 id 最多扫描 100 个候选，有空槽才逐个领取，不预租。任务初始 attempts=0、version=0、lease_owner=NULL、lease_until=0。每次 CAS 都匹配 id、原状态、version，恰好一行才成功，version 加一并更新审计。离开 leased 清 lease_owner、lease_until=0。

|转换|条件、动作与失败反馈|
|---|---|
|pending 或过期 leased → leased|到期或原租期已过，预算 <6、未过 TTL、渠道未暂停。写唯一实例 owner 和 30 秒租期，接管时旧 started 封为 unknown|
|leased → leased|发送前再验 owner、最新 version、lease_until 大于数据库当前时间、原设备、binding、token_version、成员与渠道代次、分类、会话、父项和业务授权。剩余不足完整请求先 CAS 续至 30 秒；计数前再查，CAS attempts+1 同事务插 started，提交后才发包|
|leased → pending|静默或暂停不空耗预算；临时错误按下述规则重排，已计次不退。所有回 pending 路径均先执行下方预算裁决|
|pending 或 leased → cancelled|关闭、撤销、过期、目标失效、分类关闭、代次不符或重排越过截止；晚提交旧代行由扫描收敛|
|leased → sent|供应商明确接受，写 sent_at，尝试 accepted。不是送达回执|
|leased → dead|永久拒绝或第六次失败。确证失效先使本行死亡，再使绑定 invalid 并取消同绑定其余任务|
|过期 leased 且 attempts=6 → dead|独立收尾只验 id、version、leased、lease_until≤数据库当前时刻和次数，无需原 owner 或活租约，封未结尝试 unknown，禁止第七次|

回写同样要求 owner、最新版本、活租约、绑定与代次，旧回写零行。取消或失租遗留 started 由取消或接管事务封 unknown。网络中断和接受后崩溃可重复，预算写完即使未发包也消耗一次。App 按服务器档案、binding_id、event_id 去重，系统抢先展示仍会重复。一次 DNS、鉴权与发送合计 ≤10 秒，能设置的供应商 TTL 不超剩余寿命。超时、429、5xx 延后 min(30×2^(n−1),3600) 秒加 0–1 秒抖动，与合法 Retry-After 取较晚值；截止不再发。静默按设备当地分钟左闭右开，跨午夜取并集，从当前 UTC 逐分钟找下一真实非静默分钟以覆盖 DST 重复和跳时，重新领取再次核对。

FCM UNREGISTERED、APNs 410、UnifiedPush 404/410 仅按发送快照设备、binding 和 token_version 失效。FCM/APNs 确证平台认证失败按发送快照设置版本和渠道代次，在平台锁内 CAS 持久 paused 并增加设置版本，各节点停止该渠道领取，保留设备；其他端点拒绝不触发全局暂停。未耗尽任务等重配仍受 TTL 限制。静默时 next_at 写首个允许分钟，临时失败写退避截止，轮换和暂停写数据库当前时间，暂停期间不领取。重排时间达到或超过 expires_at 时取消。

**统一预算裁决。** 仍持有效租约但 token_version 改变时，忽略旧响应全部副作用，本次 started 封 unknown，未耗尽立即重排。每条回 pending 的路径（含轮换、暂停和静默）先检查 attempts，达到 6 直接 dead，禁止 pending 且 attempts=6。失租旧方零写，由接管或独立收尾封结。即使渠道暂停、无订阅也运行过期和耗尽扫描。终态不可逆。

尝试与计次或结束 CAS 同事务，started 记录发送快照 token_version，完成填 finished_at、可得的 HTTP 状态和非负耗时。接受、可重试拒绝、永久拒绝分别记 accepted、temporary、permanent，结果不明记 unknown。reason_code 与任务 last_code 仅用 accepted、timeout、rate_limited、provider_error、auth、invalid_token、rejected、rotated、expired、revoked、disabled、stale、unknown，无原因置 NULL。FCM 成功响应含消息名、APNs 200、兼容分发器 2xx 算接受。关闭无法撤回已发包，接受不证明设备送达或用户已读。

每天按主键小批复核后物理删除终态满 7 日的任务及尝试、撤销或失效满 30 日的设备。内部父行以最后任务终结时刻（无任务取创建时刻）起保留 30 日，连收件行清理。无任务随创建写父行 finished_at，否则在父行锁下最后任务终结时同事务写入，清理不得早于收尾。旧中心保留策略不变。

### 载荷与 UnifiedPush

业务数据严格固定为 `{"v":"1","b":"<binding_id>","e":"<event_id>"}`。FCM data 或 APNs 自定义字段承载该三项，系统展示仅用设备语言的 push.notice。UnifiedPush 只允许接受 HTTPS POST 原始 UTF-8 JSON（application/json、上述三个字段、2xx 接受）并原样转交 App 的分发器，App 本地展示相同文案。禁止业务名称、内容、命令、账户、URL 和操作按钮。要求 Web Push 密钥、加密封装或其他格式的分发器不支持。发行端只列入通过此契约真机验证的分发器，未验证时不提供该选项。**没有通过验证的分发器时，服务端拒绝启用 UnifiedPush，能力接口不返回该渠道，注册拒绝且禁止出站。** 开放后服务端还校验端点主机属于该发行版本批准的分发器范围，并执行以下全部网络限制。目前无已验证分发器，后台唤醒、离线保留和各系统展示均待验证。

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

三档均禁止整页横滚，长标签、放大字体可折行，超长密钥仅输入框内滚动，操作不被遮挡。列表统一 ResourceTable，表单统一 ResourceForm，复用现有导航和设计系统。列表从 main 起逐层 flex-1 或网格拉伸，页脚贴底，仅数据区滚动。加载禁重复操作，空态显示有权入口，失败可重试，403 隐藏越权操作，404 刷新，409 重载，503 提示停用。未知状态只读拒发，0 与空分开，超限拒绝，长列表分页。

|页面|Desktop|Pad|Phone|
|---|---|---|---|
|Web 和 Flutter 收件箱|列表详情双栏，未读和类别筛选|列表进入详情，返回保留选择与滚位|单列卡片，标读、全读、删除可达|
|个人偏好与 Flutter 设备|站内和设备分组，分别保存|抽屉导航，旋转保留非秘密草稿|先站内再设备和静默，退订常可达|
|Web 移动投递只读记录|列表和尝试详情抽屉|工具换行，详情全宽|卡片进详情，状态、时间与尝试逐项折行|

详情加载成功后单独标读，全读、删除均先确认。站内和设备均不预选，静默关闭清空两端。Flutter 令牌回调只更新当前档案、区和原会话的有效绑定，退订先停止本地意愿并 DELETE，离线未成功显示待重试，不声称服务端已撤销。切换后迟到的回调丢弃。前台、恢复及重连重拉未读与业务列表。

下表键统一加 `push.` 前缀，Web 使用 resource-domain 命名空间。渠道名、Team ID、Key ID、Bundle ID、IANA 标识为原样技术值。服务端错误、App 和 Web 按使用位置取同一行译文。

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

通知中心补充以下键。保存、取消、确认、删除、加载、空态、登录失效、无权、未找到、版本冲突及重试复用各端通用译文。设备冲突用 push.conflict，输入错误用 push.invalid，渠道关闭用 push.unavailable。固定原因只展示本地化结果和技术码，禁止显示原始异常。

|notification.*|zh-CN|zh-TW|en-US|ja-JP|ko-KR|ms-MY|
|---|---|---|---|---|---|---|
|inbox|通知收件箱|通知收件匣|Notification inbox|通知受信箱|알림 수신함|Peti masuk pemberitahuan|
|unread|未读|未讀|Unread|未読|읽지 않음|Belum dibaca|
|readAll|全部标为已读|全部標為已讀|Mark all as read|すべて既読にする|모두 읽음으로 표시|Tandakan semua sebagai dibaca|
|requests|发送记录|傳送記錄|Send records|送信記録|발송 기록|Rekod penghantaran|
|attempts|投递尝试|傳送嘗試|Delivery attempts|送信試行|전송 시도|Percubaan penghantaran|
|accepted|服务商已接受|服務商已接受|Accepted by provider|事業者が受付済み|제공업체 접수 완료|Diterima oleh penyedia|
|expired|记录已过期|記錄已過期|Record expired|記録の期限切れ|기록 만료|Rekod tamat tempoh|
|markRead|标为已读|標為已讀|Mark as read|既読にする|읽음으로 표시|Tandakan sebagai dibaca|
|confirmReadAll|将所有通知标为已读？|將所有通知標為已讀？|Mark all notifications as read?|すべての通知を既読にしますか？|모든 알림을 읽음으로 표시할까요?|Tandakan semua pemberitahuan sebagai dibaca?|
|confirmDelete|删除这条通知？|刪除此通知？|Delete this notification?|この通知を削除しますか？|이 알림을 삭제할까요?|Padam pemberitahuan ini?|
|alert_firing|告警触发|警示觸發|Alert triggered|アラート発生|경보 발생|Amaran dicetuskan|
|alert_recovered|告警恢复|警示解除|Alert resolved|アラート復旧|경보 해제|Amaran selesai|
|pending|待发送|待傳送|Pending|送信待ち|발송 대기|Menunggu penghantaran|
|leased|处理中|處理中|Processing|処理中|처리 중|Sedang diproses|
|dead|发送失败|傳送失敗|Failed|送信失敗|발송 실패|Penghantaran gagal|
|cancelled|已取消|已取消|Cancelled|キャンセル済み|취소됨|Dibatalkan|
|temporary|暂时失败|暫時失敗|Temporary failure|一時的な失敗|일시적 실패|Kegagalan sementara|
|permanent|永久拒绝|永久拒絕|Permanently rejected|恒久的な拒否|영구 거부|Ditolak secara kekal|
|unknown|结果未知|結果未知|Unknown outcome|結果不明|결과 알 수 없음|Hasil tidak diketahui|

sent 映射 accepted，started 映射 leased。技术字段 HTTP、ID 和毫秒单位沿用现有格式。

## 7. 一期实施包与验收

先冻结 HTTP、表和事件契约，再接业务、投递与客户端，最后串行集成共享入口和锁文件。每行独占文件，单测归模块所有者，生成文件只改输入并重新生成。后期扩展同一文件仍由原包负责。

|包|唯一文件集合与职责|
|---|---|
|模型|migration/notification_service.rs、migration.rs、entities.rs、../migration.lock；迁移及实体生成|
|生命周期|accounts/{platform,auth,sessions,otp,workspace_admin}.rs、notifications/settings.rs；设置、版本与撤销入口|
|个人|notifications/{devices,preferences,inbox}.rs；绑定、收件和个人接口|
|事件|notifications/{events,access}.rs；事件枚举、授权复核、保存点|
|业务|conversations.rs、conversations/{run,api,questions}.rs、pipelines/{runs,actions_run}.rs、pipelines/actions_run/job.rs、workflows/run.rs、notifications/alerts.rs；实际转换点，并提供事务内复用的资源授权判定|
|中心|notifications/records.rs；脱敏查询，原中心发送代码保持不动|
|执行|notifications/{outbox,worker,providers}.rs、../Cargo.toml；物化、租约、网络、清理|
|集成|main.rs、notifications/mod.rs、根 Cargo.lock、服务端 i18n/{locale}.json；路由、任务、模块、依赖锁和译文|
|Web|根 src/app/Platform.tsx、src/features/notifications/、src/shared/i18n/locales/{notifications,resource-domain}.json、src/app/App.tsx、src/app/nav.ts；共享表单、列表与菜单|
|App|兄弟工作树 ../mobile-app/mobile/ 下 lib/、android/、ios/、test/、l10n/mobile.json、tool/generate/l10n.dart、pubspec.yaml、pubspec.lock；原生桥、页面、安全存储、六语|
|验收|根 e2e/notifications/、e2e/push/ 和 e2e/lib/ 公共代码；不在 scripts 下放用例|

以下均为实施后门槛。准备两个工作区、两个普通账号、一个非成员平台管理员、多个安装、可控数据库时间和供应商。推送用例按每合格绑定计数，未指定站内时关闭站内订阅。实施后串行运行 cargo check --workspace、cargo test --workspace、npm run typecheck、npm run build、Flutter analyze/test 及真机验证，端到端使用 npm run e2e -- push 和 npm run e2e -- notifications，列表高度覆盖 e2e/shell/test-list-fill-ui.mjs。

|编号|操作|通过条件|
|---|---|---|
|01|分别在空配置、损坏、仅开平台未订阅、拒绝系统权限、空分类下触发全部事件|无新任务、供应商 DNS、认证或发送；未明确订阅时无 SDK 初始化、取令牌或权限请求；前台同步、SSE、邮件和 Webhook 正常|
|02|Admin 保存凭据、旧 Web 省略 push 更新、并发旧版本写入、非 Admin 写入、清除与替换同传|旧配置逐字保留，后三者依次 409、403、400；清除确认后仅目标渠道撤销。测试秘密在所有响应、审计、跟踪、异常和持久缓存中检索为零|
|03|以 PAT、代理、跨用户或过期 access 调接口；保留有效 refresh 后触发事件，再令两者到期|非法身份拒绝，过期 access 返回 401；后台仅首次有效，期限不变。跨工作区解析 404|
|04|双账户并发 PUT 同安装不同令牌、不同安装同令牌（含跨渠道）；重放、轮换后注入旧 410、解绑再注册|每组仅一方成功，另一方 409；重放 binding 不变，新令牌有效，新 binding 不收旧任务、旧链接 404|
|05|逐一执行撤销表入口及账户停用，重复 DELETE，关闭前发出的注册、更新、删除在关闭后和 30 天清理后到达，同设备换账号订阅，检查保留会话与其他工作区|目标秘密和摘要立即为空，任务取消，迟到请求全部 409 且不恢复订阅、不影响新绑定，换账号订阅成功；保留范围不受影响，清理到期才物理删除|
|06|分别触发普通人工、平台人工、YOLO、自动批准、已决定、直接提问；用 CLI、API 和租约恢复结束回合|人工每请求一条，其余审批零条。未决可答问题每请求一条并抑制结果；暂停、已答、放弃零条|
|07|私聊和群聊由非 sponsor 用户发起，覆盖三种结果、取消、中断、介绍、来源不明和历史同步|仅三种有效结果发给真实用户，其他结果零条。撤权或处理后发送取消、解析 404|
|08|人工和环境关卡各进入并恢复 waiting，再并发排队；分别执行流水线、工作流失败和取消、告警触发与恢复|两种关卡各一次，排队零次；失败各一条给有权发起人，取消零条。告警同 ID 两种键各一次，未勾选者零条|
|09|三库分别强制外层回滚、子事务约束失败后继续业务写入并提交、并发重复键|外层回滚零任务；子事务失败业务两次写入均保留、无部分任务、只记脱敏码；重复键仅一条，其他异常不被吞掉|
|10|双节点争抢超百行，分别在领取后、计数后、供应商接受后杀进程，推进数据库时间|只按空闲槽领取，每租约一位持有者，过期可接管，旧回写零行，重试 event_id 不变且最多六次|
|11|并发入队和关闭再开启、换发行身份；模拟认证失败、429、5xx、超时与跨午夜及 DST|旧代零新发，认证暂停跨节点且不删设备，重配恢复。遵守退避、静默和 24 小时上限，静默不计次|
|12|构造非 443、混合 A/AAAA、特殊地址、重绑定、代理、302、证书错名和路径秘密|非公网、代理、重定向目标连接均为零；只用已验证地址，错名不发送 HTTP 数据，秘密无泄漏|
|13|SQLite、PostgreSQL、MySQL 分别空库、存量、重复升级、部分 DDL、同名异构及降级；验证 4096/4097 字节、密文上限、静默 -1/0/1439/1440 和未知枚举|原数据与历史锁不变，兼容结构可续建，异构阻断，兼容版实际启动且数据保留，缺登记版启动失败；合法边界通过，非法值拒绝|
|14|六语言在 1280、900、320 像素及横竖屏、放大字体、软键盘下操作配置、订阅、清除和冲突重载，逐类截图|无缺键、整页横滚、裁切或操作丢失。旧 Web、App、Runner 与升级服务器可用，无新协议帧|
|15|真机覆盖 APNs 两环境、FCM、无 GMS 分发器，锁屏、冷启动、多档案、重复点击和过期链接|系统仅展示通用译文，载荷严格三字段，定位正确且重新鉴权，无自动操作。未通过的分发器不得列为支持|
|16|非成员超级管理员逐一访问个人接口，再用正常成员退组重加并重放旧链接|非成员无收件或绑定，新成员偏好为空，旧信不可读，旧链接 404|
|17|第 5、6 次发送时换令牌，分别返回成功和 410，再模拟第六次失租、暂停|持租旧响应为 unknown，不改新令牌，第五次可重排，第六次 dead，失租旧写零行且扫描终结，无第七次|
|18|只开站内、只开设备、两端都开、全关；翻页、未读、批量或全读与新信并发、重复删除、撤业务权限|四种组合分别只有个人行、只有移动路由、两者各自去重、无新内部记录。未读准确，新增不被旧全读覆盖，无权内容不可见|
|19|三库注入保存点建立、释放、回滚失败及整笔事务失效；并发偏好更新和重复事件|不可恢复时业务失败，无半批。偏好冲突 409，重复事件不向后来订阅者补发|
|20|普通渠道权限允许和拒绝、系统告警配置渠道和独立 Webhook 各跑触发、无变化、恢复；另测 SMTP、附件、短信、机器人|原授权及出站次数与升级前相同，无变化零新增，移动重试不触发旧渠道|
|21|有无 notifications.read、撤来源查看权、跨区查移动列表与详情；推进 7、30 日清理|无权零泄露，有权仅见脱敏字段，尝试随任务删除，父行、收件及设备按各自期限清理|
|22|六语、1280/900/320 像素、横竖屏、放大字体和键盘走通各页与 409 重载，列表另测 1280×800 和 900×600|逐档截图，无缺键、遮挡、整页横滚或操作丢失，页脚贴底。无密钥残留，旧客户端、告警、附件、邮件、短信、机器人和 Runner 无回归|

## 8. 二期 · 按成员即时发送

**增量迁移 notification_direct。** 保留一期默认应用和原调用。新增下表，所有工作区数据按 workspace_id 隔离，时间审计、加密、版本冲突及锁序沿用一期。此期不接收主题、广播、排期或取消参数。

|新增结构|唯一键和用途|
|---|---|
|push_apps|app_id 唯一，非默认应用的开关、凭据密文、暂停和渠道代次。default 继续读原配置。平台设置 push.apps 按键补丁，沿用一期整组校验与撤销，AAD 加应用键。应用键匹配 `^[a-z][a-z0-9_-]{0,63}$`，含默认最多 32 个，仅停用不改名|
|notification_policies|工作区唯一，enabled、三个可空覆盖值、epoch、version。平台默认、上限、开关和代次放平台设置新增配置|
|notification_categories|区、应用、类别键唯一，六语名称、启用、版本和代次。键同应用键，保留内部枚举，不复用停用键作新用途|
|notification_category_preferences|区、应用、member_id、类别键、渠道、绑定唯一。站内绑定用空串，移动用本人当前 binding_id。存 user_id 与连续开启起点，无行关闭|
|notification_direct|父通知 ID 唯一，原发送 user_id/member_id、请求摘要、应用、类别、渠道、加密内容快照、不可用序号、平台/工作区/类别和可用渠道代次、截止、状态与版本。索引区和创建时间|
|notification_results|父 ID、user_id 唯一，原 member_id、站内结果、存入时间、移动路由、原因和各终态计数，按区、用户、存入时间索引。任务终结同事务累计，尝试清理不丢汇总|

设备、收件、父行追加 app_id 默认 default，原安装与令牌唯一性仍跨应用。为非默认应用新增 notification_app_preferences，按区、应用、成员唯一保存内部站内位图及版本，默认应用仍用原表。内部事件在每个应用独立选人，非默认父键在原摘要输入末尾加应用键。所有个人接口用 app_id 选应用，省略只取 default，未知拒绝。详情、未读、全读、删除、深链和设备轮换都限定应用。旧客户端省略新增偏好字段时保留其值。

### 类别与限制

- GET W/notification-categories?app_id=… 列本区启用类别，真实成员可读。工作区 owner 会话 PUT W/notification-categories/{key} 传 app_id、version、六语 names 和 enabled，版本 0 新建。偏好和设备 PUT 分别以 external_categories 数组全量替换对应选择，空数组退订全部外部类别。开启写同意时间，关闭删除对应行，重新开启重置时间，轮换同绑定令牌不改变起点。选外部类别也满足设备首次非空要求。用户逐项选择，未选不收，站内关闭同时取消该类别本人未发外部推送。类别停用换代并取消对应未发任务。内部两种订阅仍相互独立。
- Admin 经平台设置配置 external_enabled 和每项 `{default,max}`。GET W/notification-policies/1 要求 notifications.read，返回 version、own、平台默认、最大值和 effective。PATCH 仅本区 owner 真实会话，传 version、enabled 和以下三项。缺行版本 0、关闭、全继承。平台和本区都开启才接收外部请求，任一关闭换自身代次并取消旧代未完成外部发送。推送总开关仅管移动。
- sends_per_minute、daily_per_user、retention_days 均为正整数，初始默认依次 **10、10、30**。平台启用前必须逐项设置最大值且满足 default ≤ max。区值 null 继承，否则只能收紧，不得超过平台默认或最大值，越界 400。生效取平台默认、最大值和非空区值的最小值，平台下调立即钳制。不把三个初始值写作固定上限。
- 工作区锁内按数据库当前时间滚动过去 60000 毫秒统计新外部请求，含已取消，重放不扣，超限 429、Retry-After 60，不落库。成员锁内按 UTC 日统计本区该用户跨应用实际存入的外部通知，每父一次，已读、已删、退组重加不退额，重试和多设备不重复扣。超额跳过该人全部渠道。内部事件不占额度。
- retention_days 只适用于外部通知：父行终结后按生效值保留站内信、正文、结果及幂等键。一期内部通知的保留规则不变；缩短任何既有历史数据的保留期须另行确认并评审清理方案。按当前设置每天小批清理，到期立即不可读，先清关联尝试和任务再删收件、结果和父行。移动明细最多保留终态 7 日，失效设备仍按 30 日清理。全部收件已删或跳过且物化结束可提前擦除正文。既有审计和后期匿名日汇总分别保留。

### 提交、查询与验收

POST W/notification-requests 接受真实会话或 accounts/api_tokens.rs::authenticate 的同区 PAT，token_workspace 必须匹配，要求 notifications.send、members.read 和活跃成员，拒绝代理与委托。提交、物化、出站前均复核开关、原发送成员行及权限、原接收成员行和订阅，失权取消未发部分。已提交操作不保存 PAT，撤 PAT 阻断新提交。外部点击另验原成员、应用与未删收件行，仅返回 notification_id 进入站内详情。

```json
{"client_id":"release.42","app_id":"default","category":"release","targets":["101","102"],"channels":["inbox","push"],"content":{"en-US":{"title":"Update","body":"A new version is available."}},"ttl_seconds":3600}
```

- client_id 为 1–128 可见 ASCII，不含秘密。父 kind=external，source_id=id，source_ref=NULL，dedup_key 取紧凑 JSON `["external",actor_member_id,client_id]` 的 SHA-256。请求摘要补固定默认、递归排序对象键、渠道去重排序，**targets 保持输入顺序及所有重复位置**。先验主体权限再查键，再验动态条件与额度。同键同摘要 200 原 ID、当前状态和原 unavailable，改序、增删重复位置或异参 409。工作区锁和唯一键收敛竞争，冲突回滚后重读。保留期外不保证去重。
- targets 为 1–100 个本区用户 ID，按原位置逐项解析，未知或不可见仅返回从 0 开始的 unavailable 序号，重复无效项逐个返回。有效项按用户去重并固定原成员 ID。app_id、category 必填，channels 必含 inbox，可附 push。ttl_seconds 整数 1–86400，默认 86400，从提交起算，外部任务 expires_at 取该截止，控制物化和推送，站内保留另计。禁止任意地址和内部类别。
- content 与 `{template_id,variables}` 二选一，后者需 notifications.read、当前工作区原 text 模板，沿用 notifications/center.rs::render 和变量校验。前者非空六语子集，必须有 en-US；单语模板用原语言。每语标题 1–100、正文 1–1000 Unicode 标量，拒绝纯空白、控制字符（正文允许 LF），渲染后紧凑 UTF-8 合计 ≤8000 字节。按请求语言、同语种固定词表顺序、en-US、唯一模板语言选择，按文本显示不执行 HTML 或链接。模板编辑删除不改变快照。
- 单事务写父行、快照、逐人结果及合格的收件行与任务，失败整体回滚。按成员资格、类别同意、日限顺序检查，站内 stored 或 skipped，原因 unavailable、opted_out、capped。站内成功才选同应用同类别绑定，移动为未请求、queued 或 skipped（disabled、opted_out、no_endpoint）。删除外部信取消关联未发任务。202 `{id,state,unavailable}` 表示提交，尚有任务 active，否则 finished 并写 finished_at。供应商接受、失败、取消、未决与站内已读分别展示。
- **单一详情路由** GET W/notification-requests/{id}。同区 notifications.read 按管理范围读取，否则仅仍具该请求发送权限且原成员身份匹配的提交者可读本人状态、进度和脱敏计数，其余 404。GET W/notification-requests 仅 notifications.read。GET W/notification-recipients?notification_id=… 先通过该详情判定，再独立要求 members.read，返回逐人用户 ID、站内结果、已读状态、移动计数与固定原因。均无正文、凭据、来源子键、绑定和租约。管理移动记录对外部项按本区 notifications.read，不暴露个人标识。

验收：两个应用同类别分别退订、全读和删除，另一应用零变化。直发 0/1/100/101 个目标仅中间两项合法。并发同键仅一父行，重复有效用户仅一结果，无效位置逐项一致，交换目标 409。非本人无读取权 404，原发送者撤权后无管理权 404，无成员读取权不见逐人记录。并发压限、跨 UTC 日、删除重发、下调平台值和缩短保留期，验证不超额、不退额、过期不可见且无孤行。

## 9. 三期 · 主题、广播、排期、取消和用量

**增量迁移 notification_distribution。** 新增 notification_topics（区、应用、主题键、成员唯一，存用户及加入时间，按用户 ID 扫描）、notification_schedules（父 ID 唯一，目标模式、主题、计划时间、游标、版本，按计划时间与 ID 索引）、notification_usage_daily（区、UTC 日、渠道、供应商唯一）。策略新增独立群发开关与代次，结果允许 reserved。沿用前期时间审计和版本机制。即时直发仍可单独使用。

- GET W/notification-topics 仅列本人本应用已加入项，PUT、DELETE W/notification-topics/{topic}?app_id=… 按已知键加入或退出，键匹配 `^[a-z][a-z0-9._-]{0,63}$`。重复加入 200 保留原时间，退出 204，删除关系并取消该人本主题未发任务。主题不授予资源权限。
- 同一 POST 的 targets、topic、audience="members" 恰选一项。主题与全区均须平台和本区群发开关开启。主题群发与全区广播均须在二期权限外显式具备 **notifications.broadcast**，提交、每批展开和出站前逐次复核。该权限在 accounts/workspace.rs 的 PERMISSIONS 和角色编辑器中独立登记，按当前有效成员角色实际授予，不以 owner 身份替代，不由 notifications.send、管理员全权限分支或通知前缀批量补权推导。显式处理 builtin_permissions 的 all() 和历史 notifications.* 补权过滤，禁止无意扩权。非 owner 可获授。提交、每批展开、出站及原提交者自查均重验。失权停止剩余发送。
- send_at 省略表示立即，提供则为带偏移 RFC3339，归一 UTC，过去立即，未来最多 30×24 小时。摘要保留原指定时刻的 UTC 值，省略用 null，重放不重算时间。TTL 从实际计划时刻起。定时直发提交时冻结原成员及 unavailable 序号，结果先 reserved。定时或群发在提交时冻结内容、策略代次和当前可用渠道代次，空集不补。202 增加 scheduled 和 send_at。
- 到期按计划时间、ID 领取，CAS scheduled → expanding，按 user_id 升序每批至多 500 人。直发复核原成员，群发仅扫大于游标、计划时已入组且仍有效者。主题关系、类别同意和对应移动订阅须从创建前持续有效，起点严格早于请求创建，同毫秒无法确认则跳过。每批锁后复查版本、原发送成员、权限、代次、取消和截止，再按二期结算。结果、任务、日计数和游标同事务，失败整批回滚，恢复从已提交游标继续，不回扫。展开结束才转 active，无未结任务转 finished，禁止子任务提前终结父行。
- POST W/notification-cancellations 传 id 或本人 client_id 二选一。仅原成员且仍有相应发送权的提交者，或具同等发送权限的工作区 owner 按 ID 取消。200 `{id,already}`，重复 already=true，已 finished 返回 409。取消、关闭、失权或过期使未完成项转 cancelled，写 finished_at，reserved 转 skipped，终止展开、取消未发任务和旧深链。不撤回已有站内信、接受项和在途包。
- GET W/notification-usage 需 notifications.read，按 UTC 日 [from,to) 查询，默认近 30 日，最多 400 日，支持渠道、供应商过滤，返回分页及完整过滤集逐列合计。物化当日每人一次 stored，未路由按所选渠道每人一次 skipped（供应商 none），每次计次记 attempt，每任务终结按实际供应商记 accepted、dead 或 cancelled，均与转换同事务原子累加。仅计上线后新路径，日汇总满 400 日清除。

验收：仅有发送权被拒，有广播权的非 owner 可发送，撤权后下一批和未发任务停止。1001 人展开为 500/500/1，首批后崩溃恢复无重漏。排期边界、同键改序、退订重加、并发取消、重复取消及 UTC 跨日逐项验证，计划前零发送，取消后零新增，用量与明细逐列一致。

## 10. 四期 · 营销、WhatsApp 和短信降级

**增量迁移 notification_channels_opt_in。** 三项各有平台与工作区独立开关，初始全部关闭，关闭任一层即停止对应未发部分。本期策略扩展 notification_policies 保存开关、日限、币种和版本，平台设置保存总开关及加密供应商配置。仅扩展外部请求，沿用二、三期收件授权、类别、限额、TTL、审计与取消，不改变内部事件和原短信通道。

|新增表|关键约束|
|---|---|
|notification_consents|按区、应用、原成员、类别、用途和渠道记录同意、撤回、时间、操作者和告知版本。保留变更证据，按最新有效决定判定|
|notification_whatsapp_templates|区、应用、模板键、语言、版本唯一，存供应商审批标识、参数定义、审批与启用状态|
|notification_channel_deliveries|父 ID、成员、渠道唯一，记录模板版本、供应商消息 ID、发送状态、费用预留与结算。按供应商账户和消息 ID 唯一关联回执|
|notification_callback_events|供应商账户、事件 ID 唯一，保存验签后的状态和时间，拒绝跨区关联|
|notification_sms_budget_daily|工作区和 UTC 日唯一，同币种整数最小货币单位记录上限、已预留和已结算|

- POST 增加 purpose（默认 transactional，营销必须显式 marketing）、可选 whatsapp_template 和 fallback="sms"。由配置的类别用途校验，营销类别不得伪装事务消息。个人 GET/PUT W/notification-consents 按应用、类别、用途、渠道查改，真实会话确认，禁止代签或预勾。营销逐渠道要求主动同意，订阅主题、入组或事务偏好均不构成同意。每条营销内容提供退订入口，站内详情和推送落点可退订，外发模板必须有退订方式。退订幂等立即生效，取消对应未发项，重新同意不恢复旧任务。展开和出站前再核持续同意。号码仅取本人已验证且授权的目的地址，缺少可信来源禁止启用，不接受调用方传号码。WhatsApp 和短信的同意绑定该已验证地址及其验证版本；号码变化、解绑或验证失效立即撤销对应同意并取消未发任务，新号码须重新验证和同意。
- WhatsApp 仅发已批准且启用的指定语言模板，参数名、类型、数量逐一验证，锁定版本并在发送前复查，禁自由文本替代。POST /api/notification-callbacks/whatsapp 按供应商账户配置及正式协议对原始请求验签、校验时效与防重放，再由本地发送记录确定工作区。验签失败 403 零写，未知消息拒绝，合法重复 200 无副作用。按 submitted → accepted → delivered → read 单向推进，允许跳过中间回执；明确失败仅能终结未送达项，迟到状态不回退。供应商验签协议和密钥未配置不得开放。回执已读不改站内已读。
- 短信须平台允许、本区管理员显式启用并设置正数每日费用上限、请求选择 push 和短信降级、本人允许短信且满足用途同意。仅该人至少一个推送任务且全部明确永久失败、无接受或未知尝试时触发一次。暂停、静默、未订阅、过期、取消、超时不明、已读及撤权均不触发。出站前复核原授权、剩余 TTL、同意和静默。沿用授权短信配置，禁止递归降级。
- 按工作区 UTC 日锁预算行，用含分段的最高可确定费用预留，已结算 + 已预留 + 本次预留 ≤ 当日上限方可原子建唯一发送行。价格、币种、余额不确定或超限跳过。确认扣费后预留转实际支出，确证未收费才释放，未知保持占额且不盲重发。跨日未发须先按新日重验和预留，禁重复扣款。用量与个人结果区分未选、跳过、已提交、供应商接受和确认送达。

验收：三开关分别关闭、未同意、批间退订和撤权均无对应新出站。未批准模板、错误参数、伪造、重复、跨区和乱序回调均不产生非法状态。多设备一条接受或未知则零短信，全部明确失败最多一次。并发争最后一笔预算、跨日、未知扣费及重复回执均不超额、不重扣。

后期各自开放时沿用第 6 节三档布局与六语门槛，策略显示平台默认、最大和生效值，角色显示独立广播权限，个人端逐应用展示类别及同意，发送记录区分逐人结果和渠道回执。缺译文、缺可信号码来源或缺供应商验证时阻断对应能力，不阻断已验收前期。

## 简报

首期只交付内部事件推送与个人收件箱。二期开放按成员直发，三期按角色授权广播并支持排期，四期按同意和预算开放营销与付费渠道。四期分别迁移，回退须保留迁移登记。本文仅为设计，三库启动、故障注入、真机、供应商联调、三档设计稿和六语截图均待实施验收。
