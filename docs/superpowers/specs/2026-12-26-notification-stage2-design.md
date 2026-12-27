# 通知二期 · 立即发给指定成员

依据同目录 2026-12-26-notification-service-design.md 第 8 节和一期代码。直发按权限控制，管理员配置限额。新权限、平台直发、工作区直发、新应用、类别和个人订阅分别默认关闭，升级保留一期已有设置与默认应用，不自动开通。

## 1 范围和权限

- 一次提交只发一个工作区、一个应用、一个外部类别。站内必选，可加移动推送。沿用一期 FCM/APNs、静默、重试、租约和随机事件 ID。UnifiedPush 仍不可用。
- 新键 `notifications.direct`（向成员直发）。旧 `notifications.send` 已用于渠道、自动化和流水线，互不授予。accounts/workspace.rs 登记 PERMISSIONS，dependencies 对新键只带 members.read，跳过自动加同模块 read，角色编辑器展示依赖。
- 新建、升级时 `notifications.direct` 默认无人持有。builtin_permissions 的 all、prepare_permissions 的 notifications.* 补权、超级管理员权限展开及 `/api/me` 均不得隐式授予。实际发送只认本人当前活跃成员所属本区角色的显式授权及有效 members.read，Scope 与 `/api/me` 只在核实该角色后列出新键。
- 仅工作区 owner 本人真实会话在创建、修改、删除自定义角色及分配、撤销成员角色时，可管理自身未持有的 notifications.direct。accounts/workspace_admin.rs 对原角色、新角色和角色选项沿用同一 grant 规则，仅豁免这一键，其他权限、内置角色不可编辑及 owner 不可换角色的限制不变。管理权限不产生发送权。禁止 PAT、代理、委托借此例外授权。
- 直发及请求查询只接受单一认证来源。会话 Cookie 与 Bearer 同时出现或认证来源重复返回 401，不按 Cookie 优先回退。认证阶段由 accounts/auth.rs、accounts/api_tokens.rs 在请求上下文保留原会话 ID 或 PAT 行 ID 及对应认证指纹，禁止记录或另行持久化。PAT 的 session_id=0 不能用于复核。
- 事务内在账号之后、成员之前锁定原认证行，复核用户、指纹、有效期、撤销状态（会话删除即失效）及 PAT 的 token_workspace 与目标区。禁止以同用户其他有效凭据替代。主体必须与原认证身份一致，拒绝所有代理、DelegatedScope 和 current_agent。锁内重建权限并与原范围取交集，已提交任务不依赖 PAT 后续存续。
- 个人接口仍用 preferences::Personal，仅本人会话。平台设置沿用 Admin，工作区策略和类别写要求本人真实会话且 workspace.owner_id 匹配。管理读沿用 notifications.read，无额外隐式授权。
- 不加工作流动作或 Agent 工具。现有 actions_run/notification.rs 和 platform_tools 的执行主体、授权和日志不能满足本人提交与正文保密，旧动作照旧。无主题、全员、排期、撤回、任意地址、营销、付费渠道、送达回执、附件或新的模板编辑器。

## 2 A 包先修一期无界 SQL

1. 先写失败用例。events.rs 的 Ended 用乱序重复 turn ID 生成跨批问题。outbox.rs 用超限账号、会话、成员、父键，混入失效和已存在项。捕获实际 SQL、参数数、返回行数和主键顺序，覆盖下列所有路径。
2. 新增及改造路径每条 SQL 总绑定数 ≤999，含固定条件及批量写入的全部列。复用 ID_BATCH=500，每批上限取 500 和 floor((999−固定参数数)/每行参数数) 较小者。SQL 查询键去重排序，保留原输入位置，空集不查，各块独立查询。禁止拼常量 ID、字符串键或 OR 多段 IN 绕限。
3. events 按区分批读 turns.id，保持全局 ID 升序和原 pending_questions 语义。outbox 先合并本次所有事件和应用的候选，users.id 全部锁完再锁 sessions.id。members.user_id、requests.dedup_key 与主键顺序不同，先按区分批查主键，再全局排序分批按主键锁定并复核原条件。沿用工作区锁和唯一键。
4. 偏好、设备、父行、收件、结果、兄弟任务、尝试和会话按稳定主键游标每页最多 500 行，复合主键按完整键排序。覆盖 worker 失效回写、devices 撤销、accounts/sessions.rs 批量会话、离组、渠道关闭和清理。先收齐上游身份，不能在下一批重新取得上层锁。
5. inbox.rs、records.rs 去掉全量读取和 visible_ids 常量 IN。列表在同一快照分批判可见，按完整排序键（末列主键）合并可见项再取全局页；总数和未读仅累加可见项。全读在区锁内冻结可见主键集后分块更新。禁止对每块分别分页后拼接。
6. 提交和撤销不得分批提交。内部事件保留原保存点、去重、故障隔离和无订阅不落父行。直发至多 100 个输入位置，多设备也受同一预算限制。

## 3 HTTP 契约

W = `/api/workspaces/{workspace}`，下列相对路径接 W。时间均为 UTC 毫秒整数，ID 为正 i64 十进制字符串，无前导零。新版本号为非负整数，缺行 0，成功写加一，冲突不覆盖。设备保留一期 Snowflake 字符串版本。列表复用 resource::list、page/page_size 和 `{"items":[],"total":0,"page":1,"page_size":20}`。无请求体的 GET/DELETE 不传 JSON。

使用 Sensitive 和严格对象，拒绝重复键、未知字段、非法类型、未声明的 null 与查询参数。旧接口只扩展下文列出的字段。新错误沿用 ApiError 的 `{"error":"本地化提示"}`，不附解析器细节。先验主体，再解析，重放优先于动态限制。平台 Sensitive<T,true> 识别 direct 与 push 同样脱敏，原 JSON 语法 400、非通知字段类型 422 不变。

|HTTP|条件与提示|
|---|---|
|401 / 403|未认证或失效 / 主体、权限不符或直发开关关闭，沿用 unauthorized / forbidden|
|415 / 413 / 400|非 JSON / 超原请求体上限 / 格式、范围、应用键未知、类别不可用、模板格式或变量非法，分别用 request.jsonContentType、request.body、push.invalid|
|404|跨区、不可见、过期、模板不存在、绑定或详情不可读，用 missing。合法但不可用的目标只进 unavailable|
|409|版本、绑定或幂等参数冲突，用 push.conflict。平台原版本冲突保留 platform.settingsChanged|
|429|分钟超额，Retry-After: 60，direct.limit。日超额按人跳过|
|503 / 500|渠道注册不可用或密钥不可用用 push.unavailable，数据库失败用 error.database。事务失败零部分写入|

### 设置、应用和类别

- GET/PATCH `/api/platform/settings/1`。保留必填 registration_enabled 和 version，读取原值回送。最小直发补丁示例（数值仅作请求示例）：
  `{"version":1,"registration_enabled":false,"direct":{"external_enabled":false,"sends_per_minute":{"default":10,"max":20},"daily_per_user":{"default":10,"max":30},"retention_days":{"default":30,"max":60}}}`。direct 出现则四项齐全。GET 增加同形 direct，初始三个 max 为 null。PATCH 200 `{"id":"1","version":2}`。显式解析 direct，避免落入 SettingsUpdate 的 flatten 字段。
- 默认应用仍用 platform_state.push_config，push.enabled 统一管移动，不能阻止站内。非默认应用用 `{"version":2,"registration_enabled":false,"push":{"apps":{"ops":{"enabled":false}}}}`。按键合并，子项仅允许一期 Patch 的 enabled、fcm、apns、unifiedpush，禁止嵌套 apps。新键初始关闭，无凭据。GET 的 push.apps 每键返回 Config::view 同形脱敏值，省略补丁保留。应用总数含 default ≤32，键 `^[a-z][a-z0-9_-]{0,63}$`，禁止在 apps 内写 default。只停用，不删除、改名。平台锁内整组校验、一次提交。
- 非默认应用 enabled 控制该应用新投递，关闭取消该应用未发任务，历史站内仍可读。各应用独立渠道凭据、暂停、代次与身份撤销，AAD 加应用键，默认沿用原 AAD。全局移动关闭取消所有应用未发推送。禁止把 apps 塞入一期严格反序列化的 Config。GET W/notification-apps 供本区真实成员选应用，按键返回 `{"items":[{"app_id":"default","enabled":true}]}`（default 始终存在，enabled 仅指应用可用）。
- GET `/notification-policies/1` 要 notifications.read。200 示例 `{"version":0,"own":{"enabled":false,"sends_per_minute":null,"daily_per_user":null,"retention_days":null},"platform":{"external_enabled":false,"sends_per_minute":{"default":10,"max":null},"daily_per_user":{"default":10,"max":null},"retention_days":{"default":30,"max":null}},"effective":{"enabled":false,"sends_per_minute":10,"daily_per_user":10,"retention_days":30}}`。
- PATCH 同路径 `{"version":0,"enabled":false,"sends_per_minute":5,"daily_per_user":null,"retention_days":null}`，四项必填，200 返回更新后的 GET。平台与本区同时开启才生效。任何一方关闭递增自身 epoch 并取消对应未发直发任务。
- GET `/notification-categories?app_id=ops` 返回启用项，按 category 升序分页。真实成员可读，同区 PAT 需直发权。owner 会话可加 `include_disabled=true`。PUT `/notification-categories/release` 传 `{"app_id":"ops","version":0,"enabled":false,"names":{"zh-CN":"发布","zh-TW":"發佈","en-US":"Release","ja-JP":"リリース","ko-KR":"출시","ms-MY":"Keluaran"}}`，200 返回同形新版本加 `"category":"release"`，即列表项。
- 类别键同应用键，保留 mod.rs 七个位名、alert_firing、alert_recovered、external。六语名称各 1–100 Unicode 标量，非纯空白、无控制字符。键与应用不可变，停用换代取消未发，禁止换用途复用。名称只作纯文本。

### 个人接口

- 原 push-capabilities、push-devices/{installation_id}、push-events/{event_id}、notification-preferences/1、notification-inbox、notification-inbox/{id}、notification-inbox-count/1、notification-inbox-reads 全部允许单个查询参数 app_id，省略为 default。扩展 Personal 的查询白名单并在 pagination 前取出，保留原筛选和 DELETE 的 version。不可从绑定或 ID 自动切换应用。
- GET/PUT `/notification-preferences/1?app_id=ops` 示例 `{"version":0,"categories":["alert"],"external_categories":["release"]}`，200 同形新版本。原 categories 仍只接受七种内部类别。非默认应用内部位图与版本单存。绑定 GET active 及 PUT 也增 external_categories，none 保留一期响应。
- PUT `/push-devices/{installation_id}?app_id=ops` 首次示例 `{"version":"41","platform":"ios","provider":"apns","token":"ab12","locale":"zh-CN","timezone":"Asia/Kuala_Lumpur","categories":[],"external_categories":["release"],"quiet_start":null,"quiet_end":null}`。更新另带原 binding_id。沿用先 GET、撤销、轮换和版本规则，首次两数组合计非空。安装与令牌唯一性仍跨应用，其他应用活绑定不可接管或撤销，GET 隐藏为 none，写冲突 409。
- 两类 PUT 各自按版本全量替换所选外部键，重复或新选非启用键 400，[] 清空。省略 external_categories 保留原站内选择，设备端只保留当前同一有效绑定的选择，新绑定不得继承。返回键排序，停用项可原样保留或移除。首次选择写连续订阅起点和唯一 consent_id（Snowflake），留选与同绑定轮换不变，退订删行，重选重记。撤销、失效、离组清相应同意。
- outbox::valid_device 基础校验允许内部位图 0–127。内部事件另验对应内部位，内部站内和移动互不依赖。外部移动另验同区、同应用、同类别、原成员、本人账号、当前 binding 的移动同意及站内同意，不要求内部位非零。注册、更新、入队、点击及 worker 各阶段共用判定。允许单独保存移动选择，首次绑定两类选择合计非空，发送才要求两份同意。
- 收件箱列表支持 category 外部键，列表和详情外部项形如 `{"id":"91","kind":"external","app_id":"ops","category":"release","created_at":1800000000000,"read_at":null,"title":"Release","body":"Ready","target":{"notification_id":"91"}}`。只给原本人、原成员、同区同应用、未删且保留期内的收件行。列表、未读、标读（原 ids 或 all:true）、删除共用可见集。删除逻辑删并取消该人该信未发，标读不取消。退订不撤回已存信。
- GET `/push-events/{event_id}?app_id=ops` 对外部信返回 `{"kind":"external","target":{"notification_id":"91"}}`，复用一期原会话、绑定、已开始尝试、任务状态、渠道代次检查，加应用、有效同意、类别、截止及收件可见检查，失败 404。点击只打开本人详情。

### 提交与查询

POST `/notification-requests` 示例：

```json
{"client_id":"release.42","app_id":"default","category":"release","targets":["101","102","101"],"channels":["inbox","push"],"content":{"en-US":{"title":"Release","body":"Ready"}},"ttl_seconds":3600}
```

- client_id 为 1–128 字节 ASCII 0x21–0x7e，禁止秘密。app_id、category 必填。targets 为 1–100 个本区 **用户 ID**，去重前计数。channels 必含 inbox，只可再选 push。ttl_seconds 整数 1–86400，省略 86400。截止为提交时间加秒数乘 1000，控制移动及点击。
- content 为六语子集，必有 en-US。也可去掉 content，改传 `"template_id":"17","variables":{"version":"2"}`，二者成对且需 notifications.read。本区现存 text 模板用原 language，subject 作标题，抽取 center.rs 私有 render 和变量校验（≤100 对，键 ≤120、值 ≤48000 字节，缺引用拒绝），禁 HTML。不可走会明存 subject/body 的旧 delivery。
- 渲染后各语标题 1–100、正文 1–1000 Unicode 标量，不全空白，无控制字符，正文允许 LF。全部语言紧凑 JSON UTF-8 ≤8000 字节。按请求语言、同语种按第 7 节顺序、en-US、唯一模板语言取值。快照不随模板修改或删除变化。
- 202 `{"id":"91","state":"active","unavailable":[1]}`。未知、不可见、失活目标按从零开始的输入位置逐个列出，不留身份。有效用户仅一条结果，冻结原 member_id。无人合格也接受，未产生任务直接 finished。重放 200 同结构，返回当前状态和原序号。
- GET `/notification-requests/{id}` 仅本区 notifications.read 或仍有直发权且原 member_id、user_id 一致的本人，否则 404。GET `/notification-requests` 仅 notifications.read，按 created_at、id 倒序分页。两者只读外部请求，详情与列表项同形：
  `{"id":"91","app_id":"default","category":"release","state":"active","created_at":1800000000000,"finished_at":null,"expires_at":1800003600000,"stored":1,"skipped":0,"pending":1,"sent":0,"dead":0,"cancelled":0,"unknown":0}`。
- GET `/notification-recipients?notification_id=91` 先过详情检查，再要求 members.read，否则 403。按 user_id 升序分页。项 `{"user_id":"101","inbox":"stored","reason":null,"read_at":null,"push":"queued","push_reason":null,"pending":1,"sent":0,"dead":0,"cancelled":0,"unknown":0}`。原 notification-push-deliveries 列表及详情对外部任务只按本区 notifications.read，保留 Personal，隐藏个人标识、源子键、设备、租约。内部任务继续按资源授权。

## 4 存储与迁移

新迁移 notification_direct，排在 notification_service 后，禁止修改一期迁移及其锁。以下为唯一字段表兼 DDL 模板，按顺序展开，三库同一输入。B=BIGINT，I=INTEGER，T=TEXT，Vn=VARCHAR(n)，默认 NOT NULL、无默认值，? 表示 NULL，=n 表示 DEFAULT n。每个 `@x` 展开为 `x_at BIGINT NOT NULL,x_by BIGINT NOT NULL DEFAULT 0`，`@x?` 只有时间可空。0 表示系统，其他填操作用户 ID。W=workspace_id B，A=app_id V64，K=category V64，M=member_id B，U=user_id B，N=notification_id B，V=version B=1，E=epoch B=1，F=enabled I=0。宏也在键列中展开为列名。

```sql
ALTER TABLE push_devices ADD COLUMN app_id VARCHAR(64) NOT NULL DEFAULT 'default';
ALTER TABLE notification_requests ADD COLUMN app_id VARCHAR(64) NOT NULL DEFAULT 'default';
ALTER TABLE notification_recipients ADD COLUMN app_id VARCHAR(64) NOT NULL DEFAULT 'default';
ALTER TABLE push_outbox ADD COLUMN inbox_consent_id BIGINT NULL;
ALTER TABLE push_outbox ADD COLUMN push_consent_id BIGINT NULL;
CREATE TABLE push_apps (A,F,E,config T,V,@updated,PRIMARY KEY(A),CHECK(enabled BETWEEN 0 AND 1 AND epoch>0 AND version>0));
CREATE TABLE notification_platform (id B,external_enabled I=0,E,sends_per_minute I=10,sends_max I?,daily_per_user I=10,daily_max I?,retention_days I=30,retention_max I?,@updated,
 PRIMARY KEY(id),CHECK(id=1 AND external_enabled BETWEEN 0 AND 1 AND epoch>0),CHECK(sends_per_minute>0 AND daily_per_user>0 AND retention_days>0),CHECK(sends_max>=sends_per_minute AND daily_max>=daily_per_user AND retention_max>=retention_days));
CREATE TABLE notification_policies (W,F,E,V,sends_per_minute I?,daily_per_user I?,retention_days I?,@updated,PRIMARY KEY(W),
 CHECK(workspace_id>0 AND enabled BETWEEN 0 AND 1 AND epoch>0 AND version>0),CHECK(sends_per_minute>0 AND daily_per_user>0 AND retention_days>0));
CREATE TABLE notification_categories (W,A,K,names T,F,E,V,@updated,PRIMARY KEY(W,A,K),CHECK(workspace_id>0 AND enabled BETWEEN 0 AND 1 AND epoch>0 AND version>0));
CREATE TABLE notification_app_preferences (W,A,M,U,categories I=0,V,@updated,PRIMARY KEY(W,A,M),CHECK(workspace_id>0 AND member_id>0 AND user_id>0 AND version>0),CHECK(categories BETWEEN 0 AND 127));
CREATE TABLE notification_category_preferences (W,A,M,K,channel V8,binding_id V32,U,consent_id B,@enabled,PRIMARY KEY(W,A,M,K,channel,binding_id),
 CHECK(workspace_id>0 AND member_id>0 AND user_id>0 AND consent_id>0),CHECK((channel='inbox' AND binding_id='') OR (channel='push' AND binding_id<>'')));
CREATE INDEX ix_ncp_binding ON notification_category_preferences(binding_id,W,M);
CREATE TABLE notification_direct (N,W,A,K,actor_user_id B,actor_member_id B,request_hash V64,want_push I,content_sealed T?,unavailable T,platform_epoch B,policy_epoch B,app_epoch B,category_epoch B,@created,@expires,
 PRIMARY KEY(N),CHECK(notification_id>0 AND workspace_id>0 AND actor_user_id>0 AND actor_member_id>0),CHECK(want_push BETWEEN 0 AND 1 AND expires_at>created_at),CHECK(platform_epoch>0 AND policy_epoch>0 AND app_epoch>0 AND category_epoch>0));
CREATE INDEX ix_nd_time ON notification_direct(W,created_at,N);
CREATE INDEX ix_nd_category ON notification_direct(W,A,K,N);
CREATE INDEX ix_nd_actor ON notification_direct(W,actor_member_id,N);
CREATE TABLE notification_results (N,U,W,M,inbox V8,reason V16?,@stored?,push V16,push_reason V16?,total B=0,sent B=0,dead B=0,cancelled B=0,unknown_count B=0,
 PRIMARY KEY(N,U),CHECK(notification_id>0 AND user_id>0 AND workspace_id>0 AND member_id>0),
 CHECK((inbox='stored' AND stored_at IS NOT NULL AND reason IS NULL) OR (inbox='skipped' AND stored_at IS NULL AND reason IS NOT NULL AND reason IN ('opted_out','capped'))),
 CHECK(push IN ('not_requested','queued','skipped')),CHECK(push_reason IS NULL OR push_reason IN ('disabled','opted_out','no_endpoint','capped')),
 CHECK(total>=0 AND sent>=0 AND dead>=0 AND cancelled>=0 AND unknown_count>=0 AND (((sent+dead)+cancelled)+unknown_count)<=total));
CREATE INDEX ix_nres_day ON notification_results(W,U,stored_at,N);
```

- notification_platform 是平台设置的单例扩展，同锁同 version，缺行按初值读。push_apps.config 存一期渠道 JSON，凭据仅密文，应用开关以列为准。names、unavailable 是紧凑 JSON 对象、整数数组。应用层校验键、文本、正 ID、max 必填条件、结果组合和 JSON 类型。SQL CHECK 对 NULL 的 UNKNOWN 允许继承。默认应用 epoch=1。父行 finished_at 判状态，任务 channel_epoch 固定实际渠道，无二次展开，不再复制状态、空渠道或进度版本。用父锁、任务 CAS 和原唯一索引 ux_nr_key、ux_po_dedup。
- 无物理外键，事务按区校验父子与应用，清理按子到父。不新增部分唯一索引或表达式索引。SQLite 按 SeaQuery 类型和 sqlite_master 分词校验新表及索引。旧表逐列验新增类型、空性和默认值，剥离仅已验证的追加列定义后与一期建表定义比对，原约束、主键及索引必须完整。
- 新迁移独立实现目录规范化。PostgreSQL 取 current_schema、pg_get_expr 及 convalidated，显式覆盖 channel、binding_id、inbox、reason、push、push_reason 的 varchar/text 转换与实际 ANY/ARRAY 形式，识别追加列默认值的类型转换。MySQL 8.4 校验 InnoDB、utf8mb4、utf8mb4_bin、ENFORCED，先还原 check_clause 目录转义。两库逐项验列序、长度、默认、空性、PK 顺序、索引唯一性和完整升序列，拒绝前缀索引。
- 每个 CHECK 单独规范化，排序后多重集全等。保留字面量、逻辑分组和算术优先级，不能合并 CHECK。目录中的 BETWEEN 展开为同序上下界，合计式只识别固定左结合加法的等价括号形式，禁止全局去括号。三库实测一期带数据升级、每个 DDL 边界中断后重入、重复启动和同名异构拒绝。旧迁移和已有锁摘要保持不变。
- 逐对象重入，仅补缺失项，异构即失败。旧数据自动属 default，无回填、无改旧约束。禁止混跑旧 worker，升级先停旧实例。down 明确拒绝删除数据和迁移登记，回退先关直发、清在途并用兼容新表的版本。加列在大表上的锁影响先评审。

## 5 一次提交和并发

1. 个人读沿用一期 snapshot，直发和请求查询用可锁定原凭据的事务。写入沿用 lock_workspace 与数据库时钟。PG/MySQL 用 READ COMMITTED 锁后复读，SQLite 先占写锁。候选可预读，不用预读结果授权。多行按同表完整主键全局升序。
2. 锁序为 platform_state(1) → notification_platform、push_apps → 工作区 → 策略、类别 → 账号 → 会话、PAT → 成员 → 内部偏好 → 外部同意 → 设备 → 父行、direct → 收件、results → 任务 → 尝试。跳过无关层。角色变动和提交同用工作区锁。worker 先无锁定位双方，再一次锁齐并复核。账号安全变更若需区锁，必须在账号锁前取齐。
   所有撤销入口、账户安全变更、离组、渠道变更及 invalid_token 回写先无锁发现候选，再按此序取锁复核。要删同意先锁同意再锁设备。先锁齐全部父行，再锁齐收件及结果，最后锁齐全部任务和尝试，含交错的兄弟任务。不得锁任务后补锁结果，不得按应用或批次重新取上层锁。候选变化则整笔回滚，重新定位。
3. 先验证身份、权限与静态输入。工作区内父 kind=external、source_id=id、source_ref=NULL，符合一期 CHECK。dedup_key 为紧凑 JSON `["external",发送成员ID数值,client_id]` 的 SHA-256 小写十六进制。request_hash 同算法覆盖整个输入，递归按键排序，补默认 TTL，渠道去重排序，保留 targets 原顺序与重复位置。模板按 ID 与变量算，不含模板现值。
4. 锁内先查键再查动态开关、模板、成员和额度。有效同键同摘要直接重放，不重发、不扣额，异参 409。唯一冲突回滚后另起事务重验重读。过保留期无幂等承诺，残留同键先按清理顺序删除再新建。关闭、退订和额度变化不能改变已接受的重放结果。
5. 三项限制为正 32 位整数。平台开启前必须显式配置每个 max 且 default ≤ max。区值 null 继承，非空不得大于平台默认及最大。生效取三者中非空最小值，平台下调立即钳制。初始 10/10/30 是默认值。时间乘加用检查过的 i64。
6. 取锁后同一数据库时刻 t。区内全发送者、应用和类别合计，计 notification_direct.created_at 在 (t−60000,t] 的已提交父数，含全跳过、已取消。达到限制拒绝且不写。用户日额按区和 user_id 跨应用统计 results.stored_at 在 [floor(t/86400000)×86400000,次日零点) 的行，每父一次。已读、删除、离组重入不退额。内部事件、失败回滚、重试、多设备不多计。
7. 有效目标依次查站内同意、日额。失败为 skipped + opted_out 或 capped，成功 stored 并写收件行。不选移动为 not_requested；选择但站内失败则 skipped 同因。其余按移动总开关及应用渠道不可用 disabled、无当前设备 no_endpoint、有设备无该类别同意 opted_out、无可用会话或匹配渠道 no_endpoint 判定。命中则 queued，每合格绑定一个任务，成功与未请求原因均 null。
8. 全部目标在同一事务写父、加密快照、结果、收件、任务和审计，无任务即写 finished_at。提交前崩溃零写入，提交后响应丢失按原 client_id 重放，禁止再次物化或扣额。内部事件保留保存点，按应用独立选人，default 摘要不变，其他应用在原摘要数组末追加 app_id。已持区锁时只读平台，锁后复核配置与代次，禁止反取平台锁。

## 6 出站、保留和隐私

- access::resolve 拒绝未知 kind，inbox::visible、records、devices::event 和 worker 必须在内部 kind_bit 判断前分流 external，校验父与 direct 的区、应用、来源和原成员。外部阅读不依赖发送者仍有权，不允许用管理权解密。
- worker 的 claim、prepare、before_send、complete、reconcile、prune 按应用取配置。外部用 direct.expires_at 替代固定 created_at+DAY。出站和重试复核双方活跃及原成员身份、发送角色、平台和区策略、应用、类别、渠道的开关及代次、未删收件、会话、binding、静默和 TTL。失效取消，不改投新绑定。模板只在提交时读。锁外联网，已在途的包不能撤回。
- 角色移除直发权、成员换角色导致失权、账号或成员失活、离组时，在原变更事务按原发送成员取消全部尚未出站的直发任务。角色变更覆盖所有受影响成员，账号停用覆盖所有区。取消失败原变更一并回滚，重新授权不恢复。
- 站内和移动同意按连续起点认定。入队锁内核实两份同意并把对应 consent_id 写入 push_outbox 的 inbox_consent_id、push_consent_id，内部任务两列为 NULL。外部出站、重试和点击均要求原两行仍在且 ID 相同，缺失即拒绝。同毫秒退订重订也不能恢复旧任务或旧深链。已存站内信按原收件可见规则读取。
- 退订、删除、换代、撤销在原事务按作用域取消 pending/leased。站内退订取消该类别本人所有设备未发，移动退订仅该绑定。devices::cancel 不得因外部 kind 无内部位而误取消。终态 CAS、尝试封口、结果累计、父行终结同事务完成，过期租约或取消留下的 started 封为 unknown，旧回写零行。
- 移动投递沿用一期至少一次尝试语义。供应商接受后回写前崩溃可能重复展示，不承诺恰好一次送达。重试复用原任务、binding_id 和 event_id。客户端按档案、binding_id、event_id 去重。未知尝试保留证据，终态只累计一次。
- worker::transition 和 devices 批量取消共用终态记账，先锁结果行，仅 CAS 成功时同事务累计一次。total 为建任务数，sent 为供应商接受，dead 为明确失败，cancelled 为取消。终结时无接受且存在结果不明的尝试归 unknown_count，优先于失败和取消；未终结不计。pending=total−四项之和，管理汇总为逐人相加。最后一个任务终结写父 finished_at，已读只取收件行。尝试清理后不重算。
- claim 超次、设备批取消和失租路径也要在归类前封口 started。取消按父、收件人及绑定精确选中，不能只靠 removed=127。不同应用同名渠道的撤销、无效凭据暂停和恢复限定原应用，worker 不得回退到默认凭据。
- 正文仅存一期密钥机制封装的 content_sealed，AAD 为紧凑数组 `["direct",workspace_id,app_id,notification_id]`，数字用十进制数。解密失败不输出原文。本人可见页分页后才解密，计数不解密。管理、推送、深链、活动、错误、追踪、请求日志均不得含标题、正文、变量、目标清单、client_id、凭据或摘要。推送仍只含 v/b/e 与 push.notice。扩展 main.rs 敏感路径，响应 no-store，前端纯文本不自动链接。
- 沿用 hosts::activity_in 和平台设置审计，实际变更同事务记录操作者、动作、对象 ID、状态、变化字段名和计数。重放不重复记。设备与任务保留一期脱敏尝试记录。审计按原周期独立保留。
- worker 的 30 日父清理排除 external。外部 finished_at + 生效 retention_days×86400000 到点所有查询立即隐藏，每日小批重锁复核，依次删尝试、任务、收件、结果、direct、父。终态移动明细最多 7 日，失效设备 30 日。正文在全部删除或全跳过后可提前置空。缩短既有历史保留期须单独确认清理方案，未获批拒绝影响历史的下调（409）。一期内部保留不改。

## 7 屏幕与六语

|屏幕|入口、默认和操作|失败与状态|
|---|---|---|
|S1 Web 平台设置、工作区通知中心|Admin 编辑应用与默认、最大值。owner 编辑继承值、类别键和六语名。管理读显示生效值。停用先确认会取消未发推送，凭据只写|空值显示继承，未配上限禁止开启。冲突重读，保留非秘密输入。角色页独立直发勾选带出成员读取|
|S2 Web 直发|有权者从工作区进入，不能依赖通知中心 read 菜单。选应用、类别、成员（沿用成员分页，提交 user_id）、站内锁定、推送默认关、六语纯文本或有权选模板、TTL。切换应用清类别，切换内容模式清另一组。确认显示人数与渠道|无可用类别禁发。点确认生成 client_id，等待禁重复提交，超时原参数同键重试，编辑后新键。202 进本人详情，429 显示等待。离页清正文|
|S3 Web 发送记录|管理列表、本人提交后的单条进度，按权限展开逐人页，分开展示站内、已读、推送计数与原因|无逐人权不请求，404 退出并刷新，未知枚举显示未知，不当成功|
|S4 Web/H5 与 App 偏好|按档案、工作区、应用分别选站内类别。App 另选本设备类别、渠道、静默、时区，检测建议必确认。仅用户主动订阅后请求系统权限和令牌|无渠道或拒绝授权时仍能改站内和退订。冲突先 GET，关闭以 DELETE 200 为准。改应用清前一应用状态|
|S5 Web/H5 与 App 收件箱|应用与类别筛选、未读数、单读/全读、删除、纯文本详情。App 解锁后凭 b、e 解析，前台恢复重拉|失效点击不展示缓存。空列表显示空态，读写失败保留原状态|

各屏加载显示原骨架并禁写，零计数显示 0，负数、溢出和越界阻止提交，长键可换行，正文保留换行，列表分页。复用现有设计系统、ResourceTable、表单、确认、加载、空态、重试和一期通知词条。新增词条按下表，禁止直接显示枚举。App 为交付契约，本工作树未见原生实现。Figma 与截图暂缺。

|S1–S5 设备|布局重排与导航|数据、滚动、安全区与键盘|
|---|---|---|
|Desktop ≥1200|限宽双列，侧栏，键盘焦点可见|表格从 main 到页脚撑满，只滚数据区，键盘顺序同视觉，底部留安全区|
|Pad 768–1199|抽屉，1–2 列，工具条换行，触控 ≥44×44|保留标题和核心列，具名容器横滚有提示，旋转保留输入，避安全区并滚至焦点|
|Phone 320–767|单列抽屉，表格转卡片，确认与退订常可达|纵滚，底栏与弹层避键盘和安全区，放大文字不裁切，无整页横滚|

|direct.*|zh-CN|zh-TW|en-US|ja-JP|ko-KR|ms-MY|
|---|---|---|---|---|---|---|
|send|向成员直发|直接傳送給成員|Send to members|メンバーに直接送信|멤버에게 직접 보내기|Hantar terus kepada ahli|
|app|应用|應用程式|App|アプリ|앱|Aplikasi|
|category|外部类别|外部分類|External category|外部カテゴリ|외부 카테고리|Kategori luaran|
|key|类别键|分類鍵|Category key|カテゴリキー|카테고리 키|Kunci kategori|
|members|选择成员|選擇成員|Select members|メンバーを選択|멤버 선택|Pilih ahli|
|minute|每分钟请求数|每分鐘請求數|Requests per minute|毎分のリクエスト数|분당 요청 수|Permintaan seminit|
|daily|每人每日上限|每人每日上限|Daily limit per user|1 人あたりの 1 日の上限|사용자별 일일 한도|Had harian setiap pengguna|
|days|保留天数|保留天數|Retention days|保存日数|보관 일수|Tempoh simpanan (hari)|
|default|平台默认值|平台預設值|Platform default|プラットフォームの既定値|플랫폼 기본값|Nilai lalai platform|
|max|最大值|最大值|Maximum|最大値|최댓값|Nilai maksimum|
|effective|生效值|生效值|Effective value|適用値|적용값|Nilai berkuat kuasa|
|inherit|继承|繼承|Inherit|継承|상속|Warisi|
|ttl|有效期（秒）|有效期（秒）|Lifetime (seconds)|有効期間（秒）|유효 시간(초)|Tempoh sah (saat)|
|confirm|发送给 {n} 人？|傳送給 {n} 人？|Send to {n} members?|{n} 人に送信しますか？|{n}명에게 보낼까요?|Hantar kepada {n} ahli?|
|disable|停用会取消未发推送|停用將取消未傳送的推播|Disabling cancels pending pushes|無効にすると未送信のプッシュ通知は取り消されます|끄면 대기 중인 푸시가 취소됩니다|Penyahaktifan membatalkan pemberitahuan tolak yang belum dihantar|
|limit|已达上限，请在一分钟后重试|已達上限，請於一分鐘後重試|Limit reached. Retry in one minute.|上限に達しました。1 分後に再試行してください|한도에 도달했습니다. 1분 후 다시 시도하세요|Had dicapai. Cuba lagi dalam satu minit.|
|active|处理中|處理中|Processing|処理中|처리 중|Sedang diproses|
|finished|已结束|已結束|Finished|終了|종료됨|Selesai|
|stored|已存入|已存入|Stored|保存済み|저장됨|Disimpan|
|skipped|已跳过|已略過|Skipped|スキップ済み|건너뜀|Dilangkau|
|unavailable|成员不可用|成員無法使用|Member unavailable|メンバーが無効です|멤버 이용 불가|Ahli tidak tersedia|
|opted_out|未订阅|未訂閱|Not subscribed|未購読|구독 안 함|Tidak dilanggan|
|capped|已达日限|已達每日上限|Daily limit reached|日次上限に到達|일일 한도 도달|Had harian dicapai|
|disabled|已停用|已停用|Disabled|無効|사용 중지됨|Dinyahaktifkan|
|no_endpoint|无可用设备|無可用裝置|No available device|利用可能な端末なし|사용 가능한 기기 없음|Tiada peranti tersedia|
|not_requested|未请求|未要求|Not requested|未リクエスト|요청 안 함|Tidak diminta|
|queued|已入队|已排入佇列|Queued|キューに追加済み|대기열에 추가됨|Dalam baris gilir|
|pending|待处理|待處理|Pending|保留中|대기 중|Menunggu|
|sent|供应商已接受|供應商已接受|Accepted by provider|プロバイダー受付済み|공급자 접수 완료|Diterima oleh penyedia|
|dead|发送失败|傳送失敗|Failed|送信失敗|전송 실패|Gagal dihantar|
|cancelled|已取消|已取消|Cancelled|キャンセル済み|취소됨|Dibatalkan|
|unknown|结果未知|結果未知|Outcome unknown|結果不明|결과 알 수 없음|Keputusan tidak diketahui|

## 8 实施顺序与文件归属

A 先做并单独验收，之后 B → C → D → E → F → G → H。各包先写能复现失败的断言，再实现并回归。授权闭环、锁序和三库迁移先复审，数据库变更通过仓库要求的独立评审后才执行。F 接通路由前不得开放直发。原生 App 单独交付。

以下 S 为 crates/server/src，N 为 S/notifications。花括号逐项展开为完整文件名。每个文件只有一个负责人，跨包接线由原负责人串行完成。Rust 测试写在对应文件。模块声明由 F 负责人随各包同步登记。新增文件标“新”。

### A 一期无界语句

- 归属 N/{events,outbox,inbox,records,devices,worker}.rs、S/accounts/sessions.rs。负责第 2 节全部路径。S/accounts/auth.rs 的批量会话调用点由 C 负责人在 A 阶段同步接入，先消除调用端无界 IN。A 通过前不做二期功能。
- 用 0/1/500/501/1201 项、交错主键、跨批重复和无权行，断言每条语句 ≤999 绑定，每页 ≤500 行，无常量集合，结果、全局页、未读、全读和取消范围准确。后批异常回滚整次保存点且保留业务提交，撤销失败整笔回滚。
- 后续 A 负责人在 D 接设备、会话撤销和收件可见性，E 接多应用入队与管理记录，F 接 worker、取消及清理。其他包不直接改这些文件。

### B 数据与迁移

- 归属 S/{migration,entities}.rs、S/migration/notification_direct.rs（新）、crates/server/migration.lock（仅按仓库命令追加）。
- SQLite、PostgreSQL、MySQL 分别跑空库、一期有数据升级、每个 DDL 边界中断重入、重复启动。核对 default、旧唯一键和锁摘要。篡改 CHECK 字面量、逻辑分组、算术优先级、列默认或索引顺序必须拒绝，MySQL 前缀索引及未执行约束须拒绝。NULL 继承通过，非法位图、负额度及计数越界失败。

### C 授权、身份与配置

- 归属 S/accounts/{workspace,workspace_admin,auth,api_tokens,platform}.rs、N/settings.rs、N/policies.rs（新）。在 F 接通角色、成员与账号变更的原事务取消。
- 新旧角色和超级管理员均无隐式权限。owner 可创建、编辑、分配、撤销、删除直发角色但不能直接发送。校验角色选项和 /api/me。PAT、代理、委托不能借例外授权。双认证拒绝，等锁时撤销原 PAT 或会话，另有同用户有效凭据仍失败。
- 逐层默认关闭，旧 PATCH 不丢值。同版本并发仅一成功，非法上限、33 个应用、跨应用解密失败。下调立即钳制。

### D 订阅与可见性

- 归属 N/{preferences,access}.rs，与 A 串行接线。两应用同类别分别全读、删除、退订，另一应用零变化。仅外部选择、内部位图为零时绑定、更新、入队、点击、出站成功，内部事件不发。
- 同绑定轮换和旧 PUT 保留选择，新绑定不继承。跨应用安装和令牌冲突。取消内部类别不撤外部。同毫秒退订重订、离组重入、越区和他人点击旧链接均 404，退订后原收件仍可读。

### E 直发与查询

- 归属 N/center.rs、N/direct.rs（新）。测 0/1/100/101 个位置，混入重复未知 ID 核对序号。并发同键仅一父一审计，改序 409，模板删除后重放 200。撤权本人 404，管理无成员权逐人 403。并发撤权与提交按区锁先后判定。
- 分钟和日额分别设 1，跨应用并发抢最后一份，删除重发不退额，正好 60000 毫秒释放，等锁跨 UTC 零点按锁后时刻计。提交前崩溃零写，提交后响应前崩溃同键重放仅扣一次。审计失败全回滚。
- 测 100/101 标量、8000/8001 字节、六语回退。用唯一正文探针触发嵌套重复 JSON 键、模板变量异常、数据库错误和解密失败，日志、追踪、错误、活动、管理响应、明文字段及推送均不得泄漏。

### F 出站与集成

- 归属 N/{mod,providers}.rs、S/main.rs，协调 A、C 接线。先验提交与取消，再开放路由。并发离组、账号停用、渠道关闭、invalid_token、交错兄弟任务无逆序锁，取消故障原授权变更也回滚。
- TTL 1/86400，静默跨截止零发包。prepare 后撤权再授权、换角色、退订、停用、删除各零新出站。模拟供应商接受后回写前崩溃，接管沿用原三项标识、旧回写零行、未知尝试可查。批取消和重复回写不重复累计，清理后计数守恒且无孤行。

### G Web 与六语

- 归属 src/app/{App.tsx,nav.ts,Platform.tsx}、src/app/pages/{NotificationCenter,InboxPreferences}.tsx、src/features/workspaces/resource-config.tsx、src/features/notifications/{PushSettings.tsx,notification-center-config.tsx,notifications.css,InboxPreferences.test.tsx,NotificationService.test.ts}、src/shared/i18n/locales/notifications.json、S/i18n/{zh-CN,zh-TW,en-US,ja-JP,ko-KR,ms-MY}.json。
- S1–S5 六语逐键检查，覆盖默认、空、加载、失败、极长文本和 200% 字体。320/900/1280 宽截图，旋转与软键盘下完成提交、退订、阅读，切应用不泄露上一应用内容。

### H 端到端与验收

- 归属 e2e/lib/notification-service.mjs、e2e/notifications/test-notification-direct.mjs（新）。走通全关、授权、启用、订阅、提交、本人读取、退订、再次发送跳过。抓包仅见通用提示和随机标识。
- 主代理更新迁移锁并跑三库迁移与并发、工作区检查和测试、前端类型检查和构建、`npm run e2e -- notifications` 与列表高度回归。设计阶段未执行这些验收。
- 原生 App 无本仓库文件归属，客户端负责人另行实现 S4/S5 并独立验收 APNs、FCM 真机、重复通知去重、失效深链和六语三档截图。接口通过不代表真机验收，供应商接受不代表已读。
