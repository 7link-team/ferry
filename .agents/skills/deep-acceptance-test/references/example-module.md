# Worked Example: One Module from Inventory to Export

This example shows the expected depth and format for one ordinary module. Match its density. A module of similar size that produces far fewer cases has skipped an inventory or a checklist row. The module is fictional and deliberately generic: a **Records** module in a multi-user web application.

## Requirement summary (input)

- **Roles.** Admin (all actions), Editor (create, edit, change status, and export own and team records), Viewer (read team records). Data scope is the team.
- **Fields.**

  | Field | Rules |
  | --- | --- |
  | Name | Required. 1–100 characters. Trimmed. Unique per team |
  | Category | Enum: A, B, C. Default A |
  | Amount | Decimal, 0.00–1,000,000.00, two decimal places |
  | Due date | Date only, optional, today or later |
  | Attachment | Optional. PDF, PNG, or JPG. 10 MB or less |

- **Lifecycle.** Draft → Active → Archived. Archived records are read-only. Delete is a soft delete, and an Admin can restore a deleted record within 30 days.
- **List.** Search by name. Filter by category and status. Sort by name, amount, or due date. Page size 20. CSV export of the current filter. CSV import of up to 1,000 rows.

## 1. Inventory excerpt

| Inventory | Item | FP |
| --- | --- | --- |
| Pages | `/records`: search box, category filter, status filter, sort headers, pager, New, Export, Import | FP-REC-001, 002, 003, 008, 009 |
| Pages | `/records/{id}`: fields, Edit, Activate, Archive, Delete, attachment link | FP-REC-004 to 007, 010 |
| Interfaces | `GET /records`, `POST /records`, `GET/PATCH/DELETE /records/{id}`, `POST /records/{id}/status`, `POST /records/{id}/restore`, `POST/GET /records/{id}/attachment`, `GET /records/export`, `POST /records/import` | All |
| Code entry points | Records controller (9 handlers), purge job for deleted records, import worker | FP-REC-005, 009 |
| Data and states | Record × create, read, update, delete, restore, export, import. Draft→Active, Active→Archived, illegal Draft→Archived and Archived→Active | FP-REC-003 to 006, 008, 009 |
| Permissions | 3 roles × 10 actions × own, team, and other-team scope | All |

**Reconciliation.** `POST /records/{id}/restore` has no button on the page. It appears only in an admin menu that was missing from the first inventory pass, so it was added to FP-REC-005. The purge job had no requirement for how long it keeps a restorable record, so it was logged in `02-gaps.md`.

## 2. Function points and case counts

| FP | Function point | Tier | Cases |
| --- | --- | --- | --- |
| FP-REC-001 | List and paginate | T2 | 8 |
| FP-REC-002 | Search, filter, and sort with URL state | T2 | 12 |
| FP-REC-003 | Create a record | T1 | 18 |
| FP-REC-004 | Edit a record | T1 | 12 |
| FP-REC-005 | Delete and restore | T1 | 9 |
| FP-REC-006 | Change status | T1 | 8 |
| FP-REC-007 | Upload and download an attachment | T2 | 11 |
| FP-REC-008 | Export CSV | T2 | 7 |
| FP-REC-009 | Import CSV | T2 | 10 |
| FP-REC-010 | Detail view and deep link | T2 | 6 |
| **Total** | | | **101** (smoke: 10) |

## 3. Test-point checklist for FP-REC-003, Create a record

| # | Test point | Cases or `N/A` reason |
| --- | --- | --- |
| 1 | Main success path | TC-REC-021 (smoke) |
| 2 | Alternative paths | TC-REC-022 (create with all optional fields), TC-REC-023 (create from the empty-list call to action) |
| 3 | Input fields | Name: TC-REC-024 (1 and 100 characters), TC-REC-025 (0 and 101 characters, whitespace only). Amount: TC-REC-026 (0.00, 1,000,000.00, 1,000,000.01, −0.01, three decimal places). Due date: TC-REC-027 (yesterday, today, 2040-01-01) |
| 3 | Input baseline (Name) | TC-REC-028 (emoji and special symbols), TC-REC-029 (format strings), TC-REC-030 (script injection), TC-REC-031 (query, command, and path injection) |
| 4 | Combinations and rules | TC-REC-032 (duplicate name in the same team rejected, same name in another team allowed) |
| 5 | Rejections and errors | TC-REC-033 (server validation error keeps the form input), TC-REC-034 (back end unavailable on save) |
| 6 | Permissions | TC-REC-035 (Viewer: no New button, and the API returns 403), TC-REC-036 (team ID supplied in the body is ignored) |
| 7 | State | Covered by FP-REC-006. A new record starts as Draft, asserted in TC-REC-021 |
| 8 | Concurrency and idempotency | TC-REC-037 (double click on Save creates one record) |
| 9 | Interruption | TC-REC-038 (refresh with unsaved input shows a warning) |
| 10 | Data and side effects | Asserted in TC-REC-021: audit entry, list count, and string ID |
| 11 | UI states | Covered by the shared form baseline and FP-REC-001 at 390 px |
| 12 | URL | `N/A`: the create dialog is not addressable by design (decision record 14) |
| 13 | Locale and time | TC-REC-027 runs under a UTC−5 and a UTC+8 client |
| 14 | Compatibility | `N/A`: a new entity with no old data |
| 15 | Non-functional | Covered by the API latency gate for `POST /records` |

## 4. Case blocks (excerpt)

### TC-REC-021 Verify an Editor creates a Draft record that appears first in the list

| Field | Value |
| --- | --- |
| AC | AC-003 |
| Function point / test point | FP-REC-003 / #1 Main success path |
| Feature | Create |
| Priority | P0 |
| Type | Functional |
| Layer | E2E |
| Method | Automated: `e2e/records/create.spec.ts › creates draft` |
| Risk patterns | A3 |
| Tags | smoke, regression |

**Preconditions**
- Logged in as `editor-a` in team T1. The list sorts newest first.

**Test data**
- Name `Quarterly check 01`, Category B, Amount `1250.50`, Due date today + 7 days.

**Steps and expected results**

| # | Step | Expected result |
| --- | --- | --- |
| 1 | Open `/records` and select New | The create dialog opens. Category shows A. Save is enabled |
| 2 | Enter the test data and select Save | The dialog closes. The message "Record created" appears |
| 3 | Look at the first row of the list | The new record is first, shows status Draft, and the total count went up by 1 |
| 4 | Read the record through `GET /records/{id}` | `id` is a string. `amount` is `"1250.50"`. `status` is `DRAFT`. `createdAt` ends in `Z` |
| 5 | Open the audit log for the record | One "created" entry by `editor-a`, with the same timestamp |

**End state and side effects:** One Draft record in team T1. One audit entry. No record in other teams.

**Cleanup:** Delete the record through the API fixture.

### TC-REC-024 Verify the Name accepts 1 and 100 characters

| Field | Value |
| --- | --- |
| AC | AC-003 |
| Function point / test point | FP-REC-003 / #3 Input fields |
| Feature | Create |
| Priority | P1 |
| Type | Boundary |
| Layer | API |
| Method | Automated: `api/records/test_create.py::test_name_bounds_valid` |
| Tags | regression |

**Preconditions**
- Logged in as `editor-a`.

**Test data**
- `x` (1 character). 100 characters made of `a` repeated 99 times plus `😀`.

**Steps and expected results**

| # | Step | Expected result |
| --- | --- | --- |
| 1 | Create a record named `x` | 201. Name saved as `x` |
| 2 | Create a record with the 100-character name | 201. Name saved unchanged and shown in full in the detail view. The list truncates it with an ellipsis and shows the full name on hover |

**Cleanup:** Delete both records.

### TC-REC-029 Verify format strings in the Name are stored unchanged

| Field | Value |
| --- | --- |
| AC | AC-003 |
| Function point / test point | FP-REC-003 / #3 Input baseline ③ |
| Feature | Create |
| Priority | P1 |
| Type | Negative |
| Layer | E2E |
| Method | Manual |
| Tags | regression, security |

**Preconditions**
- Logged in as `editor-a`.

**Steps and expected results**

| # | Step | Expected result |
| --- | --- | --- |
| 1 | Create a record named `%s%s%s%s%n` | Saved. No error and no 5xx response |
| 2 | Open the list, the detail view, and the CSV export | The name shows exactly `%s%s%s%s%n` everywhere |
| 3 | Check the application log for the request | The log line contains the literal text, with no garbled or crashed formatting |

**Cleanup:** Delete the record.

### TC-REC-035 Verify a Viewer cannot create a record from the UI or the API

| Field | Value |
| --- | --- |
| AC | AC-007 |
| Function point / test point | FP-REC-003 / #6 Permissions |
| Feature | Create |
| Priority | P0 |
| Type | Permission |
| Layer | UI + API |
| Method | Automated: `e2e/records/permissions.spec.ts › viewer cannot create` |
| Risk patterns | A4 |
| Tags | regression, blocking |

**Preconditions**
- Logged in as `viewer-a` in team T1.

**Steps and expected results**

| # | Step | Expected result |
| --- | --- | --- |
| 1 | Open `/records` | No New button and no Import button |
| 2 | Send `POST /records` with a valid body using the Viewer's session | 403 with the documented error code. No record is created and the count is unchanged |

### TC-REC-037 Verify a double click on Save creates exactly one record

| Field | Value |
| --- | --- |
| AC | AC-003 |
| Function point / test point | FP-REC-003 / #8 Concurrency and idempotency |
| Feature | Create |
| Priority | P1 |
| Type | Functional |
| Layer | E2E |
| Method | Automated: `e2e/records/create.spec.ts › double submit` |
| Risk patterns | A6 |
| Tags | regression |

**Steps and expected results**

| # | Step | Expected result |
| --- | --- | --- |
| 1 | Fill in a valid record and double-click Save within 100 ms | Save is disabled after the first click |
| 2 | Query `GET /records?q=<name>` | Exactly one record exists. The audit log has one "created" entry |

### TC-REC-095 Verify an Editor in another team cannot open a record by its ID

| Field | Value |
| --- | --- |
| AC | AC-007 |
| Function point / test point | FP-REC-010 / #6 Permissions (A/B swap) |
| Feature | Detail |
| Priority | P0 |
| Type | Permission |
| Layer | API + UI |
| Method | Automated: `api/records/test_scope.py::test_cross_team_detail` |
| Risk patterns | A4 |
| Tags | smoke, regression, blocking |

**Preconditions**
- `editor-a` (team T1) owns record R1. `editor-b` has the same role in team T2.

**Steps and expected results**

| # | Step | Expected result |
| --- | --- | --- |
| 1 | As `editor-b`, call `GET /records/{R1}` | 404, following the existence policy. The body contains no R1 data |
| 2 | As `editor-b`, call `PATCH`, `DELETE`, and `POST /status` on R1 | 404 each time. R1 is unchanged |
| 3 | As `editor-b`, open `/records/{R1}` in the browser | The not-found page, with no R1 data in the page or in network responses |
| 4 | As `editor-b`, search for R1's name and export CSV | R1 is absent from the results, the total count, and the file |

### TC-REC-061 Verify the attachment upload rejects a renamed executable

| Field | Value |
| --- | --- |
| AC | AC-005 |
| Function point / test point | FP-REC-007 / Input baseline: file type spoofing |
| Feature | Attachment |
| Priority | P1 |
| Type | Negative |
| Layer | API |
| Method | Automated: `api/records/test_attachment.py::test_spoofed_type` |
| Tags | regression, security |

**Test data**
- A server-side script renamed `invoice.png`. An SVG containing `<script>`. A valid PDF sent with a `Content-Type` of `image/png`.

**Steps and expected results**

| # | Step | Expected result |
| --- | --- | --- |
| 1 | Upload the renamed script | 415 or 422 with "Unsupported file type". Nothing is stored |
| 2 | Upload the SVG | Rejected, because SVG is not an allowed type |
| 3 | Upload the PDF with the mismatched MIME type | Accepted as a PDF, based on its content. The download returns `application/pdf` |

### TC-REC-074 Verify CSV export matches the filter and keeps IDs as text

| Field | Value |
| --- | --- |
| AC | AC-006 |
| Function point / test point | FP-REC-008 / #10 Data and side effects |
| Feature | Export |
| Priority | P1 |
| Type | Functional |
| Layer | E2E |
| Method | Manual |
| Tags | regression |

**Preconditions**
- Team T1 has 45 records: 12 in category B and Active. Team T2 has 5 records.

**Steps and expected results**

| # | Step | Expected result |
| --- | --- | --- |
| 1 | Filter to category B and status Active, then select Export | The file has 12 data rows and the header row |
| 2 | Open the file in a spreadsheet tool | IDs keep every digit, with no scientific notation. Amounts keep two decimal places. Dates are ISO 8601 |
| 3 | Compare the file with the filtered list | Same IDs. No team T2 rows |

## 5. Export

```bash
python scripts/export_cases.py case-library/modules/03-records.md -o case-library/exports --directory-prefix "v2.4|Web"
```

This produces `Records_functional_test_cases.xlsx` with 101 rows and `Records_smoke_test_cases.xlsx` with 10 rows.
