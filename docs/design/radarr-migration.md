# radarr Migration page (story #22)

Same page as `sonarr-migration.md`, at `/radarr`, with "sonarr" replaced by "radarr" in every label, heading, status, button and refusal. It sends `POST /api/radarr-migration`. The Admin home link **Migrate from radarr** comes right after **Migrate from sonarr**.

Differences:

- The note before the form reads: "Each migrated Movie that radarr has no file for, including Movies radarr did not monitor, is Wanted unless it is already in the Library. A Wanted Movie is searched like any Subscription once it is released."
- The report has one list. After `Migration report` it shows `Movies migrated: N`, then `h3 Not migrated` with `<title>: <reason>` items, sorted with `localeCompare`, or `None.`. There is no "Files that matched no Episode" list.
- Reasons: `no_tmdb_movie` shows `radarr gives no TMDB id, or TMDB has no such Movie.` and `outside_library` shows `Its file is outside the Library. Check the path mapping.` An unknown code is shown raw.
- Refusal: `/api/radarr-migration` already answers a User 403 before reading the body. Only the page route `/radarr` still answers 200.
- Locators: `getByLabel('radarr URL')`, `getByLabel('radarr path')`, `getByRole('button', { name: 'Migrate from radarr' })`, `getByText('Movies migrated: 2')`, and the refusal heading `Only the Admin can migrate from radarr.`.
