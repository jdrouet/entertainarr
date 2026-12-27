# Shows pages (story #10, PR7)

Same rules as `users-page.md`: no design system, unstyled semantic HTML, no tokens, no new dependency, routing by `location.pathname` in `App.svelte`. Errors use `role="alert"` (rendered only when set). Success uses one `role="status"` that is always mounted. A 401 on any call runs `location.assign('/sign-in')`. Every signed-in User sees the same pages, the Admin included.

## Job

When the household wants a TV show kept complete, a User wants to find it by name and subscribe, so they can see its Episodes and which ones are still Wanted.

## Pages and flow

Two pages, two components (`Shows.svelte`, `Episodes.svelte`):

1. Home (`/`) gets a **Shows** link (`<a href="/shows">`) for every User, after "Signed in as X" and before Manage Users.
2. `/shows`: search form first, then the Subscriptions list. To subscribe, the User searches, then selects **Subscribe** on a result. The Show appears in the list.
3. Each Subscription links to `/shows/<tmdb_id>`, which lists its Episodes by season.
4. To unsubscribe, the User selects **Unsubscribe** on a row of the list.
5. Exits: **Back to home** on `/shows`, **Back to Shows** on `/shows/<id>`.

## Layout

```
/shows
h1  Shows
a   Back to home
h2  Find a Show
form role=search
  label Show name [input name=query type=search autocomplete=off required]
  button[type=submit] Search
p role=alert  (search error)      | p Searching… | p No Shows match "<query>".
ul  (results, API order)
  li  [poster] The Office (2005)  button "Subscribe" aria-label "Subscribe to The Office (2005)"
p role=status  (subscribe / unsubscribe result)
h2 tabindex=-1  Subscriptions
p role=alert  (list, subscribe or unsubscribe error)
ul  (API order: title, then id)
  li  [poster] a href=/shows/2316 "The Office (2005)"  button "Unsubscribe" aria-label "Unsubscribe from The Office (2005)"

/shows/<id>
h1  The Office (2005)          (title from GET /api/subscriptions; h1 "Episodes" until it loads)
a   Back to Shows
label [ ] New Episodes only    (story #303)
h2  Season 1                   (one h2 per season, ascending; season 0 never comes from the API)
ol
  li  1. Pilot · 2005-03-24 · In Library
  li  2. Diversity Day · 2005-03-29 · Wanted
h2  Season 2
ol
  li  1. Untitled · Air date unknown · Not aired yet
```

- Label text is `<Title> (<year>)`. When `first_air_year` is null, it is `<Title>` alone.
- Poster: `<img src={poster_url} alt="" width="46" height="69" loading="lazy">` before the title. `alt=""` because the title next to it already names the Show. When `poster_url` is null, or the image fires `error` (it always does in tests, because image.tmdb.org is unreachable there), render no `<img>`. Track failed ids in a `Set` in component state. A broken-image icon must never show.
- Search results do not mark Shows that are already subscribed. Subscribing again is safe (200), and the status says so.
- Dates are the API's ISO `YYYY-MM-DD` string as is. Status and date are text, never color only.
- On the Episodes page, the Episodes call, the subscriptions call and the New Episodes only call start in parallel.

## States and copy

| Where | State | What the user sees |
|---|---|---|
| Search | idle | Form only, no results area. |
| Search | pending | `Searching…` in place of the results. Search stays enabled. |
| Search | 200, empty | `No Shows match "<query>".` |
| Search | 200 | Results list. |
| Search | 400 (blank after trim) | Alert: `Enter a show name.` |
| Search | 502 | Alert: `TMDB is not responding. Try again later.` |
| Search | other or network | Alert: `Something went wrong. Try again.` |
| Subscribe | pending | Every Subscribe button is `disabled` (one boolean, like `creating`), which prevents a double tap. Messages are cleared. |
| Subscribe | 201 | Status `Subscribed to <label>.`, then re-fetch the list. Focus stays on the button. |
| Subscribe | 200 | Status `<label> is already in the Subscriptions.` |
| Subscribe | 404 | Alert: `TMDB no longer knows this Show.` |
| Subscribe | 502 | Alert: `TMDB is not responding. Try again later.` |
| Subscribe | other | Alert: `Something went wrong. Try again.` |
| List | loading | `Loading Subscriptions…` |
| List | empty | `No Subscriptions yet. Find a Show above to subscribe.` |
| List | failed | Alert: `Something went wrong. Try again.` |
| Unsubscribe | 204, or 404 (already gone) | Remove the row, status `Unsubscribed from <label>.`, re-fetch the list, focus the "Subscriptions" h2. |
| Unsubscribe | other | The row stays. Alert: `Something went wrong. Try again.` |
| Episodes | loading | `Loading Episodes…` |
| Episodes | 404, or a path id that is not digits | h1 `This Show is not in the Subscriptions.` plus Back to Shows. |
| Episodes | 200, empty | `No Episodes yet.` |
| Episodes | failed | Alert: `Something went wrong. Try again.` |
| Episode | `air_date` null | `Air date unknown` in place of the date. |
| Episode | status | `library` → `In Library`, `wanted` → `Wanted`, `not_aired` → `Not aired yet`, `left_out` → `Left out`. |

## Overlapping requests

- Search: a resubmit while a search is pending. Each search takes a sequence number (`++searches`). A response whose number is not the latest is dropped, error included. This is the `loads` pattern in `Users.svelte`.
- Subscriptions list: re-fetched after each subscribe and unsubscribe. Two quick actions overlap. Same pattern with `++loads`.
- Episodes page: the list is re-fetched by polls and after each action. Same pattern with `++loads`.

## New Episodes only (story #303)

One checkbox on `/shows/<id>`, for every User, the Admin included. Unchecked means the Show wants everything. Checked means it wants new Episodes only. It is one checkbox, like Watched, because radios would send a write on each arrow key.

It reads `GET /api/subscriptions/<id>/new-episodes-only` (`{"wanted_from": "YYYY-MM-DD" | null}`) and writes with `PUT` or `DELETE` on the same path.

| State | What the User sees |
|---|---|
| Choice loading, or GET 404 | No checkbox. |
| GET fails otherwise, or a malformed 200 | Alert `Could not load New Episodes only. Reload the page.` |
| Pending | New value at once, `aria-disabled="true"`, focus kept, clicks ignored. |
| 204, on | Status `Only new Episodes are Wanted. Older ones not in the Library are Left out.`, then the list is re-fetched. |
| 204, off | Status `Every aired Episode not in the Library is Wanted.`, then the list is re-fetched. |
| Network or other failure | Previous value, alert `Could not change New Episodes only. Try again.`, then the choice and the list are re-fetched. |
| 404 on a write | The missing-Show view. Polling stops. |
| 401 | Sign-in page. |

- A 204 drops a pending Search now summary, and a search clicked before it and answered after it marks no row and sets no status, so the switch's status stays.
- After a failed write, the checkbox stays pending until the choice is re-fetched. If that fetch fails, the previous value and the one alert stay.
- Starting a new switch clears the previous switch alert and the status.

## Unsubscribe confirmation

**Decision: no confirmation.** The Users page confirms because removing a User cannot be undone. Unsubscribing deletes no file, and the same User can restore it in seconds by searching and selecting Subscribe again. A dialog would add a step to a cheap, reversible action. The status message and the accessible name `Unsubscribe from <label>` make the result clear. If the household later finds stray taps costly, add `confirm()` (one line).

## Accessibility

- Tab order on `/shows`: Back to home, Show name, Search, each Subscribe, then each Subscription link and its Unsubscribe button.
- Tab order on `/shows/<id>`: Back to Shows, New Episodes only, Search now (if shown), then the season buttons and Watched checkboxes (`watched.md`).
- `<label>` wraps the input. No placeholder is used as a label. `form role="search"` gives a landmark.
- Accessible names begin with the visible text (WCAG 2.5.3) and include the year, so two Shows with the same title stay distinct.
- Heading levels: h1 for the page, h2 for each section or season. Episodes are in an `<ol>` because their order matters.
- Default focus rings. At 390px wide, block flow wraps, long titles wrap (`overflow-wrap: anywhere` as on Users), and nothing scrolls horizontally.

## Playwright targets

`getByRole('link', { name: 'Shows' })` · `getByRole('heading', { name: 'Shows' })` · `getByLabel('Show name')` · `getByRole('button', { name: 'Search' })` · `getByRole('button', { name: 'Subscribe to <label>' })` · `getByRole('link', { name: '<label>' })` · `getByRole('button', { name: 'Unsubscribe from <label>' })` · `getByRole('heading', { name: 'Season 1' })` · `getByRole('checkbox', { name: 'New Episodes only' })` · `getByRole('listitem').filter({ hasText: 'Pilot' })` · `getByRole('status')` / `getByRole('alert')`.

## UI acceptance criteria

1. A User (not only the Admin) sees the Shows link on home and can use every control on `/shows` and `/shows/<id>`.
2. Searching the stub's show name lists each result with its title and `(year)`. A result with a null year shows the title only. No broken-image icon appears when posters fail to load.
3. Subscribe → status `Subscribed to <label>.` and the Show appears under Subscriptions. Subscribe again → `<label> is already in the Subscriptions.` and still one row.
4. The Subscription link opens an Episodes page with an h2 per season, with no "Season 0". Each Episode shows its number, its title, its date or `Air date unknown`, and one of `In Library`, `Wanted`, `Not aired yet`, `Left out`.
5. Unsubscribe → the row is gone, status `Unsubscribed from <label>.`, and focus is on the "Subscriptions" h2.
6. `/shows/999999` shows `This Show is not in the Subscriptions.`
7. At 390px the pages have no horizontal scroll and are fully keyboard-operable.
8. Check `New Episodes only` → the status reads `Only new Episodes are Wanted. Older ones not in the Library are Left out.`, older rows not in the Library read `Left out`, and the checkbox keeps focus. Another User who opens the Show sees it checked. Uncheck it → the `Left out` rows read `Wanted`.
9. A failed switch returns the checkbox to its previous value and shows `Could not change New Episodes only. Try again.`

## Affected surfaces (hints)

`web/src/App.svelte` (home link, routes `/shows` and `/shows/<digits>`), new `Shows.svelte` and `Episodes.svelte`, new `web/e2e/shows.spec.ts`, reusing `helpers.ts` and the TMDB stub from `scripts/`. No server change is expected: the SPA fallback already serves deep paths, and Vite emits absolute `/assets` URLs.

## Open questions

None blocking.
