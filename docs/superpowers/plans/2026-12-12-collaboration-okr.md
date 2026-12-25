# Ferry 协作 OKR 执行计划

计划日期 2026-12-12。用户于 2026-12-13 授权实施。首版目标位于「协作 → 规划 → 目标」，公司、团队和个人目标以关键结果衡量。当前实现和验收记录见根目录 `MEMORY.md` 的 Collaboration goals 条目。

## 1. 已核实的现状

| 事实 | 项目内依据 | 对设计的影响 |
|---|---|---|
| 协作导航已有「规划」，包含路线图、里程碑与迭代 | [nav.ts](../../../src/app/nav.ts) | OKR 进入规划区，路线图与 OKR 各有稳定链接 |
| 现有 work_items 的 goal 汇总其下属叶子任务、缺陷的完成率 | [api.rs](../../../crates/server/src/collaboration/api.rs)、[model.rs](../../../crates/server/src/collaboration/model.rs) | 这是交付分组，历史记录需要明确的保留入口 |
| 里程碑是可带版本的交付节点，迭代属于交付计划 | [planning.rs](../../../crates/server/src/collaboration/planning.rs) | KR 关联已有里程碑、需求，无需复制交付状态 |
| 工作区已有成员、角色、业务时区。核对的实体和账号模块未发现可复用的组织团队成员关系 | [entities.rs](../../../crates/server/src/entities.rs)、[workspace.rs](../../../crates/server/src/accounts/workspace.rs) | 公司先映射工作区。团队模型缺现有事实来源，首版方案待决 |
| 资源 API 使用工作区 Scope 和统一列表封套。共享列表与表单已有实现 | [平台架构](../../architecture/platform-product-and-technical-design.md) | 复用 ResourceTable、统一表单、工作区权限与事件审计 |
| ADR 曾明确推迟 OKR | [ADR](../../../ADR.md) | 本次仅授权计划评审。实施授权以后续通知为准 |

Atlassian 的目标、衡量与工作关联仅用于比较表达。Ferry 的权限、公式、字段与流程由本计划经审批后确定。 [Atlassian Goals](https://support.atlassian.com/platform-experiences/docs/what-is-a-goal/)

## 2. 范围与产品决策

| ID | 待确认事项 | 推荐设计 | 影响 |
|---|---|---|---|
| D1 | 公司与团队边界 | 公司对应一个工作区，团队为工作区内的轻量分组，成员可加入多个团队。复用现有工作区成员身份，团队成员关系使用独立登记 | 新增团队和成员关系。跨工作区集团目标待后续决策 |
| D2 | 个人目标可见性 | 默认仅负责人、具备专项管理权限的管理员可见。本人可将单条个人目标共享到所属团队。公司目标对工作区 OKR 读者可见，团队目标对团队成员和专项管理员可见 | 共享开关、树、计数、搜索、详情均执行同一可见规则。若用户希望全公司公开，先确认 |
| D3 | 历史目标入口 | 现有目标继续提供详情、编辑、上级关联和总览汇总。提供「交付目标」入口和原 URL 兼容，新的 OKR 使用独立数据模型 | 无历史数据搬运。现有主菜单是否收起「目标」，待导航评审确认 |
| D4 | 周期及对齐规则 | 年、自然季度、自然月、ISO 周，周一开始。一个目标最多一个主要上级 KR。允许跨归属、同周期或较短周期对齐。允许周跨月、周跨季度和跨年，只要子周期开始日期落在上级周期内；超过上级截止日时子目标仍按自身周期更新 | 确认跨边界用法。结案上级后不截断子目标。周期边不参与指标公式 |
| D5 | 结案与指标 | 结案保留最终证据与历史。目标级显示已达成 KR 数、KR 总数、缺数据数。关键结果分别判定，不设平均评分 | 避免不同单位和不同风险水平被一个平均值掩盖 |
| D6 | 保存、删除与回退 | 首版提供归档，期限和导出权限按项目已有数据政策核对后另行确认。应用降级保留新增表，物理清理由单独迁移执行 | 试点前完成备份恢复演练，明确结案记录和私人目标的保留规则 |

**首版范围**包含公司、团队、个人三类目标，年季月周周期，目标列表、对齐树、详情，KR 新建、人工更新、来源链接、历史、结案，关联工作区内已有里程碑或需求。跨工作区对齐、组织目录同步、绩效考核、自动采数、AI 自动修改 KR、复杂自定义周期、权重打分和批量迁移列入后续评审。辅助对齐线待真实团队复盘验证，本期先只做主要上级关系。

示例链路为公司年度目标 → 公司 KR → 支付团队季度目标 → 团队 KR → 个人月目标。周度可以提交实测，也可以新建有独立结果和负责人的周目标。目标列表可以组合「支付团队 + 本季度 + 进行中」，树可以从某一目标单独钻取。

## 3. 业务规则

### 3.1 周期与对齐

- 周期采用工作区业务时区。范围按本地日期存储，含开始和结束。年按自然年，季由月份 1、4、7、10 开始，月按日历月，周按 ISO 周年及周序号。服务端推导范围，客户端提交周期类型和锚点日期。时区建议值为工作区已确认值，展示设备检测值。工作区尚未确认时区时，引导选择并确认后创建。保存后历史周期的日期和时区作为当时口径。
- 目标表记录一个可空的上级 KR ID。树按目标→其 KR→依附在该 KR 的子目标展开。关联双方同一工作区且操作者有权读取上级。拒绝自指、成环、超界周期、归档或结案上级作为新对齐对象。移动时检查目标、旧父和新父版本，工作区事务内重读链路并校验。已有子目标时，禁止把父 KR 的类型变更为与当前定义不兼容的类型。
- 对无权查看的节点，不返回 ID、标题、值、树路径或隐藏节点数量。可见子目标遇到不可见上级时，在当前查询当作根显示。请求返回可见节点分页，展开只取得当前父节点的一页。基本视图筛选用 URL 查询参数，目标详情用稳定 ID。

### 3.2 衡量与更新

| 类型 | 校验与完成度 |
|---|---|
| 提升型 | 目标值大于基线。`(实测-基线)/(目标-基线)×100` |
| 降低型 | 目标值小于基线。`(基线-实测)/(基线-目标)×100` |
| 二元型 | 基线为 0，目标为 1，实测只能为 0 或 1，完成度为实测×100 |
| 缺测 | 没有更新显示「暂无数据」，没有进度百分比。即使曾有旧数据，也显示最近一次记录的统计日期，用户可据此发现漏更新 |
| 超额与倒退 | 保留原始百分比和实测值。进度条按 0–100% 着色，数字保留越界，达成判定使用原始值与目标值直接比较 |
| 精度 | API 使用十进制字符串，最多四位小数、绝对值上限 1,000,000,000。拟用万分位整数持久化，计算中间值用 i128，显示两位小数、半入舍入。百分比指标原始值用 0–100 单位，差距用百分点 |
| 统计口径 | KR 必须填写单位（无量纲填 1）及统计口径。可保存证据链接，允许无链接但需说明来源。完成里程碑只更新交付展示，实测值来自更新记录 |

版本内允许按统计日期补录，统计日期不得晚于工作区业务今日，且位于目标周期内。当前实测取统计日期最近的有效记录。同一日期的录入错误用「更正」追加一条记录并引用被更正记录，禁止跨 KR 或跨日期更正和替换已被更正的记录。已开始的 KR 基线、方向、单位和目标值在首条更新后冻结，口径需调整时归档原 KR 并新增。并发写入用父目标版本和事务锁。重复提交用客户端幂等 ID，重复 ID 携带不同内容返回冲突。

### 3.3 生命周期

| 当前状态 | 入口与条件 | 结果与失败反馈 |
|---|---|---|
| 草稿 | 新建即草稿。修改周期、归属、负责人、KR，至少一条合法 KR 才能启用 | 启用后为进行中。负责人成员已退出或权限失效时返回具名提示 |
| 进行中 | 负责人或权限矩阵允许的人提交更新、关联交付、发起结案 | 校验版本。无数据可结案，标为无数据并要求说明。尚未到周期结束的提前结案也要说明 |
| 已结案 | 读取当期锁定的最终值和结案说明 | 管理员可归档。恢复编辑和改写结论列入二期评审 |
| 已归档 | 从归档筛选与原链接访问 | 首版使用逻辑归档并保留证据，沿用项目的数据备份与删除政策，保留期限待 D6 确认 |

结案同一事务写入最终实测、时间和更新人，锁定 KR 定义和更新。交付链接详情继续显示当前可见状态，复盘快照只承诺保存当期 KR 和结案结论。一期不做全量交付历史快照。

### 3.4 权限和审计

拟通过工作区角色增加 `okr.read`、`okr.write`、`okr.manage`。工作区角色是否默认授予这些权限列入评审，新增权限先采用显式授予。管理员需专项权限才可读取私人数据。团队管理员须同时具备 `okr.write` 并在目标所属团队有管理资格。目标负责人须为有效工作区成员，在团队目标中也须是目标团队成员。每次写操作重新校验成员、角色、目标范围和关联对象。公司目标的创建与管理限专项管理员。已存关联对象被归档或权限被撤销时，隐藏关联详情，保留授权可见目标的历史。跨工作区关联一律拒绝。

| 调用者 | 公司目标 | 团队目标 | 个人目标 |
|---|---|---|---|
| OKR 读者 | 读 | 成员可读所属团队 | 本人可读，团队共享后所属团队成员可读 |
| OKR 写者 | 仅负责人可更新 KR，创建与结案走专项管理员 | 团队负责人或团队管理员可创建、更新、结案 | 本人创建、更新、结案 |
| OKR 专项管理员 | 管理本工作区目标和团队 | 管理本工作区团队目标 | 管理本工作区个人目标，权限和访问记录可追溯 |
| 其他工作区账号 | 拒绝 | 拒绝 | 拒绝 |

创建、启用、编辑、对齐变更、关联变更、更新更正、结案、归档和团队成员变更写现有活动审计。审计读权限独立校验。对未授权访问统一沿用系统的无权限或资源不可见约定。保留期限、个人目标导出权限和删除流程列为 D6 决策，开发前确认。

## 4. 数据与接口草案

以下均为提案。ID 走现有 Snowflake，所有数据库引用字段用 BIGINT，业务日期用 YYYY-MM-DD 字符串交接，时刻统一为 UTC 毫秒。若存在时间审计列，每个 at 列使用相应 by 列，同为 BIGINT NOT NULL DEFAULT 0，0 表示系统，适用于下表和推导 DDL。没有默认值的字段新增时全量提交。权限校验、条件唯一和跨表所属一致性由 SQL 可用约束与事务逻辑共同实现。下面的字段约束是拟定方案，源代码暂无这些模型。

| 拟新增表 | 字段、类型、默认和约束 |
|---|---|
| okr_teams | id（BIGINT 主键），workspace_id（BIGINT 必填），name（VARCHAR(120) 必填），state（VARCHAR(16)，默认 active，active/archived），version（BIGINT，默认 1），created/updated at/by |
| okr_team_members | team_id、user_id（BIGINT 联合主键），workspace_id（BIGINT 必填），team_role（VARCHAR(16)，默认 member，member/manager），state（VARCHAR(16)，默认 active，active/removed），created/updated at/by |
| okr_objectives | id（BIGINT 主键），workspace_id、owner_id（BIGINT 必填），team_id、parent_kr_id（BIGINT，默认 0），scope（VARCHAR(16)，company/team/personal），visibility（VARCHAR(16)，默认 scoped，scoped/team_shared），title（VARCHAR(200) 必填），description（TEXT 必填，空字符串允许），period_kind（VARCHAR(16)，year/quarter/month/week），start_date、end_date（VARCHAR(10) 必填），timezone（VARCHAR(80) 必填），state（VARCHAR(16)，默认 draft），closure_note（TEXT，创建写空），version（BIGINT，默认 1），created/updated/closed/archived at/by |
| okr_key_results | id（BIGINT 主键），workspace_id、objective_id（BIGINT 必填），title（VARCHAR(200) 必填），measure_kind（VARCHAR(16)，increase/decrease/binary），unit（VARCHAR(32) 必填），definition（TEXT 必填），baseline_value、target_value（BIGINT 必填，万分位整数），final_update_id（BIGINT，默认 0），state（VARCHAR(16)，默认 active，active/archived），version（BIGINT，默认 1），created/updated at/by |
| okr_updates | id（BIGINT 主键），workspace_id、key_result_id（BIGINT 必填），actual_value（BIGINT 必填，万分位整数），observation_date（VARCHAR(10) 必填），source（VARCHAR(300) 必填），evidence_url（VARCHAR(2048) 必填，空字符串允许），note（TEXT 必填，空字符串允许），corrects_id（BIGINT，默认 0），client_id（VARCHAR(80) 必填），created at/by |
| okr_delivery_links | workspace_id、key_result_id、target_id（BIGINT 必填），target_kind（VARCHAR(16)，requirement/milestone），active（BIGINT，默认 1，0 或 1），created/updated at/by，联合主键 workspace_id/key_result_id/target_kind/target_id |

目标标题、KR 标题按 Unicode 字数校验 1–200，团队名 1–120，单位 1–32，来源 1–300，描述与说明最多 8,000 字符。证据地址留空或使用长度 1–2048 字节的 http/https 链接，页面作为外链打开。成员关系保留原行，重新加入更新状态。链接解除同步写活动，保留失活行用于重复关联。主索引覆盖工作区、周期、状态、归属、负责人，树按上级 KR 寻找。更新按 KR、统计日期和 ID 排序，审计按创建时间查询。索引中的引用字段用于业务查询，同工作区引用由事务校验。外键与级联策略在 D6 定稿后决定。

### DDL 示例（从上表派生，待评审）

```sql
CREATE TABLE okr_teams (
  id BIGINT PRIMARY KEY, workspace_id BIGINT NOT NULL, name VARCHAR(120) NOT NULL,
  state VARCHAR(16) NOT NULL DEFAULT 'active', version BIGINT NOT NULL DEFAULT 1,
  created_at BIGINT NOT NULL DEFAULT 0, created_by BIGINT NOT NULL DEFAULT 0,
  updated_at BIGINT NOT NULL DEFAULT 0, updated_by BIGINT NOT NULL DEFAULT 0
);
CREATE INDEX okr_teams_ws ON okr_teams(workspace_id,state);
CREATE TABLE okr_team_members (
  team_id BIGINT NOT NULL, user_id BIGINT NOT NULL, workspace_id BIGINT NOT NULL,
  team_role VARCHAR(16) NOT NULL DEFAULT 'member', state VARCHAR(16) NOT NULL DEFAULT 'active',
  created_at BIGINT NOT NULL DEFAULT 0, created_by BIGINT NOT NULL DEFAULT 0,
  updated_at BIGINT NOT NULL DEFAULT 0, updated_by BIGINT NOT NULL DEFAULT 0,
  PRIMARY KEY(team_id,user_id)
);
CREATE INDEX okr_team_members_user ON okr_team_members(workspace_id,user_id,state);
CREATE TABLE okr_objectives (
  id BIGINT PRIMARY KEY, workspace_id BIGINT NOT NULL, owner_id BIGINT NOT NULL,
  team_id BIGINT NOT NULL DEFAULT 0, parent_kr_id BIGINT NOT NULL DEFAULT 0,
  scope VARCHAR(16) NOT NULL, visibility VARCHAR(16) NOT NULL DEFAULT 'scoped',
  title VARCHAR(200) NOT NULL, description TEXT NOT NULL,
  period_kind VARCHAR(16) NOT NULL, start_date VARCHAR(10) NOT NULL,
  end_date VARCHAR(10) NOT NULL, timezone VARCHAR(80) NOT NULL,
  state VARCHAR(16) NOT NULL DEFAULT 'draft', closure_note TEXT NOT NULL,
  version BIGINT NOT NULL DEFAULT 1,
  created_at BIGINT NOT NULL DEFAULT 0, created_by BIGINT NOT NULL DEFAULT 0,
  updated_at BIGINT NOT NULL DEFAULT 0, updated_by BIGINT NOT NULL DEFAULT 0,
  closed_at BIGINT NOT NULL DEFAULT 0, closed_by BIGINT NOT NULL DEFAULT 0,
  archived_at BIGINT NOT NULL DEFAULT 0, archived_by BIGINT NOT NULL DEFAULT 0
);
CREATE INDEX okr_objectives_period ON okr_objectives(workspace_id,state,scope,period_kind,start_date);
CREATE INDEX okr_objectives_owner ON okr_objectives(workspace_id,owner_id,state);
CREATE INDEX okr_objectives_team ON okr_objectives(workspace_id,team_id,state);
CREATE INDEX okr_objectives_parent ON okr_objectives(workspace_id,parent_kr_id,id);
CREATE TABLE okr_key_results (
  id BIGINT PRIMARY KEY, workspace_id BIGINT NOT NULL, objective_id BIGINT NOT NULL,
  title VARCHAR(200) NOT NULL, measure_kind VARCHAR(16) NOT NULL, unit VARCHAR(32) NOT NULL,
  definition TEXT NOT NULL, baseline_value BIGINT NOT NULL, target_value BIGINT NOT NULL,
  final_update_id BIGINT NOT NULL DEFAULT 0, state VARCHAR(16) NOT NULL DEFAULT 'active',
  version BIGINT NOT NULL DEFAULT 1,
  created_at BIGINT NOT NULL DEFAULT 0, created_by BIGINT NOT NULL DEFAULT 0,
  updated_at BIGINT NOT NULL DEFAULT 0, updated_by BIGINT NOT NULL DEFAULT 0
);
CREATE INDEX okr_key_results_objective ON okr_key_results(workspace_id,objective_id,state);
CREATE TABLE okr_updates (
  id BIGINT PRIMARY KEY, workspace_id BIGINT NOT NULL, key_result_id BIGINT NOT NULL,
  actual_value BIGINT NOT NULL, observation_date VARCHAR(10) NOT NULL,
  source VARCHAR(300) NOT NULL, evidence_url VARCHAR(2048) NOT NULL, note TEXT NOT NULL,
  corrects_id BIGINT NOT NULL DEFAULT 0, client_id VARCHAR(80) NOT NULL,
  created_at BIGINT NOT NULL DEFAULT 0, created_by BIGINT NOT NULL DEFAULT 0
);
CREATE INDEX okr_updates_history ON okr_updates(workspace_id,key_result_id,observation_date,id);
CREATE INDEX okr_updates_correction ON okr_updates(workspace_id,key_result_id,corrects_id);
CREATE UNIQUE INDEX okr_updates_client ON okr_updates(workspace_id,key_result_id,client_id);
CREATE TABLE okr_delivery_links (
  workspace_id BIGINT NOT NULL, key_result_id BIGINT NOT NULL,
  target_id BIGINT NOT NULL, target_kind VARCHAR(16) NOT NULL, active BIGINT NOT NULL DEFAULT 1,
  created_at BIGINT NOT NULL DEFAULT 0, created_by BIGINT NOT NULL DEFAULT 0,
  updated_at BIGINT NOT NULL DEFAULT 0, updated_by BIGINT NOT NULL DEFAULT 0,
  PRIMARY KEY(workspace_id,key_result_id,target_kind,target_id)
);
CREATE INDEX okr_delivery_links_target ON okr_delivery_links(workspace_id,target_kind,target_id,active);
```

拟用统一迁移框架生成 SQLite、PostgreSQL、MySQL 各自 DDL。以同一事务内查找校验处理条件唯一、更正链和同工作区引用。旧版本读取旧数据表，回退应用时保留新增数据表。正式的物理 Down、数据保留期限和备份流程在 D6 批准后定稿，在隔离数据库验证后再安排环境迁移。现有 work_items、里程碑、版本/迭代的字段和已有迁移均为本期兼容基线。

| 资源 | 拟定接口和职责，均位于工作区 API 下 |
|---|---|
| 团队 | `GET/POST /okr-teams`、`GET/PATCH /okr-teams/{id}`、`GET/PUT /okr-teams/{id}/members`。成员替换带版本，增删写审计 |
| 目标 | `GET/POST /okr-objectives`、`GET/PATCH /okr-objectives/{id}`、`POST /okr-objectives/{id}/transitions`。移动对齐边使用版本化 PATCH |
| 树 | `GET /okr-objectives` 复用列表过滤及分页。根查询排除用户有权看且处于当前可见结果集的上级。展开通过 parent_kr_id 过滤，需具备上级读取权限 |
| KR | `GET/POST /okr-objectives/{id}/key-results`、`PATCH /okr-objectives/{id}/key-results/{kr}`。新增、编辑和归档在目标版本约束下完成 |
| 更新与交付 | `GET/POST /okr-key-results/{id}/updates`、`GET/POST /okr-key-results/{id}/delivery-links`、`DELETE /okr-key-results/{id}/delivery-links/{kind}/{target}`。更新历史仅追加，可更正 |

## 5. 页面评审

### 5.1 页面、模式与异常

| 页面/功能 | 入口、动作与字段联动 | 全状态、权限与记录 |
|---|---|---|
| 目标列表 | 规划→OKR，按归属、周期、团队、负责人、状态筛选。新建从列表进入统一表单 | 默认分页展示当前周期。空态给清空筛选或新建入口。加载骨架、错误可重试、无权限与找不到沿用现有样式。长标题可展开，0 个 KR 显示空态，无数据不显示百分比 |
| 对齐树 | 同页选「对齐树」，按需展开，详情里选择有权限的上级 KR。移动前显示旧父和新父 | 展开加载、空节点、单分支错误重试、未授权节点隐藏。完整路径仅包含可见节点。移除关联可逆并写审计 |
| 目标/KR 详情 | 查看和编辑模式，负责人和归属联动，团队角色校验。周期选类再选锚点，展示推导范围。给出启用、结案、归档入口 | 不合法状态按钮不可用，越权 API 独立拦截。结案/归档需确认并说明，失败保留表单数据。长标题和最大更新列表可读 |
| KR 更新与交付关联 | 输入实测值、统计日期、来源和链接，提交前可预看计算。从授权列表选择里程碑或需求，显示已有链接 | 支持无数据、0、负数、最大合法数、相同日期并发、超额、退步、来源缺失和证据链接错误。更正保留历史。关联缺失显示状态或按权限隐去 |
| 团队设置 | 专项管理员进入工作区 OKR 团队设置，新增、编辑、归档团队、维护成员；成员候选来自工作区 | 无团队时指导管理员创建，成员退出后按权限隐藏旧关联。禁止未授权写入，操作记录可追踪 |

文案复用现有设计系统、术语和统一表单。新增 i18n 键随实现交付 zh-CN、en-US、ms-MY，经语言核对后发布。页面状态和响应式布局通过浏览器实测及截图核对，按 §6 的验收用例编号追踪。预留马来语长文案、空态和动态行高。

| 设备 | 布局重排与操作 | 数据、滚动、安全区 |
|---|---|---|
| Desktop ≥1200 | 左侧筛选和主视图，详情抽屉。树与列表切换，鼠标和键盘可操作 | 列表从 main 保持高度，页脚贴底，数据区滚动。层级按需展开，焦点可见 |
| Pad 768–1199 | 筛选可折叠，工具条换行，详情单列或双列。触控目标 ≥44 px | 列表可在具名容器滚动，保留标题和核心操作。横竖屏筛选保留 |
| Phone 320–767 | 单列卡片和全屏详情，轻量树按层钻取或折叠。选择器与操作面板用现有移动组件 | 无整页横向滚动。长文案换行，底部避安全区和键盘。关闭详情返回原筛选与滚动位置 |

### 5.2 评审维度与当前结论

| 维度 | 评审记录 |
|---|---|
| 事实与新提案 | §1 列出已验证的项目依据，§2 和 §4 逐项描述新增假设 |
| 灰度策略 | 建议用工作区现有功能开关或权限显式启用。是否需要新旗标待入口评审，初试只启用验收工作区 |
| 状态闭环、模式差异、字段联动、状态操作、校验 | §3 与 §5.1 |
| 操作、追溯、删除保留 | 保留历史以及原因，专项权限审计。D6 的保留与审批待决 |
| 权限与隔离 | §3.4。租户边界是工作区。门店级不适用 |
| 计算、数据模型、时间审计、索引与 SQL | §3.2 与 §4。当前无执行过的 DDL |
| 配置来源 | 周期类型和指标类型为代码固定枚举。团队、目标及各实测由授权用户维护。时区继承工作区配置并在目标保存时固定 |
| 多语言与响应式 | §5.1。按译文、浏览器截图和各尺寸的实测记录验收 |
| 历史数据与版本 | 新增模型，兼容原有查询和链接。旧目标保留于原表。回滚见 §4 |
| 三方与核心影响 | 无必要外部依赖。导航、权限目录、协作关联和工作区时区读路径受影响 |
| 逻辑冲突 | 交付目标和 OKR 名称、统计语义、列表入口需要区分。权限 D2 与树隐藏规则必须一起验收 |
| 可测性与追踪 | §6 每个用例给出期望结果。通过页面入口和浏览器验收脚本定位 |
| 模糊描述 | 规则按当前建议给出可判定结果，D1–D6 列明待决，不用默认规则替用户确认 |

## 6. 开发顺序与验收

直接方式规划。后端权限和前端视图能在接口冻结后分别实现，验收由主执行者收口。预期修改路径包括协作服务、实体定义、新增迁移和锁、导航和路由、统一 i18n 目录、协作 OKR 页面及验收脚本。已有发布迁移只读。修改后的文件清单应在确认 API 和页面稿后锁定。

| 阶段 | 产出 | 退出条件 |
|---|---|---|
| 0 定稿 | D1–D6、导航草图、三尺寸状态映射、字段与 API 冻结 | 用户同意开工，未决的权限、周期、结案与历史策略得到书面决定 |
| 1 模型与权限 | 新迁移、角色能力、团队与目标/KR API | 三库测试、隔离演练、同角色与跨工作区访问验证 |
| 2 计算与更新 | 精确计算、更新与更正、幂等、结案、审计 | 数值、缺测、并发、时间边界、写入权限验收 |
| 3 体验和关联 | 目标列表、树、详情、里程碑/需求关联、历史入口 | 三种尺寸走通核心流程，§5.1 中的正常、空态、加载、错误、权限和极端值有截图和自动化断言 |
| 4 验收和试点 | 真实浏览器、集群与升级、指标复盘样本 | 强制用例通过，遗留问题与未验证环境有清单 |

| AC | 可执行测试与预期 | 设计映射 |
|---|---|---|
| 1 目标和周期 | 公司年→团队季→个人周对齐成功。尝试自指、环、跨工作区和子周期起点越界均失败，检查数据未改变。测试 ISO 跨年周和时区切换 | 目标新建 / 对齐树 |
| 2 准确计算 | 基线 94、目标 98，提交 96→50%，95→25%，97.5→87.5% 未达成。验证 0、负值、超额、目标=基线、降低型、二元型和暂无数据 | KR 详情 / 更新 |
| 3 权限 | 同角色不同团队 A/B、同团队不同个人、不同工作区和低权限用户按 ID 检查列表、树、计数、详情、更新、关联、审计。无授权对象无数据泄露 | 可见、不可见、失权状态 |
| 4 真实流程 | 创建目标→录入 KR→关联里程碑→完成发版→KR 保持实测→更正→结案。历史可追溯，结案后写入返回冲突 | 详情 / 关联 / 结案 / 历史 |
| 5 多端多语言 | Desktop 1440、Pad 900、Phone 390 和 320。逐个验证权限空态、重试、长马来语、200+ 条分页、深链、键盘和回退 | 各视图代表屏 |
| 6 数据与集群 | SQLite、PostgreSQL、MySQL 从发布基线升级。两节点并发更正或移动不能同时成功；重启后更新幂等，Snowflake ID 无冲突，UTC 审计与业务日可核对 | API 与数据库证据 |
| 7 兼容 | 原目标的链接、详情、上级关系、里程碑/迭代和总览仍可访问，受影响的所有列表跑 `e2e/shell/test-list-fill-ui.mjs` | 历史入口与列表 |

实施后运行 `cargo check --workspace`、相关 Rust 测试与迁移锁检查、`npm run typecheck`、`npm run build`、协作 Vitest、真实服务端 Chromium 及多库、多节点重试验收。每个 AC 保存记录和证据路径。评审阶段这些结果均为 NOT_RUN。

## 7. 本轮评审意见

用户已授权实施。页面验收以 §6 的用例、真实浏览器实测和截图为依据。实际验证结果及剩余事项见根目录 `MEMORY.md` 的 Collaboration goals 条目。
