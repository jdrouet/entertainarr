# Episode downloads on the Episodes page (story #11)

Extends `shows-pages.md` (same rules: no design system, unstyled semantic HTML, no tokens, no new dependency, `role="alert"` rendered only when set, one always-mounted `role="status"`, 401 → `location.assign('/sign-in')`). Only `/shows/<id>` changes.

## Job

When a Show has Wanted Episodes, a User wants to see whether each one is being found or downloaded, and start a new search, so they know the app is filling the gaps without checking the torrent client.

## Data the page needs (proposal for the architect)

Each Episode in `GET /api/subscriptions/<id>/episodes` gains a nullable `download` object. It is null unless `status` is `wanted`, or `left_out` with a sent download:

| `download.state` | Other fields | Meaning |
|---|---|---|
| `searching` | none | A search is queued or running. |
| `downloading` | `progress` (integer 0–100, or null) | A Release was sent to the torrent client. A null `progress` shows `Downloading`. |
| `not_found` | `searched_at` (Unix seconds, integer) | The last search found no Release that matches the rules. |
| `failed` | `searched_at` | Indexers are enabled and none answered, Prowlarr's list of indexers could not be read, the torrent could not be fetched, or the torrent client did not respond. |
| `import_failed` | `error` (string) | The download finished but copying it into the Library failed. The Episode stays Wanted or Left out; the next import pass retries it. |

`download: null` on a Wanted Episode means it was never searched. "Search now" is `POST /api/subscriptions/<id>/search`. The response is `202` once the searches are queued, and the server marks every Wanted Episode without an active download as `searching` before it responds. The architect can rename the fields. The states and copy below must stay.

## Layout

```
h1  The Office (2005)
a   Back to Shows
label [ ] New Episodes only
button "Search now"           (only when at least one Episode is Wanted)
p role=status                 (search-now result, completion summary and switch result)
p role=alert                  (search-now, New Episodes only or refresh error)
h2  Season 1
ol
  li  1. Pilot · 2005-03-24 · In Library
  li  2. Diversity Day · 2005-03-29 · Wanted · Searching…
  li  3. Health Care · 2005-04-05 · Wanted · Downloading 42%
  li  4. The Alliance · 2005-04-12 · Wanted · No release found · last search <time datetime=…>16 Dec 2026, 14:05</time>
  li  5. Basketball · 2005-04-19 · Wanted · Search failed · last search <time>…</time>
  li  6. Hot Girl · 2005-04-26 · Wanted
  li  7. Office Olympics · 2005-05-03 · Wanted · Import failed: could not copy into the Library: Input/output error (os error 5)
```

- The download state is plain text after `Wanted` or `Left out`, on the same line. It is never conveyed by colour or an icon alone.
- The time uses `<time datetime={new Date(searched_at * 1000).toISOString()}>` with `new Date(searched_at * 1000).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })`.
- Progress is text only (`Downloading 42%`). The text is the accessible value, so the page has no `<progress>` element. Skipped: a visual bar, add one if users ask for it.
- The control is per Show, not per Episode. Each search covers every Wanted Episode, and a second download for the same Episode is already prevented on the server. A per-Episode button would add one button per row without enabling anything new.

## Refresh

- **When:** while any `wanted` or `left_out` Episode is `searching` or `downloading`, re-fetch the Episode list 5 s after the previous response arrives (a chained `setTimeout`, not `setInterval`, so requests never overlap). Polling stops when no Episode is in either state, and the `$effect` cleanup clears the timer when the page unmounts. A successful "Search now" or New Episodes only switch re-fetches the list at once.
- **Stale responses:** every load takes `++loads` (the `Users.svelte` pattern). A response whose number is not the latest is dropped, errors included. A refresh that the button triggers therefore cannot be overwritten by an earlier poll.
- **Search now:** on 202, every Wanted Episode without a `downloading` state is marked `searching` at once, and the status counts them. Completion is the first latest list with no `searching` row while the page awaits a result, whether or not `searching` was ever seen. A successful New Episodes only switch drops the pending result. A search clicked before such a switch succeeds and answered after it marks no row and starts no summary. The counts cover only the marked Episodes. A failed POST reverts the marks with a load. An `import_failed` Episode does not poll, and Search now does not mark it, because the server skips every Episode with a sent download.
- **Failed refresh** (network or non-2xx after the first load): keep the last list on screen, show the alert `Could not refresh the Episodes. Retrying.`, and keep polling at 5 s. The next successful load clears the alert. A failure of the first load is unchanged from the existing spec.

## States and copy

| Where | State | What the user sees |
|---|---|---|
| Search now | no Wanted Episode | No button. |
| Search now | idle | Button `Search now`. |
| Search now | POST pending, or any Episode `searching` | Button has `aria-disabled="true"`, keeps focus, and ignores clicks. Do not use `disabled`, because it would drop focus to `<body>` for the whole search. |
| Search now | 202 | Status `Searching for <n> Wanted Episodes…`, then an immediate re-fetch. After a successful switch since the click, only the re-fetch. |
| Search now | 404 | Same as the Episodes 404: `This Show is not in the Subscriptions.` |
| Search now | other or network | Alert `Could not start the search. Try again.` The button is enabled again. |
| Search done | last `searching` Episode leaves that state | Status `Search finished: <d> downloading, <n> with no release found.` Add `, <f> failed` when f > 0. |
| Episode | `download` null | `Wanted` |
| Episode | `searching` | `Wanted · Searching…` |
| Episode | `downloading` | `Wanted · Downloading <p>%` |
| Episode | `not_found` | `Wanted · No release found · last search <time>` |
| Episode | `failed` | `Wanted · Search failed · last search <time>` |
| Episode | `import_failed` | `Wanted · Import failed: <error>` |
| Left out Episode | `download` null | `Left out` |
| Left out Episode | `downloading` | `Left out · Downloading <p>%` |
| Left out Episode | `import_failed` | `Left out · Import failed: <error>` |

## Accessibility

- Tab order: Back to Shows, New Episodes only, then Search now. The controls in the list are in `watched.md`.
- Only the single `role="status"` is a live region (polite). The `<ol>` is not live. Per-Episode changes and progress updates are not announced, so a 5 s poll does not interrupt a screen reader user. The user hears one message when the search starts and one when it ends, unless a successful New Episodes only switch happens in between.
- Alerts use `role="alert"` (assertive) and are reserved for failures.
- `aria-disabled` buttons keep the default focus ring and remain in the tab order.
- At 390 px, the line with the state wraps (`overflow-wrap: anywhere` is already on `li`), and nothing scrolls horizontally.

## Playwright targets

`getByRole('button', { name: 'Search now' })` (`toHaveAttribute('aria-disabled', 'true')`) · `getByRole('listitem').filter({ hasText: 'Diversity Day' })` `toContainText('Searching…')` then `toContainText(/Downloading \d+%|No release found/)` · `getByRole('status')` `toHaveText(/^Search finished:/)`.

## UI acceptance criteria

1. Each Wanted Episode shows one of: nothing extra, `Searching…`, `Downloading <p>%`, `No release found · last search <time>`, `Search failed · last search <time>`, `Import failed: <error>`. A Left out Episode shows `Left out`, plus `Downloading <p>%` or `Import failed: <error>` for a download already sent. Other Episodes are unchanged.
2. Search now → the button is `aria-disabled` and keeps focus. Status `Searching for <n> Wanted Episodes…`. Rows change to `Searching…` and then to a result without a page reload. The status then shows `Search finished: …`.
3. While no Episode is searching or downloading, the page sends no further Episode requests (check in the Network panel or with a request counter).
4. A failed refresh keeps the rows visible and shows `Could not refresh the Episodes. Retrying.`. The alert goes away after the next successful load.
5. A delayed earlier response never replaces a newer one. To test this, stub a slow poll and a fast re-fetch, and the rows must show the re-fetch data.
6. A Show with no Wanted Episode, for example with only Left out ones, has no Search now button.

## Affected surfaces (hints)

`web/src/Episodes.svelte` (type guard, row text, button, polling), the Episodes handler and DTO in the `http` crate, the new search route, and `web/e2e/` with Prowlarr and torrent-client stubs in `scripts/`.

## Open questions

- Not blocking: `failed` is a fourth state that the issue does not list. Without it, an unreachable Prowlarr would show as `No release found`, which is wrong. If the server cannot tell the two apart, drop the row and the count.
- Resolved: a download at 100% shows `Downloading 100%` until the next import pass files it in the Library or shows `Import failed: <error>`.
