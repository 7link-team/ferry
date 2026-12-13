# Operational Quality and Release Gates

## Performance and capacity

Apply the sections that fit the [system profile](system-profiles.md). For software the project does not operate, such as libraries, CLIs, desktop apps, or firmware, measure startup time, per-call latency, memory and CPU footprint, artifact size, and power or battery use where relevant. Replace service telemetry with the diagnostics users and integrators actually receive.

- Record build, hardware, topology, data volume and distribution, cache state, warm-up and measurement windows, request mix, concurrency or arrival rate, sample size, and dependencies. Capture throughput, errors, latency percentiles, and resource use. Compare relevant user response time, database work, queue lag, and cross-client propagation. Distinguish normal, peak, and sustained load. Set duration, resource ceilings, and stop thresholds.
- Compare like-for-like environments, data, load, and collection methods. Report baseline, measured values, and variability. Apply the project's threshold and method to determine SLO compliance. If the threshold is missing, report the measurement and the unresolved acceptance criterion.
- Localize delay to the client, service, database, queue, or dependencies. Use traces, query plans, lock waits, and CPU, memory, or pool utilization as applicable. Record how the test environment differs from the deployment.

## Recovery and observability

Use existing test controls in isolated environments to verify applicable interruption and recovery scenarios such as restart, dependency timeout, reconnection, delayed callbacks, and repeated jobs. Check recovery time, compensation, manual intervention, backlog, legacy records, and final state. Record evidence from applicable backup restores or rollout recovery drills.

Follow a representative success and an expected application failure through the telemetry.

- Check log structure, level, redaction, and correlation by business, trace, or request ID. Reconcile required actor, time, and outcome with the audit evidence.
- Verify metric names, units, windows, cardinality, and collection scope. Check request rate, errors, duration, saturation, and project-relevant signals such as job failures or queue lag.
- Verify that traces remain linked across entry, service, data, and async boundaries. Confirm diagnostic detail and the sampling behavior for key failures.
- Review alarm thresholds, windows, deduplication, ownership, delivery targets, and recovery conditions. Use rule tests, a sandbox, or attributable historical incidents. Record rule evaluation, notification delivery, and responder handoff separately.

## Release gates

Enumerate applicable gates from CI, project scripts, and release checklists. Expand dependencies in the root and submodules and look for separately configured checks. These can include unit and integration suites, coverage thresholds, supported runtimes and data store engines, dependency review, generation drift, API baselines, migrations, and performance. Record whether evidence came from CI, this round's rerun, static inspection, or a blocked check.

Check frozen artifacts where they exist. Examples include generated fingerprints, schema or migration locks, OpenAPI inventories, query plans, performance budgets, and coverage gates. See [Coverage analysis](coverage-analysis.md). Regenerate in an isolated copy when needed. Distinguish approved compatibility changes from unintended drift. Use measurements or documented cost estimates to support claims about unbounded work, slow queries, pagination, long-running exports, or growing memory and connections. Apply project thresholds for pass or fail.
