# Code, Architecture, and Data

## Code and architecture review

- Follow the live entry point and configuration through validation, domain rules, data changes, events, and error conversion. Compare with a validated baseline to identify regressions. For broad audits, inventory entry points, modules, dependencies, build targets, and tests. Prioritize core workflows, boundaries, high-churn code, complex modules, and coverage gaps. For relevant dependencies, note the locked version, maintenance, license, transitive reach, and alternatives.
- Check semantics across success and failure. Focus on error propagation, cancellation, timeouts, concurrent state, resource cleanup, graceful degradation, retry limits, transaction boundaries, and compatibility. For recurring defects, state the invariant and record the instances checked.
- Review design principles and patterns with [Design principles and patterns](design-principles.md). Review cluster, ID, and time handling with [Distributed baseline](distributed-baseline.md).
- Assess boundaries, reuse, naming, and comments through their effect on behavior or maintenance. Examples include a dependency cycle blocking an isolated test, duplicated calculations producing different results, writes that bypass module ownership, and comments giving incorrect instructions. Apply project-defined checks where relevant. Framework and language conventions are chosen by the project.
- Run applicable project checks, unit tests, and integration tests. Verify that important assertions cover outcomes and side effects. Use coverage to find blind spots and analyze it by risk tier as described in [Coverage analysis](coverage-analysis.md). Record commands, exit codes, case identifiers, and relevant output.
- For atomic writes, review affected-row checks, locks and leases, clocks, compare-and-set operations, and races. For distributed writes, review transaction boundaries, timeouts, compensation, and the gap between local persistence and event delivery. Check path handling, case sensitivity, permissions, temporary directories, line endings, time zones, and runtime differences where supported platforms vary.

## Data stores and data behavior

Apply this section to whatever holds state for the [system profile](system-profiles.md): relational or document databases, key-value stores, caches, search indexes, object storage, local files, configuration files, device storage, or event logs. Translate schema, query, and transaction terms to the store's own model.

| Area | Evidence to collect |
| --- | --- |
| Schema and migrations | Compare the data contract, DDL or schema definitions, migrations, ORM or serializer mappings, file formats, and target engine. Verify keys, uniqueness, nullability, defaults, permitted values, and collation where behavior depends on them. Build fixtures in the old format and verify read/write behavior, backfills, and the documented recovery path. |
| Data lifecycle | Verify required traceability, deletion, retention, and recovery as observable behavior. Accept the framework's storage and naming conventions. Check whether the operation can be traced and whether stored records reach the required lifecycle state. |
| Query correctness | Verify NULL semantics, join cardinality, aggregates, stable ordering, pagination, filters, and scope. Inspect generated queries and bound parameters. Check numeric precision, rounding, and time-boundary behavior against the project's defined rules. |
| Pipelines and derived data | Reconcile source and target counts, checksums, and aggregates. Verify late, duplicate, and out-of-order records, schema drift, backfills, reruns, and freshness against the data contract |
| Concurrent writes | Verify rollback, concurrent uniqueness, isolation, deadlock handling, optimistic locking, retries, and documented partial success. Reconcile the resulting synthetic data in the target engine. |
| Query cost | Use representative cardinality and parameter distributions to compare plans, time, scanned rows, sorting, lock waits, index use, N+1 calls, deep pagination, and cold/warm runs. Quantify the regression against the relevant baseline. |

Check execution semantics before collecting a plan. Some query-plan commands actually execute the statement. Use an isolated, resettable database for checks with side effects. Review defensive query and access controls as described in [Interface contracts and defensive security](api-security.md).

For multiple engines or dialects, verify behavior in each supported engine relevant to the change. Use populated, empty, and NULL fixtures to exercise predicate behavior. Check conversions, affected-row semantics, fixed-width padding, collation, and target column ranges. Verify input validation separately from write-and-read-back results.

## Naming consistency within a project

Compare names for the same concept within a shared contract, schema family, or API surface. For example, unexplained use of both `created_by` and `creator_id` for the same actor in one contract is an inconsistency. Check field semantics and documented mappings first. Framework mappings, supported legacy aliases, and distinct concepts can legitimately use different names.

Classify terminology and naming inconsistencies as low severity (`S3` by default). If evidence shows a separate behavioral or compatibility failure, classify that failure by its actual impact. [Reporting](reporting.md)
