# Input and File Test Baseline

These test data are frequently missed. Apply them to **every** free-text input field and **every** file upload or attachment function point, through ordinary product operations, in an authorized, isolated test environment. For each field, record coverage in the field inventory. Missing categories are case-set defects, which [Case review](case-review.md) flags.

## Text input: mandatory baseline

Each text field needs at least one case for each of the five categories below. Categories ②, ③, and ④ must be **separate cases**. The others may be combined into one "security input" case, with one step per payload.

| # | Category | Test data | Expected |
| --- | --- | --- | --- |
| ① | Emoji | `😀🔥👍`, ZWJ sequence `👨‍👩‍👧‍👦`, flag `🇺🇳`, skin tone `👍🏽` | Saved and displayed unchanged. Length is counted as the contract defines. No corrupted characters in storage, export, or search |
| ② | Special symbols in business text | `%` `&` `"` `'` `<` `>` `#` `@` `\` `/` `\|` `:` and mixed text such as `10% off & "free" <today>` | Saved and displayed unchanged. Lists, tables, exports, and URLs are not broken |
| ③ | Format strings, **separate from ②** | `%s%s%s%s%s`, `%d%d%d`, `%n`, `%x`, `%p` | Not interpreted. Stored unchanged, or rejected with a clear message. No crash, no 5xx error, and no garbled log line |
| ④ | Script injection | `<script>alert(1)</script>`, `<img src=x onerror=alert(1)>`, `javascript:alert(1)`, encoded variants `&#60;script&#62;`, `%3Cscript%3E` | Never executed on any page that renders the value: form, list, detail, export preview, notification, or email |
| ⑤ | Query, command, and path injection | `' OR '1'='1' --`, `1 UNION SELECT 1,2 --`, `; ls`, `$(whoami)`, `../../etc/passwd` | No injection effect and no data disclosure. Stored unchanged, or rejected |

**Extended set.** Apply these when the field reaches the matching sink:

| Sink | Data |
| --- | --- |
| Document or NoSQL query | `{"$gt": ""}`, `{"$ne": null}` |
| HTTP headers or redirects | `%0d%0aSet-Cookie:x=1` |
| Server-side templates | `{{7*7}}`, `${7*7}` |
| URL fetched by the server | `http://169.254.169.254/`, `http://127.0.0.1/`, `file:///etc/passwd` |
| XML parsing | An external-entity payload, `<!ENTITY x SYSTEM "file:///etc/passwd">` |

**Invisible and extreme input.** Apply this set according to risk:

- Zero-width characters: `​` and the BOM.
- Control characters: tab, CR, LF, NUL.
- Leading and trailing spaces, and full-width characters.
- Mixed scripts, such as Latin, CJK, Cyrillic, and Arabic.
- Right-to-left text.
- Very long strings, such as 10,000 characters.

## File upload: mandatory baseline

Each upload or attachment function point needs:

1. **An end-to-end case for a special file name.** Upload, list, preview, and download a file whose name contains `#`, `( )`, `[ ]`, `&`, `%`, spaces at the start, middle, and end, non-Latin characters, emoji, more than 200 characters, no extension, and two extensions such as `a.pdf.exe`. Check that the name and content survive unchanged and that the preview works.
2. **At least one case for malicious content or type spoofing.** Upload a server script renamed with an image extension, an SVG containing a script, an XML file with an external entity, and a request whose MIME type does not match the content. The server must validate the real content, not only the extension, and must never execute or render the active content.
3. **Size and integrity.** Upload an empty file, a 1-byte file, a file exactly at the limit, a file just over the limit, and a corrupted file. Check for clear errors and confirm no partial records are left behind.
4. **Interruption.** Cancel or lose the network mid-upload, then retry. Confirm nothing is duplicated or orphaned.

## Infer non-functional test points from the feature type

Requirements rarely state non-functional needs. Infer them from what the function point does, and add the matching test points even when the requirement is silent:

| Function point involves | Add test points for |
| --- | --- |
| File upload or import | Large-file time, the file baseline above, concurrent uploads, interruption and resume, import partial failure and its error report |
| Search, filter, list, paging | Large-volume response time, injection input, slow-query timeout, paging past the end, updates during paging |
| Export or report | Large export time and memory, format and encoding (text IDs, dates, non-ASCII), totals reconciled with the list view |
| Money, quantities, calculations | Precision, rounding, idempotent submission, concurrent updates. See [Risk patterns](risk-patterns.md) `A5` |
| Login, session, credentials | Lockout after repeated failures, session expiry and renewal, credential storage, cross-site request protection |
| Create, update, or submit | Double submission, concurrent edits, retry after a timeout, audit record |
| Any page | Each supported browser and viewport, keyboard use, accessibility labels, readable error messages |
| Any record visible to several users | Access by another user's ID. See [Access control](access-control.md) |
