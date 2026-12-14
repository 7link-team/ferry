# Report Templates

Use these templates for every round. Write headings and prose in the report language. Keep IDs, status codes, severity codes, field keys, and the bold section labels of case blocks in English, exactly as they appear here, so reports can be compared and parsed across rounds. Replace each `<...>` placeholder. Do not delete a required field. If a field does not apply, write `N/A` and the reason.

## Identifiers

| Kind | Format | Rule |
| --- | --- | --- |
| Acceptance criterion | `AC-001` | Stable across rounds. Never renumber |
| Function point | `FP-<MODULE>-001` | Stable. Defined in the case library. See [Case inventory](case-inventory.md) |
| Module code | `AUTH`, `NOTIFY`, `BOARD`, … | 2–8 uppercase letters, defined in the `04-test-cases.md` index |
| Test case | `TC-<MODULE>-001` | Stable across rounds. Retired cases keep their ID with status `N/A` and a reason |
| Defect | `DEF-001` | Unique under the report root. Continue from the highest ID in `defect-tracker.md`. Never restart numbering in a new round. A defect seen again keeps its ID |
| Gate | `GATE-01` | One per project check or suite run |

## Case granularity

- **One case verifies one behavior and has one decisive expected outcome.** Cover a positive path, a rejection, and a boundary as separate cases.
- **A suite or gate run is not a case.** Record `cargo test`, `npm test`, builds, and linters as gates in `05-execution.md`. When an automated test proves a specific behavior, write that behavior as a case and cite the test identifier, such as `path::test_name` or `file › describe › it`.
- **An automated case still lists its steps.** Write the scenario the script performs and the assertions it checks. "Run `script.mjs`" alone is not a case.
- **A data-driven case gets one result line per data row.**
- **Minimum set for each mandatory `AC`:**
  - The main success path
  - Each documented rejection or failure
  - Input boundaries from [Test design](test-design.md)
  - A permission-negative case when there is more than one identity
  - Interruption or retry cases where `A1`, `A3`, or `A6` applies

  The case count follows from the inventory. Do not set a target count.
- **Status is one of `PASS`, `FAIL`, `BLOCKED`, `NOT_RUN`, `SKIPPED`, or `N/A`.** There is no `PARTIAL`. Split a partly verified case into cases that each have one status. Reused evidence is recorded in the `Provenance` field, not as a status.

## `04-test-cases.md`: case index

```markdown
# 04 Test cases

## Modules

| Code | Module | File | Cases | P0 | P1 | P2 | PASS | FAIL | BLOCKED | NOT_RUN | SKIPPED | N/A |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| AUTH | <module name> | [cases/01-auth.md](cases/01-auth.md) | <n> | … |
| **Total** | | | <n> | … |

## AC → TC trace

| AC | Mandatory | Cases | Status rollup |
| --- | --- | --- | --- |
| AC-001 | Yes | TC-AUTH-001, TC-AUTH-002 | PASS |

Mandatory ACs without cases: <none, or a list with reasons>.
```

## `cases/<NN>-<module>.md`: full test cases

Use one file per module or feature area. Write each case as a block, not as a table row.

````markdown
# <NN> <Module name> (`<CODE>`)

Scope: <features covered>. Shared fixtures: <fixture names and versions>.

### TC-AUTH-003 <Behavior in one sentence>

| Field | Value |
| --- | --- |
| AC | AC-007 |
| Function point / test point | FP-AUTH-002 / #6 Permissions |
| Feature | <feature or sub-module name, used as the last level of the export directory path> |
| Priority | P0 / P1 / P2 |
| Type | Functional / Negative / Boundary / Permission / State / Recovery / Compatibility / Performance / UI |
| Layer | Unit / Integration / API / UI / E2E / Static |
| Method | Automated: `<test identifier or script + scenario>` / Manual |
| Interface (API cases) | `<METHOD> <path>`. Key parameters. Expected status and response fields. Omit for non-API cases |
| Risk patterns | A4 |
| Tags | smoke, regression, blocking |

**Preconditions**
- <environment, build, role and account aliases, flags>

**Test data**
- <synthetic records, sizes, boundary values, fixture IDs>

Write titles as the behavior verified, for example "Verify a saved channel keeps its language". Give every step its own numbered expected result. Never use a bare "success" or "works" as an expected result. Name the observable message, state, or data.

**Steps and expected results**

| # | Step | Expected result |
| --- | --- | --- |
| 1 | <action through the real entry point> | <observable result derived from the requirement or contract> |
| 2 | … | … |

**End state and side effects:** <persisted state, events, notifications, counts>

**Cleanup:** <how fixtures are removed or reset>

**Results**

| Round | Build | Status | Actual result | Provenance | Evidence | Defect |
| --- | --- | --- | --- | --- | --- | --- |
| <YYYY-MM-DD> | <commit> | PASS | <what was observed> | New / Reused from <round> | [evidence/TC-AUTH-003/](../evidence/TC-AUTH-003/) | — |
````

## Spreadsheet export

Teams usually execute and track cases in a test-management tool. Export each module's cases with `scripts/export_cases.py`, run through the interpreter, for example `python scripts/export_cases.py`. For each module it writes a full functional workbook and a smoke workbook containing the cases tagged `smoke`. Steps and expected results are numbered to match, as `[1]…` by default.

```bash
python scripts/export_cases.py reports/deep-acceptance/case-library/modules -o reports/deep-acceptance/case-library/exports \
  --labels <team-labels.json> --directory-prefix "<version>|<platform>" --owner <owner>
```

The default columns are title, directory, preconditions, steps, expected results, owner, priority, and type, with the directory written as `<prefix>|<set>|<module>|<feature>`. If the project's import template differs, pass `--columns`, choosing from `id`, `title`, `directory`, `preconditions`, `steps`, `expected`, `owner`, `priority`, `type`, `ac`, `fp`, and `tags`. Pass `--case-type` to export each case's own type. Pass `--labels` with a JSON file to translate headers, set names, type values, and the step-number format into the team's language and import template. Pass `--format csv` when no spreadsheet library is available. The Markdown case files remain the source. Regenerate the exports after every change, and never edit the exports by hand.

## `05-execution.md`: gates and batches

```markdown
# 05 Execution

## Environment
| Item | Value |
| --- | --- |
| Build / commit | <sha or tag> |
| OS, runtime, and tool versions | … |
| Data and dependencies | isolated DB / stubs / sandbox |

## Gates
| Gate | Command | Exit | Totals (pass/fail/skip) | Duration | Log |
| --- | --- | --- | --- | --- | --- |
| GATE-01 | `<command>` | 0 | 1782/0/30 | 6m12s | [log](evidence/gates/GATE-01.log) |

## Batches
| Batch | Cases | Command or procedure | Start–end | Result | Notes |
| --- | --- | --- | --- | --- | --- |

## Script qualification
| Case | Positive run | Controlled-failure run | Restored run | Evidence |
| --- | --- | --- | --- | --- |

## Environment and harness failures
| Attempt | Symptom | Cause | Action | Affects result? |
| --- | --- | --- | --- | --- |
```

## `failed/S<n>-<level>.md`: defects

Write one section per defect. In a file with no defects, write one line saying no confirmed defects at this level were found in this round.

```markdown
## DEF-001 <Short title describing the wrong behavior>

| Field | Value |
| --- | --- |
| Severity | S1 |
| Status | OPEN / IN_PROGRESS / PENDING_VERIFICATION / VERIFIED_FIXED / REOPENED / DEFERRED / NOT_A_DEFECT (see [Defect tracker](#defect-trackermd-fix-tracking-across-rounds)) |
| Fix progress | <e.g. `2/3`: fixed for SQLite and PostgreSQL. MySQL not yet fixed or verified> |
| Cause category | Logic / Data / Permission / Contract / Concurrency / Time / UI / Config / Performance |
| AC / TC | AC-003 / TC-IMPORT-002 |
| Build and environment | <commit>, <env> |
| Reachability | <who can trigger it, and how> |

**Expected** (source: <requirement, contract, or invariant>): <...>

**Actual:** <...>

**Reproduction**
1. <minimal ordered steps with synthetic data>

**Evidence:** <log, screenshot, response, or source link at the tested revision>

**Impact:** <data, users, reversibility, workaround>

**Root cause** (confirmed / suspected): <file:line and explanation>

**Related instances searched:** <scope and results>

**Fix guidance and retest conditions:** <invariant to restore, regression assertion, cases to rerun>

**Fix record** (append rows. Never rewrite the original observation above)
| Date | Status | Change (commit / PR) | Scope fixed | Remaining | Verification (case, build, result) | Next action |
| --- | --- | --- | --- | --- | --- | --- |
| <date> | OPEN | — | — | <all affected paths> | — | <owner / plan> |
```

## `defect-tracker.md`: fix tracking across rounds

Each round folder is a dated snapshot. Fix progress happens later, so keep one tracker at the report root: `reports/deep-acceptance/defect-tracker.md`. It is the single source of truth for the current state of every defect. A machine-readable copy such as `defect-tracker.csv` is optional. If one exists, it must be generated from the same data, or updated in the same change, so the two never disagree.

```markdown
# Defect tracker

Last updated: <YYYY-MM-DD HH:mm, UTC offset> by <round or fix commit>

| DEF | Title | Severity | Status | Fix progress | Found in | Fix (commit / PR) | Verified in | Remaining / next action |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| DEF-001 | <title> | S1 | PENDING_VERIFICATION | 2/3 engines | [round](2026-12-12_105443-x/failed/S1-high.md#def-001-...) | <sha> | — | MySQL retest |

Open by severity: S0 <n> · S1 <n> · S2 <n> · S3 <n>
```

| Status | Meaning | Required evidence |
| --- | --- | --- |
| `OPEN` | Confirmed and not yet being fixed | Defect record |
| `IN_PROGRESS` | A fix is underway or partly merged | Fix progress lists what is done and what remains |
| `PENDING_VERIFICATION` | A fix exists for the whole stated scope but has not been retested on a candidate build | Commit or PR. Retest cases named |
| `VERIFIED_FIXED` | A retest on a named build passed for the whole scope, including related instances and regression cases | Retest round, build, case results |
| `REOPENED` | Seen again after a fix, or the fix was incomplete | New evidence and the build where it was seen |
| `DEFERRED` | Knowingly left open by an authorized decision | Approver, reason, risk, target version or date |
| `NOT_A_DEFECT` | Disproven, duplicate, or working as specified | Reason, plus the surviving `DEF` ID for duplicates |

**Sync rule.** Whenever a fix is made, merged, retested, deferred, or reverted, update all of these in the same change:

1. The tracker row: status, fix progress, fix commit, verification, and next action.
2. A new row in the defect's **Fix record** in the round where it was found. Append only. Never edit the original observation.
3. Every other artifact that lists the defect, in any format: md, csv, json, a spreadsheet, or a summary table. If a project issue tracker is linked, record its ID, and update it only when authorized.

A partial fix is `IN_PROGRESS`, never `VERIFIED_FIXED`. Spell out which paths, engines, platforms, or instances are done and which remain. A defect becomes `VERIFIED_FIXED` only through a retest round. Writing the fix code alone does not make it verified.

## `audits/<area>.md`: specialist audits

```markdown
# Audit: <area>

| Item | Value |
| --- | --- |
| Scope and baseline | <modules, contracts, commit> |
| Method | <static review, tests, tools, sample> |
| Inventory and denominator | <n operations / fields / cells, with the source> |

## Checks
| ID | Check | Status | Evidence | Case / Defect |
| --- | --- | --- | --- | --- |
| <AREA>-01 | <what was verified> | PASS | <link> | TC-… / DEF-… |

## Findings
<links to DEF entries. Leads that are not confirmed are listed separately as open leads>

## Limits
<what was not reviewed, and why>
```

## `00-summary.md`: summary

```markdown
# 00 Summary: <target> <version>

**Decision: <GO / NO-GO / INSUFFICIENT EVIDENCE>.** <one sentence with the main reason>

| Item | Value |
| --- | --- |
| Candidate | <commit / tag / artifact digest> |
| Baseline | <compared build or report> |
| System profiles | <profiles> |
| Environment | <OS, time zone, data, isolation> |
| Round type | Full / Incremental / Defect retest / Final acceptance |

## Counts
| | Total | PASS | FAIL | BLOCKED | NOT_RUN | SKIPPED | N/A |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Cases (all) | | | | | | | |
| Cases (P0) | | | | | | | |
| Mandatory ACs | | | | | | | |

| Defects | S0 | S1 | S2 | S3 |
| --- | --- | --- | --- | --- |
| Open | | | | |

Coverage: <one line from 07-coverage-analysis.md>.

## Release blockers
1. <blocker → AC/DEF → what clears it>

## Results by area
| Area | Status | Key evidence |
| --- | --- | --- |

## Residual risk and next steps

## Index
<links to 01–07, cases/, audits/, failed/, passed/, evidence/>
```

## `passed/results.md`

List passed case IDs grouped by module. For each case, give a one-line observation and a link to the case block. Do not repeat the steps.

## Evidence layout

Also create or update `defect-tracker.md` at the report root in every round. See above.

```text
evidence/
  gates/GATE-01.log
  TC-AUTH-003/            # screenshots, responses, logs for that case
  DEF-001/                # reproduction evidence
```

Keep evidence inside the report folder. If evidence is too large or too sensitive to archive there, record its external location, a digest, its retention period, and the conditions for accessing it. Do not leave the only copy in a temporary directory.
