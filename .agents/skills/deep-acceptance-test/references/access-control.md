# Access Control: Menu, Interface, and Data Permissions

Apply this reference whenever the system has more than one identity, role, tenant, or privilege level. The permission model may be RBAC, ABAC, ReBAC, ACLs, or custom rules. Express every check as subject × resource × action → expected outcome. Derive the expected outcome from the permission requirements and configuration, never from what the implementation returns.

## Core invariant: no unauthorized access to another user's data

No identity may read, infer, change, delete, export, or act on data outside its granted scope. This applies through any entry point, menu, interface, file URL, or side channel.

- **Horizontal violation.** The caller has the same role as the data owner but a different identity, unit, or tenant. For example, user B opens a record owned by user A by changing an ID.
- **Vertical violation.** A lower privilege reaches a higher privilege's action or data. For example, a member calls an administrator's operation.

Register this as a mandatory `AC` for every system that has more than one identity. It is never sampled away, waived by default, or marked `N/A` without a verifiable reason, such as a single-user system. Every confirmed violation is a release blocker, unless the project has an explicit, authorized waiver.

**Minimum A/B swap test.** Apply this to every operation that takes a record, file, or owner identifier:

1. Create two identities with the **same role** in the same unit, plus one in a different unit and one in a different tenant.
2. Have identity A create or own records, files, and attachments of each scoped type.
3. As identity B, run every read and write operation using A's identifiers. Cover path IDs, query parameters, body fields, file URLs, nested relations, and bulk ID lists.
4. Expect a denial or a filtered result according to the existence policy. Confirm that A's data is unchanged and does not appear in any of B's outputs.
5. Repeat for the cross-unit and cross-tenant identities. Then repeat with a lower-privileged identity against administrator operations.

Test three layers separately. A pass in one layer is not evidence for another.

| Layer | Question | Typical failure |
| --- | --- | --- |
| Menu and UI (menus, pages, routes, buttons, fields) | Does each identity see and operate only the entry points it is granted? | A hidden page opens by direct URL. A button is shown but the operation is denied. Navigation is stale after a role change |
| Interface (APIs, RPCs, commands, jobs, events) | Does every operation enforce authentication and the required permission on the trusted side? | The UI hides an action but the API accepts it. A new endpoint has no permission rule. An internal endpoint is exposed |
| Data (rows, fields, objects, files) | Can a permitted operation return or change only the records and fields in the caller's scope? | An ID in the path reads another scope's record (IDOR or BOLA). An export or aggregate includes records outside the caller's scope |

**Data permissions need the most depth.** Interface checks usually stop at "allowed or denied." Data permission failures hide inside allowed operations that return the wrong records.

## Build the permission matrix

1. **Inventory the subjects.** List the roles, permission sets, organizational scopes, tenants, and special identities for the system. Organizational scopes include department, team, region, and project. Special identities include unauthenticated users, disabled or expired accounts, super administrators, service and system accounts, delegated or impersonating users, temporary grants, and users holding several roles. State the project's rule for combining multiple roles, for example union or most-restrictive.
2. **Inventory the resources and actions.** Start from the menu or route configuration and the interface contract inventory in [Interface contracts and defensive security](api-security.md). Include list, detail, create, update, delete, bulk actions, import, export, download, print, share, approve, and any custom actions.
3. **Define the expected outcome for each cell.** Each cell is one of:
   - `ALLOW`
   - `DENY`, with the documented status or behavior
   - `FILTERED`, with the expected record set
   - `MASKED`, with the expected field set
   - `UNDEFINED`

   Record `UNDEFINED` cells as gaps in the requirements. Do not guess an answer for them.
4. **Save the matrix** in `audits/access-control.md`. Link its cells to `AC` and `TC` IDs. Use the matrix as the denominator for permission coverage.

## Menu and UI permissions

- Compare the menu tree, routes, buttons, and editable fields that each identity receives against the configuration. Include nested menus, tabs, context menus, bulk-action bars, and mobile or desktop variants.
- Open every hidden page, route, and deep link directly. Replay hidden actions from browser tools or a recorded request. The back end must deny them. Hiding them in the front end is not a control.
- Check field-level UI behavior: hidden, read-only, masked, and editable. Check it in forms, detail views, list columns, inline editing, and copy or export buttons.
- Change a user's role or scope while the user is logged in. Record when the menu, cached permissions, and open pages reflect the change, and compare that with the documented propagation rule.
- Report a mismatch between UI and API in both directions:
  - **The menu shows an action but the API denies it.** This is a usability defect.
  - **The menu hides an action but the API allows it.** This is an interface-permission failure. Grade it by data impact.

## Interface permissions

- Map every operation in the contract inventory to its permission rule. Flag operations that have no rule. New endpoints should deny by default unless the project documents otherwise.
- For each operation, run these identities:
  - Unauthenticated
  - Authenticated without the permission
  - Granted the permission
  - Granted a lower adjacent permission, such as read instead of write
  - A disabled or revoked account using a token issued before the change
- Cover secondary channels: batch and bulk endpoints, import and export, file download URLs, GraphQL fields and nested resolvers, WebSocket and server-sent event subscriptions, webhooks, admin, debug, health, and internal endpoints, scheduled jobs triggered on demand, and older API versions that are still routed.
- Verify that identity, tenant, and role come from the trusted session or token, not from request parameters, headers, or the body the client controls.
- Check denial behavior against the contract: status code, error body, and the existence policy (for example, 404 instead of 403 to hide existence). Check that the system state is unchanged after a denial.

## Data permissions

### Scope types to verify

Verify every scope type the project defines. Common types include:

- Own records only
- Own team or department
- Department and its descendants
- Specified departments or a custom set
- Region, project, or account assignment
- Whole tenant
- All data (platform administrator)
- Field-level: visible, masked, editable, or write-once

### Seed scope-revealing fixtures

Create synthetic records whose visibility is known in advance. Give each record a unique marker so that a leak can be identified from any output. For each scope under test, seed at least:

- A record owned by the caller
- A peer's record in the same unit
- A record in a child unit and in a grandchild unit
- A record in a sibling unit and in the parent unit
- A record in another tenant
- A record with a null or unassigned owner or unit
- Records in edge states: soft-deleted, archived, transferred between units, or created before a rule change
- Records shared explicitly with the caller and records whose share was revoked

Compute the expected visible ID set for each identity from the fixture definition and the scope rules. Do this independently of the system.

### Cover every read path

A data-scope filter that works in the main list often fails elsewhere. For each scope type, check these paths:

| Path | What to compare |
| --- | --- |
| List and search | Returned IDs equal the expected set, across all pages. Check total counts, filters, sorting by restricted fields, and full-text search |
| Detail by ID | Each out-of-scope ID is denied according to the existence policy. Test sequential, guessed, and leaked IDs (IDOR or BOLA) |
| Related and nested data | Included or expanded relations, child collections, and joined fields do not pull in out-of-scope records |
| Aggregates and dashboards | Counts, sums, charts, and report totals are computed only from permitted rows. Compare against the independent expected set |
| Lookups and options | Dropdowns, autocomplete, pickers, and reference-selection dialogs list only permitted records |
| Export, print, and download | Files contain only permitted rows and unmasked fields. Check file and attachment URLs for direct access without a session or from another identity |
| Notifications and messages | Emails, in-app messages, push notifications, and webhooks do not disclose out-of-scope data |
| Caches and indexes | Cache keys and search indexes include the scope. One user's cached result is never served to another |
| Background work | Jobs, reports, and sync tasks that run as a system identity apply the initiating user's scope where the requirements say they should |
| Logs, errors, and audit views | Error messages, validation responses, and audit-log viewers do not reveal restricted records or fields |

### Cover every write path

- **Create.** Try creating a record in another unit or tenant by supplying its owner, unit, or tenant ID.
- **Update.** Edit an out-of-scope record by ID. Try moving an in-scope record into another scope. Try changing protected fields, such as owner, tenant, status, or computed amounts, through mass assignment.
- **Bulk operations.** Submit a mixture of in-scope and out-of-scope IDs. Verify the documented behavior, whether all-or-nothing rejection or partial success, and confirm that no out-of-scope record changed.
- **Import, delete, restore, approve, and transfer.** Check each against both the source scope and the target scope.

### Verify dynamic changes

Change these while sessions remain active:

- The user's role
- The user's department or unit, including moving between branches of the hierarchy
- The organization hierarchy itself
- The account status: disabled, expired, or deleted
- Delegation and temporary grants, including their expiry
- Record ownership transfers when a user leaves or is deactivated

Measure when each change takes effect for menus, interfaces, data scope, caches, and issued tokens. Compare that with the documented rule. Verify how historical records behave after each change.

### Review the enforcement code

- Find where scope is enforced: a central filter, interceptor, policy engine, row-level security, or repository layer. Then list the paths that bypass it, such as raw or native queries, report SQL, batch jobs, data exports, search engines, caches, and direct object storage.
- Check that every query on a scoped entity passes through the enforcement point, or that it is documented as exempt.
- Check for scope values taken from the client and for missing default-deny rules.
- Check that a permission annotation or rule exists on every new operation.
- Use static search as a source of leads. Confirm each bypass by running the scope-revealing fixtures.

## Automate the matrix

Run each operation under each identity and compare the result with the expected cell. Compare the actual record IDs and fields against the expected set, not just the counts. Keep the expected sets in versioned fixtures so the suite can be reused for regression. Changes to permission configuration, the hierarchy, a shared query layer, or authentication middleware trigger an access-control regression in [Release and regression scope](release-regression.md).

## Report and grade

In `audits/access-control.md`, report:

- The permission matrix, with each cell showing its expected outcome, actual outcome, and evidence
- The scope types multiplied by the read and write paths covered
- The identities and fixtures used
- The dynamic-change results
- The enforcement bypasses found

Report matrix coverage with denominators in [Coverage analysis](coverage-analysis.md).

Any confirmed violation of the core invariant blocks release. Default severities apply when the project defines none:

| Finding | Default |
| --- | --- |
| Cross-tenant read or write, unauthenticated access to protected data, privilege escalation to an administrator, or unauthorized write to sensitive data | `S0` |
| Reading or changing out-of-scope records within a tenant, unmasked sensitive fields, aggregates or exports that leak restricted data, or revoked access that still works past the documented window | `S1` |
| An interface that allows an action the UI hides, where the data impact is limited. A scope applied inconsistently to non-sensitive data | `S2` |
| A visible menu or button whose action is correctly denied, or a stale but harmless navigation state | `S3` |

Grade by the actual data exposed and its sensitivity. A leaked count can be `S1` when the count itself is sensitive.
