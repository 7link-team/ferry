# 客户端版本、登录设备和更新检查

2026-12-26 · 修订设计，尚未实现。依据当天需求、独立评审及本次确认。下列新接口、默认值和限额是本期约定。

## 第一期交付

每个已登录会话显示最近一次有效的客户端资料。本人看自己的设备，平台管理员可看指定用户，也可按端和版本查全平台活跃会话。每次启动检查更新，用户随时可手动查。检查失败不影响登录或工作。

- 只扩展 sessions。无首次版本、统计、独立设备档案、登录记录变更、灰度、最低版本或强制更新。保留原权限、会话时长、撤销、登录历史和清理。
- 只提示更新。保留桌面签名更新器和旧 Tauri Android 的原检查、安装能力。无新增包下载、安装、自动重启或发布链改造。Runner、服务端升级脚本和既有发布资产不变。
- 事实依据为 ADR.md 第 5 行、accounts/{auth,platform,otp,sessions}.rs、assets.rs、AccountSessions、PlatformUser、desktop/src/{release,updater,mobile_update}.rs、现有发布脚本及相邻工作树的 Flutter 工程。外部发布说明只作文本展示。

### 1　版本和渠道（R01、R02）

- 标签为 `vX.Y.Z-alpha`、`vX.Y.Z-beta`、`vX.Y.Z`。输入可去一个前导小写 v。三段各为 0–2147483647 的十进制整数，除 0 外无前导零。禁止空白、其他后缀、额外编号和 + 元数据。输入最多 39 个 ASCII 字符，规范值最多 38 个，完整保留后缀。
- 先逐段比较整数，再比较 alpha < beta < stable（无后缀）。构建号不参与排序。旧 -alpha.N 仍走历史兼容逻辑，保留原标签、资产和用例，不截成 -alpha。无法规范化时显示未知，不宣称最新。
- 默认渠道取当前客户端版本。检查页可明确选择 alpha、beta、stable，确认后仅对当前服务和目标生效，显示选中渠道。部署启动配置 `client_updates.channels` 默认三者全开，只允许其非空子集。精确匹配，不可查时不切换。切换只改变查询，绝不提供降级。Web 只能查到该服务实际部署的渠道。
- Web 构建由 vite.config.ts 将根 package.json.version 和构建 ID 写入 dist/index.html 的 meta `client-version`、`client-build`。build 取本次构建按路径排序的 JS/CSS 产物路径及内容的长度前缀编码 SHA-256 十六进制，避免时间戳造成虚假变化。页面和 assets.rs 均读这两个值。Tauri 取实际运行包版本和可得的原生构建号。

**Flutter 构建入口**　在 ../mobile-app/mobile/ 新增 tool/build.dart。只读同一检出的 ../package.json.version，校验 ../Cargo.toml 的 workspace.package.version 和存在时的 GITHUB_REF 标签。拒绝非法或不一致版本。禁止拿 pubspec.yaml、品牌、另一工作树或 /status 代替。

|../mobile-app/.github/workflows/mobile-app.yml 原位置|替换后的 run，工作目录保持 mobile|
|---|---|
|70–71，Android|令第 70 行执行 `dart run tool/build.dart apk --debug --target-platform android-arm64,android-x64`|
|89–91，iOS|令第 90 行执行 `dart run tool/build.dart ios --debug --no-codesign`|

入口从 mobile/ 执行下列命令。V 为完整规范值，N 为去后缀的三段数字，B 为构建号。示例 V=0.20.0-alpha、N=0.20.0。两处 paths（push、pull_request）均加入根 package.json、Cargo.toml，防止单改版本漏跑。

```sh
flutter build apk --debug --target-platform android-arm64,android-x64 --dart-define=CLIENT_VERSION=$V --build-name=$N --build-number=$B
flutter build ios --debug --no-codesign --dart-define=CLIENT_VERSION=$V --build-name=$N --build-number=$B
```

- 调试 B 用 GITHUB_RUN_NUMBER，本地未给时用 1，重跑复用。正式构建只接受发布流程分配的 CLIENT_BUILD_NUMBER，按应用跨渠道递增，重发相同产物复用，重建另取新号。正整数上限 2100000000 取 Android versionCode 限制，同时须通过 iOS 原生格式校验。未分配、冲突或不合法即失败。首期不增加正式发布作业。
- Dart 用 `const String.fromEnvironment('CLIENT_VERSION')` 作展示、上报和比较值。PackageInfo.buildNumber 给构建号。Android versionName、iOS CFBundleShortVersionString 用 N，versionCode、CFBundleVersion 用 B。未注入的开发包显示未知，禁止伪报。ProfileRepository.version() 仍只表示服务端版本。

### 2　设备资料与写入（R03–R05）

`X-Client-Info` 为单个无填充 base64url 头，内容是 UTF-8 JSON。只向已选服务 API 发送，禁止跨源转发。解码示例为测试数据。

```json
{"kind":"android","version":"0.20.0-alpha","build":"120","os":"Android","os_version":"15","device":"Pixel 8","arch":"aarch64","language":"zh-CN"}
```

|字段|取值及理由|
|---|---|
|kind、version|必填。web、android、ios、desktop 中最长 7 字符。版本按第 1 节，不截断|
|build|可选，1–64 个 ASCII 字母、数字、点、短横线或下划线，可容纳完整 SHA-256|
|os、os_version、device|可选，分别最多 24、32、80 个 Unicode 标量，供公开系统名、系统版本、型号或浏览器名及主版本。用这些值组合可见名称，不读用户命名|
|arch、language|可选，x86_64、aarch64、any，arm64 和 arm64-v8a 归 aarch64，Web 固定 any。语言限第 6 节六个界面代码，无法安全读取则省略|

- 解码前拒绝重复头及超过 1024 字节的值，解码最多 768 字节，恰为 1 KiB 编码预算。仅接受单层对象，最多 8 键对应上表八项，拒绝重复键、非字符串、非法编码、空串、控制符和双向控制符。未知键不保存。任一已知值非法则整头无效。客户端先省略超限可选项，仍超限就不发。
- 进入应用的无效头按无资料处理，不影响原业务。代理或 HTTP 总头限制照旧。只展示纯文本。reported 表示自报，可伪造。禁止用于认证、授权、风控、安装或会话归属。禁止记录新头到日志、追踪、监控，禁止设备 ID、序列号、MAC、IMEI、广告 ID、指纹、主机名及需授权信息。
- 新会话无有效头时仅用已有 UA 的明确外壳标记判断原生，明确浏览器标记判 web，标 ua 推测。手机浏览器仍为 web。仅有 Android、iPhone、Dart 等字样则未知，不猜版本。历史空行展示时沿用 deviceSummary，筛选仍属未知。缺头、推测值或 web 报告不能覆盖已明确的原生资料。

|生产路径|写入和并发约束|
|---|---|
|POST /api/setup、/api/users、/api/sessions、/api/sessions/otp|平台初始化、注册、密码、OTP 或恢复码成功时，start_session_with 原 INSERT 一次写入。挑战、失败不建会话，不改 login_records|
|POST /api/sessions/refresh|沿用用户检查、刷新令牌条件轮换、会话更新的原锁序。有效资料并入原 UPDATE，按更新时当前列比较，不能用事务初始快照回填。无变化不动设备和审计字段，不新增独立 UPDATE|
|冷启动恢复 GET /api/me|仅首次 Cookie 身份恢复带头，认证成功才补报。在认证成功后最多一次按 user_id、session_id、当前 token_hash、未过期条件读取。规范值不同才按相同条件和读到的 client_changed_at 作一次条件 UPDATE。竞争失败不重读、不重试、不重建，下次启动或续期再报|
|其他请求|普通 Account::resolve、匿名、令牌、流、下载和更新检查不解析设备头，无额外设备查询或写入。seen_at 仍独立按 60 秒更新|

- 有效报告以本次完整快照替换，可选缺项清空，接受真实版本回退。client_info 固定键序紧凑编码，比较按字节区分大小写。变化时写 client_changed_at=max(服务 UTC 毫秒,旧值+1)，client_changed_by 取已认证用户 ID。无任何资料保持 0。
- 对 /me 的变化补报，同一会话两次成功补写至少隔 60 秒，与在线时间节流一致。条件写入同时要求原变更时间为 0 或已满 60 秒，建会话或续期刚写过也适用。窗口内仍发报告，延至下次合格上报生效。失败、SQLite 忙或冲突不能使身份恢复失败。
- Web 的 api.ts 和 session.ts 直接 fetch 都接入，首报按顶层装载及登录身份重置。Flutter 按 server.id、baseUrl 和登录会话隔离，冷启动、切服务、换账号、重新登录重置。匿名、失败和检查更新不消耗首报。
- Tauri 在业务首段脚本前为获准的服务顶层文档提供只读 `window.__CLIENT_SHELL__`，值为上述不含 language 的资料，语言由页面补齐。外壳标记存在但值为 null 时不报 web。窗口复用、导航、重定向、换服务均先撤销再按 origin 和文档重绑。外站和子框架无资料、无安装 IPC。外壳和页面分别检查各自版本。

### 3　存储、权限和查询（R13）

仅新增以下六列。SQL 同时定义类型、可空性与默认值，约束取第 2 节。client_info 只存 source（reported 或 ua）和其余可选公开资料，最多 1024 UTF-8 字节，为规范化和来源留余量。空或损坏按未知读取。

```sql
ALTER TABLE sessions ADD COLUMN client_kind VARCHAR(7) NULL;
ALTER TABLE sessions ADD COLUMN client_version VARCHAR(38) NULL;
ALTER TABLE sessions ADD COLUMN client_build VARCHAR(64) NULL;
ALTER TABLE sessions ADD COLUMN client_info TEXT NULL;
ALTER TABLE sessions ADD COLUMN client_changed_at BIGINT NOT NULL DEFAULT 0;
ALTER TABLE sessions ADD COLUMN client_changed_by BIGINT NOT NULL DEFAULT 0;
```

MySQL 的 `client_info` 沿用项目长文本约定，字段类型为 `LONGTEXT NULL`。SQLite 的 `BIGINT` 由 SeaQuery 渲染为 64 位 `INTEGER`。

- 0 表示未记录时间或系统操作者。新 SeaORM 迁移逐列检查，实体和显式夹具同步。历史不回填，资料随会话物理删除。无独立删除、日志副本或历史保留。沿用用户和会话索引，三库 EXPLAIN 评估全平台过滤和锁影响后才另审必要索引，无统计索引。
- SQLite 核对实际版本的 ADD/DROP COLUMN，低于 3.35 不直接删列，不擅自重建。PostgreSQL 用原迁移事务。MySQL 逐句兼容隐式提交及断点重跑。新迁移须独立评审，用 `FERRY_UPDATE_MIGRATION_LOCK=1 cargo test -p ferry-server migration_lock` 追加 migration.lock，不动已发布迁移。回退应用保留列，先用旧二进制实测。显式 down 逆序删六列会丢资料，须另行授权。
- 本人 GET /api/profile/sessions 和平台 Admin 的 GET /api/platform/users/{id}/security 保留原结构，每条会话可选增加 `client`。值为 null 或第 2 节八字段加 source、changed_at、changed_by，未知字段值 null，时间用毫秒，ID 为十进制字符串。原撤销确认和当前设备保护不变。令牌显示原信息，设备和版本“不适用”，不进入会话列表。
- 平台监控 → 登录记录旁增加“活跃会话”只读列表，复用 ResourceTable。GET /api/platform/monitor/sessions 只允许平台 Admin，普通用户、工作区管理员、API Token 均拒绝。沿用 active 的访问未过期或仍可续期条件，每会话一行，按 seen_at、id 降序。返回原分页信封，行复用会话字段并加 user_id、name、email，点用户进入原安全页。
- kind、version 可单独或组合精确筛选，省略即全部，unknown 匹配 NULL，非法或重复参数 400。修改筛选回第一页。page 从 1 起，page_size 默认 20、最大 100，兼顾手机首屏和单次载荷。无版本统计，不改历史查询。

### 4　匿名更新接口和官方来源（R06、R07）

`GET /api/client-updates?kind=android&os=android&arch=aarch64&channel=alpha&package=flutter`

只收这五个必填 ASCII 枚举。原始查询最多 128 字节，可放下最长合法组合。拒绝重复、未知、转义、空值及非法组合，不读请求体。不传当前版本、账号、Cookie、令牌或设备头，不触发续期。响应 JSON，Cache-Control: no-store。

|kind|os / arch / package|通知依据|
|---|---|---|
|web|any / any / web|只读本服务实际嵌入的 index.html，缺构建信息返回 unavailable，不访问仓库|
|desktop|windows / x86_64 / nsis|唯一匹配 *_x64-setup.exe|
|desktop|darwin / aarch64 或 x86_64 / app|对应 updater-aarch64-apple-darwin.app.tar.gz 或 updater-x86_64-apple-darwin.app.tar.gz|
|desktop|linux / x86_64 / appimage 或 deb|分别匹配 *_amd64.AppImage、*_amd64.deb|
|android|android / aarch64 或 x86_64 / tauri|按 mobile-release.py 匹配`{package.json.name}-v{version}-android-{ABI}.apk`，ABI 依次为 arm64-v8a、x86_64|
|android、ios|android / aarch64 或 x86_64 / flutter，ios / aarch64 / flutter 或 tauri|Flutter 未发布，两端返回 unsupported。Tauri iOS 的未签 IPA 和模拟器包不算可用包，也返回 unsupported。正式产物规则核准前不猜文件名|

- 冻结响应字段 `schema=1, state, server_version, channel, target={kind,os,arch,package}, latest, build, notes, action, url`。无值为 null。失败不提供目标版本或操作。server_version 只说明服务差异。无 minimum 字段。客户端校验 schema、回显目标、渠道和版本，不能把服务端版本当作最新客户端。
- 200 ok 返回精确目标最高版本。build 只在有实值时返回。notes 取该发布正文前 2000 个 Unicode 标量，限制小屏内容和响应体，纯文本无活动链接。无说明显示“暂无说明”。Web 的 action=reload、url=null，桌面 action=desktop_updater、url=null，其余可用原生包 action=release_page，url 仅允许下述官方标签页。无新版本不显示操作。
- 200 disabled 表示已关闭，200 unsupported 表示无对应渠道或包。400 invalid_request 拒绝非法查询，429 rate_limited 带 Retry-After 秒数，503 unavailable 表示本次无法确认。404、405、HTML、缺字段或未知 schema 视为旧服务不支持，不能显示已是最新或回退公网。

**来源与硬上限**

1. 管理员只通过服务启动配置 `client_updates.enabled`（默认 true）和渠道集合控制检查，重启生效。关闭优先于缓存，返回 disabled，不发起任何上游请求，不启动定时拉取。客户端在统一检查时只询问所选服务，关闭时不打开公网或调用旧检查器。封闭网关闭此开关。已发布旧二进制原有独立行为不受新开关控制。
2. 程序常量 `OFFICIAL_RELEASE_REPO=7link-team/ferry`，取自 desktop/tauri.conf.json。服务只 GET `https://api.github.com/repos/7link-team/ferry/releases?per_page=100&page=N`，由程序生成页码，校验 TLS，限 443，禁重定向，不跟随响应里的链接。管理员和客户端均不能指定仓库、地址、代理、公钥。只允许用户点击后打开 `https://github.com/7link-team/ferry/releases/tag/v{latest}`，客户端按规范版本重建并逐字核对。
3. 只看非草稿、标签合规、预发布标记和渠道一致的 Release。按版本比较，跳过缺该目标的发布。资产状态须 uploaded 且大小为正，同目标必须唯一。桌面还须同次发布有 latest.json 和对应包的 .sig。缺包不能借用其他架构、平台或包系列。目录信息只作提示，绝不作为安装凭据。
4. 按项目已有可信代理规则取来源 IP。每实例固定 60 秒窗口，来源 60 次、实例 600 次，覆盖共享出口启动和手动检查并限制突发。记录最多 4096 个来源，只淘汰过期项，满时拒绝新来源。不存设备数据。限流在上游访问前执行，超限等待至窗口结束，至少 1 秒。
5. 全实例共享一次官方列表拉取，所有目标及渠道共用在途任务，上游并发 1。只缓存按合法目标、渠道归并的结果，成功含无包缓存 15 分钟，失败缓存 5 分钟，限制重复启动和断网重试。前者每小时最多 4 轮成功刷新，后者连续失败最多 12 轮。手动检查不绕过服务缓存。
6. 一轮最多 4 页、每页 100 条、合计 4 个请求，解压后每页 8 MiB、合计 32 MiB，连接 3 秒、整轮 12 秒，无重试。覆盖 400 个发行记录并限制内存、等待及上游调用。超限、仍有下一页、分页失败、数据歧义一律 unavailable，不用残缺或过期结果报最新。未发布系列和 Web 不占外网预算。客户端等待上限 15 秒，给服务端整轮另留 3 秒传输。

### 5　启动、手动检查与安全刷新（R06、R12）

- Web 每次顶层装载，桌面每次进程启动，Tauri 及 Flutter 每次冷启动都异步检查一次，不阻塞登录或恢复。无服务不联网，选定后补查。相同启动重复挂载和同一在途调用合并。手动始终可点，绕过跳过记录，限流期显示剩余秒数。自动遇到无更新、离线、关闭、旧服务、限流或失败均静默结束，不循环重试。
- 显示客户端版本、构建、渠道、服务版本和检查状态。服务较旧提示部分功能不可用，服务较新提示可检查客户端，差异本身不代表有包。版本未知不比较。目标严格较高才提示更新，列出当前和目标版本、渠道、说明、稍后、跳过此版本及本端操作。跳过只抑制自动提示，不阻止检查。
- 本地按服务 baseUrl、kind、os、arch、package、channel 保存一个跳过版本，Web 另含 build。新版本提示恢复，手动可重新查看。换服务或改渠道立即作废旧结果及待安装项。关闭、无包或检查失败清除本次操作，不影响业务或草稿。
- 桌面从托盘或连接页进入启动器。用户点击后由现有 check_update 独立查询并校验，按选定渠道精确过滤，不能用 include_prereleases 混选。仅目标和版本与提示一致才继续，否则要求重新检查。保留启动器权限、公钥、requireSignedVersion、互斥、进度、安装确认和退出等待。业务页不得调用安装命令。
- Tauri Android 保留原手动检查和系统安装流程，与统一提示分开。旧入口由用户主动触发，限定同渠道、ABI 和版本，不把接口字段传给安装器。新检查不主动下载 APK。iOS 不下载 IPA。Flutter 不以 brand.json 的 updateUrl 或另一端包代替尚未发布的目标。
- Web 目标版本更高或同版 build 不同，才用 no-store 复核同源入口两项 meta 与接口一致。页面和外壳分开显示。只有当前路由所有未保存来源已接入且均为空才提供刷新。表单、代码和富文本编辑器、聊天草稿、上传及重要任务各注册同步状态，卸载时有遗留草稿仍计入。未知路由、未接入、读失败均只提示保存，不提供刷新。
- 点击刷新后再取同源入口，最后同步检查草稿与任务。目标稳定且仍安全才重载本标签当前地址，保留路径、查询、哈希和原离页保护。不能恢复的临时路由状态视为未保存。禁止自动刷新、跨标签刷新和跳转到响应地址。滚动部署不一致或刷新仍为旧构建时停止该目标自动提示，允许手动复查。

### 6　页面与六语（R15）

各行共同适用第 1–5 节的来源、字段、校验、权限、状态、配置、审计及保留规则。除官方 GitHub 外无新增第三方依赖，无额外计算、编辑、删除、时区输入或灰度。沿用设计系统、原焦点样式和错误重试，不靠颜色表示结果。

|页面及模式|入口和可见信息|Desktop ≥1200|Pad 768–1199|Phone 320–767|
|---|---|---|---|---|
|本人设备，含 Flutter|账号安全，端、版本、构建、设备、活动时间，展开系统、架构、语言、来源、变化时间|限宽设备行及撤销|摘要与详情两行|单列卡片及确认|
|平台用户安全|指定用户，复用 SessionRows 和原撤销|侧栏及设备行|折叠导航|抽屉及单列卡片|
|平台活跃会话|监控页切换列表，双筛选和查看用户|工具条及表格|筛选换行|卡片保留两筛选和用户入口|
|Web 检查|登录页及账号页版本入口，外壳内标“网页版本”|限宽弹层|单列弹层|全宽纵排|
|桌面检查|连接页、托盘唤回隐藏启动器|按钮同行|按钮换行|纵排保留检查|
|Tauri 移动检查|连接页及业务中返回设置|限宽设置区|单列操作|底部安全区内纵排|
|Flutter 检查|未登录服务列表和添加服务页、更多 → 版本|限宽详情|单列详情|单列保留检查|

各页加载时显示进度，空列表可清筛选，失败保留条件并重试。长文本换行。列表从 main 撑高，仅数据区滚动，页脚贴底。其余弹层或内容区纵滚，无整页横滚。键鼠焦点可见，触控至少 44×44，旋转保留状态，底部避安全区及软键盘。

三端按键取词，复用已有加载、重试、取消、设备、安装进度和撤销词条。下表为新增草案，发布说明保留原文。六语顺序与 security.json 一致。

|键|en-US|zh-CN|zh-TW|ja-JP|ko-KR|ms-MY|
|---|---|---|---|---|---|---|
|check|Check for updates|检查更新|檢查更新|更新を確認|업데이트 확인|Semak kemas kini|
|checking|Checking…|检查中…|檢查中…|確認中…|확인 중…|Sedang menyemak…|
|latest|Up to date|已是最新版本|已是最新版本|最新版です|최신 버전입니다|Versi terkini|
|available|Update available|有新版本|有新版本|更新があります|새 버전이 있습니다|Kemas kini tersedia|
|later|Later|稍后|稍後|後で|나중에|Kemudian|
|skip|Skip this version|跳过此版本|略過此版本|このバージョンをスキップ|이 버전 건너뛰기|Langkau versi ini|
|reload|Reload page|刷新页面|重新載入頁面|再読み込み|새로고침|Muat semula halaman|
|draft|Save your draft first|请先保存草稿|請先儲存草稿|先に下書きを保存してください|초안을 먼저 저장하세요|Simpan draf dahulu|
|offline|Cannot check now|暂时无法检查|暫時無法檢查|現在確認できません|지금 확인할 수 없습니다|Tidak dapat menyemak sekarang|
|disabled|Updates disabled|已关闭更新|已關閉更新|更新は無効です|업데이트가 꺼져 있습니다|Kemas kini dinyahaktifkan|
|unsupported|No matching package|无匹配安装包|無相符安裝套件|対応するパッケージがありません|호환 패키지가 없습니다|Tiada pakej yang sepadan|
|connect|Connect to a server first|请先连接服务|請先連線至伺服器|先にサーバーに接続してください|먼저 서버에 연결하세요|Sambung ke pelayan dahulu|
|legacy|This server cannot check for updates|此服务不支持检查更新|此服務不支援檢查更新|このサーバーは更新確認に非対応です|이 서버는 업데이트 확인을 지원하지 않습니다|Pelayan ini tidak menyokong semakan kemas kini|
|older|The server is older. Some app features may be unavailable.|服务端较旧，部分客户端功能不可用时请联系管理员。|伺服器較舊，部分功能可能無法使用。|サーバーが古いため一部の機能が使えない場合があります。|서버가 이전 버전이라 일부 기능이 제한될 수 있습니다.|Pelayan lebih lama. Sesetengah fungsi aplikasi mungkin tidak tersedia.|
|newer|The server is newer. Update the app for new features.|服务端较新，更新客户端可使用新功能。|伺服器較新，更新用戶端可使用新功能。|サーバーが新しいため、新機能にはアプリを更新してください。|서버가 더 최신입니다. 새 기능을 쓰려면 앱을 업데이트하세요.|Pelayan lebih baharu. Kemas kini aplikasi untuk ciri baharu.|
|active|Active sessions|活跃会话|活躍工作階段|有効なセッション|활성 세션|Sesi aktif|
|kind|Client type|客户端类型|用戶端類型|クライアント種別|클라이언트 유형|Jenis klien|
|version|Client version|客户端版本|用戶端版本|クライアントバージョン|클라이언트 버전|Versi klien|
|build|Build|构建号|組建編號|ビルド番号|빌드 번호|Nombor binaan|
|changed|Device info changed|设备信息变更时间|裝置資訊變更時間|端末情報の更新日時|기기 정보 변경 시각|Masa perubahan maklumat peranti|
|guess|Inferred|推测|推測|推定|추정|Anggaran|
|na|Not applicable|不适用|不適用|対象外|해당 없음|Tidak berkenaan|
|os|Operating system|操作系统|作業系統|OS|운영 체제|Sistem pengendalian|
|arch|Architecture|架构|架構|アーキテクチャ|아키텍처|Seni bina|
|device|Model or browser|型号或浏览器|型號或瀏覽器|機種またはブラウザー|모델 또는 브라우저|Model atau pelayar|
|channel|Channel|更新渠道|更新頻道|更新チャンネル|업데이트 채널|Saluran kemas kini|
|switch|Switch channel?|切换更新渠道？|切換更新頻道？|チャンネルを変更しますか？|채널을 바꾸시겠습니까?|Tukar saluran?|
|server|Server version|服务端版本|伺服器版本|サーバーバージョン|서버 버전|Versi pelayan|
|web|Web version|网页版本|網頁版本|ウェブ版|웹 버전|Versi web|
|target|Available version|可用版本|可用版本|利用可能なバージョン|사용 가능한 버전|Versi tersedia|
|unknown|Unknown version|版本未知|版本未知|バージョン不明|알 수 없는 버전|Versi tidak diketahui|
|reported|Self-reported|客户端自报|用戶端自報|自己申告|클라이언트 제공|Dilaporkan oleh klien|
|notes|No release notes|暂无说明|暫無說明|リリースノートなし|릴리스 노트 없음|Tiada nota keluaran|
|limited|Retry in {s}s|{s} 秒后重试|{s} 秒後重試|{s} 秒後に再試行|{s}초 후 다시 시도|Cuba lagi dalam {s} saat|
|unpublished|No release for this app yet|此应用尚未发布|此應用程式尚未發佈|このアプリは未公開です|아직 출시되지 않은 앱입니다|Aplikasi ini belum diterbitkan|
|release|Open official release page|打开官方发布页|開啟官方發佈頁|公式リリースページを開く|공식 릴리스 페이지 열기|Buka halaman keluaran rasmi|
|updater|Open updater|打开更新器|開啟更新程式|更新ツールを開く|업데이트 도구 열기|Buka alat kemas kini|
|invalidRequest|Invalid check parameters|检查参数无效|檢查參數無效|確認条件が無効です|잘못된 확인 조건|Parameter semakan tidak sah|

Flutter 当前收到 unsupported 时用 unpublished，其他无匹配目标用 unsupported。429 的 {s} 取 Retry-After。版本、构建或说明缺失分别显示未知版本、原未知值或 notes。首次加载前不显示“已是最新”。

### 7　一期验收（待执行）

|编号|操作和通过条件|
|---|---|
|V01–07|验证 1.0.0-alpha < 1.0.0-beta < 1.0.0，0.10.0-alpha > 0.9.9，1.0.1-alpha 不推给 stable。三段最大值加 -alpha 存足 38 字符。拒绝 01.2.3、-rc、+4 和 -alpha.N，旧测试仍通过。beta 无包不切换。两平台各构建三渠道核对 V、N、B，错标签及正式缺号须失败|
|S01–04|依次平台初始化、注册、密码、OTP、恢复码，核对每条会话。挑战、失败不写新资料。测无头、重复头、非法编码、1024/1025 字节、代理超限、伪造令牌、控制字符和 HTML，断言无越权及非法持久化|
|S05–06|同会话升级后满 60 秒启动补报，核对版本和审计。100 次相同补报设备写 0，普通请求额外读写 0，续期独立设备写 0，每个半开 60 秒区间交替补写最多 1 次。多标签、续期、撤销并发及 SQLite 忙时不死锁、不复活、不让旧令牌覆盖新值|
|T01–03|手机浏览器、桌面及 Tauri 移动网页逐一登录。复用窗口、跨源跳转、子框架、未就绪外壳、Flutter 换账号换服务时核对类型、Cookie 隔离和首报。升级页面不能覆盖外壳版本|
|A01|本人、他人、工作区管理员、平台管理员、令牌逐一查三入口。仅访问有效或仅续期有效均出现，双过期排除，检查组合筛选、未知、空页、分页、当前设备保护及撤销后消失|
|U01–02|同一分钟冷启动三次均发检查，缓存只拉一轮。跳过后仍查，手动可见。旧服务返回 404、405、HTML、缺字段或未知 schema 均无公网回退。服务比客户端新而缺包时无更新操作|
|U03–05|切换参数并发、伪造转发头，验证第 61/601 次限流及缓存合并。超页、超时、超字节、未完成拉取不报最新。关闭时上游调用 0，断网不阻塞登录。混合渠道、错 ABI、缺签名、Flutter 未发布及未签 IPA 均不误报|
|W01|填写未保存表单、聊天、编辑器，发起上传，模拟未接入路由及点击后新草稿，均不能刷新。保存后稳定新构建可手动刷新一次。滚动部署、旧缓存及其他标签页无刷新循环|
|M01–03|三库从旧会话升级，重跑、MySQL 中断续跑、旧二进制启动、查询计划、清理及隔离库授权 down 分别记录结果。运行迁移锁测试|
|UI01|七行页面逐一用六语在 1440×900、900×600、320×640 检查加载、空、错误、长文本、万条分页、字体放大、旋转和键盘。Figma Screen、variant 及截图暂缺，不能据此宣称 UI 验收通过|

### 一期服务端回退

仅适用于回退到紧邻本期、且已识别其余已登记迁移的构建。先停止连接该库的全部服务端节点，检查六列已完整落库，确认 `client_info` 是唯一需要撤销的登记，并按部署流程备份数据库。SeaORM 的迁移登记含旧版不认识的版本时，旧版会拒绝启动。在数据库事务内执行下列语句，核对仅影响一行后提交，再启动旧版。

```sql
DELETE FROM seaql_migrations WHERE version = 'client_info';
```

该操作保留 `sessions` 的六个字段和已写入的设备快照。重新升级时，同一迁移逐列确认字段存在，再恢复登记。显式执行迁移 `down` 会删除字段和设备快照，需要单独授权。

## 第二期提纲及准入条件

以下均须另立设计与评审，不阻塞一期。登录历史扩展和统计不在两期内。

- **R08** 允许自定义源前，分别约束公共源和授权内网镜像。逐跳核验 HTTPS、主机、路径、端口、DNS 全部结果和实际连接 IP，固定已验地址，拒绝重绑定、越界重定向与元数据地址。覆盖下载器内部请求，通过 P04 后才开放。
- **R09** 签名目录绑定产品、渠道、目标、版本、序号、时效、密钥及包信息。服务和客户端先验原字节签名再信任摘要，持久防重放和降级。验证失效、重启、混包、轮换、撤销和密钥失陷恢复（P01–03）。
- **R10** 不默认立项强更。仅另获授权、策略限时可撤销、有可信且实际可安装路径时另审。断网、误配、许可或安装失败不得锁死，始终允许保存、导出和切换服务（P05）。
- **R11** 通过 R09 后再审安装。桌面保留受限签名更新器。Android 区分商店和直发，核对大小、摘要、包名、ABI、递增 versionCode、签名证书及继承关系，授权后复验并由系统确认。iOS 仅匹配的合规分发入口。重启核实实际版本。
- **R14** 先用产物副本独立验证，核对 build.yml、publish-verified.yml、mobile-client.yml 和 updater-manifest.mjs、runner-manifest.mjs、mobile-release.py。签名按用途验，目录先于 SHA256SUMS.txt。历史重发、三渠道、旧端、Runner 及两种移动包隔离通过 P06 后才接正式发布。

## 一期实施包和冻结名称

冻结 `X-Client-Info`、`client`、`window.__CLIENT_SHELL__`、`CLIENT_VERSION`、`client-version`、`client-build`、`GET /api/platform/monitor/sessions`、`GET /api/client-updates` 及上文同名字段、枚举和空值。服务端先定迁移和响应，Web 与桌面用同一外壳样例，App 用同一请求样例。各包只写本行文件，花括号逐项展开，测试可内联在所属模块。

|包与工作树|独占文件及交付检查|
|---|---|
|服务端，本工作树|crates/server/src/ 下 main.rs、state.rs、assets.rs、entities.rs、migration.rs、accounts/{auth,otp,platform,sessions}.rs、accounts/{auth/tests,otp/tests,platform/user_tests}.rs，新增 client_updates.rs、accounts/client_info.rs、migration/client_info.rs。另独占 crates/server/{Cargo.toml,migration.lock}、根 Cargo.lock。负责 S、A、U、M，独立审迁移后跑 cargo check --workspace 和 cargo test --workspace|
|Web，本工作树|vite.config.ts、src/main.tsx、src/shared/api/{api,session}.ts、src/shared/i18n/locales/security.json、src/app/{App,Entry,Account,AccountSessions,PlatformUser,LoginHistory,resources/ResourceForm}.tsx、src/shared/editor/CodeEditor.tsx、src/features/{collaboration/RichTextEditor,conversations/Composer,files/upload-panel,hosts/HostUpload}.tsx。新增 src/shared/api/clientInfo.ts、src/app/{ClientUpdates.tsx,ClientUpdates.test.tsx,updateSafety.ts}、e2e/upgrade/test-client-updates.mjs。负责 A、T、W、UI，跑 npm run typecheck、npm run build、npm run e2e -- upgrade 及 npm run e2e -- test-list-fill-ui|
|桌面，含旧 Tauri 移动端，本工作树|desktop/src/{lib,server,release,updater,mobile,mobile_update}.rs、desktop/ui/{index.html,connection.css,launcher.js,launcher.d.ts,mobile-launcher.js,mobile-copy.js,mobile-update.js}、desktop/mobile-update.test.js。负责 T、U、UI，复测启动器权限、原验签和渠道隔离。只读 tauri.conf.json，不改安装器、签名和正式工作流|
|App，仅 ../mobile-app/ 工作树|.github/workflows/mobile-app.yml、mobile/ 下 lib/app/{app,bootstrap,router}.dart、lib/core/network/api_client.dart、lib/features/{account/profile,security/security,more/more_screen,servers/server_list_screen,servers/add_server_screen}.dart、l10n/mobile.json，新增 tool/build.dart、lib/features/settings/updates.dart、test/updates_test.dart。负责 V、T、U、UI，跑 flutter test 和第 1 节两条构建命令。只读根版本文件、brand/brand.json，生成词库走原工具|
