# Acceptance Criteria and Test Design

## Start with the core checklist

Derive the full case set with [Case inventory](case-inventory.md). This file supplies the case-design techniques and input boundaries used there.

Give each acceptance criterion an `AC` ID with its source, platform, role, prerequisites, entry, handoffs, final state, feedback, side effects, recovery, and evidence. Identify mandatory criteria, environment needs, and the layer responsible for verification. Check that full workflows have an observable end state, failure recovery, and defined cross-platform handoffs.

Derive checks from features, business rules, boundaries, error paths, and quality expectations. Then cross-check [high-impact patterns](risk-patterns.md) and record verifiable reasons for inapplicability. Required criteria need linked cases and evidence paths. Record missing expectations as unresolved.

## Derive cases

| Method | Apply it |
| --- | --- |
| Equivalence classes | Pick a representative per class. Valid cases may combine conditions. Exercise invalid classes separately when one error could mask another |
| Boundary values | Test both ends, adjacent inside and outside values, and a typical input. State units, precision, and inclusivity |
| Decision tables and combinations | Map roles, states, configuration, and business rule intersections. Record undefined combinations. Explain sampling or pairwise reduction |
| State transitions | Check legal and relevant rejected edges and terminal restrictions. Exercise exit, reentry, cancellation, and recovery at key states. Record exclusions |
| Scenarios | Derive alternative and error flows at every critical step and verify data and handoffs |
| Error guessing | Add reachable races, repeats, locks, network errors, invalid data, dependency timeouts, expired sessions, refresh, or back navigation |

Give every case a separate outcome, including each row of a data-driven test. Version shared fixtures so a case can be reproduced independently. Derive expected results from requirements, contracts, independent calculations, and defined invariants. Treat status codes, snapshots, and coverage metrics as observations with their own scope. Record execution method, priority, layer, and smoke or regression selection.

## Inventory inputs and boundaries

Compare designs, parameters, and implementation to inventory every field occurrence. Include dialogs, searches, pagination, upstream values, hidden parameters, attachments, selections, and rich content. Label editable, filter, read-only, and system inputs. Verify controllable input paths and check display and provenance for read-only fields.

| Type | Representative cases |
| --- | --- |
| Integer | Ends, adjacent values, zero, negatives, missing and null, nonintegers, limits, formats, and overflow |
| Decimal, currency, and measured quantities | Integer and fractional limits, units, smallest unit, excess precision, sign and rounding, accumulation and reconciliation |
| Text | Empty, missing and null, trimming, length limits in bytes or characters, case, ordinary punctuation, Unicode, emoji, and right-to-left text |
| Date and time | Same instant sent with different offsets, display in several client time zones, date-only values near midnight, day and year boundaries, month ends, leap dates, time zones and daylight saving, actual storage limits, and round-trip tests for relevant historical or future dates, including instants after 2038-01-19 |
| Boolean and enum | Supported and undefined values, missing and null, serialization, and old-client compatibility when enums change |
| Collection | Empty, null, single item, limits, order, duplicates, null members, and declared nesting |
| Pagination | First, last, overflow, zero and negative sizes or offsets, empty results, updates during traversal, and deep-page costs |
| File or rich content | Empty, small, actual upper size and above, declared type and filename behavior, duplicate names, interrupted recovery and cleanup |
| Structured payload (JSON, YAML, XML, binary) | Malformed input, unknown and duplicate fields, deep nesting, wrong types, encoding and byte order, size limits, and version markers |
| Identifier, path, or URL | Empty, maximum length, reserved characters, case sensitivity, relative and absolute forms, traversal attempts, and nonexistent targets |
| Range pair | Either end missing, both absent, equal or reversed endpoints, out-of-range endpoints, and maximum span |

Treat concurrency and timing, roles and authorization, and network conditions as workflow-level cases linked to affected inputs. For money, files, concurrency, or permissions with irreversible impact, document the verification and any gaps. Check for missing fields, misclassified inputs, and unexplained exclusions. [Interface contracts and defensive security](api-security.md)
