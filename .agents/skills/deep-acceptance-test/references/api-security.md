# Interface Contracts and Defensive Security

## Reconcile the published contract and runtime

Identify the contract for the [system profile](system-profiles.md):

| Interface | Contract artifact | Runtime side to compare |
| --- | --- | --- |
| HTTP API | OpenAPI JSON or YAML | Registered routes, middleware, gateway rules |
| GraphQL | SDL schema, persisted queries | Resolvers, directives, authorization |
| gRPC or RPC | `.proto` or IDL files | Service implementations, interceptors |
| Events and webhooks | AsyncAPI, schema registry entries | Producers, consumers, serializers |
| Library or SDK | Exported symbols, type declarations, API reports, documentation | Built package contents and behavior |
| CLI | Help output, documented flags, exit codes, output formats, config schema | Installed binary behavior |
| File or data format | Format specification, sample files, schema | Readers and writers in each supported version |

Obtain or generate the final contract artifact for the candidate build. Record its version or digest, generation command, spec version, and provenance. If the expected artifact is unavailable, record the affected scope as blocked. The steps below use OpenAPI terms. Apply the equivalent concepts for other interfaces.

1. Inventory all in-scope operations. Normalize only documented prefixes and path variables, then match each `METHOD /path` to its implementation. Record undocumented routes, stale operations, duplicate `operationId` values, conflicts, and justified exclusions. Use a structured inventory for complete comparison and document the runtime sample and denominator.
2. Compare method semantics, paths, parameters, defaults, nullability, array encoding, request bodies, content types, response schemas, status codes, errors, pagination, filtering, and sorting. Check the applicable OpenAPI version, inherited and operation-level security, and declared versus implemented access. Check shared schemas and read/write visibility where they affect a client contract.
3. Compare against the published compatibility baseline. Look for removals, renames, narrowed inputs, enum or serialization changes, and altered success or error behavior. Record generated SDK, client, or downstream consumer impact. For libraries, check the change against semantic versioning and the deprecation policy. For contracts covering webhooks, messages, real-time channels, or other protocols, verify versioning, duplicate delivery, correlation, and recovery.
4. Use existing contract tests and ordinary product operations to verify actual behavior, validation, and business boundaries. Cite the contract line or JSON Pointer, route, observed evidence, and client impact. For write operations, verify the idempotency scope, response, and actual side effects.

## Verify defensive controls

Map requirements and threats to checkable protections. Use code and configuration review, dependency inventory, authorization rules, and existing control-test evidence. Inspect enforcement for reads, writes, exports, attachments, background jobs, and secondary paths such as lookup, printing, notifications, and reports. Use synthetic identities for ordinary product paths and permitted policy checks. Review session lifecycle, secrets, parameter binding, validation, output encoding, least privilege, redaction, and required traceability. Evaluate existing scanner findings and false positives, and identify affected dependency versions and remediation.

Cover tenant boundaries, peer resources, elevated roles, and unauthenticated state, as applicable. Verify menu, interface, and data permissions in depth with [Access control](access-control.md). Confirm use of trusted server-side identity. Check that policy responses and post-denial data state satisfy the documented contract, including bulk operations. Inspect how untrusted input is separated from formatting, rendering, query construction, filesystem operations, logs, and templates.

For security findings, cite the protection requirement, source location, reachability evidence, impact, and a defensive regression assertion. Retain redacted evidence. Keep security validation to defensive review, existing control evidence, and ordinary product operations.
