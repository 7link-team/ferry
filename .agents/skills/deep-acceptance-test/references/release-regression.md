# Release Rounds and Regression Scope

Plan two or three rounds for a typical release. Adjust the number to the project's gates, changes, risks, and evidence. A round can cover both defect retesting and final acceptance. Identify the candidate in each dated archive and retain stable `AC`, `TC`, and `DEF` identifiers.

| Stage | Scope and exit criteria |
| --- | --- |
| Baseline | Inventory all applicable release criteria. Execute core workflows, mandatory gates, and selected layers, or start from comparable validated evidence. Map affected paths and dependencies to criteria and cases. |
| Fix verification and impact regression | Reproduce or review the original failure. Rerun its case, related instances, affected upstream and downstream paths, and core smoke tests. Update findings and include gaps and evidence invalidated by the change. |
| Final candidate | Verify core workflows and mandatory gates on the actual release artifact. Test cumulative impact and required cases that failed or lack valid evidence. Reconcile the release decision. |

## Select each round's cases

1. Record the build, source commit, and comparison baseline. Compare the candidate with the last validated release baseline for cumulative impact and with the last tested build for changes in this round. For defect retesting, link the fix and affected paths to the defect ID. Include dependency locks, build settings, flags, permissions, data migrations, client support, contracts, integrations, and test or fixture changes.
2. Map the diff to function points and select cases with the incremental procedure in [Case inventory](case-inventory.md). Trace each change to direct and transitive callers, shared rules and schemas, consumers, entry points, runtime settings, and telemetry. Record change → impact → test case and identify unresolved dependencies.
3. Take the union of applicable rows below and deduplicate by case ID. Prioritize gates, core workflows, irreversible risks, and outstanding retests.

| Mode | Include |
| --- | --- |
| Full | All applicable cases and gates for the release scope, with gaps explicitly recorded |
| Incremental or impact-based | Coverage of changed behavior and affected callers, data, and contracts. Include legacy data, configuration differences, core smoke checks, and relevant gates |
| Defect retest | Original failure steps, comparable before and after evidence, same-cause instances, adjacent boundaries, side effects, and related regression |
| Final acceptance | Real core workflows and mandatory gates on the final artifact, prior failed or unresolved required cases, and cumulative impact lacking current evidence |

Expand to affected dependency domains for shared infrastructure, authorization and data-scope rules, organization hierarchy, routes and URL parameters, global settings, core state machines, money or data semantics, migrations, breaking contracts, toolchain changes, or inconsistent build evidence. Use a full run when scope cannot be bounded, the baseline is unusable, or project gates require it. Record exclusions and their evidence. Required cases without evidence remain unresolved.

## Reuse evidence and close the candidate

- Reuse results when expectations, tested paths and transitive dependencies, environment, configuration, data, test scripts, and external conditions are comparable for the current candidate. Record the source round, build, evidence, comparison, and scope. Report reused and newly executed counts separately.
- Repeat impact analysis after changes. Mark invalidated evidence for retest or replace it with new evidence. Confirm the final candidate's core workflows and required gates on the actual artifact according to project policy.
- Keep the last historical result, the verification build, and the current candidate status separate. Use the defect statuses in [Report templates](report-templates.md) (`OPEN`, `IN_PROGRESS`, `PENDING_VERIFICATION`, `VERIFIED_FIXED`, `REOPENED`, `DEFERRED`, `NOT_A_DEFECT`), or project equivalents. Keep `defect-tracker.md` in sync, as its sync rule requires. Mark evidence invalidated by a later change as pending. Reopen after confirming the defect occurs again. Link each status to evidence or a gap.
