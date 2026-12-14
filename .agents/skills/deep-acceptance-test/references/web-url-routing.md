# Web URLs, Routing, and URL State

Apply this reference to web clients and to any UI that has addressable views, including desktop and mobile deep links. Three rules apply:

1. **Every meaningful view state has a URL.** A route change changes the URL, and a URL change restores the view.
2. **A copied or shared URL reopens the same view.** The view keeps its position, state, and conditions, subject to the viewer's permissions.
3. **The URL contains only what is needed to restore the view.** Empty values and default values are omitted.

## URL conventions

Check these conventions and any route standard the project defines. Report deviations from the project standard. Report generic preferences only when they cause a concrete problem.

- **Paths identify resources and views.** Use lowercase, hyphen-separated (kebab-case) nouns in a stable hierarchy, for example `/projects/{projectId}/issues/{issueId}`. Paths contain no verbs for navigation, no file extensions, and no framework internals.
- **One canonical URL per view.** Trailing slashes, letter case, and duplicate aliases are handled consistently. Non-canonical forms redirect to, or normalize to, the canonical form.
- **IDs in URLs are opaque, stable strings.** 64-bit IDs stay strings, as described in [Distributed baseline](distributed-baseline.md). A guessable ID never grants access on its own. See [Access control](access-control.md).
- **Query parameter names are short, readable, and consistent across pages.** For example, use `q`, `status`, `sort`, `page`, `size`, `from`, and `to` with the same meaning everywhere.
- **Multiple values use one documented encoding,** either repeated keys or comma-separated values. Dates use ISO 8601 or documented relative tokens such as `range=7d`. See [Distributed baseline](distributed-baseline.md) for time zone rules.

## Route and URL synchronization

- Compare the route table with the menu configuration and the views that are actually reachable. Each menu item, page, tab, wizard step, segmented control, and detail drawer or dialog that users would want to return to or share has its own route or URL parameter.
- When the view changes, the URL changes. When the URL changes, the view follows, including through back and forward navigation, manual edits, and links. The URL never shows one state while the screen shows another.
- **A renamed or moved route keeps old URLs working.** They redirect, with parameters preserved, to the new canonical URL. Treat a route change as a regression trigger in [Release and regression scope](release-regression.md). Check old bookmarks, links in emails and notifications, and links in documentation.
- **Unknown routes show a not-found page.** Public server-rendered pages also return a 404 status.
- **Deleted or inaccessible resources show a not-found or no-access page,** following the access-control existence policy. They never show a blank page or an endless spinner.

## State that belongs in the URL

Record a state inventory for each page: every piece of state the user can change, and whether it belongs in the URL.

| Put in the URL (when it differs from the default) | Keep out of the URL |
| --- | --- |
| Resource identity and parent context | Tokens, sessions, passwords, one-time codes, and secrets |
| Active tab, segment, sub-view, wizard step, and open detail panel | Personal or sensitive data, such as phone numbers, email addresses, or ID numbers in filters, unless policy allows it |
| Search keyword, filters, sort field and direction, and date range | Transient UI state: hover, focus, animations, and toast messages |
| Page number or cursor, and page size when it is not the default | Unsaved form drafts and large inputs. Store these in drafts or local storage |
| View mode (list, grid, or chart), grouping, and visible columns, when users share them | Derived values that can be recomputed from other parameters |
| In-page position: a `#section` anchor, or a selected row or item ID for scroll restoration | Whole serialized state objects or JSON blobs |
| Map or canvas viewport, when sharing the location is the point of the page | Values identical to the defaults |

## Keep the URL minimal

- Omit parameters that are empty, null, or equal to their default. An initial page load with default state has a clean URL, such as `/records`, not `/records?q=&status=all&page=1&size=20&sort=`.
- Resetting a filter to its default removes that parameter from the URL.
- Use stable parameter order and normalized values, so that the same state always produces the same URL.
- Keep URLs well under browser and gateway limits. The project's budget, or about 2,000 characters by default, is a reasonable guide. If a state exceeds the budget, store it server-side as a saved view with a short ID. Do not compress it into an unreadable blob.
- Still include every parameter the view needs to restore correctly. Omitting a non-default value to keep the URL short is a defect.

## History behavior

- **Navigation adds a history entry.** Opening a resource, switching tabs, moving between wizard steps, and changing pages all add an entry, so Back returns to the previous view.
- **Continuous input replaces the current entry.** Typing in a search box or dragging a slider updates the URL by replacing the current history entry, debounced, so Back is not flooded with intermediate states.
- Changing a filter or search term resets pagination to the first page, and that parameter disappears from the URL.
- Back and Forward restore filters, page, selection, and scroll position, without a full reload where the app is a single-page application.

## Deep links and sharing

Test each important page with a fully loaded, non-default state, for example a selected tab, a keyword, two filters, a sort order, page 3, an open detail panel, and an anchor. Then:

1. **Copy, then reopen.** Open the URL in a new tab, a private window, and a different browser. The view must match, including the visible records, position, and highlighted item.
2. **Open while logged out.** Open the URL without a session. After login, the user returns to the **same URL with all parameters intact**.
3. **Share with another user.** Open the URL as a user with a different role or data scope. That user sees the same view limited to what they are permitted to see. The link never grants access. See [Access control](access-control.md).
4. **Refresh.** The view is unchanged after a reload.
5. **Edit or tamper with the URL.** Try unknown parameters, invalid values, an out-of-range page, a reversed date range, an unknown enum value, a malformed ID, and encoded special characters. The page must ignore or normalize the bad input and show a clear message. It must not crash, show raw errors, or reflect unescaped input.
6. **Round-trip non-ASCII values.** Test CJK text, emoji, spaces, `&`, `#`, `%`, `+`, and `/` in search terms and filters. Each must survive encoding and decoding unchanged.

## Security

- Check redirect parameters such as `redirect`, `returnUrl`, and `next` against an allowlist of same-site paths, to prevent open redirects.
- Do not put tokens or personal data in URLs. URLs are stored in browser history, server and proxy logs, analytics tools, and `Referer` headers.
- Encode URL parameters wherever the page renders them, to prevent reflected XSS.

## Report

Record the results in `audits/url-routing.md`. Include the route table checked against the menus, the per-page state inventory with the expected URL for each state, the deep-link and sharing results for each page, the minimality checks, and the redirects for changed routes. Default severities apply when the project defines none:

| Finding | Default |
| --- | --- |
| A token or sensitive data in a URL, an open redirect, or a shared link that exposes data beyond the viewer's permissions | `S1` |
| A deep link or refresh that crashes or blanks a core page, an old URL broken by a route change, login that loses the target URL, or a URL whose state does not match the screen | `S2` |
| A shared link that loses filters, tab, page, or position. Default or empty parameters cluttering the URL. Inconsistent naming or encoding | `S3`. Raise to `S2` when the core workflow depends on sharing links |
