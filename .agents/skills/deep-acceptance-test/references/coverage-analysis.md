# Test Coverage Analysis

Coverage is an audit input. It is not a pass criterion unless the project defines it as one. Measure coverage on several dimensions. Recommend targets based on business risk. Report the actual values, their denominators, and the uncovered items that matter. A high percentage with weak assertions is still a gap. A lower percentage can be acceptable when the uncovered code is low risk and the rationale is documented.

## Coverage dimensions

Select the dimensions that apply to the [system profile](system-profiles.md). Record which ones were excluded and why.

| Dimension | Denominator | Measured by |
| --- | --- | --- |
| Inventory coverage | Items in each inventory: features, pages and elements, operations, entry points, entity actions and transitions, permission cells | Items mapped to cases compared with all items, per inventory, from [Case inventory](case-inventory.md) |
| Requirement or acceptance coverage | In-scope `AC` items, mandatory items tracked separately | `AC` → `TC` → result mapping in `01-coverage.md` |
| Case execution coverage | Selected `TC` items for this round | Count of decided results (`PASS` + `FAIL`) compared with `BLOCKED`, `NOT_RUN`, and `SKIPPED` |
| Code coverage (line, statement, branch, condition, function) | Instrumented source files after documented exclusions | Project coverage tool output for the candidate build |
| Changed-code (diff) coverage | Lines and branches added or modified since the comparison baseline | Coverage report intersected with the diff |
| Assertion strength | Mutants or seeded faults in the scoped modules | Mutation score, or the assertion-sensitivity runs in [Automation](automation.md) |
| Interface or contract coverage | Inventoried operations, commands, exported symbols, events, or schema fields | Contract inventory compared with executed contract or integration tests |
| State and transition coverage | Defined states and legal transitions, plus key illegal transitions | State-machine cases compared with the transition table |
| Input partition and boundary coverage | Inventoried fields multiplied by their equivalence classes and boundaries | Input inventory in [Test design](test-design.md) |
| Permission matrix coverage | Subject × resource × action cells, plus data-scope types × read and write paths | Executed cells compared with [Access control](access-control.md) matrix, with `UNDEFINED` cells counted as gaps |
| Risk-pattern coverage | Applicable A1–A10 signals | [Risk patterns](risk-patterns.md) entries with evidence |
| Platform and configuration coverage | The supported matrix: OS, browser, device, runtime, data store engine, locale, and shipped flag states | Executed matrix cells compared with the supported matrix, sampling stated |
| Data coverage (pipelines, AI) | Source partitions, record types, evaluation-set slices | Reconciliation and evaluation reports per slice |

## Recommend targets by business risk

1. **Classify modules and workflows into risk tiers.** Base the tiers on business impact, not code size. Use the project's existing criticality ratings when they exist. Consider irreversible effects, money or data integrity, security boundaries, regulatory exposure, user reach, change frequency, defect history, and complexity.
2. **Start from the default targets below. Adjust them to the business and record why.** If the project defines thresholds, apply them and note any recommended changes separately. Raise targets for modules with recent defects or high churn. Lower them only with a documented reason, such as code that is generated, deprecated, thin glue, or verified at another layer.
3. **Prefer targets on what matters most.** A changed-code target on Tier 1 and Tier 2 modules is usually more useful than one global percentage.

| Tier | Typical scope | Requirement and transition coverage | Code coverage on scope (line / branch) | Changed-code coverage | Assertion strength |
| --- | --- | --- | --- | --- | --- |
| T1 Critical | Money, authorization and isolation, data integrity, irreversible actions, core state machines, safety functions | 100% of mandatory `AC` items. All legal transitions and key illegal ones. 100% of permission-matrix cells for write, export, and sensitive-data operations, and every data-scope type × read path | ≥ 90% / ≥ 85% | ≥ 90% branch | Mutation score ≥ 70% where tooling exists. Otherwise, sensitivity runs on every critical assertion |
| T2 Core | Primary user workflows, public contracts, shared domain logic | 100% of mandatory `AC` items. Core transitions | ≥ 80% / ≥ 70% | ≥ 80% line | Sensitivity runs on representative assertions |
| T3 Supporting | Secondary features, admin tools, internal utilities | Sampled, with sampling stated | ≥ 60% / ≥ 50% | ≥ 70% line | Spot checks |
| T4 Low risk | Generated code, simple configuration, layout-only UI, deprecated paths | Smoke only | No code target. Rely on other layers | Not tracked | Not required |

These defaults are starting points that may be adjusted. Projects governed by a safety or regulatory standard may require condition or MC/DC coverage. Apply the standard where one exists. Never present a recommended target as a project gate. Present it as a recommendation with a rationale.

## Collect valid measurements

- Measure the candidate build with the project's tool. Record the tool and version, command, instrumented scope, exclusions with reasons, and which test suites contributed: unit, integration, end-to-end, or manual.
- Keep suites separate before merging them. Unit coverage and end-to-end coverage answer different questions.
- Check that the denominator is honest. Untested files that are missing from the report, broad exclusion patterns, and generated code counted as covered all inflate results.
- For changed-code coverage, use the same comparison baseline as [Release and regression scope](release-regression.md).
- Compare with the previous validated release. A drop in coverage on T1 or T2 code is a finding even when the global number stays flat.
- Coverage shows which code executed, not whether its behavior was checked. For T1 and T2 modules, pair coverage with assertion strength. Flag covered code that has no meaningful assertion, such as tests that run code without checking outcomes or snapshot-only tests of business logic.

## Analyze and report

Write `07-coverage-analysis.md` with these sections:

1. **Headline table.** For each dimension and tier, list the recommended target, the project gate (if any), the actual value as `numerator / denominator (percent)`, the change from the baseline, and a status of `MET`, `BELOW`, `NO_TARGET`, or `NOT_MEASURED`.
2. **Tier rationale.** List the modules or workflows in each tier, the reason for the classification, and any targets that were adjusted, with justification.
3. **Uncovered critical items.** List the T1 and T2 functions, branches, transitions, contract operations, and `AC` items that are not covered. Give the business impact of each and the specific case that would cover it. Rank this list by risk, not by line count.
4. **Weak-assertion areas.** List covered code with surviving mutants, failed sensitivity runs, or no outcome assertions.
5. **Measurement limits.** Describe the tool's blind spots, such as macros, generated code, multiple processes, and native code. Also describe excluded suites, flaky instrumentation, and dimensions that could not be measured.
6. **Recommendations.** List prioritized tests to add, target changes to propose to the project, and whether any coverage gap affects the release decision.

Include a one-line coverage summary in `00-summary.md`. If coverage is below a project gate, apply the project's rule. Otherwise, a coverage gap alone is a finding about residual risk, normally graded `S2` or `S3`. Raise the severity only when an uncovered T1 path has a confirmed or highly plausible defect.
