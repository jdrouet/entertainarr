# Library scan page (story #304)

Same rules as `users-page.md`: no design system, unstyled semantic HTML, no tokens, no new dependency, routing by `location.pathname` in `App.svelte`, 401 → `location.assign('/sign-in')`. It reuses the poster, `label()` and `call()` from `/shows`, the `aria-disabled` buttons from `/shows/<id>` and the report shape of `sonarr-migration.md`. All example titles, files and counts are invented or come from the issue.

## Job

When the household already has TV shows on disk, the Admin wants the app to recognise them in the TV Library folder, so that they are followed and their files are not downloaded again.

## Flow

1. Admin home shows a **Library scan** link (`<a href="/library-scan">`) after **Migrate from lidarr**. Only the Admin sees it.
2. The Admin selects **Scan the TV Library folder**. The scan saves nothing.
3. The review lists every folder. The Admin clears the Shows not wanted, changes a choice if needed, then selects **Save selected Shows**.
4. The page sends one request per selected row, in page order, each after the previous answer.
5. The report replaces the review. To retry or continue, the Admin scans again.

Exits: refused or failed scan (alert, ready to scan again), nothing to save, all saved, some not saved. **Back to home** is shown in every state.

## Layout (`/library-scan`, Admin)

```
h1  Library scan
a   Back to home
p   Each folder in the TV Library folder is read as one Show. Links are not listed. No file is moved, renamed or changed.
button  Scan the TV Library folder
p role=status   (always in the DOM, empty by default)
p role=alert    (scan or save error, only when set)

-- review, after a scan --
h2 tabindex=-1  Review
h3  To check
p   These folders are not saved. The next scan lists them again.
ul  li  night_ferry: 6 files. No certain match on TMDB.
p   Nothing is saved until you select Save selected Shows. Keep this page open while it saves: if you leave, the Shows already saved stay, and you can scan again for the rest.
p   With New Episodes only, Episodes that aired before today and have no file are Left out. With Everything, they are Wanted and searched for.
fieldset  legend > h3 "Matched"
  ul
    li  label [x] [poster] Fallout (2024) from fallout_2024
        p  10 files. 8 Episodes will be added to the Library.
        label Episodes wanted [select: New Episodes only | Everything]
        details
          summary  2 files not fully used in fallout_2024
          ul  li  S01/Fallout 2024 - S01E01 - The End.mp4: extra file for S01E01.
              li  trailer.mp4: no season and Episode number.
    li  label [x] [poster] The Wire (2002) from The Wire (2002)
        p  12 files. 2 Episodes will be added to the Library.
        p  Already subscribed. It keeps its choice: Everything.
button  Save selected Shows
h3  Nothing to add
ul  li  [poster] Harbour Lights (2019) from harbour_lights_2019
        p  4 files. No Episode to add.

-- report, after a save; replaces the review --
h2 tabindex=-1  Report
p   Wanted Episodes wait for the usual periodic search.
h3  Not saved
ul  li  The Wire (2002) from The Wire (2002): <reason>                  | or p "None."
h3  Saved
ul  li  Fallout (2024) from fallout_2024: 8 Episodes added to the Library. Episodes wanted: New Episodes only.
```

- **Rows.** Matched and Nothing to add are sorted by `label()` then folder, To check by folder, all with `localeCompare`. The file count covers every video file in the folder, season folders included. Inside a Show's folder, folders whose name starts with `.` and files whose name starts with `._` are skipped. A Show's folder may itself start with `.`. `label()` omits a null year.
- **Matched** holds the folders that saving would change: a Show not subscribed to, even with no usable file, or a subscribed Show with Episodes to add. All are preselected. **Nothing to add** holds subscribed Shows with no Episode to add, so they have no checkbox and send no request.
- **Choice.** One native `<select>`, `New Episodes only` by default. It is one tab stop per row and shows the current value. A subscribed Show has no select.
- **To check** comes first because it is the only section that needs a decision. It has no control. In #305 its controls go inside the `li`, after the text.
- **Empty sections.** With no Matched row, `<p>Nothing to save.</p>` replaces the two explanatory paragraphs, the fieldset and the save button. An empty Nothing to add or To check list keeps its h3 and shows `None.`, as in the Migration reports. The same holds for both report lists.
- **Counts.** Use the singular for 1: `1 file.`, `1 Episode will be added to the Library.`, `1 file not fully used in …`. For 0: `No Episode will be added to the Library.` and `No Episodes added to the Library.`
- **No `<form>`.** Both buttons are `type="button"`, so Enter on a checkbox cannot start a save.

## Listed files

A closed native `<details>` per row, only when it has listed files. Rows under Nothing to add have it too. Its count is the number of different files, and a file with two reasons has two lines. Paths are relative to the Show's folder and in the server's order (by path).

| Reason | Text after `<path>: ` |
|---|---|
| `no_number` | `no season and Episode number.` |
| `not_on_tmdb` | `S01E09 is not on TMDB.` / `S01E11, S01E12 are not on TMDB.` / with more than 20 numbers, the first 20, then `and 480 more are not on TMDB.` |
| `extra` | `extra file for S01E01.` / `extra file for S01E01, S01E02.` |
| `special` | `specials are not added.` |
| `bad_name` | `its name cannot be read.` |
| unknown | The raw code. |

- A range uses every Episode it can. `S01E05-E12` on a season of ten adds S01E05 to S01E10 and lists S01E11, S01E12 as not on TMDB.
- With two files for one Episode, the file already recorded in the Library is used, else the first by path, where a file that looks like a sample comes last. Each other file is extra. A single file for an Episode already in the Library is never extra, even when the Library holds no path for it (an Import stores none).
- **Long lists.** Files used without a problem are counted, never listed. The rest stay closed, so the page length depends on the number of folders, not files. An open list has no focusable item, so Tab skips it. No cap and no paging: every listed file can be read.

## Two folders for one Show

- **Not subscribed to:** neither folder is matched. Both are in To check with `Matches Fallout (2024), and so does another folder.` Nothing is saved for either until #305.
- **Already subscribed to:** each folder has its own row, because saving only adds files. This case is usual: an Import files new Episodes in `Fallout (2024)` beside an existing `fallout_2024`. An Episode found in both folders is counted once, in the first row, and listed as extra in the other. A second folder that holds only Episodes the first also holds is therefore under Nothing to add, with its files listed as extra. If the second row has another Episode to add and only that row is saved, its file is used for the shared Episode too, and the report gives the real count.

## Scan states

| State | What the Admin sees |
|---|---|
| Before a scan | Intro, scan button, empty status. |
| Scanning | The previous review, report and alert are removed. Status `Scanning the TV Library folder. This can take a minute or more.` |
| Scanned | Status `Scan finished: 2 to save, 1 to check, 1 with nothing to add.` Focus moves to the Review h2. |
| Refused, `missing` | Alert `The TV Library folder is missing. Check that its disk is mounted, then scan again.` |
| Refused, `empty` (no folder in it) | Alert `The TV Library folder has no Show folder. Check that its disk is mounted, then scan again.` |
| Refused, `unreadable` | Alert `The TV Library folder cannot be read. Check its permissions and that its disk is mounted, then scan again.` |
| 502 (TMDB) | Alert `TMDB is not responding. Try again later.` |
| 403 | Alert `Only the Admin can scan the Library.` |
| Cut, network, other status or a malformed body | Alert `The scan did not finish. Nothing was saved. Scan again.` |

An alert clears the status, and focus stays on the scan button. One unreadable folder or malformed `tvshow.nfo` does not fail the scan.

To check reasons, after `<folder>: <n> files. `: `no_match` → `No certain match on TMDB.`; `two_folders` → the text above; `bad_name` → `Its name cannot be read.` For `unreadable` the count is unknown, so the row is `<folder>: This folder cannot be read.` An unknown reason shows the raw code.

## Save states

| State | What the Admin sees |
|---|---|
| Nothing selected | No request. Alert `Select at least one Show.` Focus stays on the button. |
| Saving | The alert is removed. The fieldset is `disabled`. Status `Saving 1 of 2: Fallout (2024).` |
| All saved | Report, status `Finished: 2 saved.`, focus on the Report h2. |
| Some or none saved | The same, with status `Finished: 1 saved, 1 not saved.` |

A failed row does not stop the run, except on 401 and 403. The report shows the count and the choice the server returns, not those of the review: a Show subscribed to since the scan keeps its own choice.

| Not saved because | Text after `<Show> from <folder>: ` |
|---|---|
| `folder_missing` | `Its folder is no longer there. Scan again.` |
| `match_changed` | `Its folder changed since the scan and no longer matches this Show. Scan again.` |
| `folder_unreadable` | `Its folder cannot be read. Scan again.` |
| `fewer_files` | `Its folder has fewer files than at the scan. Scan again.` |
| `not_subscribed` | `Someone unsubscribed from it since the scan. Scan again.` |
| `missing`, `unreadable` | The scan's alert text. |
| 502 (TMDB) | `TMDB is not responding. Try again later.` |
| 403 | `Only the Admin can save Shows.` The run stops, and the rows not sent are listed with the same text. |
| Cut, network, other status or a malformed body | `No answer. It may have been saved. Scan again to see.` |

`not_subscribed` exists because the Admin saw no choice for that row: saving it would bring back a Subscription someone just removed, with a choice nobody made. Files added since the scan, with the same match, are not a refusal: the report shows the real count. Fewer files than the page showed are a refusal, because a network mount that lists only some files would make the others Wanted. The server uses the count sent only for this check.

## Overlapping requests and leaving

One `busy` flag covers the scan and the whole save run. While it is set, both buttons are `aria-disabled="true"`, keep focus and ignore clicks. So the two actions that write the status line never overlap:

| First, still pending | Second | Result |
|---|---|---|
| Scan | Save | Impossible: the review is removed when the scan starts. |
| Save run | Scan | The click is ignored. No scan answer can replace the save's status. |
| Scan or save | The same again | The click is ignored. |
| Save of row 1 | Save of row 2 | Sent only after row 1 is answered or has failed, so statuses follow page order. |

- **Sign-out elsewhere:** the first 401 ends the run at once, sends no more rows and goes to the sign-in page. Shows already saved stay.
- **Leaving or reloading:** the run stops, and the request in flight may still be saved. The page returns to "before a scan". There is no leave warning because scanning again lists what is left.

## Refusal (`/library-scan`, User)

`h1` `Only the Admin can scan the Library.` and **Back to home**. The page does not call the API. The server also refuses a User's scan and save.

## Data the page needs

Fields only. The architect names and shapes them.

- **Scan, per folder:** folder name; file count (null when unreadable); outcome (matched or to check).
  - Matched: TMDB id, title, first-air year, poster URL; current choice (null when not subscribed to); number of Episodes that would be added; listed files, each with path relative to the folder, reason, Episodes (season, number; at most 20 that are not on TMDB) and how many more there are.
  - To check: reason; for `two_folders`, the Show's title and year.
- **Scan refused:** reason.
- **Save sends:** folder name, file count shown, TMDB id shown, and the choice, which is absent for a Show shown as already subscribed to.
- **Save answers:** number of Episodes added and the Show's choice after the save; or a refusal reason.

## Accessibility

- Tab order: Back to home, scan button, then per Matched row its checkbox, select and summary, then Save selected Shows, then the summaries under Nothing to add.
- The label text `<Show> from <folder>` is the checkbox's name, so two folders of one Show stay distinct. The select has `aria-label="Episodes wanted for <Show>"`, which begins with its visible label. The summary names its folder.
- The poster has `alt=""` and is not rendered when its URL is null or fails, as on `/shows`.
- The only live regions are the one status and the alert. The status gives one message per saved Show. The review and report are read from the focused h2.
- `disabled` on the fieldset cannot drop focus, because the save button is outside it.
- Default colors and focus rings. State is always text. Labels, selects, buttons and summaries have `min-height: 24px`.
- At 320px and 390px wide, and at 200% zoom, nothing scrolls sideways: `overflow-wrap: anywhere` on `p`, `li`, `label` and `summary`, `min-width: 0` on the fieldset, `max-width: 100%` on the select. There are no breakpoints.

## Playwright targets

`getByRole('link', { name: 'Library scan' })` · `getByRole('button', { name: 'Scan the TV Library folder' })` · `getByRole('heading', { name: 'Review' })` · `getByRole('checkbox', { name: 'Fallout (2024) from fallout_2024' })` · `getByLabel('Episodes wanted for Fallout (2024)')` · `getByText('2 files not fully used in fallout_2024')` · `getByRole('button', { name: 'Save selected Shows' })` · `getByRole('heading', { name: 'Report' })` · `getByRole('status')` / `getByRole('alert')`.

## UI acceptance criteria

1. Only the Admin sees the home link. A User on `/library-scan` sees the refusal, and no scan request is sent.
2. After a scan, every folder that is not a link is in exactly one of Matched, Nothing to add and To check, with its file count unless it cannot be read. No save request is sent.
3. Every Matched row is checked and shows the poster, title, year and folder. The select reads `New Episodes only`. A subscribed Show shows its kept choice and no select.
4. Each listed-file reason shows its text. A response with 5,000 listed files in one folder renders one closed `<details>`, and Save selected Shows is still reachable by keyboard.
5. Two folders for one Show follow the section above, both when it is subscribed to and when it is not.
6. Save sends one request at a time, only for checked rows, with the folder, the file count, the TMDB id and the choice shown. During the run the rows are disabled, and both buttons are `aria-disabled` and ignore clicks.
7. One refused row among several leaves the others saved. The report lists it under Not saved with its reason, and focus is on the Report h2.
8. A 401 during a run sends no further request and opens the sign-in page. A 403 sends no further request and lists the unsent rows as not saved.
9. Each refused or failed scan shows its alert, no review, and focus on the scan button. Scanning again works.
10. At 320px nothing scrolls sideways, and every control works by keyboard.

## Affected surfaces (hints)

`web/src/App.svelte` (home link, route), a new `LibraryScan.svelte`, a new Playwright spec, and the README. The home link goes after the Migration links because `sonarr.spec.ts` checks that `Manage Users` is directly followed by `Migrate from sonarr`. `artists.spec.ts` lists the Admin's home links exactly, so it gains `Library scan` at the end. New elements: `<select>` and `<details>`, both native. No other dependency.

## Open questions

None blocking.
