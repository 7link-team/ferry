# T141 · 模型推理强度

状态：独立评审“修改后通过”，四点已并入（§7）。来源：[Orca 对比](../../research/2026-12-27-orca-comparison.md) CLI 4、5。只借思路，不移植代码。

## 1. 现状（读码与本机 CLI 核实，2026-12-27）

| 场景 | 现状 |
|---|---|
| Codex + 自定义接口 | 模型页可选 minimal 至 xhigh，写入隔离目录的 config.toml；五档写死，与模型是否支持无关。实测本机目录 18 个模型都不支持 minimal，多数支持页面没有的 max 与 none |
| Codex + 主机登录 | 不能设置。`models.rs` 的 `cli_options` 在没有接口时把选项清空 |
| Claude（两种登录） | 不能设置 |
| 其他 CLI | 不在本期 |

- Codex 0.179.0 自己导出的协议：`turn/start.effort` 作用于“本回合及之后的回合”；强度是任意非空字符串；`model/list` 的每个模型给出 `supportedReasoningEfforts`、`defaultReasoningEffort`、`hidden`。
- Claude Code 2.1.358：`--effort <low|medium|high|xhigh|max>`，写明只管当前会话。
- `Request` 拒绝未知字段，所以新字段只能发给声明支持的 Runner。

## 2. 行为

1. 智能体的 CLI 模型配置增加“推理强度”，默认“跟随 CLI”。不填时发出的内容与今天逐字节相同。
2. Claude 固定给出五档。Codex 给出所选模型在该主机上报告的档位；读不到时显示 low、medium、high、xhigh 四档并注明“未能确认该模型是否支持”。不把读不到说成不支持。
3. 已保存的值不在新目录里时保留并提示，不自动改。
4. 配置在下一回合生效，正在执行的回合不变；与排队消息既定的配置版本规则一致。
5. 主机的 Runner 太旧：保存允许，执行时拒绝并指出需要更新 Runner，不静默忽略。跟随 CLI 时不受影响。

## 3. 数据与协议

- 不新增表和列。`ai_model_profiles.cli_options` 已是可空 JSON；没有接口时只允许 `reasoning_effort` 一个键，其余键照旧清除，空对象存为 null。`provider_id = 0` 且旧数据为 null 的语义不变。
- 校验：Claude 限五档；Codex 为 1–32 个 `[a-z0-9_-]`，因为协议允许模型自定义。Codex 自定义接口沿用现有键，Runner 的固定名单同步放宽为同一规则。
- `agent::Request` 增 `effort: Option<String>`，`skip_serializing_if`；注册帧增 `supports_agent_effort`，默认 false；集群节点间的能力同步增加同名字段。
- 有自定义接口时强度继续走 `provider.options`，不同时填 `effort`，避免两个来源。Claude 自定义接口的强度也由 `effort` 之外的 `provider.options.reasoning_effort` 提供，Runner 统一归并成一个启动值；旧 Runner 会忽略未知选项，因此这种情况同样检查 `supports_agent_effort`。
- `Probe` 增可选 `model_efforts`：`[{id, efforts, default}]`，只含目录里已有且未隐藏的模型；每模型最多 16 档、每档最多 32 字节，坏行丢该行元数据而保留模型名。旧服务端忽略未知字段（`Probe` 未声明 `deny_unknown_fields`）。

## 4. Runner

- Codex：`turn/start` 带 `effort`。【实测 2026-12-27，codex 0.179.0，gpt-6.2-sol，各 1 次】先以 low 跑一回合，再用新进程续接且不带 `effort`：续接时指明模型，恢复为本机配置的 high；不指明模型，仍是 low。所以 Codex 的强度只在指明模型时可设（档位本来就按模型给出），改回“跟随 CLI”后没有残留。以后连模型也改为“跟随 CLI”时，旧线程会继续用原模型与原强度；模型的这一延续今天已存在，页面说明“新会话起生效”。证据：`%LOCALAPPDATA%/ferry-verification/codex-effort`。
- Claude：`--help` 列出 `--effort` 才传，复用现有按二进制大小与修改时间的缓存。没有该参数时本回合以“CLI 版本不支持推理强度”失败，且在提示词发出之前。
- 终端会话（T123）本期不传，创建时的参数组合另行登记。

## 5. 验收

| 项目 | 判定 |
|---|---|
| 不填 | 两种 CLI 的参数与首个请求和改动前相同（固定样例比对） |
| Codex 真实一次 | 指定 low 后，会话记录里的实际强度为 low；改回跟随后恢复本机配置的强度 |
| Claude 真实一次 | 指定 low，回合正常完成，参数出现在进程命令行 |
| 旧 Runner、旧节点 | 指定时明确拒绝；不填时照常 |
| 目录 | 隐藏模型、重复游标、坏行、读取超时；主机切换后不沿用另一台的档位 |
| 权限 | 目录沿用现有模型检查入口的权限，不新增读取途径 |
| 页面 | 六语；320、390、900、1440 宽；键盘可达；保留值不在目录中时提示可见 |

## 6. 实施包

1. 协议字段、能力位与集群同步，服务端校验与下发。
2. Runner：参数、目录元数据、上述实测。
3. 模型页选择框与六语文案。

## 7. 评审后的修正（与前文冲突时以此为准）

1. **不打断已有任务。** Codex 自定义接口的原五档照旧下发，旧 Runner 可用，不要求新能力。只有三种情况要求 `supports_agent_effort`：Codex 自定义接口的新档位、主机登录的强度、Claude 的强度。页面仍列出已保存的 minimal，但不再作为新选项推荐。
2. **选主机时就筛。** 动态候选跳过不兼容的 Runner；固定主机或已绑定会话不能换主机时，在写绑定、建工作树之前明确提示升级。打开会话时按实际 Runner（含集群 owner）再核一次。无人值守同样拒绝，属可见且不重试的配置错误。
3. **目录。** 直接在 `model-discoveries` 返回每台主机的档位，权限沿用。目录来自主机登录，所以自定义接口一律标“未确认”；动态多主机只列全部已读主机都支持的档位。智能体覆盖了模型时按覆盖后的模型判断。
4. **切换连接。** 同一 CLI 换连接时保留 `reasoning_effort`，其余选项照旧重建。强度控件不受连接凭据权限限制。
5. **滚动升级。** 旧服务端会清掉没有接口时的强度；升级期间用旧节点保存会丢这一项，页面读回即可见，不另加保护。
6. 验收补：复制模型保留强度；自动化触发的回合失败原因可见；重连不重复判断。
