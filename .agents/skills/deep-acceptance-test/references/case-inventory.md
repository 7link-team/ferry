# Case Inventory: Deriving a Complete Case Set

A handful of cases picked by intuition is not acceptance testing. Build cases systematically:

1. Inventory the system from several independent angles.
2. Reconcile the inventories into function points.
3. Apply a fixed test-point checklist to every function point.
4. Keep the resulting cases in a library that grows from round to round.

"Complete" means every item in every inventory maps to a case or has a recorded reason why it does not. The inventories and their reconciliation are the evidence of completeness.

## 1. Build the inventories

No single angle is complete. Pages miss background jobs. Interfaces miss client-only logic. Code misses missing features. Requirements miss undocumented behavior. Build every inventory that applies to the [system profile](system-profiles.md), extracting each mechanically from its source where possible. Save the extraction scripts in `scripts/`.

| Inventory | Source | Unit |
| --- | --- | --- |
| Features | Requirements, release notes, menus, docs, `AC` list | Module → feature → function point |
| Pages and UI | Route table, menu configuration, screens | Route × visible element: fields, buttons, tabs, links, dialogs, states |
| Interfaces | Contract artifact and registered routes, commands, exported APIs, event topics | Operation, command, or exported symbol |
| Code entry points | Handlers, controllers, jobs, schedulers, consumers, CLI commands, hooks | Entry point and its main branches and error paths |
| Data and states | Schemas, entities, state machines | Entity × lifecycle action (create, read, update, delete, import, export, archive, restore). State × transition |
| Permissions | Role and permission configuration | Subject × resource × action. See [Access control](access-control.md) |
| Configuration and environment | Flags, settings, supported platform matrix, locales | Setting value or matrix cell that changes behavior |
| Integrations | Outbound calls, webhooks, messages, files exchanged | Integration × success, failure, and timeout |

## 2. Reconcile into function points

A **function point** (`FP-<MODULE>-001`) is the smallest user-meaningful capability. Examples: "create a notification channel", "import work items from a file", "export the report as CSV". Arrange function points in a module → feature → function point tree. Then cross-reference every inventory item to a function point:

- A page element, operation, or entry point with no function point is an **undocumented capability**. Add a function point for it, and record the missing requirement as a gap.
- A function point with no page, operation, or code is a **missing or unreachable feature**. That is a candidate defect, or a scope note.
- An operation that the UI never calls, or a UI action with no back-end enforcement, is a lead for contract and permission review.

Record orphans in both directions in `inventory/reconciliation.md`. An unexplained orphan keeps the inventory incomplete.

## 3. Expand each function point with the test-point checklist

For each function point, walk this checklist. Each applicable test point gets one or more cases, following the case granularity rules in [Report templates](report-templates.md). Each test point that does not apply gets `N/A` with a reason. Do not skip rows silently.

| # | Test point | Derive cases with |
| --- | --- | --- |
| 1 | Main success path | Real entry point, end state, and side effects |
| 2 | Alternative paths and options | Each documented option, mode, or variant |
| 3 | Input fields | Each field: valid and invalid classes, boundaries, required or optional, null and empty, format. See [Test design](test-design.md) |
| 4 | Field combinations and business rules | Decision tables. Dependent fields. Calculations against independently computed values |
| 5 | Rejections and errors | Each documented validation, conflict, not-found, and dependency failure, with its message and unchanged state |
| 6 | Permissions | Each role allowed and denied. Same-role A/B swap. Data scope. See [Access control](access-control.md) |
| 7 | State and lifecycle | Legal and illegal transitions, repeated actions, terminal states |
| 8 | Concurrency and idempotency | Simultaneous edits, double submission, retry after an ambiguous result |
| 9 | Interruption and recovery | Cancel, refresh, back navigation, network loss, restart in the middle of the operation |
| 10 | Data and side effects | Persistence, related records, events, notifications, audit records, cache and search index |
| 11 | UI states | Default, loading, empty, error, long content, permission-hidden. Each supported viewport |
| 12 | URL and navigation | Deep link, refresh, share, history. See [Web URLs and routing](web-url-routing.md) |
| 13 | Localization and time | Each required locale. Time zones and UTC. Formats |
| 14 | Compatibility | Old data, old clients, each supported engine or platform |
| 15 | Non-functional | Performance thresholds, limits, and security input handling where the function point is exposed |

While expanding the checklist, apply these rules:

- **Every step of the main path yields at least one exception point.** Ask what can go wrong at that step: invalid input, a missing dependency, a permission change, a timeout, or a concurrent change. A five-step main path has at least five exception cases.
- **Turn each business rule into given–when–then cases, then test combinations and conflicts.** Check what happens when two rules apply at once, and whether any rules contradict each other. Record contradictions as gaps in the requirements.
- **Apply the [input and file baseline](input-baseline.md)** to every text field and upload point. Add the non-functional test points it infers from the feature type, even when the requirement is silent.
- **Watch for under-generation.** Compare each module with the [worked example](example-module.md), where 10 function points yield about 100 cases. A typical list, create, edit, and delete module with search, export, and permissions yields dozens of functional cases. A module that ends up with only a handful has an incomplete inventory or a skipped checklist. Recheck it before continuing. The count is a warning sign, never a target.
- **Confirm thin requirements.** When the requirement sources are thin or ambiguous, show the function-point list to the user and confirm it before expanding. Mark any inferred behavior as `[inferred]` in the case.

**Depth follows risk, but the inventory stays complete.** Use the tiers in [Coverage analysis](coverage-analysis.md):

- **T1 and T2 function points:** apply the full checklist.
- **T3 function points:** apply rows 1, 3, 5, and 6, plus the rows the function point's risk patterns call for.
- **T4 function points:** a smoke case.

Every function point appears in the inventory regardless of tier. The depth reduction is stated, never silent.

## 4. Keep a case library across rounds

Cases are a long-lived asset. Do not regenerate them each round. Keep the library at the report root, or in the project's test-management system if it already has one:

```text
reports/deep-acceptance/case-library/
  00-index.md               # modules, FP counts, case counts by priority, last result per case, last updated build
  inventory/
    features.md             # module → feature → FP tree
    pages.md                # route × element → FP
    interfaces.md           # operation / command / symbol → FP
    code-entrypoints.md     # handler / job / consumer → FP
    data-states.md          # entity × lifecycle, state × transition → FP
    permissions.md          # role × resource × action → FP (or link to the audit)
    reconciliation.md       # orphans in each direction, with their resolution
  modules/
    01-<module>.md          # FPs, each with its filled test-point checklist and case definitions
  exports/                  # generated spreadsheets: <module>_functional + <module>_smoke, one pair per module
```

- Case definitions in the library use the case block from [Report templates](report-templates.md), without the results table.
- Each round copies the cases it selects into its own `cases/` folder and records their results there. The round is a self-contained snapshot.
- At the end of a round, write new and changed cases back to the library. Update the last result of each case in `00-index.md`. Retire obsolete cases with status `N/A` and a reason, but keep their IDs.

## 5. Select the cases for a round

### Full scope

Use full scope for a first round, a major release, an unusable baseline, or whenever the incremental scope cannot be bounded.

1. Build or refresh every inventory, then reconcile them.
2. Apply the test-point checklist to every function point at its tier's depth.
3. Run all cases. Cases that cannot be run are recorded as `BLOCKED` or `NOT_RUN` in `02-gaps.md`.

### Incremental scope (git diff)

1. **Fix the range.** Record the comparison base and the candidate: `git diff --name-status <base>..<candidate>`, plus uncommitted changes if the user includes them. Read commit messages as hints, not as the scope.
2. **Classify every changed file.** Categories: source, tests, migration or schema, contract, configuration or flags, dependencies or lockfile, localization, build or CI, documentation, generated code. Include deleted and renamed files.
3. **Trace each change to function points.** Use the inventories. Map each changed function or file to its entry points, callers, consumers, and data, then to function points. A changed shared module, schema, permission rule, route, dependency, or configuration file maps to every function point that uses it.
4. **Choose cases at three levels:**
   - **Changed function points:** apply the full test-point checklist. Add new cases to the library and update changed ones.
   - **Affected function points** (callers, consumers, shared data): run their existing library cases for the affected test points.
   - **Baseline:** run core smoke cases and the mandatory gates.
5. **Record the trace** in `06-regression-scope.md` as change → function point → cases, with each exclusion and its reason. If a change cannot be mapped, widen the scope to the whole module. If a module cannot be bounded, switch to full scope.
6. **Check for drift.** Run code coverage on the candidate. Changed lines that no selected case executes mean either a missing function point or a missing case. Fix the library, then rerun.

## 6. Check completeness before execution

Before execution, confirm all of the following. Report the counts in `07-coverage-analysis.md`.

- Each applicable inventory exists and records its source and extraction method.
- `reconciliation.md` has no unexplained orphans.
- Every function point has a filled test-point checklist at its tier's depth.
- Every mandatory `AC` and every function point in scope has at least one case.
- Inventory coverage, meaning the share of items mapped to cases, is reported per inventory as `n / N`.
