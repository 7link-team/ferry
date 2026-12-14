# Production Readiness and Stable Release

Use when the user asks whether a candidate can move from a prerelease channel to stable, reach 1.0 or GA, or be used in production. Assess the candidate build and apply the [evidence reuse rules](release-regression.md) to prior results.

## Decide readiness

Confirm the project's versioning scheme, channels, support period, and compatibility promises. Record undefined commitments as open decisions. For each applicable dimension, assign met, partially met, unmet, or undecided, and link evidence or a gap. Apply the project's blocking criteria. Recommend the supported release path with reasons, remaining work, and exit conditions.

| Dimension | Review | Examples of blockers |
| --- | --- | --- |
| Compatibility | Stable interfaces, configuration and storage formats, component protocols, deprecation, mixed versions, and old clients | Unresolved breaking behavior in a promised interface or an upgrade sequence that breaks supported clients |
| Upgrade and data | Upgrade from supported deployed versions using realistic records, migration and stated recovery path, backup restore, export and retention | Only clean installations tested or a data migration with no verified recovery |
| Core workflow and stability | Candidate-build workflows from real entry points, open severity-ranked defects, known workarounds, feature flags, and CI instability | Core workflow failure, open blocking defects, or recurring unexplained CI failures |
| Security controls | Authentication, authorization, isolation, secrets, dependencies, required signing, and reporting channels | Unresolved critical dependency risk or required protection missing |
| Distributed baseline (services, workers, pipelines) | Multi-instance operation, single execution of jobs, distributed locks, dynamic worker IDs, Snowflake uniqueness, string IDs in APIs, and UTC end to end. See [Distributed baseline](distributed-baseline.md) | Works on only one instance, duplicate IDs, or time shifts between layers |
| Operations | SLO, monitoring, alert delivery, recovery, capacity, observability, and runbooks | Required alerts or recovery unverified, or capacity evidence missing |
| Release engineering | Reproducible artifacts, checksums or required signatures, release notes, release channels, updater behavior, and rollback | Prerelease artifacts reach stable users or distribution rollback is unavailable where required |
| Documentation and support | Installation, upgrades, operations, restore, supported platforms, support dates, and issue channels | Documented support contradicts test evidence |
| Licensing and compliance | Intended use, dependency licenses and notices, and relevant data processing requirements | A license or compliance requirement conflicts with the intended release |

Identify the commit, artifact digest, CI run, and relevant observations. Add a readiness section to `00-summary.md` with results, blockers, open decisions, and exit criteria. Record the corresponding checks and gaps in the coverage and gaps reports. Distinguish engineering readiness from product commitments that remain undecided.
