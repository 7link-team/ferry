# 会话工作树回收设计 · 2026-12-26

修订[会话独立 Git 工作树首发设计](2026-12-26-conversation-worktrees-design.md)。下列条款替换原文对应部分。未点名的接口、锁序、审计、隔离和发布门槛不变。

## 第一部分　首期只交付 Linux 回收、原位还原、HEAD 核实和仅复核

**清理只移动，不删除。** 在原 Runner 同一挂载内保留整棵树，永久可留存，仍占磁盘。重启、升级、归档、低磁盘、撤权、移除成员均不清扫。回收、还原及二期彻删均不改写或删除分支及受保护提交。
首期无物理删除、删除预览、令牌、文件数或字节统计、跨机迁移、替代路径、复制包及非 Linux 回收。替换 §10“复制品仍阻止清理”：已有复制品随树移动。

### 1. 替换 §1 路径和展示、§3 工作树管理与派发、§5 树状态及 remove、mismatch 行

- A 为 `<runner_state>/worktrees/{workspace_id}/{worktree_id}`，B 为 `<runner_state>/worktree-recycle/{workspace_id}/{worktree_id}`。只有原安装推导路径。回收保留原 Binding、相对 cwd、索引、专属登记及分支占用。
- 树状态限 pending、ready、failed、orphaned、removed、recycling、recycled、restoring。操作动作限 create、commit、remove、recycle、restore。head 是读，不建操作行。首期各入口、领取、发帧和结算都拒绝 purge、purging，遇未知值只读保槽。
- 操作沿用 pending → issued → succeeded/failed，发送前先持久化 issued。结果不明转 recovering，只能核实原操作。未发可证失败。建树 pending → ready/failed，当前 failed 显式 retry → pending。提交不改 ready。

|入口|受理及成功|确定拒绝或原状失败|
|---|---|---|
|清理 recycle|ready → recycling → recycled|回 ready|
|还原 restore|recycled → restoring → ready|回 recycled|
|仅复核 remove|ready、failed、recycled 原态占槽，证实移除后 → removed|原态不变|
|刷新 head|ready、recycled 原态核实|不改已核实值|

- 表外转换拒绝。入队前拒绝不改行。受理同事务写意图、中间态及 active_slot=1。可信终态同事务记结果、清租约和活动槽，失败重试用新确认和新键。状态、槽、已核实尖端变化递增树和会话版本，通知重读。
- 断链、失租、部分完成、缺回执、证据矛盾保持中间态及占用。离线、普通 mismatch、missing、预览过期不判孤儿。确证原安装、注册、源、原树、所属分支身份或执行身份被替换才转 orphaned，保留原位置、证据及未决占用。重连检查覆盖所有未移除状态。
- removed 和 orphaned 是终态。孤儿只读、可归档。原安装永久丢失、日志不连续或证据不足可永久阻止删除，不跨安装认领、不超时释放、不假报成功。人工解除遗留关联另案。
- 读列表和操作沿用 find、conversations.read 及成员可见性。head、清理、还原、仅复核及二期预览和彻删均另需 conversations.update、hosts.update、hosts.files，限私聊所有者或该树原赞助人，不要求 Agent 在线。
- 仅当群树 current_slot=NULL 且原赞助人已离组或失去会话访问权，仍为群主且满足上述可见性和四项权限者可代管。按原 worktree_id 和 sponsor_id 判断，不按复用成员行推断。无管理员旁路，不继承赞助权、执行、提交、补丁、正文或原生记录访问权。
- 事务内重读权限、安装、版本、成员及 §3 全部空闲条件。无其他树操作或移除意图才受理。发令、许可及交付读结果前复验。撤权停止新副作用和内容交付，已发生的动作仍核实收尾。
- 仅当前 ready 且原准入通过才派发、附着或提交。差异仍限 ready。回收中、已回收和还原中不收新任务、不回源。还原复验原 cwd、配置和执行身份，不自动启动、不恢复已取消任务。执行限制逐实例判断，群内其他合格实例和纯人类消息不受阻。历史与归档始终可用，归档不解占用。

### 2. 替换 §3 取消与删除、成员转换和重新加入末句

- 回收、还原、仅复核及二期彻删均不改 current_slot。当前树 removed 仍为 1，私聊停止接收任务，群实例须移除再加。仅成员移除第二事务可置 NULL。历史树始终为 NULL，历史还原不得调用 bind 覆盖新实例。
- 人员退出不删树、不转赞助权。沿用 membership::detach 两事务。第一事务冻结 removing、记停止目标、取消未发任务，提交后等停止和树操作。冻结只阻止新任务、新操作、新许可。未发可证失败，已发继续 inspect，允许登记、锁及结果收尾。
- 结算按空间、树 ID、原安装、原实例、不可变身份、操作 ID、意图和有效租约核实。重读当前行合并变更，保留 removing、turn_ids 和合法并发变化，不能要求整行等于旧快照。第二事务重验权限和停止结果才转历史。重加新建树和分支。
- 冻结时仍允许原权限内停止、取消、拒绝、放弃、撤销待办和核实，禁止派生新任务。停止已证且成员差量未提交，有对应管理权者可重送移除或明确撤销该意图。撤销只清匹配原树和版本的冻结，不复活任务、不清未知占用。
- 历史空闲及恢复查原 worktree_id 的执行记录和移除时持久保存的停止证据。不能只按 chat_agent_id 归属。归属不明阻止该树变更。
- 删除会话、主机（含换注册）、Agent 定义前，在空间事务检查全部当前和历史关联。任一非 removed、活动操作或未证结束执行即拒绝。单删、批删和其他物理入口同查，不级联。解除后仍验原删除条件。允许停用 Agent，保留定义和版本。界面说明永久留存或孤儿可长期阻止删除。

### 3. 替换 §2 列表、O、DELETE W 和 §4 能力、remove、inspect、许可

W=`/api/workspaces/{workspace}/conversations/{id}/worktrees/{wt}`。C=`{request_id,version,confirm:true}`。沿用 §2 类型和错误。鉴权后按主体及请求键查重，指纹含方法、动作、目标和确认版本。同键同参 200 原 O，异参 409，新写 202 O。超时原键原体重发。
- **O**=`{operation_id,action,state,version,operation_version,error_code?,commit_oid?,head_oid?,branch_kept?,recheck_only?}`。仅 action=remove 时从 intent_json 回显可选布尔 recheck_only。新复核必为 true，旧明确 false 原样返回，缺失不猜。其他动作省略。受理、重发、列表 operation 和 GET W/operations/{op} 同形。
- 原分页列表项增加可选布尔 recycle_supported，缺省 false。由服务端按原安装能力和当前主体管理资格给出，写入时仍须鉴权。管理者在原列表查询加可选 `refresh_head={wt}` 刷新当前页指定树（十进制树 ID），仍返回原分页体。普通列表不访问 Git。刷新按 diff 的事务前后双验，目标不匹配拒绝。
- POST W/recycle、POST W/restore 均传 C。确认展示主机、树、分支、完整 OID 和版本。按该版 binding_json.head_oid 冻结 expected_head，写 intent_json。版本或尖端过期先刷新再确认。还原只回 A，原位被占（含空目录）或分支被他树占用时保留 B，解除后重试。
- DELETE W 传 C 加 `recheck_only?`。先沿用旧 DELETE 指纹和原操作语义查重。新请求缺省或 false 映射 recycle，true 记 remove。旧破坏性意图确定未发则失败，已发只查原结果，绝不重发。旧客户端无法识别 recycled 时升级后管理，新端遇旧服禁降级清理。
- VERSION=1。Hello 增可选布尔 `supports_agent_worktree_recycle`，缺省 false，false 省略。沿 Live、RunnerInfo、本地和跨节点通道传递。核实原树能力、资源策略、ready、主机注册、安装和服务端 fence。Runner 只服务当前认证连接。无协商不发新动作、字段和阶段。
- 沿用 §4 的 Q、D、M、F、A 和严格解码。recycle、restore 发 Q+D+M+F+`{binding,expected_head}`，成功 A+`{head_oid,branch_kept:true}`。head 发 Q+D+`{binding}`，成功 A+`{head_oid}`。首期不另传 actor_id、树 version 或二期字段。
- 两写沿用 execution_check/permit，首次变更前同连接单次 challenge 复验主体、意图、确认版本、指纹、代次、持租和权限。head、仅复核不请求许可。inspect.original 增 recycle、restore，ended.result 仅含对应成功字段或 error_code。非法回包不得结算。
- remove 沿用 Q+D+M+F+`{binding?,expected_head?,recheck_only:true}`，未建成才可缺绑定。新 Runner 拒绝 false。旧 Runner 只可按旧约复核从未进入回收流程且能完整举证的树。已回收或还原过的树须协商新能力。

### 4. 替换 §6 锁段、第 5–7 条及 §5 接管、Git 阶段

**位置和写者**
- B 各级父目录由原安装在受信状态根下独占创建或按日志核实，属服务身份，0700，无额外授权。A、B 在所有源仓库和 Git 管理区之外，互不嵌套。ordinary、文件、原生导入和历史保护覆盖两址、日志、锁及专属登记。已有保护痕迹而缺日志禁止重新初始化。
- 保留 §6.1–3 身份和 Git 隔离。分别核实状态根、源根和 common 的可信锚点。锚点以上独立挂载如 /home 不等于树内穿越。锚点以下逐级按句柄 openat2 禁越界、跟链和跨挂载，拒绝别名、硬链接文件、特殊文件、嵌套仓库、gitlink、子模块及危险配置。
- A/B 必须同一本地持久挂载。核对挂载 ID、卷及文件身份。跨卷、EXDEV、网络盘、tmpfs、随容器销毁的写层或缺无覆盖改名、目录同步能力一律拒绝，永不复制后删。
- 沿原锁序非阻塞锁两址预留和树根、cwd、common，同级排序。预约前查 Ledger::idle，预约后只排除完全匹配的本 Job。拒绝未结受管执行、停止中、已知写任务、进行中 Git 操作和外来锁。
- 无需证明所有普通文件句柄关闭或内容可从提交重建。已有外部句柄可继续写。暂存、未暂存、无在途操作的冲突索引、缓存位隐藏修改、忽略、隐藏、未跟踪、空目录、私有 refs 和仅 reflog 可达提交随树保留。
- 可信宿主须让 Runner 独占 A/B 命名空间和本树登记，各平台入口与实例共用互斥。外部不得并发换根、改登记、动锁或改写分支。父句柄及 RENAME_NOREPLACE 不能防同 UID 替换源叶名。不承诺抵抗恶意同身份进程。
- 核对 common、专属 admin、根 .git 绝对指针、commondir、符号 HEAD、反向 gitdir 及 list --porcelain -z。逐登记排除旁树占用 A、B、admin 或分支，含目录已缺的陈旧登记。改名前后按父句柄比对两端及原根 ID。身份异常立即停止，落点不符保留现场和占用。

**分支头与提交证据**　head 在 ready 和 recycled 只读原登记、树身份、分支及完整提交 OID，不读补丁、不要求索引能 write-tree。Runner 在树外保存冻结起点、已完成提交和全部已核实尖端。只有新尖端覆盖旧提交才可压缩祖先证据，diff、提交、刷新和重启均不得丢失旧证据。
- 正常快进更新 head_oid 及版本，旧确认失效。回退、分叉或改写导致覆盖不足则报冲突，保留旧证据，允许外部修正后再核实。移动前锁内重验 expected_head，变化拒绝。绝不要求分支退回旧提交。
- 移动后按落点、登记和锁判断。仍是原分支且实际尖端覆盖确认 OID 和全部受保护提交即可按实际 OID 成功，记录快进并更新摘要。不能仅因 OID 不相等永久占槽。无法证明保留则冻结，原操作再次 inspect，不重搬、不改引用。

**日志、接管和结算**
- 沿用 §5 租约、树外 worktree-journal.json 和 history。Record.target 保留 A，另记 B、落点、父及根/cwd/admin ID、指针前后值、锁凭据、受保护提交。按落点验登记，仅 A 可执行。旧记录只在原登记完整时认作 A。
- 代次阻止迟到启动和服务端旧持有者回写。更高代次 inspect 取不到原执行占用只答 running/unknown，不改运行 Job 的执行代次、阶段或写结果资格。原执行持锁完成必要收尾。结果按安装、Owner、原动作、操作 ID、原指纹唯一，只有当前有效持租者能结算。
- 接管要取得原安装独占、操作占用和资源锁，证实原修改进程及修改性后代已结束。其他修改性 Git 子进程须由实际执行者全程持树外占用或等效监管。重启、PID 消失、断链、失租均不够。回收还原由 Runner 同步改锁、目录和登记，不启动修改性 Git 子进程。
- 每步先同步意图，再操作、同步文件和相关父目录，最后原子持久化完成凭据。重启先恢复预约。线协议用下列阶段名，意图与回执在日志内区分。接管只发 inspect，seal_if_absent=false 仅观察，true 也不得重新移动。

|阶段|正常与中断处理|
|---|---|
|reserved|预检及预留。连续证据证明未启动、无副作用且持久封死迟到请求才答 not_started。明确预检拒绝可记失败。|
|lock|清理先记随机凭据，Runner 在本树 admin 独占写临时文件，内容为凭据加 LF，同步后无覆盖发布为 locked，记身份。还原验证原回收锁。中断只认本操作文件，原位未动只撤自建锁，不碰外锁。|
|rename|按父句柄 renameat2(RENAME_NOREPLACE) 做 A→B 或 B→A，同步两父。原位完整按失败矩阵核实。仅目标有原根才收尾。双有、双无、身份不符均 unknown。|
|relink|重验 common、admin、根 .git、HEAD 及原 gitdir 文件身份和内容。在同一 admin 独占写新绝对 .git 路径加 LF，同步后原子替换 gitdir 并同步父。旧值只补本步，新值只复验，其他值冻结。根 .git 不改。|
|unlock|回收保留锁。还原登记完成且核实自有锁身份和凭据后，Runner 同步按 admin 句柄删除 locked 并同步父。中断仍在则只解该锁，已解复验。不能凭名称解锁。|
|finish|同步最终落点、证据和结果。丢回包按原 ID 补记。临时文件只按已证归属清理。remove 沿原阶段只复核。无法定位答 unknown。|

从首次可能改变锁、目录或登记的系统调用起，任何错误先按未知处理。Job::uncertain、complete、inspect、evidence 和 settle 共用下表。不能凭 I/O 返回值、退出码或阶段名释放槽。

|结果|A|B|admin/gitdir|locked|
|---|---|---|---|---|
|回收成功|无|原根|B/.git|自有锁|
|还原成功|原根|无|A/.git|已解|
|回收原状失败|原根|无|A/.git|原锁状态|
|还原原状失败|无|原根|B/.git|原回收锁|

四行都须核实无旧执行、根、专属 admin、双向登记、分支及持久化证据。只有原状已恢复才可 ended 加错误码。已移动只收尾，不能按失败退回。其余一律 recovering 保槽。busy、missing、mismatch 或无效回包缺确定证据时先 inspect。

**仅复核**　只验证手工处理结果，不移动、不解锁、不修登记、不删文件。无未决受管执行和相关 Git 操作，原安装连续证据下两次检查一致即可，不证明系统无外部句柄。未决 create 或移动先核实原操作，不另开操作。
- 全部 create 可证未发，或已在原安装封存并证实未建分支、根和登记，可无 Record。用冻结 Owner、探测时按 repo_identity 留存的源仓库身份和确定性 A/B 双查，要求两址、分支和登记均无，才回 branch_kept=false 且无 OID。无日志、源无法定位都不算未创建。
- 已建分支但无 Binding 也可凭持久建分支凭据复核。A/B、专属 admin、相关登记及分支占用均消失，保留分支尖端稳定且覆盖全部证据及传入的 expected_head 才回实际 head_oid、branch_kept=true。checkout 后登录失败有真实树则先重试绑定或手工处理。仍在拒绝，异常消失不猜成功。

### 5. 替换 §7 唯一迁移的三处 CHECK 和 JSON 约定

在未发布的 conversation_worktrees 迁移 TABLES 内一次冻结两期枚举。前两行属 ai_chat_worktrees，第三行属 conversation_worktree_operations。SQLite、PostgreSQL、MySQL 使用同一约束。
```sql
CHECK (state IN ('pending','ready','failed','orphaned','removed','recycling','recycled','restoring','purging'))
CHECK (state IN ('pending','failed','orphaned','removed') OR binding_json IS NOT NULL)
CHECK (action IN ('create','commit','remove','recycle','restore','purge'))
```
- 只扩充新表定义，不另加迁移，不改历史行、列类型、索引、外键和槽唯一性。沿用 created_at/created_by、updated_at/updated_by，UTC 毫秒，by 为 BIGINT NOT NULL DEFAULT 0，0 为系统。应用严验完整 Binding、OID 及当期白名单。
- 操作 actor_id 取认证主体。intent_json 记原态、确认版本、expected_head 和仅复核标志（按动作取用），result_json 记实际 OID、分支保留及是否快进。source_json 保存按原树核实的停止凭据。沿用 32 KiB 限制，活动只记原审计白名单，真实目录、凭据和文件名不进摘要、活动、SSE、追踪及应用日志。
- 独立复核后由迁移负责人按 migration_lock 流程追加。若本地已有该项，只有证实未发布、未进基线且仅本次开发生成才可撤回该项再生成。更新模式不能覆盖旧哈希。已发布或无法证实时停止改写，另设计向前迁移，禁止自动 down。
- 启动时在 Migrator::up 后复验两表实际结构，即使版本已登记。旧 CHECK 或同名异构明确报错停止，不删表、不重建。SQLite 比 sqlite_master，PostgreSQL 验 pg_get_expr 的 = ANY 与类型转换，MySQL 验 _utf8mb4 和实际 CHECK 执行（8.0.16 起）。更新目录样例，拒绝缺值、大小写变化和错误分组。

### 6. 替换 §8 清理、状态及错误文案，补充 §9 发布门槛

Web/H5、桌面壳和 App 使用 conversationExecution 同义键。复用原 kept、recheck、recovering、removed、busy、权限、离线、失败和冲突键。以下六语按列落地。

|键|zh-CN|zh-TW|en-US|ja-JP|ko-KR|ms-MY|
|---|---|---|---|---|---|---|
|remove|清理|清理|Move to bin|ごみ箱に移動|휴지통으로 이동|Alih ke tong kitar semula|
|recycleHint|请先停止写入。移入回收区后仍占空间，永久保留，可还原。|請先停止寫入。移入回收區後仍佔空間，永久保留，可還原。|Stop writing first. Items keep using space and remain restorable indefinitely.|書き込みを止めてください。容量は減らず、期限なく復元できます。|쓰기를 중지하세요. 공간을 계속 차지하며 언제든 복원할 수 있습니다.|Hentikan penulisan dahulu. Ruang masih digunakan dan pemulihan tiada had masa.|
|recycling|正在回收|正在回收|Moving to bin|移動中|이동 중|Sedang mengalih|
|recycled|已回收|已回收|In bin|ごみ箱内|휴지통에 있음|Dalam tong kitar semula|
|restore|还原到原位置|還原到原位置|Restore to original location|元の場所に復元|원래 위치로 복원|Pulihkan ke lokasi asal|
|restoring|正在还原|正在還原|Restoring|復元中|복원 중|Sedang memulihkan|
|occupied|原路径或分支被占用，请解除后重试|原路徑或分支被佔用，請排除後重試|Free the original path or branch and retry|元のパスまたはブランチの使用を解除して再試行|원래 경로나 브랜치 사용을 해제하고 다시 시도하세요|Kosongkan laluan asal atau lepaskan cabang dan cuba lagi|
|cross_volume|无法跨卷移动|無法跨磁碟區移動|Cannot move across volumes|別ボリュームに移動不可|볼륨 간 이동 불가|Tidak boleh beralih antara volum|
|unsafe|安全检查未通过，操作已阻止|安全檢查未通過，操作已阻止|Safety check failed. Action blocked.|安全確認に失敗し操作を停止しました|안전 확인 실패로 작업이 차단됨|Semakan keselamatan gagal. Tindakan disekat.|
|head|核实分支头|核實分支頭|Check branch tip|ブランチ先端を確認|브랜치 끝 확인|Semak hujung cabang|
|diverged|分支未保留原提交，请修正后再核实|分支未保留原提交，請修正後再核實|Restore the missing commits on the branch and recheck|元のコミットをブランチに戻して再確認してください|기존 커밋을 브랜치에 복원하고 다시 확인하세요|Pulihkan komit asal pada cabang dan semak semula|
|protected|工作树仍受保护，可能长期无法删除关联资源|工作樹仍受保護，可能長期無法刪除關聯資源|Protected worktrees can block deletion indefinitely|保護中の作業ツリーにより削除できない状態が続くことがあります|보호된 작업 트리로 인해 삭제가 계속 차단될 수 있습니다|Pokok kerja terlindung boleh menyekat pemadaman tanpa had masa|

- 清理显示 recycleHint。occupied、cross_volume、unsafe、diverged、protected 按同名键展示。stale_preview 提示刷新。还原明确原位和分支。在途 remove 按 O.recheck_only=true 显示 recovering，旧 remove 标志缺失或 false 只显示结果核实，终态显示实际结果。未知状态、无权、离线、加载及失败未刷新时禁确认。切树、版本改变、迟到结果清旧确认。空列表不显示操作。
- 沿 §8 三档布局，限宽侧栏、Pad 抽屉、手机全屏，长文案换行，确认区独立纵滚，触控 ≥44×44，焦点可见，避开安全区和键盘。Figma 和验收截图暂缺。
- 沿 §9 先升级并隔离旧写者，含历史保护数据时禁止旧版接管。当前 supported() 为 false。基础工作树门槛及下列 R1–R11 通过后才按 Linux 内核、持久文件系统、Git 版本、用户/服务安装和真实布局逐项声明。运行时探测失败禁用，普通聊天不受影响。
- Git 2.50.1.windows.1 项目外临时仓库实测：move 成功后仍见 “M .gitignore”“?? extra”“!! hidden”。锁定时报 “cannot move a locked working tree”，含子模块时报 “working trees containing submodules cannot be moved or removed”。move 不提供所需的带锁无覆盖契约。
- 带锁直接改名后 list 仍指旧址。指定 repair 新址报 “gitdir incorrect”，保留 “locked held”，还报告旁树 “.git file broken: …/sibling”。禁通用 repair。Git 锁防普通移除、移动和过期清理，不能阻止提交或文件写入。Windows 子文件 OpenRead 时改名报“访问被拒绝”。
- 非 Linux 不宣告。后续 macOS 须实证句柄遍历、卷与文件 ID、排他改名、大小写和 Unicode 碰撞。Windows 须实证可信 Git、私有 ACL、卷和文件 ID、句柄禁止覆盖、共享冲突、ADS 和重解析点拒绝。两者另验持久化、恢复及对应安装，不能用上述 Git 实验代替。

## 第二部分　彻底删除（不属于首期）

### 7. 独立预览和确认

- 二期另协商可选 supports_agent_worktree_purge，默认 false 且依赖回收能力。仅 recycled → purging → removed，确定原状失败回 recycled。复用首期槽、权限和审计。清理或旧 DELETE 永不触发彻删。
- 列表增可选 file_count、logical_bytes，显示回收时最近核实值。递归计普通文件含隐藏和忽略，排除根 .git 指针及 Git 管理区。逻辑长度求和，不承诺释放量。受检 u64 转十进制字符串，零为 "0"，未知不冒充零，溢出禁确认。还原或移除清空占用摘要。
- GET W/purge-preview 禁缓存，200 `{version,branch,head_oid,file_count,logical_bytes,changes,truncated,purge_token?}`。POST W/purge 另交 C 加 `{head_oid,purge_token}`，沿用幂等及 O。版本或内容变化须重新预览。Runner purge_preview 用 Q+D+{binding,actor_id,version}，purge 用首期写帧另加 actor_id、确认前 version 和 purge_token。inspect.original 增 purge。
- 预览前后、许可时复验第 1 节复合权限。仅该请求主体可见完整相对文件名，含历史代管所必需的隐藏、忽略文件名。其他成员无法通过操作查询取得。清单、令牌不进普通视图、审计或应用日志。
- 显示主机、树、分支、完整 OID、确认版本、总文件数和字节。逐名列 changes 的 {path,kind}，含 staged、unstaged、untracked、ignored、empty_dir，含删除和模式变化，重命名列两端。无变化也要另按危险按钮确认。
- 比对 HEAD、完整索引和磁盘内容，不信 status、stat、assume-unchanged 或 skip-worktree。冲突索引、不可读、无法辨识路径或元数据、额外数据流均拒绝。按路径字节和类别排序，超 200 项或响应超 1 MiB 标 truncated，不签令牌，可还原后自行整理。
- purge_token 为 §2 规范 SHA-256 摘要，绑定两份证据。数据摘要含相对路径、类别、类型、身份、模式、长度、内容及需保留的元数据。管理摘要含主体、Owner、动作、版本、分支、确认 OID、索引字节、原登记、专属管理内容及锁凭据。不取读取产生的访问时间。
- 保留分支须覆盖冻结起点、已完成提交、已核实尖端及删除将移除唯一可达来源的提交。查专属 HEAD、reflog、私有 refs、ORIG_HEAD 等。仅靠它们可达、引用回退、未知管理内容或无法证明覆盖均拒绝。不造新引用，不承诺阻止用户在平台外删改引用或 Git 回收无引用对象。

### 8. 删除边界、许可和中断

- 确认同时显示 purgeHint、stopWriters、完整清单和统计，截断用 incomplete。锁内排除所有受管执行、已知写者、未证结束进程和相关 Git 操作，复验原安装、A 空缺、B 原根、专属登记、唯一分支和自有锁。不要求证明操作系统无其他句柄。
- **接受的风险**是最终检查后，外部进程通过已有文件或目录描述符、内存映射或同一身份继续写入的未提交内容可能永久丢失。不能用协作锁、扫描或私有权限承诺阻止。已知并发和可检测变化仍须拒绝。

|键|zh-CN|zh-TW|en-US|ja-JP|ko-KR|ms-MY|
|---|---|---|---|---|---|---|
|purge|彻底删除|永久刪除|Delete permanently|完全に削除|영구 삭제|Padam secara kekal|
|purging|正在彻底删除|正在永久刪除|Deleting permanently|完全に削除中|영구 삭제 중|Sedang memadam secara kekal|
|purgeHint|文件和暂存内容将永久丢失。保留分支和提交。无法撤销。|檔案和暫存內容將永久遺失。保留分支和提交。無法復原。|Files and staged changes will be lost. Branch and commits stay. Irreversible.|ファイルとステージ内容を削除します。ブランチとコミットは残ります。取消不可。|파일과 스테이징 내용이 삭제됩니다. 브랜치와 커밋은 유지됩니다. 취소할 수 없습니다.|Fail dan perubahan yang disediakan akan hilang. Cabang dan komit kekal. Tidak boleh dibuat asal.|
|usage|文件数 / 逻辑字节|檔案數 / 邏輯位元組|Files / logical bytes|ファイル数 / 論理バイト数|파일 수 / 논리 바이트|Bilangan fail / bait logik|
|ignored|已忽略|已忽略|Ignored|無視対象|무시됨|Diabaikan|
|empty_dir|空目录|空目錄|Empty directory|空のディレクトリ|빈 디렉터리|Direktori kosong|
|incomplete|清单不完整，禁止彻底删除|清單不完整，禁止永久刪除|Incomplete list. Permanent deletion blocked.|一覧が不完全なため削除不可|목록이 불완전하여 영구 삭제 불가|Senarai tidak lengkap. Pemadaman kekal disekat.|
|stopWriters|请停止编辑器、终端和 Git 操作。确认后写入的数据也可能永久丢失。|請停止編輯器、終端和 Git 操作。確認後寫入的資料也可能永久遺失。|Stop editors, terminals and Git. Writes after confirmation may also be lost forever.|エディター、端末、Git を停止してください。確認後の書き込みも永久に失われるおそれがあります。|편집기, 터미널, Git을 중지하세요. 확인 후 쓴 데이터도 영구 손실될 수 있습니다.|Hentikan editor, terminal dan Git. Data yang ditulis selepas pengesahan juga boleh hilang selama-lamanya.|

- 预览成功响应为 A 加预览体，彻删成功为 A 加实际 head_oid 和 branch_kept=true。先按首期许可核实确认 OID。日志先记不可预测、仅本操作使用的同回收根私有位置 D 和原身份，纳入路径保护、预留和恢复。沿 rename、relink 将 B 无覆盖改名到 D、同步双亲并改本树指针。D 不是可选还原路径。中断按落点核实，绝不复制后删。
- rescan 在 D 重扫工作区、索引、登记、保留引用及提交。用户数据摘要必须一致。管理摘要只按已记 B→D 逐项核对根路径、反向指针、锁和必然变化的目录元数据，不忽略整份管理区。新增、缺失、变化、不可读、写者或身份异常均禁止删除。
- 重扫通过、首次不可逆动作前再验尖端严格等于确认 OID，另发同操作新 challenge 取得最终许可。原通道只允许这两次有序许可，各自单次有效。撤权、断线、失租或崩溃不复用许可。erase 前中断或拒绝，能证安全时按同样日志规则回 B、恢复登记和锁，失败结算要求重新预览。否则保留现场及占用。
- unlock 只解匹配的自有锁。先落 erase 意图，只从可信源根对已验证的 D 执行一次 `git worktree remove --force -- D`。仅此处允许单 force，禁双 force、递归补删、clean、prune、删引用和自动提交。Git 及修改性后代须全程持可跨崩溃核实的执行占用。
- erase 后不自动续删。旧执行已结束，A/B/D、专属登记和分支占用均消失，保留分支及全部受保护提交可读且覆盖成立才记 removed。D 完整且证实未删才可安全退回 B。部分消失保持 purging + recovering，不宣称可还原。用户手工处理后原安装以原操作 inspect 再验以上成功条件，不另开操作、不按按钮清槽。
- 二期另验同大小改写、忽略项、令牌换人换版、两次许可间撤权、0/201 项、溢出、D 抢占、归一化误放、私有唯一提交、子进程存活及部分删除后手工闭环。Git 实测普通 remove 报 “contains modified or untracked files”，单 force 后 branch --list 仍见 “feature”。不以此替代二期安全验收。

## 首期交付清单一　文件归属

以下路径沿原设计缩写，P、R、S 分别为 crates/protocol/src、crates/runner/src、crates/server/src，T=R/agent/worktree，C=S/conversations，H=S/hosts/runner，U=src/features/conversations。花括号逐项展开，以下不含二期实现。
- **Runner 和协议包**：P/{lib,worktree}.rs，R/{runtime,session}.rs，R/agent/{mod,native_sessions}.rs，T/{mod,identity,git,journal,session,create,commit,diff,remove}.rs，新增 T/recycle.rs 负责移动和收尾。覆盖 Hello、严格帧、可信锚点、锁、提交证据和文件入口。
- **服务端包**：S/{main,migration,agents,conversations,cluster,error}.rs，S/migration/conversation_worktrees.rs，crates/server/migration.lock，S/hosts/mod.rs，H/{mod,enrollment,transport/mod,transport/control,transport/channel,updates/mod}.rs。负责三库、启动检查、能力、注册和删除拦截。
- 服务端会话部分为 C/{admission,worktrees,groups,room_agents,interactions,run,placement,questions,approval,actions,steers,imports}.rs，C/worktrees/{membership,worker}.rs，S/i18n/conversations-{zh-CN,zh-TW,en-US,ja-JP,ko-KR,ms-MY}.json。负责 O、路由、准入、冻结和结算。
- **Web 包**：U/{Conversation,ConversationWorktrees,ConversationMembers}.tsx，U/{worktrees,room-agents}.ts，src/shared/i18n/locales/conversations.json。覆盖当前及历史、确认、复核标志、成员冻结和六语。App 沿原 §9 独立归属。

## 首期交付清单二　测试与通过条件

替换 W-G6 及附注，增补 W-G1/2/7–11。以下均为实施时必验，按包分工，重型检查串行。
- **Runner 和协议包**：P/lib.rs、P/worktree/tests.rs 验 R10 旧 Hello、缺省省略、严格字段、指纹及拒绝二期帧。T/tests.rs、R/agent/tests.rs 做 R1–R6、R8、R9。运行 `cargo test -p ferry-protocol` 和 `cargo test -p ferry-runner`。
- R1 干净、暂存、未暂存、冲突索引、隐藏、忽略、空目录、缓存位隐藏变更往返比文件、模式、索引及登记。R2 私有 refs、仅 reflog 提交和分支不变。实测自建 locked 与 Git list、lock、unlock、普通 move/remove 和 prune 防护兼容。
- R3 两址占用、陈旧登记、旁树、同名锁、父或源替换、链接、子模块和跨挂载不覆盖、不改旁树。R4 各阶段意图后、实物改变后、凭据后断电，注入同步失败和盘满，按矩阵收尾，不重搬。
- R5 修改子进程存活、失租、双领取、迟到帧、断链不抢执行，只结算一次。R6 移动前、中、回收后快进可刷新或结算，分叉不丢证据。R8 重启、升级、低磁盘及文件和原生入口无清扫泄露。R9 无 Record、仅分支、真实树、人工移除和异常消失均按证据判定。
- **服务端包**：C/worktrees/tests.rs、C/{tests,placement_tests}.rs、S/agents/tests.rs 验 R5–R10。R7 竞速发送、审批、取消、冻结、撤权、撤销、重加，验证无互锁、分实例隔离、槽保留、群主条件、归档及单批删除拦截。验 O 三种布尔呈现、旧 DELETE 幂等和新旧节点隔离。
- R10 能力回归在 H/{timezone_tests,update_reason_tests,updates/auto_tests,transport/channel,transport/mod}.rs 和 S/holes/tests.rs。S/migration/{conversation_worktrees,lock_tests}.rs、S/repositories/analysis/database_tests.rs 验三库新建、重复、逐句中断、已登记旧约束拒绝。运行 `cargo test -p ferry-server`，另用独立空 PostgreSQL、MySQL 库分别跑 `cargo test -p ferry-server worktrees_wg1 -- --ignored`。
- **Web 包**：U/{worktrees.test.ts,ConversationMembers.test.tsx,room-agents.test.ts}、e2e/agents/test-conversation-worktrees.mjs。运行 `npm test -- src/features/conversations`、`npm run e2e -- test-conversation-worktrees`。R11 六语在 1440、900、320px 验当前和历史、离线、冲突、恢复、仅复核刷新、失败同键重发、旋转放大及键盘可达，逐档截图。集成沿原 §9 构建和回归门槛。
