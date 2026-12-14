# Case Review

Review the case set before executing it. A weak case set produces a weak acceptance result no matter how carefully it is run. Run the mechanical lint first, then the scored review. Record both in `audits/case-review.md`. Execution starts only when the pass condition holds. Otherwise, fix the cases and review again.

## 1. Mechanical lint

Run `python scripts/lint_cases.py <case files or dirs> --out audits/case-lint.md`. It checks the rules below. It also flags any function point with fewer cases than `--min-per-fp` (default 3) and any module with no smoke cases. It exits 1 while any high-severity issue remains. Review the rules the script cannot judge by hand. Every violation is listed and must be fixed. Lint results do not count toward the score.

| Rule | Severity |
| --- | --- |
| Case ID missing or duplicated | High |
| Title, steps, or expected result empty | High |
| A step without a matching numbered expected result, or step numbers that skip | Medium |
| Priority outside the project's set (default `P0`–`P3`) | Medium |
| An expected result made only of vague words, such as "success", "normal", "correct", or "works", without an observable detail | Medium |
| A negative or exception case whose expected result describes success | Medium |
| No `AC` or function point link | Low |
| A title that does not state the object and the behavior verified | Low |

## 2. Scored review (100 points)

| Dimension | Weight | Checks | Typical deductions |
| --- | --- | --- | --- |
| Completeness | 30 | Every function point, business rule, boundary, exception, field, state transition, and permission row is covered. The [input baseline](input-baseline.md) is met | −5 per uncovered function point, rule, or exception path. −2 per missing boundary. −5 for a missing input or file baseline category |
| Accuracy | 25 | Preconditions are achievable. Steps are unambiguous. Expected results match the requirement text: messages, UI, state, data | −5 for an expected result that contradicts the requirement. −5 for ambiguous steps. −3 for missing test data |
| Effectiveness | 15 | Design techniques are applied. Assertions include what must **not** happen: unchanged data, a disabled button, no duplicate record | −8 when only valid input is tested. −5 when no negative assertions exist |
| Executability | 10 | Data can be constructed. The environment is stated. Steps are reproducible | −5 for data that cannot be built. −3 for an unstated environment |
| Standards | 10 | IDs, titles, priorities, types, and terms follow the templates | −4 for clearly wrong priorities. −2 for inconsistent terms |
| Maintainability | 10 | Cases are atomic and independent. Data is separated from steps | −4 per case that verifies several behaviors. −3 for an unnecessary ordering dependency |

**Grades.** A is 90 or above. B is 75 to 89. C is 60 to 74. D is below 60.

**Pass condition:** no open high-severity issue, and a score of 75 or more.

High-severity review issues:

- An uncovered mandatory `AC` or function point
- An expected result that contradicts the requirement
- A missing exception path that the requirement defines
- A missing format-string, script-injection, malicious-file, or type-spoofing case where the baseline applies
- Lack of atomicity that hides a failure

## 3. Dependencies and flows

- List data and state dependencies between cases, such as "case B needs the record that case A creates". Remove each dependency with fixtures or API setup where possible.
- Group true end-to-end flows as ordered **scenario flows**. They are not penalized for ordering.

## 4. Design-coverage self-check

Report these in `audits/case-review.md`, in the form `n / N`:

| Dimension | Target |
| --- | --- |
| Main and alternative paths of in-scope function points | ≥ 95% |
| Exception paths (at least one per happy-path step) | ≥ 90% |
| Boundaries of bounded fields | 100% |
| Business rules, including combinations and conflicts | 100% |
| Text fields meeting the input baseline | 100% |
| Upload function points meeting the file baseline | 100% |

If a target is not met, either add the missing cases or report the shortfall and its list of missing scenarios. Never publish a coverage table that claims a target the cases do not meet.

## Report layout

`audits/case-review.md` contains:

1. A summary: total cases, the function-point and `AC` totals, the score and grade, and the pass decision.
2. The requirement trace, marking each item fully covered, partly covered, or uncovered.
3. The lint findings.
4. High-severity issues.
5. Medium- and low-severity issues.
6. Missing scenarios, grouped by the [test-point checklist](case-inventory.md).
7. Dependencies and scenario flows.
8. Per-case fixes.
9. Actions and the re-review result.
