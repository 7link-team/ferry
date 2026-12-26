# 移动端个人待办与错误码

依据为移动端设计 §4.1–4.2、`conversations/inbox.rs` 与 `error.rs`。以下 ID 均为示例。

## GET /api/workspaces/{workspace}/inbox

沿用工作空间认证，要求 `conversations.read`。无查询参数、无请求体、无写入。只返回当前工作空间中本人拥有或参加的会话。其他工作空间的共享邀请不授予此接口可见性。

### 200 示例

```json
{
  "generated_at": 1798200000000,
  "truncated": false,
  "items": [
    {
      "kind": "approval", "conversation_id": "101", "conversation_title": "节点检查",
      "turn_id": "501", "request_id": "call-1", "created_at": 1798199999000,
      "approximate": false, "host_id": "42", "host_name": "构建机", "actions": ["allow", "deny"], "reason": null,
      "tool": "ferry_request", "input": {"method": "POST", "path": "/nodes/42/commands"}
    },
    {
      "kind": "question", "conversation_id": "102", "conversation_title": "文档",
      "turn_id": "502", "request_id": "ask-1", "created_at": 1798199998000,
      "approximate": false, "host_id": null, "host_name": null, "actions": ["continue", "abandon"], "reason": null,
      "tool": "ferry_ask_user",
      "input": {"title": "语言", "question": "先整理哪个版本？", "reason": "",
        "options": [{"id": "zh", "label": "中文", "description": ""}], "recommended_option_id": "zh"}
    },
    {
      "kind": "ended_approval", "conversation_id": "103", "conversation_title": "发布说明",
      "turn_id": "503", "request_id": "edit-1", "created_at": 1798199997000,
      "approximate": true, "host_id": "43", "host_name": "测试机", "actions": ["resumed", "dismissed"], "reason": null,
      "tool": "edit", "input": {"path": "README.md"}
    },
    {
      "kind": "action_card", "conversation_id": "104", "conversation_title": "评审",
      "turn_id": "504", "request_id": "card-1", "created_at": 1798199996000,
      "approximate": false, "host_id": null, "host_name": null, "actions": ["submit", "reject"], "reason": null,
      "card_id": "701", "title": "新建评审会话",
      "targets": [{"id": "81", "revision_id": "91", "name": "审阅助手"}], "members": []
    },
    {
      "kind": "reminder", "conversation_id": "105", "conversation_title": "跟进",
      "turn_id": "505", "request_id": "due-1", "created_at": 1798199900000,
      "approximate": false, "host_id": null, "host_name": null, "actions": ["complete", "snooze", "cancel"], "reason": null,
      "reminder_id": "702", "title": "核对结果", "due_at": 1798199990000,
      "triggered_at": 1798199991000, "version": 2
    }
  ],
  "running": [
    {"conversation_id": "101", "conversation_title": "节点检查", "turn_id": "501",
     "prompt": "检查节点", "updated_at": 1798199999000, "error": ""}
  ],
  "failed": [
    {"conversation_id": "103", "conversation_title": "发布说明", "turn_id": "503",
     "prompt": "整理发布说明", "updated_at": 1798199997000, "error": "连接中断"}
  ]
}
```

空结果仍返回全部字段。

```json
{"generated_at":1798200000000,"truncated":false,"items":[],"running":[],"failed":[]}
```

- 所有时间为 Unix 毫秒整数。实体 ID 是十进制字符串，`request_id` 是回合内的不透明字符串。待办按 `created_at` 降序排列，最多 100 条，更多时 `truncated=true`，计数显示 100+。仅 `items` 参与计数。
- 审批和提问使用对应审批事件的时间。事件缺失时取回合更新时间并返回 `approximate=true`。卡片和提醒使用各自的创建时间。提醒到期时间另见 `due_at`。
- `host_name` 是 `host_id` 对应主机的名称；没有主机、主机已删除或调用者没有 `hosts.read` 时为 null，客户端改显示编号。
- `input` 为会话视图中的工具展示数据，形状随工具变化，可为 null。剔除 `input._sealed`，不得拿展示数据重新执行请求。节点请求取路径中的主机 ID，本地工具取回合执行配置中的主机 ID，无明确目标时为 null。
- `running` 取每个会话本人最新的未过期运行回合。`failed` 取最近 24 小时内更新的本人失败回合，按更新时间降序最多 20 条。会话里任何人发起新回合都会移除该会话之前的失败记录。`error` 是本地化展示文本。
- 仅回合所有者能看到未决定审批与未回答提问。已决定、已处理、暂停、放弃和已提交回答的请求不列出。运行中的审批到期即隐藏，回合结束后仍未处理的审批可继续或关闭。仅本人创建的待提交卡片、已到期提醒进入列表。
- 只展示 `actions` 中的动作。动作为空时 `reason` 为 `turn_active`（提问所在回合尚未结束）、`forbidden`（缺少运行权限）或 `agent_unavailable`（智能体不可用或无使用权限）。有动作时为 null。缺少创建权限或卡片目标失效时仅可拒绝。失去会话可见性后整项消失。

运行中提问的单项示例

```json
{"kind":"question","conversation_id":"102","conversation_title":"文档","turn_id":"506","request_id":"ask-2","created_at":1798199999000,"approximate":false,"host_id":null,"host_name":null,"actions":[],"reason":"turn_active","tool":"ferry_ask_user","input":{"title":"语言","question":"使用哪种语言？","reason":"","options":[],"recommended_option_id":null}}
```

### 已有动作接口

下表路径均相对于 `/api/workspaces/{workspace}/conversations/{conversation_id}`。提交时服务端重新校验权限、版本与状态。操作后刷新待办，断网恢复时禁止自动补发审批。

| 动作 | 方法与路径 | JSON 请求体示例 |
|---|---|---|
| allow / deny | POST `/turns/{turn_id}/decisions` | `{"request_id":"call-1","allow":true}` / `{"request_id":"call-1","allow":false}` |
| resumed / dismissed | POST `/turns/{turn_id}/decision-resolutions` | `{"request_id":"edit-1","action":"resumed"}` / `{"request_id":"edit-1","action":"dismissed"}` |
| continue / abandon | POST `/turns/{turn_id}/question-answers` | `{"request_id":"ask-1","action":"continue","option_id":"zh","answer":"先整理中文"}` / `{"request_id":"ask-1","action":"abandon"}` |
| submit / reject | POST `/action-cards/{card_id}/decisions` | `{"submit":true}` / `{"submit":false}` |
| complete / snooze / cancel | PATCH `/reminders/{reminder_id}` | `{"operation":"complete","version":2}` / `{"operation":"snooze","version":2}` / `{"operation":"cancel","version":2}` |

`resumed` 在打开会话并发送新消息继续后标记原审批已处理，不回放原请求。回答可只传选项或只传非空文本。提醒使用本次返回的整数版本。

## X-Error-Code 公开清单

适用于返回应用错误的接口。HTTP 状态、原有本地化正文保持不变。例如英文 403 携带 `X-Error-Code: forbidden` 时正文为

```json
{"error":"Your account does not have permission for this operation. Please contact an administrator."}
```

| 固定值 | 含义 |
|---|---|
| `unauthorized` | 登录失效 |
| `forbidden` | 无权限 |
| `not_found` | 资源不存在 |
| `approval_expired` | 审批已失效 |
| `question_answered` | 问题已回答 |
| `conversation_busy` | 会话忙 |
| `conversation_archived` | 会话已归档 |
| `content_mismatch` | 内容或版本不一致 |
| `service_unavailable` | 服务不可用 |

清单外的错误不附加此头。请求守卫、参数解析错误和旧服务器可缺少此头。缺失或无法识别时按 HTTP 状态处理，禁止解析本地化文本判断错误类型。
