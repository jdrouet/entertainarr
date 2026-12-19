# Music pages (story #18)

Same rules as `shows-pages.md`: no design system, unstyled semantic HTML, no tokens, no new dependency, routing by `location.pathname` in `App.svelte`. Errors use `role="alert"` (rendered only when set); success uses one always-mounted `role="status"`. A 401 runs `location.assign('/sign-in')` (the `call` helper). Every signed-in User, the Admin included, sees the same pages. The precedent is the People part of `Movies.svelte`; copy its code shape and copy.

## Job

When the household wants an Artist's music kept complete, a User wants to find the Artist by name and subscribe, so they can see the Artist's Albums and which ones are still Wanted.

## API (confirmed in `crates/http`)

| Call | Success | Errors |
|---|---|---|
| `GET /api/artists?query=` | 200 `[{mbid, name, kind, country, disambiguation}]`, MusicBrainz order; the last three may be null | 400 blank after trim, 502 |
| `POST /api/artist-subscriptions` `{mbid}` | 201 new, 200 already subscribed; body `{mbid}` is the stored id (differs after a MusicBrainz merge) | 404 unknown or malformed id, 502 |
| `GET /api/artist-subscriptions` | 200, same item shape, by name then mbid | 500 |
| `GET /api/artist-subscriptions/{mbid}/albums` | 200 `[{mbid, title, year, in_library, needs_check, import_error}]`, by year, unknown last, then title | 404 not subscribed or malformed id |

`country` is a lowercase two-letter code (`"gb"`). MusicBrainz calls are throttled to one per second, queued in arrival order, so a search or subscribe can take several seconds.

## Artist line

`artistLine(a)` (in `api.ts`, next to `movieLabel`) is the name, then each present part joined by ` · ` (as in the People results): `kind` as is; `country` uppercased, omitted entirely when it is `xw`, `xe` or `xu` (case-insensitive); `disambiguation` as is. Null or empty parts are skipped, so no doubled or trailing separator appears. With all three absent, the line is the name alone.

| kind, country, disambiguation | Line |
|---|---|
| Group, gb, UK rock band | `Radiohead · Group · GB · UK rock band` |
| Person, us, null | `Prince · Person · US` |
| Group, xw, null | `Various Artists · Group` |
| null, null, null | `Alpha Solo` |
| Group, null, Japanese rock band / Group, us, 90s US grunge band | `Nirvana · Group · Japanese rock band` / `Nirvana · Group · US · 90s US grunge band` |

The last row meets criterion 1: same-named Artists read differently.

## `/artists` page

Flow: home (`/`) gets an **Artists** link (`<a href="/artists">`) for every User, right after Movies. The User submits a name (Enter or **Search**; never per keystroke), selects **Subscribe** on a result, and the Artist appears under Subscribed Artists, each linking to `/artists/<mbid>`. Exit: **Back to home**.

```
h1  Artists
a   Back to home
h2#find-artist  Find an Artist
form role=search aria-labelledby=find-artist
  label Artist name [input name=query type=search autocomplete=off required]
  button[type=submit] Search
p role=alert (search error) | p Searching MusicBrainz… This can take a few seconds. | p No Artists match "<query>".
ul  (results, API order)
  li  Radiohead · Group · GB · UK rock band  button "Subscribe" aria-label "Subscribe to Radiohead · Group · GB · UK rock band"
p role=status  (subscribe result)
h2#subscribed-artists tabindex=-1  Subscribed Artists
p role=alert  (list or subscribe error)
ul aria-labelledby=subscribed-artists  (API order)
  li  a href=/artists/<mbid> "Radiohead · Group · GB · UK rock band"
```

- Subscribe's accessible name is `Subscribe to <artist line>` and the list link text is the full line: both start with the visible text (WCAG 2.5.3) and are unique whenever lines differ. Identical lines are identical in MusicBrainz too, so no id is added.
- Results do not mark Artists already subscribed, as on Movies; subscribing again is safe (200).
- No Unsubscribe: the API has no delete for Artist Subscriptions.
- Pending search: Search gets `aria-disabled="true"` (not `disabled`, so focus stays on it) and `search()` returns at once while `searching`. A re-submit would only queue another MusicBrainz request ahead of the wanted one. The input stays editable. Focus does not move when the search ends.

| Where | State | What the user sees |
|---|---|---|
| Search | idle | Form only. |
| Search | pending | `Searching MusicBrainz… This can take a few seconds.` in place of results; submits ignored. |
| Search | 200, empty | `No Artists match "<query>".` |
| Search | 400 (spaces only; `required` stops empty) | Alert: `Enter an artist name.` |
| Search, Subscribe | 502 | Alert: `MusicBrainz is not responding. Try again later.` |
| Search, Subscribe, List | other or network | Alert: `Something went wrong. Try again.` |
| Subscribe | pending | Status `Subscribing to <name>…`; every Subscribe `disabled` (one `subscribing` boolean); errors cleared. |
| Subscribe | 201 | Status `Subscribed to <name>.`, re-fetch the list. |
| Subscribe | 200 | Status `<name> is already subscribed.`, re-fetch the list (a merged id may show its stored name). |
| Subscribe | 404 | Alert: `MusicBrainz no longer knows this Artist.` |
| Subscribe | any | Focus returns to the selected button (`await tick(); button.focus()`), as in `Movies.svelte`. |
| List | loading / empty | `Loading Artists…` / `No Artists yet. Find an Artist above to subscribe.` |

`<name>` in messages is the name alone. Overlapping list loads use the `++loads` pattern; stale responses are dropped.

Accessibility and layout: tab order is Back to home, Artist name, Search, each Subscribe, each list link. `<label>` wraps the input; no placeholder label. h1 for the page, h2 per section. Reuse the `Movies.svelte` styles (`overflow-wrap: anywhere` on `li` and `p`, `min-height: 24px` on `button` and `input`), default focus rings. At 390 px long lines wrap and nothing scrolls horizontally.

Playwright targets (stub in `scripts/musicbrainz-fixtures/`: `Stub Artist · Group · GB · e2e band`): `getByRole('link', { name: 'Artists' })` · `getByLabel('Artist name')` · `getByRole('button', { name: 'Search' })` · `getByRole('button', { name: 'Subscribe to Stub Artist · Group · GB · e2e band' })` · `getByRole('link', { name: 'Stub Artist · Group · GB · e2e band' })` · `getByRole('status')` / `getByRole('alert')`.

UI acceptance criteria:
1. Any User sees the Artists link on home after Movies, and can search and subscribe.
2. The stub result reads `Stub Artist · Group · GB · e2e band`. A pseudo-country never shows; a result with no kind, country or comment shows the name alone.
3. During a search the pending text shows and a second Enter sends no request.
4. Subscribe → `Subscribed to Stub Artist.`, one row under Subscribed Artists, focus on the Subscribe button. Again → `Stub Artist is already subscribed.`, still one row.
5. Spaces-only search → `Enter an artist name.`; MusicBrainz failure → `MusicBrainz is not responding. Try again later.`
6. At 390 px with a long name, no horizontal scroll; every control is at least 24 px tall and keyboard-operable.

Affected surfaces (hints): `web/src/App.svelte` (home link, `/artists` route), `web/src/api.ts` (type guards, `artistLine`), an Artists page component, `web/e2e/artists.spec.ts`.

## Artist page `/artists/<mbid>`

`App.svelte` routes any path starting with `/artists/` to the page, with the rest of the path as `id`. The page calls `GET /api/artist-subscriptions/{encodeURIComponent(id)}/albums` and `GET /api/artist-subscriptions` in parallel; the second only supplies the title.

```
h1  Radiohead          (name from the list; "Albums" until it loads or if the id is absent from it)
a   Back to Artists    (href=/artists)
ul  (API order)
  li  OK Computer · 1997 · In Library
  li  Undated Album · Unknown year · Wanted
  li  Kid A · 2000 · In Library · Needs check
  li  Amnesiac · 2001 · Wanted · Import failed: the download has no audio file
```

- Album line: `<title> · <year or "Unknown year"> · <"In Library" or "Wanted">`. The state is text, never color only. An In Library Album that Needs check adds ` · Needs check`; a Wanted Album whose Import failed adds ` · Import failed: <import_error>`. A `needs_check` on a Wanted Album and an `import_error` on an In Library Album are ignored.
- A failed list call, or an id absent from the list, leaves the h1 as `Albums`, with no alert: the Albums are the content.

| State | What the user sees |
|---|---|
| loading | h1 `Albums`, then `Loading Albums…` |
| 200, empty | `No Albums yet.` |
| 200 | Albums list. |
| 404 (not subscribed, removed, or malformed id) | h1 `This Artist is not in the Subscriptions.` plus Back to Artists. |
| other or network | Alert: `Something went wrong. Try again.` |

One load per page view, so no overlap handling. Long titles wrap (`overflow-wrap: anywhere` on `h1` and `li`). Tab order: Back to Artists only.

### Playwright targets

Stub Albums: `Stub Album · 2020 · Wanted` then `Undated Album · Unknown year · Wanted`; `Stub Live` (secondary type Live) is never listed. No stub Album is in the Library.

`getByRole('heading', { name: 'Stub Artist' })` · `getByRole('listitem').filter({ hasText: 'Stub Album' })` · `getByRole('link', { name: 'Back to Artists' })`.

### UI acceptance criteria

1. The Subscribed Artist link opens `/artists/<mbid>` with h1 `Stub Artist`, `Stub Album · 2020 · Wanted` before `Undated Album · Unknown year · Wanted`, and no `Stub Live`. An Album in the Library reads `In Library`.
2. `/artists/00000000-0000-4000-8000-000000000099` and `/artists/not-a-uuid` show `This Artist is not in the Subscriptions.`
3. An In Library Album that Needs check reads `… · In Library · Needs check`, and a Wanted Album whose Import failed reads `… · Wanted · Import failed: <import_error>`.

### Affected surfaces (hints)

`web/src/App.svelte` (route `/artists/<id>`), a new Albums page component, Artist-page cases in `web/e2e/artists.spec.ts`.

## Open questions

None blocking.
