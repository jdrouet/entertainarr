# sonarr Migration page (story #21, PR 13)

The page is unstyled semantic HTML, like the Users page: no CSS, no tokens, no new components and no new dependencies. Labels wrap inputs, errors use `role="alert"` and the pending and done messages use `role="status"`. ADR-0013 covers the credentials: they live for one request only.

## Job

When the household switches from sonarr, the Admin wants to run the Migration once from a form, so that sonarr's Shows become Subscriptions and its Episode files count as in the Library.

## Flow

1. Admin home shows a **Migrate from sonarr** link (`<a href="/sonarr">`) right after **Manage Users**. Only the Admin sees it.
2. On `/sonarr`, the Admin fills in the sonarr URL and API key, and optionally a path mapping. The Admin then selects **Migrate from sonarr**, which sends `POST /api/sonarr-migration` with `from` and `to` trimmed.
3. While the request runs, the button is disabled and the status says the run is in progress.
4. Exits: success shows the report; a failure shows an alert and leaves the form ready for a new run; a 401 goes to `/sign-in`. **Back to home** is shown in every state.

## Layout (`/sonarr`, Admin)

```
h1  Migrate from sonarr
a   Back to home
p   Every Episode sonarr has no file for becomes Wanted and is downloaded, including Episodes in seasons sonarr did not monitor, except the Left out Episodes of a Show already set to new Episodes only.
form
  label sonarr URL  [input name=url type=url autocomplete=off required]
  label API key     [input name=api_key type=password autocomplete=off required]
  fieldset  legend "Path mapping (optional)"
    p  Fill in both paths when sonarr sees the Library at a different path than entertainarr.
    label sonarr path        [input name=from autocomplete=off]
    label entertainarr path  [input name=to autocomplete=off]
  p role=alert  (error, only when set)
  button[type=submit]  Migrate from sonarr   (disabled while running)
p role=status   (always in the DOM, empty by default)
-- report, only after a 200 --
h2 tabindex=-1  Migration report
p   Shows migrated: N
h3  Not migrated
ul  li  <title>: <reason>                       | or p "None."
h3  Files that matched no Episode
ul  li  <title>: S01E09, S01E10                 | or p "None."
```

Both lists are sorted with `a.title.localeCompare(b.title)`. Within each Show, files keep the API order and use the `SxxEyy` format, zero-padded to at least two digits (`S01E09`, `S10E120`). An empty list keeps its h3 and shows `None.`, so the report always has the same shape and the reader knows the check ran.

## Refusal (`/sonarr`, User)

```
h1  Only the Admin can migrate from sonarr.
a   Back to home
```

The page does not call the API. The page route still answers 200 to a User. A server-side 403 is a follow-up and is not part of this PR.

## Accessible names (Playwright targets)

| Element | Locator |
|---|---|
| Home link | `getByRole('link', { name: 'Migrate from sonarr' })` |
| Heading | `getByRole('heading', { name: 'Migrate from sonarr' })` |
| Fields | `getByLabel('sonarr URL')`, `getByLabel('API key')`, `getByLabel('sonarr path')`, `getByLabel('entertainarr path')` |
| Run | `getByRole('button', { name: 'Migrate from sonarr' })` |
| Report | `getByRole('heading', { name: 'Migration report' })`, `getByText('Shows migrated: 3')` |
| Lists | `getByRole('heading', { name: 'Not migrated' })`, `getByRole('heading', { name: 'Files that matched no Episode' })`, then `getByRole('listitem')` |
| Refusal | `getByRole('heading', { name: 'Only the Admin can migrate from sonarr.' })` |
| Messages | `getByRole('alert')`, `getByRole('status')` |

## States

| State | What the Admin sees |
|---|---|
| Idle | Form, empty status, no report. |
| Running | The button is `disabled`. The status reads `Migrating from sonarr. This may take a while.` The previous report and alert are removed. |
| 200 | The status reads `Migration finished.` The report appears and focus moves to the `Migration report` h2. |
| 400 or 502 with an `error` string | An alert shows the server's `error` text verbatim. It contains no URL or key. The status is cleared. |
| 401 | `location.assign('/sign-in')` |
| Any other status, a body that does not parse, or a network error | The alert reads `Something went wrong. Try again.` |
| After every run | The API key field is emptied on success and on failure. The URL and the paths keep their values. The button is enabled again. |

Reasons: `no_tmdb_show` shows `TMDB has no Show for this series.` and `outside_library` shows `Its folder is outside the Library. Check the path mapping.` An unknown reason code is shown as the raw code.

## Accessibility

Tab order: Back to home, sonarr URL, API key, sonarr path, entertainarr path, Migrate from sonarr. On an error, focus stays on the button and the alert is announced. At 390px wide, plain block flow wraps and nothing scrolls sideways. Long titles wrap with `overflow-wrap: anywhere`, the one existing rule that Users.svelte already uses.
