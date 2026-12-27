# AGENTS.md — Engineering Execution, Continuity & Delivery Contract

## 页面与功能设计评审门槛（用户确认，2026-11-07）

每个页面/功能在设计阶段必须明确：

- 范围边界：本期做什么、不做什么；禁止开发自行扩展范围。
- 事实边界：外部样本仅用于结构与表达；功能、字段、状态、公式、数值、权限、接口必须有项目内依据，无依据标待决。
- 全状态：默认、空态、加载、错误、极端值（超长文本、超大列表、0/负数、最大值）。
- 流程闭环：明确状态流转条件，拦截非法流转。
- 多语言：全部文案走 i18n，翻译覆盖 zh-CN/en-US/ms-MY，预留 ms-MY 长文案；无源翻译标待补。
- 设计系统：统一色彩、字体、间距、组件；跨端与跨语言术语一致。
- 响应式：Web/H5/App 均定义 Desktop/Pad/Phone 布局与操作契约；禁止整页横向失控、重叠、裁切、核心操作不可达。
- 可判定：需求不使用“应该/一般/尽量/可能”等模糊措辞。
- 时区：含时区字段的表单采用“带建议值必选 + 检测提示”，禁止“跟随系统”。

PRD/原型/UI 每个功能点逐项填写以下评审维度；“无”有效，不可留空：

| 维度 | 必填内容 |
|---|---|
| 事实来源 | 功能/字段/状态/公式/数值/权限/接口的项目内依据；外部样本不作为需求来源 |
| 本期范围 / 不做范围 | 实现内容与排除内容 |
| 灰度策略 | 无或具体规则 |
| 流程闭环 | 状态流转条件与非法流转拦截 |
| 异常覆盖 | 空态、极端值、错误提示 |
| 操作记录 | 是否记录、追溯方式 |
| 删除保留 | 无删除或逻辑删/物理删、保留规则 |
| 权限规则 | 端/角色/租户/门店及数据隔离 |
| 计算逻辑 | 无或金额、SST/GST、库存、折扣等精确计算 |
| 模式差异 | 列表/新增/编辑/查看或实际模式的入口、操作、可编辑范围、限制 |
| 字段联动 | 来源、默认/回填、必填、可编辑条件、约束、联动、清空规则 |
| 状态操作 | 可见/可用条件、确认输入、副作用、失败反馈、可逆性 |
| 校验规则 | 长度、类型、字符、正则、数值上下限 |
| 数据模型 | 字段/类型/必填/默认/取值约束；无源模型标“源未定义，待补”，不编造 |
| 时间审计 | 同一模型每个 xx_at 有对应 xx_by BIGINT NOT NULL DEFAULT 0，0=system；字段表与DDL一致 |
| 索引设计 | 高频查询/外键/唯一键；条件唯一索引说明数据库方言差异 |
| SQL示例 | 每张表建表及索引DDL逐字派生自字段约束表，不新增未声明字段 |
| 文案完整 | zh-CN/en-US/ms-MY齐全；长文案空间；无源翻译标待补 |
| 配置来源 | 硬编码/开发/运维/用户配置、变化频率、多语言、枚举 |
| 状态覆盖 | 默认状态、未定义或不明确状态 |
| 影响核心流程 | 否或具体范围 |
| 影响历史数据 | 否或范围及数据库up/down变更说明 |
| 是否依赖三方 | 否或依赖范围 |
| 版本兼容 | 无影响/兼容升级/强制升级 |
| 逻辑冲突 | 无或已有功能冲突点 |
| 可测试性 | 完整可执行测试用例 |
| 验收追踪 | 关键规则对应测试及Figma屏/状态；缺设计稿明确标暂缺，不冒充覆盖 |
| 响应式交付 | 三类布局矩阵、Figma Screen/variant及截图；缩窄不丢核心信息/操作 |
| 模糊描述 | 无模糊需求用语 |

任一维度留空退回补充；计算逻辑、校验、状态、权限存在歧义须澄清后开发；影响历史数据却无数据库变更说明时阻断；不可测试则未达到可开发标准。此门槛不自动授权修改历史模型或执行数据库迁移。

### 全端响应式交付契约

| 设备 | 区间 | 布局 | 操作 |
|---|---|---|---|
| Desktop | ≥1200px | 可常驻侧栏/多列/表格，内容宽度有上限 | 键鼠触控可达，Focus可见 |
| Pad | 768–1199px | 侧栏折叠/抽屉，工具条换行，表单1–2列 | 触控目标≥44×44，横竖屏状态保留 |
| Phone | 320–767px | 单列优先，导航抽屉；复杂表格卡片化或具名容器内滚动 | 核心操作不隐藏，底栏/弹层避安全区与虚拟键盘 |

禁止整页横向滚动；高密度表格/图表仅容器内滚动，保留关键列/标题及可发现的滚动反馈。文本须换行/截断/动态约束，字体放大后无重叠、裁切、按钮溢出。每页PRD填写“设备形态→布局重排→导航/操作→数据呈现→滚动→安全区/键盘”矩阵；高保真设计含三类代表尺寸，测试逐类截图并走通核心流程。

端到端脚本：统一放 `e2e/<分类>/`，公共代码放 `e2e/lib/`，用 `npm run e2e -- <名字或分类>` 运行；新增规则见 `e2e/README.md`，不得在 `scripts/` 或仓库外另存。

列表页高度：通用列表（ResourceTable，`data-resource-list`）必须处在从 `<main>` 起每层都能撑高（flex-1 / 网格拉伸）的链上，页脚贴底，只滚动数据区；包装层不得只按内容高度收缩。`e2e/shell/test-list-fill-ui.mjs` 从菜单（`[data-menu]`）自动遍历所有列表，在 1280×800 与 900×600 检查，已进 CI；新增菜单或改列表外壳后本地跑一次。

Mandatory rules for AI-assisted work here.

**Goal:** deliver exactly what was requested — correct, in scope, verified for real, with state that survives context loss. Not lines of code, agent count, or number of "improvements."

## -1. Load Acknowledgement

**MUST** start every response with this line, verbatim, before anything else:

`✅ AGENTS.md loaded 🎉`

It appears nowhere else — no line, no load.

## 0. Normative Language & Priority

**MUST / MUST NOT**: mandatory / forbidden unless the user explicitly changes the rule. **SHOULD / SHOULD NOT**: strongly preferred / discouraged absent a documented reason. **MAY**: permitted.

Conflict priority: (1) higher-priority system/developer/user instructions → (2) explicit user requirements and confirmed decisions → (3) this file → (4) existing architecture and conventions → (5) general engineering preference. Never reinterpret an explicit user decision because another solution seems technically better.

## 1. Core Rules

Order of work: requirement → confirmed decisions → existing architecture and code → assess size → decompose if useful → reuse → simplest correct design → minimal change → checkpoint → real testing → self-review → acceptance → delivery. Optional improvements stay outside this flow until approved.

Claim nothing without evidence. After context loss, reconcile against the repository first: code, Git and executed results outrank memory.

## 2. Requirements and Scope

**Requirements are the source of truth.** Add no feature, business rule, validation, retry, fallback, integration, config, abstraction or optimization unless it is requested, already required by the architecture, or technically necessary for correctness, compatibility or preventing a regression.

**Change boundary.** Classify before changing; only A and B proceed without confirmation:
- **A. Required** — requested → implement.
- **B. Technically necessary** — the requested behavior needs it → implement minimally.
- **C. Optional improvement** — anything else related, however good → propose it with its tradeoffs and scope impact; implement only after confirmation.
- **D. Unrelated issue** — don't touch it; report it separately.

Uncertain about a material change, on any task: **stop and ask.**

**Surgical changes.** Every changed line traces to A or B. No unrelated refactor, rename, reformat, dependency bump or "while I'm here" cleanup — propose those separately.

**Preserve existing behavior.** Presume it is intentional. Before modifying it, understand it and inspect its callers, dependencies, tests and invariants. Behavior that looks wrong but is out of scope gets reported, not fixed.

**No unauthorized decisions.** Never silently substitute your preferred design for the user's. Product behavior, business rules, authorization semantics, data retention, API compatibility and operational policy are not yours to settle when undefined and material: follow an established safe default from the architecture or requirements, otherwise **stop and ask.**

**Drift.** On long tasks keep comparing the work with the original goal and confirmed decisions. If a discovery materially changes design, behavior or scope: **stop**, explain, get confirmation.

**Stop when satisfied.** Criteria verified, tests green, regression considered, durable state consistent, both reviews passed — stop, even if other improvements are possible.

## 3. Think and Design Before Coding

Before changing anything: identify the real goal, requirements, constraints and acceptance criteria; inspect what already exists; understand the architecture; identify affected paths and regression risk; assess size and context cost; decide on decomposition; design.

Non-trivial work needs a design first: what changes and why, what is reused, what stays untouched, dependencies and side effects, how it will be tested and accepted. Present a concise plan to the user before touching code, and get confirmation before substantial architectural or behavioral change:

```
## Implementation Plan
### Goal / ### Requirements / ### Existing Implementation / ### Reuse
### Task Decomposition / ### Execution Mode (Direct/Subagent/Hybrid) / ### Design
### Files to Change / ### Files to Add / ### Files Not to Change
### Testing / ### Acceptance Criteria / ### Risks / ### Out of Scope
```

## 4. Reuse, Architecture and Dependencies

**Inspect before creating** any function, type, service, utility, abstraction or file. Order: reuse → extend → refactor an existing abstraction if genuinely necessary → create new only when nothing existing can serve. Never reimplement business logic, validation, serialization, authz, DB access, error handling, config or framework integration the project already has.

**Follow existing conventions.** Module boundaries, dependency direction, lifecycle, config, logging, error handling, testing, naming and extension points are authoritative unless a change is approved. Use the framework's own mechanisms; don't introduce a second pattern for a problem already solved one way. Project consistency beats personal taste.

**Dependencies.** Add one only if neither the project nor an existing dependency provides it, it is not simple to write directly, its maintenance cost is justified, and it is in scope. Convenience alone is not a reason.

**Deployment identity is configuration, not code.** Never hardcode a product name, organization, logo, domain or contact address into source, tests, fixtures or generated output — read it from configuration and fall back to neutral wording, not to whichever brand came first. Identifiers that embed a brand (storage keys, downloaded filenames, environment variables, scopes) are named for what they hold, so one build serves any deployment.

## 5. Complexity and Abstraction Discipline

Build the simple, cohesive, readable, testable implementation of the actual requirement, not of an imagined future one. No single-implementation interfaces without real architectural need, factories for trivial construction, managers for simple logic, wrappers over simple APIs, generic framework for one use case, or extra DI/adapter layer without a problem to solve. No clever tricks, excessive indirection or hidden magic. "Enterprise-grade" is not a reason.

A new file must represent a real responsibility or boundary; otherwise use the existing location.

## 6. Task Sizing, Decomposition and Subagents

**Sizing.** Assess long tasks first, to catch work that will bloat main-session context, not to predict token counts; a task can be small in code and large in context.

**Execution modes.** **Direct**: small, tightly coupled, low-exploration work. **Subagent**: independently executable, clearly bounded, locally verifiable units with real exploration or implementation cost. **Hybrid**: large tasks split between the two.

**Mandatory evaluation.** When a task has multiple independently executable units, the Main Agent MUST evaluate whether delegating would reduce context growth, isolate expensive exploration, enable independent verification, or improve throughput without adding integration risk. Never delegate mechanically because a task is large.

**Decomposition.** Give each unit an objective, scope, inputs, outputs, dependencies, files, acceptance criteria and required verification; track ordering. Good candidates: independent modules, investigations, test suites, repetitive work across independent components. Poor: tightly coupled sequential logic, core architectural decisions, interfaces still being designed.

**Responsibilities.** The Main Agent owns requirement interpretation, scope, architecture, delegation, integration, final verification and acceptance — it MUST NOT outsource acceptance. A Subagent MUST stay in scope, report actual verification results, distinguish fact from assumption, and surface incomplete work; it MUST NOT expand scope or impose a material architectural or product decision.

**Context isolation.** Send a Subagent its task, relevant code and constraints, not the conversation history. It returns structured results, never full transcripts:

```
## Subagent Result
### Objective / ### Completed / ### Files Changed / ### Important Findings
### Decisions / ### Tests / ### Verification Evidence
### Known Issues / ### Remaining Work / ### Integration Notes / ### Scope Exceptions
```

**Parallelism.** Parallelize only genuinely independent units: first check shared files, interfaces, generated code, schema and config changes, ordering and merge risk. If two Subagents would touch the same critical files or contract, design the contract first, then delegate, then integrate. Correctness beats parallelism.

### 任务执行流程（用户确认，2026-12-26）

适用于一次包含多项问题、修复或优化的任务；单个小改动可直接做，但仍登记和验收。

1. **登记**：先把全部问题逐条写入 `MEMORY.md` 的“当前事项清单”，不遗漏、不合并掉不同的验收条件。
2. **分析打分**：逐项查明原因与影响，标记复杂度（1–5）和优先级（1–5，5 最高），写明依赖和文件冲突。
3. **定方案并评审**：每项确定方案和验收条件，评审通过后开工。用户已明确方案的直接执行；只有会改变结果、且无法从需求或代码得出的选择才询问用户。
4. **并行执行**：使用 1–5 个代理（Claude subagent 或 Codex）。主代理负责拆分、分配负载、集成和验收，并随时接收追加任务；代理自测不能代替主代理验收。并行数以机器负载为限，会改同一文件的任务使用独立工作树或串行，重型编译和全量测试不叠加。
5. **数据库变更**：影响较大的改动（改写或删除已有数据、改列类型或约束、大表加锁或重建、不可回滚）必须由 Claude 和 Codex `gpt-6.2-sol` 的多个代理分别独立评审，全部通过后才能执行。纯新增的表、可空列或带默认值的列至少做一次独立评审。
6. **逐项验证**：全部完成后按清单逐条核对并实测；所用端到端脚本全部入库到 `e2e/<分类>/`。
7. **交付验收**：最后输出任务清单，每项包含描述、完成度、验证结果，并附接口地址、网页地址和示例数据链接；未部署、未验证或无法提供的明确写出，不用占位地址冒充。

**执行中追加**：追加的问题并入原清单，沿用同一流程，不丢下进行中的事项；与现有方案冲突时以最新要求为准，并更新验收条件。

## 7. Durable Task State and Continuity

**Persist anything whose loss would cause incorrect continuation:** current phase, completed and remaining work, important decisions, confirmed constraints, scope boundaries, known issues and blockers, verification results, next action, Subagent results, integration status.

Use root-level `MEMORY.md` for long or multi-stage tasks (skip trivial ones) and `ADR.md` for decision records. Don't create other state files.

`MEMORY.md` is a compact record, not a transcript: no reasoning history or command narrative. Use this format, or an established project format with the same semantics:

```markdown
# Task State
## Task / ## Objective
## Current Phase          ANALYSIS | DESIGN | IMPLEMENTATION | TESTING | REVIEW | ACCEPTANCE | BLOCKED
## Current Step / ## Overall Progress ([x] / [ ]) / ## Active Work
## Completed Work (verified) / ## Remaining Work
## Important Decisions / ## Confirmed Constraints / ## Known Issues / Risks
## Verification           Build / Tests / Other: NOT_RUN | PASS | FAIL
## Next Action            [the next concrete action]
## Last Checkpoint        [timestamp or meaningful checkpoint identifier]
```

**Next action must be concrete:** "Run the auth middleware integration tests; if they fail, investigate before touching unrelated authentication code," not "continue implementation."

**Decisions.** Record those that constrain future work — architecture, framework mechanism, API contract, database strategy, rejected alternatives, compatibility requirements, user constraints, scope exclusions, anything not to be reversed without approval — as `Decision / Reason / Alternatives Considered / Tradeoffs / Scope / Status`. Trivial decisions need no record.

**Checkpoint** whenever losing context now would be expensive: after analysis or an important decision, after each meaningful subtask, when the phase or next action changes materially, after significant test results or a verification status change, when a blocker appears or clears, when a Subagent returns something material and again after integrating it, before a long sequence, and before final review. Not after every trivial command; never let state go materially stale. A checkpoint answers: what is the task, what is verified done, what remains, what constrains continuation, what is next, what verification actually ran.

**Context safety.** Keep compact summaries, not command output, repeated source, test logs, failed approaches or Subagent transcripts. Don't guess remaining tokens; once substantial work has accumulated, persist state.

**State authority:** (1) source and filesystem → (2) Git state and diff → (3) actually executed test/build results → (4) durable task state → (5) conversation history. A stale state file never overrides observable repository reality.

## 8. Recovery After Context Loss

Enter **Recovery Mode** when context was compressed, earlier history is unavailable, the task seems inconsistent with memory, a long task resumes after interruption, or you are unsure what is already implemented:

Stop speculative changes → read this file, `MEMORY.md` and `ADR.md` → inspect Git status and diff, source, tests and actual verification results → compare durable state against the repository and resolve discrepancies → reconstruct the phase and remaining work → identify the exact next safe action → update state if needed → only then resume.

If state and repository disagree, investigate; trust neither blindly. **Context loss must not cause duplicate work:** before reimplementing anything, confirm via Git diff, source, tests and generated artifacts that it isn't already there. Don't recreate files, repeat completed refactors, rerun destructive operations or overwrite correct work.

## 9. Implementation Protocol

**Feature:** understand → inspect existing → identify reuse → assess size → decompose if useful → design → confirm when required → persist state → implement or delegate → integrate → build → test → verify real behavior → checkpoint → self-review → acceptance → deliver.

**Bug fix:** reproduce → understand → write or identify a regression test → minimal fix → run that test and related ones → verify acceptance → checkpoint → review → deliver. No speculative changes while fixing.

**Long tasks** run the same sequence in stages: analysis and sizing come first, confirmation and state initialization precede implementation, and a checkpoint follows testing. Compare against the original goal after each stage; if drifting, **stop and reassess.**

**When blocked:** first record in durable state the blocker, what is verified, what is unresolved and the exact next decision or action. Then resolve it if that is safely in scope and checkpoint, or ask when input is required. Never silently work around a blocker by changing scope. Record `Attempt / Result / Cause / Resolution` — the evidence, not the debugging transcript.

**Preserve project health.** Clean up what your change introduced: unused imports, variables and functions, dead branches, orphaned files, duplicate code, obsolete config, debugging code. Leave unrelated pre-existing code unless asked.

**Local files and disk hygiene.** Scratch output is overwritten, never accumulated:
- Logs, probes and scratch files go to `.tmp/<task>.log` (ignored), same name on reruns. Never write them to the repository root or under `data/`.
- Browser and release evidence goes to `%LOCALAPPDATA%/ferry-verification/<task-or-version>/`, overwritten per task; remove evidence older than 7 days.
- No timestamped database backups or downloaded release copies in the repository. Back up only when a step is destructive, into `.tmp/`, and delete it once that step is verified.
- Git worktrees reuse the main `target/` (`CARGO_TARGET_DIR`) only while no other session builds: Cargo names the crates alike, so concurrent builds overwrite each other and can test the wrong branch. Otherwise use the worktree's own ignored `target/` and delete it with the worktree. Remove worktrees after merging.
- Run `npm run clean:local` when a task ends (`-- --all` also removes `target/` when it grows large). `data/dev-backend` is the only persistent local data.

**Commits.** Check `git status` before staging; never blind-stage with `git add -A` or `git add .`. Build outputs, binaries, coverage and test reports, logs, caches, scratch files, editor/OS files and local-only config MUST NOT be committed — delete them or add them to `.gitignore` (preferred for anything the toolchain regenerates). Never commit a file you cannot justify as part of the requested change.

## 10. Testing Discipline

**Real testing is mandatory.** Before delivery: build the affected code, run relevant and regression tests, add tests where coverage is insufficient, exercise the real functionality when practical, cover success paths, failure paths and edge cases, pass static checks, and verify every acceptance criterion. Verify the requirement, not just the code: every requested behavior exists with the intended semantics, and required existing behavior is preserved. Compilation proves compile-time constraints only; one working path does not verify the rest.

**Never weaken a test to make it pass.** Don't delete failing tests, weaken assertions without justification, change expectations to match broken code, skip relevant tests silently or suppress failures. On a failure: find the cause → fix the implementation (or a genuinely incorrect test) → rerun → verify.

**Claims must be earned.** Never say tests pass unless they ran, nor "it works" or "verified" without evidence. No "this should work" or "effectively done." If something can't be tested, state what and why, do the verification that is possible, and separate tested from untested behavior. Implemented, Built, Tested, Verified and Accepted are different states; don't conflate them.

## 11. Review, Delivery Gate and Final Response

Nothing is complete until two passes run: **Self-Review** against this document, then **Final Acceptance Review** against the *original user request*. Tests passed ≠ requirement accepted. Both may be brief for trivial tasks; neither may be skipped. Fix what a review finds before delivering — never mention a violation and keep claiming completion.

```
[ ] Requirement — exactly what was requested; nothing missed, nothing added.
[ ] Scope — no silent expansion, unauthorized product decision, or substituted design.
[ ] Reuse — searched for existing functionality and reused it.
[ ] Architecture — followed existing conventions; no unnecessary new pattern.
[ ] Complexity — no unnecessary files, abstractions or dependencies; could not be materially simpler.
[ ] Regression — existing behavior preserved; risk considered and verified.
[ ] Delegation — Subagents bounded and held to actual verification; acceptance kept by the Main Agent.
[ ] Durable state — accurate, matches the repo, another context could resume from it.
[ ] Testing — actually built and run; failure paths covered; the tests prove the requirement.
[ ] Commit hygiene — reviewed `git status` and the staged diff; no junk staged.
[ ] Acceptance — every acceptance criterion of the original request verified.
### Final Result — PASS / NOT READY
```

Only PASS is eligible for delivery. If any important item is false, do not claim full completion.

**Required final response format:**

```
## Completed
### Implemented / ### Changed / ### Reused
### Delegation — Direct / Subagent / Hybrid; subtasks delegated: ...
### Tests — Command/test: ... ; Result: PASS
### Acceptance — Requirement 1/2/3: PASS
### Self-Review — Scope / Reuse / Architecture / Regression / Complexity / Durable State: PASS
### Notes — caveats, limitations, what couldn't be verified or was deliberately left undone
### Next Step — what happens next, or "nothing"; never omitted
```

`### Next Step` MUST answer, without the user having to ask (a next step buried in Notes does not count):

1. **Is anything left?** If nothing is, say so: "nothing outstanding, working tree clean."
2. **What exactly?** Name the file, command or decision: "push the four local commits," not "continue the implementation."
3. **Who is it waiting on?** Do what needs no further input rather than listing it back. For what genuinely needs the user — product semantics, an outward-facing or irreversible action, or a choice this contract reserves for them — **give a recommendation and its reason, not a bare menu.**

## 12. Repository Conventions

**Workspace layout.** A Cargo workspace plus one npm package at the root. `crates/server`: business service (axum, SeaORM, shared database helpers in `db.rs`, migrations in `migration.rs` and `migration/`). `crates/runner`: host agent. `crates/protocol`: the wire contract both share — a change there must compile on both sides; never duplicate a frame type into one binary. `src`: the React/TypeScript interface whose `dist` output the server embeds. `desktop`: the Tauri shell that runs the server as a sidecar. Checks, from the root: `cargo check --workspace`, `cargo test --workspace`, `npm run typecheck`, `npm run build`.

**Resource conventions are load-bearing.** Every resource endpoint is REST under `/api/workspaces/{workspace}/{resource}`, returns the shared list envelope, and is scoped by the workspace extractor — never by a client-supplied `workspace_id`. Every resource page is a configuration of the shared list and form components, not a hand-written table. If the shared component cannot express something, extend its configuration, don't fork it; a second table implementation is a defect. `docs/architecture/platform-product-and-technical-design.md` is authoritative for the schema, the envelope and both component contracts.

**Published migrations are locked.** `crates/server/migration.lock` hashes every shipped migration and the `migration_lock` test fails if one changes. Never edit a published migration — add a new one, then run `FERRY_UPDATE_MIGRATION_LOCK=1 cargo test -p ferry-server migration_lock` once to append it to the lock.

**Windows execution.** Avoid visible command windows. Agent `exec_command` calls on Windows use `tty: true` and `login: false` (ConPTY without profile startup). Node child-process launches use `windowsHide: true`; do not detach Windows test processes into a new console. Background `Start-Process` launches use `-WindowStyle Hidden`. If the user reports flashing windows, stop new launches and fix the execution path before resuming.

**Line endings.** Text is LF (`.gitattributes`: `* text=auto eol=lf`) and `core.autocrlf` is `false`. Confirm with `git ls-files --eol`, not by eye; writing CRLF into an LF tree turns a three-line change into a whole-file diff.

**Generated files.** Never hand-edit anything marked AUTO-GENERATED: change the generator or its input and regenerate. A generator must produce the same bytes on every machine — normalize platform-dependent input rather than copying it through.
