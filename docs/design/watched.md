# Watched on the Episodes page (story #14)

Extends `shows-pages.md` and `episode-downloads.md` (same rules: no design system, unstyled semantic HTML, no tokens, no new dependency, `role="alert"` rendered only when set, one always-mounted `role="status"`, 401 → `location.assign('/sign-in')`). Only `/shows/<id>` changes. Watched is per User: every value on this page is the signed-in User's own, and no other User's marks are ever shown.

## Job

When a User watches a Show at their own pace, they want to mark the Episodes they have seen, so they can see where they are in the Show and what to watch next.

## Rules

- **Markable Episode:** an Episode whose `status` is `library`, `wanted` or `left_out`, which is the same as "not `not_aired`". This is the `EpisodeStatus::of` rule (air date on or before today; no air date means not aired), plus one case: an Episode already in the Library is markable even if TMDB has no air date for it, because the User can have seen the file. The server applies the same rule and refuses to mark any other Episode.
- **Not-aired Episodes get no control.** The row shows no checkbox. Nobody has seen an Episode that has not aired, and a control there would only create marks that are wrong.
- **Season action:** marks every markable Episode in the season. When every markable Episode in the season is already Watched, the same button becomes `Mark Season <n> unwatched` and removes this User's marks for the season. Season 0 never reaches the page, so it never gets the button.
- **Next to watch:** the first markable Episode, in (season, number) order with season ≥ 1, that comes after the User's furthest-watched Episode. If the User has watched nothing, it is the first markable Episode. Gaps before the furthest mark are ignored on purpose: a User who skipped an Episode does not want to be sent back to it.
- **Undo:** clearing an Episode removes only this User's mark on that Episode.

### Decision: season undo (option b)

The season button toggles. A mis-tap on a 22-Episode season would otherwise need 22 checkbox clicks to undo. Toggling costs no extra control: it is the same button with a different label, and it keeps focus across the change. The undo is shown only when the season is fully Watched, so it never silently erases a partial state that the User built Episode by Episode. Option (a) would hide the button or leave it inert on a fully Watched season. Hiding the button drops focus to `<body>`, and an inert button needs an explanation.

## Data the page needs (proposal for the architect)

Each Episode in `GET /api/subscriptions/<id>/episodes` gains `watched: boolean` (this User's mark) and `next: boolean` (true on at most one Episode). Core computes `next`, so the rule above has unit tests and the response stays an array. Writes, all `204` and idempotent:

- `PUT` / `DELETE /api/subscriptions/<id>/episodes/<season>/<number>/watched`
- `PUT` / `DELETE /api/subscriptions/<id>/seasons/<season>/watched`

A `PUT` on a not-markable Episode returns `409`, and an unknown Show returns `404`. The architect may rename the routes and fields. The behaviour and copy below must stay the same.

## Layout

```
h1  The Office (2005)
a   Back to Shows
label [ ] New Episodes only
button "Search now"                (unchanged)
p   Next to watch: Season 1 Episode 3 · Health Care
p role=status                      (search, New Episodes only and season-action messages)
p role=alert                       (search error, unchanged)
p role=alert                       (Watched error, only when set)
p role=alert                       (New Episodes only error, only when set)
h2  Season 1
button "Mark Season 1 watched"     (only when the season has a markable Episode)
ol
  li  [x] Watched  1. Pilot · 2005-03-24 · In Library
  li  [x] Watched  2. Diversity Day · 2005-03-29 · Wanted · Downloading 42%
  li  [ ] Watched  3. Health Care · 2005-04-05 · Wanted
h2  Season 2
ol
  li  1. Untitled · Air date unknown · Not aired yet       (no checkbox, no season button)
```

- Row markup: `<li><label><input type="checkbox" checked={e.watched} aria-label="Watched Season <s> Episode <n>"> Watched</label> <existing row text></li>`. The checkbox comes first so that the boxes line up down the list. The download text after it is unchanged.
- The Watched state is shown by the checkbox (a check mark, not colour). The row text does not change.
- Next to watch is a plain `<p>` and is not a live region. It is shown only once the list has loaded with at least one Episode.

## States and copy

| Where | State | What the user sees |
|---|---|---|
| Next to watch | a next Episode exists | `Next to watch: Season <s> Episode <n> · <title>` |
| Next to watch | no markable Episode comes after the furthest-watched one | `You are caught up.` |
| Next to watch | no markable Episode | `No Episode has aired yet.` |
| Next to watch | loading, error, 404, empty list | Not rendered. |
| Checkbox | not-aired Episode | No checkbox. |
| Checkbox | idle | Checked when `watched` is true. |
| Checkbox | pending | Shows the new value at once. It has `aria-disabled="true"`, keeps focus, and ignores clicks (`preventDefault`) until the request ends. Other rows stay usable. |
| Checkbox | 204 | Keeps the new value, then re-fetches the list (this updates Next to watch and the season label). No status message: the screen reader already announces the checkbox state. |
| Checkbox | failed (network, 409, other non-2xx) | Returns to the previous value. Alert `Could not save Watched for Season <s> Episode <n>. Try again.` |
| Season button | some markable Episode not watched | `Mark Season <n> watched` |
| Season button | every markable Episode watched | `Mark Season <n> unwatched` |
| Season button | pending | `aria-disabled="true"`, keeps focus, ignores clicks. The season's checkboxes are also `aria-disabled`. |
| Season button | 204 | Status `Season <n> marked as watched.` or `Season <n> marked as unwatched.`, then re-fetch. The label updates when the list arrives. Focus stays on the button. |
| Season button | failed | The checkboxes and label stay as they were. Alert `Could not update Season <n>. Try again.` |
| Any write | 404 | Same as the Episodes 404: h1 `This Show is not in the Subscriptions.` |
| Any write | 401 | `location.assign('/sign-in')` |

Starting a new Watched action clears the Watched alert. A successful re-fetch does not clear the Watched alert.

## Overlapping requests

- Every write adds its keys (`season:number`, or every markable key in the season) to a `saving` set, and removes them when the request ends.
- A list response that arrives while keys are in `saving` is applied, except that the `watched` value of each saving key keeps its local value. A 5 s download poll can therefore not flip a checkbox back mid-request.
- After each successful write, call `loadEpisodes()`. It takes `++loads` as today, so a poll that started earlier is dropped. A failed write also calls `loadEpisodes()` after the revert, so the page re-syncs if the server did apply the change.
- Rapid clicks on one control are absorbed by the pending `aria-disabled` state. Writes on different Episodes may run in parallel.

## Accessibility

- Tab order: Back to Shows, New Episodes only, Search now (if shown), then per season: the season button, then each checkbox in Episode order.
- Accessible names are unique and begin with the visible text (WCAG 2.5.3): `Watched Season 1 Episode 2`, `Mark Season 1 watched`. The season button needs no `aria-label`, because its visible text is already unique. The title is not in the checkbox name, because titles repeat (`Untitled`).
- Do not use `aria-pressed` on the season button. The label change carries the state.
- Pending controls use `aria-disabled`, not `disabled`, so focus never drops to `<body>`.
- Only the existing `role="status"` is polite-live. For Watched, it announces season actions only. Errors use `role="alert"`.
- Target size: add `label { display: inline-flex; align-items: center; gap: 0.25em; min-height: 24px; }` to the component's `<style>`, so each checkbox label is at least 24 px high and rows do not crowd each other (WCAG 2.5.8). The default focus ring is kept.

## Mobile (390 px)

The label `[ ] Watched` stays on the first line of the row. The Episode text wraps after it (`overflow-wrap: anywhere` is already on `li`). The season button sits on its own line under the h2. Nothing scrolls horizontally.

## Playwright targets

`getByRole('checkbox', { name: 'Watched Season 1 Episode 2' })` · `getByRole('button', { name: 'Mark Season 1 watched' })` / `'Mark Season 1 unwatched'` · `getByText(/^Next to watch:/)` · `getByText('You are caught up.')` · `getByRole('status')` · `getByRole('alert')`.

## UI acceptance criteria

1. Check `Watched Season 1 Episode 2` → it is checked after a reload. Uncheck it → it is unchecked after a reload.
2. A not-aired Episode row has no checkbox. A season with no markable Episode has no season button.
3. `Mark Season 1 watched` → every markable checkbox in Season 1 is checked, the status reads `Season 1 marked as watched.`, the button now reads `Mark Season 1 unwatched`, and it has focus. Selecting it clears every checkbox in Season 1.
4. A second User who signs in sees the same Show with every Watched checkbox unchecked and Next to watch at the first aired Episode.
5. Next to watch: with nothing watched, it names the first aired Episode. After S1E3 is checked, it names S1E4 even if S1E2 is unchecked. With every aired Episode watched, it reads `You are caught up.`
6. A stubbed failing write returns the checkbox to its previous value and shows `Could not save Watched for Season 1 Episode 2. Try again.`
7. A poll response that arrives during a pending write does not change that checkbox. To test this, delay the PUT and trigger a refresh.
8. At 390 px there is no horizontal scroll, and every checkbox and season button can be reached and operated with the keyboard (Space on a checkbox, Enter or Space on a button).

## Affected surfaces (hints)

`web/src/Episodes.svelte` (type guard for `watched` and `next`, row label, season button, Next to watch, `saving` overlay), the Episodes DTO and the new Watched routes in the `http` crate, a Watched use case and port in `core` (with the next-to-watch rule), a per-User table in `sqlite`, and `web/e2e/` plus `scripts/e2e.sh` with two Users.

## Open questions

None blocking.

## Movies page (story #17)

Same rules as the Episodes sections above, applied to the Subscribed Movies list on `/movies`. Only that list changes. A Movie row is markable when `released` is true (that covers `in_library`, because a Movie in the Library is released). A not-released Movie gets no checkbox.

### Who sees the controls

`App.svelte` already passes `watching={!me.admin}` to Episodes, from `GET /api/me`. Pass the same prop to `<Movies watching={!me.admin} />`. When `watching` is false (the Admin), the page renders no Watched checkbox and no filter, so it never sends a `PUT` that would return 403. The rest of the page is unchanged for the Admin.

### Layout

```
h2  Subscribed Movies              (gains tabindex="-1", as Subscribed People has)
p role=alert                       (list/action error, unchanged)
p role=alert                       (Watched error, only when set)
label [ ] Unwatched only           (Users only; only when the list has at least one Movie)
ul
  li  [x] Watched  <poster> Alien (1979) · In Library
  li  [ ] Watched  <poster> Dune (2021) · Released · Downloading 42%
  li  <poster> Dune: Part Three (2026) · Not released          (no checkbox)
```

- Row markup: `<label class="target"><input type="checkbox" checked={m.watched} aria-label="Watched {movieLabel(m)}"> Watched</label>` first in the `li`, before the poster. The name uses `movieLabel` (title and year), as the Subscribe buttons do, so remakes with the same title stay distinct.
- Filter: a `<label class="target"><input type="checkbox"> Unwatched only</label>` between the alerts and the `ul`. Default unchecked. It is component state only: it does not persist and resets when the User leaves the page. When checked, the list shows only rows with `watched === false`. That includes not-released Movies, because they are not watched.
- Style: add `.target { display: inline-flex; align-items: center; min-height: 24px; }`. The existing `input { min-height: 24px }` and `li, p { overflow-wrap: anywhere }` stay.

### States and copy

| Where | State | What the user sees |
|---|---|---|
| Checkbox | pending | Shows the new value at once. It has `aria-disabled="true"`, keeps focus, and ignores clicks until the request ends. A poll during the request keeps the local value (the `saving` overlay from Episodes). |
| Checkbox | 204 | Re-fetch the list. The row is keyed by `tmdb_id`, so focus stays on the checkbox. No status message. |
| Checkbox | 204, filter on, marked Watched | The row leaves the list after the re-fetch. If focus was on the removed checkbox, move it to the `Subscribed Movies` h2; if the User moved focus during the re-fetch, leave it there. Status `Marked <label> as Watched.` |
| Checkbox | 409, network, other non-2xx | Returns to the previous value, then re-fetch. Alert `Could not save Watched for <label>. Try again.` After the re-fetch, a Movie that is no longer released has no checkbox. |
| Checkbox | 404 | Alert `<label> is no longer in the Subscriptions.` Re-fetch. The row leaves the list. Move focus to the `Subscribed Movies` h2. |
| Checkbox | 401 | `location.assign('/sign-in')` |
| Filter | on, every Movie Watched | `<p>Every Movie is Watched. Clear Unwatched only to see them.</p>` in place of the `ul`. The filter stays visible. |
| Filter | list loading, first-load error, or empty | Not rendered. The existing messages are unchanged. |

`<label>` is `movieLabel(m)`, for example `Alien (1979)`. Starting a new Watched action clears the Watched alert. A successful re-fetch does not clear it. The 5 s poll applies the filter to each new list and never changes the filter value.

### Accessibility and width

- Tab order: the filter, then each row's checkbox in list order.
- Names begin with the visible text (WCAG 2.5.3): `Watched Alien (1979)`, `Unwatched only`.
- At 390 px and at desktop width, `[ ] Watched` stays on the first line of the row and a long title wraps after it. Nothing scrolls horizontally.

### UI acceptance criteria

1. As a User, check `Watched Alien (1979)` → it is checked after a page reload. Uncheck it → it is unchecked after a reload. A second User sees it unchecked.
2. A not-released Movie has no checkbox. The Admin sees no Watched checkbox and no `Unwatched only` filter.
3. With `Unwatched only` checked, Watched Movies are hidden. When all are Watched, the text `Every Movie is Watched. Clear Unwatched only to see them.` is shown.
4. A stubbed 500 or 409 returns the checkbox to its previous value and shows `Could not save Watched for Alien (1979). Try again.`
5. With a 120-character title at 390 px, there is no horizontal scroll and the checkbox stays operable with Space.
