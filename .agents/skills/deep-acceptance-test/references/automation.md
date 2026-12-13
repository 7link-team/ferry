# Test Automation, Debugging, and Execution

## Build reproducible scripts

Map test cases to existing tests, frameworks, assertions, release gates, and gaps. Choose which cases to automate and which to run manually. Reuse the project's runners, fixtures, selectors, CI commands, and report formats. Prioritize business outcomes. For cases requiring manual execution, provide steps that another tester can follow independently. Save round-specific scripts, versions, dependencies, and invocation instructions in `scripts/`, or link to versioned project files. Use isolated data and reference configuration through environment variables.

- Bind each automated test or data row to a stable case ID. Test actual entry points and supported devices. Identify where the runner uses simulated dependencies. Give fixtures unique identities, make them safe to rerun, and support cleanup after failure. Isolate shared resources or schedule them sequentially.
- Assert persistence, cross-client state, and key side effects. Wait for observable conditions with timeouts. Record the clock, seed, or other inputs that affect repeatability. Cap retries and retain failed attempts. A state machine, operation inventory, or other well-defined collection can support independent assertions that automatically include new members.
- Document the actual commands for the full round, a single case, regression subsets, and shards. Freeze scripts, selection, configuration, and data before the recorded run. Apply changes to persistent tests or CI within the task's authorized scope.

## Qualify scripts before the recorded run

1. **Environment and discovery.** Verify the target, dependencies, and fixture data. Check syntax or types when relevant. Inspect test discovery, counts, selected cases, unexpected skips, empty suites, and exit status.
2. **Positive smoke test.** Run representative cases. Check fixtures, selectors, waits, independent expectations, and observed side effects. Repeat with the same inputs and investigate inconsistent outcomes.
3. **Assertion sensitivity.** Introduce a controlled business discrepancy in a temporary fixture, stub output, or isolated copy, such as an incorrect terminal state, duplicate row, or wrong boundary value. Record the positive and negative runs for the same case. Verify that the intended assertion fails for the expected reason. Diagnose unrelated errors, timeouts, and incidental failures in other tests separately. Restore the fixture and rerun the positive case. In an assessment of existing tests, distinguish intended detection, missed defects, and incidental detections. Review security requirements through defensive evidence with protections enabled.
4. **Record the baseline.** Mark scripts ready, manual, or blocked as appropriate. Pin the build, configuration, roles, data or seed, test revision, and selected cases. Keep debugging commands and significant output. Clean up temporary changes in the isolated copy.

## Run and verify

Run the selected smoke checks, then the remaining cases and gates. Group parallel runs by independent data, accounts, queues, and resources. Give performance runs comparable resources. Record commands, exit codes, start and finish, attempts, test reports, and coverage mappings. Collect code coverage per suite on the candidate build where the project supports it, as described in [Coverage analysis](coverage-analysis.md). Diagnose environment and harness failures separately. Rerun affected batches after correcting setup and keep the original observations.

Confirm findings against runtime behavior, generated artifacts, source and call sites, or the baseline. Check for environment and test errors. Group confirmed findings by cause and record the scope searched. If authorized to fix a defect, add an independently derived regression assertion and rerun the original case, related instances, impacted paths, and applicable gates.
