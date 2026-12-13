# Distributed Baseline: Clustering, Snowflake IDs, and Unified Time

This reference describes the default engineering baseline for anything that runs as a service, worker, pipeline, or event consumer. Register each applicable item as a mandatory `AC`. A project decision record or explicit project standard overrides a default. Record the override and its source. For legacy systems being modernized, accept a documented transitional design that has a migration plan instead of the target design. For libraries, CLIs, desktop apps, and firmware, apply only the time rules that are relevant.

## 1. Cluster readiness

The system must run correctly with two or more instances behind a load balancer, with no sticky sessions required unless they are documented.

| Area | Requirement | How to verify |
| --- | --- | --- |
| Stateless instances | Sessions, login state, upload progress, and workflow state live in shared storage, not in process memory or local disk | Run at least two instances. Alternate requests across them, and kill one in the middle of a workflow |
| Shared files | Uploads and generated files go to shared or object storage | Upload through instance A. Download through instance B |
| Local caches | Every in-process cache has a defined invalidation path across instances, or a TTL short enough to bound inconsistency | Update data on A. Read from B within the documented window |
| Scheduled jobs | Each job runs exactly once per trigger across the cluster, through a distributed scheduler or lock | Start several instances. Count executions and side effects per trigger |
| Concurrency control | Cross-instance mutual exclusion uses a distributed lock or database constraints, not language-level locks | Run concurrent conflicting writes through different instances |
| Configuration | Configuration is centralized or identical across instances. Instance-specific values come from the environment | Compare effective configuration across instances |
| Lifecycle | Health and readiness checks exist. Graceful shutdown drains in-flight work and releases locks and worker IDs | Do a rolling restart under load. Check for errors, duplicate work, and leaked leases |
| Distributed transactions | Cross-service consistency uses a transactional outbox, saga, or compensation with idempotent consumers | Kill an instance between the local commit and event publishing |

## 2. Snowflake IDs with dynamic worker IDs

Primary and business identifiers of distributed entities use Snowflake-style 64-bit IDs. Worker IDs are assigned dynamically through a distributed lock or lease. They must not be hard-coded per host, and database auto-increment must not be used for these entities. Verify each layer of this chain:

```text
distributed lock / lease  ->  dynamic worker ID allocation  ->  Snowflake generator  ->  storage, API, and client handling
```

### 2.1 Distributed lock

The lock may be built on Redis, ZooKeeper, etcd, a database, or the platform's coordinator. Verify:

- **Ownership.** Each holder sets a unique owner token. Release and renewal compare the token and act atomically, for example with compare-and-delete, so one holder never releases another holder's lock.
- **Expiry.** Each lock has a TTL. Long holders renew it with a watchdog or heartbeat. If renewal fails, the holder stops the protected work.
- **Fencing.** Where a stale holder could still write after expiry, writes carry a fencing token or version that storage checks.
- **Acquisition.** Acquisition has a timeout and bounded retries with backoff. The documented behavior covers reentrancy and fairness.
- **Coordinator failure.** Verify the documented behavior when the lock service fails over, loses its connection, or partitions.

### 2.2 Worker ID allocation

- On startup, each instance acquires a free worker ID (and a datacenter ID, if used) from the pool under a lease. It renews the lease by heartbeat and releases the lease on graceful shutdown.
- An expired worker ID is reused only after a safety delay longer than the lease TTL plus the maximum tolerated clock skew. A replacement must never generate IDs inside the old holder's time window.
- If an instance loses its lease and cannot renew it, it stops generating IDs before another instance can take over that worker ID.
- The pool size matches the bit layout, for example 10 bits for 1,024 workers. Pool exhaustion fails fast with a clear error and an alert. It must not fall back to a default or duplicate ID.
- Allocation is recorded with the instance identity and times, so collisions can be investigated.

### 2.3 Generator

- **Bit layout.** The layout is documented, typically 1 sign bit, 41 timestamp bits, 10 worker bits, and 12 sequence bits. The custom epoch is documented, along with the year the timestamp bits run out.
- **Sequence overflow.** When the sequence overflows within one millisecond, the generator waits for the next millisecond and does not wrap around.
- **Clock rollback.** The generator detects backward clock movement and applies a documented policy. Acceptable policies are to wait if the rollback is small, refuse and alert if it is large, or use reserved bits. It never issues a timestamp lower than the last one it issued.
- **Monotonicity.** IDs are monotonic per worker. Only rough time ordering holds across workers. Business logic that sorts or paginates by ID does not assume strict global ordering.

### 2.4 Uniqueness test

Run N instances, at least 3, each with M concurrent threads, for a sustained period. Include restarts, lease expiry and takeover, and an injected clock rollback in an isolated environment. Collect every ID generated. Assert zero duplicates, valid bit fields, correct worker attribution, and correct behavior when the sequence overflows. Record N, M, the duration, and the total number of IDs.

### 2.5 Storage, API, and clients

- **Database.** Columns are `BIGINT` or the engine's 64-bit equivalent, with no truncation in ORM mappings, caches, search indexes, or message schemas.
- **API.** JSON APIs serialize 64-bit IDs as **strings**. JavaScript `Number` loses precision above 2^53. Check the contract types, such as `type: string` in OpenAPI, request parsing of string IDs, and every client. Front-end code must never convert these IDs to numbers.
- **Exports.** Spreadsheet exports format IDs as text so the spreadsheet does not round them or switch to scientific notation.
- **Security.** Snowflake IDs are predictable and are not secrets. Access to records by ID still requires the checks in [Access control](access-control.md).
- **Legacy.** In legacy systems that still use auto-increment or UUIDs, verify the documented mapping or migration, and verify that old and new IDs do not collide.

## 3. Unified time zone

**Default: use UTC end to end.** Store, process, transmit, log, and schedule in UTC. Convert to the viewer's local time zone, or to a declared business time zone, only at the presentation edge. **Legacy exception:** a modernized legacy system may keep one documented internal time zone. That zone must be applied consistently at every layer, every API timestamp must carry an explicit offset, and a migration plan must exist.

| Layer | Requirement | How to verify |
| --- | --- | --- |
| Database | Server and session time zones are UTC, or the column type stores an absolute instant, such as `timestamptz`. Default values like `NOW()` produce UTC | Inspect server, session, and driver settings. Insert through the application and read back raw values |
| Driver and ORM | The connection time zone is set explicitly. No implicit conversion happens through the host's default zone | Run the application with the host and runtime time zone set to a non-UTC zone, for example `TZ=Asia/Shanghai` or `America/New_York`. Stored values must not change |
| Back end | The process uses UTC, or code never relies on the default zone. Time comes from an injectable clock. Calculations use instant types | Search for calls to the default time zone or local-date APIs in business code. Run tests under several `TZ` values |
| API | Timestamps are ISO 8601 with `Z` or an explicit offset, or epoch milliseconds, as documented in the contract. Requests that carry offsets are accepted and normalized | Send the same instant with different offsets. Expect identical stored results |
| Front end | The client converts UTC to the user's local or selected zone for display, and converts input back to UTC before sending. It shows the zone where ambiguity matters | Use browsers or devices set to UTC+8, UTC−5 with DST, UTC+5:45, and UTC+14. Compare the displayed values and the submitted payloads |
| Date-only and business dates | Birthdays, due dates, and business or accounting dates are stored as dates without a time zone. The time zone that defines "today" is documented | Create records near midnight in several zones. The date must not shift by a day |
| Day-based reports and queries | Day, week, and month boundaries are computed in a declared zone, either the user's or the business's, then converted to UTC ranges | Query "today" and "this month" from different zones and compare with independently computed ranges |
| Scheduling | Cron and timer zones are explicit. DST gaps and repeated hours have defined behavior | Simulate schedules across the DST start and end dates |
| Logs, events, and audit | Timestamps are recorded in UTC with full precision across services | Correlate one request across services and check that the times are in order |

Connect these checks to [Risk patterns](risk-patterns.md) `A10` and the date and time input cases in [Test design](test-design.md).

## Report

Record the results in `audits/distributed.md`, with one subsection each for cluster readiness, distributed locks and worker IDs, the Snowflake generator, and time zones. List each requirement with its evidence. Default severities apply when the project defines none:

- **`S0`**: duplicate IDs, or a lock that allows concurrent conflicting writes to money or core data.
- **`S1`**:
  - IDs truncated by JavaScript or Excel in a core workflow
  - Jobs that run more than once with side effects
  - Times stored as host-local values and shifted between layers
- **`S2`**:
  - Missing clock-rollback handling
  - Missing lease renewal
  - Display-only time zone errors
- **`S3`**: inconsistent timestamp formats that cause no wrong value.

Missing cluster readiness or an undocumented deviation from the baseline is an unmet mandatory `AC` for production readiness.
