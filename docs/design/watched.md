# Watched on the Episodes page (story #14)

Extends `shows-pages.md` and `episode-downloads.md` (same rules: no design system, unstyled semantic HTML, no tokens, no new dependency, `role="alert"` rendered only when set, one always-mounted `role="status"`, 401 → `location.assign('/sign-in')`). Only `/shows/<id>` changes. Watched is per User: every value on this page is the signed-in User's own, and no other User's marks are ever shown.

## Job

When a User watches a Show at their own pace, they want to mark the Episodes they have seen, so they can see where they are in the Show and what to watch next.

## Rules

- **Markable Episode:** an Episode whose `status` is `library` or `wanted`, which is the same as "not `not_aired`". This is the `EpisodeStatus::of` rule (air date on or before today; no air date means not aired), plus one case: an Episode already in the Library is markable even if TMDB has no air date for it, because the User can have seen the file. The server applies the same rule and refuses to mark any other Episode.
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
button "Search now"                (unchanged)
p   Next to watch: Season 1 Episode 3 · Health Care
p role=status                      (search messages and season-action messages)
p role=alert                       (search error, unchanged)
p role=alert                       (Watched error, only when set)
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

- Tab order: Back to Shows, Search now (if shown), then per season: the season button, then each checkbox in Episode order.
- Accessible names are unique and begin with the visible text (WCAG 2.5.3): `Watched Season 1 Episode 2`, `Mark Season 1 watched`. The season button needs no `aria-label`, because its visible text is already unique. The title is not in the checkbox name, because titles repeat (`Untitled`).
- Do not use `aria-pressed` on the season button. The label change carries the state.
- Pending controls use `aria-disabled`, not `disabled`, so focus never drops to `<body>`.
- Only the existing `role="status"` is polite-live, and it announces season actions only. Errors use `role="alert"`.
- Target size: add `label { display: inline-flex; align-items: center; min-height: 24px; }` to the component's `<style>`, so each checkbox label is at least 24 px high and rows do not crowd each other (WCAG 2.5.8). The default focus ring is kept.

## Mobile (390 px)

The label `[ ] Watched` stays on the first line of the row. The Episode text wraps after it (`overflow-wrap: anywhere` is already on `li`). The season button sits on its own line under the h2. Nothing scrolls horizontally.

## Playwright targets

`getByRole('checkbox', { name: 'Watched Season 1 Episode 2' })` · `getByRole('button', { name: 'Mark Season 1 watched' })` / `'Mark Season 1 unwatched'` · `getByText(/^Next to watch:/)` · `getByText('You are caught up.')` · `getByRole('status')` · `getByRole('alert')`.

## UI acceptance criteria

1. Check `Watched Season 1 Episode 2` → it is checked after a reload. Uncheck it → it is unchecked after a reload.
2. A not-aired Episode row has no checkbox. A season with no markable Episode has no season button.
3. `Mark Season 1 watched` → every markable checkbox in Season 1 is checked, the status reads `Season 1 marked as watched.`, the button now reads `Mark Season 1 unwatched`, and it has focus. Selecting it clears every checkbox in Season 1.
4. A second User who signs in sees the same Show with every checkbox unchecked and Next to watch at the first aired Episode.
5. Next to watch: with nothing watched, it names the first aired Episode. After S1E3 is checked, it names S1E4 even if S1E2 is unchecked. With every aired Episode watched, it reads `You are caught up.`
6. A stubbed failing write returns the checkbox to its previous value and shows `Could not save Watched for Season 1 Episode 2. Try again.`
7. A poll response that arrives during a pending write does not change that checkbox. To test this, delay the PUT and trigger a refresh.
8. At 390 px there is no horizontal scroll, and every checkbox and season button can be reached and operated with the keyboard (Space on a checkbox, Enter or Space on a button).

## Affected surfaces (hints)

`web/src/Episodes.svelte` (type guard for `watched` and `next`, row label, season button, Next to watch, `saving` overlay), the Episodes DTO and the new Watched routes in the `http` crate, a Watched use case and port in `core` (with the next-to-watch rule), a per-User table in `sqlite`, and `web/e2e/` plus `scripts/e2e.sh` with two Users.

## Open questions

None blocking.
