# Mobile App, Worktree and Chat/Terminal Implementation Plan

> **For agentic workers:** executed by parallel Codex `gpt-6.3-astra` agents (max 8) under one main agent, as the user asked on 2026-12-26. Agents edit only the files they own; the main agent builds, tests, commits and integrates.

**Goal:** Deliver T121 (Flutter app, all four phases), T122 (git worktrees) and T123 (chat/terminal switching) on server, web and app in one effort.

**Architecture:** `mobile/` is a standalone Flutter app: widget → controller → repository → API/storage, joined only through `mobile/lib/contracts/`. Server work is additive. Every feature that touches web behaviour ships its web part in the same round.

**Tech Stack:** Flutter 3.44.2 (installed), Riverpod 3, go_router, dio, drift on encrypted sqlite3; Rust/axum/SeaORM; React.

**Spec:** `docs/superpowers/specs/2026-12-26-flutter-mobile-design.md`; designs for push, worktree and terminal are added beside it when their drafts are reviewed.

## Global Constraints

- App id `com.aspeed.ferry.mobile`, name Ferry, only in `mobile/brand/`. Elsewhere in `mobile/`: no brand words except `lib/core/network/protocol_names.dart` and test fixtures. Kotlin namespace `app.client.mobile`.
- Approvals, answers and deployments are sent once per explicit tap; never repeated automatically.
- Isolation key: server + user + workspace. Credentials never leave the server's origin.
- Snowflake IDs are strings; event sequences are ints; server times are UTC milliseconds.
- Six locales (zh-CN, zh-TW, en-US, ja-JP, ko-KR, ms-MY), themes `modern` (default, takes on Orca's restrained neutral style) and `neoBrutalism` in light and dark; touch targets at least 44.
- Database changes are additive. Tables or indexes get an independent review; anything that rewrites data stops for Claude plus Codex `gpt-6.2-sol` review.
- Old web, old app and old Runners keep working.
- Heavy commands (cargo, vitest, npm and Flutter builds) are run one at a time by the main agent.

## Orca behaviours adopted

Home: compact rows, three per group then "more"; requests of one conversation merge into `+N`; server list with connection state at the end. List rows: two lines, 9/11 vertical padding, title 16/21, subtitle 14/19, time 13/17. Chat text 17/24. Tool runs collapse, failures open. Diff cards fold per file, max height 420. Approvals and questions sit in a collapsible panel above the composer and stay collapsed while typing; choosing an option only selects it, a separate button submits. Composer 16/22, grows to 7 lines. Queue max height 212. Near-end threshold 80; following resumes only at the end (≤1); reading position is stored by row id and offset. Round 38 jump button with 44 target. Connection states: connecting, reconnecting, offline, sign-in expired. Long press 400 ms. Sheets have half and full stops.

## Review Focus

- Refresh succeeds on the server but the reply is lost: sign-in screen, drafts intact.
- Same user id on two servers: no shared rows, drafts or notifications.
- Approval already decided on the web while the phone shows it: result shown, nothing sent twice.
- Message edited or retracted while the phone was offline: the cached text is replaced.
- Font size 200% with Malay text at 320 px: no clipped action.

## Work packages (exclusive ownership)

| Wave | Package | Owns |
|---|---|---|
| 1 | main | `mobile/lib/contracts`, `mobile/pubspec.*`, `mobile/lib/app`, integration, CI, `e2e/mobile` |
| 1 | brand | `mobile/brand`, `mobile/tool/brand`, `mobile/android`, `mobile/ios` |
| 1 | design | `mobile/tool/generate`, `mobile/lib/core/design`, `mobile/lib/core/l10n`, `mobile/l10n` |
| 1 | network | `mobile/lib/core/network`, `mobile/lib/features/auth`, `mobile/lib/features/servers` |
| 1 | data | `mobile/lib/core/storage`, `mobile/lib/features/conversations/data`, `mobile/lib/features/pending/data` |
| 1b | settings | `mobile/lib/features/settings` (appearance, navigation order), `mobile/lib/core/design` after the design package ends |
| 1 | inbox | server `/inbox`, `X-Error-Code` |
| 2 | chat UI, content rendering, composer, home and more, workflow and hosts, terminal, collaboration and files | `mobile/lib/features/*`, `mobile/lib/rendering` |
| 2 | web inbox | web personal counts use `/inbox` |
| 3 | push, worktree, terminal handoff | server, Runner, web and app parts per their designs |
| 4 | main | full tests, e2e, regression of web and old clients, acceptance list |

Each package owns `mobile/test/<package>/`. Tests are written before the code they cover.
