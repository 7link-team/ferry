---
name: deep-acceptance-test
description: "Use when asked for deep acceptance testing, release readiness, go/no-go or GA assessment, end-to-end validation, multi-round release verification, or a cross-layer quality audit of any software: services, web, mobile, or desktop clients, libraries and SDKs, CLIs, data pipelines, event-driven systems, AI features, infrastructure code, or firmware. Covers requirements, design, code, data stores, interface contracts such as OpenAPI, GraphQL, gRPC, public library APIs, or CLI flags, user workflows, access control, design principles, cluster readiness with Snowflake IDs and UTC time, and operational quality, with dated evidence-based reports."
---

# Deep Acceptance Testing

Evaluate a specific build against the project's acceptance criteria. Trace critical workflows from their actual entry points through handoffs to observable outcomes. Produce a dated, reproducible evidence package for each execution round. Write reports in the user's preferred language.

For a planning or evidence-only request, deliver the requested checklist, test selection, or assessment. Label planned work, existing evidence, and gaps. Follow the full workflow when the user requests execution.

## Establish scope and expectations

- **Profile the system.** Identify which [system profiles](references/system-profiles.md) apply. Examples include service, UI client, library, CLI, pipeline, event-driven, AI, infrastructure, and embedded. Use the profile to determine the system's entry points, contract, state, and observable end states. Apply the rest of this skill in those terms.
- Read project instructions, decision records, and release notes. Start from the requested version, pull request, module, workflow, or environment. For a release, map modules, entry points, dependencies, and core workflows. For a change, follow the diff into callers, storage, asynchronous consumers, and legacy data. Record the build or commit, environment, relevant flags, dependencies, and coverage boundaries.
- Use the same version of the requirements, designs, decision records, contracts, state machines, data dictionary, SLOs, and release gates. Trace requirements to features, operations, commands, or states, then to cases and evidence. Retain existing project identifiers. Record conflicts and missing expectations, and proceed with independently verifiable checks. Derive expected results from requirements, contracts, invariants, or independent calculations. Do not derive them from the implementation under test.
- Identify supported roles, platforms, runtimes, test accounts, data stores, and actual or simulated dependencies. Prefer existing test targets, resettable environments, and synthetic data. Verify where test commands connect and what they change. Run load tests, migration drills, and failure simulation in authorized, isolated environments. Treat irreversible external effects as scope boundaries. These include real payments, outbound messages to real people, real user data, production configuration, published packages, and physical device actions.

## Sequence the work

1. **Write the core acceptance checklist.** Save the checklist before expanding test cases.
   - Register requirements, roles, workflow entry points, handoffs, end states, and release gates as acceptance criteria (`AC`). For each, capture success, critical failures, side effects, evidence, and whether it is mandatory.
   - Check the applicability of A1–A10 in [Risk patterns](references/risk-patterns.md). Select full coverage, incremental regression, defect retesting, or final acceptance for this round, as described in [Release and regression scope](references/release-regression.md).
   - **If the system has more than one identity,** register "no unauthorized access to another user's data" as a mandatory, release-blocking `AC`. Verify it with the A/B swap tests in [Access control](references/access-control.md).
   - **For services, workers, pipelines, and event consumers,** register the [distributed baseline](references/distributed-baseline.md) items as mandatory `AC` entries: cluster readiness, Snowflake IDs with lock-based dynamic worker IDs, and UTC end to end. Project decision records or documented legacy exceptions may override them.
2. **Derive a complete case set.** Follow [Case inventory](references/case-inventory.md):
   - Build the feature, page, interface, code, data, and permission inventories, and reconcile them into function points.
   - Apply the test-point checklist to every function point.
   - Select cases for the round: full scope, or incremental scope traced from the git diff.
   - Apply the [input and file baseline](references/input-baseline.md) to every text field and upload point.
   - Keep cases in the persistent case library. Never regenerate a few ad hoc cases.
   - Match the depth and format of the [worked example](references/example-module.md).
   - Run `python scripts/lint_cases.py <case dirs> --out audits/case-lint.md` and fix the issues until it exits 0.
   - Review the case set with [Case review](references/case-review.md): lint, a score of at least 75 with no open high-severity issue, and the design-coverage self-check. Then export functional and smoke spreadsheets with `python scripts/export_cases.py`.

   Write the round's cases in `cases/<NN>-<module>.md` using the case template and granularity rules in [Report templates](references/report-templates.md): one behavior per case, numbered steps each with its expected result, and suite runs recorded as gates rather than cases. Give each case (`TC`) independently executable prerequisites, data, steps, expected outcomes, evidence, cleanup, and priority. Select smoke, regression, and automated runs from one case library. Convert findings from parallel reviews into acceptance criteria or cases where relevant. See [Test design](references/test-design.md).
3. **Build and debug test scripts.** Reuse the project framework. Create fixtures, setup instructions, and a run manifest. Verify test discovery and case mapping, then run representative cases. Prove each intended assertion fails by introducing a controlled business discrepancy in an isolated fixture. Restore the fixture and rerun. Record manual cases and their procedure. See [Automation and execution](references/automation.md).
4. **Execute the round.** Run smoke checks first. Then run the selected unit, integration, contract, platform, end-to-end, and operational checks and release gates. Give every selected case a result or a gap. Run core workflows through the actual consumer entry points and planned dependencies. If an environment or dependency is unavailable, record what it affects and continue with the other verified layers.
5. **Adjudicate and report.** Verify suspected defects against the expected behavior and evidence. Group confirmed findings by cause and record the search scope. Analyze coverage by business risk tier: recommended targets, actual values with denominators, and uncovered critical items. See [Coverage analysis](references/coverage-analysis.md). Archive the checklist, cases, scripts, specialist reports, coverage, and outcomes. Summarize what remains to retest against the final release candidate. See [Reporting](references/reporting.md).

After the build and initial scope are fixed, the code, data, contract, and design reviews may proceed in parallel with case design. All reviews use the same baseline and produce separate work products. Isolate writes, accounts, objects, build outputs, and performance resources, or schedule conflicting work sequentially. The lead reviewer reconciles findings before finalizing the execution scope. Add targeted retests when new evidence changes that scope.

## Select review references

| Review area | Reference |
| --- | --- |
| System type, entry points, contracts, and end states | [System profiles](references/system-profiles.md) |
| Requirements, terminology, usability, and user workflows | [Design and end-to-end testing](references/design-e2e.md) |
| Web URLs, routing, URL state, deep links, and shareable views | [Web URLs and routing](references/web-url-routing.md) |
| Menu, interface, and data permissions (row, field, scope) | [Access control](references/access-control.md) |
| Interface contracts and defensive controls | [Interface contracts and defensive security](references/api-security.md) |
| Code, architecture, reuse, dependencies, data stores, and data integrity | [Code, architecture, and data](references/code-data.md) |
| Design principles (SOLID, LoD, composition, DRY/KISS/YAGNI) and design patterns | [Design principles and patterns](references/design-principles.md) |
| Cluster readiness, distributed locks, Snowflake IDs with dynamic worker IDs, and unified UTC time | [Distributed baseline](references/distributed-baseline.md) |
| Inventories, function points, test-point checklist, case library, full and incremental selection | [Case inventory](references/case-inventory.md) |
| Text-field and file-upload baselines (special characters, injection, file names, spoofing) and inferred non-functional points | [Input and file baseline](references/input-baseline.md) |
| Worked example of one module: inventory, function points, checklist, cases, export | [Worked example](references/example-module.md) |
| Case lint, scored case review, design-coverage self-check | [Case review](references/case-review.md) |
| Coverage targets by risk tier, measured coverage, and gaps | [Coverage analysis](references/coverage-analysis.md) |
| Performance, reliability, observability, and gates | [Operational quality](references/operational-quality.md) |
| Stable release, GA, or production readiness | [Production readiness](references/production-readiness.md) |
| Report layout, file templates, case and defect formats | [Reporting](references/reporting.md) · [Report templates](references/report-templates.md) |

## Close the round

Reconcile `AC` → `TC` → run or manual result → evidence → defect. Before delivering the report, confirm each item:

- [ ] Every numbered file, `cases/` module file, and `failed/` severity file exists and follows [Report templates](references/report-templates.md).
- [ ] Inventories are reconciled with no unexplained orphans. Every in-scope function point has a filled test-point checklist and cases. The case library is updated.
- [ ] `scripts/lint_cases.py` exits 0 on the round's cases and the case library. `audits/case-review.md` shows the case set passed review, and the functional and smoke exports are regenerated from the current case files.
- [ ] Every mandatory `AC` has its minimum case set. Every case has numbered steps with expected results.
- [ ] Every case has exactly one standard status for this round. No `PARTIAL`. Reuse is recorded as provenance.
- [ ] Every `FAIL` links a `DEF`. Every `DEF` has expected, actual, reproduction, evidence, and severity.
- [ ] Evidence for each executed case is under `evidence/`, or has a recorded external location and digest.
- [ ] `defect-tracker.md` lists every `DEF` with its current status and fix progress, and agrees with every md, csv, or json file that mentions the defect.
- [ ] Counts in `00-summary.md` and `04-test-cases.md` match the case files. All links resolve. For release acceptance, confirm the following on the final candidate:

- Mandatory gates and real core workflows pass.
- Required defects are resolved.
- Remaining conclusions have current evidence.

Halt affected tests when the environment is contaminated, an unexpected side effect occurs, or a stop threshold is reached. Make fixes or release changes only within the scope the user authorizes. When you fix a defect, or learn that one was fixed, update its fix record and `defect-tracker.md` in the same change. Keep it `IN_PROGRESS` or `PENDING_VERIFICATION` until a retest round verifies the whole scope.
