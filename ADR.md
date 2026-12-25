## APPROVED — 1.0 readiness decisions (2026-12-10)
- License: keep PolyForm Noncommercial 1.0.0 (LICENSE.md). Any commercial use needs a separate commercial license from the maintainers; README states how to ask. No license change for 1.0.
- 1.0 stability promise (first scope): data upgrade path from every released version to the next; Runner protocol compatible with the previous minor release (N-1); workspace REST resources under /api/workspaces/{workspace} and personal API tokens. Everything else is documented as experimental until listed here.
- Health and certificate checks connect from the server to any address a member enters, including private networks. Accepted for self-hosted single-organisation deployments; must be documented. A hosted multi-tenant offering would need an address policy first.
- Versioning: alpha releases stay vX.Y.Z-alpha; the 1.0 convergence releases use vX.Y.Z-beta (same shape, no ".n"), then v1.0.0. Stable releases carry no suffix.
- Evidence: reports/deep-acceptance/2026-12-10_102343-ferry-1.0-readiness (round 1 verdict: not ready; S1 DEF-001 stable channel, DEF-002 field-version upgrade).

## APPROVED ? immutable segmented content transport correction (2026-11-21)
- Decision/status: parent confirmed necessary correctness adjustment within user-approved, still UNRELEASED new content format. Content storage v2 uses manifest-FIRST, deterministic immutable segment objects, then immutable authenticated completion marker; no multipart-upload operation and no incomplete MPU ID/paid-parts state exists in the new content path. Legacy vault-v1 single-AEAD objects remain readable; no historical rewrite, schema/config/permission or rollout change.
- Layout: keep64KiB dataAEAD frames with existing Vaultv1 encoding (84bytes fixed sealed-text overhead), asset/child/version/index/kind AAD and authenticated final plaintext chunk-count/length. Each segment contains up to31whole dataframes (less than4MiB ciphertext), first includes formatheader, final includes authenticated finalframe. Empty file has one header+final segment. Manifest authenticates plaintext SHA256/length/chunks plus segment_chunks31, exact segmentcount=max(1,ceil(chunks/31)), exact ciphertextlength, version2 and uniquechildidentity. Segment sizes/keys derive exactly from declared layout; checked arithmetic rejects overflow/invalidlimits/counts.
- Commit/recovery: encode/hash-check locally before publishing manifest, then single atomic Create PUT of each bounded segment at child.part-<16hexindex>. Completion child object authenticates exact ciphertextlength/count/layout after assembled segments fully decrypt/hash-verify. Retry may fill only missing segments of staged/unreferenced/nonpinned asset; existing segments stay immutable and are authenticated together. Presentcorruption/publishedmissing completion failsclosed. GC derives all segmentkeys from authenticated manifest and deletes segments, completion, manifest; no S3LIST or bucket lifecycle requirement.
- Fences/transactions: scoped content acquire_live and renew_live evaluate same databaseclock at atomic SQL execution; unrelated host-time lock API unchanged. Journal preloads immutable packet/source dependencies before writeTX and rechecks node metadata/versions/execution lease insideTX; no bulk packet I/O under SQL writeguard.
- Scope limit: preexisting generic ArtifactStore.upload_file callers outside new content path still use object-store multipart behavior; Drop does not guarantee process-crash MPU cleanup. No new operational policy/permissions claimed. New content path resolves that risk by never creating an MPU.
- Validation required: atomic-only backend rejects multipart/LIST and PUT>4MiB; empty/31frameboundary/multisegment roundtrip, crashpartial immutable retry/GC, tamper/truncation/layoutoverflow/finalauth; strict acquisition after databasewait, SQLheartbeat during slow journal source reads, stale dependency/lease prevention; final>=1GiB real upload/generated/RSS/runtime and independent rereview.

## APPROVED — bounded streaming content assets (2026-11-21)
- Decision/status: user explicitly approved new chunk-authenticated storage and old-server inability to read new objects/direct downgrade limitation. Implement manifest-FIRST design; compatibility gate cleared. Legacyv1reads remain, no historical rewrite/schema/migration.
- Format: immutable authenticated manifest atcanonicalassetkey binds assetidentity/version, uniquechildidentity, plaintextsha256/length/chunkcount. Publishmanifest BEFOREchildmultipart; attachrefs onlyafter complete integrityverification. Child contains bounded64KiB AEADdataframes with asset/child/version/index/kind AAD, then authenticated finalcount+length; rejectorder/truncation/extra data. ReuseVaultAEAD.
- Atomic/recovery: candidateDBmetadata beforeobjectwrites; assetfence serializesstage/GC. Validchildreused. Onlymissingchild ofunreferencedcandidate/nonpinnedasset mayregenerate withfreshnonces underimmutablemanifestidentity; presentcorruption/publishedmissing failsclosed. GC decryptsmanifest anddeletesknownchild thenmain idempotently; no newS3LISTpermission/businessbackendbranch.
- Short transactions: bulk object I/O uses an existing-locks-table owner fence with 60s TTL/10s renewal; renewal rejects expired ownership. Prepared receipts fully verify before caller metadata TX, then renew/check owner and attach references with atomic logical fence release inside TX. GC uses the same asset lock; rollback restores fence until receipt cleanup. No schema or lock-wide policy changes.
- Memory/lifecycle: ownedplaintext/ciphertempfiles, boundedframebuffers; sharedStore stage_reader/stage_file/read_file; multipartupload/generatedcollection/download usefilepaths/streamingresponses. Tempownersclean onerror/cancel. Existingwhole-value read APIs remain forcallers thatneedJSON/bytes, notfiletransport. Legacyv1usesexistingone-shotAEAD readfallback.
- Verification required: legacyfixtures, tamper/reorder/truncate/finalcount/extra bytes, stagedmissingretry/publishedmissing/corruptfailclosed, dedupandGC/cancel; real>=1GiBupload/generatedoutput integrity+RSS; finaldefaultstackfullchecks. No commits/publication untilrootacceptance.

## Resource source-review compatibility corrections (2026-11-21)
- Decision: ordinaryAI provider monitoring/admission retry use sharedworkflowexecutionauthority, nothosts.terminal; actualhostoperationsretainterminalgrant. ExecandAgent require resource-policy-capableRunnerlocally/throughcluster; olderpeersget explicitlocalizedupgrade instead of hidden1secondclamp.
- Decision: newRPCrequestEnvelope advertises reply_acknowledgements=true; absentdefaultsfalse forolderrequesters. NewreplyfragmentsandprogresspulsesrequireACK beforecontinuing, avoidingCoreNATS subscribertry_senddiscard. Legacyrequestersretainonefragmentresponses; largerresponsesreceiveexplicitlocalizedserver-upgradeerror inonefragment. This is protocolcompatibility, notnewquotaauthority.
- Reason/evidence: pinnedasync-nats0.51.0 dropsfullsubscriberqueues; actualcapacity1stalledreceiver/integrity/legacynegotiation testsPASS, cluster7/recovery1 inTemp/resource-final-cluster-6hn3fuyq. Slowprovider/nohost, legacyRunnergate, defaultstackfile-output testsPASS; strengthenedtwo-calladmissiontest rerunpending.
- Tradeoffs/scope: upgradingoldRunner/oldserver isrequired toapplynewresourcepolicy/largereplies. No timerrefactor: reviewerpinnedTokio panicfindingwithdrawn. No authweakening, signatures, businessvalidation, DBmigration orliveconfigchange.
- Streaming candidate (NOTIMPLEMENTED; usercompatibilitygate): existingAEAD boundedorderedframes+authenticatedfinalcount/length; immutableauthenticatedmanifestpublished BEFORE uniquechildcontainerwrite, stagingmetadata/noassetrefs untilverified. Manifestbindsobjectidentity/version/plainhash/size/count, notrandomcipherhash; retryonlymissingchild ofunreferencedstagedasset underexistingassetfence. Validchildreused/corruptpresentorrefdmissingchildfailsclosed. GCreadsmanifestknownchild thenidempotentlydeleteschild/main, avoidingnewS3LISTpermission. Legacyv1readfallback; oldserverscannotreadnewformat, no historicalrewrite/migration. Awaituserformatcompatibilityanswer beforecoding.

## Workflow cancellation guard stack boundary (2026-11-21)
- Decision: while_active is a non-asyncfactory that heap-pins its work before constructing the returned asyncguard. Preserve lifecycle/live workflow authority/cancellation; actualhost operations separately retain hosts.terminal.
- Reason/evidence: source-fresh default-stack Windows file-output regression exited0xc00000fd beforeboxing; same exacttestPASS after. Measured128KiBwork131073bytes, returnedguard3928bytes, Agentexecutionfuture36760bytes. Temp/resource-final-boxing-regression.log.
- Alternatives considered: RUST_MIN_STACK16MiB was diagnostic only and rejected as deliveryfix because productionTokio/defaultCI stacks remainunchanged. No taskspawn or operationretry introduced.
- Tradeoffs/scope: oneheapallocation per monitoredoperation to prevent embedding/copying its asyncstate across callers. No policy/auth/API/schema changes.
- Status: default-stack focusedregressionsPASS; finaldefault-stackfullworkspace/rebuild/runtimegates running.

## Resource policy integration and context budget completion (2026-11-21)
- Decision: integrate unified storage9c916ad without replacing overlapping resource-policy changes; all file operations use the configured backend independent of execution coordination. ResourcePolicy48nullable ceilings remain sole quota authority.
- Reason: optional limits must survive storage integration; fixed workflow input, Git total-deadline/diagnostic byte limits and conversation assembly byte budgets otherwise retain hidden defaults.
- Alternatives considered: copying the entire other worktree or expanding conversation history selection; rejected to preserve dirty source and avoid unrelated continuity design.
- Tradeoffs: missing ceilings permit unbounded totals while transfer chunks/diagnostic drains remain streaming. Existing semantic validation, authorization, per-room latest20context selection and liveness timers remain. Historical selection is pending the separate conversation-continuity review, not proof of unlimited history.
- Scope: approved default-unlimited resources plus same-Agent/two-room regression. No service/data changes, version bumps, migration execution, commit or publication. Six-locale parity follows existing architecture.
- Status: implementation integrated; full root tests and real runtime large-transfer acceptance still pending.

## Default-unlimited resource policy (2026-11-21)
- Decision: administrator-owned platform ResourcePolicy is the only resource ceiling source; null=unlimited, positive integers=configured ceilings. All fields default null, including upgraded installations. Legacy saved values/history remain untouched but do not impose runtime ceilings. User explicitly selected all resource families and clearing old effective limits; task/network duration are separate, preserve network failure detection.
- Reason: users must not receive arbitrary 503s, truncated tool output or abandoned runs merely because normal work exceeds hidden constants. Increasing constants does not deliver unlimited semantics. Chunk sizes, pagination and bounded processing windows are throughput mechanisms, not total quotas; they must backpressure without dropping work.
- Alternatives considered: fixed larger caps and retaining old configured caps rejected by user; unlimited threads/one-buffer whole-file handling rejected as unnecessary implementation of unlimited workload. Keep existing runtime/connection pooling and authenticated protocol validation.
- Scope: Server/Runner/cluster/HTTP/MCP/native output, workflow/sandbox/report/files, platform settings, compatibility and real stress tests. No monetary rules, auth changes, live service restart, deployment identity change or external provider limit changes.
- Compatibility: optional capability and policy snapshot shared contract; old Runner capabilities visibly distinct, no force interrupt. New nullable resource_config schema migration idempotent up/down; no rewrite of immutable definitions/executions. Old clients' legacy fields accepted, no runtime quota authority. Config lowering affects new work, existing tasks drain. Platform singleton lock/audit/version guard reused.
- Design review dimensions (all applicable source-backed):
| Dimension | Contract |
|---|---|
| Fact sources | protocol/agent.rs, protocol/sandbox.rs, server/main.rs, holes/proxy.rs, accounts/platform.rs, Runner/runtime.rs and existing workflow/report/files implementations |
| In/out scope | resource enforcement and responsiveness only; permissions/signatures/business invariants unchanged |
| Rollout | no flag; defaults null; explicit legacy Runner capability |
| Flow/illegal states | null or positive ceiling; configuration saves atomic/version guarded; stop/cancel wakes pending work |
| Exceptions/extremes | no truncation; exact configured boundary; late cancellation, close/reopen and slow consumers tested |
| Audit | reuse platform update activity with before/after resource_limits, no secrets |
| Deletion/retention | no business deletion or history rewrite; existing retention settings unchanged |
| Permissions/isolation | platform Admin changes global policy; workspace scope and ownership unchanged |
| Calculations | checked byte/count arithmetic; no currency calculations |
| Modes | create defaults unlimited; edit/view current explicit values; legacy inputs compatibility-only |
| Fields/defaults/linkage | resource_limits map, each optional positive integer; clear restores null; unit explicit |
| Operations | save existing platform form; failure preserves edits; no in-flight task killed on lowering |
| Validation | positive JS-safe integers or null; invalid type/zero/negative rejected; no arbitrary new ceiling |
| Model | platform_state.resource_config nullable long text; JSON shared typed policy, all None default |
| Time audit | no new xx_at field; existing platform version/actor activity reused |
| Indexes | singleton PK lookup, no new index |
| SQL | additive nullable column derived by existing SeaQuery migration; down protects configured policy |
| Copy/i18n | zh-CN/en-US/ms-MY required, existing translated resources |
| Config source | platform administrator only; no hidden per-module quota constants |
| States | loading/empty/default unlimited/custom/saving/error/legacy Runner explicit |
| Core impact | all listed execution and transport paths; regression gate required |
| History impact | additive schema only; original caps/history retained, ignored as quota source |
| Third parties | no new dependency; actual upstream/OS limits reported honestly |
| Version | shared optional feature, older peers remain identifiable; full behavior requires updated peers |
| Conflicts | new platform policy overrides legacy quotas; heartbeat and semantic validation remain |
| Testability | default exceeds former threshold, configured enforcement, cancellation/stream integrity/heartbeat plus migration/API/UI |
| Acceptance/Figma | Figma absent; three viewport browser screenshots + runtime evidence required, not claimed yet |
| Responsive | Desktop >=1200 grouped form; Pad768..1199 wraps; Phone320..767 single column,44px controls, no page overflow; existing form scrolling/safe-area behavior reused |
| Ambiguity | none; runtime/threadpool windows are implementation backpressure, no request rejection or total-work cap |
- Status: approved design, implementation/test/review pending. No production migration/deployment performed.

## Preview connection bursts wait within the existing request deadline (2026-11-21)
- Decision: retain the existing 32 connections per preview and 128 per host. A new upstream connection waits for capacity within the existing 60-second response deadline instead of immediately failing normal page-module bursts with 503. Notify waiters on connection release and preview close; validate the saved preview again after admission. Never replay a request or evict an existing stream.
- Reason: user-reported ASPEED 8091 preview was reproduced against the real deployed entry. The HTTP/2 browser returned module 503s carrying the platform busy response headers/content length and rendered blank; the same entry over LAN and reduced-concurrency HTTP/1.1 had no module 503s. Local 8091 itself returns 200. This is distinct from the independently observed transient TLS/session setup failures.
- Alternatives considered: increasing/removing active connection limits, disabling HTTP/2 for users, changing live Runner URLs, and automatically retrying application requests. Rejected: they either mask burst admission, change deployment policy, lose resource bounds, or can replay side effects.
- Scope/tradeoffs: reuse the existing connection registry, lifetime guards and request timeout; no dependencies, wire changes, credentials, permissions, database/history changes, UI fields, translations or rollout flag. Waiting adds bounded latency during saturation. Current streams retain their lifetime; closing/revoking and caller cancellation must release or stop waiting without oversubscription.
- Verification/status: implemented; burst and generation regressions observed RED then GREEN; final holes suite 32 PASS. Build, workspace check, frontend checks, formatting and generated catalogue PASS; workspace coverage complete: 1263 passed, 23 existing ignored (two first-run cygpath/PATH failures passed exact-test reruns with Git Bash tools available; remaining workspace invocation PASS). Isolated real Runner/browser HTTP/2 acceptance with actual 8091 target and controlled 250ms delay PASS: 339 responses, no failures/runtime errors, peak active 32, page visually confirmed and Runner online. Final static review PASS. Production remains unchanged; this patch does not claim to fix separately observed transient control TLS resets.

## Application readonly visual parity (2026-11-14)
- Decision: user selected actual app-template edit page 112966795178020864 as visual baseline. Marketplace, templates and deployments retain the same configuration section/field frames and responsive layout in view mode; readonly does not mean replacing fields with unframed prose. Blueprint uses the same renderer, with schema-specific fields only. YAML remains the source representation.
- Reason: user rejected divergent detail layouts and identified the desired existing editor. Preserve that editor's styling rather than impose another historical screenshot design.
- Alternatives considered: historical A/B layouts; rejected as authority once the actual editor URL was selected.
- Tradeoffs: readonly hides editing actions/bindings; values remain copyable/selectable. Template parameter controls keep their positions but are disabled; semantic display conversions and secrets remain intact.
- Scope: frontend visual parity only, no API/schema/data changes or real deployments. Status: user-confirmed design; implemented, tested and updated locally on4291; visual acceptance pending.

## P3 Task 6 coordinator safety (2026-11-13)
- Decision: reuse the Task5 replacement sequence for automatic actions; tick only gathers evidence/records observations and proposes at most one job per deployment. Existing versioned binding claim reserves fences before any destructive stop. Recovery clears a fence and appends unfenced atomically only after a successful ownership-checked stop.
- Reason: reuse existing lifecycle/quorum/lease semantics and prevent duplicate destructive paths or false recovery.
- Alternatives considered: fencing from the polling loop (rejected: can stop a losing claimant), unrenewed global polling lease (rejected: a fleet scan may exceed60s), executing stale tick intentions without revalidation (rejected: heartbeat/config/binding may have changed).
- Tradeoffs:15s scans use a60s global lease renewed every20s; probes are bounded, host server results shared per scan, episode dedup stays in memory as specified. Per-deployment sequence leases independently serialize admitted work. Current revision actor is reauthorized; revoked actors create durable attention; transient database errors do not masquerade as revocation.
- Scope/status: approved P3 Task6 backend only; no tables/migrations/dependencies/UI or automatic alert-rule creation. New metric reuses existing user-configured alert delivery. All6 locale messages and generated operation catalog included. Local Task6 acceptance PASS with1049workspace tests and isolated server lease/auth smoke; no deployment or push authorized here.

## Cron form context and derived targets (2026-11-11)
- Decision: user requested hiding module selection and avoiding redundant action/target-kind selectors. Existing navigation entry supplies create scope, edit retains saved scope, no module switch in the form. Build/deploy actions derive their unique target kind; host keeps host/group choice. Extend the shared field configuration with optional patchOnChange so dependent resets and derived values occur in one state update in both CRUD forms and action dialogs.
- Reason: reuse route context and shared form controls without a bespoke scheduling form. Alternatives: auto-updating via effects or leaving a redundant disabled selector; rejected to avoid stale intermediate state and visual repetition. Tradeoffs: type remains an explicit backend field for compatibility, although it is derived in the UI. Scope: presentation/linkage only, no API, permission, schema or runtime changes. Status: implemented; relevant53 tests, production builds and embedded Chromium four-width/real-execution acceptance PASS; backed-up4291 update and data/asset preservation PASS.

## Workflow display terminology (2026-11-11)
- Decision: user requested consistent short names. Use Pipeline / Workflow (流水线 / 工作流), and Trigger pipeline / Trigger workflow (触发流水线 / 触发工作流) for actions. Apply to shared kind labels, navigation, target selectors, workspace counts and notification sources in all six locales. Technical engine distinctions remain in descriptive help; identifiers, routes and execution semantics stay unchanged.
- Reason: shorter parallel labels communicate the same product concepts consistently. Alternative: retain the longer Build pipeline / Node workflow pair; rejected in favour of the user's proposed short labels. Tradeoffs: the workflow navigation group and resource share a name. Scope: display wording only. Status: implemented; frontend22 tests, production builds and embedded Chromium four-width acceptance PASS; backed-up4291 update and asset/data preservation PASS.

## Node workflow cron integration (2026-11-11)
- Decision: extend existing build cron jobs with action/target workflow, explicit manual entry and schema-based inputs in existing JSON config. Resolve the active published revision on each occurrence, freeze it when admitting the execution, reauthorize the saved actor in the target workspace and run in production mode without pinned test data.
- Reason: user requested node workflow scheduling in the existing build scheduler; existing publication/run admission and cron scheduling provide the authoritative permission, audit and lifecycle mechanisms.
- Alternatives considered: independent workflow scheduler or invoking draft/manual testing. Rejected because they duplicate scheduling behavior or execute unapproved/test configuration.
- Tradeoffs: changes to published entry/schema can require updating a saved schedule; old servers cannot execute the new action. Scope: shared cron UI/API/runtime and existing execution links; no new schema, migration or scheduling policy.
- Status: implemented; cron3, workflow run20, UI6, HTTP25 checks and embedded Chromium acceptance PASS; backed-up local4291 update PASS. No commit/push/release for this task.

## Ferry installed runtime identity (2026-11-11)
- Decision: user explicitly requires ferry-prefixed product executable/service/MCP identity. New default registration is ferry-runner-agent, supervisor ferry-runner-service, signed worker ferry-runner, canonical MCP subcommand ferry-mcp. MCP server ferry and tools ferry_discover/ferry_request remain unchanged.
- Reason/scope: distinguish product processes/services from unrelated runners. This explicit user decision overrides neutral deployment naming for these software identifiers; third-party runtime names and business enums remain untouched.
- Compatibility/tradeoff: retain platform-mcp alias and signature-verified legacy staged filenames. Reinstallation detects existing runner-agent default state and reuses its registration/path; automatic worker updates do not rewrite service-manager registration or host identity. Existing legacy supervisors retain their executable path. New Windows service display names and native descriptions identify Ferry.
- Alternatives: automatically rename live service registrations was rejected for this bounded change because it requires separate stop/re-register/recovery handling and is not equivalent to a worker update.
- Status: scoped naming acceptance PASS (Runner/CLI/MCP/native Windows services/Actions/UI/build). Legacy live-service renaming explicitly excluded and disclosed. No schema/data migration.

# Architecture Decision Records

## Application configuration convergence across modes (2026-11-14)
- Decision: one ApplicationTemplateEditor/ApplicationDefinitionFields tree serves ordinary Application and Blueprint definitions in view/edit/create; ConfigurationSection is the shared surface for ResourceForm and BlueprintWizard. ResourceForm remains the resource-page owner. BlueprintWizard retains spec orchestration but has no alternate step-page layout.
- Reason: readonly-only convergence did not satisfy the user's requirement; editable ordinary definitions, YAML-only Blueprint editing and numbered creation steps still differed. User explicitly requested finishing the shared experience.
- Alternatives considered: share only navigation or readonly inspector; rejected because authoring and creation would remain separate implementations. Replacing deployment orchestration was rejected as out of scope.
- Tradeoffs: actual schema differences remain services versus roles/drivers/endpoints; template parameters define a schema, deployment parameters contain instance values. One field tree handles permissions and YAML mutations while the existing backend remains authoritative. YAML aliases stay source-only. Existing unknown fields, comments and historical saved manifests are preserved.
- Scope: frontend component convergence and regression tests. No new schema, API, migrations, runtime driver, publication, graph or distributed execution. Frozen topology, authorization, version selection and existing confirmation/save endpoints remain in force. Legacy ManifestEditor UI and its private field components are removed; behavioral regressions move to ApplicationDefinitionRegression tests against the actual shared implementation.
- Status: engineering acceptance PASS; frontend752PASS/1existing skip plus finalguard30PASS, final production/embedded builds, isolated295 and actual4291 readonly137/editcreate245 checks,4asset hashes and guarded localupdate PASS. User visual acceptance remains pending; evidence and current PID/backup in MEMORY.md.

## 会话内容与背景（2026-11-10）

- 决策/依据：用户要求紧凑Markdown、长消息折叠、气泡和每会话纹理/颜色/图片背景；直接执行，复用主题令牌、会话配置JSON、会话文件上传和原有权限，不新增表/迁移/依赖。外部聊天产品只作为交互参考。
- 范围：内容实际高度超过480px时默认收至416px；按钮展开全文/收起，流式执行期间不折叠；展开状态在同页轮询中保留。复制不受折叠影响，始终完整源码。无灰度，无自动摘要，不改变消息和执行记录。
- 配置：config.appearance={pattern,color,image}，pattern固定plain/dots/grid/diagonal；color为空跟随主题或#RRGGBB；image为当前空间/会话文件ID或null。图片仅PNG/JPEG/WebP/AVIF，最大5MiB，复用存储配额与加密；不接收远端URL/SVG/脚本。图片背景跟随明暗加遮罩，气泡独立底色。默认plain/空色/无图；恢复默认需保存。
- 权限/流程：PUT /api/workspaces/:workspace/conversations/:id/appearance，需conversations.read/update且当前用户为会话所有者；沿用成员可读规则，背景成员可见。上传另需conversations.run和active会话。校验→空间事务→查会话归属→查文件同会话且类型/大小正确→保存配置、版本+1、更新时间及现有操作记录；无状态流转、不改Agent参数/历史快照，重新绑定Agent时保留外观。未知字段/颜色/模式拒绝，跨空间或无归属404；失败弹层保留草稿并显示错误。当前背景图片禁止独立删除，删除整个会话沿用文件引用清理。无新增xx_at字段、索引、DDL或up/down；历史无配置按默认显示，旧版本忽略额外配置。
- 布局：Desktop≥1200/Pad768–1199/Phone320–767均同一消息顺序，内容最大4xl且气泡可缩；表格/图表自身滚动，整页无横溢；弹层固定标题/按钮、中间滚动，手机避开安全区，按钮44px，键盘Focus可见；所有新文案覆盖六语。无新菜单/模型/计算/第三方。暂缺Figma，使用三类尺寸浏览器截图，不冒称原生App或虚拟键盘覆盖。
- 验收：折叠/展开/流式/轮询/复制、主题矩阵、背景保存刷新/恢复、图片类型/大小、空间/账号拒绝、背景文件删除保护及截图；证据见MEMORY.md对应事项。状态：实现与验证中，用户验收未完成。
- 报告交付（用户追加）：AI复用MCP multipart上传会话文件，最终回答的同空间同会话Markdown文件链接转为独立报告卡片，置于长内容折叠区之外；复制仍保留原始链接。预览仅在点击时按原文件权限读取，最多1MiB，超限提示下载，不执行HTML；Markdown/Mermaid沿用主题与消毒，长代码块自身滚动。下载复用原文件响应，不另存生成副本。预览标题/底部下载固定、正文滚动；失败可重试，关闭中止读取。无新后端端点/模型/迁移或Agent特殊文件权限，不支持任意外链伪装为报告卡片。
- 链接与审计纠正（用户反馈）：同源同空间工作流详情API链接显示为当前语言的/workspaces/:workspace/workflows/:id页面；执行详情先用原权限GET查询workflow_id，再进入该工作流?execution=:id，拒绝时显示错误并允许重试，不暴露JSON入口，不猜测父对象。现存聊天和报告无需改原始文本即可兼容；文件下载与外链不重写。MCP发现结果提供这两个UI路由格式，后续AI使用UI链接。已结束/拒绝/过期的工具申请、调用结果与用量统一在单个默认折叠的执行详情内；仅running且decision=null的申请保持显式，原所有权和conversations.run校验/确认按钮不变。无新数据模型、状态、权限、迁移或依赖。

## Chat collaboration and personal activity state (2026-11-08)
- Decision: extend the existing SQL chat store with optimistic message versions, edit/retraction timestamps, explicit reply links and Human mentions. Per-user saves and monotonic read cursors are separate from shared messages. Conversation membership is checked on every interaction and attachment request; only the author can edit/retract Human messages, while active executions block these mutations. Executed prompts and native CLI history are not rewritten.
- Decision: room owners can manage Human/Agent participants. Preserve existing participants' execution bindings and history; removed participants immediately lose access. Membership concurrency uses a separate token derived from membership rows, so incoming chat messages do not invalidate the editor. A real membership change invalidates stale submissions. This supersedes fixed-at-creation membership below.
- Decision: retraction leaves a tombstone and hides attachment metadata. Retain asset references for established cleanup, but reject download URLs whose only message references have been retracted. A live shared reference remains usable.
- Implementation/validation: `conversations/interactions.rs`, `migration/chat_interactions.rs` and the existing conversation components; reproducible HTTP/browser coverage is in `e2e/agents/test-chat.mjs`. No new messaging service, local source dependency or log-retention policy.

## Agent identity independent of execution nodes (2026-11-08)
- Decision: an Agent selects a reusable model profile/catalog model; its management form has no Runner, execution-tool or working-directory binding. New CLI conversations resolve the profile and allocate an available authorized workspace Runner and private managed directory. Immutable execution snapshots remain evidence of the actual runtime used.
- Compatibility/boundaries: migrate old Agent model settings into profiles without rewriting old native sessions. Existing conversations retain their execution snapshots. Direct API chat execution, explicit conversation model switching, automatic CLI installation, persistent memory and cross-node native resumption remain separate pending capabilities. This supersedes profile-registration-only and fixed-host creation requirements below.

## Durable chat content independent of execution records (2026-11-08)
- Decision (user-confirmed): persist human messages and assistant text for private/group conversations in ai_chat_messages using the existing SQL database. Execution events, tool diagnostics, approvals and usage stay in separate execution records. No additional database or middleware is required.
- Implementation: additive ai_chat_messages_v3 migration backfills private prompts and assistant text from legacy turns/events, preserves existing group user messages and links replies to their parent message and actual Agent. Each text event updates durable text parts and the display body within the execution lease transaction; native final replacements overwrite earlier deltas without duplicate text. Chat rendering reads messages independently of events.
- Boundaries: no automatic log retention/deletion policy introduced. File bytes remain in the existing asset store; messages store authorized attachment references. Existing native session/model bindings are unchanged. Cross-database live verification requires dedicated test databases.

## Conversation files, deletion and explicit group participation (2026-11-08)
- Decision: preserve owner-only private conversations and add rooms visible only to explicit current workspace members. Only explicitly targeted Agents execute; Agent replies never implicitly trigger other Agents. Each room Agent owns a separate frozen configuration and native session; admission and completion reuse existing turns, leases and events. Approval and cancellation belong to the triggering human.
- Decision: conversation files reuse encrypted content assets, quota, reference GC and the shared media response. Canonical metadata and authorization belong to the server; previews/downloads are conversation-scoped. Deleting an idle conversation releases records/references, never supplied source directories. Draft uploads can be deleted only before they are referenced.
- Tradeoffs/status: real local chat and private native regressions passed; user-facing preview updated. Current CLI media understanding is bounded text/metadata, not native image/audio/video comprehension. Initial room membership is fixed at creation. This decision supersedes the older private-only/text-only scope below without weakening private-room authorization.

## Reusable model profile registry (2026-11-08)
- Decision: use a small workspace-scoped ai_model_profiles registry for API/CLI profile identity, model catalogs, defaults, CLI version requirements and enabled state. Reference existing ai_providers; do not duplicate credentials, provider protocols, budget policy or API invocation/accounting. Reuse immutable definition revisions, workspace mutation locks, shared forms/lists and the existing provider editor.
- Decision: model discovery requires profile creation/update and credential read/use grants, uses the existing encrypted AI token, bounded responses and no redirects; errors never include upstream response bodies. Manual catalogs remain usable when discovery is unavailable. Registration never modifies local CLI state or requires a Runner.
- Scope: this stage is configuration and discovery. Agent profile selection/frozen execution snapshots, direct API conversation execution, managed CLI installation and node decoupling remain separate implementation stages; saving a profile does not claim those execution paths are ready.

## Model profiles and execution lifecycle (2026-11-08, user requirements/design)
- Decision: add reusable model profiles for API (OpenAI-compatible/Anthropic) and CLI (Codex/Claude Code), with discovered or explicit model catalogs. Agents select a profile/model; profile selection is per Agent/execution, never a global CLI configuration switch. Reuse existing ai_providers, encrypted credentials and accounting where applicable. Agent management separates human-created and AI-derived provenance; temporary agents require parent task/permission/lifecycle records.
- Confirmed by user: missing CLI tools install automatically into Ferry-owned directories with isolated configuration, without changing existing CLI login or cc-switch global state. API mode does not install CLI tools. Installation and dependency preparation must report readiness/failure and lock concurrent installation by version/platform.
- Decision: separate writeable directories by pipeline run/job/attempt, conversation and subagent task; preserve session state for resume. Archive validated outputs/logs before cleaning temporary runtime directories and secrets, after native process cleanup. Shared tool/dependency caches have separate reference/TTL/quota policies. Unknown execution/failed archive cannot authorize deletion. Cleanup acts only on owned managed paths and never follows links outside them.
- Reason/scope: user wants independent execution without file/configuration collisions and automatic post-execution cleanup. Existing Actions private job directories/AutoRemove are reusable foundations; current Agent directory lock and process cleanup are not a full workspace/cache garbage collector. cc-switch MIT Provider/configuration mappings are references, not a new global config authority.
- Status: model profile registration/discovery is implemented and locally verified; Agent profile integration/provenance execution, managed installation and cleanup state machine remain pending. No source-history/credential migration or production rollout authorized by this record.

## Private durable Agent conversations (2026-11-08, P2)
- Decision: reuse workspace Scope, resource DSL/AutoForm, activity audit and HostChannel; only the conversation owner can read its messages, attachments and events, including when the caller is an administrator. Agent sharing does not share conversations. Audit records contain action/turn identifiers, never private message text.
- Decision: freeze Agent revision/configuration, Runner registration hash, execution account/environment fingerprint, canonical directory and CLI executable. Recheck current membership/use grants and Agent visibility; disabled Agents refuse new conversations/turns while admitted execution retains approvals and explicit cancellation. Configuration edits do not rewrite saved conversations.
- Decision: Server owns execution independently of browser connections. Persist messages, ordered events, request decisions and native completion receipts. Workspace transactions serialize admission; renewable owner-checked SQL leases fence event writes. Runner canonical-directory kernel locks exclude simultaneous native runs; Windows Job cleanup is reused and Unix native children inherit the lock descriptor.
- Reason: native CLI history and tool side effects cannot safely be reconstructed by retrying an unknown turn. Expired execution becomes interrupted without replay; only confirmed completion advances the saved native session. Unknown/interrupted conversations cannot be reopened for execution. Additional running input is explicitly unsupported; only bounded UTF-8 text attachments are accepted.
- Alternatives/tradeoffs: no second execution service, browser-owned execution, automatic replay, shared-chat exception or source-history import. SQLite/Windows/current-user Claude is the real product acceptance target; Codex product calls require an existing valid login. Cross-database, clustered execution, Unix/service identities and desktop shell remain separate verification boundaries. No release or existing-service update implied.
- Status: implementation and local regressions passed; final browser/native acceptance evidence and remaining boundaries are recorded in MEMORY.md and the migration plan.

## Workspace Agent management and environment inspection (2026-11-08, P1)
- Decision: reuse workspace Scope/roles, resource DSL, definition revisions and activity audit. Agent use scope is owner-only or workspace members, intersected with role permissions; managers can maintain configurations without gaining access to future private conversations. Execution binding changes require host administration. Disable/archive preserves history.
- Decision: native CLI login remains on the Runner account. An independent default-false Probe capability opens a dedicated inspection session, returning only execution account, CLI path/version, parsed login state and directory availability. It never calls the model or returns raw authentication diagnostics. Old Runners fail with an upgrade message.
- Verification: Windows/SQLite real Server/Runner/Chrome management, permission boundaries, six locales, missing CLI/directory, offline and old Runner plus restart persistence PASS. MySQL/PostgreSQL and other execution environments remain unverified. P2 owns use admission, frozen execution identity, directory exclusion, conversations and durable execution events.

## Rust native Agent execution foundation (2026-11-08, P0)
- Decision: extend the existing Rust Runner session protocol with additive Agent frames and a default-false capability bit. Adapt Codex app-server and Claude bidirectional stream-json directly in Rust; use the installed CLI's current execution account and native login. Keep the wire version check unchanged.
- Reason: the user confirmed Rust for backend/execution and authorized the minimal CLI adapter. Existing Runner transport and process ownership already supply the lifecycle boundary. Go/TS sources serve as protocol and behavior references; no additional worker service is introduced.
- Alternatives: copying the Go executor adds another execution stack; unstructured shell output cannot reliably identify approvals or native completion. Neither is used.
- Scope: bounded events, explicit native completion, native resume, per-request permission decisions, cancellation/timeout and owned-process cleanup. Native account settings remain unchanged. The caller must authorize workspace/host/user/workdir/session binding and serialize conflicting runs before exposing an API.
- Tradeoffs: CLI installation/authentication detection and product persistence are P1/P2 work. Claude tool disabling is not an OS sandbox; native local permission rules remain effective. Unknown structured-input/permission requests fail closed. DecisionSent acknowledges transport to the native process only. P0 transport disconnect cancels execution; browser-independent runs need Server ownership in P2.
- Status: P0 verified on Windows; real Codex and Claude reply/resume, allow/deny, pending-approval cancellation and Runner WebSocket forwarding passed. Legacy local/cluster capability refusal, related Runner/server regressions and workspace compilation passed; raw evidence and unsupported environments are recorded in MEMORY.md. No product conversation loop or release implied.

## 工作流导航与普通/高级编辑（2026-11-04，用户确认）
- 长期使用一级“工作流”，下分“构建流水线（Actions）”与“节点工作流”；资源URL与既有权限不变，旧build书签继续映射。
- 两类编辑基于同一份定义：Actions可视化表单↔高级YAML，节点参数表单＋默认折叠高级JSON。保留未知字段与注释，不在创建时要求不可切换的编辑视图选择。
- GitHub Actions与阿里云Flow交互可融合，YAML方言与执行语义不默认等价；格式兼容需逐字段验证。
- 新建时文件选择和预览暂存于当前表单内存，首次保存才通过既有资产接口上传；不隐藏创建，不放宽归属和下载授权。失败保留文件及已创建ID/版本供重试，离开释放预览；刷新前未保存文件需重选。
- 页面保存顶部右侧，面板删除/关闭标题右侧，弹窗取消/确认底部右侧；画布右/下及连线＋保留空间语义。删除键受输入焦点、只读和弹窗保护，仍需确认，并复用撤销历史。

## Notification provider forms and independent navigation feedback (2026-11-04)
- Notification configuration follows Uptime Kuma's provider-first interaction (https://github.com/louislam/uptime-kuma/tree/master/src/components/notifications), while retaining automatic URL detection and legacy channel records. The implementation is independent; no Kuma runtime or source code is bundled.
- Use official endpoint terminology and protocols: WeCom/DingTalk Markdown links, Feishu/Lark rich-text post links, Telegram HTML, Slack/Google Chat native links, Discord Markdown with automatic mentions disabled. Generic Webhook retains its original JSON.
- Reuse encrypted repository-monitor configuration and per-channel language/delivery results. Optional DingTalk/Feishu/Lark signing, Telegram token/chat/topic, Discord thread, and generic Bearer authorization live in that encrypted configuration; readers receive redacted secrets. Platform/URL mismatch is rejected. Refer to each provider's linked official setup guide in the form; no live external delivery is implied by local contract tests.
- Top feedback occupies exactly 1 CSS px. Route progress is the opaque theme-colored bottom layer; every application API request has its own translucent layer (opacity .62), lifetime and animation. URL-path-derived session colors rotate the theme hue by 75–285 degrees. Raw streams finish at response headers; ordinary JSON calls finish after body parsing. These animations indicate pending activity, not measured transfer percentages.
- Workspace preferences persist through ordinary same-workspace navigation. Maintenance transitions refresh in the background; changing workspaces hides the old preferences until the new data arrives. Shared table empty states retain business-specific explanations and distinguish empty datasets from active filters.

## Host execution fencing after server suspension (2026-11-04, implementation)
- Scope: close the authorized execution-capacity boundary where SQL slot leases expire while a remote Actions worker is still executing.
- Decision: retain SQL scheduling and owner-checked leases; additionally hold kernel file locks in the actual Actions worker for its host/slot throughout execution and cancellation cleanup. A short allocation lock serializes occupancy checks across all 64 slots, including slots above a reduced capacity. Files remain in the system shared directory and are never unlinked; otherwise separate inodes could defeat exclusion.
- Reason: database TTL alone cannot fence a suspended remote process. Kernel locks continue to exclude successors during a server pause and release on worker exit; this works through both SSH and HostAgent without a second execution engine or clock synchronization.
- Alternatives: a heartbeat watchdog still needs proof of child cleanup before its deadline; never reclaiming SQL slots prevents automatic recovery. Neither is used as the physical exclusion mechanism.
- Tradeoffs: an expired SQL lease does not authorize killing the old worker; a successor waits up to 60 seconds for physical capacity, then fails closed with a diagnostic. Shared-directory permission failures also fail closed. Existing standalone worker requests without host-slot fields remain compatible. This fences worker invocations; it does not claim to prevent arbitrary detached processes deliberately created by repository scripts.
- Verification: native Windows cross-process exclusion/crash recovery and capacity-reduction tests passed; full worker/server and real remote execution regression pending.


## Pipeline object grants and ownership (2026-11-04, verification in progress)
- Decision: extend the existing definition ACL query/API to pipeline and pipeline_group subjects. Intersect the caller's live workspace capabilities with owner/direct/current-group grants; keep Workflow and pipeline subject kinds distinct even when IDs coincide. Filter before pagination and count, including run and artifact lists.
- Ownership: append a nullable owner_id migration; historical owners remain unknown rather than being guessed from editors. Every create_in caller records the actual creator. Only the current owner may transfer, under the workspace mutation lock, to an active member with live workspace and object Edit. CAS and the transfer audit commit together; revisions do not change and ordinary saves cannot inject an owner.
- Reuse/reason: share EXISTS-based authorization, ACL persistence, membership validation and workspace locking with Workflow. Group grant management requires the existing roles.update authority and group update permission.
- Scope/status: local implementation and acceptance in progress. This change alone does not implement production publication, pause legacy scheduled/event triggers, or fulfill PDR-04. No running environment migration is authorized or performed.

## Execution packet assets: encrypted locators and physical generations (2026-11-04)

- Decision: canonical packet plaintext determines the workspace-scoped SHA256 dedup identity. A randomly encrypted object is bound to workspace, asset ID and hash; the execution column stores a separately encrypted locator bound to the existing execution/node/field AAD. Retaining the asset reference and changing the node result share the fenced journal transaction.
- Reason: random encryption must not defeat dedup or allow moving an execution snapshot into a different identity. Creating a candidate/quota reservation before object I/O makes an interrupted or rolled-back upload discoverable by GC.
- Alternatives considered: plaintext objects violate output encryption; hashing random ciphertext loses content dedup; overwriting a deterministic physical key after uncertain deletion allows an old DELETE to erase a new upload.
- Tradeoff: a physical key includes the asset ID generation. Same-workspace live content still has one metadata/hash identity; rebuilding after collection gets a new key. Object storage and database commit are explicitly separate, recoverable steps.
- Scope/status: implementation of internal journal params/output assets and local/S3 storage; pending full platform acceptance, public scheduler/API integration, retention cleanup and pin provenance. Does not convert pipeline path addressing or claim a cross-system atomic transaction.

## Workflow object grants (2026-11-04, locally verified)
- Scope: shared definition_acl storage and the Workflow/resource-group API adapter; no legacy Actions access change, ownership transfer, publication or executable graph registration.
- Decision: intersect live workspace permissions with owner or direct/current-resource-group view/run/all grants. Use capability sets and EXISTS rather than ordering role names or joining/paging before authorization. Only the existing platform superadmin is an object override; an ordinary workspace read/update permission is not one.
- Administration: Workflow ACL management requires workspace update and object all/owner. Resource-group grants use the existing workspace roles.update administration authority plus workflow-groups.update. A grant recipient must be an active account and active member in the same workspace; granting cannot mutate owner. Immutable grants use idempotent creation and version-checked deletion, both audited under the workspace transaction lock. Parent deletion cleans only that parent's grants.
- Consistency: parent/detail/history authorization and data reads use one snapshot; list total/items use the same authorized snapshot (SQLite transaction, PostgreSQL/MySQL repeatable read). Writes and ACL mutations use the existing workspace lock and re-authorize after acquiring it, so stale queued requests cannot reuse revoked authority. No new product dependency.
- Verification: 454 workspace tests passed, 0 failed, 12 existing ignored. Rebuilt server passed all 17 HTTP/draft/ACL checks on isolated SQLite and MySQL 8.4.8, plus 8 real Actions Runner/history/restart regression checks. Evidence: data/maintenance/workflow-acl-workspace-results.json and workflow-acl-live-results.json, including source/runtime hashes and retained fixtures. Test MySQL was shut down through mysqladmin and its port release checked.
- Boundary: PostgreSQL runtime behavior, pipeline ACL adapter, ownership transfer confirmation (PDR-02), publication, graph execution and UI remain unverified or pending. Schema/SQL generation for three backends is not a substitute for PostgreSQL runtime acceptance. No commit, push, merge, deployment or existing service update.

## Workflow draft resources and save-time validation (2026-11-04, locally verified)
- Scope: Workflow draft CRUD, immutable history, lifecycle and separate resource groups. Saving a draft never creates production authority; publication, object ACL and graph execution remain separate pending requirements.
- Decision: reuse shared REST list/query contracts, workspace transaction lock, fresh transaction authorization, definition revision ledger and context groups. CAS definition/version/revision pointer/audit commit together; archive and restore clear publication; deletion retains immutable revisions and refuses execution or cross-definition revision references.
- Validation: execute the bundled graph and 53 node parameter schemas through jsonschema 0.60.2 with default features disabled (no default HTTP/file resolver); no preexisting dependency version upgrades. Only trusted bundled schemas are compiled. Structural save validation is distinct from resolved runtime validation, credential authorization and executor registration.
- Verification: 450 workspace tests passed, 0 failed, 12 existing ignored; rebuilt server passed 11 isolated SQLite HTTP checks plus all 8 real Actions Runner/history/restart regressions. Evidence: data/maintenance/workflow-drafts-workspace-results.json and workflow-drafts-live-results.json. First failed fixture used main instead of the declared Merge input port input; corrected the fixture without weakening validation and retained the failure log.
- Boundary: no PostgreSQL/MySQL draft CRUD verification, publication, object ACL, graph execution or new UI acceptance. No commit, push, merge, deployment or existing service update.

## Workflow persistence foundation (2026-11-04, locally verified)
- Scope: production Workflow definition/execution/node-attempt tables and workspace-wide execution numbering. CRUD, graph validation/planning, publication and object authorization remain pending; no legacy pipeline authorization or trigger policy changed.
- Decision: implement the model's baseline plus §10.11 fields together, using BIGINT identities, nullable unknown owner/publication/run-as links, immutable revision references, durable context/resolved-parameter fields and attempt identity `(execution_id,node_id,iteration_hash,attempt)`. Reuse the existing lease implementation against the actual migrated Workflow table. Preserve all data on down by refusing destructive removal.
- Numbering: the new workspace counter starts at 0 and is incremented under the existing workspace transaction lock, in the same transaction as an execution insert. Rollback restores both; reject i64 overflow. Do not use MAX()+1 or share the Actions number counter.
- Verification: 444 workspace tests passed with 12 existing ignored; real prior-binary-to-current upgrades passed 4 checks each on SQLite and isolated MySQL 8.4.8, and the rebuilt server passed 8 real Runner/revision regression checks. Evidence: data/maintenance/workflow-storage-workspace-results.json and workflow-storage-live-results.json. Current server SHA256 4fb5039fa6b8e6e3de8ca2a6e4be9fc48666058ed81939a2ed73c8c9fc6b91d0. PostgreSQL and real SQL contention/MVCC remain unverified. No commit, push, merge or service update.


## Immutable Actions definition history (2026-11-04, locally verified)
- Scope: shared revision ledger and existing Actions save/run adapters; publication pointers, object ACL and Workflow execution are separate pending requirements.
- Decision: reuse the workspace transaction lock and shared REST list contract. Canonicalize JSON object keys while preserving YAML string bytes. Only substantive definition changes append a revision; normal save of older content creates a new revision. Save validation, optimistic version checks and revision insertion share one transaction. A run freezes the source revision before analysis-specific checkout specialization.
- Migration: backfill one current revision per legacy pipeline using its existing Snowflake in the separate revision table, unknown author 0 and migration timestamp. Never invent a publication or historical author; unknown old run provenance remains revision 0. Repeated upgrade must not overwrite history. No destructive down migration.
- Verification: 440 workspace tests passed with 12 existing ignored; real HTTP/Windows Runner/restart acceptance passed all 8 checkpoints on the rebuilt server. Evidence: data/maintenance/workflow-revisions-workspace-final.log and workflow-revisions-live-results.json. PostgreSQL/MySQL runtime migration and new UI remain unverified. No commit, push, merge or service update.


## Shared execution ownership integration (2026-11-04, worktree implementation)
- Scope: workflow-platform execution foundation and compatibility with existing Actions runs; no change to other workspace sessions or the running local service.
- Decision: reuse the workspace row lock to serialize concurrency limits, group exclusion and lease claim in one transaction. Every scheduler attempt has a per-boot identity and epoch and runs under the independent heartbeat supervisor. Child mutations use an ownership predicate; completion uses the execution-row CAS and child updates in one transaction. Artifact publication locks and checks the execution row before publishing staged files.
- Recovery: existing Actions commands have no durable replay checkpoint, so an expired owned Actions run is claimed before being finalized under its existing interruption policy, without repeating external commands. Live leases are not swept at startup. Resumable graph/node execution remains required and is not replaced by this compatibility policy.
- Cancellation: database queries and log persistence are polled alongside the remote stream and stop channel; SQL pool contention cannot suppress the cancellation signal or drop the stream before cleanup acknowledgement. Transport output remains bounded through backpressure.
- Expiry: runtime SQL guards and renewal compare against the database execution clock, rather than a timestamp captured before waiting for a connection. PostgreSQL uses clock_timestamp to avoid transaction-start time; MySQL uses SYSDATE(3); SQLite uses millisecond strftime. Deterministic lease tests inject their logical clock separately. Real PostgreSQL/MySQL waiting/MVCC boundaries remain unverified.
- Reservation acquisition: poll the pending host reservation and persistent status reads concurrently; both may need the default single SQLite connection. Drop acquisition/check futures before cancellation finalization. The original four-instance run exposed a stalled queued command; retained evidence is workflow-cluster-executions-live.log. Acceptance requires rerunning the unchanged cluster assertions with rebuilt code.
- Verification: current workspace regression passed (436 passed, 12 existing ignored; server 388 passed, 8 ignored), including delayed expiry and reservation progress/cancellation regressions. Rebuilt binaries passed 24 real Windows Actions checks, 14 real host-capacity checks and all 12 cluster checkpoints, including four schedulers beyond TTL and queued command effects exactly once after cancellation. Evidence is retained in worktree data/maintenance/workflow-reservation-*, workflow-actions-*-after.log and workflow-cluster-executions-after.log; cluster raw data is cluster-acceptance-6hYlbd in the local temp directory. PostgreSQL/MySQL contention and graph recovery remain unverified. This decision is not a claim that the complete platform is implemented or accepted.

## Localized mixed execution output (2026-11-02, confirmed)
- Context: execution outputs mix product summaries with literal command logs. A single Message has a 256 KiB metadata limit, while existing logs allow 1 MiB of raw bytes.
- Decision: reuse i18n.rs with StoredText, an explicitly versioned `$system_text` collection of Raw and Message segments. Store message identity; render once for each reader. Keep raw logs, provider diagnostics, and user notes literal.
- Bounds: 1 MiB raw bytes, 256 KiB message metadata, 4096 segments, and 8 MiB encoded input. Truncate only raw UTF-8 prefixes; never encoded envelopes. Render a translated limit notice when bounded.
- Compatibility: log readers recognize only the new text envelope; legacy single-message-shaped log JSON remains literal. Existing error readers retain single Message compatibility. Escape reserved raw namespaces and decode exactly once. No schema or module added.
- Verification: 18 message-foundation tests passed, including large mixed logs, six reader locales, byte/metadata/segment limits, malformed envelopes, collisions, and SQLite reads without rewrites. Integration and release remain owned by the main agent.

## Post-alpha.34 integration and execution order (2026-11-02, user confirmed)
- Latest user clarification: finish ALL confirmed functionality and release first; structure/code-quality cleanup is a separate commit after that release. This supersedes starting module moves alongside features. Frontend never moved; initial backend entity extraction restored without losing preexisting dirty functionality.
- Approved Runner policy: global default automatic updates enabled; host inherit/on/off; exact server-version target, no downgrade, managed agents only; complete-task draining, signature/health/rollback preservation, bounded retry and visible state.
- Multilingual first release explicitly narrowed by user to en-US, zh-CN, zh-TW, ja-JP, ko-KR, ms-MY; remaining mainstream languages follow later. API uses standard Accept-Language, default English absent; app locale prefix/browser detection, validated browser-WebSocket locale query exception accepted. All selected locales require actual domain translations, not just selector infrastructure.
- Following user's certificate question, native upgrade test fixtures use process-scoped embedded test CA in throwaway source copies. Normal Runner installation needs no extra certificate. Do not mutate the user's trust store for subsequent fixtures; earlier temporary CurrentUser CA was removed and absence verified.
- Finish CI coverage for integrated insights, source themes and typed dictionaries/settings first; then UTC audit/fixes, Runner idle upgrade, actual cloudflared verification and multilingual support. Improve CI timing based on measurements. Present concrete designs before substantial behavior changes and perform unified acceptance before publication.
- Reuse current workflow jobs, existing three-database maintenance/transfer tests, production Vite preview and Chromium scripts. Run SQL contribution invariants on separate fresh databases; verify additive typed-data upgrade from released alpha.34 without replacing the existing historical alpha.1 upgrade gate.
- Released alpha.34 and local service upgrade are complete according to the user's release handoff; unfinished feature source and unrelated PRD edits are not part of that release.

## Typed dictionaries/configuration and source theme migration (2026-11-02, implemented and verified locally)
- Decision: use 7link-mall-web sys/dicts as the reference for both existing menus, sharing 12 value types, category, JSON values/schema and dynamic editors. Allow custom settings CRUD; preserve fixed operational keys/types/ranges, existing dictionary consumers, workspace isolation, audit and optimistic version checks.
- Reason: explicitly confirmed by user. Source repository remains read-only; source Next/i18n integration is adapted to Ferry shared resource components.
- Tradeoffs: additive migration retains old items/numeric projections; uploaded attachments are workspace/resource scoped in server data storage and require authenticated access. They remain retained when removed from a value to avoid invalidating other references.
- Scope: all six source themes including custom editing; ERP removed with saved-preference fallback. User also approved integrating existing code insights work into main; no publication implied.
- Verification: SQLite/MySQL8.4.10/PostgreSQL17.6 API, transfer and actual old-version upgrade suites passed; final production browser covered all12 value types, actual editors/uploads and responsive layout. Existing desktop-updater Windows named-pipe access test remains an unrelated environment failure; not modified or skipped.

## Unified list and form migration (2026-10-31, implemented and verified)
- Decision: user explicitly requested migrating all Ferry pages to the unified components in 7link-mall-prd/apps/7link-mall-web/ui/components/auto-table and auto-form. Port AutoTable contracts/state/hook/sticky helpers, and adapt the AutoForm configuration/renderer/field layout to Ferry's existing React/Radix controls. Keep the source repository read-only and retain Ferry's resource DSL as the API/permissions/business adapter.
- Reason: one renderer for resource lists, file tables and import previews; one form/field framework for resource forms, authentication, dialogs and specialized editors. Extend configuration/composition for rich flows instead of retaining page-specific table/form implementations.
- Tradeoffs: commerce-only widgets, use-intl/Next integration and unrelated rich-editor/map dependencies are not copied. Existing Monaco and asynchronous repository/Runner controls remain custom renderers inside the shared field frame. Retain URL state, secret semantics and delete confirmations.
- Verification: architecture audit rejects raw page form/table JSX outside the shared engines. Component interaction tests and real browser layout/business regression are required before delivery; no backend contract change or release is implied.

## Password minimum (2026-10-31, confirmed and delivered alpha24)
- User explicitly selected 8 characters instead of 10. Apply the same minimum to shared account validation, registration and platform setup/confirmation inputs. Existing password hashes and sign-in verification remain compatible. Delivered in alpha24 sourcea69b4c1 after135isolatedHTTP/158UI/156serverchecks and full21jobCI; publicartifacts/image verified, ordinarylocal4291 upgraded with identitiesandcredentials preserved.

## Repository monitoring mode selection (2026-10-31, delivered alpha24)
- Decision: user requested event push or active polling with minimum1minute. Keep legacy mode push by serde default. Poll through saved connection authorization, requiring no inbound Webhook secret; reuse notification history/delivery.
- Necessary persistence: encrypted SQL snapshot and last/next poll/error state, renewable shared database lease plus configuration/version fencing; no memory-only polling baseline or per-process schedule that duplicates work in cluster deployments. First complete poll creates baseline; errors never produce deletion events or replace the baseline.
- Limits: polling observes snapshot changes, not a complete audit stream. Missing repository means no longer visible to current credentials, possibly deletion or permission change. Show this distinction in UI and events. Codeup ListChangeRequests uses /oapi/v1/codeup/[organizations/{id}/]changeRequests with projectIds filter, not a repository-nested route.

## alpha23 combined delivery and native installer verification (2026-10-31)
- Decision/status: published v0.1.0-alpha.23 from d0ada482f70f70395c43725f70bd086d63d0c85e after successful exact-source full build and image; upgraded ordinary local4291 preserving identities and encrypted credentials. Latest accepted repository namespace List/Group switch ships in this release with monitoring notifications and previously approved cluster/monitoring work.
- Evidence: Windows upgrade diagnostics identified MainWindowHandle closing the single-instance plugin's transparent WS_VISIBLE helper rather than the UI. Gate now enumerates owned visible enabled Tauri Window class, matching existing native acceptance; original deadlines and exit requirement retained. Existing installer rerun and final full native checks both pass. No additional speculative desktop behavior change.
- Limits unchanged: monitoring history temporarily in service memory; provider Webhooks require manual platform setup; Codeup repository creation/deletion events unavailable. Verification and release identifiers are recorded in MEMORY.md.

长期产品与架构决策。历史条目的状态对应记录时点；后续明确决策优先，当前交付状态见 [MEMORY.md](MEMORY.md)。
## T2 流水线定义
- Decision：definition 在资源 API 和数据库中使用 JSON 字符串，纯函数校验后返回结构化 Definition。
- Reason：任务明确以 &str JSON 为输入，沿用已有资源字段风格；不引入执行机制。
- Alternatives Considered：直接接收 JSON 对象；本任务不额外增加双格式接口。
- Tradeoffs：客户端需序列化定义；workdir 必填，env 和步骤 timeout_seconds 可省略，未知字段拒绝，避免误拼静默失效。
- Scope：仅 pipelines 服务端。
- Status：已实施。
## T2 shell 与模板边界
- Decision：允许 run 中换行、分号、反引号和 $()；拒绝 NUL；模板只接受四个精确名称，不折叠空格或大小写。
- Reason：run 是运维编写的 shell 程序；定义校验不充当执行沙箱。
- Alternatives Considered：禁止 shell 元字符会阻止正常构建脚本。
- Tradeoffs：执行权限及模板替换安全属于后续执行引擎设计。
- Scope：T2 纯函数校验和对抗测试。
- Status：已实施并单测通过。

## T3a 数据层基础机制
- Decision：新 locks / worker_ids 用 SeaORM 实体与 schema builder，追加迁移；保留旧主键、旧迁移及 db::id 调用。
- Reason：用户明确执行 T3a，其禁止事项限定本次范围；§18.5 全量改造属于后续工作。
- Alternatives Considered：同步重写全部数据层；超出任务范围，未做。
- Tradeoffs：仓库暂时并存既有 raw SQL 与新 ORM 查询；新增机制没有 raw SQL。
- Scope：T3a；Status：实施。

## T3a 租约与分配原子性
- Decision：10 秒心跳 / 60 秒 TTL；本地使用 Instant，从数据库写入开始时刻计时；等待发号时也检查租约。分配在事务内取得锁，并通过旧 owner/heartbeat 条件更新槽位，避免回收期间覆盖刚恢复的心跳。
- Reason：墙钟回拨不能延长本地安全期限，慢响应不能额外续命；分配失败或取消必须回滚释放锁。
- Alternatives Considered：事务外持有 TTL 锁；操作超过 TTL 时无法确保串行分配。
- Tradeoffs：锁竞争/候选槽位并发续期时明确拒绝启动，不增加隐式重试。跨实例租约仍按设计依赖主机时钟同步；复制数据目录不能同时启动同一个 instance_id。
- Scope：worker 生命周期；Status：实施。

## T3a 优雅关闭与重启复用
- Decision：优雅关闭先停心跳/发号，再将本 owner 的 heartbeat_at 置 0，保留槽位映射。
- Reason：同时满足立即释放槽位和同 instance_id 重启优先复用；若槽位已被其他实例回收，则走最小空闲槽位分配。
- Alternatives Considered：删除行会丢失重启亲和性；不释放则占用到 TTL。
- Tradeoffs：保留最多 1024 行；Status：实施。

## T3b ID 存储与边界
- Decision：重写旧迁移的 41 个业务 ID 列为 BIGINT；保留原生 SQL。State::next_id 返回 Result<Id>，失败转 503；Id 绑定为 i64，JSON 序列化为字符串。移除 db::id。
- Reason：任务书与 §18.2/18.5；逐表核对实际为 41 列（14 表），不是预估约 39 列。
- Alternatives Considered：兼容迁移、SeaORM 实体改造；均不属于 T3b。
- Tradeoffs：本地旧测试库重建；可选引用空字符串输入解析为 0，输出为 "0"，校验允许 0 回传；必需引用仍由现有校验拒绝不存在的记录。请求体沿用字符串接收并显式解析，保持既有 400 JSON 错误响应。
- Scope：T3b；Status：实施，三库首轮各 98/98。

## T3c 强类型数据访问
- Decision：16 张表的实体集中在 entities.rs；业务读写使用 Entity/ActiveModel/Select，resource::list 泛型查询保留 Spec 白名单后解析实体 Column，Condition 绑定所有值。
- Reason：任务书和设计 §18.5；不增加继承式公共模型或运行时 SQL 转译层。
- Alternatives Considered：保留字符串 SQL 辅助层、取消列名白名单；均违背任务要求。
- Tradeoffs：host_tags 尚无业务调用者，但任务要求每张表均有镜像，针对该模块以有原因的 expect(dead_code) 标注，不伪造调用。实体不派生 Serialize，HTTP 显式映射 Id。凭据列表/详情通过 Summary 投影只读取公开字段及 has_secret 计算结果，保留原查询层不读取密文的防护；共享list支持类型化投影。
- Scope：只改数据访问；迁移 DDL/执行逻辑不动，migration.rs 仅 schema 测试移除已删除的 db helper 依赖；SQLite PRAGMA 元数据检查保留注释说明。
- Status：完成；三库基线及最终各 99/99，全部门槛退出0，两次变异正确失败并恢复验证通过。

## T3d Schema builder
- Decision：已有迁移全部改为 Table/Index/Alter builder，保留名称与顺序；索引和加列通过 SchemaManager 存在性检查重跑。MySQL 设置 utf8mb4_bin。
- Reason：任务书要求删除 DDL 字符串转换，同时保留 MySQL 可启动、大小写与幂等保护。
- Alternatives Considered：直接 .text() 在 MySQL 上会生成 TEXT 而非 LONGTEXT（SeaQuery 1.0.2 源码已确认）；只使用它会缩小原容量且违反无裸 TEXT 保护。
- Tradeoffs：长列以 .text() 定义，MySQL 专用 builder .custom("longtext") 保留容量；没有 SQL 字符串改写。SQLite 的 BigInteger 正常生成 INTEGER，元数据检查适配，并以实际 MySQL 生成 SQL 验证同一41列仍为 BIGINT，不能退化为32位整数。
- Scope：T3d 迁移与其保护测试；业务、JSON、错误文案和矩阵断言不变。
- Status：完成；全部门槛退出0，新建三库各99/99，两库last/all重放无业务数据或结构变化；变异退出101且恢复后通过。

## T4 执行引擎（进行中）
- Decision：三张独立表；工作空间行的计数器在事务内 UPDATE + 读取分配 number，唯一索引兜底。触发保存定义、仓库配置与目标主机快照；队列 CAS 领取，线性执行。
- Reason：工作空间内并发发号、运行历史可复现、单实例调度约束。
- Alternatives Considered：MAX(number)+1 先查后写有竞态；凭据放 exec/env argv 会泄露，因此拒绝。
- Tradeoffs：HostChannel 捕获输出后返回（沿用既有单步输出上限），本期按步分片。取消只停止等待，远端可能继续；清理临时目录后再结束执行器。取消状态可早于清理完成。
- Scope：T4 后端、真实验收脚本与 §17 文档；不改 UI、不加 exec HTTP、不 commit/push。
- Status：主机组按已告知的最小单目标假设，触发时选直接成员中 ID 最小的在线主机并固定 host_id；无在线成员拒绝，不做多机编排。触发可提供 branch/commit 模板上下文，缺省为仓库默认分支/空字符串。完成：三库原矩阵各99/99，真实执行各44/44，两次变异正确失败并恢复，全部门槛退出0。

## T5 构建界面
- Decision：仓库、流水线、历史仅配置现有 ResourceTable/ResourceForm；DSL 新增 code 与 resetOnChange，旧字段行为不变。唯一新增页面为 PipelineRunDetail，日志分片为其内部 memo 渲染单元。
- Reason：任务明确禁止另写资源表格/表单；JSON 需等宽多行，目标切换需清空旧引用。
- Alternatives Considered：手写资源组件、修改服务端以返回关联名称，均不在范围内。
- Tradeoffs：当前 API 只返回关联 ID，界面明确标注流水线/主机/触发人 ID。日志先读取状态、再按 next_seq 排空每页200片，终态排空后停止；隐藏abort并暂停，恢复可见立即读取未完成任务；稳定对象+seq+memo保留旧日志DOM，只有在底部才跟随。
- Scope：T5 前端及验收脚本；没有服务端、依赖、ResourceTable行为改动，无commit/push。
- Status：完成。23项前端测试通过；真实Chromium→服务端→runner→HTTP Git链路通过；终态继续轮询变异被三项测试捕获，恢复后通过。

## T6 CI / release preparation
- Decision：使用四个 e2e matrix job，每个连续三轮且任一轮失败立即退出；日志与 Summary 标注轮次/run id/SHA。release needs 包含整个 e2e matrix。
- Reason：失败按 harness 定位，连续运行覆盖清理竞态；不是失败重试，不能用后续成功掩盖失败。
- Alternatives Considered：合并单 job 会延长反馈并让前项失败遮住后项；触发三次完整打包成本更高。
- Tradeoffs：三轮共享同一 runner；只能提供已实际运行的证据，不能数学证明永无 flaky。
- Scope：T6；runner exec 复用 pipeline API，UI 用临时裸仓库 fixture branch 兼容 detached HEAD；无产品 API 变更。
- Status：本地四个harness均连续三轮通过；CI 三轮和 dispatch 发布产物收集必须用户提交推送后验证。不 commit/push/tag/release。手动触发即使选择 tag 也不发布，只有 push v tag 调用发布 action。
- T6 stability finding：本地UI第2轮实际复现状态/日志轮询竞态。用fixture文件屏障同步观察与后续执行，替换固定sleep；保留原断言并重新跑连续三轮。不是重试，不改产品轮询行为。

## T6 远端验收补记（2026-10-25）
- Decision：T6 验收通过；原“等待推送/CI待验证”状态已被远端证据取代。
- Reason：f1d7b0f 对应 runs 40110398175、40112246163、40113131064 全部 success，逐一核对四个 harness 每轮日志（每个 job 3/3）。
- Tradeoffs：三连绿满足门槛，不代表永无 flaky；发布演练验证收集/校验和生成/上传，不代表已正式发布。
- Scope：本次仅验收与状态同步。f1d7b0f 的临时 Git 仓库修复消除 UI fixture 对项目浅克隆历史的依赖。
- Status：两次 dispatch 均上传 10 个资产和 SHA256SUMS.txt；发布 action skipped。正式发版仍由用户决定。

## 首个预发布版本
- Decision：用户确认 v0.1.0-alpha.1；所有产品版本配置一致，GitHub Release 必须 prerelease=true。
- Reason：用户澄清当前不是正式版；保留0.1.0用于未来正式版。
- Scope：仅版本元数据和发布；误推v0.1.0已取消流程并删除标签，没有发布资产或版本镜像。
- Status：已发布。d607b63；main CI 40147891295、镜像40147891375及tag发布40148433585、镜像版本40148433485均success。Release prerelease=true；11资产齐全，校验和匹配；双架构镜像已发布。

## 发布门槛捕获 Git ASKPASS 用户名参数泄露
- Decision：使用 Git credential helper 标准管道协议，禁用 ASKPASS 回退，保留临时文件权限与清理机制。
- Reason：alpha.2 标签 CI 真实捕获 SSH 进程参数含凭据用户名；增加凭据进程采样窗口后，旧实现两种通道均稳定失败，新实现连续三轮各46项通过。
- Alternatives Considered：仅重跑测试、放宽用户名断言均不能解决问题，未采用。
- Tradeoffs：不再依赖 ASKPASS 提示文本；密码/用户名通过 helper 标准输入输出传递，不进入命令参数。
- Scope：发版必要修复及回归测试；Status：6e58782 已推送。

## 后续预发布使用 alpha.3
- Decision：保留已公开 alpha.2 Git/容器标签，后续发布 alpha.3。
- Reason：alpha.2 桌面 Release 因真实测试失败未发布，而版本容器已公开；不覆盖公开版本。用户已授权下一次预发布，“继续”“都要”覆盖后续发版。先前额外版本确认被明确撤回为过度谨慎，不将沉默当作授权。
- Alternatives Considered：覆盖 alpha.2 标签/镜像，需要改变已公开引用，未采用。
- Tradeoffs：版本序号跳过没有桌面发布的 alpha.2；alpha.1 用户手动安装 alpha.3 后启用后续应用内更新。
- Scope：版本与发版；Status：已发布 v0.1.0-alpha.3，abce34f；主分支及标签 CI/镜像全部成功，19项资产及签名/校验和通过最终验证。

## Desktop blank-address launch defect
- Decision: prioritize user's installed desktop blocker ahead of approved variables work. Empty address starts the existing bundled server, stores data under Tauri per-user app_local_data_dir, and waits for existing /api/status plus matching instance-id. Reject occupied port; never attach blindly. Hide launcher only after workspace creation; restore on workspace close. Stop owned child on app exit; suppress Windows console.
- Reason: released alpha.3 server.rs contained only URL navigation, no actual sidecar lifecycle or launcher hiding; installer tests did not exercise first launch.
- Alternatives Considered: asking user to manually run server or enter localhost would not implement documented blank-address behavior.
- Tradeoffs: native installed Windows UI still requires verification; backend lifecycle has real local process coverage and a new CI matrix gate. No server API/data migration or variable design changes.
- Scope / Status: local desktop hotfix implemented and tested; not yet published. Variables remain authorized and queued.

## alpha.4 桌面热修复交付
- Decision：发布 v0.1.0-alpha.4 测试版；用户“继续”覆盖 Windows 验收和发版，密钥变量模块保留为后续已授权工作。
- Reason：alpha.3 留空地址没有启动本地服务，连接窗口也未隐藏；本次补齐既定桌面服务生命周期。
- Alternatives Considered：手动启动后端不能满足安装后留空使用；不绕过 Windows 真实测试。
- Tradeoffs：Windows 单元测试首次暴露控件声明缺失（Tauri 只嵌入普通应用），CI 提取打包应用同一 manifest 给测试程序，全部原断言保留；非产品业务改动。
- Scope / Status：1495453 热修复、a0365af 测试声明修正已推送；main40197659996/tag40198613433及镜像全部成功。Windows 两种安装范围均验证真实页面、隐藏/恢复、重开和退出清理；19公开资产、18校验和、5更新签名及版本绑定全部通过。alpha.4 已发布，不是正式版。原密钥变量工作尚未实施，不视作取消。

## T8 独立资源实现 / 保留策略待答复
- Decision：继续用户已批准的密钥变量模块；独立实现加密资源、共享表单、作用域解析和测试，尚不决定旧密钥保留。
- Reason：回滚恢复当时值会加密保留旧密钥；回滚使用当前值会改变完整配置恢复语义。2026-10-25已发异步二选一问题，推荐历史加密快照，尚未收到答复。CLAUDE §2适用，不将继续模块等同于选择保留政策。
- Alternatives Considered：历史快照/当前值两方案已写docs/archive/implementation/t8-variables.md。
- Tradeoffs：实际Compose交付尚未接入。pure render明确标记未绑定引用，执行入口拒绝标记，绝不静默漏掉环境项。
- Scope / Status：本地变量资源/共享UI/测试已实施；回滚与快照待选择。没有commit/push/release；不影响已发布alpha.4。

## Desktop automatic upgrade / tray (alpha.5 testing)
- Decision: signed download precedes private stdin EOF drain; stop dequeuing and reject new browser work while preserving runner transport for active steps/cleanup; await exit0 before installation. Timeout aborts install without killing work. Save one-use workspace resume marker; passive installer restarts automatically.
- Reason: Windows updater directly exits process and bypasses ordinary RunEvent cleanup; prior basicUi repeats installer choices, tray dependency alone never created a tray.
- Alternatives considered: force-kill active sidecar, public shutdown endpoint, asking users to manually end work do not satisfy requested graceful automatic upgrade.
- Tradeoffs: old binaries cannot acquire this lifecycle before first upgrade; old-client installer arguments are supported by minimal vendored CLI2.12.1 template modification, with first-install scope choice preserved. A one-time old-client transition limitation must be disclosed.
- Scope/status: user-authorized desktop fix, commits through6674792; release alpha.5 NOT YET published. Windows CurrentUser real checks passed; AllUsers overflow geometry verification pending final CI40208925861. No platform-superadmin role or first-run authentication policy changed. T8 snapshot retention choice still pending.

## alpha.5 发布验收
- Decision：发布 v0.1.0-alpha.5 测试版，commit6674792；桌面修复验收PASS，密钥变量仍保留本地未发布。
- Evidence：最终dispatch40208925861/tag40210357191全部成功；Windows两种范围实测通过托盘（含系统折叠区）、隐藏/恢复、跨版本无交互安装和自动重启；19公开资产、18校验和、5签名/版本绑定验证通过。两个镜像工作流成功，匿名registry验证实际ferry-server:v0.1.0-alpha.5包含amd64/arm64。
- Tradeoff：已发布说明明确旧客户端第一次升级仍需等待任务结束、退出再直接更新；新生命周期只能从新客户端发起后生效。主分支重复CI40210356975的checks仍在安装OS依赖，其余job已通过；不谎称该重复job已完成，同commit发布检查已全绿。
- Status：公开下载和应用内更新已可用。账号仍为注册/空间拥有者，无默认超管；首次初始化只提出建议，未擅自改变权限模型。T8旧密钥保留选择仍待答复。

## T9 — confirmed platform boundary and alpha.6 delivery
- Decision: user explicitly selected a real platform superadmin and platform management page; prior workspace-owner-only recommendation is superseded. Status: APPROVED and IMPLEMENTED in0bb0f51.
- Reason: multi-account/multi-workspace platform needs global administration distinct from tenant ownership. Global routes /_platform and /api/platform avoid collision with existing valid workspace slug platform.
- Security/compatibility: no default password, no automatic promotion of legacy users. One-time private operator proof plus human credentials; existing account claim requires its old password. Desktop owns proof handoff; server operator supplies it. Existing authenticated installs are prompted but may defer to continue workspace use. Parallel setup loser sees a login form.
- Transaction boundary: singleton platform lock serializes setup, account privilege/status mutations, registration gate/settings. Last active admin protected and actor rechecked; affected sessions revoked. Workspace creation and audit reused within transaction; shared form/list DSL extended with explicit global endpoint.
- Registration policy: enabled after initialization by default, configurable by superadmin. No password-reset or workspace-delete feature added.
- Integration: original T8 changes restored on main, migration order PlatformInitialization then Variables; T8 remains uncommitted and excluded from alpha.6. No decision on T8 secret-retention/rollback is implied.

## T8 历史变量回滚（已确认）
Decision：用户明确选择恢复历史变量值；revision变量快照以现有vault加密，AAD绑定workspace/revision，随历史删除。Reason：维持精确回滚。Alternatives：使用当前变量不保留旧密钥（未选择）。Tradeoffs：旧密钥可能已失效，UI提示。Scope：Compose变量引用，不扩展流水线。Status：2026-10-26用户已确认，实施中。

## T11 — creation-time app/pipeline templates
Decision: template CRUD plus shared form selection/parameter generation, no live binding. Reason: confirmed next scope reuses complete existing deployment/pipeline creation and execution. Typed .Values parameters only; app secret inputs are existing variable names and generate valueFrom references, never plaintext; pipeline secret explicitly rejected until engine supports variables. Tradeoffs: template updates require explicit reload; deletion leaves created resources intact; no service config file templates or marketplace. Status: implemented and locally accepted 2026-10-26; no release/version change.

## T12 full product completion — APPROVED 2026-10-26
User explicitly confirmed complete product scope including Docker/native/Swarm/K8s/Helm/artifacts/configfiles in addition to remaining navigation and import/export. External hosted Git platforms only (GitHub/GitLab/Gitee/Codeup), no internal Git hosting. Cron explicit timezone; missed schedule not caught up, overlapping skipped with record, retries default off but configurable. History retained until admin sets retention days. Alerts in-app and configuredWebhook. Implement in stages, real acceptance, no release requested.

## T12 alerts — APPROVED
Decision: user confirmed configurable thresholds, one unresolved event during continuous abnormality, record recovery, one Webhook attempt for trigger and recovery, failure recorded without retry. Reason: avoid notification storms. Scope: alerts stage3, no unsolicited external notification; tests use owned local receiver. Status: confirmed, implementation next.

## T12 external repository authorization — APPROVED
Decision: user explicitly says implement now; prefer browser/web authorization where supported, use API authorization where web flow is unsuitable/unavailable. Reason: user should not have to manually provision every integration token. Scope: GitHub/GitLab/Gitee/Codeup connections, authorization status/expiry/reauthorization; encrypted credentials reused. Tradeoff: deployment operator must configure registered OAuth app credentials/redirects; no actual private provider accounts were supplied, do not claim live private authorization acceptance. Status: user confirmed, implementation pending; not blocked waiting for testrepo question.

## 2026-10-27 release scope amendment
Decision: user defers K8s/Helm, requests every other remaining feature completed/tested and next alpha published for testing. Release now explicitly authorized, supersedes prior no-release scope. Keep Docker/native/Swarm/groups/artifacts/config/import-export plus desktop fixes. Do not silently treat next alpha as only existing changes.

## T12 final correctness fixes
- Shared creation transaction uses stable existing workspace row lock; actual MySQL concurrent import confirmations proved gap/insert deadlock in prior ephemeral lock table. Reuse existing lock_workspace, no retry/fallback policy added.
- Scope audit found host_tags unused; implemented original many-to-many intent via shared host multiselect/filter/CRUD/import. Omitted tag_ids preserves existing associations; explicit [] clears. Referenced tags and groups follow existing refusal-to-orphan policy. Parent groups validated for same workspace/cycles.
- Local acceptance complete for non-K8s/Helm scope, external live provider accounts remain unavailable as already disclosed. Bump next authorized alpha to0.1.0-alpha.7; remote CI/Windows/signed assets are delivery gates, no further user confirmation required.

## alpha.7 release acceptance — 2026-10-27
Decision: publish authorized non-K8s/Helm completion as prerelease v0.1.0-alpha.7 at8b4125c. Main40386314056, tag40394778911, images40386314066/40394779052 allSUCCESS.19public assets/18checksums/5signed versions verified. Windows both scopes andalpha4/6 upgrades, connection reopening/tray/lifecycle passed. CI systemd/tmp fixture race and positional pipeline-form selector fixed without relaxing assertions. Live third-party private accounts remain unverified; no default admin password; K8s/Helm deferred. Status: DELIVERED, release notes disclose limitations.

## Deployment editing UI — confirmed 2026-10-27
Decision: deployment configuration is a form; no drag/reorder or graph controls. User explicitly distinguishes build workflow visualization (React Flow/GitHub Actions style) from deployment settings. Scope: existing application manifest editor, preserve source editing and existing server contract; no new build graph implementation in this correction. YAML parser dependency used to preserve existing YAML/JSON editing safely. Status: deployment editor implemented, final browser acceptance pending.

## alpha.9 release acceptance — 2026-10-27
Decision: deliver authorized form/menu/repository/pipeline corrections as prerelease0.1.0-alpha.9 atfe4db1a; preserve publicalpha8tag/image, alpha8desktopneverpublished. Reason: alpha8 gates exposed draft reset and native rollback race; both fixed and regression verified. Main40443729070/tag40445832180 SUCCESS; main/tag images40443729071/40445832022SUCCESS. TagSwarmfixture cleanup race required unchanged full3-runjob rerun, final3x53PASS; no product assertions relaxed.19publicassets/18checksums/5signatures/versionbindings/anonymousOCIamd64+arm64PASS. Scope: deployment form, not build graph; K8s/Helm deferred, real private provider OAuth accounts still unverified. Status: DELIVERED; no further release action pending.

## Dynamic platform OAuth and unified repository creation — 2026-10-27
Decision: user requests dynamic platform app configuration and explicitly rejects repository/auth tabs. One repository create/edit form chooses GitHub/GitLab/Gitee/Gitea/Codeup/plainGit; provider web OAuth or validatedPAT then actual repositoryselection; plainGit inline password/SSH/token atomically saved withrepository. Reason: priorPATshortcut onlycreatedcredential and didnotconnectprovider. Alternatives: separateauthorizationtab/manualcredentialbinding rejectedbyuser. Scope: existingplatformsettings+sharedResourceForm+connection/vault reused, noGit hosting, noextraAPI-tokenmodule. Appsettingssuperadminonly/versioned/audited/encrypted; envfallbackuntilwebsave, storedsnapshotauthoritative thereafter; secretomitted/blankretains, disablekeepsconfig. Workspaces authorize separately; existingactor/providerconnection IDs preserved onreauthorization. PATtargetsboundtoconnectionindependentfromOAuthenable. CodeupAPIhasnoPATuseridentity, requiresGitusernameandorganization forcentralAPI; listverificationneverclaimedidentityverification. GiteaOAuth+PATincluded; marketGiteafileadapternotexpanded. BrowserCOOPisolationusesstate-boundrandomBroadcastChannel, nosecretstoredinbrowserstorage. Status: implemented/localacceptancePASS; realexternalprivateaccounts andinstalledWebViewuntested, no newreleaseyet.

## T14 multi-environment pipelines — APPROVED
Decision: user explicitly selected "同一流水线支持多个环境，运行时选择（推荐）" on2026-10-27. Implement multiple environment bindings per pipeline; choose one at trigger; freeze chosen environment's executor/variables into history. Existing apps/deployments and tags reused, no duplicate app registry. Status: approved, implementation starting. Earlier pending-environment statements superseded.

## T15 explicit user correction — 2026-10-28
Decision: code connection consists of platform + auth, existing credentials reusable; repository/branch chosen at pipeline build configuration. Supersedes previous decision requiring repository choice at connection creation. Reason: user explicitly rejects premature branch/repository binding and repeated credential input. Scope: connection management and pipeline source selection; preserve old source bindings/history. Status: APPROVED by explicit request; implementation pending.

## T16 Runner lifecycle required in next alpha — APPROVED
Decision: user explicitly says “agent runner 这个版本就要” after discussion of service installation, auto recovery and graceful automatic upgrade. Include Linux/macOS/Windows native services/autostart/crash restart and drain→verified upgrade→healthcheck→rollback in next alpha, not a later release. Existing network reconnect retained. Boundary: brief agent offline during replacement is disclosed; no zero-disconnect/automatic failed-job resume claim. Scope includes necessary signed artifacts and native platform acceptance. Status APPROVED, not implemented.

## T17 desktop unattended Windows updates — APPROVED 2026-10-28
Decision: user approved independent updater, ordinary helper for CurrentUser and protected initially-authorized native updater service for AllUsers. Preserve graceful task drain and automatic original-user restart; eliminate repeated installer wizard/UAC on already provisioned installs. Old installation migration may need one authorization; no OS privilege bypass. Scope: desktop Windows update lifecycle plus necessary signed broker/installer/native tests. AgentRunner supervisor remains separate. Implementation plan docs/plans/t17-desktop-unattended-updates.md; not implemented/accepted yet.

## 根目录共享项目记录 — 2026-10-29
- Decision：将原 `.claude/decisions.md` 移至根目录 `ADR.md`，原 `.claude/task-state.md` 移至 `MEMORY.md`。ADR 保存长期决策，MEMORY 保存当前状态、限制、验证证据和交接记录。
- Reason：用户要求保留有价值的记录并移至根目录，供不同开发工具共同使用；采用标准拼写 MEMORY。
- Scope：项目文档及其引用；不改变运行时行为。原路径不再维护。
- Status：已实施。历史记录保留，当前状态摘要优先于历史检查点。

## 工作空间 ID 与统一资源路径 — 2026-10-30
- Decision：用户明确选择统一资源路径、去掉菜单分组。页面 `/workspaces/{workspaceId}/{resource}`，API `/api/workspaces/{workspaceId}/{resource}`；节点为 `nodes`、主机分组为 `node-groups`。平台页面 `/platform/{resource}`。菜单和面包屑保留业务层次。
- Identity：使用数据库已有雪花 ID，JSON 和浏览器全程保留十进制字符串。名称/slug 不再作为接口作用域索引；保留 metadata，不修改既有 ID、数据和权限资源名。
- Operations：HTTP 方法配合名词子资源（`runs`、`connection-tests`、`cancellations`、`renderings` 等）；排序用 PATCH `ordering`，批量删除用 DELETE 集合。共享资源用 `scope` 查询参数。
- Compatibility：旧页面书签在登录后通过身份中的可访问工作空间映射为 ID，保留详情和查询；API 拒绝 slug，不增加旧 API 别名。Runner 机器连接协议与安装分发端点维持兼容。
- Supersedes：旧的 slug/菜单分组页面路径和 `/actions/{verb}` 接口约定；不涉及数据库迁移。
- Status：用户已批准，当前实现以 MEMORY.md 验证记录为准。

## Windows terminal start and resource detail layout — 2026-10-30
- User requests a user directory as the default Windows terminal CWD. Prefer own user profile, then active console/RDP user profile when running as LocalSystem; no logged-in user falls back to PUBLIC/system drive. Do not change service identity or permissions.
- All schema-driven detail pages reuse ResourceForm with dedicated read-only section/field styling and available width. Existing editors, secrets, permissions, actions and routes retain their behavior.

## 节点报警上下文与应用菜单 — 2026-10-30
- 用户要求节点详情新增报警规则时保留层级与上下文。复用 ResourceForm 在详情弹窗内创建，固定关联当前节点，忽略外部查询中的复制和目标预填；保存后刷新当前规则列表，保存及取消均不跳转到其他模块。不增加重复 API 或页面资源路由。
- 一级菜单“部署”改为“应用”，共享导航定义同时更新菜单、无障碍名称和面包屑。现有资源 URL、部署操作名称及 API 权限语义不变。
- 已随 `v0.1.0-alpha.21` 交付，源码 `2d9d3b5`；完整 CI 和实际浏览器验收通过，4291 开发服务已更新。后续状态以 MEMORY.md 顶部为准。
# Codeup PAT contract hardening — 2026-10-30

Decision: extend the existing repository adapter and shared checkout UI, retaining named connection IDs, vault references, ownership/workspace permissions and native Git credentials. Verified against current Aliyun PAT API docs: central uses organizations/{organizationId}, Region omits it; repositoryId accepts the encoded FULL path including organization; lists are arrays with x-next-page/x-total-pages. Use header pagination with existing count fallback; decode URL path once before encoding an API segment, using the already locked percent-encoding crate as a direct dependency. Add paged branch suggestions and current-page retry without changing an entered ref. Distinguish upstream authorization/permission/rate/service errors without exposing response bodies or forwarding credentials through redirects. No AccessKey integration, Git hosting or execution-platform expansion. Live Aliyun account acceptance requires a locally configured connection; fixtures must never be represented as live cloud acceptance.
## Credential management module boundaries — 2026-10-31
User requires separate host, build and application authorization pages. Reuse one encrypted credential store with immutable module scope and scoped lists/pickers; retain existing credential permissions. Use existing REST resource `/workspaces/{id}/credentials?scope=host|build|deploy`, keeping menu/breadcrumb context. Upgrade preserves IDs, ciphertext and existing references; host-referenced legacy credentials belong to host, marketplace-referenced credentials to deploy, other legacy credentials retain build ownership. Existing historical references continue to resolve; this change does not redesign repository-connection ownership or runtime RBAC.

## Optional NATS JetStream server clustering - APPROVED 2026-10-31
Decision: user approves NATS JetStream for node connection ownership and cross-instance commands/terminal/files/monitor access. Preserve standalone operation without broker. Use expiring ownership with fencing, bounded streams and no mutating-command replay. Owner loss ends existing terminal; Runner reconnect allows a new session. Monitoring recent history remains owner memory (one hour); no fabricated backfill or long-term TSDB this round. Scope includes cross-instance resets and upgrade/task exclusion. Shared business database and vault master key required; separate data directories per server. Status: approved, implementation/testing in progress, not delivered.
# Repository connection events and list grouping (2026-10-31)
- Decision: reuse private named connection ownership, workspace repository permissions, encrypted vault, shared resource form/action dialog and shared resource table. A connection receives a monitoring tab; repository lists optionally group the current remote page by full namespace.
- Event ingress: platform-authenticated public callback, narrow browser-CSRF exemption, bounded body, provider-aware normalization, explicit all/specified repository filtering. Codeup repository hooks do not expose repository creation/deletion; disclose this and do not infer events.
- Cluster behavior: shared SQL transaction and unique authenticated-body digest admit each payload once across replicas before one bounded outbound HTTP attempt. No automatic delivery retry or durable job queue is introduced. An interruption can leave a pending notification; this limitation is displayed and documented.
- Secrets: encrypt complete settings using the existing connection/workspace-bound vault context; callback secrets and notification URLs are write-only. Deleting a connection removes its event settings and history.
- Verification: isolated API acceptance 120 checks, real Chromium grouping/settings/responsive acceptance, server 151 passed/4 existing ignored, new Codeup old/new payload tests. Actual cloud accounts/webhooks remain unverified.

## File browser and repository namespace navigation - 2026-10-31
- User requires a default-off hidden-file switch on all platforms and switching among all mounted disk partitions. Reuse host monitor disk enumeration and existing host command channel for Windows hidden/system attributes; no incompatible Runner frame or forced service upgrade.
- Repository grouping is a directory browser, not an expanded/collapsible flat list: direct child folders/repositories, parent/breadcrumb navigation and shareable folder query. Include every provider page in the directory index while list mode preserves upstream pagination. Implement through the shared table adapter.

## Complete Compose quickstart - 2026-10-31
- User requests one-command deployment including SQL, NATS and Redis. Provide common persistent/authenticated services with mutually exclusive PostgreSQL/MySQL override files; Python generates stable random credentials and validates/waits for Compose startup. Repeated startup must preserve master key and refuse accidental database switching.
- Redis is optional infrastructure, not an application dependency until actually integrated. This Compose is explicitly single-host; HA requires external database HA, a multi-node JetStream cluster and distinct application instance volumes. Default image is the published immutable version tag rather than latest.

## 2026-10-31 ? Terminal directory compatibility and workspace tool lifetime
- Use remote node platform metadata (readonly OS/agent version), with drive-path inference for missing legacy metadata, to select directory startup syntax. Never use the browser OS to decide remote shell syntax.
- Keep current Runner protocol/services unchanged for legacy support. CMD directory selection uses a literal encoded resolver and PUSHD; run UTF8 codepage selection on a separate line before FOR output decoding. Legacy service-profile home resolution changes cwd only, not user identity or PATH. Existing terminal permission remains sufficient; ConPTY cursor reports must flow during metadata loading.
- Workspace terminal/files tabs mount on first use and retain their component/session until the pane/tab closes. Reuse Radix Tabs and the shared form/table contracts for subscription header actions and full-width cards.

## Explicit Windows terminal runtime account ? 2026-10-31
- User confirms node-level terminal runtime account configuration to access user-installed tools and login configuration; cwd-only changes do not change the LocalSystem identity.
- Bind existing host-scoped password credentials through shared ResourceForm; secrets stay vault-encrypted and never appear in node JSON. Only newly opened Windows Runner terminals use the configured account. Files, monitoring, pipelines and existing sessions preserve their identity. SSH terminals retain SSH credentials.
- Use LogonUserW, loaded profile and CreateEnvironmentBlock, ConPTY/CreateProcessAsUserW with target-user home; terminate descendant processes through a job on session close. Failed logon is an error, never a silent SYSTEM fallback.
- Separate TerminalUserStart request and advertised capability prevent old Runner versions from silently ignoring configuration. Reuse existing opaque cluster session relay. No new middleware, service identity changes, or automatic interactive-user impersonation.
- Status: UI/API/protocol/failure-path integration and regression tests passed; local server updated. Privileged native success validation remains pending after OS UAC cancellation. Installed Runner remains unchanged; capability not yet released.

## Runner install scope selection (system / current user) — 2026-10-31
- Decision: Runner installation offers 系统服务 or 当前用户 on Windows, Linux and macOS (UI connection command + install scripts). Linux/macOS reuse the existing `service install --user` (systemd --user / LaunchAgent). Windows current-user mode registers a per-user logon Task Scheduler task (no administrator, no stored password), state under %LOCALAPPDATA%, running only while the user is logged on.
- Reason: lets terminals/commands use the user's own identity, PATH and tool logins (e.g. npm-global codex) without changing SYSTEM installs or storing Windows passwords.
- Alternatives rejected: SYSTEM-wide codex install (runs AI tooling as SYSTEM, separate login); Windows service under a user account (needs admin, password, logon right); interactive-user token impersonation from SYSTEM.
- Supersedes "Explicit Windows terminal runtime account" above: user chose to withdraw that uncommitted feature (not released). Full pre-withdrawal diff kept in ignored data/maintenance/pre-user-runner-full.diff plus windows_terminal.rs.bak/test-terminal-accounts.mjs.bak.
- Constraints: existing SYSTEM installations and default behaviour unchanged; no hidden window flashes; self-update/rollback supervisor reused unchanged; old Runner releases must be refused explicitly for Windows user mode.
- Status: IMPLEMENTED and released in v0.1.0-alpha.25 (a84b74e).
- Addendum (user request, 2026-10-31): wherever the Runner install command is shown, also provide a one-click uninstall command for the same platform and install scope. It removes the native registration and the default installation directory (program, connection credentials, host key, logs); system scope requests administrator/sudo, current-user scope does not. The CLI `service uninstall` keeps its data-preserving behaviour.

## Release alpha.25 scope additions — 2026-10-31
- Node detail tab "报警监控" renamed "报警" (global sidebar entry unchanged).
- Node monitor network charts show physical adapters by default, hiding loopback/container/hypervisor/VPN/OS-filter interfaces by a name heuristic, with a "显示虚拟网卡（n）" toggle; if every adapter looks virtual, all are shown. UI-only: the Runner still reports every interface; protocol unchanged. Reason: mainstream dashboards (Zabbix discovery filters, Grafana node_exporter device filters) exclude virtual interfaces by default.
- User-visible "授权认证" renamed "凭据" everywhere (menus, permission labels, forms, server messages, docs). API path /credentials, data and permission keys unchanged. Reason: the items are login/access secrets; "凭据" matches existing "登录凭据" wording and common usage.

## Chat robot webhook formats — 2026-11-01
- Problem: repository monitor and alert notifications always POST Ferry's generic JSON. WeCom/DingTalk/Feishu robots reject it but still answer HTTP 200 with an error code, so deliveries showed "已投递" while nothing arrived (user's WeCom group).
- Decision (user-confirmed): detect official robot endpoints by URL (qyapi.weixin.qq.com/cgi-bin/webhook/send, oapi.dingtalk.com/robot/send, open.feishu.cn|open.larksuite.com/open-apis/bot/v2/hook/) and send each platform's native readable message; judge success by the platform's errcode/code, reporting the platform error otherwise. Any other URL keeps the existing generic JSON and 2xx semantics. One shared helper serves both repository monitor and alert deliveries. Robots requiring signatures/keywords are not configured specially; their rejection is reported verbatim.
- Alternatives rejected for now: explicit channel field in forms (needs form + config migration).
- Release: alpha.27, separate from in-flight alpha.26.
- Addendum (user request "telegram WhatsApp 等能推送都做进来"): also recognise URL-only push channels — Telegram Bot API sendMessage (chat_id taken from the URL query), Slack incoming webhooks (hooks.slack.com/services/…), Discord webhooks (discord.com|discordapp.com/api/webhooks/…), Google Chat space webhooks (chat.googleapis.com/v1/spaces/…/messages) — each with its native body and success rule. WhatsApp is NOT included: the Cloud API needs a bearer token header, a recipient number and Meta-approved templates for business-initiated messages, which a URL cannot carry; it needs dedicated form fields and is deferred.

## Detailed repository events and retention — 2026-11-01
- Decision (user: "有需要的都要有，不能太简陋，要做全"): repository events carry structured detail — push commit range (SHA, full message, author, time, link; ≤20 with total), before/after, forced, compare link; branch/tag head commit and annotation/tagger; merge request number/title/full description/state/branches/author/merger/reviewers/merge commit/times/link; repository visibility/description/url. Stored as nullable JSON `repository_events.detail`; list shows a summary; a read-only detail page (shared form engine, new generic `records` field type) shows everything.
- This reverses alpha.24's minimal design (empty actors, no PR bodies in events). Kept: baselines still hold only names/SHAs/fingerprints (detail lives in event records, never the encrypted baseline); author e-mails are never stored.
- Operators: webhook mode uses the platform's pusher/merger/deleter. Polling cannot know who acted: pushes/new branches show the newest commit's author, new PRs the author, merges the merger — each labelled as inferred; deletions and other unknown operators stay empty with an explicit note recommending event push.
- Polling fetches branch commits (one page of 50) outside the workspace lock; failures add a note and never fail the poll.
- Retention (user suggestion): workspace setting `repository_event_retention_days` (0 = permanent, default 0, preserving the existing "history kept unless an administrator sets retention" policy); pruned every 10 minutes in batches with an audit record.
- Status: released in v0.1.0-alpha.27 (fe24f95).

## Compose quickstart as a one-command shell script — 2026-11-01
- Decision (user: should be `curl … | sh`, not Python): replace scripts/quickstart.py with POSIX `scripts/quickstart.sh`, run as `curl -fsSL https://raw.githubusercontent.com/7link-team/ferry/main/scripts/quickstart.sh | sh [-s -- options]` without cloning or Python. It creates/reuses a deployment directory (`./ferry`, `--dir`), downloads the Compose files of one release tag, pins `FERRY_IMAGE` to that same release, and keeps the previous semantics (random reusable secrets, database switch refused, health wait, setup token, `--init-only`, `--without-redis`).
- Version: latest published release from the releases Atom feed (includes pre-releases, not subject to the anonymous API rate limit, which was exhausted during verification), GitHub API as fallback, `--version` to pin. Fixes the stale alpha.24 pin; compose.production.yaml no longer defaults FERRY_IMAGE.
- Windows runs it in WSL or Git Bash. Tested by e2e/deployments/test-quickstart.sh with stub curl/docker (CI runs it under dash).

## Compose quickstart one-command upgrade — 2026-11-01
- Decision (user asked whether the quickstart supports one-click upgrade): `quickstart.sh --upgrade [--version vX] [--dir D]` upgrades an existing deployment in place. Other configuration options are rejected with --upgrade; addresses/secrets stay as they are in `.env.production`.
- Order: read current tag from FERRY_IMAGE (digest or non-release tags refused → manual) → resolve target (Atom/API or --version) → same version no-op → refuse downgrades by semver (pre-release < release, numeric identifiers compared numerically; migrations are forward-only) → database dump through the running DB container (pg_dump --clean --if-exists as postgres / mysqldump as root via in-container env; failure aborts before any change) → backup env + Compose files to `backups/<UTC>-<old>-to-<new>/` (umask 077) → stage all new release files in `.upgrade/` then swap → only FERRY_IMAGE tag changes (registry part kept) → config/pull failure restores files, services untouched → `up -d --wait`; unhealthy prints exact rollback commands, no automatic DB restore.
- Redis profile kept iff a redis container exists. Application/JetStream volumes are not part of the backup (documented).
- Alternatives rejected: automatic database restore on failure (risky against a partially migrated DB without operator review); recording redis choice in the env file (existing deployments lack it).
- Status: implemented, stub-tested (e2e/deployments/test-quickstart.sh, 30 PASS); no real-container upgrade run (no Docker locally).

## Compose HTTPS domains through a script-generated Caddy proxy — 2026-11-01
- Decision (user: no FERRY_PUBLIC_URL, several domains, commands show the domain in use, ship without a release): `quickstart.sh --domain NAME` (repeatable) records `FERRY_DOMAINS`, allows those hosts, sets secure cookies, and generates `compose.https.yaml` + `caddy/Caddyfile` in the deployment directory (Caddy 2.10, ports 80/443, egress network, `caddy-data` volume, automatic Let's Encrypt issue/renew, HTTP->HTTPS redirect). `--allow-host` (repeatable) replaces `--public-url` for plain-HTTP LAN access and cannot be combined with `--domain` (Secure cookies). Access options passed to an existing deployment replace the recorded ones; secrets never change. Removing the domains stops and removes Caddy.
- The proxy is generated by the script (served from main), not shipped in the release Compose files: it does not depend on the Ferry version, so existing deployments get it without a release.
- FERRY_PUBLIC_URL: never read by Ferry (commands come from the request Host, scheme from secure cookies). Removed from compose.production.yaml/compose.yaml; the script keeps it only while a deployment's compose file still requires it (releases up to v0.1.0-alpha.29), set to the first domain.
- Redis choice now recorded as FERRY_REDIS; deployments without it keep Redis iff a redis container exists. Reruns read the database from the env file.
- Verification: stub tests; official docker compose v2.39.4 config with the published alpha.29 files and the new files; real Caddy 2.10 + Ferry server for two *.localhost domains (HTTPS, redirect, per-domain Runner commands, Secure cookies, unknown host 403). Real Let's Encrypt issuance needs a public server (sslip.io on the user's server).

## Self-service profile: name, login email and password — 2026-11-01
- Decision (user chose "本人在「个人资料」里改"): the signed-in user edits their own name, login email and password at `/account` (GET/PATCH `/api/profile/1`, a single-record form like the platform settings, rendered by the shared ResourceForm). Reached from the workspace account menu and the platform management header.
- Rules: the name needs no password; changing the email or the password needs the current password (wrong/missing -> 400). Emails are normalised like registration (trim + lower-case) and must be unused (409). New passwords follow the registration length rule. Optimistic `version`. Email/password changes delete every other session of the user and keep the editing one. Audited as `update-profile` (changed fields; old/new email; never a password).
- Administrators cannot change another user's email or password (account takeover risk); the platform user form keeps email/name read-only. No email verification: the platform has no mail delivery.
- Verification: e2e/platform/test-platform.py (8 new checks, 31 total) and e2e/platform/test-platform-ui.mjs (profile flow in Chromium).

## Workspace lists show the user's own relation — 2026-11-01
- Decision (user: each workspace should show the role, so one can tell created from joined): `/api/platform/workspaces` items and `/api/me` workspaces carry `relation` = owner (created it; ownership never changes) | member (joined; `my_role`/`role_name` is the role) | none (a platform administrator who has not joined). `/me` no longer replaces a superadmin's real roles with a blanket "平台超级管理员" (kept only for unjoined workspaces); permissions stay full. Shown as the platform list column 「我的角色」 and in the workspace switcher: 拥有者（我创建的） / 角色（已加入） / 未加入（平台超级管理员）.
- The platform list's enter action uses an explicit LogIn icon instead of the label-derived fallback ellipsis.

## Referenced records are shown by name — 2026-11-01
- Decision (user: lists must not show raw IDs such as 流水线 ID/触发人 ID; APIs carry both ID and name; pages show the name, the ID is optional; check other pages too): `crates/server/src/names.rs` attaches `*_name` next to reference IDs in one query per referenced kind, scoped to the workspace (users global, display name only); unresolved references get "" and pages show "已删除（ID …）", absent ones "—".
- Applied to list/detail responses that are displayed: pipeline runs list + detail (pipeline_name, triggered_by_name, host_name), pipelines list (repository_name, target_name by target_kind), pipeline artifacts list (pipeline_name, run_number), deployments list (target_name), deployment revisions list (deployment_name, triggered_by_name). Single-record GETs that feed edit forms are unchanged so saving never round-trips name fields. Exports gain the name columns (export files are not import templates).
- Filters that asked for typed IDs now choose by name (artifact pipeline, revision application, alert rule, cron job, marketplace source when readable). The manifest editor's artifact source chooses the pipeline and an optional successful build run by name when it knows the workspace; the stored manifest still holds IDs, and choosing another pipeline clears a pinned run.
- Not changed: variables' scope_ref still typed (depends on scope); Actions jobs on Windows hosts remain unsupported (act worker is Linux/macOS).

## Pipeline runs snapshot the names they started with — 2026-11-01
- Decision (user chose "存快照，显示执行时的名称"): `pipeline_runs` gains `pipeline_name`, `host_name`, `triggered_by_name` (VARCHAR(255) NOT NULL DEFAULT '', migration `pipeline_run_names_v1`), written when a run is created, like the existing `environment_name`. History shows the names as executed after a rename or delete. `names::attach` keeps a name the response already carries, so runs recorded before the migration (empty snapshots) are still named live from their IDs.

## GitHub Actions pipelines on Windows hosts — 2026-11-01
- Decision (user: a YAML with only `run` steps must not be refused just because act cannot run on Windows; chose to make the existing act engine support Windows rather than add a second engine): Windows runner hosts execute Actions jobs in host mode (`image: host`). Container images remain Linux-only and are refused on Windows with a clear reason.
- Server (`windows_shell.rs`): the server's POSIX job scripts run on Windows through Git for Windows' `sh.exe` (located via `git --exec-path`; Git is required there to check out code). Each command is written to a script file, so it never depends on cmd.exe quoting. Paths are native with forward slashes (`C:/…`); the private job directory lives in the account's %TEMP% and is limited to that account and SYSTEM with icacls. System tools are called by full path (`%SystemRoot%\System32\whoami.exe`, `icacls.exe`) because Git's optional Unix tools on PATH shadow `whoami`.
- Runner: `cmd /S /C "<command>"` via `raw_arg`. Before this, `Command::arg` escaped inner quotes as `\"`, so every quoted command on a Windows runner failed (proved with a minimal program and a runner test). The server probes the fix (`echo "ferry"`) and asks to upgrade older runners instead of misreporting missing Git.
- Worker (done by Codex CLI in a separate worktree, reviewed and re-verified): builds windows/amd64 and windows/arm64 (`.exe`); every host process is created hidden (CREATE_NO_WINDOW/HideWindow, via the fail-closed actpatch); unspecified shells prefer `pwsh`, else Windows PowerShell 5.1, invoked with UTF-8 output and a BOM'd script; command files written as UTF-16 by PowerShell 5.1 are decoded before parsing and masking. Two real masking defects were found and fixed this way (code-page output corrupting Unicode secrets; UTF-16 GITHUB_OUTPUT).
- Limitation: Windows cancellation is taskkill (forced), so post steps may not run.
- Verification: worker `go test` on Windows 19 PASS/2 SKIP, linux+darwin vet; `e2e/pipelines/test-actions-windows.py` real server + current-user runner + worker on this Windows machine 9 PASS; CI runner-services (Windows) runs both and gates releases.

## Pipeline v2 decisions D1–D17 — confirmed as recommended (2026-11-02)
- Decision: user accepted all recommendations in docs/architecture/pipeline-v2.md §27 (D1–D13) and docs/reference/pipeline-feature-benchmark.md §3.1 (D14–D17): worker evaluate subcommand for server-side expressions; S3-compatible artifact store for clusters; YAML on.schedule rejected in favour of cron jobs; trigger_run_as rebinding to last definition editor; legacy JSON frozen with converter; Windows native shell jobs in P3; robot-webhook notifications without email; phase order P0→P1→P2; reruns create new runs with copied artifacts; concurrency in envelope settings with queue_latest default for event triggers; fork MRs never auto-run; environment protection gates; trigger_environments mapping; pipeline-level permissions in P2; admin bypass off by default with per-environment switch; draft/publish where event and schedule triggers use the published revision (P1); generic secret webhook trigger (P1).
- Scope: design only; development not started (user waiting on another session). Checklist §3.2 items still need folding into the design before T18 task breakdown.
- Status: CONFIRMED.

## Product scope expansion to a three-plane workflow platform — confirmed (2026-11-02)
- Decision: user requires that everything Aliyun Flow, n8n and ComfyUI can do is available in Ferry. Ferry expands from an ops platform to "研发交付 + 通用自动化 + AI 内容生产". Three execution planes share one shell (triggers, credentials, queue, approvals, versions/publish, runs, artifacts, canvas): (1) host job plane = pipeline v2 (Actions YAML, Flow parity); (2) dataflow node plane = self-built n8n-style engine (item dataflow, control nodes, sandboxed code, HTTP/webhook response, LLM/agent, integrations added in batches); (3) AI engine plane = **self-built** ComfyUI-style capability (typed node graph, input-signature caching, queue/progress/preview, model management, generation nodes); full ComfyUI ecosystem compatibility NOT required, functional coverage is.
- Constraints: n8n source must not be embedded (Sustainable Use License forbids commercial redistribution) — behaviour reference only. ComfyUI is GPL-3.0 — no code copying; self-implementation only. Supersedes general spec §1 positioning and the v2 "single definition format" principle (dataflow graphs need a second graph format); v3 overall design must state both.
- Order: v2 P0 (leases/concurrency/revisions, shared by all planes) first, then v3 shared shell and data model, then v2 P1 and new planes in parallel.
- Status: CONFIRMED; v3 overall design not yet written.

## v3 decisions V13–V14 confirmed; PRD before development (2026-11-02)
- V13: JS code/expressions run in a separate low-privilege sandbox process (ferry-sandbox), no vault key or DB access; S1 starts with a technical spike.
- V14: Not built: hosted build clusters, package-protocol artifact repository, Go-template YAML pre-rendering. K8s batch/blue-green/canary ships with the application module's K8s plan. Other Flow gaps handled per v3 §18.2.
- V15 CONFIRMED 2026-11-02 after explanation: public pages (form trigger, chat trigger, external review, read-only run share) recommend a separate FERRY_PUBLIC_ORIGIN; without it fall back to same origin with strict CSP and no session access; public access per workspace stays default-off (V9). V1–V12 recommended, not yet explicitly confirmed.
- User direction: no development task breakdown now; produce the capability inventory (v3 §18.5) and a complete PRD first.

## D5/D6 superseded by implemented decisions (2026-11-02)
- D6 (Windows native PowerShell executor in P3, recommended 2026-10-31) is superseded by the 2026-11-01 user decision to make the existing act engine support Windows host mode, which is implemented and verified ("GitHub Actions pipelines on Windows hosts — 2026-11-01"). The blanket D1–D17 confirmation on 2026-11-02 approved a stale recommendation; the specific, earlier, implemented user choice prevails.
- D5 (freeze legacy JSON + converter) is superseded by commits c32c4ee/02df78a, which removed the legacy pipeline format (convert on write and by migration) so all pipelines run as Actions workflows.
- v2 design header, PRD (FR-PIPE-01, NFR-COMP-02, §12, Q02) and capability inventory are annotated accordingly. Found by the PRD drafting review (Q02).

## v3 V1–V12 and PRD open items Q03–Q15 confirmed as recommended (2026-11-02)
- V1–V12 confirmed as recommended in docs/architecture/workflow-platform-v3.md §16 (V6/V7 concrete model families and providers still chosen before S4/S3).
- Q03 permissions: workspace permission is the ceiling; object roles (owner/all/run/view) granted within it; group grants inherited by members and unioned with object grants; no explicit deny; ownership transferable to members with edit permission.
- Q04 skip failed job: requires the object's "all" permission; only failed/timed-out host jobs; approvals, deploy tasks and environment gates cannot be skipped; downstream continues; audited.
- Q05 merged MR runs check out the exact merge commit from the event, never the target branch head.
- Q06 problem severities: block save (syntax errors, expression interpolation in host commands); block publish (missing credentials, host bindings, models); block execution (budget enabled and price missing; model not ready on target host); everything else warns.
- Q07 publish version name required, 1–64 chars, unique per definition; change note optional ≤200 chars.
- Q08 non-approval human tasks: assignees follow approval rules; default timeout 7 days → fail; external review links valid 72 h and revocable; edit tasks autosave drafts every 30 s.
- Q09 public form defaults: 20 MB per file, max 5 files, 10 submissions per IP per minute; captcha off by default, switchable.
- Q10 queue view shows cluster-wide aggregate with concrete reasons (concurrency group/host/GPU); members see their workspace only.
- Q11 statistics: success rate = succeeded/(succeeded+failed); duration excludes queueing, waiting shown separately; costs summed per credential currency, no FX conversion; unpriced shows "—".
- Q12 archive auto-unpublishes (triggers and public entries stop), history kept, restorable as draft; only archived definitions can be deleted.
- Q13 routes/REST follow general spec §6 (no DELETE bodies; noun sub-resources); new pages /workspaces/{id}/workflows, /executions, /assets, /models, /human-tasks.
- Q14 pipeline execution identity binds at publish (aligned with workflows and D16); saving drafts does not rebind. This amends D4's save-time rebinding.
- Q15 inventory rows with evidence gaps stay "未开始" until V6/V7 selection; no early commitment.
- Precedence: where these conflict with v2/v3 technical docs, the PRD and this entry prevail; technical docs are aligned at task breakdown.
- User also approved committing and pushing the finalized documents after the PRD review.

## PRD review follow-up defaults (2026-11-02, under the user's "按推荐" approval)
- Skip failed job (Q04) ships in P2 together with D14 object permissions; no interim substitute for the "all" permission. Skipping creates no new attempt: the job becomes skipped with skipped_by/reason, the failed attempt's logs stay in history.
- Human "return for changes" (Q08): reviewer returns with a required comment (≤500 chars); the task ends with decision=returned and the graph decides what follows (e.g. a redo loop). Same for external review.
- Public uploads (Q09): allowed types come from each form field's declaration; configurable upper bounds 200 MB per file and 20 files; chat: 20 messages per minute per session, uploads follow form rules.
- Statistics (Q11/M1): time buckets use the workspace timezone (default server timezone); waiting time is excluded from duration and shown separately; zero denominator shows "—"; recovery time = time from a failed run to the next succeeded run of the same definition, averaged over the window; per-job failure rate is included.

## Controlled state presentation (2026-11-04)
- Operational values belong to backend contracts, never editable workspace vocabulary: host, pipeline, deployment, cron, alert, repository and insight state sets cannot be replaced, extended or removed through dictionary CRUD or import.
- Dictionaries configure presentation only: labels, per-locale overrides, colors and order. Legacy system labels are recognized in all six supported languages and projected into multilingual metadata at read time; custom literal names remain literal. Generated default translations are removed before persistence so later translation corrections remain effective.
- Frontend filters, badges, forms and exports resolve the active language from the same option metadata and always submit the fixed value. Environment and application-category dictionaries remain business vocabulary rather than operational enums.

## Conversation files, deletion and explicit group participation (2026-11-08)
- Decision: extend existing conversations with explicit human memberships and frozen per-Agent execution bindings. Private conversations keep owner-only access; group visibility requires explicit membership plus workspace permissions. Only explicitly selected @Agent targets execute; human messages without targets are persisted without model calls. Each reply retains its triggering actor; tool decisions and cancellation require that actor.
- Decision: reuse encrypted content_assets/ArtifactStore and asset reference GC for binary uploads; store per-upload filenames and conversation ownership, serve authenticated previews/downloads with byte ranges. Do not expose active HTML/SVG as same-origin documents. Existing UTF-8 attachment requests remain compatible. Model media comprehension is a separate adapter capability, not implied by upload.
- Decision: owner can delete an idle conversation with confirmation; reject while queued/running/stopping, transactionally release file refs and delete messages/events/turns/memberships. Never delete the user-supplied execution directory or native CLI history. Execution directory cleanup remains the managed-directory lifecycle work.
- Reuse/scope: Rust Server scheduler/leases, Scope, resource forms, themes, six languages; direct execution, no subagents, no new dependencies, no global CLI changes or production deployment.
- Validation: owner/member/nonmember/admin privacy, target-only dispatch, independent Agent native state, forbidden cross-conversation file references, range/download byte equality, deletion during execution, record cleanup; browser upload/paste/drop/audio and desktop/mobile flows. Status: implementation in progress.

## Conditional execution and branch projection - implementation design (2026-11-04)
- Scope: existing core.filter/if/switch contracts and core.merge append only; no new product defaults, dependencies, migration or UI. Remaining merge collision/join rules remain unresolved, not silently chosen.
- Reuse: graph parameter resolution, bounded QuickJS subprocess, immutable attempt snapshots and Journal atomic multi-port output. Optional internal capture_presence envelopes distinguish top-level undefined from null only for conditional operands; ordinary expressions remain strict JSON and nested undefined/nonfinite/functions remain errors. Literal operands are enveloped by the resolver too, preventing user object values from impersonating internal metadata.
- Routing: persist every declared output port, including explicit skipped branches. Upstream lookup flattens ports in manifest order; paired indices include preceding-port offsets. Merge waits for every predecessor terminal projection, then consumes inputs in index order; any_items excludes skipped/empty inputs and skips only when none has items, all_inputs skips on a skipped input while executed-empty inputs participate.
- Verification: sandbox presence/cache/syntax and bounded regex tests; conditional truth tables/type errors/missing/null; real HTTP branch routing, downstream paired lookup, merge empty/skipped, immutable restart recovery on isolated SQLite/MySQL. Multi-port pin/bypass semantics are not invented; unsupported execution combinations must reject explicitly until defined.
- Status: technically necessary implementation design within existing authorized workflow scope; not approval of unresolved PDR business decisions.

## Failed execution terminal bookkeeping - implementation design (2026-11-04)
- Problem: an executor error can terminate its parent execution while its activated node row still says running. That stale row must not look like ongoing work or become replayable.
- Design: extend the existing lease-fenced workflow finish transaction. Acquire the parent row in the same order as Journal, mark its running node attempts failed with only the bounded public end-reason code, then recheck lease/version/expiry in the final parent terminal update. Node and execution timestamps/versions commit together; succeeded and waiting historical rows and encrypted snapshots are preserved. No raw exception, expression or stop details enter public error fields.
- Reuse: existing execution lease/CAS, workflow_node_runs fields and transaction; reuse the Journal database fixture for real production-schema tests. No new table, dependency, product default, retry or continue/error-output semantics.
- Acceptance: runtime executor failures produce failed attempts with completion timestamps; completed attempts remain byte-for-byte unchanged; failed history survives hard restart; expired/stale owners and expiry injected before final write roll back all node/parent changes. Verify isolated SQLite and MySQL; fault-trigger injection remains SQLite-only and explicitly excluded from MySQL.
- Scope boundary: this fixes existing stop-on-error terminal bookkeeping. Outputless Stop nodes, retry, cancellation state codes, other error policies and undefined product defaults remain separate existing work; no claim those features are implemented.

## PDR-01 through PDR-05 confirmed as documented (2026-11-04)
- Decision: user explicitly selected the documented recommendations in both asynchronous confirmation questions: PDR-01 through PDR-03, and PDR-04 through PDR-05, in PRD section 15.10. The complete corresponding table rows are the approved rules, including their limits and edge cases; this record does not replace those details with an abbreviated interpretation.
- Scope: implement shared form/API validation and resource limits, human operation/protection defaults, trigger/session/notification rules, safe legacy production-authorization migration and the documented currency/month/reservation/rate-limit accounting rules.
- Constraints: implementation and tests remain in the isolated workflow worktree. Confirmation of migration behavior does not authorize applying that migration to running user deployments, publication, commit, push, merge or updating port 4291.
- Status: CONFIRMED. PDR-06 provider/model/hardware choices and the separate execution-timeout question remain unresolved; they are not implied by this approval. Continue all independently authorized work without requesting these five approvals again.

## Outputless Stop node - implementation design (2026-11-04)
- Scope: implement the existing core.stop contract on the current stop-on-error execution policy. Its resolved message/details remain in the encrypted attempt snapshot; public termination uses the existing bounded node_failed reason and a localized generic stopped message. It uses the same terminal transaction as other executor failures.
- Outputless history: freeze a default-false outputless flag in new attempt snapshots from the manifest's declared outputs. Empty output-port packets are permitted only for these authenticated snapshots, so mute/upstream-skipped Stop nodes can finish skipped without fabricating a main output. Old snapshots retain the prior nonempty-output rule. Ordinary nodes still reject an empty output-port packet; an executed empty main port remains valid and distinct.
- Boundaries: flat pins and bypass have no defined outputless routing contract and remain explicitly rejected for this node; this does not silently add ports to its manifest. Active Stop always fails, so always_output cannot turn it into success. No new state codes, retry rules, credential or external I/O.
- Verification: old-snapshot compatibility and output shape guards, node/parent failure atomicity and six locale strings; real active Stop/mute/upstream-skipped behavior, encrypted private details, immutable failure/skip history across restart on isolated SQLite and MySQL.

## Workflow ownership transfer - implementation design (2026-11-04)
- Implement FR-AUTH-02/05 and AC-AUTH-06 with POST /workspaces/{workspace}/workflows/{id}/owner-transfers, accepting only owner_id and version. Ordinary draft writes continue ignoring ownership fields. Only the current owner can transfer, including when the caller is a platform administrator.
- Reuse the workspace mutation lock, live caller reauthorization, object Edit checks and Scope::for_actor_in. Require explicit active workspace membership even for a superadmin recipient, then require the recipient's existing workspace and object editing permissions. No implicit grants or old-owner grant are added.
- Compare-and-swap owner/version and write old/new owner identifiers in the same activity transaction. Do not change revisions, production identity, publication pointer or in-flight runs. No migration or new dependencies.
- Validate with real isolated SQLite/MySQL HTTP: target membership/activity, workspace ceiling, object edit grants, owner-only authority, stale/concurrent requests, audit and revision preservation, scope/body injection, and restart persistence. UI confirmation follows the approved PDR-02 ordinary confirmation rule when the shared UI is implemented.

## Workflow publication ledger and identity - implementation design (2026-11-04)
- Implement the approved definition_publications table with append-only metadata, exact case-sensitive trimmed 1-64 character names, optional 200-character change notes and optional bounded request keys. Use the existing schema builder's explicit MySQL binary collation and unique subject/name and subject/request indexes. Do not backfill publications or run production migrations.
- Workflow publications use existing workspace update and run ceilings plus object Edit/Run. The publisher becomes run_as; a different previous publisher requires an explicit matching previous_run_as confirmation. Lock the workspace, reread live authority, validate the selected current draft revision and runtime, then write the immutable ledger, pointer, identity and audit atomically with version CAS. Ordinary draft saves keep production pointer and identity untouched.
- Reuse graph checked validation, plan compilation and the current explicit runtime support gate. Publication ignores pin_data, and unsupported runtime/credential/host nodes remain refused until their actual executors and authority adapters exist. Do not promote advisory topology warnings into product errors. No tenant expressions are executed by publishing.
- GET/POST workflow publications and POST unpublication use separate endpoints and existing list envelopes. An identical request-key retry returns its original publication without republishing; a changed payload/actor conflicts. Unpublication clears only the active pointer, retaining ledger and prior identity for later identity-change confirmation. Archived workflows cannot publish.
- Verify isolated SQLite/MySQL names and limits, request races/retries, publisher switching/confirmation/revocation, draft-versus-published manual runs, archive/unpublish, immutable in-flight snapshots and hard restart. This step does not claim automatic trigger delivery, pipeline publication or UI completion; those remain required subsequent work.

## Administrator-installed declarative workflow packages (2026-11-05)
- Decision: extend the existing HTTP declarations with startup-loaded JSON packages under the server data directory; expose the combined catalog through an authenticated workspace endpoint for the existing editor and credential forms. Installation/enabling/disabling requires restart and browser refresh, not recompilation. User authorized continuing extension work; this is the first data-only increment, not a JS/WASM plugin implementation.
- Reuse: graph schema compilation, expression restrictions, existing encrypted profile-bound credentials, HTTP request builder, object/run authorization and durable request ledger. No tenant code loading or new runtime/dependency.
- Identity: package id/version namespace both node types and credential profiles. Canonical package SHA256 is recorded in a durable version lock; changing a registered version fails startup. New versions coexist with previous packages. A disabled package is not silently substituted; dependent definitions become unavailable until restored.
- Trust/scope: packages are installed by the deployment administrator, never via a tenant upload endpoint. First version restricts parameter forms to supported flat scalar controls, fixed HTTPS HTTP execution and single-server deployments. Cluster mode with enabled packages fails explicitly until shared catalog identity is implemented. JS/TS and WASM are recommended future code extension targets; Lua is not added by this increment.
- Tradeoffs: avoids a compilation requirement for new HTTP integrations and preserves old versions without mutable global reloads. No hot installation, package manager, sandbox for arbitrary third-party code, npm/custom-node compatibility or extension translation bundle is claimed. Removing a package can prevent pending workflows from running; the operator must finish running work before disabling and back up the lock with workflow data.

## Foundation priority and embedded extension engines (2026-11-05)
- Confirmed: stabilize Actions/Codeup visual and YAML editing and n8n-style node editing/execution before expanding the integration catalogue. JSON plus embedded JS/QuickJS, WASM and Lua are in scope; Python and externally installed interpreters are deferred. Reuse isolated workers, not the business server process, for code execution. This supersedes the earlier suggestion to defer Lua; engine/plugin support is not yet implemented.
- Current implementation unit: keep Actions YAML as the sole editable truth and reuse its AST, existing inspector, map rows and save/binding contracts. Add workflow/job environment and command defaults, job conditions, safe structured runner editing and reusable-workflow form fields. Patch mapping entries in place so comments, aliases, scalar types and unknown siblings survive unrelated edits. Do not infer Flow dialect compatibility from the form UI or introduce automatic conversion.
- Validation: regression tests for comments/types/aliases/unknown fields and actual browser visual/YAML round trips, save/reopen, real runner execution, read-only and narrow viewport. Retain invalid YAML for correction; mutations must not silently rewrite unsupported mapping forms. Only isolated 4292 may be updated after backup/verification; no commit, push, merge or production release.
## AI模型直接配置与响应式表单（2026-11-09）
- 范围：模型页直接配置连接，一次事务保存；复用既有供应商、凭据、额度和价格校验，无新增连接管理模块或数据库迁移，历史 provider_id API 兼容。
- 布局：Desktop/Pad 短字段两列，地址和模型清单整行，价格卡片两列；Phone 单列，保留标签、帮助、错误及统一底部按钮；禁止整页横溢。
- 状态：创建默认现有 OpenAI 参数，编辑回填；版本冲突保留输入；非法配置回滚；无凭据链接现有凭据页；加载和错误明确；只读显示文本。CLI 无连接及历史自定义连接保留。
- 权限/审计：保留工作空间 Scope 与既有模型/连接独立权限，提交审计，查询不增加业务审计；共享连接的编辑影响沿用既有行为，不复制。无删除、保留、公式、索引、灰度、第三方变更；配置来源仍为用户配置。
- 文案/时区：复用六语及建议值必选、检测提示。验收覆盖真实创建/编辑/查看、权限、跨空间、冲突和回滚，1440/900/390/320 布局截图。Figma 暂缺、虚拟键盘和原生 App 实机未覆盖，不冒充全站认证。

## 仓库连接与洞察按工作空间共享（2026-11-05，用户确认）
- Decision：命名仓库连接及代码洞察按空间角色权限可见、使用和维护，不再以创建者作为访问边界；列表、详情、事件、仓库解析、洞察聚合和定时采集采用相同范围。
- Reason：用户进入demo空间后管理员看不到原demo账号创建的连接/洞察，明确要求进入空间就应按权限可见。
- Reuse：继续使用Scope工作空间提取/权限检查、既有连接查询及资源列表，不改数据归属，不新增共享开关或第二套权限。
- Boundaries：跨空间继续隔离；读权限不赋予修改/删除/采集权限；未命名OAuth授权准备会话、回调state及密钥保持个人隔离/不回显；洞察编辑保留原创建者及独立身份映射，后台授权身份不随查看者改变。
- 用户补充：平台超管进入任意存在的空间即拥有最高权限，无需加入、不创建成员关系；查询不增加空间活动/业务操作记录，提交修改/删除/触发等操作按真实超管身份审计。平台内部请求监控/错误日志保留，普通空间用户不可访问。
- Alternatives：仅移除列表过滤会导致详情404/采集需求丢失，未采用；更改所有者或复制记录会丢失语义并重复数据，未采用。
- Status：已实施并备份更新4291，角色/跨空间/未加入超管/查询无业务留痕及提交审计测试通过；具体证据与用户验收状态以MEMORY.md为准。


## 预览穿透 Preview Holes（2026-11-09，用户确认）

- Decision：复用Runner会话通道新增`SessionKind::Forward`，公开路由`/holes/{token}/...`按路径反代到Runner本机`127.0.0.1:{port}`；同源下强制`CSP sandbox`（不含allow-same-origin），剥离Ferry Cookie/Set-Cookie/Service-Worker-Allowed。
- Reason：不分配额外域名；Rathole为L4按端口转发、与现有通道重复；同源不加沙箱时预览页JS可用查看者会话调用全部Ferry API。
- Alternatives Considered：Rathole；子域名/独立端口origin；仅凭token权限（不安全，风险来自查看者登录态）；HTML改写（不可靠）。
- Tradeoffs：被预览应用不能用Cookie/localStorage/IndexedDB；Web预览需应用配置base或相对路径。
- Scope：详见docs/design/preview-holes-design.md；转发长连接不持有升级租约，Runner停止/升级时主动关闭。
- Status：已实现并验证，提交于feat/preview-holes@403a5b6，待合并main（2026-11-09）。实现补充：导航放host分组；url返回根相对路径由浏览器拼接；错误页为带沙箱CSP的纯文本；转发会话不持有Runner升级租约。

## 中断私聊显式恢复（2026-11-09，用户确认）

- 事实/范围：用户拒绝中断后永久锁会话，要求可重试和继续输入。原会话Codex thread/resume返回no rollout found；不伪造原生历史已恢复。本期修复私聊中断恢复，不修改群聊成员/智能体生命周期。
- 决策/复用：沿用会话PATCH、版本冲突、所有者及工作空间校验；中断可显式改为active，要求update+run权限、无排队/执行中回合，清空原生会话ID，保留主机/账户/目录/权限绑定。界面允许输入，发送时先恢复；重试为新client_id的新回合，不覆盖旧记录，不自动重放。
- 上下文：仅从同会话已完成回合取最近20条未撤回聊天文本，序列化并限制16KiB及总请求64KiB预算；历史明确标记为上下文，不再次执行。失败/不确定回合、其他会话、附件及工具请求不自动重放。重试保留未发送草稿，权限和附件检查沿用原发送接口。
- 数据/兼容：无新表、字段、状态或迁移；历史interrupted会话可直接使用新入口。原生恢复仍要求身份绑定一致，绑定变化不绕过。重试前在界面提示核对先前操作结果；失败不是撤销已执行操作。
- 状态/响应式：默认active沿用；interrupted显示说明与重试，允许输入；archived只读；无权限仍只读，版本冲突/离线/发送失败保留草稿并刷新版本。按钮和说明在窄屏换行；复用Composer/按钮/错误反馈及六语。Figma与原生App暂缺，不冒称覆盖。
- 验证：后端测试所有者/跨空间/权限/版本/忙碌/旧回合保全/新原生ID/上下文边界；前端验证可输入、显式PATCH后POST、草稿保留；真实Runner及本地4291验收结果见MEMORY.md。

## 克隆配置中的多仓库和分组（2026-11-09）

- 事实/范围：用户反馈实际克隆步骤仍是单选。流水线复用已有批量checkout生成器，入口补到克隆步骤内；替换当前步骤并保持原位置，首个步骤保留原ID，条件、环境变量、checkout版本与非来源参数随步骤保留。后续命令不被移动到克隆之前，输出引用不因首个ID改变失效。
- 节点工作流：克隆节点可保存同一连接下多个仓库；分组包含子组并展开为当前完整分页清单，去重保存快照，不在运行时静默追加新仓库。每仓库使用根目录下独立编号子目录，结果包含仓库URL和实际目录。复用原Git传输、凭据解析、租户授权、逐项发送账本、主机调度/取消；无新服务、凭据种类或运行器协议。
- 边界：单个节点批量克隆上限500，对齐图的500节点容量边界；空清单、重复URL、非法路径/URL、匿名混用、展开后同目录和超限在发送前拒绝。中途失败保留已完成的克隆及发送账本，不自动回放。流水线仍生成标准Actions多步骤，不虚构单个actions/checkout支持多仓库。单节点批量模式只绑定一个连接；跨连接使用多个节点，流水线批量选择保留跨连接能力。
- 状态/界面：默认单仓库不变；可切批量、搜索、多选仓库/组、取消选择；加载期间禁用选择，错误可刷新原连接；失效的已选记录保留名称，不静默删除。Desktop/Pad用两列列表，Phone一列；长路径换行，仓库/组列表自身滚动，操作可达。六语，Figma/原生App无交付来源，不冒称覆盖。
- 数据/权限/兼容：仅扩展已有定义JSON和节点schema的可选repositories字段，旧定义无需修改；无数据库变更、DDL、索引、金额计算、新审计字段或删除。查询权限不变，保存/执行沿用原工作空间/连接/凭据与主机权限，非查询操作沿用现有审计。灰度无；需服务端与前端一并更新，旧服务不识别新可选字段，不支持仅回滚服务读取新定义。
- 验证：前端真实组件覆盖Codeup分页分组去重、清空联动、步骤插入位置/原ID/条件/环境/YAML锚点；后端覆盖展开路径、边界与既有连接隔离。实际HTTP Git+Runner、保存回读及四宽度截图见MEMORY.md，外部商业Codeup写入不在本次测试范围。

## 已知主机的连接命令默认值（2026-11-09）

- 事实/范围：用户要求已知主机按OS及系统/当前用户服务默认展示命令。复用hosts.os、Runner Hello、在线注册和集群RunnerInfo，不靠浏览器OS/用户名/管理员权限推断。
- 设计：Hello可选installation_scope仅接受system/user/foreground；官方service worker从现有service.json.user_service报告system/user，直接CLI报告foreground。旧Runner缺字段为未知；在线集群复制同一可选元数据；不新增数据库列。connection-credentials在原hosts.enroll和workspace范围检查后返回os/installation_scope，不新增权限豁免。
- UI/状态：已知OS自动选择Windows/macOS/Linux；已知system/user选择对应安装范围；foreground显示直接启动说明，旧版/离线未知要求手选范围再生成/卸载命令。不执行安装/重装/重置，不改已有服务。当前页手动选择不被状态轮询覆盖；切主机清旧令牌和默认值。元数据仅展示，不作授权依据。
- 数据/兼容：无新表/字段/时间审计/索引/DDL或up/down迁移；旧Hello和集群记录默认None；新字段可被旧端忽略；离线范围不持久化，不伪装已知。无删除/金额/计算/新增依赖；命令生成/重置审计沿用现有规则，查询不新增操作记录。
- 校验/全状态：限定OS枚举和三种上报值，未知值丢弃；空/请求错误/离线/旧版保留手选且不生成错范围命令；长文案换行，令牌不写日志。六语；Desktop/Pad/Phone沿用连接卡片与通用Tabs/表单、纵滚/安全区/键盘；截图测试四宽度，Figma和原生触控未提供。
- 验收：RunnerConnection单测Windows用户服务默认与foreground不冒认系统服务；协议旧Hello兼容、server Runner transport/集群回归；隔离真实Runner握手和用户指定本地主机页面验证。system/user语义来自官方worker配置，未经真实OS安装流程不宣称系统服务安装验收。

## 账号外观与语言云端偏好（2026-11-10）

- 决策/依据：用户要求主题和语言存入个人云端配置。复用现有主题/自定义变量白名单、六种语言及Account认证；不新增设置页面、不改工作空间配置，不新增依赖。直接执行；读写同一认证账号，不接收user_id，未知字段拒绝。
- 接口：GET/PATCH /api/me/preferences。theme包含palette、mode、customLight、customDark；locale为现有六语枚举。PATCH只更新传入的非null字段；theme整体覆盖，locale独立更新。并发同字段最后到达数据库的写入生效，不引入版本冲突弹窗。每标签页串行发送，登出/切账号中止旧请求与未发送队列；迟到GET不能覆盖本地新选择。
- 模型：account_preferences.user_id BIGINT NOT NULL主键/外键users.id，删除账号CASCADE；theme TEXT NULL（上限由两组各40键、键40字节/值200字节约束），locale VARCHAR(16) NULL（六语）；updated_at BIGINT NOT NULL毫秒UTC，updated_by BIGINT NOT NULL DEFAULT 0（当前账号，0=system）。无金额/计算/灰度/额外索引；主键覆盖唯一及全部查询。theme枚举复用现有六主题/三明暗模式；自定义变量在显示前继续使用前端白名单过滤。
- DDL（迁移SeaQuery对三库生成）：CREATE TABLE account_preferences (user_id BIGINT NOT NULL PRIMARY KEY, theme TEXT NULL, locale VARCHAR(16) NULL, updated_at BIGINT NOT NULL, updated_by BIGINT NOT NULL DEFAULT 0, FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE); 无条件唯一索引/方言差异。up新增表不修改历史账号；down删除该表及偏好，不影响账号/业务数据；需备份后部署，旧二进制降级必须同步匹配迁移状态。
- 状态：匿名只存本地；登录GET读取云端，尚无主题使用modern/system，语言未设保留当前URL语言；切换自动PATCH，读取/写入失败显示现有多语言错误且保留本地显示，不谎报已同步，不后台自动重放。仅本地缓存支持首屏；云端值到达后覆盖缓存，已有账号本机偏好不自动上传，避免多人共用浏览器串号。查询不新增审计；偏好更新以updated_by/at追溯，非安全权限变更，不计账号资料version。
- UI/全状态：复用现有顶部切换器，无新布局或新弹窗；Desktop≥1200/Pad768–1199/Phone320–767均保持原菜单、换行及安全区行为，切语言保留路径其余部分、query/hash/history.state与草稿。空值回默认；错误不阻断业务；最大自定义键数和非法枚举测试覆盖。Figma无，本轮不宣称新增三端截图交付或原生App验证。
- 验收：后端隔离数据库测试持久化/账号隔离/部分更新与校验，前端测试云端恢复/匿名/编辑顺序/加载竞态/账号切换/失败及现有主题语言和App回归；另跑隔离真实HTTP+浏览器跨上下文验证。部署、提交推送、发布分别记录，不由本决策授权。

## 中立访问地址与域名预览（2026-11-10，用户确认）

- Decision：主要公开URL和可选预览根域名统一在平台设置的访问地址分区；控制台接受网络可达合法Host，保留认证、同源和写入请求标记。预览按token.根域名分流且不回退控制台，未配置域名时禁用。
- Reason：用户拒绝路径前缀开关及env/部署脚本重复维护业务域名。原256位token无损Base32转换成52字符标签，复用原授权、撤销、Runner和沙箱。
- Alternatives：旧有效路径308迁移，旧域名和未知token404。运维DNS/TLS/代理设置仍属于部署层，数据库配置不能替代。
- Scope/Tradeoffs：新增access_config可空TEXT迁移，保留旧加密URL和历史strip_prefix字段。详细模型、up/down、全状态与验收见docs/design/preview-holes-design.md第17节。旧配置base路径的应用需调整为根路径。
- Status：已实现，真实Runner/Actions/工作流、CI测试DNS与发布证据以MEMORY.md为准，不宣称公网DNS/TLS验收。

## 2026-11-11 Monitoring health v1 (isolated branch)
Decision: user approved three object levels and first-phase HTTP/TCP + runtime observations, shared alerts/notifications. Configurable defaults: interval30s, timeout5s, failures3, recoveries2, stale90s, history7d. Entry-up with known instance loss=degraded, confirmed entry-down=unavailable, insufficient fresh evidence=unknown.
Reason: entry reachability alone masks failed cluster nodes; execution success is separate from runtime health.
Alternatives considered: remove existing alert rules; replace host monitoring; both rejected because shared capabilities remain necessary.
Tradeoffs: runtime state is explicitly process/container/task evidence, not protocol quorum. HTTP/TCP originate on server network.
Cluster identity: Swarm observations include the Cluster ID returned by a bounded read-only `docker info` command. Only observations with the same cluster identity merge replica demand; independent clusters in a host group remain separate. Missing identity is unknown evidence, never an inferred shared cluster.
Scope: docs/design/monitoring-and-application-health-phase-1.md. No phase-two protocols/log/scripts/heartbeat/automatic repair. No existing data migration or shared service update. Status: implementation in isolated worktree, not accepted.

## 2026-11-11 Preview token strength
- Decision: user requires long secure subdomain tokens; preserve 32 cryptographically random bytes (256 bits), losslessly represented as52 lowercase unpadded Base32 characters. No shortening.
- Reason: existing implementation satisfies strength and DNS63-character label limit.
- Alternatives considered: shorter tokens rejected; no regeneration or schema change required.
- Tradeoffs: bearer links remain sensitive to disclosure through DNS/proxies or sharing; randomness does not prevent disclosure.
- Scope: existing encrypted storage, hash lookup, expiry/revocation and sandbox remain. LAN port auth requires browser PoC/design.
- Status: source verified, no runtime change/deployment.

## 2026-11-11 Public preview ingress accepted
- Decision: user explicitly chooses all three schemes together, with clear caution for insecure schemes. Domain keeps256-bit token auth; IP port and Quick Tunnel are opt-in public ingress with per-manual-operation acknowledgement and separate admin opt-in for public automatic previews.
- Reason: real Chrome tests show opaque sandbox breaks cookie bootstrap/SW authentication; keep isolation and label public exposure honestly.
- Alternatives: defer new ingress rejected by user; silently weakening sandbox or pretending random Cloudflare hostname is256-bit auth rejected.
- Scope/tradeoffs: section20 design; publicly reachable addresses are not credentials, IP ports reusable, Quick ephemeral/noSSE/200in-flight/noSLA. No automatic public fallback, no live migration/restart, no external DNS changes. Existing domain token semantics preserved.
- Status: implemented and verified in isolated Windows worktree; final full Rust/frontend tests and real Runner/Chrome/Quick 26-check acceptance PASS (2026-11-11). No merge/push/deployment/live migration. Linux/multi-node/PG/MySQL live acceptance remains separate.

## 群聊光标提及与统一输入区（2026-11-10）

- 依据/范围：用户要求Slack式@补全和附件工具栏整体化。直接执行，复用Composer、当前群聊members/agents、上传/发送、主题与六语；无新增API、权限、远程成员搜索、依赖、数据库字段/索引/DDL/up/down、审计或删除策略变化，不改私聊/发送快捷键。
- 交互：折叠选区的光标前出现独立@关键词时打开，姓名不区分大小写过滤；邮箱不触发。弹层锚定光标，视口不足翻转、夹紧；最多312px，内部滚动，ArrowUp/Down、Enter选择、Esc/失焦/外点关闭，IME确认不触发选择/发送。无候选有六语空态；只使用现有成员，停用Agent不可选择，重复提及去重不取消已选项，成员芯片仍可删除。替换当前词保留后文；本地过滤无加载或网络错误态。
- 外观：输入、附件和成员在同一圆角边框/背景内，工具栏为容器底部，独立滚动仅限附件和候选。长姓名截断，完整名称通过原文保留；无匹配不发送，禁用/上传/录音沿用原状态。候选与工具栏触控44px；主题使用语义token，亮/暗一致。
- 响应式矩阵：Desktop≥1200→编辑器限宽/光标弹层→键鼠触控→名单单列→候选内滚动→保留原安全区；Pad768–1199→随内容宽缩放/弹层夹紧→同键鼠触控→单列→候选内滚动→visualViewport响应键盘；Phone320–767→满可用宽/弹层留8px边距→44px选择→姓名截断→内部纵滚→可视视口避键盘。无整页横向滚动；不新增页面导航。Figma/原生App实机暂缺，不冒称覆盖。
- 验收：Composer测试光标中段/过滤/去重/禁用/键盘/IME/空与74项，真实Chrome四宽度/亮暗/换行滚动与实际群聊验证，证据与本地更新状态记录MEMORY.md；不向真实成员发送消息。
- 删除补充（用户反馈）：选中的@完整姓名视作删除单元，Backspace/Delete或部分选区删除扩展到完整提及；仅吞掉提及后一个普通空格，不删除相邻正文。通过原生textarea删除保留浏览器撤销；剪切/选区替换同步接收者，重复提及到最后一处删除才移除接收者，原生撤销/重做恢复相应已选状态。只跟踪本会话曾移除且仍在当前名单的身份，不凭任意输入新增接收者；手动取消芯片清除该身份的恢复记录。无持久化删除、无新权限/接口/文案/布局；空/禁用/IME保留原行为，三尺寸沿用上述矩阵，移动实机键盘不冒称验收。单测及真实浏览器覆盖反向/正向/选区/重复/撤销/重做，保留旧版证据。
- 快速输入回归：提及选择、工具栏插入@和快捷键换行的光标恢复在useLayoutEffect中同步完成；不使用下一动画帧恢复，防止下一次输入发生后旧位置覆盖新位置。实际4291连续输入后正文顺序、删除及原生撤销联合验证。

## 会话壁纸范围与选择面板（2026-11-10）

- 用户确认：壁纸铺满聊天内容区，含输入栏后方；顶部会话标题、筛选与左侧会话列表保留主题底色。消息滚动区与输入栏共用一个连续背景容器，图片不随消息滚动重新定位，输入框仍用不透明主题底色保证可读。
- 范围/事实：仅重排原会话外观面板，参考WhatsApp的壁纸选择/预览结构；复用四种原pattern枚举、六语、可选十六进制颜色、原上传和PUT appearance。增加八个静态色板选项仅为颜色输入建议，不新增业务枚举/配置字段。无新权限、接口、数据模型/索引/DDL/up/down、依赖、审计或删除策略；仍为会话所有者设置且当前会话成员可见。
- 状态/流程：打开读取保存值→本地选择即时预览→保存成功应用整个聊天区；关闭不保存，重新打开恢复保存值。纯色/纹理选择清图片引用；上传成功选择图片，移除仅清引用不删除原文件，复用文件权限/5MiB及原四种MIME限制。保存/上传中禁用操作与关闭，错误在固定底栏显示；空值跟随主题，非法图片有现有六语提示，长文案换行。
- 模式/响应式矩阵：Desktop≥1200→左控制右预览→44px键鼠触控→色板/纹理缩略图→中间滚动→固定头尾；Pad768–1199→同两列且限宽→同入口→预览可缩→中间滚动→安全区底部；Phone320–767→单列预览在上→44px触控/可见关闭保存→控制换行→中间纵滚→90dvh和安全区。实际聊天区始终flex min-h-0，消息自己纵滚，背景覆盖输入框外边距；禁止整页横溢。不改变消息排序、气泡对齐、发送或执行流程。Figma和移动实机键盘未提供，明确未验收。
- 验收：真实会话四宽度/亮暗、色板与纹理即时预览、图片上传/移除、错误/关闭不保存、保存回读、消息区和输入栏共用背景、标题/导航不受影响；菜单44同时验证仓库关联→访问地址→站点设置顺序和原URL。证据与本地交付状态见MEMORY.md。

## 2026-11-10 Site identity configuration
Decision: unified Site Settings group with four tabs, confirmed by user; separate nullable site_config JSON in platform_state. Keep footer_html/page_scripts intact. Reuse settings transaction/version/admin/audit and public footer read/context rather than parallel settings fetches.
Reason: one deployment identity source, compatible additive API and unchanged existing content.
Alternatives considered: independent footer/scripts groups (user chose grouping); adding identity into script JSON (mixes responsibilities).
Tradeoffs: one additive column migration; down refuses destructive removal like existing footer/scripts migrations; app rollback retains column.
Scope: site name/title prefixes and menu organization only. Status: implemented and verified (2026-11-10); workspace checks/tests, frontend/server builds and isolated API/Chrome acceptance PASS. No live database migration or deployment performed.
# 消息回复引用位置（2026-11-10）

- 事实来源：Conversation 的 reply_to 草稿和发送接口已存在；用户要求点击回复后引用不跑到顶部。范围为回复交互修复，不增加独立线程页、模型或接口。
- 回复入口只设置 reply_to，在输入框内部上方显示发送者、两行摘要和取消按钮；不筛选原消息历史、不修改当前活动筛选、不强制跟随底部，输入框聚焦使用 preventScroll。
- 成功发送清空引用；失败保留引用和正文，重试复用 client_id；取消仅清空草稿引用，不删除原消息。附件消息使用附件名摘要，缺失或撤回消息显示既有撤回文案。
- 复用会话运行权限、空间隔离、草稿保存、原消息审计与发送校验；无权限变更、数据库迁移、删除或额外操作记录；无计算、索引或DDL变更，无灰度与新三方依赖，兼容既有 reply_to 数据。
- 六语文案齐全。Desktop/Pad/Phone 均使用输入框上方单列引用卡，发送者截断、摘要两行、取消触控44px；引用随编辑区常驻，消息在自己的容器中滚动，复用输入区键盘与安全区契约。Figma 暂缺，不宣称设计稿验收。
- 验收：完整历史及滚动保留、聚焦、取消、失败保留/成功清空、reply_to 与幂等键、1440/900/390/320布局；证据位于 data/maintenance/agent-platform-tools/wallpaper。只读/已归档保持原有禁止发送规则。

## 壁纸视觉修订与空会话（2026-11-10）

用户否定圆点、网格、斜纹的视觉效果，要求参考 WhatsApp 的手绘壁纸；替换为本地原创 SVG 生活涂鸦、星空漫游、自然手绘，以低对比线描错落平铺，纯色和用户上传图片继续保留。沿用 dots/grid/diagonal 三个已保存键，仅更换对应资产及六语名称，不增加类型、不改接口或迁移历史数据。SVG 使用固定低透明度中性色线条，叠加现有主题或自定义背景色，消息和编辑区继续使用主题表面色。

空会话在消息滚动区居中展示本地矢量提示图、标题与原有发送提示，不增加按钮或业务流程；中央提示使用主题表面底色保证任意壁纸颜色/图片上的可读性，筛选空态继续使用原文案，避免重复提示。Desktop/Pad/Phone 均为单列居中，提示语限制宽度并换行；短屏允许消息容器内滚动，不挤压输入栏、无整页横向滚动。沿用原有无障碍标题，装饰图 aria-hidden；无新增模型、权限、审计、删除、计算或三方依赖。验证三组实际资产、四宽度、亮暗、预览与保存回读；Figma及移动实机键盘暂缺。

## 统一通知归属（2026-11-10，已实现并更新本地，待用户验收）

- 入口为工作空间“维护 → 通知”，集中渠道、模板和发送记录。各工作空间独立管理；不把工作空间机器人或SMTP连接放到平台注册邮箱配置。
- 仓库监控保留启停、仓库范围、事件订阅和业务内容；代码洞察、告警、流水线与工作流保留各自触发条件，只引用通知渠道/模板。业务规则不迁入通知菜单，平台注册验证码及其模板仍归账户注册设置。
- 现有源码的业务渠道配置位于仓库连接监控，非独立代码洞察发送模块。复用 notifications/channel.rs 和 webhook.rs，统一传输、签名、接收方错误判断；不是把仓库专用的推送字段强加给其他业务消息。
- 存量渠道转换为本空间共享渠道并保存绑定，保留地址、密钥、语言、启停及订阅行为；不重置监控轮询、已有事件和已投递记录，不因转换自动补发。模型、字段/索引/DDL与备份降级契约见 docs/design/unified-notifications.md；4291 已执行 notification_center_v1，转换及整库保全证据见 data/maintenance/notification-center/local-update.json。本轮实际迁移验证为 SQLite，PG/MySQL 未实连验证。
- 统一发送接口供工作流节点、构建步骤及 ferry_request 复用。渠道查看、配置、发送分权，按当前空间和可用渠道验证；AI沿用调用人权限与Agent角色交集，密钥服务端解密，不出现在MCP响应或执行日志。副作用调用记录来源、操作人及关联运行/会话，幂等控制避免重试重复发送；不得把“具有查看权限”视为发送授权。
- 实现及验收边界：统一 notification.send 节点支持 SMTP 与现有机器人/Webhook渠道，ferry_request 使用统一发送接口；构建增加 ferry/notify@v1，复用消息参数表单与私有 worker 桥，仅支持 Native 任务。容器构建须通过 needs 串联独立 Native 通知任务。Agent 来源在工作流/流水线加密上下文持久化，后台重新检查账号、Agent、渠道权限及撤权。实际本地 HTTP/SMTP、幂等、失败不重发、空间/角色/Agent隔离、存量转换与响应式页面证据见 data/maintenance/notification-center 及 notification-*.log；未向商业通知渠道实发。平台注册邮件仍归账户注册，不迁入业务通知。

AGENT-PROVISIONING-64: Accepted user scope install/update/isolation. Use Runner-local opt-in policy and immutable npm installations; preserve native mode and permissions. Configuration isolation is not an OS sandbox. Do not copy execution-user credentials or claim API profiles work. No migration. See docs/guides/agent-runtime-provisioning.md.

## 2026-11-11 Confirmed login renewal policy and DSH identity
Decision: retain Cookie-based authentication. New sessions use 30-minute access and 14-day absolute refresh lifetime; automatic refresh enabled by default and triggered only by user activity. Rotate refresh tokens; never extend the original absolute deadline. Logout revokes both tokens. Platform duration changes affect new logins, disabling automatic refresh stops future automatic renewal immediately.
Reason: user explicitly accepted these recommended semantics. Alternatives considered: JWT replacement and indefinite sliding refresh. Tradeoffs: additive persistence and race/replay tests are needed; existing sliding sessions need explicit compatible migration treatment. Scope: login/session policy; implementation pending.
Decision: dsh refers to official DeepSeek Harness, https://github.com/deepseek-ai/deepseek-harness, npm @deepseek-ai/dsh, verified from upstream README and CLI help. Node >=24.9.0. Reuse ACP transport with DSH's session/resume and session/set_config_option, managed installation and per-Agent DSH_HOME. A temporary plugin invokes the native permission service for readonly admission and forwards native turn/end reason, since upstream ACP maps errors to end_turn. Require the root session's receipt; descendant endings cannot complete the root turn. Alternatives considered: copying generic ACP load/modes (unsupported) and treating end_turn as success (loses failures). Tradeoffs: depends on DSH's public plugin lifecycle APIs; no OS sandbox or automatic vendor login. Scope: adapter/provisioning, no schema change. Status: implemented and real process acceptance PASS8/8; installed on local4291 with both Runners updated, no database migration. See docs/guides/agent-runtime-provisioning.md for verification boundaries.

## 2026-11-11 Local main integration
- Decision: user explicitly authorized merging monitoring d56de5a and preview ingress 8a27a57 into local main, preserving main 8f4a884.
- Reason: make the verified feature deliveries available on the main branch.
- Alternatives considered: leave the deliveries isolated; superseded by the explicit merge request.
- Tradeoffs / scope: resolve only state-document conflicts by retaining both sets of records; no product changes, push, deployment, live migration or shared-service restart.
- Status: merged content passed full Rust/frontend/build and real monitoring/preview acceptance; actual local main merge identity is authoritative in Git.

## 平台级模板市场来源与索引 v2（2026-11-11，用户确认）

- Decision：超级管理员在平台管理“模板来源”添加多个官方/社区公开仓库，所有工作空间应用市场开箱可见可导入；空间来源（公有/私有）保持不变。平台来源与空间来源同表（`workspace_id=0`），但 CRUD/同步为独立实现：不加工作空间锁、不绑定仓库与凭据、请求不带 token、只允许 HTTPS（debug 构建可用 `FERRY_TEST_MARKETPLACE_HTTP=1` 放行回环 http 供验收脚本）。索引新增 `schemaVersion 2`（每包多版本、附带配置文件、README、元数据、digest），v1 继续兼容。
- Reason：用户要求类似 `helm repo add` 的平台级多源、模板以 Git 管理、平台级先只做公开仓库；参考 Helm/Nomad Pack/1Panel 的目录+版本结构，同步只读 CI 生成的单一 bundle 以避开匿名 API 限额。
- Alternatives：平台来源独立新表（重复空间来源的查询与条目存储，否决）；同步时逐文件请求目录（匿名 60 次/小时不足，否决）；平台级私有仓库与平台凭据（用户确认本期不做）。
- Scope/Tradeoffs：同步以 `sync_owner/sync_lease_until` 租约保证多实例只执行一次，后台每 60 秒调度到期来源，失败保留旧目录；`marketplace::recover` 不再处理平台来源。导入在一个事务里创建应用模板与附带配置模板，配置模板重名追加 `-2…-20`，应用模板 `fromTemplate` 改写为配置模板 ID，并记录 `origin_*`。未知 kind / `requires.ferry` 不满足 / 集群蓝图（P2 前）入库但不可导入。官方模板先放本仓库 `marketplace/`，协议稳定后再拆独立仓库。迁移内置一条默认官方来源（id=1，`7link-team/ferry` main `marketplace/index.json`，用户确认），可停用/删除且不再重建。迁移 `marketplace_platform` 仅新增列与索引，down 删除新增列。
- Status：P1 已在分支 `feature/marketplace-p1` 实现并本地验收（证据 `data/maintenance/marketplace-p1/`）；集群蓝图、拓扑变更、六个 HA 模板按 `docs/design/marketplace-and-cluster-templates.md` 后续分期。未合并 main、未发布。

## 集群蓝图 P2a（2026-11-11，分支 feature/marketplace-p2）

- Decision：新增 `ferry/blueprint-v1` 蓝图层（`crates/server/src/blueprint/{model,template,binding,compile}.rs`），作为 `kind: Blueprint` 的应用模板保存。渲染分两阶段：模板阶段只把 `.Values` 内联进蓝图文本（实例动作 `.Instance/.Role/.Deployment/range/if/add` 原样保留），保存的部署产物不再依赖参数值；部署阶段按实例绑定逐主机编译为普通 `ferry/v2` Application，复用主机组的逐目标预览/执行/回滚与每主机当前版本指针（`target_kind = "blueprint"`，`target_ref = 0`，`blueprint_binding` 保存绑定）。配置模板可含实例动作，按服务所属实例的上下文渲染；每台主机只拿到自己实例的产物和配置文件快照。
- Scope：仅 Linux 主机；驱动 docker/native（每实例绑定主机，成员按绑定地址+发布端口互访）与 compose（单机，服务名+容器端口，需模板声明 `allowSingleHost`，非 HA）；stack 待 P2b，k8s 预留。绑定在首个修订后冻结（改变实例位置需拓扑变更计划，P2.5），参数与镜像可升级。官方包 `marketplace/apps/nats-cluster`（3 成员 JetStream，`identity: stable`、`distinctHosts`、`odd`，路由用 `range .Role "nats"`）与 `nginx-ha`（无状态 web×2 + lb×1，upstream 用 `range .Role "web"`）只声明 docker/compose；native 需流水线制品，暂不提供。端口按 `add <base> .Instance.Index` 偏移，避免共享网络命名空间时冲突。
- Alternatives：一次性完整渲染（参数值进入修订快照后无法逐主机重算，否决）；新表/新执行器承载蓝图（重复主机组机制，否决）；把所有实例下发到每台主机（泄露其他实例配置且相互清理，否决）。
- Tradeoffs：编译后的 Application 名取蓝图自身 `metadata.name`（模板拥有、部署改名不变），部署名可为任意文本；市场导入时蓝图角色内的 `fromTemplate` 同样改写为配置模板 ID。验证：Rust 单元/编译测试（含 `official_blueprints_compile_for_supported_drivers`）；真实驱动验收为 `deployment-ha.yml` 的 `blueprint` 矩阵项（`FERRY_TEST_BLUEPRINT=1`），CI 未运行前不写 `verified.json`。

## 集群蓝图 P2b：Docker Swarm stack（2026-11-12，分支 feature/marketplace-p2b）

- Decision：蓝图支持 `stack` 驱动。绑定新增 `manager`（Swarm 管理节点主机，仅 stack 必填、其他驱动拒绝），整个蓝图编译为管理节点上的一个 Application，经 `docker stack deploy` 部署。预览与执行时在部署锁外逐主机探测 Swarm 节点 ID（管理节点 `ControlAvailable` + `docker node ls`，实例主机 `docker info .Swarm.NodeID`），`distinctHosts` 按节点 ID 判断；创建/检查等离线路径用 `node.id==unresolved:<实例>` 占位编译，占位清单不得部署。`identity: stable` 角色每个实例一个服务，固定 `node.id==<节点>`、host 模式端口、`endpoint_mode: dnsrr`，成员按绑定地址+发布端口互访；`stateless` 角色合并为一个 `<role>` 服务，副本数 = 绑定实例数，ingress 端口，成员按服务名（VIP）+容器端口访问；声明 `distinctHosts` 时加 `maxReplicasPerNode: 1`（节点由 Swarm 选择，不是绑定主机）。stable 实例的节点固定追加在作者自写的 placement 约束之后。每节点至多一个任务的服务（固定节点且有 host 端口的 stable 实例、`maxReplicasPerNode: 1` 的 stateless 服务）经 `overrides.stack` 固定 `update_config.order: stop-first`：滚动 `maxUnavailable: 0` 会渲染 start-first，新任务在旧任务停止前无法放置。stable 角色 `service.replicas` 只能为 1 是模型校验，对所有驱动生效（不只 stack）。探测时主机连接、凭据、runner 离线、主机不存在等错误原样返回（自带本地化文案），只有探测本身的 Swarm 结论（非管理节点、未加入、节点列表不可解析/不在列表）报 `swarmManagerRequired` / `swarmNodeUnavailable` 并带主机名。执行前若节点固定与预览不一致则拒绝（需重新预览）；回滚重放已存修订，不再探测节点。
- Reason：Swarm 只经管理节点下发；有状态成员需要稳定身份与可直连地址（NATS 路由/advertise），无状态副本由 VIP 负载均衡即可。节点探测涉及远程命令，放在锁外避免长时间持锁。
- Alternatives：stateless 也按实例拆服务并固定节点（失去调度与 VIP，否决）；stable 用 ingress（路由网格会把成员地址打散到任意任务，否决）；创建时强制在线探测（主机离线即无法创建，否决）。
- Scope/Tradeoffs：官方 `nats-cluster`（nats 为 stable）与 `nginx-ha`（web、lb 均为 stateless；lb 的 `range .Role "web"` 在 stack 下渲染为 `web:80`，经 VIP 负载均衡；所有 web 副本共享上下文，页面为 `<message> from web`）声明 `stack`。真实验收为 `deployment-ha.yml` 的 `blueprint on three-node Swarm` 矩阵项（三个嵌套 dockerd 节点同时作为 Ferry SSH 主机）；CI 通过前不写 stack 的 `verified.yaml`。实例绑定界面（含管理节点选择）待 P2c，拓扑变更待 P2.5。

## 集群编排 P2c：部署规格 + 标签调度 + 部署向导（2026-11-12，分支 feature/orchestration-p2c）

- Decision（规格模型）：新增部署规格 `ferry/deploy-v1`，存于 `deployments.deploy_spec`（YAML 文本）。本期字段：`template{id,version}`、`driver`、`manager`（仅 stack）、`values`、`roles.<r>.instances`、`roles.<r>.hosts{tags[],names[],group,spread{prefix}}`、可选 `placement`（人工放置，形如 `Binding.roles`）。未知字段一律拒绝；`failover`/`backup`/`storage` 留给 P3/P4 以新增字段扩展。请求带 `deploy_spec` 时，服务端按规格渲染模板（复用 `templates::render_app`）并放置，由此派生 `manifest`、`blueprint_binding`、`mode`、`target_kind=blueprint`、`target_ref=0`，客户端同时发送的这些字段被忽略；已由规格管理的部署不带规格直接改清单或绑定返回 409 `deployments.specManaged`。
- Decision（选择器语义）：`tags` 为主机必须同时具备的标签名，`names` 为主机名列表，`group` 为主机组名；同时给出取交集，都不给时候选为全部可用主机。候选主机限本工作空间、`state=online`、`os` 为空或 `linux`；stack 另需为管理节点所在 Swarm 的 Ready/Active 节点（沿用 P2b 探测）。`spread.prefix` 为软约束，不满足只产生警告。人工 `placement` 必须满足选择器与在线条件，否则拒绝而不是静默改写；实例地址一律取所选主机地址，用户只选主机。
- Decision（确定性放置）：调度器为纯函数，同输入同输出，排序键：违反 spread 少 → 本部署已有实例少 → 主机 ID 升序（Compose 单机选择按实例少 → 主机 ID）。不使用主机监控的实时内存/磁盘余量：它们每几秒变化，会让放置预览与随后创建选出不同主机；按资源打分随显式资源请求（`resources.requests`）一起推迟到 P3 协调器。失败按角色给出可读原因并列出匹配到的主机（例：`nats` 需要 3 台满足 `tags=[cache]` 的在线 Linux 主机，当前 2 台）。
- Decision（冻结规则）：首个修订之后放置冻结：规格只允许改 `values` 与 `template.version`（普通升级：重新渲染、预览、执行），沿用存储的绑定与人工放置，即使主机标签后来改名或删除也不重新调度；模板 ID、驱动、管理节点、角色（实例数与选择器）或人工放置的主机变化返回 `blueprint.topologyChangeRequiresPlan`（拓扑变更并入 P3 替换能力）。
- Decision（工作空间级 Swarm 标签）：主机标签映射为 Swarm 节点标签 `ferry.w<工作空间ID>.tag.<标签名 SHA-256 前 12 位十六进制>=true`。仅在执行（apply）时、P2b 节点探测之后经管理节点同步，预览、回滚、重启不同步；只改本部署选择器用到的标签、只改绑定主机所在节点，节点已符合则不发命令；同步失败在创建修订之前终止执行。无状态 stack 角色按选择器标签追加 `node.labels.<label>==true` 约束（排在作者约束之后）；有状态角色仍只按 `node.id==` 固定。对 Swarm 无状态角色只有 `tags` 会变成节点标签约束；`names` 与 `group` 只影响存储的绑定和放置预览，Swarm 可把副本调度到任何带这些标签的节点（不限于预览中的主机）。按工作空间区分，两个空间共用一个 Swarm 时互不调度、互不改写对方标签。
- Decision（放置预览一致）：`POST /api/workspaces/{ws}/deployment-placements {spec}` 与创建/修改走同一段渲染 + 放置 + 绑定校验；未部署的部署没有已有实例负载，因此同一规格的预览结果与随后保存的绑定一致。具备 `deployments.create` 或 `deployments.update` 之一即可预览（创建者与编辑者都要用）。
- Decision（监控）：监控按每台主机的编译产物理解蓝图部署；运行时检查只在当前修订的目标主机上执行，stack 的唯一目标是管理节点，工作节点没有部署目标状态，因此 stack 的运行时检查只在管理节点上进行。
- Decision（界面）：应用市场蓝图条目「部署」先导入再进入向导 `deploy/apps/new?wizard=blueprint&template=&version=`；五步（模板与版本 → 参数 → 角色与主机 → 放置预览 → 确认并创建），任意步可切换 YAML（同一份规格，保留注释）；YAML 无效时表单锁定、显示最后一次有效内容并阻止下一步与提交，可放弃 YAML 修改。部署详情显示角色 → 实例 → 主机拓扑与健康；首次部署前可改整个规格，之后只能改参数。
- Alternatives：放置只在前端计算（预览与保存可能不一致，否决）；标签名直接作 Swarm 标签（字符受限且跨工作空间互相覆盖，否决）；预览时同步 Swarm 标签（预览产生远程副作用，否决）；冻结后按新标签重新调度（会无计划迁移有状态成员，否决）。
- Scope/Tradeoffs：Native/Docker 由 Ferry 放置，Compose 单机，Swarm 无状态角色交给 Swarm 按标签约束（仅 `tags`）；本期不做资源打分（推迟到 P3）。移除主机标签是运维动作，会在下次执行时缩小无状态角色的可调度节点。验收：Rust 单元/接口测试；`e2e/deployments/test-blueprint-wizard-ui.mjs`（市场 → 向导各步 → YAML 往返与无效锁定 → 放置预览改主机 → 创建 → 详情拓扑，1440/900/390/320 无整页横向滚动、320 底部操作可达，只创建不部署）；`deployment-ha.yml` 的 blueprint 矩阵项改为经规格 + 标签选择器创建 NATS/nginx 并断言放置等于打标签主机、stack 无状态服务带工作空间级标签约束。真实 CI 结果以公开注解为准，推送前需用户确认。
- Status：已在分支 `feature/orchestration-p2c` 实现并本地验证；未合并 main、未发布。
## 2026-11-13 P3 Task 4 replacement review corrections

- Decision: a rollback or restart cannot cross a replacement, including a failed replacement or a binding move whose preview never produced a revision. Recovery uses an apply/replacement from the current binding. This completes the imported session's confirmed review ruling.
- Reason: replaying pre-move artifacts can revive the old member while leaving a newer member untracked. Binding writes and pending old-instance fences commit in one optimistic-version transaction before any remote stop. A pending-fence timeline event references the last pre-move revision; rollback compares revision numbers, independent of clock skew and Snowflake worker ordering. After stopping, a second append-only fence event records the result; it does not rewrite the pending decision.
- Alternatives considered: undo placement after failure (rejected by the prior review ruling); check only successful replacement revisions (unsafe); order fences by wall clock or ID (unsafe across server workers).
- Tradeoffs / scope: reuse existing events/fences/revisions and encrypted snapshots; no new schema or migration. Replacement skips a host only when artifact and decrypted host-specific snapshot files both match; unreadable/missing snapshots force execution. Spread follows the colocate chain root, as initial placement does. Docker daemon failure is not treated as an absent container.
- Status: server915PASS/9existing ignored, frontend691PASS/1existing skip, final crash/clock regression1PASS, frontend build/fmt/generator305/diff checks PASS; server binary build PASS. Task5 async lifecycle/completion events and Task6 coordinator remain separate work. No live deployment, merge or push.

## 2026-11-13 Async replacement acknowledgement

- Decision: user explicitly selected immediate202 with `{operation_id}`, backed by the durable replaceStarted event. The background sequence associates the eventual revision through later events' `revision_id` and `detail.operation_id`; failures keep the operation reference too.
- Reason: a revision does not exist until remote preparation/preview succeeds; returning its ID synchronously would block on remote commands or require speculative revisions/states.
- Alternatives considered: preallocate revisions with a new preparing state (not selected); synchronously wait for preview (violates confirmed immediate acknowledgement).
- Scope / tradeoffs: Task5 replacement API and Task9 consumption; reuse existing events and revision states. No new operation table, new revision state or migration. Synchronous checks include workspace/permission/version/driver/type, action-lock ownership and cached quorum; hooks and remote preview execute asynchronously.
- Status: Task5 implemented and locally verified. A120s lease renewed every30s excludes competing deployment mutations; remote stages recheck actor/lease, and leave selects a peer that passed the healthy hook. Interrupted operations close under their original IDs; accepted failures keep revision and binding-move references. Full workspace1034PASS plus final deployment102PASS, workspace check/frontend+server builds/CLI smoke and static checks PASS. No schema changes or live deployment; coordinator and live Linux failover acceptance remain Tasks6-10.

## 集群编排 P3：协调器 + 无状态/复制型自愈（2026-11-12，分支 feature/orchestration-p3）

- Decision / scope：P3 自动替换仅覆盖 Native/Docker。`identity: stateless` 为 A 类；其余显式 `failover.replace: supported` 为 B 类；其他角色 manual，仅告警。规格默认 auto，历史无规格蓝图按 alert。Compose 不迁移；Swarm 无状态交给 Swarm，Swarm 有状态重新固定推迟。C/D 类、备份恢复、`maxConcurrent`、资源余量打分与实例不健康升级均未实现。
- Reason：复用既有部署执行、权限、事件、修订、受保护快照与告警通知，避免第二套调度/执行体系。15 秒 tick、60 秒全局租约（20 秒续期）协调；先心跳超时，再服务端探测，再同部署可用同伴探测；同伴可达否决，无法得出结论的同伴不算失败证据。Runner 不做 SSH 同伴探测；Runner 及无可判定同伴的 SSH 均在失联超过两倍阈值且服务端探测失败时使用单源确认。`/dev/tcp` 使用 bash，不能使用不支持它的 sh。探测有并发、超时上限，同轮复用主机探测结果。
- Decision / ordering：立即 202 返回持久化 `replaceStarted` 的 operation_id，远程准备不阻塞请求；修订产生后用后续事件关联。事件顺序为 hostConfirmedDown → replaceStarted → fenced → revisionQueued/replaceSucceeded（中间可有 hook 等事件），区别于旧计划的 fenced 在 accepted 事件之前的示例。绑定版本 claim 与 pending fence 在事务内先落库，之后才停止旧实例；新主机先执行，其他主机仅在编译产物及解密后的文件快照都相同时跳过。主机恢复先成功清理旧实例，之后才事务内清除 fence 并追加 unfenced。不能让过期/被抢租约续活。
- Decision / placement：以 `blueprint_binding` 为放置事实；若规格中有人工 placement，同步其 hostId 与源自主机的 address。替换后或已移动绑定但预览失败的情形，均禁止回滚/重启到旧放置；按修订号屏障而非时钟/事件 ID 判断，恢复使用当前绑定 apply/replace。避免旧成员被回滚重新启动。
- Decision / identity：自动动作执行身份为当前修订触发人，执行前重新校验 workspace/apply 权限、绑定、版本与租约；撤权产生持久失败并进入人工处理。每部署最多一个动作，同实例固定 10 分钟冷却；事件推导连续失败与人工处理状态，3 次失败需确认。`acknowledged` 事件清零失败次数，确认需 apply 权限、当前实例和 version。`failover-attention` 作为现有部署告警指标，通知沿用既有渠道。
- Decision / official template：NATS 1.1.0 声明支持复制型替换，healthy 使用镜像内 wget 请求本地 JetStream healthz。未配置 leave/join：保留服务自身复制与空卷重入方案，镜像没有可直接依赖的 nats CLI，不引入外部二进制下载。Linux CI 已验证空卷补成员、三副本与 20 条消息追平；此路径不能恢复单副本数据或已丢失多数派的数据。
- Alternatives considered：新增操作表或 preparing 修订状态（无需，复用追加事件）；在返回 202 前等待远程预览（违反立即返回约定）；失败时倒退绑定/允许跨替换回滚（可能复活旧成员）；由 Ferry 替代 Swarm 或搬运复制型服务数据（超范围）；本地 UI 夹具冒充集群验收（拒绝）。
- Tradeoffs / verification：本地 Windows 覆盖协调、并发、版本、权限、事件与失败恢复的 Rust 测试及前端状态测试；浏览器 1440/900/390/320 截图用明确的故障状态夹具，不向数据库伪造故障。[Linux Docker 断机验收](https://github.com/7link-team/ferry/actions/runs/43380131479/job/131735830420) 在提交 `0b74c8c` 上通过 97 项检查：F0/F1/F2 + F3 备用，杀 F1 后 nginx/NATS 在 F3、NATS 20 条消息与两个副本 current、alert 不迁移、F1 恢复清理与解除隔离。夹具共享内核，不认证物理主机隔离；Compose 单机部署及 Swarm 蓝图部署分别验收，Swarm 有状态迁移不在范围内。PostgreSQL/MySQL 运行时未实测。
- Verification method：回滚测试后将期望规格恢复为运行中的 v1，再注入故障，避免把规格仍为 v2 的升级混入恢复测试；副本健康读取 `STREAM.INFO`，不用可能返回 follower 局部视图的重复 `STREAM.CREATE`；重启夹具复用 Swarm 的 `/run` tmpfs 规则，保留 `/var/lib/docker` 和旧容器，验证恢复后的实际清理。未放宽消息数、副本、事件、健康钩子或清理断言。
- Status：Tasks1–10 实现与关键断机验收已完成；本地 Rust 工作区 1050 项通过、20 项原有忽略，前端 711 项通过、1 项原有跳过，类型检查、构建和四档浏览器 254 项检查通过。用户已授权推送专用 `ci/scenario-templates-p3-20261113` 分支并修复验收失败；NATS 1.1.0 verified.yaml 按实际通过的驱动另行提交，1.0.0 保持原样。此记录不授权 merge/release，也不表示 4291 已更新。


## 2026-11-12 Application health belongs to application deployment

- Decision: user approved replacing the independent application-health menu with health summary columns in deployments and a current-health tab in deployment details. Independent health-check management remains.
- Reason: the health resource aggregates existing deployments and has no independent creation lifecycle; the separate menu duplicated application identity and confused creation.
- Alternatives considered: keep the separate aggregate list with explanatory copy; rejected in favor of the confirmed consolidation.
- Tradeoffs: keep the existing health REST API for shared read-only form and compatibility. Reuse one calculation for list summaries and details; preserve alerts.read and workspace/host visibility rules. Old UI list links resolve to deployments; detail links resolve to the application's health tab. Revision details retain historical behavior.
- Scope: navigation, list health presentation and detail tab only; no collector/notification rules, database migration, retention changes or new permission concepts.
- Status: implemented and verified; UI72/Rust13 tests, actual isolated API/browser and local4291 acceptance PASS. Final navigation has no standalone health item; old URLs use explicit aliases. Evidence is recorded in MEMORY.md.

## 2026-11-12 Prioritize existing capabilities; defer OKR

- Decision: user explicitly deferred OKR and requested maturity of existing capabilities first. The broader24-point vision supplies direction, not approval to build all modules.
- Reason: prove the existing requirement/execution/acceptance/delivery chain before expanding product scope.
- Alternatives considered: expand immediately into OKR, organizational/planning modules and a new orchestration layer; deferred.
- Tradeoffs: roadmap breadth waits while existing behavior, failure handling, evidence and delivery are verified.
- Scope: current portability example and existing execution/conversation/workflow/Runner/preview defects; no unrequested new business modules or change to prior knowledge-PRD implementation hold.
- Status: confirmed by user; Windows validation accepted with Linux native verification pending.

## 2026-11-12 Keep project collaboration as the product entry point
- Decision: user confirms Ferry's collaboration model follows raft.build and prefers native human/Agent collaboration over one-assistant/external-IM-bot entry points. Continue improving existing capabilities; no OKR or knowledge-PRD implementation authorized.
- Reason: user's observed LobeHub instance has rich model/file/knowledge/memory capabilities but requires navigation across dispersed entries for their desired task flow. This is user experience feedback, not an independently audited universal LobeHub limitation.
- Alternatives considered: reorganize Ferry around assistant/model configuration or copy every LobeHub module; not selected.
- Tradeoffs: feature breadth alone is not acceptance evidence; real project/task coordination and discoverable outcomes must justify further investment.
- Scope: product direction and existing-capability acceptance only. No navigation redesign, new IM/cloud-drive/memory module or retention/permission change.
- Status: direction confirmed; current work validates native conversation-to-execution-to-acceptance delivery.
## Market / template / deployment roundtrip (user clarification, 2026-11-13)
- Decision: model the three entry points as a connected configuration lifecycle: market package imports to workspace templates or deployment setup; templates feed deployments; template/deployment configurations can be exported as market repository packages. This is the requested target, not a claim of implementation.
- Reason: definitions, parameters and included files belong together; a bare filename and unrelated-looking YAML do not communicate a complete deployable package.
- Reuse: current schemaVersion2 packages already contain blueprint, parameters, files, metadata and README. Existing installation transaction copies config files and rewrites references; preserve this behavior and package version compatibility.
- Alternatives considered: independent incompatible forms per entry point; exporting raw list/resource JSON. Rejected because these lose semantics and dependencies.
- Tradeoffs: market remains read-only; source/form representations must preserve types and references. Native included config formats such as nats.conf remain native; they are not renamed to YAML. A deployment export must distinguish reusable source definition from host bindings, execution status and supplied parameters; exact parameterization and secret-reference export rules require design review before implementation.
- Scope/status: user-confirmed lifecycle requirement; current authorized bug fixes cover shared account header and truthful package detail/preview presentation. Reverse export, lossless structural visual authoring and publication UI are pending design; no automatic remote repository writes or schema migrations authorized by this record.

## Unified deployment layers (user-confirmed direction, 2026-11-13)
- Decision: use one declarative YAML deployment specification, a schema-driven form layer, and a topology visualization layer. They operate on the same configuration model; form/YAML switching must retain hierarchy, types, comments where supported, unknown untouched fields and file references. No independent copies of configuration per page.
- Reason: user requests Helm/Nomad-like structure spanning marketplace, templates and deployments, including multi-host HA/distributed topology.
- Data boundaries: reusable package defines services/roles/ports/dependencies, typed parameters, file contents/references and secret references. Deployment adds target host bindings and supplied values while retaining package/version provenance. Runtime observations are separate from desired configuration and never exported as reusable desired state by default. Existing ferry/v1/v2, blueprint-v1 and deploy-v1 compatibility cannot be discarded without migration design and approval.
- Form semantics: ordinary scalars, secret references and file values can have distinct controls; a file also has destination/mount metadata and associated parameters, so treating all three as unrestricted string values loses semantics. Full field/schema contract is pending review; this decision does not invent a new YAML API.
- Visualization: desired host→service placement, service→service dependency/port edges, deployment state and actual observed health overlay. Green requires successful observation, red cross requires failed observation, gray denotes absent/stale observations; process/container up does not prove a network edge healthy. Existing InstanceHealth has per-instance health but no directional source→target port observations/timestamps, so active edge health collection is not implemented or claimed.
- Alternatives/tradeoffs: relation-graph requested as reference; project already uses @xyflow/react. Compare layout/custom edges/React integration and resource cost before adding a second graph engine. No dependency added at this stage.
- Scope/status: architecture direction confirmed by user; shared structural editor, reverse-export semantics and edge probes need complete design review/acceptance cases. Current bug-fix batch remains account header reuse and marketplace package detail. No historical schema replacement, migrations, external publication or invented health status.

## Unified application creation and detail layout (2026-11-13)
- Decision: all new application routes, including legacy wizard links, use one app-layer creation owner. Classify the selected template before configuring it. Reuse the existing template chooser in page mode and shared section navigation for market/template/deployment configuration and blueprint creation.
- Reason: generating a Blueprint into the ordinary Application manifest form caused a misleading missing-services error; a modal ordinary flow and a separate blueprint wizard also contradicted the requested consistent product structure.
- Alternatives considered: hide the validation error, require users to edit generated YAML, or keep two creation layouts with renamed buttons. Rejected because the template type and execution contract remain different and must be dispatched correctly.
- Tradeoffs: ordinary applications retain manifest generation; blueprints retain deploy_spec, role/placement validation and server version checks. Existing embedded blueprint editing retains its validated step interaction. Shared navigation moves into shared/ui; orchestration stays in app/pages so feature modules never import the app layer.
- Scope/status: authorized frontend convergence only. No new deployment protocol, database schema, automatic execution, package-version history, repository publication or active network probing. Full architecture D01–D05 remain pending as documented in the PRD.
## Hierarchical read-only blueprint definition preview (2026-11-13)
- Decision: replace flattened indexed path inputs in the existing shared application template viewer with semantic, translated read-only groups. Keep role/service nesting, command argument boundaries, empty values, unknown fields and complete source access. Reuse shared i18n/tokens and manifest labels; preserve source authoring unchanged.
- Reason: the exact reported NATS template is structurally complete but unreadable as raw path controls. Completeness alone was insufficient acceptance.
- Alternatives considered: full service editor reuse (exposes invalid blueprint fields such as service.name/service.ports); building full visual blueprint authoring (outside this correction).
- Tradeoffs: this is a definition inspector, not visual authoring. Unknown schema extensions retain literal names; zh-CN/en-US/ms-MY receive translated schema labels.
- Scope/status: UI-only correction within existing shared preview. No DB/API/permissions/runtime/retention change. Implemented and deployed locally on4291; full frontend745PASS/1existing skip, actual browser174checks and preserved-data/assets checks PASS. No commit or push.
## One resource form for application market, template and deployment (2026-11-14)
- Decision: all three configuration views use ResourceForm and the same applicationSections field/section factory. Canonical definition, parameter, documentation and attached-file controls live in ApplicationConfigurationFields; remove page-local copies. Deployment supplies its already-polled record and runtime section through an app-layer render callback, preserving dependency direction.
- Reason: sharing a navigation shell and a definition viewer did not unify full resource views. User explicitly authorized full reuse and best user experience.
- Alternatives considered: a separate hand-rendered application form (rejects existing shared-form contract); importing app ResourceForm from a feature (rejects dependency direction); replacing saved deployment data with latest template (rejects truth/history).
- Tradeoffs: runtime-only fields and target section exist only on instances; missing historical package content stays explicitly unavailable. No schema/model/API changes or invented parameters. Reuse existing save, authorization, deployment and review actions.
- Scope/status: approved UI convergence; implemented and deployed locally on4291. Frontend748PASS/1existing skip, actual111checks and isolated77realAPI/UIchecks PASS; data/assets preserved. No commit/push. Existing deferred architecture/version snapshot/export work remains separate.

## Shared readonly definition presentation across schema families (2026-11-14)
- Decision: ordinary ferry/v1/v2 and blueprint definitions use ApplicationDefinitionPreview inside ApplicationTemplateEditor in readonly mode. Existing editable ManifestEditor remains for ordinary authoring.
- Reason: exact user links compare NATS Blueprint marketplace/114683567128186880 with Native HTTP application template/112966795178020864. The former used textual groups and the latter disabled editor controls; sharing ResourceForm alone did not fix that difference.
- Alternatives considered: force all definitions into blueprint data (incorrect); style disabled controls to resemble text (retains divergent structure); rewrite authoring and creation (outside this precise correction).
- Tradeoffs: shared typography, grouping, nested objects, scalar and list renderer and source toggle; roles/services remain actual schema-specific content. Readonly schema inspector preserves unknown fields without inventing configuration.
- Scope/status: frontend readonly presentation correction; no API, persisted content, authorization, migration or execution changes. Verification tracked in MEMORY.md.

## 2026-11-14 — Repository event operator fallback and AI model provider presets
- Decision: when a repository event has no actor (polling cannot see the pusher), the operator column and detail show the newest commit's committer marked "(committer)", with help text explaining the limitation. Webhook actors are shown unchanged; stored events are not rewritten.
- Decision: API models offer CC Switch provider presets (Anthropic-format entries from claudeProviderPresets.ts plus official OpenAI/Anthropic, referral parameters removed, MIT attribution in src/features/models/provider-presets.json). A CLI with a custom API can only reference an existing API model's provider; the edit form drops the inline connection so a CLI never resaves a shared connection.
- Reason: user feedback (all operators "未知"; reuse CC Switch for API setup; CLI custom API limited to existing API models).
- Alternatives considered: keep "not provided by polling" (no useful identity); inline connection for CLI (duplicates and overwrites shared providers).
- Scope/status: frontend only; no API, schema or migration change. Released in v0.4.0-alpha; verification tracked in MEMORY.md.

## Conversation approval recovery and readable execution (2026-11-17)
- Decision: reuse turn decisions/event JSON and normal message sending; mark undecided terminal approvals and allow owner continuation. No migration or replay of writes without a fresh approval.
- Reason: approvals must remain visible when native runtimes finish early; prior raw-only details hid the operation and required owner action.
- Alternatives considered: automatic write replay and hiding expired requests; rejected because approval does not authorize future turns and operation outcomes must remain explicit.
- Tradeoffs: optional Tool.input/PlatformResult.call fields preserve old wire payloads; historical terminal null decisions use state fallback. Requests remain authorized through existing workspace/agent scope.
- Scope: A-D completion only; six locales, lazy16KB history, exact schema/example and path errors. No push, merge, tag, version, dependencies or historical schema change.
- Status: implementation reviewed; acceptance gated on full tests. Windows offline account currently cannot create AppContainer (0x80070002), so real-expression POST test remains mandatory and must not be mocked away.


## Host terminal backpressure and explicit reconnect (2026-11-18)
- Decision: keep existing host permissions, PTY ownership and disconnect cleanup. Run browser socket writes independently of input/Pong handling with a bounded output queue; keep Runner input polling independent of output flushes and output-queue pressure. Use an explicit fresh-session reconnect action without command replay. FitAddon measures an unpadded inner element.
- Reason / facts: HostTerminal has no reconnect control; FitAddon subtracts xterm element padding but not parent padding; backend regression demonstrates a stalled browser sink blocks Ctrl-C before the fix. HostLatency measures connection-tests (connection setup, echo command, DB update), not pure ping.
- Alternatives considered: unlimited buffering (does not solve throughput and consumes unbounded memory), automatic command replay (can repeat side effects), detached persistent PTYs (changes existing lifecycle and requires separate authorization/retention design). None selected.
- Scope / tradeoffs: bug fixes only; buffering still applies backpressure to very verbose scripts, so log production above transport bandwidth can slow their execution. Fresh reconnect cannot restore a terminated process. No rollout flag, new dependency, API/wire/schema/migration, historical data update or service installation.
- Review / state flow: connecting -> open or error; open -> closed or error; explicit reconnect -> connecting. No automatic reconnect or command replay. Existing authorization is rerun for each upgraded connection. Reconnect resets stale status/errors and disposes the old socket; changing theme never recreates the connection. Audit remains the existing host terminal operation; no new deletion or retention policy.
- Review / fields, model, time audit, indexes, SQL, calculations: no new persisted fields, model, timestamps, indexes, DDL, SQL, formulas or configuration. Queue uses the existing32-chunk transport convention; full output has no new total-byte limit. Latency thresholds/polling remain unchanged.
- Review / modes, validation, linkage, source: reconnect appears only for ended/error terminals and uses existing workspace/host/directory and server auth. No new editable fields or validators; existing optional directory behavior is preserved. Six i18n locales cover action and fresh-session tooltip. Terminal default/loading/connected/closed/error states preserved; continuous/large output uses bounded flow control.
- Review / responsive contract: desktop>=1200, pad768..1199, phone320..767 preserve the existing split layout and horizontal status toolbar; measured terminal stays inside its content box. Test1440/900/600 geometry and last-row fit, interrupted output, explicit reconnect. Figma/nativeApp/physical keyboard-safe-area coverage absent; no claim of those artifacts. Existing xterm controls/scrolling remain; no new footer/modal or keyboard obstruction.
- Review / compatibility, impact, conflict: existing clients/Runner frames and workspace/role isolation unchanged; upgrading Runner is required for its independent socket writer. Existing PTY process cleanup is preserved. No new third-party integration; uses installed xterm/FitAddon. No historical migration/up/down needed. Test acceptance requires frontend tests/build, workspace check, Rust transport tests, native Runner/browser fixture and self-review. Production ingress currently returns Cloudflare1033; real reported host diagnosis remains unverified.
- Real verification found Windows ConPTY does not close its output pipe merely because cmd exits. Observe child exit on Windows and release the master on a blocking thread, then drain output to EOF; Unix lifecycle remains unchanged. This is part of the terminal exit/reconnect closed-state fix.
- Status: scoped local acceptance PASS:95frontend tests,8server tests,12Runner session tests, final builds/workspace check, real Windows Runner/browser fixture including22s output/Ctrl-C/exit/reconnect/no replay and idle heartbeat,1440/900/600 last-row geometry. Local4291updated with preserved-data checks. Production probe not authenticated; initial Cloudflare1033 later recovered200. No production latency-resolution, all-OS, release or installed-service-upgrade claim.


## Conversation task continuity and transport budgets (2026-11-18)
- Decision: reuse the platform settings transaction/version/admin boundary for a private nullable conversation policy; load instructions each turn. Modes govern MCP approval only, never local CLI sandbox or RBAC. Questions reuse durable decisions and original idempotent send endpoints; users may supply arbitrary text, pause or abandon. Committing a continue response clears prior paused status before send, preventing a failed admission from accepting a conflicting answer.
- Reason: API signatures alone left Agents guessing workflow shape, oversized catalogs failed discovery, and ended turns lost a usable path to human input. A pause/continue failure-window regression demonstrated conflicting answers could replace a committed response.
- Alternatives considered: prompt-only authorization (rejected, permissions remain enforced); blocking a native CLI while waiting for user input (rejected, durable questions survive finished turns); replaying writes (rejected, result checks and current approval policy remain required); unbounded or single-packet 1GiB allocation (rejected, cumulative budget and bounded envelopes preserve flow control).
- Tradeoffs: shared native line32MiB accounts for escaped MCP output; normalized event12MiB leaves headroom under existing cluster16MiB; cumulative output1GiB is shared by server and Runner. API body1MiB remains separate from MCP request envelope2MiB and configurable result256..8192KiB. Generic retrieval of arbitrary oversized structured events is not yet implemented and is not claimed complete.
- Scope: approved conversation/MCP usability and size-limit fixes only; additive private configuration column, no rewritten historical records or permission grants. Product review/DDL/rollback constraints live in the authoritative product document. New Runner required for ask_user registration/ACP/Codex transport permission and shared budgets.
- Status: candidate implementation with focused RED/GREEN evidence; full workspace regression, real CLI/API/browser E2E and safe integration/local update pending. Preserve main terminal repair and candidate source; do not move existing release tags.

## Fixed login session lifetime and rotation (2026-11-18)
- Decision: implement the previously confirmed Cookie policy using the existing sessions plus a hashed refresh grant and private platform configuration. Snapshot durations at issuance; enforce the live renewal switch, active account, stable workspace and fixed deadline at rotation. Legacy sessions retain their existing deadline without sliding extension.
- Reason: the previous request extractor extended every session on every request, including background polling, contrary to the confirmed active-only policy.
- Alternatives considered: JWT replacement and sliding refresh were rejected by the confirmed requirement. One previous refresh hash is retained only for logout, because a reproduced race showed stale cookies arriving after a committed rotation failed to revoke the new credentials. It is never accepted for renewal.
- Tradeoffs: additive nullable configuration and a refresh table/index; protected rollback refuses live grants/configuration. Same-tab single-flight and Web Locks coordinate browser activity without replaying business writes. No tokens enter browser storage.
- Scope: four actual issuance paths (setup, registration, password and OTP), platform settings, shared client coordinator and existing logout. Repository OAuth is unrelated to account login. Existing RBAC and workspace extraction remain authoritative.
- Status: auth delta integrated without replacing version or terminal fixes. Main frontend914PASS/1existing skip; accounts45PASS; workspacecheck/buildPASS; earlier fullcandidateRust1243PASS/23existingignored plus finalmainmigration/terminal testsPASS. Real finalmainHTTP/browser eightgroupsPASS including three-tab single rotation, workspace/platform draft retention, one-minute lifetime, initial restore and cross-workspace denial. Guarded local4291 updatePASS with backup and exact additive schema/data/key/asset checks. PostgreSQL/MySQL runtime migration and production deployment not claimed; no new release.

## Container sandbox seccomp exception (2026-11-19)
- Decision: ship the pinned Moby default seccomp policy with one additional rule allowing only unshare(CLONE_NEWUSER). Both Compose application services retain no-new-privileges and the image's non-root identity. The expression worker still applies its own capabilities, descriptor, syscall and resource confinement before evaluating code.
- Reason: the released image under default Docker reproduced Isolation; the exact namespace exception returned2 for1+1 as nonroot with NNP. Corrected the initial PID1 probe setup before accepting this evidence. User-supplied execution details show workflow-save503 from the server sandbox, before Runner execution.
- Alternatives considered: privileged/unconfined containers, CAP_SYS_ADMIN, running the server as root, a same-identity evaluation fallback, or moving validation to Runner were rejected. No sandbox source or wire contract change is required.
- Tradeoffs: a versioned policy and upstream Apache license accompany Compose; quickstart detects whether target release files reference it, preserves old-version installation and backs up/restores policy during upgrades. Existing containers need their security configuration updated and recreated; pulling an image alone cannot change a container's seccomp policy. Host-level namespace/LSM restrictions remain explicit deployment prerequisites.
- Scope: Compose security configuration, quickstart distribution/rollback, regression gates and deployment documentation only. No database, credentials, RBAC, workspace isolation or Runner changes.
- Status: source70970e1 actual Docker/Compose tests PASS on amd64+arm64, run44458616580: original full sandbox confinement suite and authenticated expression workflow save/run/output2, persistent restart and upgrade/rollback/legacy-install regression. Production Compose hotfix subsequently applied and verified: same image/environment/volumes, live sandbox output2 and public health200. Authenticated workflow save/run/output2 passed using a temporary isolated instance inside the actual application container; production workspace records were not modified. No new tag or image required.
## Workflow API Agents and monetary admission removal (2026-11-19)
- Decision / approved scope: each workflow node resolves its own location. API-model Agents run on the server without Runner allocation; CLI Agents retain explicit node targets, compatible workflow defaults and model candidates, including legacy pins. User explicitly requested removal of all monetary admission caps; record configured-price costs without per-call or monthly amount interception. Keep rate/concurrency and uncertain-call replay protection.
- Reuse / alternatives / tradeoffs: share native/API tool contracts in protocol::agent; reuse workflows::ai provider credentials, encrypted call journal and HTTP handling, and agent::platform_call GET-only authorization. Reject a plain text-only API substitute, a separate credential path and a Runner allocation for API. API cannot run local file programs; use report.render after structured output. Existing API conversation execution is out of scope.
- Fact sources / model / configuration / calculations: agents::resolve_model and models::cli_hosts select runtime/model/targets; workflow-platform-nodes.json defines params. Optional API max_tokens uses existing API-node range1..32768/default1024. Existing Price arithmetic remains integer microcurrency rounded up; absent prices mean unpriced, not a proven zero charge. Legacy amount fields stay compatible and ignored. No new DB model, time audit fields, indexes, DDL, SQL, migrations, deletion/retention policy or historical rewrites.
- Flow / states / permissions / errors: normal save/draft/run/publication flow and workspace/user/Agent role intersection remain authoritative. Only discovered GET tools are exposed; writes are denied without execution. API rechecks live workflow/Agent permissions, supports timeout/cancellation, bounds tool calls, validates JSON output and allows one correction. Uncertain provider requests are never automatically resent. Unsupported global timeout/save_data/concurrency/error-workflow settings remain rejected with exact paths and localized policy reasons, not missing-executor claims. MCP explains saved-schema versus runtime capability and recovery.
- Modes / linkage / validation: create/edit/view use existing node parameter components; API hides CLI target controls, shows server execution and configurable output tokens; switching to CLI restores retained targets. API files.enabled remains an explicit validation error. Default/empty/unavailable/disabled Agents, load/error states and stale host lookups retain existing component error handling. No silent host fallback for API, no new product navigation or standalone form.
- Responsive / design / language: existing desktop>=1200 inspector, pad768..1199 panel and phone320..767 single-column controls retained. Labels wrap; selects/inputs retain component widths and touch targets; no new scrolling or safe-area mechanism. New visible text and policy errors cover zh-CN/en-US/ms-MY plus existing zh-TW/ja-JP/ko-KR. Figma screen variants are absent, not claimed. Browser acceptance targets1440/900/390 for model switching, core controls and no whole-page overflow.
- Audit / deletion / rollout / compatibility / dependencies / conflicts / core impact: existing workflow audit and AI call ledger, no new delete. No feature flag or rollout rule. Source upgrade changes API Agent availability and intentionally disables monetary admission; server deploy required. No Runner wire change, new integration, dependency or database migration. API tools match CLI read-only boundaries, not conversation write approval modes. Existing public monetary fields remain readable for clients/history; UI no longer offers single-call budget editing.
- Testing / traceability / status: RED settings diagnostic path, API save rejection and UI location tests observed. Actual OpenAI-compatible/Anthropic HTTP/tool loops, correction/error/uncertain replay/timeout/live revocation, two-host CLI data transfer and legacy0caps cost recording PASS. Workflow159PASS/2existing ignored; final Agent29PASS/1existing ignored after review cleanup; protocol12PASS/Runner bridge3PASS; frontend924PASS/1existing skip, workspace check/build/typecheck/generation PASS. Interrupted calls become reconcilable unknown (unsent reservations reconciled) with state/version guards; concurrency1 timeout/reconciliation/fresh execution regression PASS. Independent review and scoped source/local acceptance PASS. Actual local4291bundle browser1440/900/390PASS; guarded local update preserved data/schema/keys. Production workflow is unchanged and no notification, schedule or new release was executed. No ambiguous policy choices outstanding.

## Unified file storage independent of coordination (2026-11-21)
- Decision: business paths use ArtifactStore without local/S3 branches. Enabling NATS does not select or prohibit a storage backend. Storage configuration retains backend-specific validation inside artifact_store.
- Reason: NATS coordinates execution ownership; it does not establish server count or prove shared storage. A single Compose server with NATS and local storage was rejected before actual I/O.
- Alternatives/tradeoffs: keep NATS=>S3 rejection (incorrect for single-server/shared-directory deployments), or trust local cache (can hide missing configured objects). Selected configured-store access, streamed atomic cache replacement; multiple service hosts require operator-provided storage visible to all instances.
- Scope: storage resolution/settings, attachment/artifact business paths and MCP storage error guidance; preserve permissions, object keys, encrypted settings, populated-store migration guard and HTTP error bodies. No DB migration, historical rewrite, dependency, UI or Runner protocol change.
- States/validation/audit: existing configuration save probes write/read/delete; errors retain localized existing keys and server-only diagnostics. Existing resource authorization/audit/retention unchanged. Missing objects remain missing; cache cannot substitute for configured store.
- UI/design review: no new screens, fields, navigation, responsive layouts or calculations; existing zh-CN/en-US/ms-MY errors reused, machine guidance remains existing MCP contract language. Figma/screenshots not applicable. No rollout flag or third-party addition.
- Tests: real NATS default+saved local workflow execution and shared-directory read; local same-path 12MiB byte integrity; configured S3 HTTP cold/stale cache; localized storage 503/zero executions/private identity. Actual multi-machine shared volume and real MinIO not claimed by protocol fixtures.
- Status: source acceptance PASS; final server1125 + realNATS1 + otherworkspace143 PASS, frontend build/typecheck and workspace check PASS. No production deployment or release performed.

## Application conversation owns model context (2026-11-21)
- Decision/confirmed requirement: key logical model context by application conversation + Agent. The same Agent in different chats must not reuse a model session; each pair resumes its own multi-turn context. Separate transport processes/API requests do not constitute separate logical model conversations.
- Reason: user explicitly clarified API/CLI and per-application-conversation isolation. Existing CLI snapshots/native_session_id and runtime resume are reusable; API app conversations are currently rejected at create, although workflow API Agents exist.
- Alternatives/tradeoffs: global Agent-level shared session leaks cross-chat context; message-level sessions lose continuity. Neither satisfies the requirement. Stateless providers require scoped full history; native provider session handles can be used where supported.
- Scope/status: confirmed invariant and audit findings only. No runtime/DB/permission changes in storage releasev0.10.6. Failure/migration continuity and API application execution need a separate implementation design. Greeting behavior remains a proposal and is not treated as approved policy.


## Private API context per application conversation and Agent (2026-11-21)
- Decision: server-side API conversations share the existing provider credential/call journal engine through explicit workflow/conversation provenance. Conversation runtime discriminator includes API locally; Runner Runtime remains CLI-only. No fake workflow execution, host binding or native session event for API.
- Reason/source: user confirmed conversation+Agent identity; conversations::Configuration/prepare_execution currently reject API, run::claim/leased/heartbeat/platform_call already supply room serialization, live grants, approvals and human questions. workflows::ai reserve/prepare/finish must be factored without sharing workflow-only auth into chat.
- Alternatives/tradeoffs: Agent-global history leaks rooms; per-message history loses continuity; public config/binding history leaks private provider tool data. Dedicated encrypted private history adds one table and append-only provenance columns, without rewriting existing data.
- Scope/status: implementation in isolated feature worktree by api_chat_implementation, NOT accepted/released. Existing OpenAI chat/completions and Anthropic messages only. Anthropic required output-token configuration placement remains pending; no invented default/output cap.
- New table ai_chat_api_sessions constraints: id BIGINT NOT NULL PRIMARY KEY snowflake; workspace_id/conversation_id/agent_id/model_profile_id/provider_id BIGINT NOT NULL without defaults (existing identities); model VARCHAR(256) NOT NULL (existing profile default_model constraint); encrypted_history LONGTEXT MySQL / TEXT PG+SQLite NOT NULL without default (existing long_text helper); last_turn_id BIGINT NOT NULL DEFAULT0 (empty-context sentinel); version BIGINT NOT NULL DEFAULT1; created_at/created_by/updated_at/updated_by BIGINT NOT NULL DEFAULT0 (0=system). Unique ai_chat_api_sessions_identity(workspace_id,conversation_id,agent_id), identical nonconditional uniqueness all backends. Application-owned cleanup follows existing conversation models; no new FK/cross-tenant client field.
- Existing ai_calls adds conversation_id and conversation_turn_id BIGINT NOT NULL DEFAULT0. Existing workflow rows remain0; chat rows execution_id/node_run_id0 explicitly mean no workflow provenance. Existing unique workspace+operation_key reused; chat keys chat:{conversation}:{agent}:{turn}:{round}. Public view identifies call source; ciphertext/history never public. Existing workflow result AAD unchanged; new context AAD binds workspace+room+Agent+profile/provider/model identity.
- Migration: append-only guarded table/index/column creation, long_text portability, no historical rewrite. Down refuses ANY private context or chat provenance before dropping table/new columns; no automatic destructive rollback. Exact DDL is generated by migration from preceding constraints; no extra fields allowed.
- Flow/states: canonical native role/tool-ID/result history is saved under current turn lease/version; final private context/public assistant message/completed state commit atomically. Pending tool calls persisted before dispatch; uncertain paid requests and uncertain writes never silently replay. Cancellation/revocation/stale workers cannot advance history or emit final text. ask_user ends turn and later human answer continues same context.
- Membership/deletion: source interactions.rs452-480 removes by state, and explicit re-add refreshes snapshot/binding and clears native_session_id. API mirrors this lifecycle: retain private row while removed but deny execution/access, reset context transactionally on explicit successful re-add; ordinary reopen/refresh/message retains context. Physical room deletion deletes private child rows as existing child cleanup. Profile/provider/model mismatch otherwise produces explicit error, never silent reset.
- Permissions/audit/isolation: workspace extractor, live turn owner+Agent-role intersection and enabled member state remain authoritative. Existing conversation/approval audit and AI use journal record operations; no raw credential/history in views/events/audit/errors. Existing concurrent calls/QPS controls and usage records remain; monetary caps remain removed.
- Review gate: no new UI/form/translation-free hardcoded user text; new errors must cover six current locales including required zh-CN/en-US/ms-MY. Responsive/Figma/field linkage/calculations/gray rollout: no new screen, no amount formula, no feature flag; existing shared conversation UI retained, Figma absent. Compatibility: additive DB migration and unchanged Runner wire/CLI serialization; old history and workflow ledger AAD readable. Core impact API+CLI conversation scheduler/provider ledger; test both. No new third-party adapter/dependency.
- Acceptance/traceability: mock HTTP same-pair multi-turn/restart, A/B/A/B room isolation, multi-Agent group isolation, native roles/tool IDs/results, approval+ask_user continuation, cancellation/revocation/stale lease, uncertain-call no-resend, private API-view absence, migration down guard, CLI regressions. Source builds alone do not meet acceptance; all tests pending actual execution. Ambiguity: Anthropic model output configuration and iOS signing remain separate pending decisions.


## API model output parameter and observational cost (2026-11-21)
- Decision/ruling: optional max_output_tokens belongs to the existing API model profile, not each chat. This is the existing model/provider configuration boundary and a technically required Anthropic request parameter; the earlier placement question was optional, not a new budget-policy approval gate. No answer was inferred. OpenAI unset omits the upstream field; Anthropic unset returns actionable no-send configuration error. Configured values map to existing provider max_tokens. No default1024, monetary cap, or extra CLI/workflow-node parameter rule.
- Model constraint: ai_model_profiles.max_output_tokens nullable BIGINT, existing rows NULL; JSON number|null / Rust Option<i64>. If present integer1..9007199254740991 (representation safety); nonnull rejected for CLI profiles. Changing model kind clears value; editing API value does not reset context. No new index, FK, timestamp/audit column or historical rewrite. New guarded nullable-column migration precedes migrations that select full profile entities; down refuses nonnull values before drop.
- UI reuse: existing resource form and AutoField/FieldControl; nullable custom number renderer maps blank to null, validates positive safe integer, unregisters custom validity on unmount. Six locale labels/help/error; API-only visibility; model create/edit/view all through existing configuration. Desktop/Pad/Phone same form layout; browser3locale x320/768/1440 QA pending. No new form/table/navigation, Figma absent.
- Cost correctness: a known HTTP200 response remains succeeded/encrypted even when usage is absent/partial or observed cost cannot be represented. Existing price_snapshot JSON gains price_known/cost_known metadata, actual_micros0 remains storage sentinel but public actual_micros=null and localized Unknown when cost unknown; explicit zero configured price can be knownzero, unpriced/unmatched cannot imply free. Historical rows without metadata retain existing interpretation. No new ledgercolumn or monetary admission. Existing reconciliation state scope unchanged; cost-unknown successful calls remain unresolved rather than gaining an unrequested new reconciliation workflow. Existing reconciliation updates known metadata.
- Protocol clarification: AAD binds workspace/room/Agent/profile/provider/model. Protocol is authenticated inside encrypted History and compared with current provider protocol on load AND every checkpoint. A review-prompt demand for protocol text literally inside AAD was stricter than the assigned contract; authenticated payload+live comparison supplies equivalent binding without adding an undeclared schema column. Midflight wire change must block canonical/final commit and retain factual call journal.
- Scope/compatibility/test status: additive model field and shared known-response preservation, not provider expansion. Agent reports18targeted API regressions PASS including configured Anthropic tool/multiturn256-to512 withoutreset, OpenAI configured/omitted, protocolrace, priced validresponses with missing/partialusage/overflow and priceprovenance; broad/current/review gates still pending. Parent modelUI19testsPASS, ledgerUI RED/GREEN1PASS, APIconversationUI74tests+36renderedlayouts100/200percentPASS. Full integrated acceptance not claimed; no live DBmigration/deployment of these changes.


## Explicit follow-up confirmations (2026-11-21)
- User confirmed model output parameter placement in model configuration; previous routine placement ruling now also explicitly approved.
- User accepts new versioned chunk-authenticated file format and the fact that older servers cannot read newly written objects; no direct downgrade after new writes. New server continues reading old files without historical rewrites. Final manifest-first/no-LIST design remains authoritative; metadata I/O must not hold SQLite write transactions during large storage operations.
- User chose automatic MODEL-generated introductions, rejecting the proposed static welcome template. Trigger only new single-chat/new Agent group membership, not refresh/reopen/ordinary messages. Platform-maintained enable/instructions mandatory. Reuse real normal API/CLI context and accounting; no fabricated static Agent reply. Origin/dedup/privateprompt/permission/failure/retry design pending source review, no schema authorized by this note alone.
- User has not configured Apple signing. Finish adaptation and unsigned simulator/device builds; do not claim physical iPhone installation or local-network privacy acceptance. No AppStore publication.


## Model-generated first introduction - approved contract (2026-11-21)
- Decision: call configured model exactly once at new private conversation/new group Agent membership; default enabled, platform-maintained enable/custom instructions/default restore. No history backfill or refresh/reopen/message trigger. Same API/CLI native context continues first human message. User explicitly rejected static welcome; ordinary accounting/approval/Stop/permissions reused.
- Data constraints: ai_turns.purpose VARCHAR(16) NOT NULL DEFAULT 'message', application enum message|introduction; introduction_id BIGINT NOT NULL DEFAULT0 (normal0, intro root turn); introduction_locale VARCHAR(16) NOT NULL DEFAULT'' (normalempty, intro existing Locale::ALL). Nonunique ai_turns_introduction(conversation_id,introduction_id); existing idempotency unique index retained. No new timestamps/FKs; existing audit unchanged. Configuration JSON private introduction_turn_id default0/omit0 tracks membership generation, inaccessible to client writes. Internal group link message_id0 means no human parent; public null. Guarded additive migration; down refuses any intro data before drop; no historical rewrites. Exact portable DDL derives from those fields/index only via migration.
- Flow: transactional enqueue+membership marker; network after commit via existing scheduler. Live scopes/leases/active membership checked through execution and final commit. Missing run permission preserves creation success and records localized failed intro. Preclaim disable cancels visibly; claimed uses normal Stop. Readd creates new generation/context; unchanged or human membership never reintroduces. Public prompt empty/no fake user row; private policy builds explicit automatic task with real configured identity and locale. Default guidance concise greeting/name/role/help/question, never invent capabilities or claim actions.
- Retry: explicit POST conversation turn introduction-retries {client_id}, existing run/read/Agent permissions; current root, enabled policy, no completed/active chain, no recovery bypass. Root/requester/client idempotency; unknown previous paid outcome warning visible, no extra acknowledgment field. No automatic replay of paid/tool side effects.
- Settings: conversation_introduction_enabled bool defaulttrue; conversation_introduction_instructions string <=16KiB/control validation, blank allowed; readonly conversation_introduction_instructions_default. Existing platform admin versioned update, six locale UI. Compatibility: coordinated deployment MUST stop old servers/workers (old code cannot understand automatic turns); this release also has explicitly approved new storage-format downgrade limitation.
- Scope/review: no per-Agent override/budget/retry policy/history backfill/new dependency. Error/empty/loading/active/cancelled/failed/retry states use existing turn UI with origin label. Desktop/Pad/Phone shared config/form, 44px action and wrapped long copy, Figma absent. Use existing operation audit/provenance; no new deletion or amount logic. Acceptance tests cover atomic once, group readd/dedupe, permissions/disable/cancel/stale membership, encrypted policy nonexposure, real mockHTTP intro then human continuation, fakeCLI resume, uncertain calls no replay, migration guards, six locales and browser320/768/1440.
- Status: approved for implementation, tests pending; no live migration/deploy of this feature yet.


## Integration ruling: instruction ceilings use resource policy (2026-11-21)
- Decision: retain ROOT default-unlimited semantics for both global and introduction instruction text. Remove inherited frontend/backend 16KiB save caps; keep control-character validation. Configured agent_prompt_bytes governs assembled execution prompts. Reason: user explicitly requires default-unlimited, centrally maintainable resource ceilings. No new field or model; same platform settings and six locales. Previous introduction design length constraint is superseded by this confirmed resource-policy requirement. Tests: save/read both instruction texts beyond64KiB; execution cap tests remain in API/CLI policy integration.


## Actual-I/O deadline integration contract (2026-11-21)
- Decision: existing ResourcePolicy.task_timeout_seconds is the sole Ferry actual-I/O/task deadline; absent/null is unlimited. Remove residual fixed provider/integration/discovery/notification/repository/marketplace/Runner transfer deadlines, including S3/SMTP SDK defaults where disable APIs exist. Preserve health/heartbeat/protocol/process-cleanup/security bounds and explicit per-check observation settings; no new policy field or dependency.
- Curl constraint: host HTTP integration retains the existing curl executable. Curl's non-disableable default connection-establishment bound is300s (connect-timeout0 meansdefault). With configured taskdeadline, set connect-timeout and max-time to thatsamevalue. Without one, omit both: Ferry adds no execution/body-transfer cutoff, while curl retains its inherent connect bound. No enormous finite workaround, retries, new Runner wire protocol or Python dependency.
- Compatibility: removing short marketplace transfer cutoffs requires renewing its existing fenced sync lease whilefetchpending; use consistent expiry/renewal clock and stop on ownershiploss, without changing commit transaction budgets. Generic timed multipart uploads retain known handle through completion and abort on liveerror/timeout; no falseclaim of process-crash or ambiguous-initiation cleanup. Newcontentcodec remains atomic segmented PUT and unaffected.
- Status: confirmed source audit/design, implementation/tests pending in feature integration. No deployment or user policy changes performed.

## I/O integration review corrections (2026-11-21)
- Decision: repository comparison callers must use the same optional task policy as their provider; remove the residual fixed five-second wrappers in webhook and polling enrichment. Best-effort failure handling remains, and no I/O holds a workspace write transaction.
- Decision: marketplace sync ownership identifies an attempt, not a server process. Use a fresh UUID in the existing owner field through claim, renewal, commit and failure release. Reason: after expiry, another attempt in the same process must not let stale work renew or publish using its lease. No schema or public API change.
- API input/output policy correction: complete serialized workflow API requests, including instructions, items and accumulated native history, are admitted by agent_prompt_bytes; cumulative responses use agent_turn_output_bytes independently. Three RED/GREEN regressions and forty workflow Agent tests passed; independent review resolved the finding.
- Scope/status: both I/O corrections are technically necessary to the approved default-unlimited and fenced-lease contract. Both corrections passed focused RED/GREEN regressions and independent v2 review; the I/O unit has39 focused PASS. Combinedworkspacecheck passed at0.10.7-alpha, broadtests/nativeCI remain pending; no production deployment occurred.

## Standalone installer policy consistency and signing fixtures (2026-11-21)
- Decision: remove the remaining 256 MiB installer ceiling and explicit installer HTTP deadlines, consistent with the approved default-unlimited policy. Four-line verified metadata remains unchanged; shell/curl and PowerShell retain positive signed-64-bit representation checks, HTTPS, SHA256 and exact signed payload length. Curl's inherent connection bound remains external; PowerShell uses infinite client timeout and unscheduled cancellation tokens. Existing retry behavior is preserved, including PowerShell's unbounded retry loop.
- Test correction: a valid signed 268435457-byte artifact is accepted as metadata; malformed size above u64 representation is rejected instead of treating 256 MiB as a security rule. Tampering, truncation, extra bytes, bad key, target, schema, protocol, credentials and downgrade checks remain. Linux/PowerShell processed actual 268435457 bytes. Independent source review passed; combined signing command hit MSVC PDB LIMIT while equivalent individual signing stages passed.
- Verification environment: suppress Windows development/test debug symbols to avoid the external linker PDB limit, retain debug assertions and unoptimized code. No production profile or platform resource setting is changed. A normal-environment build must replace the test-fixture trust key before delivering any binary.


## Legacy workspace pipeline limit after central resource policy (2026-11-21)
- Decision: only platform resource_limits.pipeline_concurrent_runs controls admission. Preserve the old workspace builtin row and its API response shape/value/default/schema/version; project a localized inactive name and guidance in the existing name/description fields. Make that exact builtin read-only in shared list/form configuration, including direct edit URLs. Preserve existing API writes for compatibility; they do not control execution. Other builtins, custom settings and dictionaries are unchanged.
- Reason: the approved default-unlimited policy moved admission to the platform, but the old seeded10 setting remained editable and appeared effective. Restoring that hidden default would violate the confirmed policy; successful inactive UI edits misled users.
- Alternatives considered: dual-policy admission (rejected: reintroduces default10); deleting/migrating history (not authorized); rejecting legacy API writes (rejected: unnecessary write-compatibility break); readonly UI plus explicit localized guidance (chosen).
- Tradeoffs: legacy API clients can still store an inert value and receive existing version/audit behavior. Reads explain that the value and old default are not applied. Stored historical labels/descriptions remain in the database; the current projected metadata identifies the obsolete builtin and directs workspace-only users to a platform administrator.
- Scope: exact known builtin key, existing response fields, existing form.readOnly/list action conditions, six current locales. No new fields, migrations, permission grants, retention rules or runtime ceilings. The API fixture uses a separate platform-admin session for central setup and retains the ordinary build actor and its403 denial.
- Verification/status: backend maintenance6, frontend typed-resource17 and actual API-backed readonly UI18 cases PASS with unchanged old API PATCH/version behavior and zero UI PATCH after protection. Independent nine-file source/compatibility review PASS. All27 normal/enlarged real API/UI cases passed on the final shared-form bundle; final combined953frontend tests/build passed. Final source CI/integration/release remain pending; no deployment occurred.


## Mobile diagram controls retain viewport scaling (2026-11-21)
- Decision: the user explicitly selected keeping embedded workflow canvas controls scaled with the viewport, primarily zooming in before operating. Preserve existing canvas pan/zoom, insertion directions, output ports and selection behavior. Keep normal toolbars and zoom buttons at least44px on phone/tablet.
- Reason: this is the user's chosen mobile interaction contract. The fifteen zoomed-out embedded-control findings are an approved diagram-specific exception, not evidence of global44px compliance.
- Alternatives considered: fixed-size selected-node action area (declined; do not implement it later without a new request). No new toolbar, hiding rule or graph operation is introduced.
- Tradeoffs/scope: small diagrams can show9-18px embedded buttons; zoom in to operate them. The exception does not apply to forms, dialogs, navigation or unscaled editor controls. Existing graph semantics and Desktop behavior stay unchanged.
- Status: APPROVED by the explicit reply on2026-11-21. The chosen zoom-in-and-operate path passed three mobile locale cases: six ordinary zoom clicks grow the15.27px action to45.59px, normal pan exposes it, five pointer hits and unforced localized picker opening pass. Source behavior remains unchanged.
## Account identity presentation and partial refresh — 2026-11-22
- Decision / Scope / Status: implement the user's unverified-email display, mail-based workspace invitation, member avatar/sex display, stale-while-refreshing workspace switcher and save-refresh audit. User confirmed the existing profile selection; reuse avatar.gender without a second gender schema. Implementation and final exact-bundle isolated SMTP/browser/local workspace acceptance PASS; remote CI and release acceptance remain pending.
- Reason / Alternatives / Tradeoffs: global App.reload setLoading unmounted all pages after a data mutation. Retain the mounted authenticated shell, refresh identity with a stable callback, reject stale responses and preserve the prior view on transient failure. Clear identity on401. Account save refreshes the shared form data without changing its React key; Cancel still discards changes. Menu opens request fresh identity and retain the old items until success; the same identity state supplies permissions and navigation, avoiding a second inconsistent workspace cache.
- Source facts: App.tsx reload/switcher, Account.tsx save-key remount, shared ResourceForm.saveForm and editInPlace, workspace_admin Member projection/invitation authorization, preferences::avatars, accounts::mail::consume and auth::register/profile. No existing stored account-email verification evidence; mail.Configuration.verified_at concerns SMTP configuration, not user identity. Do not infer account verification from the current SMTP switch or appearance gender from real identity.
- Functional bounds: preserve current RBAC/workspace isolation, join-code rotation and join flow. Email invitation sends the current workspace code to one entered recipient through configured platform SMTP; it does not grant membership, rotate the code, invent an expiry, or resend automatically. No real recipient is contacted during acceptance; use isolated SMTP fixtures. Sending requires existing members.create and live scope reauthorization, disabled SMTP produces an actionable localized error, SMTP work occurs outside database write transactions. Audit the send request with delivery=requested and resource/actor/recipient before SMTP, without recording invitation secrets; only a successful SMTP result returns sent=true. A post-send audit failure cannot misreport a delivered write as unsent.
- Verification data design: additive account_email_verifications table; user_id BIGINT NOT NULL primary key references users.id ON DELETE CASCADE, email TEXT NOT NULL, verified_at BIGINT NOT NULL (existing epoch-millisecond contract), verified_by BIGINT NOT NULL DEFAULT0 (0=system). Store only successful verification evidence. Missing/mismatched evidence means unverified. Registration writes evidence only when mail.required() is true AND consume succeeds; changing login email deletes prior evidence in the same profile transaction. Existing accounts are not backfilled. Only server auth writes these records; user preference/profile payloads cannot set verified status. No amount/stock/tax calculations; no rollout flag; no extra indexes beyond primary key (read by user_id).
- Schema up/down/retention/compatibility: migration creates the table without modifying users or existing rows; idempotent up. Down refuses to erase nonempty evidence, drops only an empty table. Old service versions ignore the new table; coordinated deployments remain governed by existing pending resource upgrade contract. No production/local4291 migration is authorized by test execution. Verification evidence is replaced only by a later verified registration record or cleared by the owning user's actual email change; normal account lifecycle/FK deletion applies.
- SQL derived exactly from those fields: CREATE TABLE account_email_verifications (user_id BIGINT NOT NULL PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE, email TEXT NOT NULL, verified_at BIGINT NOT NULL, verified_by BIGINT NOT NULL DEFAULT 0). SQLite uses BIGINT affinity/foreign_keys enabled; PostgreSQL BIGINT; MySQL existing utf8mb4 binary-collation table builder, foreign-key types match users.id. No additional fields or unique email index.
- Forms/states/validation: email status read-only, tied to the stored current email; no new verify-email action in this request. Avatar uses the member's user_id and persisted avatar plus existing neutral fallback. No empty-avatar error. Menu default/cached/loading/error/empty/new-space and auth denial covered; save success/conflict/offline and pending drafts covered. Mail recipient uses existing auth email validator/Mailbox and localized field errors; normal in-flight action disabled without blocking other page controls. No new numerical ceilings or permissions.
- Localization/configuration: visible strings use existing i18n catalogs with zh-CN/en-US/ms-MY and remaining supported locales. SMTP/public URL/site identity remain deployment configuration, never hardcoded. Invitation explanatory text uses translated neutral defaults. Gender uses the existing profile's avatar.gender and neutral/male/female values/default; the user explicitly asked to reuse the existing profile control, so no duplicate field or inference is introduced.
- Responsive/modes: reuse shared resource list/form/IdentityAvatar/DropdownMenu; desktop>=1200, pad768..1199 and phone320..767 retain existing layout. Names/emails wrap or truncate inside bounded containers, input/actions>=44px, dropdown scroll remains internal, no page-width growth. Create/view/edit scopes unchanged. Figma screens are absent; actual browser screenshots and keyboard/touch flow checks required before acceptance.
- Tests/traceability: profile-save mounted-input regression RED then GREEN, fresh-menu deferred/error/reopen regression GREEN, email-proof RED then3RustPASS, actual workflow save/run/conflict GREEN. Final source/local runtime evidence and remaining remote-release gate are recorded in the final account/member acceptance checkpoint below. Missing Figma/native hardware acceptance is not claimed.

### Final account/member acceptance checkpoint (2026-11-22)
- Final exact-source cargo check and full workspace tests PASS: 1401 passed, 0 failed, 26 pre-existing ignored. Complete frontend127files957PASS/1existingSkip, then final sizing-only App/common regression51PASS and production build/server embed PASS. Tool generator --check318PASS.
- Final SMTP/browser harness PASS10groups at TEMP/alpha2-ux-Hfob3z. Three locales x1440/900/390/320: invitation input/actions reachable, Pad/Phone44px, no page horizontal overflow, table actual visible area>=160px after scroll, full member row reachable, avatar and existing profile gender unobscured. Screenshot inspection required alongside assertions; earlier CSS-height-only checks did not prove visibility.
- Member page alone uses scrolling main content and retains shared table allocation beneath expanded invitation/filters/pagination. Header/sidebar/mobile navigation keep their existing bounds. No forked table or global layout change. Save/run harness now waits for the first save button to re-enable after response processing before starting a new edit; stored-name and conflict assertions remain unchanged.
- Actual verification covers SMTP delivery, disabled SMTP503, nonmember404, read-only member403, unchanged join code/member count, no join-code audit leak, saved profile DOM retained, fresh workspace navigation, and delivered registration-code proof versus disabled/invalid-code states. Browser plugin absent; existing Playwright harness reused. Redis installation unavailable in latest fixture, so only Redis skeleton is covered by this run. No physical-device/Figma/production upgrade claims.
- Self-review and original five-feature acceptance PASS. No new gender model, monetary cap, retry rule, or auth semantics introduced. Only isolated fixtures migrated; original4291/data/keys/identity untouched. Remote candidate CI and release remain separate gates.

## Release-gate runtime corrections (2026-11-22)
- Scope/facts: actual1b8d029 Linux CI exposed workflow Git Tokio stack overflow, SQLite binary-reference read/write conflict, fragile wall-clock I/O test and outdated upgrade projection expectation. No new API/schema/migration/configuration/permissions/amount/retention/UI behavior is introduced. Main keeps full CI matrix; one-case fa7b442 workflow is a probe-only branch and MUST NOT be integrated.
- Dispatcher decision: synchronous factory boxes existing async dispatch body before supervision embeds it. Measured state70224->8bytes; inner22992unchanged. Body/order/delegated identity/error mapping/cancellation/leases are preserved (independent mechanical review). Rejected host/integration initial boxing hypothesis because measured25/28KiB did not establish cause. Rejected larger runtime stacks. Default-stack actual Windows Git fixture RED0xC00000FD then source-fresh GREEN includes cancellation, failed stderr, successful output, cross-workspace denial and restart recovery. Run28+host13 tests PASS. Linux runtime acceptance remains required.
- Binary-reference decision: reuse existing workspace content-quota write lock before first metadata lookup, matching reserve_asset lock order, then retain tenant/hash/size/MIME/ref/asset fence/GC logic. Independent SQLite experiments and a two-connection BEGIN IMMEDIATE probe reproduce the deferred read-to-write hazard without timers; new regression RED before3-line fix, all14content tests GREEN afterward. Exact originalCI overlap with lease Drop is unproven; no Drop redesign/retry or claim of eliminating all lock failures. No external object I/O is moved by this correction.
- I/O test decision: replace300ms fake latency/200ms writer race with one-shot real ObjectStore GET/PUT gates, preserving10write transactions in staging/reuse phases and prepare/attach assertions. Selected I/O remains pending until writer result is known; releasing afterward cannot turn an Err into success.5s is test watchdog only, not product latency policy. Focused1PASS; no negative source injection run for this specific test. Remove the now-unused cfgtest throttled helper only.
- Upgrade decision: execution_status is computed from central policy/live leases, so assert exact idle/unlimited shape and normalize only that old computed projection in comparison. Preserve persisted private execution capacity1/defaults and whole-row/history/permission assertions. AST RED/GREEN plus negative controls and actual isolated current API PASS; full alpha1-to-new/three-database upgrade awaits Linux CI.
- NATS decision: original Compose blueprint53checks passed then strict size3+leader readiness timed out120s. Captured daemon logs showed healthy nodes/elected leader but no failed/jsz response. Same-business probe97PASS with first observations showing size3+leader+two current replicas; independent native2.10.29 three trials also PASS. These do NOT prove original cause. Add read-only changed-metadata/HTTP-error/JSON-error diagnostics, preserving one request,3s fetch timeout,120s readiness, size3+leader assertions and no retry. No speculative template/runtime change.
- Validation/compatibility: production/storage/auth contracts unchanged; no live service/identity/data changes. Final integrated workspace/check/build/runtime gates and full fresh Linux CI remain separate from focused PASS. Integrated workspace check PASS and full Rust1403PASS/0FAIL/26existingignored. Post-fullsuite change is exactly two rustfmt line wraps, checked byte-for-byte against the saved pre-format source; cargo fmt --all --check PASS and final source-fresh server/sandbox/runner build PASS. Final copied-candidate actual Git and SMTP/browser runtime verification PASS (TEMP/workflow-execution-view-88nVWL and alpha2-ux-HeqypN); screenshot inspection PASS. Fresh full Linux CI remains pending.

### CI Compose dependency source (2026-11-22)
- Actual f328231 deployment round3 stopped before any business assertions: GitHub release download of Compose returned403. Reuse deployment-ha.yml exact installed-plugin discovery through Docker ClientInfo and existing FERRY_TEST_COMPOSE_BINARY input for deployment harness jobs. The harness already validates v2 and records version/SHA256 before copying into fixtures. No application, fixture assertion, matrix, timeout or retry changes.
- YAML parse and extracted Bash syntax PASS; structural comparison proves only Install harness dependencies.run changed. The same discovery/input path has actual HA/97-case probe evidence. Product source remains byte-identical to locally verified f328231; new full Build CI must run with the corrected dependency setup.

### Code insight reading viewport regression (2026-11-22)
- Actual full CI and unchanged production browser test reproduce a reading panel that cannot scroll: the configuration-form shell's min-content grid track grows the code insight view panel to 7843px instead of constraining its existing overflow container. Commit 12d483a introduced that shell rule for readable configuration forms.
- Decision: exclude only code-insights view mode from the form-specific outer grid sizing; reuse the original bounded shell and existing tabpanel scrolling. Keep edit/new configuration minimums, existing data refresh, permissions, routes and all browser assertions unchanged. No API/schema/localization change or migration.
- Verification: unchanged production insight browser acceptance RED before the one-condition fix, GREEN after production rebuild; all six locales, mobile choices, manual/automatic refresh, reading offset, expanded diagnostics and chart/table identity pass. App unit suite 42 PASS and npm production build PASS. Source-mode diagnostic timed out while loading Vite dependencies; acceptance uses the built production output. Original local 4291 and production services remain untouched.
- Fresh embedded server build and real-server CRUD acceptance PASS (TEMP/crud-detail-KjRbiI): 17 groups covering view/edit/save/cancel, actual optimistic conflict, 1440/900/390/320px, EN/MS and 150% font. No test assertion changed. Self-review: one App condition plus decision/state records only; final release acceptance still awaits remote gates.

## Repository consolidation and documentation organization (2026-11-22)
- Decision: the user requested all branches and worktrees consolidated into main, SSH pushed and removed, including sibling worktrees; the user then requested English documentation paths, clearer organization, version/date metadata, and appropriate merging/cleanup. All branch tips were made reachable from main. Resource-policy integration retained the current progress record; obsolete CI probe commits were joined using an unchanged-tree merge so reduced test matrices, temporary triggers and paused release checks did not override current configuration.
- Evidence/retention: 66 dirty source files in the old detached worktree exactly matched blobs already in main history. Two remaining documents were stale progress/decision snapshots; the decisions already have current counterparts in main. Full dirty-source ZIPs, patches and blob evidence are preserved outside Git in the task's temporary evidence directory. Worktree deletion encountered shared directory junctions; those were detached before remaining cleanup, and shared npm dependencies were restored with npm ci and reverified. A residual directory that the tool policy refused to recursively delete was reversibly moved outside the repository to D:/Temp/ferry-worktree-cleanup. Original service data/keys and production were not migrated or restarted.
- Documentation scope: organize existing material under architecture/guides/design/prd/plans/research/reference/archive, retain prototype/schema/screenshot ownership, move dated task records to historical archives, and unify discovery through docs/README.md. Preserve independent PRD/data/API/copy/review contracts and their original statuses; no byte-identical duplicate existed among the original 164 assets. No product behavior, schema, permissions, financial policy, dependency version or source contract is changed.
- Naming/version policy: English paths and stable kebab-case names; date prefixes for historical plans/evidence, not unstable version suffixes on canonical links. Metadata documentation_revision 1.0 denotes the new cataloguing baseline, organized_on is this pass's date, and source_updated_on comes from the original Git source date. These fields do not replace a body's design/PRD version or assert implementation/release acceptance. Existing bodies retain their original language under the announced filenames-only interpretation; a clarification asking whether all bodies also need translation remains open.
- Verification: before/after original local Markdown links 552/552 valid; unified index expands checked links to 650 with zero missing targets. All docs paths are ASCII. Independent original/new legacy contract-checker executions fail at the same unchanged fixed-46-node assertion; this pre-existing limitation is explicitly documented, not weakened. The separate storage-index reference suite passes all 32 cases. Source changes outside docs are documentation references/comments only; validators retain checks and update moved filenames. Remaining final verification and delivery status are recorded in MEMORY.md.
- Final acceptance: 656 local targets resolve after supporting-asset links; all 164 original assets accounted for, 85 existing Markdown documents have metadata, 55 reference assets retain their original bytes and the raw Codeup capture is unchanged. Independent comparison permits only relocated references, metadata, the explicit legacy-validator notice and one changed log-reference line's trailing-space cleanup; source changes outside docs are path comments only. Full frontend127files/957PASS/1existingSkip, TypeScript, theme check and production Vite build PASS after shared dependency restoration. Self-review and current cleanup/documentation acceptance PASS; existing release-CI failure remains a separate NOT READY gate.

## Final release gate repairs (2026-11-22)
- Post-publication upgrade recovery (2026-11-22): user logs show curl35 TLS EOF and DockerHub manifest EOF before service startup. Real Debian probes currently succeed, Docker has no proxy/mirrors, and0.10.6 stays healthy. Reuse existing curl HTTP retry and add finite retries only for transient curl transport errors; keep certificate/HTTP-permission/missing-file failures final. Retry existing upgrade/resume image pulls before startup, preserving live progress, one backup per invocation, original final rollback and signal cancellation. Do not switch registries, disable TLS, change daemon configuration, modify released tags or rebuild unchanged application images. Test partial-file overwrite/cleanup, permanent/exhausted failures, one-backup recovery and no retry after INT/TERM using the existing complete quickstart harness; validate with Debian dash before live upgrade.
- Subsequent CI diagnostics: candidate9f75fd6's grouped standalone backend step ended at04:00 with only exit1 exposed; all four original commands passed locally. Reuse the existing failure-annotation wrapper around the unchanged commands to retain actionable public diagnostics. A concrete test-clock defect was independently reproduced: a legitimate default four-hour cron tick during the2.2s idle window violates its unchanged generation assertion. Pin only the existing disposable SQLite fixture's persisted future clock after validating the scheduler-computed default, retain forced-due generation and manual-sync preservation assertions, and leave production scheduling untouched. This demonstrates the fixture defect, not the unavailable original CI traceback.
- Separate Compose NATS acceptance failed stream placement with10005/no suitable peers. Existing leader/route logs do not distinguish unavailable eligible peers from capacity, so no production/template fix is justified. Enrich the existing failure-only diagnostics with bounded, token-redacted per-member monitoring and disk evidence; preserve all retries, deadlines, replica/quorum checks and deployment templates. Fresh Linux acceptance is required.
- Additional candidate gate: main98ae632 failed the original member-table geometry assertion with a65px footer/data overlap. Replace the member wrapper's whole-table40rem minimum with the shared optional ListConfig/AutoTable minDataHeight160 content viewport. Size containment prevents real row count from enlarging the intrinsic grid minimum; content-box excludes borders from the declared data minimum. On these explicitly configured page-scroll tables, pagination stays in natural flow so the main scroll owner's sticky bottom cannot pull it across member identities. Default resource tables retain existing sizing and sticky pagination. Existing original assertions are retained; the table script adds32 real registrations/invitation joins and verifies internal row scrolling plus footer invariance. No schema, authorization, translation or dependency changes.
- Selector gate: the existing44px touch minimum plus inset-y-1 positioned the refresh button4px beyond its selector on Pad/Phone. Use zero vertical inset below1200px and retain the desktop inset. Original selector browser regression and42 width/font/control cases passed; final combined candidate validation remains a separate gate before publication.
- Facts/scope: actual CI blueprint wizard browser acceptance placed create at top6552/bottom6596 in a900px viewport; source reproduction matches. Expanded original CRUD regression also reproduced dictionary detail Edit at y5062.5 outside an800px viewport. The shared configuration min-content outer track expands existing form scroll owners to full content height. Remove that form-specific outer minimum and reuse the viewport-bounded non-conversation track; preserve the inner ResourceForm min-h-96, existing pane scrolling/section navigation/sticky actions and PlatformFrame outer-scroll fallback at cramped heights. Conversations, list layouts and early-return full-screen editors retain their prior branches. No new copy, permission, schema, migration, dependency or business state is introduced.
- Alternatives/verification: reject accumulating per-resource exemptions, weakening existing reachability assertions or adding a second action toolbar. Original source CRUD checks RED then GREEN across1280/900/390/320, including footer at top/middle/bottom, edit/create/read-only and two-axis tables; ordinary deployment creation1440/768/390 PASS. Initial wizard250checks and focused App42+wizard/section17 PASS. Independent source review confirms bounded scroll ownership and retained enlarged-form minimum/fallback. Root still verifies the final freshly embedded production build plus actual wizard/CRUD/insight/detail and multilingual enlarged-font cases before delivery.
- Registry evidence: deployment round3 failed with DockerHub's explicit unauthenticated pull quota while Compose resolved a BusyBox tag during preview. Local image caching cannot avoid that registry request. Reuse existing FERRY_TEST_IMAGE in the two deployment CI jobs, set to mirror.gcr.io/library/busybox:1.36. Preserve tag-to-digest resolution, every matrix/round/assertion and all production code; do not substitute a pre-resolved input or add retries/authentication policy.
- Provenance/tradeoff: independently fetched upstream and cache OCI index bytes match sha256:73aaf090f3d85aa34ee199857f03fa3a95c8ede2ffd4cc2cdb5b94e566b11662; AMD64/ARM64 child manifests/configs match and layer hashes plus required ELF applets were checked. A third-party registry cache remains an external CI dependency. YAML parse/whole-workflow comparison proves only the intended environment additions. Local Docker is unavailable, so actual deployment runtime requires fresh complete Linux CI before an immutable release tag.
- Final local verification: shared correction production UI and freshly embedded server builds PASS; original wizard250checks, ordinary CRUD layout, insight refresh/reading and real CRUD detail all exit0. Full frontend957PASS/1existingSkip, focused59PASS and production200%-font settings18/18PASS across three locales/six widths. Source-mode cold Vite navigation timeouts are not counted as product acceptance; production rerun retained original assertions. Release notes explicitly describe the user-approved encrypted-format downgrade boundary and Android debug/iOS unsigned limitations; release action selects a matching versioned note when present and retains generated-note behavior otherwise. Full remote main/deployment gates and actual tag/image publication are still required, not inferred from local results.
## APPROVED — workspace business timezone and workflow diagnostic delivery (2026-11-22)

- Decision / status: user explicitly requested one editable workspace IANA timezone for all workspace business, UTC backend/API/SQL instants, and a browser/system suggestion editable at workspace creation. User selected preserving historical behavior until each existing workspace administrator explicitly confirms a zone. Implementing; release and live-report acceptance remain pending.
- Architecture / alternatives: nullable `workspaces.timezone VARCHAR(64)` records unconfirmed legacy state; no guessed UTC/browser backfill. Confirmed zone overrides resource-specific business timezone while retaining legacy fields for old unconfirmed workspaces. Freeze the effective zone for workflow execution/recovery; persist each attempt's existing clock. SQL sessions already UTC, so reuse them. Use shared frontend Context and explicit format/calendar helpers rather than a global mutable browser timezone or rewriting historical instants. Older API/template clients omitting the new field remain explicitly unconfirmed; new UI creation requires a selected zone. No server-detected timezone is represented as the user's choice.
- Migration: additive nullable column, idempotent up; automatic down refuses to discard confirmed business-time configuration, matching the existing timezone migration policy. It runs after Initial before complete workspace-entity historical backfills. Existing instants, records, workflow definitions and schedules are not rewritten on upgrade. Administrator confirmation/change atomically recomputes future cron/insight occurrences under the workspace lock; running workflow clocks retain their persisted zone. Existing activity audit records actor and before/after configuration, with optimistic version based on workspace updated_at.
- Diagnostic correction: preview documentation supplies items/upstream, batch selections and numeric JSON Pointer paths. Batch Agent examples use automatically supplied inputs instead of unavailable current-item `$json`. A public execution failure survives pre-activation errors in the existing encrypted context under lease fencing and is rendered in the reader's locale; no invented node attempt or schema change. This does not claim all old approval waits were service outages.
- Mobile release correction: mobile Actions artifacts were not Release assets in v0.10.7-alpha. Subsequent immutable tag publication waits for same-source native builds, package/version/ABI/content/hash checks and signing disclosure. Android remains debug-signed and device IPA unsigned, as explicitly accepted; no physical-iPhone/store assertion. Old tag remains immutable.

| Review dimension | Contract |
|---|---|
| Fact source | Existing workspaces, scoped resource forms, UTC db options, workflow snapshots, cron/insight code; explicit user decisions above. |
| In scope / excluded | Workspace configuration, business calendars, display/input/scheduling and per-process command/terminal defaults, diagnostic preservation, mobile Release collection; no host OS timezone change, historical timestamp rewrite, new calendar service or signing credentials. |
| Rollout | Existing NULL workspaces preserve legacy until explicit confirmation; new UI suggests detected IANA zone and requires selection. |
| Closed flow | Read → explicit select/save → scoped fresh authorization/version check → schedule recomputation/audit → commit → data refresh. Invalid/unknown/empty supplied zones rejected; confirmed zone cannot be cleared. |
| Exceptions | Detection failure requires manual choice; null/empty/error/loading states explicit; DST gaps/overlaps and skipped dates tested; extreme valid histories remain SQL-aggregated. |
| Operation audit | Existing activity system, workspace isolation, actor and previous/new timezone. |
| Deletion / retention | No deletion; automatic down refuses timezone configuration loss. |
| Permissions | Active workspace scope for reading; existing settings.update plus fresh authorization for workspace changes; existing platform administrator path reuses same write helper. Body id/name do not choose tenant. |
| Calculation | UTC instant storage; local calendar boundaries converted to UTC, DST-aware inclusive ranges; durations/leases remain elapsed UTC time. |
| Modes | New: editable detected suggestion; existing unconfirmed: no automatic confirmation; confirmed: display effective zone; read-only fields never choose workspace. |
| Field linkage | Confirmation governs workspace business dates/schedules and model process zone; historical resource values retained only for unconfirmed compatibility. External file source-timezone semantics remain source data. |
| State operations | Save requires valid zone/current version/permission; transaction failure rolls back workspace and schedule changes; timezone can be changed by explicit subsequent save. |
| Validation | chrono_tz IANA parser, VARCHAR(64); no numeric offset or “system” pseudo-zone; DST wall-clock input ambiguity surfaced. |
| Data model | Existing workspaces + nullable timezone string; NULL=unconfirmed. No new timestamp columns or invented historical audit actors. |
| Time audit | Existing updated_at optimistic version and activity actor/audit trace; no new xx_at field. |
| Index design | Existing workspace PK covers all configuration lookups; no new index. |
| SQL | Add/drop nullable VARCHAR(64) via existing SeaQuery migration; no new table/DDL fields; current DB UTC setup reused. |
| Copy | Frontend and backend locale dictionaries; zh-CN/en-US/ms-MY required, other supported locales maintained; responsive field/notice wrapping. |
| Config source | Workspace administrator choice; browser/system only suggests at creation; no business-zone hardcode. |
| State coverage | NULL legacy, confirmed, loading, invalid, conflict, denied and failed save covered. |
| Core flow impact | Workspace business date interpretation and future schedules after explicit confirmation; running workflow snapshots preserved. |
| Historical impact | Additive nullable migration only; no automatic record conversion or schedule shift on upgrade. |
| Third party | Existing chrono_tz/Intl and existing native CI tooling; no new runtime dependency. |
| Compatibility | Optional field for older API/template requests; legacy behavior retained until explicit save; additive execution error field. |
| Conflict | Confirmed workspace zone wins over old resource business zones; old fields retained for compatibility, external source data remains independently interpreted. |
| Testability | Zone precedence, isolation, versions, authorization, transaction rollback, replay, DST/day/week/month, SQL dialect/large-range, create/edit/switch and package collection tests. |
| Acceptance tracking | Current source tests and isolated browser checks required before release; no Figma design supplied, not claimed covered. |
| Responsive contract | Existing shared form/shell; Desktop/Pad/Phone single-column fallback and wrapping; no new full-width toolbar or page-scroll owner. Real representative screenshots pending. |
| Ambiguity | Legacy transition explicitly confirmed; workspace defaults apply per newly started process, while user-authored commands can explicitly set their own TZ. Old Runners refuse required unsupported timezone requests; SSH must acknowledge TZ before execution. Existing terminal processes and host OS settings are not mutated. |

### Release UI regression correction (2026-11-23)
Decision: display the unconfirmed workspace timezone as a compact, wrapping link beside the resource title, with the complete existing explanation in its accessible label/title. Confirmed workspaces retain the existing settings navigation. Reason: the additional full-width paragraph reduced the 320px template table viewport to 87px; its fixed header intercepted the normal delete action. Immutable .7 real-browser baseline PASS and .8 RED reproduced locally and in tag CI. Scope: restore usable list height without changing table semantics, authorization or timezone confirmation. Alternatives rejected: forced test clicks, weakening pointer-action assertions, or a broad unrelated table rewrite. Verify unchanged template CRUD/chooser browser suite and Desktop/Pad/Phone screenshots; Browser plugin not available, use repository Playwright.

The same acceptance exposed zero-height data under Malay long copy and footer overlap under constrained height. Reuse the existing data-minimum and content-area scrolling mechanism: preserve explicit member160, measure generic headers/current action controls instead of imposing that larger constant; keep pagination in normal flow and let its controls wrap. Preserve internal table scrolling/pinned columns and normal pointer checks. This is required to deliver the new global timezone hint without inaccessible existing list actions; no schema, permission or navigation behavior changes.

Measurement observers follow the actual rows array, not just row count, so equal-count paging/filter replacement cannot retain detached controls. Independent review identified this issue; a regression proves 104px?148px enlargement and fails with the old dependency. Pagination constraints preserve existing six-theme boundary shadows and original viewport assertions.

Final acceptance additionally bounded the single grid column (503px implicit track at320px/200% was the horizontal propagation source), filter form/control widths, and row action group width using the existing table container query. Actual controls, normal pointer actions and paging retain original assertions across three device classes, Malay and doubled font size. All original table fill/frozen-edge/shadow and CRUD reachability suites pass. Release notes retain document metadata in source but strip it from the published Release body. No additional business rules, dependencies or migrations.

## Release gate correction (2026-11-23)

Decision: retain exact accessible page headings by making the existing timezone notice a sibling in the same wrapping header; use the existing holes-list minimum viewport configuration (120px required by preview automation).
Reason: v0.10.9 tag browser evidence identified both regressions. No navigation, permissions, translations, schema or API changes.
Alternatives considered: weakening heading/viewport checks (rejected), moving immutable tags (rejected).
Tradeoffs: patch version and fresh release CI required. Scope: these two release blockers only. Status: implemented; regression tests RED then GREEN, real workspace/admin and repository-event/browser suites PASS, real Runner preview automation PASS with unchanged assertions and no browser errors.
Design review: source facts are original exact-heading browser assertions and e2e/deployments/test-preview-automation.mjs >=120px assertion. Default/loading/empty/error states use existing shared components. Three locales reuse existing text; Desktop/Pad/Phone retain wrapping and named table scroll container. No new data, calculations, deletion, audit operation, configuration or third-party dependency. Permissions, workflows, historical data and API compatibility unchanged. Test tracing: App heading regression, holes viewport regression and original real browser suites; Figma design unavailable.

## v0.10.11 browser compatibility fixes (2026-11-23)
Decision: forward the already-declared UTC placeholder into the legacy code-insight custom input; include the full rendered first-row height in the existing AutoTable row minimum and ResizeObserver.
Reason: unchanged production browser tests reproduced a missing legacy hint and clipped host-list actions. The row minimum must include cell padding and wrapped content, not only the action controls.
Alternatives: weakening original browser assertions or raising unrelated fixed limits (rejected); moving existing release tags (rejected).
Scope: these two verified release blockers only; no API/auth/storage/schema/business-time semantics change. Existing numeric table minima and confirmed-workspace timezone display remain unchanged. Default/empty/loading/error behavior reuses shared forms/tables; long text/font growth is measured. UTC is an existing language-independent IANA timezone hint; no new locale text. No audit operation, deletion, historical-data rewrite or third-party dependency. Layout remains wrapping Desktop/Pad/Phone with named table scrolling. Figma unavailable. Verification: original contribution and host workspace browser assertions; observer replacement/row resize regression RED/GREEN; full production browser block and remaining browser regression suites.
Status: final source locally accepted. Fresh35browser suites, real embedded-server templates with Malay320px/200% font, full frontend974tests, production UI/server/Runner build and cargo workspace check PASS; cloud release verification remains required.

Scoped refinement: original 900px table-footer and390px CRUD-pagination checks rejected applying a full-row minimum globally. Preserve that evidence and all assertions. The existing minimum-height option now distinguishes actions (previous shared-list default) from row (explicit host-list setting); fixed numeric minima remain unchanged. This meets both original constraints without a second table implementation. Unit assertions preserve104/148px action measurements, prove172px full-row measurement, then prove104px action mode on the same padded row. Fresh scoped35browser suites are in flight; templates with Malay320px/200% font PASS on the actual .11embedded server.

## 2026-11-23 - Mobile client update delivery

- Decision: reuse the native launcher's existing update UI and release channel, with Android verified APK download/system install and iOS configured HTTPS distribution handoff. No desktop updater plugin on mobile. Preserve exact bundled-document authorization; never grant remote workspace update IPC.
- Reason: user requested online checks/updates and confirmed no Android keystore or Apple distribution link is available yet. Showing accurate missing configuration and supporting later configuration is authorized; inventing signing identities or store URLs is not.
- Alternatives: silently replacing native binaries is rejected; enabling the desktop updater on mobile is unsupported. Opening an unsigned IPA as if installable would misrepresent capability.
- Tradeoffs: Android requires persistent matching certificate and increasing OS versionCode; current ephemeral debug installs cannot be made upgrade-compatible retroactively. iOS installation remains dependent on actual provisioning/distribution. UI test handoff does not prove signed device installation.
- Scope/status: implemented, locally and natively verified, published as v0.10.12-alpha. Android signing secrets are optional as a complete set; iOS distribution URL is native deployment configuration. Immutable existing release tags were preserved; .11 and .12 publication were verified. Signing material and iOS distribution URL intentionally remain unconfigured per the user decision.


## 2026-11-23 — Native connection page, branding and Android HTTPS correction

Decision: reuse the actual shared LanguageSwitcher and ThemeSwitcher in an offline Vite-built native document; retain native form IDs/handlers and original IPC guards. Optional preservePath only changes locale preference/document language, never the bundled URL. Web default locale navigation is unchanged. Use existing theme tokens for connection, update and error surfaces. Initialize rustls-platform-verifier synchronously through the Android plugin before HTTPS commands; synchronize its JVM dependency with Cargo.lock. Derive all native icons from the existing Web artwork, canonicalizing ICNS container order.
Reason: user explicitly requests shared preference components and theme-adapted form, current APK hangs on HTTPS with an uninitialized verifier panic, and native icons still use placeholders. These are authorized corrections to existing flows.
Alternatives considered: copied dropdowns, fixed colors, translated native URL prefixes, trusting remote documents, skipping certificate verification, manually editing generated Android outputs and moving published tags are rejected.
Tradeoffs: native assets now require build:launcher before direct Cargo checks; Tauri build/dev hooks and CI do this automatically. Other existing language menus use English native-copy fallback; zh-CN/en-US/ms-MY have complete native copy. iOS native validation requires macOS CI, unavailable locally.
Scope/status: local implementation and validation; no new version/tag or published-package claim.

| Review dimension | Contract / evidence |
|---|---|
| Facts; in/out scope; rollout | Existing native launcher, exact bundled-document guards, shared theme/i18n code, baseline .12 APK logcat; launcher/HTTPS/icons only; packaged client update required, no production mutation. |
| Flow; states; exceptions | Empty/editing -> validation -> checking -> navigation, or editable error/retry. Update progress/install/error unchanged. Existing URL validation, blank-desktop/local and blank-mobile/reject semantics retained. Long URLs/copy wrap or scroll in their own input. |
| Audit; deletion/retention; permissions | Existing local preference handling and native invocation guards; no new business writes, delete operation or retention rule. Remote pages receive no new IPC capability. |
| Calculation; modes; linkage | No new calculation; installed/update version and byte progress reuse existing code. Desktop local/remote and mobile remote-only differ in existing help/validation. Locale/theme are local preferences; draft and active update state survive switching. |
| Validation; model; time audit; indexes; SQL | Existing URL/native validation reused. No database model, timestamp, audit actor, index or SQL change; no migration. IANA/UTC policy unchanged. |
| Copy; configuration | Existing component locale/theme catalogs plus native zh/en/ms dictionaries. UI preferences use existing storage; deployment name/domain never introduced as defaults. HTTPS verifier version derives from lockfile. |
| Core/historical impact; third party; compatibility | No workspace business or historical data changes. Existing Vite/React/Tauri/rustls/JNI dependencies reused; direct JNI/verifier declarations expose existing transitive components. Old native package remains unchanged; new assets require rebuild. |
| Conflict; testability; tracking | Native URL-prefix conflict avoided by opt-in preservePath. Regression asserts path/history/locale preference retention, no duplicate picker, desktop translation/draft/update retention. Browser/native evidence external to Git. Figma unavailable, not claimed. |
| Responsive / navigation / data / scrolling / safe area | Desktop >=1200 and Pad768-1199: bounded568px single form column, wrapping top controls. Phone320-767: single column;44px actions,16px URL input; document scroll, safe-area padding and resize with virtual keyboard. Core actions remain reachable; no page horizontal scrolling. Browser1440/820/390/320, three locales, four palettes/dark/light/custom/200%font; native Android screenshot and real input/retry. |
| Ambiguity | None for requested UI/HTTPS corrections. Signing and iOS distribution remain explicitly deferred by user; no invented credentials or installability claims. |


### Native icon reproducibility correction — 2026-11-23
Evidence: exact c39ba3a macOS diagnostic artifact14818554355 (mobile run45173565328) differs from Windows in one blue channel by1 at Square142/284/310 and Android432foreground, plus two iOS1024pixels and its ICNS PNG. RGBA decoding proves pixel drift, not just compression. Tauri's pinned resize pipeline uses floating-point premultiplication/interpolation. Its white-background iOS outputs also include alpha254.
Decision: retain pinned CLI filenames, dimensions, Android mask margins and platform resource layouts; derive raster pixels from the unchanged Web master using integer area overlaps and premultiplied colors. Encode PNG/ICO/ICNS consistently and composite iOS onto fully opaque white. Keep exact byte comparison in every platform build. No tolerance, skipped assets or manual one-pixel patches. A small dedicated image module owns PNG filters, integer resampling and native containers; no new package dependency.
Verification: source regression reproduced against real Mac artifact; both52-file Windows/Mac outputs canonicalized to identical bytes. Independent Pillow verifies PNG CRCs, every ICO/ICNS frame,32px cross-container pixel identity and all iOS alpha255. Known PNG fixtures exercise all five filters; hand-computed transparent-color downscale/upscale prevents fringes. Native logo visually inspected. Real Linux/macOS CI remains required before tag. Scope: generated native artwork only; no Web artwork or product behavior change. Current .14 remains untagged until native build acceptance.


## 2026-11-24 - Preserve native model authentication failures
Decision: recognize terminal Codex HTTP 401 / invalid-key errors and send only the static agents.upstreamAuthenticationFailed identity through the existing Session::Failed transport. Do not send Finished first on process/protocol errors: the server intentionally stops reading at Finished. Server allowlists the new identity and renders existing localized error UI; workflow retains agent_failed state.
Reason: production execution 118383005512237056 failed before the period calculation; matching native thread logs prove six HTTP401 requests. The original native error was discarded. Actual localhost mock acceptance confirms correct model/address/key transmission, and real local model date calculation passes independent calendar assertions.
Alternatives: exposing raw upstream diagnostics (rejected: may leak credentials); adding another wire event or replacing the configured provider/account (unnecessary/out of scope); assuming time-zone failure (contradicted by evidence).
Tradeoffs: failure detail requires the updated Runner and server. Unknown native outcomes remain generic; existing retry notifications remain nonterminal. No new retries, provider fallback, auth bypass, credential replacement, graph writes or notification sends.
Scope / review: direct execution, tightly coupled transport/protocol fix. Existing localized error component and API status reused, six locales covered. No schema/migration, monetary calculation, permissions, retention, audit fields, indexes or SQL changes. No new settings or dependencies. Existing Desktop/Pad/Phone error UI unchanged; no new Figma screen required. Historical executions are not rewritten. Successful/cancelled/timed-out outcomes retain Finished and usage semantics. Credential repair and full production PDF/delivery/schedule acceptance remain outstanding.
Verification: protocol RED reproduced lost cause; GREEN Runner34 tests, actual Codex401 process test validates no premature Finished and no raw diagnostic leak. Real sandbox typed-expression and definition-save acceptance, transport localization, PDF8 tests passed. Workspace check PASS. Workflow183 passed initially;3 shell tests failed solely because Git sh/cygpath was missing from PATH, then all13 host tests passed with process-local Git PATH. All3 ignored real-sandbox cases explicitly passed separately. Full Runner113+CLI5 tests PASS. Existing renderer sample exported and both pages visually verified; not real business report. Self-review PASS; production acceptance NOT READY pending credential correction and authorized end-to-end execution.
Status: locally implemented; not deployed, not a claim that the production workflow succeeded.


## 2026-11-24 - Workflow history height and execution observability
Decision: restore the flex/min-height chain between WorkflowEditor and the shared ResourceTable; add safe lifecycle metadata to existing NodeLog for API/CLI Agents, with localized event labels in the existing log view. Preserve raw historical/native logs, output schema and execution state semantics. Correct all six prompt-help translations to describe batch inputs and automatic JSON injection.
Reason: production #3 passed period+commits but failed before analyze because its expression referenced absent batch $json. Existing product help also recommended $json.since. User reports history list collapsed height with unused space and insufficient logs.
Scope/review: no new UI flow, table implementation, permissions, database/audit/index/SQL fields, retention, limits, retry policy, credential access, notification or production graph mutation. Existing role/workspace isolation, list filtering/loading/empty/error/pagination and rendering remain authoritative. Event payloads contain phase IDs, sizes/counts, model/host metadata, duration/outcome and token usage, never prompts/tool bodies/credentials. CLI wait entries use10s cadence; existing configurable log quota applies. Six localized labels; unknown records remain verbatim. Desktop/Pad/Phone must fill available height, use existing table-only scrolling, preserve core actions and avoid page horizontal overflow; planned1440/820/390/320 browser acceptance. No Figma change, existing UI targeted fix. Existing executions unchanged; compatible server/client upgrade, old clients still show plain text log records. Immutable .14 tag is preserved; these changes target a later build.
Status: local acceptance PASS. Persisted CLI/API logs, real sandbox batch-prompt regression, language tests, Web/server build, full local workflow-editor browser suite and1440/820/390/320 list/pagination checks passed. Original production chain remains NOT READY without actual analyze/PDF/delivery success. Production chain still needs normal platform authorization or user edit/retry.


## 2026-11-24 - Dedicated workspace information maintenance
Decision: expose the existing workspace-settings singleton as a visible, independent Workspace information menu, retaining its URL/API and existing settings.update authority. Extend the shared resource form to name, avatar and explicit suggested timezone. Reuse account Avatar validation/upload/rendering, with neutral initials default and initials/emoji/upload controls for spaces. Include saved avatar in authorized /me workspace summaries and the existing switcher; onSaved reloads identity data only.
Facts / scope: current singleton form exposes only timezone; backend intentionally ignores name; workspace entity has no avatar. Requested fields are name/avatar/timezone only, no slug, ownership, membership, access or account credential changes. Existing timezone recomputation remains atomic, versioned and audited. Name uses existing creation validation: trim, nonempty, <=60 Unicode characters. Avatar uses existing bounded presentation JSON, PNG128 upload validation; no external URL/SVG/file path. Omitted/null avatar preserves saved value for old clients; users can choose initials instead of an image. Empty/error/loading/read-only/stale/revoked permission states reuse shared form behavior. Avatar JSON is not copied into audit logs; audit records avatar_changed plus name/timezone deltas, with existing actor identity.
Model / DDL: add only workspaces.avatar TEXT NULL (MySQL LONGTEXT NULL, via existing long_text helper; implicit NULL default), serialized validated Avatar; no new index, timestamp or audit actor field. DDL is ALTER TABLE workspaces ADD COLUMN avatar TEXT NULL for PostgreSQL/SQLite, and ALTER TABLE workspaces ADD COLUMN avatar LONGTEXT NULL for MySQL (the existing avatar payload can exceed MySQL TEXT capacity). Existing rows keep NULL and initials rendering; no historical content rewrite. Migration is idempotent, placed before old backfills that select the full workspace entity. Down explicitly refuses destructive avatar deletion, matching existing timezone migration policy. New/old server compatibility: additive column ignored by older readers; old workspace update requests preserve presentation. No production migration executed as part of development.
Review: current scope explicit and no ambiguous calculation. Permissions and workspace isolation unchanged; singleton ID never selects tenant. Existing optimistic version and transaction/audit cover both presentation and time changes. No third-party addition, grey rollout or retention policy. No deletion operation. Six locale menu labels; existing identity/timezone copy reused. Desktop>=1200/Pad768-1199/Phone320-767 reuse shared single-column responsive form, wrapping controls and44px touch controls; switcher truncates long text and constrains popup scrolling. Browser acceptance includes1440/820/320 in zh/en/ms, saved field readback and visible independent navigation. Figma is not supplied; not claimed. New field fixtures and complete-model queries updated only as required for compile compatibility. Tests cover rename/avatar/timezone, forbidden/stale/scoped/invalid name/image, old-client preservation, migration idempotence/retention, UI routing/identity refresh and avatar controls.
Status: local acceptance PASS. Workspace/account8 and migration40 tests, final large-text refinement migration test, frontend75 affected tests, typecheck/build/all-target workspace check and generated catalogue check passed. Actual isolated backend/browser saved name/avatar/timezone, verified /me avatar and standalone nav, then rendered zh/en/ms Desktop/Pad/Phone without page overflow. Self-review passed. No production migration, deployment or release completion claimed.

## 2026-11-24 - Preserve application navigation and conversation continuity
Decision: reuse history/announce router for unhandled ordinary same-origin application anchors, installed once in App; existing explicit handlers take precedence. Keep downloads, external links, alternate targets, modifier/middle clicks and same-document hashes native. Use authenticated App-owned, workspace-scoped in-memory snapshots for last conversation, list, draft and loaded thread, revalidate in background; never serialize chat to storage.
Facts: ResourceForm has plain edit/cancel anchors; no global SPA link handler. ConversationsWorkspace initially renders startConversation while loaded=false; both list and thread fetch after remount. Existing App identity refresh is already non-disruptive. Scope: reported edit/save navigation and entry/return loading only; no business state, permissions, schema/audit timestamp/index/SQL/migration/retention/third-party changes. No new configuration or numeric limits. Existing localized loading/empty/error text reused, six locale coverage unchanged. Default/loading/empty/network-error/denied/deleted/unmount/reentry/workspace-switch states require tests. User authorization and workspace permissions remain authoritative; cache is authenticated-Workspace lifetime only and denied data is cleared. No grey rollout or destructive action.
Desktop/Pad/Phone retain existing layouts/navigation/scroll/safe-area contracts; no hidden core operations, screenshots at1440/820/390/320; test native links/download behavior and back/forward, avoid whole-page reload/layout flashes. Figma unavailable. Acceptance: document identity survives edit/save, no empty/new screen before successful empty response, return shows validated prior content immediately and background errors retain it, logout/access loss/deletion cannot expose it. Tests must inspect actual document requests and content, not compile-only. Status in progress; no release/production acceptance claim.

Navigation/continuity local acceptance: full frontend984PASS/1pre-existing skip, targeted locale/cache/denial regressions PASS; final Web+embedded server builds PASS. Real backend CRUD document markers prove edit/cancel/save no reload across three configuration types;409draft/error retained. Conversation delayed-API browser checks at1440/900/390/320 prove no premature empty state and immediate last-thread/draft restoration after host/profile navigation. Platform/profile and workspace membership browser regressions PASS. No installed native binary or production deployment acceptance claimed.

## 2026-11-24 - H5 viewport and input continuity
Decision/reason: browser geometry proves chat min-content grid/feed pushes send/navigation beyond screen at375x667and320x568. Reuse shared frame and mobile shell to fit visual viewport; keep message scroll separate, bound composer visually, keep all toolbar actions in named scroll strips, shorten touch send label without changing shortcut semantics. Focused text entry in a short viewport hides global chrome temporarily; blur restores it. No new page/navigation destinations, business state, permission, schema/audit/index/DDL/migration/retention/calculation/API dependency/config policy. Existing user composer height preference retained, never rewritten by keyboard/rotation.
Scope/default/errors: initial mobile frame follows visualViewport at scale1; no API support keeps CSS viewport fallback, zoom retains browser control. Desktop unchanged. All input/error/empty/loading/content states reuse existing components; large content/long translations/200%font must keep core actions reachable. Six locale labels reuse catalogs, only short queue action may require six translations. Touch44px, independent scroll containers and safe areas. Existing authentication/workspace isolation unchanged; no deletion/audit or historic-data changes. No third-party additions/grey rollout. Figma unavailable; actual measured before/after screenshots and browser tests are acceptance evidence. Responsive: Desktop>=1200existing,Pad768-1199existing touch,Phone320-767viewport-constrained; landscape/keyboard must preserve typed text and restore navigation on blur.
Verification: real375x667,320x568,667x375and375x360baseline recorded; require visual-viewport-height/offset/zoom regression, normal/focused mobile bounds, named scrolling actions, original approval/form/list/dialog regressions and reduced motion/dark/large text. Real OS keyboard not claimed by headless simulations. Status implementation, not released.

H5 final local acceptance PASS:991frontend tests/1pre-existing skip; final57related tests; final Web+embedded server builds. Actual browser tests coverzh/en/msphones/landscape/shortscreen, visual-only keyboard offset/dismiss/drawer,200%font/dark/reduced motion, independent scroll and saved composer288pxpreference. Real backend CRUD confirms no document reload,16pxmobile inputs,409draft retention and unchanged fields; real dialogs prove header/footer survive360pxvisual keyboard+20pxoffset. Existing table and CRUD layout suites passed. Physical44pxicon buttons keep tools reachable with enlarged text. Final evidence conversation-pending-EWFEZT,crud-detail-rfB0Af,dialog-layout-jSvgFI; baseline0fUzSf. Screenshot review and scope/reuse/architecture/regression/complexity self-review PASS. No OS-keyboard/native-device/production deployment claim.

Final H5 verification also reran with real mobile browser emulation and hasTouch, using tap() for keyboard-case conversation drawer open/close; all phone/Pad/desktop and three-locale cases PASS(conversation-pending-2Sup7x). This is touch emulation, not an OS-keyboard/device installation test. Product fix d1437a5 pushed; cloud release/deployment gates still pending at checkpoint.

## 2026-11-24 - Compact phone messaging layout (explicit user correction)
Decision: apply messaging-app information hierarchy to existing platform actions, not import external business features. Phone chat uses one titlebar, collapses filters/management/global tools into a named actions dialog, preserves visible actionable-count badge, and uses one-line content-growing composer with+for attachment/voice/mentions/stop/shortcut. Mobile send/queue/record-stop remains direct. Desktop controls/resize and stored preference unchanged; keyboard/cache/approval state semantics unchanged. More dialogs reuse existing resources/authorization/confirmation; closed/loading/error/empty paths preserve escape/navigation access. No backend/schema/audit/SQL/index/retention/config/dependency/history change. Two new UI labels need all6translations. Desktop>=1200unchanged;Pad768-1199existing;Phone320-767compact, keyboard/landscape/dynamic text independent message scroll and safe area. Figma unavailable; actual before/after density and complete action paths are acceptance evidence. User explicitly authorized this behavior redesign by requesting collapsed controls/one-line/+and citing Telegram/WhatsApp/Slack. Final acceptance must measure feed>=60%at375x667and verify all original actions, not just that send is in bounds. Status implementation.


## 2026-11-24 - Conversation recovery after background suspension
Decision: reuse session renewal metadata and the existing polling module. Add a shared foreground subscription for visibility/focus/pageshow/online/session-renewed, used by conversation detail/list reads and viewport measurement. A resumed read cancels its predecessor; every response/error/finalizer checks that request controller so stale results cannot replace current content or restart obsolete polling. Hidden pages do not begin the next read. No write replay, whole-document reload, new timeout/quota or backend changes.
Reason/evidence: three regression tests failed on suspended reads, renewable401 clearing room/drafts, and restored viewport geometry. Renewability follows existing session.ts policy; retain cached conversation during temporary access expiry, but clear on definitive401/403/404 or permission loss as before. No authentication extension, new permission or persistent browser cache. Existing session absolute deadlines remain authoritative.
Scope/status: phone/Pad/desktop keep the approved compact layout, existing localized error/loading states and all actions. No fields/configuration/schema/SQL/migration/retention/dependencies/translation additions; existing i18n reused. No Figma changes. Final Web build and production-browser acceptance on1440/900/390/320 PASS, including suspended/stale response, draft/document retention and existing approvals/density/keyboard simulations. Exact production whole-page-white cause remains unconfirmed without device/runtime evidence; these are reproduced recovery defects. Final full frontend regression PASS:130files1002tests,1existing skip. Scope/reuse/architecture/regression/complexity/durable-state review PASS for this recovery scope.

## 2026-11-24 - Multi-developer rooms: sponsors, Agent relay, parallel turns (phase 1)
Decision: spec docs/superpowers/specs/2026-11-24-multi-agent-collaboration-design.md (user-approved), plan docs/superpowers/plans/2026-11-24-multi-agent-collaboration-phase1.md. A room Agent row belongs to the developer who added it (ai_chat_agents.added_by, unique per conversation+agent+sponsor); any participant adds their own Agents. Every room-Agent turn runs as that sponsor (owner_id = added_by) whoever addressed it, so permissions and host bindings stay the sponsor's. Approval mode is per room Agent and only its sponsor changes it; the room mode is only the default for new Agents (a room-wide yolo never loosens another sponsor's Agent). Sponsor unavailable at claim (left workspace/room, lost run access or Agent use) pauses the Agent and cancels its waiting turns.
Relay: an Agent calls ferry_request POST /conversations/{id}/relay {agents,text}; run.rs intercepts it as a conversation action (no approval, no Runner/tool-list change) instead of a new ferry_message tool. Targets get turns as their sponsor with hop = caller hop + 1; past policy agent_relay_max_hops (default 10) or with relay_enabled=false the turns are inserted in state held and a member continues them (hop reset). Room context lists the other room Agents and relay usage; relay messages appear in context.
Parallelism: room claims serialize per room Agent, not per conversation; private conversations unchanged. Claude turns get the Task subagent tool where tools are allowed (Agent in new CLIs; Task accepted, verified on 2.1.331).
Data: held deliveries are turn state, not a message column, because migration chat_interactions reads ai_chat_messages through the entity and would break fresh installs if that table gained columns.
Known limit: API-runtime Agent sessions are keyed by (conversation, agent definition), so two copies of the same API Agent in one room share API history; CLI Agents are separate. Follow-up before relying on duplicate API Agents.
Phase 2 (not started): threads for pipelines/workflows, run results back into the room, deletion/hiding of links.

## 2026-11-24 - Room threads and run results (phase 2)
Decision: plan docs/superpowers/plans/2026-11-24-multi-agent-collaboration-phase2.md. Conversation-side tables only: ai_chat_threads (linked=created in this room), ai_chat_run_links (id = run id), ai_chat_thread_items (thread membership; no ai_chat_messages column, see phase 1). Links are recorded in conversations/run.rs from the room turn's own successful POST /pipelines, /workflows, /pipelines/{id}/runs, /workflows/{id}/executions; recording failures never fail the call. A sweep every 5 s in the conversation scheduler (not hooks in each run finish path, because pipelines finish through several paths) claims each finished link once via notified_at, posts a thread line and queues a hop-limited follow-up turn for the starting room Agent as its sponsor. A missing run counts as finished (deleted) so threads never stay pending. Thread summaries are visible to all room members; run details keep resource permissions. Room deletion deletes thread/link/item rows only. GET /resource-conversations/{kind}/{id} lists visible rooms that created a resource.
Release: phase 1 + 2 ship together as v0.11.0-alpha (user choice B).

## 2026-11-25 - Persistent Android release signing
Decision: Android APKs are release builds (code shrinking on) signed with one persistent key generated on the maintainer machine (PKCS12, RSA 4096, 25 years, alias ferry-release, certificate SHA-256 7d:fd:8b:48:44:cc:4e:a9:66:28:af:69:e0:4e:81:56:df:5b:1c:d7:a6:b5:ac:22:41:e5:53:91:b6:d2:65:2c). The keystore and its passwords live outside the repository and reach CI only as the four MOBILE_ANDROID_* secrets. Tag builds fail without them, and staging rejects debuggable APKs and any signer other than the pinned certificate. Untagged builds without secrets sign release APKs with the debug key for acceptance only. Release assets are named ferry-vX-android-<abi>.apk (no -debug); the in-app updater looks for that name. Shrinking keeps JNI-reached classes (rustls platform verifier, nativeclient.tls, ClientUpdatePlugin). Installations from earlier debug-signed releases need one reinstall. iOS signing is deferred until an Apple Developer team exists.
Verified 2026-11-25: local release build of both ABIs signed with the pinned certificate, no debuggable flag; x86_64 APK installed on an emulator, launched, and checked for updates over HTTPS to GitHub without a crash.

## 2026-12-01 - Workspace time zone never blocks host commands
Decision: reverses the 2026-11-22 rule that SSH must acknowledge TZ and old Runners refuse process time zones. The workspace/model time zone is a default, not a precondition. SSH sends `env TZ`; if the host refuses it (OpenSSH AcceptEnv allows only LANG/LC_* by default), times out, or closes the channel, the command runs in the host's own zone (a closed channel is replaced by a fresh one without TZ). Old Runners without process-time-zone support and hosts with timezone_supported=0 likewise run in the host zone instead of returning channel.timezoneUnsupported/runner.timezoneUpgrade (both keys removed). Hosts that accept TZ (AcceptEnv TZ, current Runner) still get the workspace zone.

## 2026-12-02 - v0.11.1-alpha superseded by v0.12.0-alpha
v0.11.1-alpha was tagged on 829208f before the version files were bumped; the mobile version-binding check failed, so no GitHub Release was published, but ghcr ferry-server:v0.11.1-alpha was pushed from that commit and cannot be repointed. The tag stays as-is and the changes ship as v0.12.0-alpha (minor bump: phone lists and other features since v0.11.0). Release preparation must bump Cargo.toml, desktop/Cargo.toml, desktop/tauri.conf.json, package.json and both lockfiles, and add docs/releases/<tag>.md, before CI and tagging.

## 2026-12-03 - Code insight mappings with the same nickname are one contributor
Decision (user): unmapped Git identities stay separate by exact name + email; manually configured author mappings that share a nickname resolve to one contributor (the oldest contributor ID), replacing the earlier rule that equal nicknames never merge and only an explicit contributor choice merges. Contributors created during the save only to be merged are deleted. Existing duplicates merge the next time the insight's mappings are saved.

## 2026-12-04 - Distributed scheduler: leased dispatch, resident shards, tiered run records
Decision: spec docs/superpowers/specs/2026-12-04-distributed-scheduler-design.md (user-reviewed), plan docs/superpowers/plans/2026-12-04-distributed-scheduler.md. One scheduling node holds lock `scheduler-leader` (TTL 30 s, owner `{worker_id}:{boot}` = lease epoch); its writes are fenced on that owner. It triggers built-in periodic tasks from `scheduler_tasks` and routes each run (failover/first/round robin/consistent hash/leader) to a node, in process or over NATS. Resident tasks (alerts.evaluate, health.checks, repositories.poll) run on every node over a shard of item IDs from `scheduler_tasks.assignment`; existing CAS/locks stay as guards. Run records are tiered: runs of tasks under 5 minutes are not kept on success unless log_success is on or the run was manual; failures always are. The new scheduler starts only when every live node reports `scheduler_protocol >= 1` (rolling upgrade); old loops stop on nodes where it is active, and `deployment-reconciler`/`holes-probe` keep their locks permanently. Start-up recovery became `recovery.orphans`: only rows whose owner node/boot is no longer live are recovered. Hand-over gap = now - (previous expires_at - TTL); over 5 minutes counts as downtime and skips missed workspace jobs. Platform console actions on workspace tasks never change run_as; "run once" re-checks run_as's current permissions. Rolling back requires stopping the whole cluster.

## 2026-12-06 - Worker grants and API session identity

Worker relay requests with a stable task ID create one durable grant per delivered turn. The grant references the existing relay link for the task and recipient. Cancellation records the revoking user and time in the same transaction as the turn state change. Conversation deletion removes the associated grants.

Report-only API sessions use the delegated turn in their identity and authenticated encryption binding. Ordinary sessions keep the existing binding and use a zero delegation turn. The migration adds the extended unique index before replacing the old index. Existing history is preserved. Upgrade all nodes before enabling delegated sessions because older binaries filter session history without the delegation turn. Automatic rollback refuses to discard delegation and revocation records.

## 2026-12-06 - Conversation collaboration authorization

Action cards name the proposing turn and its owner. Group creation uses the
clicker's current permissions. The new group and the card's result commit
together. Stable request IDs and target Agent revisions protect retry and review.

Reminders store a UTC instant parsed from an explicit-offset timestamp.
Conversation housekeeping assigns each due transition once. The recipient can
snooze, cancel or complete a reminder from the personal pending list.

External Agent credentials authorize only the dedicated event ingress. Each
post rechecks the credential and room grant under the workspace transaction.
Tokens are shown at issuance and stored as digests. Revocation retains messages.

Shared channels grant chat access to selected active members of a second
workspace on the same instance. Invitation acceptance and room writes
serialize on the source workspace. Shared routes authorize against the target
workspace and expose messages, conversation attachments and read positions.
Revocation retains history under the source room's lifecycle.

## 2026-12-06 - One follow-up for delegated tasks

An explicit `summarize_when_done` on a new task relay enables a follow-up for
the issuing turn. The existing Worker grants define its direct branches, with
replacement turns taking over recalled branches. After the issuing turn
completes, the conversation sweep checks the branch states. It posts a
localized notice and schedules the assigning Agent once, under the existing
relay hop and room settings. It consumes the pending row in the same
transaction. Room deletion and stop-all remove pending follow-ups.

The queue has a BIGINT primary key `caller_turn_id`, BIGINT
`workspace_id`, and BIGINT `conversation_id`. All columns are required.
The room index supports stop-all and deletion. The table is additive and is
preserved on downgrade. The deployer must upgrade nodes before exercising
the new relay parameter.

Worker blockers use the existing human question and answer endpoints. Pending
and paused questions hold the coordinator's follow-up. Continuing keeps the
same Worker, dispatch, hop and grant mode and records the replacement and
answer receipt in one transaction. Revoked grants cannot be continued.

Platform command results record the Runner selected for the current CLI turn
and the node targeted by the command. API turns have no CLI Runner. Older
results can omit both fields.

## 2026-12-07 - Relay guards adopted from the Raft review

A relay `task_id` identifies one task under the root message, whichever
coordinator delegates it. Lookups also accept the earlier caller-scoped key,
so deliveries recorded before this rule still deduplicate for their caller.

A new relay is held, with nothing written, when the room has `user`, `relay`
or `assistant` messages newer than the turn's trigger message and the
Agent's `seen_through`, excluding its own relays and reply. The 409 response
previews at most three of them. Reports are always posted and return the
same preview. Steers are not room messages and do not count.

Deliveries are held for a person when the calling chain has three relayed
turns in a row with no CLI tool event and no platform result other than a
relay. Deliveries and delegation follow-ups to a room Agent are held when its
last three finished turns failed with the same non-empty error, or its last
turn failed with a provider-limit error within 30 minutes. These are
per-Agent rules; per-credential pauses need the host and login on the turn.

A turn does not resume its native session when the last completed turn on
that session reported more than 128k context tokens and ended over an hour
ago. It starts fresh with Ferry's history and a session note. `Usage` gains
optional cache-read, cache-write and context-token fields; absent means the
runtime did not report them. Older peers ignore them.

When the coordinating turn of a summarized batch does not complete, the
requester receives a notice instead of a follow-up. Delegations held or
queued for 30 minutes produce one notice to the delegator, keyed by the
delivery turn. Platform notices count as unread only for their owner, or for
everyone when the owner is 0. Shared-channel guests and external Agents
appear in room Agent context inside `untrusted_message`, and every room Agent
receives the conduct rules in `room_conduct.txt`.

## 2026-12-07 - Room chat scaling without a new chat system

Ferry keeps its own room messages rather than adopting Matrix or Centrifugo.
The scaling limits were in how rooms were read, so those are fixed in place.

- The room detail returns the newest 200 messages, the turns around them and
  every unfinished turn, plus `has_earlier`. `GET /conversations/{id}/earlier`
  returns the page before a message id. Turns are windowed by creation time,
  trigger message and reply message, since their ids follow another sequence.
  The view keeps loaded pages across refreshes.
- Unread and mention counts are grouped SQL counts after each read mark, with
  the same rule as `unread_for`. The live revision takes message maxima in
  SQL. Neither reads a room row by row.
- A resumed CLI session gets only room messages newer than the one its
  Agent's last completed turn on that session answered, marked
  `since_message` with a pointer to `/earlier`. A new or recycled session
  still gets the full bounded window. Completed replies in the window are read
  in three queries.
- Messages carry a `kind` (member, guest, agent, external_agent, notice).
  Outsiders get a badge; three or more consecutive notices fold into one line.
- `GET /conversations/{id}/changes` is a server-sent event stream: `ready`,
  then `changed` whenever the revision moves. Each connection re-checks access
  and the revision every 1.5 s and ends after 10 minutes, so it works on every
  node without a broadcast bus. While it is open the view polls every 20 s
  when idle instead of 3 s; while work runs it still polls every 500 ms for
  events. Streams are not Agent operations and are left out of the platform
  tool catalogue.

Centrifugo stays an option for push fan-out if per-connection checks become
the bottleneck. No migration.
## 2026-12-11 — Reattach interrupted Agent transport

- Decision: for conversation turns, both Server and Runner negotiate reattachment over the existing authenticated Agent session. A dropped data socket leaves the same CLI running for up to 75 seconds after Runner detects detachment. Heartbeats detect silent connections. An expired window cancels the process.
- Reason: an established socket currently owns the process lifetime. Restarting the process or turn on a network error can repeat tool operations with unknown outcomes.
- Alternatives considered: retrying the original turn and extending the socket watchdog. The former can repeat work and the latter cannot recover a socket that has already closed.
- Tradeoffs: a bounded in-memory output buffer can apply backpressure while disconnected. The design restores connections to the same running Runner process and the same Server turn. Process loss and failover of the Server worker still use the existing interrupted-turn flow.
- Scope: established conversation Agent connections. Existing Runner authentication, host identity, permission checks, cancellation and task deadlines apply. One authenticated execution key starts at most one CLI per Server turn. Reattachment fences the old socket. The output cursor resumes after the last event handed to the Server turn, and input sequence numbers deduplicate retransmissions. Old peers use the existing wire format. No schema or historical data changes.
- Status: implemented locally, verification in progress.
## Collaboration goals and delivery goals (2026-12-13)

- Decision: implement company, team and personal goals in additive OKR tables. Link a goal to one parent key result and link delivery evidence separately. Preserve the work-item goal model and stable URLs under the Delivery goals label.
- Reason: measured outcomes require their own observation history, privacy, cycle dates and closure. Work-item delivery progress and outcome attainment answer different questions.
- Alternatives considered: extend work-item goals in place, or use milestones as objectives. Either would combine delivery status and measured attainment in the same record.
- Tradeoffs: separate permissions and records require distinct navigation. Workspace owners can manage the feature and delegate access through workspace roles. Ordinary administrators receive goal capabilities through explicit grants.
- Scope: company is the workspace. Personal goals default to private. Measurements use scaled integers and append-only corrections. Rollback keeps new tables for forward recovery.
- Status: approved for local implementation by the user's start instruction. Production rollout, physical deletion and export policy remain pending.
