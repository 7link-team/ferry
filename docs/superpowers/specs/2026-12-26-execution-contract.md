# 会话执行契约 · 终端增量草案

**未批准实施。** [工作树首发设计](2026-12-26-conversation-worktrees-design.md)独立交付。后续终端复用其 §1 安装和绑定、§2 HTTP 公约、§3 准入调用点、§4 通道路由、§5 租约与封存、§7 迁移方言和 §9 部署隔离。这里只定义终端新增的服务端与 Runner 边界。[终端设计](2026-12-26-conversation-terminal-design.md)规定人工出口、客户端和验证步骤。

开放前尚缺六项实证：逐平台全进程树退出、在线证据损坏和离线仍可写时的处置、确认退出后永久导入失败的释放、同机跨安装唯一归属、列表/正文/派发并发隔离、失租及迟到输入与 ACK 防重。另须完成逐 CLI 版本原生续接探针、三库迁移与旧节点隔离验证。全部默认禁用，单独评审通过才可实施。

## 1. 终端特有准入

- 预检、启动、状态、WS、附着、输入输出、停止和重试导入均要求 Account.require_session，拒绝 DelegatedScope、个人令牌和共享访客。限私聊所有者，验 conversations.read/run、ai-agents.read/use、usable、hosts.terminal。原授权、当前定义和有效配置按工作树提交规则均为 OnRequest。未通过前不返回操作 ID、主机、路径或字节。后台导入复核启动账号和会话，登录失效须同一所有者重登重试。受控放弃和管理员处置另按终端设计 §2 的窄权限。
- 启动另验 active、空闲、无树操作、无占用、唯一原生记录、本次确认。新增 active_slot 非空时，工作树准入表全部调用点（含 scheduler 限额前、claim、resume_waiting、rebind、成员及树操作）阻止冲突派发、续作、编辑、重绑、归档和删除。只能执行原操作允许的转换。保留读聊天和个人草稿。删会话、主机单删批删还须检查待 ACK。活动、追踪、SSE 不含终端字节、游标或原生标识。
- E=`{workspace_id,conversation_id,chat_agent_id:"0",agent_id,host_id,installation_id,runtime,binding,native_session_id,tree?}`，tree 使用工作树协议结构。注册摘要留服务端。新 Runner 可在原执行成功后旁路留存配置根、目录、可执行文件身份与版本及记录归属证据。缺证据禁终端，不改变普通 AgentStart、AgentStartRecoverable、AgentAttach、原轮次结果或失败语义。原生与进程证明按终端设计 §1。

## 2. 终端通道

Hello 增加 supports_conversation_terminal（缺省 false），沿原 Live、RunnerInfo、OpenSession 逐层校验安装和能力，树内要求双能力。SessionKind 线值 conversation_terminal。独占写连接。M=`{operation_id,generation,installation_id}`，generation 取本次领取所得 version，续租不改。控制意图改变时 CAS 递增版本、撤销旧写连接，接管先在原安装 status 封存。只对需要即时重授权的 start 使用工作树协议的 execution_check / execution_permit，状态、读取、停止、ACK 无许可交换。

|Session.type|增量字段|
|---|---|
|conversation_terminal|check 带 `{action:"check",installation_id,request_id,E}`。其他动作带 M 和 action；start 加 `{E,fingerprint,cols,rows}`，attach 加 `{cols,rows}`，status 加 `{seal_if_absent}`，stop 无附加字段，read 加 `{cursor,limit}`，ack 加 `{disposition}`（completed 或 abandoned）。|
|conversation_terminal_state|check 回显 request_id，其他回显 M，加 `{state,attached,error_code?,cursor?,exit_code?,proof?}`。check 为 eligible/denied，其余 starting/running/stopping/exited/not_started/unknown/acked。启动给基线，退出给冻结终点或明确不可读原因。退出须匹配监管单元和持久终止证明，未启动须有持久封存证明。仅 attach 成功的同连接接受二进制与 terminal_resize，结束用 Eof。|
|conversation_terminal_delta|read 回显 M，加 `{cursor,messages:[{source_key,role,text,at}],next_cursor,done,error_code?}`，失败不推进。|

启动意图先落库，同一操作同参重放只查结果，异参拒绝。Runner 持久化最高代次、预约、监管身份和终止证据，拒绝旧代及旧连接输入。失租不再发命令，接管不创建第二个 CLI。ACK 只回收已封存数据，重复 ACK 幂等。沿用现有部署隔离，不新增统一监管或协调服务。

## 3. 候选迁移 conversation_terminals

仅在后续批准后独立登记，遵循工作树迁移的类型替换、结构校验、审计与拒绝自动 down 规则。分页和状态写入核对持租代次及前置游标，普通进度不改代次；人工控制按 operation_version 做 CAS。

每次启动一行兼作占用、幂等结果、分页检查点与 ACK 任务。actor_id 固定为所有者。binding_json 为 E、授权 session_id（非凭据）及注册摘要，cursor_json 初值 {}，记录基线、已提交边界、冻结终点和退出证明引用，每个 JSON ≤32 KiB。exit_code 缺失可表示信号退出，exit_confirmed 只能由监管凭据置 1。ack_pending 仅确认 Runner 仍须收尾，不作为聊天占用。永久封禁且无可达 ACK，结果码标记 host_lost 并永久保留该安装封禁依据。

```sql
CREATE TABLE conversation_terminals (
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
 host_id BIGINT NOT NULL,
 installation_id VARCHAR(36) NOT NULL,
 binding_json TEXT NOT NULL,
 cursor_json TEXT NOT NULL,
 imported_count BIGINT NOT NULL DEFAULT 0,
 exit_confirmed SMALLINT NOT NULL DEFAULT 0,
 exit_code INTEGER NULL,
 ack_pending SMALLINT NOT NULL DEFAULT 0,
 created_at BIGINT NOT NULL,
 created_by BIGINT NOT NULL DEFAULT 0,
 updated_at BIGINT NOT NULL,
 updated_by BIGINT NOT NULL DEFAULT 0,
 CHECK (version > 0),
 CHECK (operation_id > 0 AND workspace_id > 0 AND conversation_id > 0 AND actor_id > 0),
 CHECK (active_slot IS NULL OR active_slot=1),
 CHECK ((lease_owner IS NULL AND lease_until=0) OR
        (lease_owner IS NOT NULL AND lease_until>0)),
 CHECK (host_id>0 AND imported_count>=0),
 CHECK (exit_confirmed IN (0,1) AND ack_pending IN (0,1)),
 CHECK ((state IN ('starting','running','stopping','recovering','importing','import_failed')
         AND active_slot IS NOT NULL AND ack_pending=0)
     OR (state IN ('completed','not_started','abandoned') AND active_slot IS NULL)),
 CHECK (state NOT IN ('importing','import_failed','completed') OR exit_confirmed=1),
 CHECK (state<>'abandoned' OR exit_confirmed=1 OR
        (error_code IS NOT NULL AND error_code='host_lost' AND ack_pending=0))
);
CREATE UNIQUE INDEX ux_ct_request ON conversation_terminals(workspace_id,conversation_id,actor_id,request_id);
CREATE UNIQUE INDEX ux_ct_live ON conversation_terminals(conversation_id,active_slot);
CREATE INDEX ix_ct_host ON conversation_terminals(workspace_id,host_id,active_slot);
CREATE INDEX ix_ct_install ON conversation_terminals(installation_id,error_code);
CREATE INDEX ix_ct_claim ON conversation_terminals(state,ack_pending,lease_until,operation_id);
```

依次为幂等 168、会话历史和唯一占用 10、主机删除 18、登记时查永久封禁 400、按状态恢复或补 ACK 114。终态保留至合法删除，未 ACK 不删。host_lost 的封禁记录独立于会话保留，按 installation_id 拒绝重新登记及路由，不能以重连复活。

## 4. 交付归属

按工作树 §9 相同文件边界独立排期。协议与 Runner 负责 R/session/conversation_terminal/**、平台监管与增量解析；服务端负责 C/terminal/**、准入、路由、迁移与恢复；Web 负责会话界面与 e2e/conversations/test-terminal-switch.mjs；Flutter 负责移动界面与移动验收。终端六语见终端设计。
