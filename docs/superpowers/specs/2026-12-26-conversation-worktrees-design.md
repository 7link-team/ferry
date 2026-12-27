# 会话独立 Git 工作树 · 首发实施设计

**已按终审缩至可独立实施的范围，默认关闭。** 本文给出完整首发契约。所有新增帧、路由、迁移和测试都是待实施项，发布须通过 W-G1 至 W-G11。无终端、推送、监管服务或新增部署协调服务。S、C、R、P 分别为 `crates/server/src`、`S/conversations`、`crates/runner/src`、`crates/protocol/src`。

## 1. 范围与身份

隔离工作目录和索引，共享 Git 对象、引用和配置。保证覆盖平台调度、文件入口和受管 Git 操作，禁止跨入别的受管树。仓库、宿主执行身份及其可运行的程序在信任边界内。普通安装沿用 R/service.rs 的权限和状态目录，R/agent/mod.rs 的进程组、Job 与目录锁均不能防同身份进程。其他编辑器、独立主机命令和直接 Git 写入不受协作锁约束。自动移除另须满足 §6 的持续排他证明。

- R/runtime.rs 首装在现有状态目录独占生成随机小写 UUIDv4 `installation_id`，临时写入、同步、原子发布并同步父目录。升级复用，重装或状态丢失换号，不随镜像复制。它仅识别安装、检测重装，不能证明防篡改。重复实例或日志损坏停用相关能力。服务端以 workspace_id、host_id、runner_key_hash、installation_id 固定归属，另核验 `cluster::Owner.fence`。重连可换 fence，换注册或安装不可接管。
- 执行绑定 `binding={execution_user,execution_identity,canonical_directory,executable}` 全为字符串，复用 P/agent.rs::Binding。Runner 树外记录源根、目标根、实际 cwd、Git 公共目录的卷与文件身份、有效配置根、执行身份及可执行文件身份。用 R/agent/provision.rs 最终白名单环境复核登录与隔离配置，按树登记取 agent_id，隔离时沿用 `agent-configs/{agent_id}`。不得猜 HOME、创建缺失 cwd 或回退共享配置。
- 无树会话原协议、调度、普通目录锁、失败与恢复语义不变。新会话不锁 HOME，不给所有原生 ID 加锁。仅阻止访问受保护资源。

### 创建与展示

创建表单新增主机、源目录和工作树开关，默认关闭，创建后不可切换。只支持指定同一 Runner、同一仓库的 CLI 智能体，逐个核对可用性。API 智能体、原生会话导入、主机约束冲突、无 Agent 的群聊均不可启用。主机、目录、引用、智能体集合改变即清空预览重新探测；加载时禁提交，迟到结果丢弃。无 Git、裸仓库、无提交、目录不存在、离线及无能力分别显示原因。禁止安装脚本、联网拉取、推送、PR、自动合并、自动暂存、自动提交和接管外部树。

默认 HEAD，可选完整 refs/heads/…、refs/remotes/… 或本仓库完整提交 OID。引用 UTF-8 最多 255 字节，经 Git check-ref-format，拒绝选项、修订表达式、歧义短名；OID 按仓库算法严格 40 或 64 位小写十六进制，必须已存在且为 commit。创建重探测并冻结同一 OID，原目录脏内容不继承。源 cwd 为仓库子目录时保留相对路径，冻结提交中必须有对应目录。创建事务写会话、成员、每实例一棵树及操作、介绍轮次，失败全回滚。提交后立即进会话。

- 私聊分支 `worktree/c{conversation_id}-w{worktree_id}`，群聊 `worktree/c{conversation_id}-a{chat_agent_id}-w{worktree_id}`。目标固定为 `<runner_state>/worktrees/{workspace_id}/{worktree_id}`，实际执行目录再加 relative_dir。目标路径及分支不可由请求指定。

私聊 chat_agent_id 为 "0"，群聊为 ai_chat_agents.id。沿用表单、选择器及确认框，默认当前实例，历史单列。可见变化同事务递增 ai_conversations.version，经 C/runs.rs::revision 触发 changed 后重读。准备、失败、就绪、核实、孤儿及已移除分开展示，离线只表示连接情况。失败保留输入，版本冲突重取预览。空差异显示 0，超限显示已返回项数和截断提示，均禁提交。未知状态只读。

## 2. HTTP 与幂等

B=`/api/workspaces/{workspace}/conversations`，W=`B/{id}/worktrees/{wt}`。下文对象列出所有字段，? 表示可省略，禁止未知字段。资源 ID 为十进制字符串，版本和页码为正整数，标志为布尔值。request_id 是小写 UUIDv4。业务错误复用 S/error.rs 本地化 `{error}` 和 X-Error-Code 白名单，提取错误沿用框架。400 非法输入，401 未登录，403 无权，404 不可见或父子不匹配，409 忙、异参或版本冲突，503 主机离线。URL 不带路径、凭据和原生 ID。

O=`{operation_id,action,state,version,operation_version,error_code?,commit_oid?,head_oid?,branch_kept?}`。version 是当前树版本，operation_version 是操作版本，状态和动作见 §5。写入先鉴权，在事务中按空间、actor_id、request_id 查 batch_index=0，比较业务指纹。同参 200 返回原会话 ID 或原操作的当前 O，异参 409。新请求才验版本和空闲，唯一键竞态回读同一结果。指纹为规范 JSON（UTF-8、对象键按字节序递归排序、无空白、数组保序、补齐默认值）的小写 SHA-256，覆盖主体、方法、目标和业务体含确认与版本，排除 request_id。超时按同键查询或重送，不自动换键。

|接口|请求 → 成功响应|
|---|---|
|POST B/worktrees/probe|`{host_id,agent_ids,cwd,start_ref?}` → 200 `{supported:false,reason}` 或 `{supported:true,relative_dir,head_oid,refs,probe_token}`。cwd 绝对路径 1–4096 UTF-8 字节，无 NUL。1–8 个不同 Agent。refs 为至多 200 个 `{name,oid}`，可手输完整引用。|
|POST B/worktrees|`{request_id,kind,title,host_id,cwd,agent_id?,agent_ids?,member_ids?,approval_mode?,agent_modes?,worktree:{probe_token,start_ref,start_oid}}` → 201 `{id}`。private 仅 agent_id，group 用非空 agent_ids 及可选 member_ids、agent_modes。禁止 permission、native_session_id。|
|GET B/{id}/worktrees?page=&page_size=|200 `{items,total,page,page_size}`，默认 1、20，页长上限 100，id 降序。项 `{id,chat_agent_id,current,host_id,branch,state,version,operation?,error_code?,head_oid?,branch_kept?}`，operation 为最近 O。head_oid 取最后核实值，ready 的 HEAD 变化经 diff 核实后更新树版本及摘要，确认前重读。|
|GET W/diff|200 `{head_oid,index_token,files,truncated}`。项 `{path,kind,binary,patch?}`，kind 为 cumulative、staged、unstaged、untracked。|
|POST W/retry|`{request_id,version}` → 202 O。只重试确定失败的建树，原冻结输入不变，另建 create 操作。|
|POST W/commit|`{request_id,version,head_oid,index_token,message}` → 202 O。|
|DELETE W|`{request_id,version,confirm:true,recheck_only?}` → 202 O。默认 false；true 仅复核用户自行处理的结果，仍记 remove，绝不执行删除。|
|GET W/operations/{op}|200 O，复核空间、会话、树、操作的从属关系。|

复用 S/conversations.rs::Create、create_conversation 校验。title 去首尾空白，空取首个 Agent 名，≤256 字节且无 NUL。群成员 ≤100，Agent 与探测集合一致。approval_mode 和按 Agent ID 映射的 agent_modes 用 approval::validate_mode（request、assisted、yolo），未指定逐层继承，默认 request，显式设置按原规则验权。普通 POST B 不接收树参数。probe_token 按上述摘要法绑定空间、用户、主机及注册、安装、仓库身份、源 cwd、相对目录、Agent 与授权版本、引用及解析 OID。它不授权。事务外重探测，事务内复核配置，变化 409。start_oid 必须等于探测 head_oid。Runner 以冻结 OID 建树，禁止跟随新引用。

## 3. 准入、调度与成员

S/variables.rs::transaction 先锁工作空间，再按 ID 升序锁会话、成员、工作树、操作、轮次。所有入口共用 C/admission.rs 同一个事务内判断。先从认证上下文取 Scope，重读本工作空间资源、成员和授权，不接受客户端工作空间字段。跨空间共享消息按原访问规则验证来源并在目标空间检查，不能获得新管理能力。入队、领取、发送执行命令前、结果写入均复核。事务外做网络和进程操作，回来后以快照和版本条件写入。撤权停止新副作用和内容交付，系统仍须核实、终止和封存既有进程，不能因撤权丢弃占用。

“空闲”指目标没有 queued/running/stopping/waiting/held、未决审批（含结束后）、未答或 paused 提问、未完成继续动作、pending 卡片及 pending/sending steer。检查原始 decisions、questions::awaiting_worker_answer、actions 和 steers，解析失败关闭准入。不能仅用 active、has_active 或可见 inbox。私聊及会话级变更查全会话，群聊执行按成员实例检查，归属不明按全会话阻塞。

|意图|事务内必要条件及互斥|
|---|---|
|读|沿用 find、conversations.read 与成员可见性。历史、已读、个人收藏、草稿不启动执行。未知状态只读。|
|工作树探测、创建|conversations.create、ai-agents.read/use、available（含 usable 和 enabled）、hosts.update 和 hosts.files，逐个验证实际 Runner 主机、固定模型约束和原 Agent 权限。成员增补沿用对应成员写权限并复核上述主机、Agent 权限。拒绝 ReadOnly 请求提升。|
|工作树管理|读摘要按读规则。差异、重试建树、提交、清理限私聊所有者或本群实例赞助人，均需读、hosts.update 和 hosts.files。重试和提交另需 conversations.run、usable；清理需 conversations.update，离组历史允许仍有会话访问权的房主清理。提交要求原授权、当前定义、有效配置全为 OnRequest。变更需目标空闲（仅准备重试可保留队列）、无其他树操作。差异只读 ready 且无写者。|
|派发|保留发送者原权限，赞助人另验主机和 Agent 权限，失权仅暂停对应实例。当前树 ready、成员与会话 active、无树操作或移除意图才可执行。|
|取消与删除|取消按原调用权限，不依赖树就绪、Agent 可用或主机在线。归档保留树。删会话、单删及批删主机均查当前和历史树，存在非 removed、未决操作或未知执行即拒绝。|

- room_agents::add/remove 要求群参与者及 conversations.run，移除仅限赞助人或群主。interactions::members 要求群主及 conversations.update，沿用成员版本检查和赞助范围。群新增 Agent 必须 workspace 可见。成员原入口未传 request_id 时，由服务端在成员事务内为本次新增批次分配 UUID，重复加入已存在实例不得建第二棵树。
- 单条 POST B/{id}/turns/{turn}/cancellations 限 conversations.run 和轮次所有者或原委派调用轮次所有者；全部 POST B/{id}/cancellations 另需 conversations.update 且为会话所有者。apply_cancellation 对运行中只置 stopping，通知和核实必须在提交后。私聊显式恢复要求所有者、conversations.update/run 和原版本。

操作查询与列表同读权限，仅返回摘要。提交的原授权按会话或成员 revision_id 查 S/agents.rs 经 definitions::record 保存的同空间同 Agent 定义，当前定义查 ai_agents，有效配置查会话或成员快照，三者缺一拒绝。通用 view、成员、错误、活动、追踪与 SSE 不输出真实目录、注册、安装、原生 ID、补丁、说明或凭据。activity_in 仅记空间、会话、对象、操作者、动作、操作 ID、结果码、时间、数量和确认类别。

### 调用点清单

下表为必须接入或经过上述检查的路径，复用下游事务时不重复开事务。无执行副作用的读接口不扩权。

|位置|检查点|
|---|---|
|S/conversations.rs|create/create_group_for/create_private_for → create_conversation、prepare_execution，私聊 send 的幂等命中后插入前，update 含恢复和归档、remove、cancel_all/cancel/apply_cancellation、resolve_decision/decide。|
|C/groups、introductions、room_agents、interactions|prepare/insert、send_message/post_to_agent、queue_turn、execution/finish、delete，created/added → enqueue、retry，add/remove/update、members、edit/retract。移除前处理该实例排队、在途和旧介绍，禁止把旧任务交给重加成员。|
|C/questions、approval、actions、steers|answer 写响应及后续 send/send_message 两处，approval::update，卡片 propose/decide/finish 及其创建会话，steers::create/take/delivered/release/enqueue/settle。回执只结束原动作。|
|C/relay、threads、reminders、shared、external|relay、summarize、continue_worker_question、reassign、switch、resume（批量 held 逐目标检查），threads::record_in/sweep 回传，reminders::deliver、shared::send、external::event 进入目标会话时检查。仅写人类消息的路径不得新增派发。|
|C/run、placement、imports|housekeeping/scheduler、claim、execute 实际开通道前、platform_call_with_slots/approved_platform_call、append/heartbeat/finish、wait_for_host、cancel_queued_for。control.rs 重连调用 resume_waiting 改按空间逐项验证，禁止全库裸更新。place/current 在 allocate/store 前分流，rebind（host-releases）、imports::list/prepare/history 同查，普通原生导入不可占用受保护目录或已受保护的原生 ID。|
|S/hosts 与新模块|update_host、登记替换、host_is_free（delete_host、bulk_delete_hosts）、通道本地和远程打开。工作树 HTTP、后台领取、重连、恢复及分页同表检查。|

**原生记录隔离。** C/imports.rs::source 保留固定主机、自有登录等原限制。R/session.rs 的 NativeSessions 在生成可返回列表前按受管目录登记、历史路径和已知记录身份过滤，再限条数；NativeTranscript 按 ID 先查归属和占用，未通过不得读正文。R/agent/native_sessions.rs 仅以定位元数据判定，禁止通过别名、共享配置根或另一安装绕开；不能区分受保护记录时不交付该记录。建树先登记保护范围，从 candidate_session 取得 native_session_id 后补记关联，清理后保留历史保护。S 的 list 在返回 ID、标题、cwd 前再过滤，prepare 预读前检查，history 在创建事务内重验原主机、记录、目录和占用，变化丢弃预读并回滚。覆盖受管树内、活跃终端及待导入记录，后两类仅在未来存在该类保护时适用。旧 Runner 无法过滤共享根时不得让该根进入受管范围。

### 队列与成员转换

|条件|事务与后果|
|---|---|
|准备中|按原 client_id 幂等入 queued。私聊仅在全部在途都是被准备阻塞的 queued 时放宽忙检查。介绍同样等待。建树失败保留队列，拒收新任务，可取消或重试。|
|就绪|同实例按 turn.id 先后串行，不同实例可并行。scheduler 在 LIMIT 前排除非当前、未就绪、有操作、失效成员、有前序未完和非 active 项。在线等动态检查按 ID 续扫补满，过期 running/stopping 另扫，claim 锁内重验。resume_waiting 逐空间逐项校验。|
|绑定|placement::place/current 在 allocate/store 前分流，ready 同事务写真实 cwd、config、Binding 和 pinned_directory，sharing_directory 按实际目录判断。只要存在树历史，禁止普通分配、rebind、释放绑定或退到源目录。|
|轮次失败或中断|私聊 interrupted 或群实例 interrupted 禁领剩余队列。原 cancellations 接口逐条或全部取消未发项，保留 cancelled 轮次与消息，不重放。清空后且原执行已证结束才允许显式恢复，私聊 update 按原权限清空原生 ID 转 active；群实例经显式移除重加恢复。未证结束仍占用。|
|移除第一事务|room_agents::remove 和 interactions::members 各保留原权限，按 (conversation_id,agent_id,added_by) 定位。锁内将目标树 source_json.removing 置 true，持久化原 turn ID、停止意图，禁止派发、换树或重加，取消未发队列和旧介绍。批量编辑先验证全部差量，用目标实例停止流程替代对这些在途项的 has_active 拒绝，其他冲突仍拦截。|
|提交后等待|释放工作空间锁后通知停止，等待 leased/finish 回执及树操作收尾。崩溃后按意图核实，重复请求复用意图。禁止在事务内等待网络或回执。|
|第二事务|重验权限、原成员、树、原轮次与停止结果，全部无在途才原子应用成员差量，置 removed 成员、树 current_slot=NULL，清除移除意图。未满足保持冻结，不把旧任务交给新树。请求中断后后台继续核实停止结果；成员差量未提交时由原入口重送并重新验权，不猜测编辑内容。|
|重新加入|两入口复用成员行，清空原生上下文，重新核对源、冻结 OID 和新赞助人权限，新建树、分支与 create 操作。历史可查。removed 保留当前槽至移除成员，清理当前树后私聊不再接收任务，群实例须先移除再加。|

## 4. Runner 线协议

P/lib.rs 保持 VERSION=1。Hello 新增 `supports_agent_worktree:bool`（缺省 false，区别于 supports_agent_tree）和可缺 installation_id。R/runtime → S/hosts/runner/mod.rs::Live → transport/control.rs → cluster::RunnerInfo 原样传递。路由、transport/channel.rs::session 本地和远程、cluster_open、OpenSession、Runner 首帧逐层校验 ready、注册、安装、树能力和 supports_resource_policy，执行另验原 Agent 能力。连接 fence 只由服务端核验：它属于集群内的连接归属，Runner 只服务于自己已认证的当前控制连接，没有可独立比对的依据，断开即撤销该连接的全部会话。资源策略、时区沿用原通道。缺能力或安装不发送新字段，不降级。

新增 SessionKind 线值 `agent_worktree`。沿用 Session 的 type 和 snake_case，每连接一次请求及对应答复，格式或传输失败沿用 Failed。下表的 + 表示合并同级字段，不传缩写键。类型沿用 §2，runtime 用 P/agent.rs::Runtime。路径、摘要、OID、枚举为字符串。新增对象严格拒绝未知字段。

- Q=`{type:"agent_worktree",request_id,workspace_id,installation_id,host_id,operation}`。request_id 为单次传输 UUIDv4。
- D=`{conversation_id,chat_agent_id,agent_id,runtime,tree,start_oid}`，tree=`{worktree_id,repo_identity,branch,relative_dir}`。
- M=`{operation_id,generation}`，generation 为领取所得版本。F=`{fingerprint}`，按 §2 摘要法计算实际执行载荷，排除关联请求号、代次及指纹自身。重发保持原载荷，区别于数据库 HTTP 指纹。Agent 指纹仅计算内层 request，排除 execution.fingerprint 和 execution.generation。
- 正常答复 A=`{type:"agent_worktree_result",request_id,installation_id,operation,status:"ok"}`，有 M 的请求还回显 M。失败改 status 为 busy、failed、missing、mismatch 或 unknown，加 `{error_code}`，不夹带内容。仅确定未执行或确定失败可结束操作，传输失败、缺记录不等于未执行。

|operation|请求字段|成功答复字段|
|---|---|---|
|probe|Q + `{source_cwd,runtimes,start_ref}`，runtimes 按 agent_ids 对齐。只核对仓库、引用和可执行文件；各 Agent 的隔离配置与登录在 create 时按 agent_id 核验，失败即建树失败|A + `{repo_identity,relative_dir,head_oid,refs}`|
|create|Q + D + M + F + `{source_cwd,start_ref}`|A + `{binding,head_oid}`|
|diff|Q + D + `{binding}`|A + §2 差异响应|
|commit|Q + D + M + F + `{binding,expected_head,index_token,message}`|A + `{commit_oid}`|
|remove|Q + D + M + F + `{binding?,recheck_only,expected_head?}`，未建成才可缺绑定；仅未建分支或只核实时可缺 expected_head|A + `{head_oid?,branch_kept}`，证明从未建分支时 false 且无 OID|
|inspect|Q + D + M + `{original,seal_if_absent}`，original 为 create、commit、remove 或 turn，后者 operation_id=turn.id|A + `{original,phase,outcome,result?}`。phase 为下节阶段名；outcome 为 not_started、running、ended、unknown。ended 必带 result，Git 见下文，轮次为 `{finished:true}`，只证明已结束。|

probe 的 head_oid 表示 start_ref 解析出的提交，根目录 relative_dir 为空串。inspect 的 result 在 Git 成功时只含对应行 A 之外的字段，失败只含 error_code。对于前述树操作，error_code 使用 §8 的受控原因。仅封存核实可返回 not_started；失败时不返回绑定、路径或文件内容。

受管轮次仍走 SessionKind::Agent。仅已协商树请求在严格 `agent::Request` 增加可省略 `execution={operation_id,generation,fingerprint,installation_id,workspace_id,conversation_id,chat_agent_id,agent_id,host_id,tree}`，operation_id=turn.id，其余字段沿用原 request 含 binding、runtime、cwd。`{type:"agent_start",request}` 或支持重连时 `{type:"agent_start_recoverable",execution,request}`。外层 execution 仍是原重连随机字符串，与内部持久 ID 分开。`{type:"agent_attach",execution,after}`、`{type:"agent_attached",input_ack}` 及事件序号不变。Runner 以树登记校验绑定、目录与附着关联，拒绝旧通道。普通请求完全省略扩展。

只在必须临执行重验权限的受保护写命令（create、commit、执行删除的 remove）接受前，Runner 同连接反向发 `{type:"execution_check",operation_id,generation,installation_id,challenge,fingerprint}`，Server 回 `{type:"execution_permit",operation_id,generation,installation_id,challenge,allow}`。随机单次 UUIDv4 challenge 绑定本连接 fence、目标与指纹，事务内复核权限、持租和意图，拒绝或断链不得凭旧许可执行。普通轮次、查询、只核实、停止均无此交换。

## 5. 占用与逐步恢复

### 租约与封存

probe、diff、inspect 不写操作行，受管 turn 只用原轮次行。树版本用于用户 CAS，状态、移除意图或活动操作切换时递增。操作版本与轮次版本分别在对应行上使用。复用 S/db.rs::now_expr 数据库毫秒，30 秒租期、10 秒续租。首次及过期领取以原状态、版本和空或过期租约 CAS，写随机 lease_owner、version+1。**领取所得 version 就是执行代次**，持租期间保持不变。续租仅更新 lease_until 和审计，轮次用 expires_at。回写匹配 ID、owner、代次、合法状态和未过期，须命中一行。外部控制变更条件递增版本、作废旧持租，工作者停发并重读。终态清租约。C/run.rs::append、heartbeat 现有自增只在受管分支拆开处理，事件更新按原事务串行，续租不推进代次，界面变化用会话版本通知。

|操作状态|转换与占用|
|---|---|
|pending|事务新建，active_slot=1。同树排斥。可领取，未派发可确定失败。提交说明只在请求持有者内存中，丢失且确定未发即失败，要求重新预览确认。|
|issued|发送前先提交意图；受管轮次以 claim 写 running 作为发送意图。回包确定则落终态，断链、失租或疑似副作用转 recovering。|
|recovering|仍占槽。新持有者只向原安装 inspect，不重启。确认结局才转终态，不可达或证据不足保持核实。|
|succeeded / failed|同事务记录结果、更新树、清 active_slot。旧操作按原 ID 可查。确定失败不隐式重试。|

Runner 树外按安装、原动作类别（Git 或 turn）、持久 ID 记录最高代次、指纹、资源预约、阶段和结果。每步先同步意图，完成后同步证据，重启先恢复预约再接请求。低代次、异参、封存后的迟到启动拒绝，同代同参仅回原进度或结果。高代次先撤旧通道，锁内核实原执行。接管必须 inspect 且 seal_if_absent=true；在连续完整登记证明未启动、无进程和副作用时，原子写入拒绝后续启动的持久标记后才可答 not_started。false 仅观察，未见请求答 unknown。不可凭日志缺失、失租或未收到许可回包释放。不同 ID 仍按资源互斥。

|轮次 phase / outcome|处理|
|---|---|
|reserved / not_started|已封死原请求，结束为未执行的中断，禁止自动重放。|
|started / running|只允许原重连键经 AgentAttach 从已收序号恢复。键或队列丢失只能等待原执行结束或经原通道停止，不能重新 start。|
|finished / ended|核实执行结束才释放预约，完整事件按原 finish 收尾，缺最终结果按中断处理，不伪造成功。|
|unknown / unknown|保留 running 或 stopping 占用，独立核实。超过 30 秒租期、75 秒 RECONNECT_GRACE、Runner 重启、PID 消失均不证明结束。未证结束禁止下一轮、提交和清理。|

### 树状态和 Git 阶段

树仅用 pending、ready、failed、orphaned、removed。界面叠加活动操作。下表第一列也是 Git inspect 的 phase，未开始、无法定位阶段另用 reserved、unknown。仅允许原执行在证据连续且授权有效时继续未开始的步骤。接管只补记可证结果，旧实例仍运行时等待，确定停下且未完成时保留现场。

|phase|正常动作与中断恢复|
|---|---|
|reserve|会话事务提交前无主机变更。pending 先登记预期源、分支、OID、目标与操作。既存目标或同名分支冲突失败，即使 OID 相同也不认领。|
|branch|以全零旧 OID 条件新建 refs/heads 下指定分支，记录创建凭据。断电核对本操作凭据和引用，不能仅凭同名认领。|
|register|在不存在的目标上 git worktree add --no-checkout，记录根身份与双向登记。两边均匹配才接受；部分登记保留，不自动重建。|
|checkout|仅对本次新建空树检出冻结提交。逐项验证索引、文件、分支、相对目录、执行身份和 Binding 后 pending → ready。完整证据补写 ready，部分检出禁止覆盖。确定失败 → failed，显式 retry 才回 pending，仅续做已证归属且未开始步骤。|
|object|ready 提交，在 Git 索引锁下重算预览，冻结 tree、父 OID、作者、提交者、时间和说明，构造唯一字节，先持久化预期 OID 再写对象。中断核对对象，不猜测说明、不生成第二提交。|
|ref|再验 HEAD、分支和索引，update-ref 对指定分支按旧 OID 条件更新，不改工作区和索引。凭据及引用证实成功则补结果。仍为旧值不足以证明从未更新，只有证明未执行且原授权有效才可完成原 CAS，确定未做且已封存则失败，其他情况继续核实。树保持 ready。|
|remove|ready/failed 记录登记、根身份、保留分支与最终 OID，按 §6 检查。目录和登记均消失且保留引用与证据一致才 → removed。仍完整则失败回原态，重新确认。部分消失保持核实，绝不补删。证明从未产生资源且封死旧建树也可记 removed。|
|mismatch|任一未移除树确定安装、注册、源、分支、执行身份或目录被替换 → orphaned，仅历史和归档，禁止删除会话、重建、跨机修复。离线或一次检查缺失不算替换。未知操作继续占用。|

## 6. Git 文件边界

按身份非阻塞顺序锁受管根 → 实际 cwd → Git common directory，同级排序，失败逆序释放并报 busy。锁在树外，根登记前以父身份和叶名预留，登记后关联同一锁。仓库锁只覆盖登记、引用更新和移除临界区。复用 directory_lock 互斥语义，普通 Agent 原锁不变。树内同名锁文件当用户文件。旧 Agent 与普通文件接口不得穿入受管根。

1. 全流程只接受本地文件系统。逐级相对受信目录句柄无跟随打开，锁定卷、文件 ID、父子关系和大小写，拒绝越界、别名碰撞、符号链接、硬链接文件、挂载穿越、特殊文件及替换。Windows 额外拒绝 UNC、设备路径、盘符相对路径、ADS、保留名、末尾点或空格、所有 reparse point（含 junction）。Git common directory 的卷和文件身份、安装实例与本机持久仓库随机标识生成 64 位十六进制 repo_identity，单独校验源根和工作树登记。源丢失不自动重新登记。
2. 使用可信绝对路径 Git 和 argv，隔离环境与配置，清除继承的 Git 覆盖项，禁交互、钩子、凭据助手、外部 diff、textconv、过滤驱动、fsmonitor、自动维护、子模块、替换对象、懒加载和网络。解析本地配置及 include 链前先做安全白名单检查，拒绝不能约束的配置、外置对象库、危险属性和 checkout 转换。禁止复用流水线 Shell。Git 不得从用户输入获得可执行参数。
3. checkout 前递归检查目标 tree 每条路径和模式，拒绝元数据别名、链接、gitlink、平台非法名及路径冲突。操作前后复核登记、HEAD 和目录身份。只允许写入受管目标和必要的 Git 登记、对象、索引及授权引用。
4. 差异按冻结 OID 到 HEAD、HEAD 到索引、索引到工作区及未跟踪清单分组。忽略文件不出现在差异，未跟踪及二进制只显示摘要。最多 200 项且序列化内容 ≤1 MiB，超限 truncated=true，禁止提交。index_token 绑定树、分支、HEAD、完整索引内容摘要和 write-tree OID。提交预览列出全部暂存路径及 HEAD，说明 trim 后 1–500 个 Unicode 标量、无 NUL。空暂存、未合并项、缺主机 Git 身份、过期版本、分支或索引变化均拒绝。
5. 自动移除须明确确认并显示保留分支及最终 OID。以列表版本对应的 head_oid 为确认值，写入 intent_json 并随 remove 帧传 expected_head，实际值变化则拒绝并刷新确认。排他保护内对照分支提交、索引和磁盘完整枚举（含隐藏、忽略、空目录及所有 Git 状态位），逐文件比路径、类型、内容、模式及不可恢复元数据。拒绝暂存、未暂存、冲突、未跟踪、任何忽略附加物、嵌套仓库、子模块、额外数据流、不可读或不可证明安全的内容。不得信任 stat 缓存、assume-unchanged、skip-worktree 或干净 status。仅豁免验证属于该登记的 Git 管理指针。保护持续至普通 git worktree remove 完成。永不使用 force、git clean、递归补删、prune、重置或删除分支，已合并也保留。无法安全移除则保留原状，用户自行保存和处理后重新确认。
6. 自动移除另查专属管理目录。进行中的 Git 操作、私有 refs、仅由该树 HEAD、专属引用或其 reflog 保有且未被保留引用覆盖的提交，任何一项存在即拒绝。不得删原有引用、代用户提交或制造保留分支。必须证明从检查开始到移除完成持续排除并发写入、已有写句柄、父目录替换和未知写者。协作锁、二次检查和干净 status 均不足。普通安装缺此能力时只拒绝自动移除，保留目录和分支。
7. 拒绝后显示 unsafe 和“自行处理后重新核实”。用户自行保存、更正后可重新确认普通清理；自行从 Git 正常移除后，用新键 DELETE W、recheck_only=true，在原安装核对连续登记、无在途写者、原目录和 Git 登记均不存在、原保留分支仍覆盖记录的提交，才补记 removed。仍存在或无法证明则保留记录并说明原因。只核实不会调用 remove，不以路径消失冒充成功。部分移除且原操作未决时用原操作 inspect 复核，不开第二操作。

## 7. 唯一迁移 conversation_worktrees

S/migration.rs 当前末项 login_records 后独立注册。以下 SQL 同时是字段约束表和 SQLite、PostgreSQL 最终 DDL。MySQL 最终 DDL 由同一块逐字替换所有 TEXT 为 LONGTEXT、INTEGER 为 INT，两处建表结尾 `);` 改为 `) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_bin;`，其余含索引完全相同。仅显式 NULL 可空，无 DEFAULT 必填。next_id 分配 ID，UTC 毫秒，xx_by=0 表示系统。应用层三库均验证 CHECK、枚举、字节上限和空间关联，标识为规范 ASCII 无尾空格，不依赖条件索引、外键级联或 MySQL 强制 CHECK。

树行保存来源和实例历史，操作行保存单次变更的幂等与恢复证据。current_slot=1 表示当前，转历史置 NULL，三库唯一键允许多个 NULL。sponsor_id 为私聊所有者或 added_by。source_json 为源 cwd、相对路径、起始引用与 OID、注册摘要、runtime，另含可变的 removing（默认 false）和停止目标 turn ID 列表（默认空），binding_json 在建成前可空，建成后保存 {binding,head_oid}，head_oid 为最近核实值。branch 由唯一树 ID 派生。操作 actor_id 是发起人，首次创建一批树使用同一个请求键，batch_index 从 0 按 chat_agent_id 升序分配，0 为整批幂等入口，后续单树请求固定 0。intent_json 只存预期 HEAD、索引令牌、recheck_only 或创建参数摘要，不保存提交说明。result_json 只存最终 OID、分支保留结果和计数。所有内部 JSON 对象各限 32 KiB。

```sql
CREATE TABLE ai_chat_worktrees (
 id BIGINT NOT NULL PRIMARY KEY,
 workspace_id BIGINT NOT NULL,
 conversation_id BIGINT NOT NULL,
 chat_agent_id BIGINT NOT NULL,
 agent_id BIGINT NOT NULL,
 sponsor_id BIGINT NOT NULL,
 current_slot SMALLINT NULL,
 host_id BIGINT NOT NULL,
 installation_id VARCHAR(36) NOT NULL,
 repo_identity VARCHAR(64) NOT NULL,
 branch VARCHAR(96) NOT NULL,
 source_json TEXT NOT NULL,
 binding_json TEXT NULL,
 state VARCHAR(24) NOT NULL,
 version BIGINT NOT NULL DEFAULT 1,
 created_at BIGINT NOT NULL,
 created_by BIGINT NOT NULL DEFAULT 0,
 updated_at BIGINT NOT NULL,
 updated_by BIGINT NOT NULL DEFAULT 0,
 CHECK (version > 0),
 CHECK (id>0 AND workspace_id>0 AND conversation_id>0 AND chat_agent_id>=0
        AND agent_id>0 AND sponsor_id>0 AND host_id>0),
 CHECK (current_slot IS NULL OR current_slot=1),
 CHECK (state IN ('pending','ready','failed','orphaned','removed')),
 CHECK (state<>'ready' OR binding_json IS NOT NULL)
);
CREATE UNIQUE INDEX ux_w_current ON ai_chat_worktrees(workspace_id,conversation_id,chat_agent_id,current_slot);
CREATE UNIQUE INDEX ux_w_branch ON ai_chat_worktrees(host_id,repo_identity,branch);
CREATE INDEX ix_w_host ON ai_chat_worktrees(workspace_id,host_id,state);

CREATE TABLE conversation_worktree_operations (
 operation_id BIGINT NOT NULL PRIMARY KEY,
 workspace_id BIGINT NOT NULL,
 conversation_id BIGINT NOT NULL,
 actor_id BIGINT NOT NULL,
 request_id VARCHAR(36) NOT NULL,
 fingerprint VARCHAR(64) NOT NULL,
 active_slot SMALLINT NULL,
 state VARCHAR(24) NOT NULL,
 error_code VARCHAR(64) NULL,
 version BIGINT NOT NULL DEFAULT 1,
 lease_owner VARCHAR(36) NULL,
 lease_until BIGINT NOT NULL DEFAULT 0,
 worktree_id BIGINT NOT NULL,
 batch_index INTEGER NOT NULL DEFAULT 0,
 action VARCHAR(8) NOT NULL,
 intent_json TEXT NOT NULL,
 result_json TEXT NULL,
 created_at BIGINT NOT NULL,
 created_by BIGINT NOT NULL DEFAULT 0,
 updated_at BIGINT NOT NULL,
 updated_by BIGINT NOT NULL DEFAULT 0,
 CHECK (version > 0),
 CHECK (operation_id > 0 AND workspace_id > 0 AND conversation_id > 0 AND actor_id > 0),
 CHECK (active_slot IS NULL OR active_slot=1),
 CHECK ((lease_owner IS NULL AND lease_until=0) OR
        (lease_owner IS NOT NULL AND lease_until>0)),
 CHECK (worktree_id>0 AND batch_index>=0),
 CHECK (action IN ('create','commit','remove')),
 CHECK ((state IN ('pending','issued','recovering') AND active_slot IS NOT NULL)
     OR (state IN ('succeeded','failed') AND active_slot IS NULL))
);
CREATE UNIQUE INDEX ux_wo_request ON conversation_worktree_operations(workspace_id,actor_id,request_id,batch_index);
CREATE UNIQUE INDEX ux_wo_live ON conversation_worktree_operations(worktree_id,active_slot);
CREATE INDEX ix_wo_claim ON conversation_worktree_operations(state,lease_until,operation_id);
```

索引按声明顺序支持唯一当前树与历史、分支唯一、主机删除检查、批次幂等、同树唯一在途及租约领取。完成后保留至会话合法删除，同事务先删操作再删树，保留原活动审计。

复用 create_table、long_text、execute_schema。后者只检查名称，须另逐表核对列类型、空值、默认值、主键、约束和索引列序及唯一性。缺项续建，同名异构停止，不改历史行，拒绝自动 down。独立复核后按 migration_lock 流程追加锁。

## 8. 六语与布局

按 src/shared/i18n/locale.ts 的语言集合，前缀 conversationExecution.，服务端、Web/H5、桌面壳和 Flutter 同义。主机、目录、确认、取消、重试、登录、加载、权限、冲突、离线、只读和通用失败复用原键。协议码不直显，路径、OID、CLI 与计数单独转义。

|键|zh-CN|zh-TW|en-US|ja-JP|ko-KR|ms-MY|
|---|---|---|---|---|---|---|
|tree|独立工作树|獨立工作樹|Isolated worktree|独立した作業ツリー|독립 작업 트리|Pokok kerja berasingan|
|ref|起始引用|起始參照|Starting ref|開始参照|시작 참조|Rujukan awal|
|notRepo|不是 Git 仓库|不是 Git 儲存庫|Not a Git repository|Git リポジトリではありません|Git 저장소가 아닙니다|Bukan repositori Git|
|bare|不支持裸仓库|不支援裸儲存庫|Bare repositories are unsupported|ベアリポジトリは非対応です|베어 저장소는 지원되지 않습니다|Repositori tanpa direktori kerja tidak disokong|
|empty|仓库没有提交|儲存庫沒有提交|No commits in this repository|コミットがありません|커밋이 없습니다|Tiada komit dalam repositori ini|
|missing|目录不存在|目錄不存在|Directory not found|ディレクトリがありません|디렉터리가 없습니다|Direktori tidak ditemui|
|prepare|正在准备工作树|正在準備工作樹|Preparing worktree|作業ツリーを準備中|작업 트리 준비 중|Menyediakan pokok kerja|
|orphan|工作树归属无法核实，只能归档|無法確認工作樹歸屬，只能封存|Worktree ownership unverified. Archive only.|作業ツリーの所有元を確認できません。アーカイブのみ可能です|작업 트리 소유권을 확인할 수 없어 보관만 가능합니다|Pemilikan pokok kerja tidak dapat disahkan. Hanya arkib dibenarkan.|
|diff|查看差异|查看差異|View changes|差分を表示|변경 사항 보기|Lihat perubahan|
|cumulative|累计修改|累計變更|Cumulative changes|累積変更|누적 변경 사항|Perubahan terkumpul|
|staged|已暂存|已暫存|Staged|ステージ済み|스테이징됨|Disediakan untuk komit|
|unstaged|未暂存|未暫存|Unstaged|未ステージ|스테이징되지 않음|Belum disediakan|
|untracked|未跟踪|未追蹤|Untracked|未追跡|추적되지 않음|Tidak dijejaki|
|truncated|清单不完整，无法提交|清單不完整，無法提交|Incomplete list. Commit blocked.|一覧が不完全なためコミットできません|목록이 불완전하여 커밋할 수 없습니다|Senarai tidak lengkap. Komit disekat.|
|commit|提交暂存内容|提交暫存內容|Commit staged changes|ステージ済みの変更をコミット|스테이징된 변경 사항 커밋|Komit perubahan yang disediakan|
|message|提交说明|提交說明|Commit message|コミットメッセージ|커밋 메시지|Mesej komit|
|remove|移除工作树并保留分支？|移除工作樹並保留分支？|Remove worktree and keep branch?|ブランチを残して作業ツリーを削除しますか？|브랜치를 유지하고 작업 트리를 삭제할까요?|Alih keluar pokok kerja dan kekalkan cabang?|
|kept|分支已保留|已保留分支|Branch kept|ブランチを保持しました|브랜치가 유지되었습니다|Cabang dikekalkan|
|unsafe|无法确认数据安全，已阻止清理|無法確認資料安全，已阻止清理|Data safety unverified. Removal blocked.|データの安全を確認できないため削除できません|데이터 안전을 확인할 수 없어 삭제가 차단되었습니다|Keselamatan data tidak dapat disahkan. Pengalihan keluar disekat.|
|unsupported|当前环境不支持工作树|目前環境不支援工作樹|Worktrees are unavailable in this environment|この環境では作業ツリーを利用できません|이 환경에서는 작업 트리를 사용할 수 없습니다|Pokok kerja tidak tersedia dalam persekitaran ini|
|ready|工作树已就绪|工作樹已就緒|Worktree ready|作業ツリーの準備完了|작업 트리 준비 완료|Pokok kerja sedia|
|failed|工作树操作失败|工作樹操作失敗|Worktree operation failed|作業ツリーの操作に失敗しました|작업 트리 작업 실패|Operasi pokok kerja gagal|
|removed|工作树已移除|工作樹已移除|Worktree removed|作業ツリーを削除しました|작업 트리 삭제됨|Pokok kerja dialih keluar|
|history|历史工作树|歷史工作樹|Past worktrees|過去の作業ツリー|이전 작업 트리|Pokok kerja terdahulu|
|committing|正在提交暂存内容|正在提交暫存內容|Committing staged changes|ステージ済みの変更をコミット中|스테이징된 변경 사항 커밋 중|Melakukan komit perubahan yang disediakan|
|removing|正在移除工作树|正在移除工作樹|Removing worktree|作業ツリーを削除中|작업 트리 삭제 중|Mengalih keluar pokok kerja|
|identity|执行身份或会话已变化|執行身分或工作階段已變更|Execution identity or session changed|実行主体またはセッションが変わりました|실행 계정 또는 세션이 변경되었습니다|Identiti pelaksanaan atau sesi telah berubah|
|busy|会话正被占用|工作階段使用中|Conversation busy|会話は使用中です|대화 사용 중|Perbualan sedang digunakan|
|recovering|正在核实执行结果|正在確認執行結果|Verifying execution result|実行結果を確認中|실행 결과 확인 중|Mengesahkan hasil pelaksanaan|
|recheck|自行处理后重新核实|自行處理後重新核實|Recheck after handling files|ファイル整理後に再確認|파일 정리 후 다시 확인|Semak semula selepas mengurus fail|
|noGit|未找到 Git|找不到 Git|Git not found|Git が見つかりません|Git을 찾을 수 없음|Git tidak ditemui|

pending 建树显示 prepare，提交和清理在途分别显示 committing 和 removing，仅复核显示 recovering。reason/error_code 同名映射，runner_upgrade、unsupported_runtime → unsupported，binding_changed → identity，worktree_not_ready → prepare，host_offline、login_required、read_only 复用原键。未知码显示通用失败并禁变更。

|设备|重排、导航与数据|滚动、安全区与键盘|
|---|---|---|
|Desktop ≥1200|限宽双列表单，顶部切换实例，右栏差异及确认|差异独立滚动，键鼠可达、焦点可见|
|Pad 768–1199|折叠导航，表单一至两列，抽屉差异，按钮 ≥44×44|旋转保留草稿和选择，确认栏随键盘上移|
|Phone 320–767|单列、底部选择器、全屏差异，固定主操作|仅代码容器横滚，长路径展开，底栏避安全区与键盘|

## 9. 独占交付与发布

|顺序与唯一负责人|文件范围及交付|
|---|---|
|1 协议与 Runner|crates/protocol/**、crates/runner/**，含 P/{lib,agent}.rs、R/{runtime,session}.rs、R/session/**、R/agent/**。帧、安装、锁、执行、Git、原生过滤和恢复证据。|
|2 服务端|crates/server/**、根 Cargo.toml 和 Cargo.lock。独占 cluster、hosts/runner 通道与重连、路由、准入、迁移和锁、实体、服务端文案、调度、恢复及 API。|
|3 Web|src/features/conversations/**、src/shared/i18n/locales/conversations.json、e2e/agents/test-conversation-worktrees.mjs 与本项 e2e/lib/** 公共代码。含 H5、桌面壳共用界面及截图。|
|4 Flutter|feat/mobile-app 的 mobile/lib/{features/conversations,core/l10n,app}/**、mobile/test/** 和 e2e/mobile/test-conversation-worktrees-mobile.mjs。复用移动认证、路由和网络层。|

各包自带同目录单测，协议冻结后接服务端，HTTP 冻结后两客户端可并行，重型验证串行。工作树开关独立，混部禁止产生受保护数据。先升级 API、调度、恢复和跨节点写者，排空、停止旧进程并通过部署与数据库访问控制隔离旧写者，无法确认保持关闭。旧客户端普通响应形状不变，受管写入在服务端拦截。新端遇旧服 404 或缺能力禁用入口。回退先停新写，保留新版本恢复；仍有受保护数据（含能重开的历史）禁止旧版接管。

### 发布门槛（未执行）

| 编号 | 必测场景 | 通过标准 |
|---|---|---|
| W-G1 | SQLite、PostgreSQL、MySQL 空库、旧库升级、重复迁移、每条 DDL 后中断、同名异构、拒绝 down | 历史数据不变；无重复索引；异构停止；中断可恢复；同实例仅一棵当前树。 |
| W-G2 | 旧 Web、旧 Flutter、旧 Runner、新客户端连接旧服；混部调度节点 | 普通业务保持原行为；旧 Runner 零未知字段；旧节点无法领取受保护任务。 |
| W-G3 | 两个实例同仓库同名文件、不同子目录、多个普通新会话共享 HOME | 工作树互不覆盖，原目录不变；普通并发不因新增 HOME 锁失败。 |
| W-G4 | 建树每一步断电、重复请求、同名分支、引用移动、部分 checkout | 不覆盖已有目录、不认领外部树、不重复创建、不回退源目录。 |
| W-G5 | 提交前后索引变化、HEAD 移动、引用更新后丢回包、两节点接管、旧请求迟到 | 至多一次目标引用更新；其他提交不丢失；重放返回原结果。 |
| W-G6 | 忽略文件、隐藏文件、空目录、ADS、硬链接、junction、嵌套仓库、私有 refs、仅 reflog 可达提交、并发写者 | 有任何不可恢复内容时拒绝移除；拒绝后用户内容不变；安全移除后分支和提交可恢复。 |
| W-G7 | 成员移除与正在运行的 Agent、停止回执、重新加入并发；首条私聊失败且仍有准备期队列 | 无事务互等；旧任务不进入新树；队列可取消，能够显式恢复。 |
| W-G8 | 失租超过 30 秒、重连超过 75 秒、Runner 重启、原实例不可达 | 未知执行不被重复启动；同树不得继续提交或清理；普通无树会话维持原恢复行为。 |
| W-G9 | 不同空间、不同所有者、赞助人失权、重复导入、原生列表与直接按 ID 读取 | 无越权执行；无保护记录标题、路径、原生 ID、正文泄露。 |
| W-G10 | Windows、Linux、macOS 用户级与系统级安装分别验证实际支持能力 | 无需未声明的管理员权限；不支持的操作准确禁用；普通聊天仍可用。 |
| W-G11 | 六语、三档布局、键盘、放大字体、长路径、超大差异、断线重试 | 核心操作可达，确认内容完整，没有误提交和静默降级。 |

W-G3 另验并发限额 1、离线队首不饿死后续任务。W-G6 同时注入危险配置、过滤器、父目录替换、状态位隐藏修改和同名锁，要求无外部执行、网络或误删；无排他能力时自动移除必拒，自行处理后只核实可闭环。W-G9 对 §3 全调用点竞速，确认活动与 SSE 无敏感信息。W-G11 各端在 1440、900、320px 逐语言截图，覆盖旋转、0/201 文件、空说明和 501 字、超长路径及断线同键重发。Figma 和实测截图暂缺。

发布前依次执行 `cargo check --workspace`、`cargo test --workspace`、`npm run typecheck`、`npm run build`、`npm run e2e -- test-conversation-worktrees`、`npm run e2e -- test-conversation-worktrees-mobile`，另跑移动端对应测试。未实证平台不得声明对应能力。

## 10. 后续可选包

`.worktreeinclude` 单独立项，首发不读清单、不复制、不暴露参数。后续须独立协商能力、逐次确认忽略文件范围与群成员可见性，验证安全路径、限额、内容摘要、独占创建和中断恢复。复制品仍阻止清理。卸掉可选包后首发全部验收仍须通过。
