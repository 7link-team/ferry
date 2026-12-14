# Acceptance Reports and Evidence

## Archive each round

Use the user's designated report root or the project's convention. Default to `reports/deep-acceptance/`. Use the user's or project's time zone and record the UTC offset. Add a sequence number for collisions. Archive each retest as its own dated round with the same layout, with round type `Defect retest`, and link back to the previous report and defect IDs. Do not append ad hoc files such as `08-retest.md` to an earlier round.

Every round uses this layout and the templates in [Report templates](report-templates.md). Always create every numbered file and every `failed/` file. When one does not apply, state that in the file.

```text
reports/deep-acceptance/
  defect-tracker.md    # current status and fix progress of every DEF, across rounds
  case-library/        # inventories, function points, case definitions (see case-inventory.md)
reports/deep-acceptance/YYYY-MM-DD_HHmmss-<target>/
  00-summary.md
  01-coverage.md
  02-gaps.md
  03-acceptance-checklist.md
  04-test-cases.md     # index: modules, counts, AC → TC trace
  05-execution.md      # environment, gates, batches, qualification
  06-regression-scope.md
  07-coverage-analysis.md
  cases/               # full test cases, one file per module
    01-<module>.md
    02-<module>.md
  audits/              # only the areas reviewed for this system profile
    case-lint.md       # output of scripts/lint_cases.py
    case-review.md     # case score, design-coverage self-check
    code.md            # code and architecture
    design.md          # principles and patterns
    data.md            # databases, files, caches, pipelines
    contract.md        # OpenAPI, GraphQL, protobuf, public API, CLI
    access-control.md  # menu, interface, data permission matrix
    distributed.md     # cluster, lock, worker ID, Snowflake, time zone
    url-routing.md     # routes, URL state, deep links, sharing
  scripts/             # round scripts + README with run commands
  passed/
    results.md
  failed/
    S0-critical.md
    S1-high.md
    S2-medium.md
    S3-low.md
  evidence/
    gates/             # one log per gate
    TC-<MODULE>-<NNN>/ # per-case screenshots, responses, logs
    DEF-<NNN>/         # reproduction evidence
```

Create both `passed/` and `failed/`. For a severity with no confirmed findings, record that in its file. Map existing project grades in the summary and use the agreed file names. Save redacted evidence or stable authorized references with access conditions. Use relative links across reports.

Name audit files after the areas actually reviewed for the system profile. Add applicable specialist reports such as design, AI evaluation, defensive security, end-to-end, performance, compatibility, and observability. Document excluded review areas and reasons in the coverage matrix. Save generated scripts and run instructions or link to versioned project scripts. Link related review observations to one confirmed finding.

| Output | Content |
| --- | --- |
| `00-summary.md` | Target, system profiles, build, time, environment, scope, sampling, dependencies, release gates and their sources, result, counts, one-line coverage summary, blockers, residual risk, and retest order |
| `01-coverage.md` | Criterion or requirement, platform, role, module, validation layer, method, priority, required flag, expected and actual result, status, and evidence or finding. Include denominator, sampling, and exclusions |
| `02-gaps.md` | `BLOCKED`, `NOT_RUN`, `SKIPPED`, and `N/A` entries, unresolved expectations, variability, and residual risks. Include impact and the next practical check |
| `03-acceptance-checklist.md` | Acceptance IDs, sources, capabilities, roles, flows, end states, side effects, mandatory gates, required evidence, A1–A10 applicability, and cases |
| `04-test-cases.md` | Module index with case counts by priority and status, and the `AC` → `TC` trace with a status rollup |
| `cases/<NN>-<module>.md` | One block per case: fields, preconditions, test data, numbered steps with expected results, end state, cleanup, and per-round results with actual result, provenance, evidence, and defect |
| `05-execution.md` | Script and environment versions, discovery, qualification, positive and negative examples, commands, exit codes, batches, test reports, retries, environment issues, and manual cases |
| `06-regression-scope.md` | Round, candidate, baselines, cumulative and round deltas, fix and dependency map, change → impact → cases, inclusion and exclusion, reused evidence, scope expansion, and defect retest status |
| `07-coverage-analysis.md` | Risk tiers, recommended and gated targets, actual coverage per dimension with denominators, baseline delta, uncovered critical items, weak assertions, measurement limits, and recommendations. See [Coverage analysis](coverage-analysis.md) |
| `audits/<area>.md` | Scope, build, checks, denominator, contract, evidence, confirmed findings, and open leads |
| `passed/results.md` | Passed IDs, safeguard or acceptance criteria, validation layer, observations, evidence, and limitations |
| `failed/S*-*.md` | One section per confirmed defect, linked cases, related instances, and scope searched |

## Check status

| Status | Meaning |
| --- | --- |
| `PASS` | Evidence at the required layer supports a stated expectation |
| `FAIL` | Evidence demonstrates a violation. Mark static findings accordingly and track an independent runtime case when needed |
| `BLOCKED` | Missing environment, access, dependency, acceptance basis, or evidence prevents a decision |
| `NOT_RUN` | Applicable and in scope, awaiting execution this round |
| `SKIPPED` | Intentionally omitted with a recorded reason and coverage impact |
| `N/A` | Inapplicable for a verifiable reason |

Record attempts and variability when a result changes during reruns. Diagnose environment and fixture failures separately. Keep status, layer, and provenance distinct. Report reused evidence separately from newly run cases, with source build and reason. If reporting a pass rate, state the denominator. `PASS / (PASS + FAIL)` measures decided cases only. For supplied findings, distinguish confirmed, disproven, cause corrected, and unverified.

## Defect records

Use stable IDs such as `DEF-001`.

- **Title and classification** include severity, cause category, affected role or surface, build, environment, requirement, and case IDs.
- **Observed behavior and impact** include expected behavior and its source, reachability, impact, reversibility, recurrence, and evidence confidence. Label hypotheses.
- **Reproduction or review** includes synthetic inputs, role alias, prerequisites, minimal ordered steps, observations, and cleanup. For defensive security or static findings, cite source locations, control evidence, and expected protection.
- **Evidence** includes source file and line at the tested revision, test or command, relevant output, time and correlation IDs, or redacted screenshots, state comparisons, logs, and traces. Identify whether evidence is static, runtime, simulated, or from CI. Redact secrets and personal data before archiving.
- **Remediation and retest** includes the change location, desired invariant, related instances, regression assertion, retest conditions, and verified workarounds where available.
- **Fix tracking.** Each fix, partial fix, retest, deferral, or revert appends a row to the defect's fix record. In the same change, it updates `defect-tracker.md` and every other md, csv, or json artifact that lists the defect. See [Report templates](report-templates.md).

## Severity and decision

Apply the project's definitions when specified. Otherwise, use the area-specific defaults in [Access control](access-control.md), [Distributed baseline](distributed-baseline.md), and [Web URLs and routing](web-url-routing.md) for those areas, and the table below for everything else. Assess observable impact, reachability, and reversibility. Track test priority and remediation order separately.

| Level | Default impact |
| --- | --- |
| `S0` Critical | Major irreversible data or monetary loss, sensitive disclosure, or core service outage |
| `S1` High | Core workflow blocked without a viable workaround, major consistency failure, or significant mandatory gate failure |
| `S2` Medium | Limited or recoverable functional, compatibility, performance, or operational defect |
| `S3` Low | Terminology or field-name inconsistency, localized copy or layout defect, or minor maintainability issue with the primary workflow available |

Use `S3` by default for inconsistent terminology or naming alone. Cite the conflicting usages and the agreed name if known. If there is a demonstrated behavioral or compatibility failure, grade that failure by impact. For findings at the same level, order by reachability, reversibility, and scope. Apply explicit project release gates.

- **Pass** requires evidence for every mandatory result and gate and resolution of key blockers and gaps.
- **Fail** applies when a mandatory criterion or gate fails or a confirmed issue meets the project's blocking rules. Confirmed S0/S1 findings or failed critical invariants block by default. Any confirmed unauthorized access to another user's data blocks unless an explicit, authorized waiver covers it.
- **Pending or insufficient evidence** applies when key criteria lack evidence or remain undecided and no blocking failure is already confirmed. Record conditional acceptance only when an authorized waiver covers the risk, conditions, and retest.

Use one sentence for the overall decision and link its evidence and report index.
