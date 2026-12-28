# Library scan page (story #304)

Same rules as `users-page.md`: no design system, unstyled semantic HTML, no tokens, no new dependency, routing by `location.pathname` in `App.svelte`, 401 → `location.assign('/sign-in')`. It reuses the poster, `label()` and `call()` from `/shows`, the `aria-disabled` buttons from `/shows/<id>` and the report shape of `sonarr-migration.md`. All example titles, files and counts are invented or come from the issue.

## Job

When the household already has TV shows on disk, the Admin wants the app to recognise them in the TV Library folder, so that they are followed and their files are not downloaded again.

## Flow

1. Admin home shows a **Library scan** link (`<a href="/library-scan">`) after **Migrate from lidarr**. Only the Admin sees it.
2. The Admin selects **Scan the TV Library folder**. The scan saves nothing.
3. The review lists every folder. The Admin clears the folders not wanted, changes a choice if needed, then selects **Save selected Shows**.
4. The page sends one request per selected folder, in page order, each after the previous answer.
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
        button "Search TMDB"
p   Nothing is saved until you select Save selected Shows. Keep this page open while it saves: if you leave, the Shows already saved stay, and you can scan again for the rest.
p   With New Episodes only, Episodes that aired before today and are not added to the Library are Left out. With Everything, they are Wanted and searched for.
fieldset  legend > h3 "Matched"
  ul
    li  label [x] [poster] Fallout (2024) from fallout_2024
        p  10 files. 8 Episodes will be added to the Library.
        label Episodes wanted [select: New Episodes only | Everything]
        details
          summary  2 files not fully used in fallout_2024
          ul  li  S01/Fallout 2024 - S01E01 - The End.mp4: extra file for S01E01.
              li  trailer.mp4: no season and Episode number.
    li  [poster] Paper Moons (2020)                            <- a Show with two or more folders: a group
        p  2 folders are matched to this Show. An Episode in more than one selected folder is added once.
        p  With Everything, Episodes found only in a folder you do not save are Wanted.
        label Episodes wanted [select: New Episodes only | Everything]
        ul  li  label [x] Paper Moons (2020) from Paper Moons (2020)
                p  3 files. 3 Episodes will be added to the Library.
            li  label [x] Paper Moons (2020) from paper_moons_2020
                p  1 file. 1 Episode will be added to the Library.
    li  [poster] Severance (2022)                              <- a group already subscribed to
        p  2 folders are matched to this Show. An Episode in more than one selected folder is added once.
        p  Already subscribed. It keeps its choice: Everything.
        ul  li  label [x] Severance (2022) from Severance (2022)
                p  2 files. 2 Episodes will be added to the Library.
            li  label [x] Severance (2022) from severance_2022
                p  9 files. No Episode will be added to the Library.
                details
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

-- dialog, from Search TMDB; the page behind is inert --
dialog aria-labelledby=h2
  h2  Search TMDB for night_ferry
  p   Name the folder like its Show, as in Title (Year), then scan again.
  form role=search
    label Show name [input type=text autocomplete=off required]     button Search
  button  Cancel
  p   TMDB answers with 20 Shows at most. If yours is not listed, search for its full title.
  p role=status  (always in the dialog)
  p role=alert   (only when set)
  ul  li  [poster] Harbour Lights (2019)
      li  [poster] Night Ferry (2020), TMDB 101
      li  [poster] Night Ferry (2020), TMDB 102
```

- **Rows.** The folders matched to one Show share a row: the group. A Show with one folder has no group. Matched and Nothing to add are sorted by `label()` with `localeCompare`, then by TMDB id; the folders of a group and To check are sorted by folder name with `localeCompare`. The file count covers every video file in the folder, season folders included. Inside a Show's folder, folders whose name starts with `.` and files whose name starts with `._` are skipped. A Show's folder may itself start with `.`. `label()` omits a null year.
- **Matched** holds the Shows that saving would change: a Show not subscribed to, even with no usable file, or a subscribed Show with Episodes to add in any of its folders. A Show is placed whole, so a group is never split over two sections. Every folder under Matched has a checkbox and is preselected, even with no Episode to add: otherwise, with one Episode in both folders, clearing the first would leave no way to save the second. **Nothing to add** holds subscribed Shows with no Episode to add in any folder, so they have no checkbox and send no request. A group there says only `2 folders are matched to this Show.`
- **Choice.** One native `<select>` per Show, `New Episodes only` by default. It is one tab stop and shows the current value, and the choice is sent with each folder of the Show. A subscribed Show has no select.
- **To check** comes first because it is the only section that needs a decision. Each row has **Search TMDB**, except `bad_name` and `unreadable`: the server cannot save those folders.
- **Empty sections.** With no Matched Show, `<p>Nothing to save.</p>` replaces the two explanatory paragraphs, the fieldset and the save button. An empty Nothing to add or To check list keeps its h3 and shows `None.`, as in the Migration reports. The same holds for both report lists.
- **Counts.** Use the singular for 1: `1 file.`, `1 Episode will be added to the Library.`, `1 file not fully used in …`. For 0: `No Episode will be added to the Library.` and `No Episodes added to the Library.`
- **No `<form>` in the review.** Its buttons are `type="button"`, so Enter on a checkbox cannot start a save. The dialog has one, so Enter in its field searches.

## Search TMDB for a folder

The Admin finds the title and year to name a folder with. The dialog only reads: no result can be chosen. A folder named `Title (Year)` is matched by the next scan when TMDB has exactly one Show with that title and year. For two Shows with one title and year, a TVDB id in `tvshow.nfo` is the way.

One native `<dialog>`, opened with `showModal()`, so a scan, a save or a second dialog cannot start while it is open. The field is `type="text"`: with `search`, Chromium's first Escape clears the field instead of closing.

| State | What the Admin sees in the dialog |
|---|---|
| Just opened | Empty focused field, empty status, no list. No request is sent. |
| Searching | The last results and alert are removed. Status `Searching…`. The field and Search stay usable. |
| Results | Status `3 Shows found.` or `1 Show found.` The list is in TMDB's order: poster, `label()`. |
| No result | Status `No Shows match "<title sent>".` |
| Blank title (400) | Alert `Enter a show name.` |
| 502 | Alert `TMDB is not responding. Try again later.` |
| 401 | Sign-in page. |
| Other status, network cut or malformed body | Alert `Something went wrong. Try again.` |

An alert leaves the status empty. Two results with the same label each end with `, TMDB <id>`. The search answers with TMDB's first 20 Shows, and the dialog says so.

**Closing.** Cancel and Escape close the dialog, and focus returns to the button that opened it. Each opening starts empty.

## Listed files

A closed native `<details>` per folder, only when it has listed files. Folders under Nothing to add have it too. Its count is the number of different files, and a file with two reasons has two lines. Paths are relative to the Show's folder and in the server's order (by path).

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

## Which Show a folder has

The scan and the save use the same rule. In this order, the folder's Show is:

1. the one subscribed Show whose recorded Episode files lie in the folder, when there is exactly one;
2. the Show of the TVDB id in `tvshow.nfo`;
3. the Show with the title and year of the folder name, when TMDB has exactly one.

Recorded files come from a save or from a sonarr Migration. An Import records no path, so a folder with only imported files is matched by nfo or name. A save that adds no Episode records nothing, so the next scan matches the folder as it did before. When recorded files of two Shows lie in one folder, or TMDB no longer has the recorded Show, the nfo and the name are used.

Unsubscribing from a Show removes its records. A folder matched only by them is then to check again, and saving it from an older review is refused with `match_changed`. A record stays when its file is gone, and it wins over an nfo corrected later: to match the folder afresh, the Admin unsubscribes from the Show first. Records hold the full path. After a change of `library.tv` or a rename of the folder, they no longer count for it.

## Two folders for one Show

The folders of one Show form one group, subscribed to or not, and each is saved by itself, because saving only adds files. This case is usual: an Import files new Episodes in `Fallout (2024)` beside an existing `fallout_2024`. A Show not subscribed to has one choice, sent with each folder, and the first folder saved sets it. The review counts an Episode to add that is in both folders once, in the folder whose file the scan chose, and lists the other file as `extra`. A save reads one folder at a time, so the first folder saved gets the Episode and its file is recorded, even a sample or a file the review listed as `extra`. Later scans keep the recorded file as the one used and list the other as extra. The Episode is in the Library either way, and the report gives the real counts, which can be split differently between the folders. Clearing a checkbox does not recount the review.

With Everything, an aired Episode is Wanted when it is not in the Library. So once one folder is saved, an aired Episode found only in a folder that is not saved, or not saved yet, is Wanted and may be downloaded, unless it is in the Library already. The page says so before the save, in a group not subscribed to. After the save, the report says it only for a folder that was selected and not saved (see "Save states"). With New Episodes only, such an Episode is Left out if it aired before the day the Show was subscribed to. A new scan lists it as an addition again, and saving that folder then adds it.

## Scan states

| State | What the Admin sees |
|---|---|
| Before a scan | Intro, scan button, empty status. |
| Scanning | The previous review, report and alert are removed. Status `Scanning the TV Library folder. This can take a minute or more.` |
| Scanned | Status `Scan finished: 2 to save, 1 to check, 1 with nothing to add.` The counts are of folders: `to save` is the number of checkboxes. Every folder under Matched is selected, and every choice is `New Episodes only`. Focus moves to the Review h2. |
| Refused, `missing` | Alert `The TV Library folder is missing. Check that its disk is mounted, then scan again.` |
| Refused, `empty` (no folder in it) | Alert `The TV Library folder has no Show folder. Check that its disk is mounted, then scan again.` |
| Refused, `unreadable` | Alert `The TV Library folder cannot be read. Check its permissions and that its disk is mounted, then scan again.` |
| 502 (TMDB) | Alert `TMDB is not responding. Try again later.` |
| 403 | Alert `Only the Admin can scan the Library.` |
| Cut, network, other status or a malformed body | Alert `The scan did not finish. Nothing was saved. Scan again.` |

An alert clears the status, and focus stays on the scan button. One unreadable folder or malformed `tvshow.nfo` does not fail the scan.

To check reasons, after `<folder>: <n> files. `: `no_match` → `No certain match on TMDB.`; `bad_name` → `Its name cannot be read.` For `unreadable` the count is unknown, so the row is `<folder>: This folder cannot be read.` An unknown reason shows the raw code.

## Save states

| State | What the Admin sees |
|---|---|
| Nothing selected | No request. Alert `Select at least one Show.` Focus stays on the button. |
| Saving | The alert is removed. The fieldset is `disabled`. Status `Saving 1 of 2: Fallout (2024).` |
| All saved | Report, status `Finished: 2 saved.`, focus on the Report h2. |
| Some or none saved | The same, with status `Finished: 1 saved, 1 not saved.` |

A failed folder does not stop the run, except on 401 and 403. The report shows the count and the choice the server returns, not those of the review: a Show subscribed to since the scan keeps its own choice.

| Not saved because | Text after `<Show> from <folder>: ` |
|---|---|
| `folder_missing` | `Its folder is no longer there. Scan again.` |
| `match_changed` | `Its folder changed since the scan and no longer matches this Show. Scan again.` |
| `folder_unreadable` | `Its folder cannot be read. Scan again.` |
| `fewer_files` | `Its folder has fewer files than at the scan. Scan again.` |
| `not_subscribed` | `Someone unsubscribed from it since the scan. Scan again.` |
| `missing`, `unreadable` | The scan's alert text. |
| 502 (TMDB) | `TMDB is not responding. Try again later.` |
| 403 | `Only the Admin can save Shows.` The run stops, and the rows not sent are listed with the same text. The sentence below applies to these lines too. |
| Cut, network, other status or a malformed body | `No answer. It may have been saved. Scan again to see.` |

A Not saved line gets one more sentence after its text, `Another folder of this Show was saved with Everything, so Episodes in this one may be Wanted and downloaded.`, when another folder of the same Show was saved in this run and the server's answer says Everything. It applies whatever the reason, including to the rows not sent after a 403. The reason is that with Everything, each aired Episode that is not in the Library is Wanted, so an Episode that is only in the folder not saved can be downloaded.

`not_subscribed` exists because the Admin saw no choice for that row: saving it would bring back a Subscription someone just removed, with a choice nobody made. Files added since the scan, with the same match, are not a refusal: the report shows the real count. Fewer files than the page showed are a refusal, because a network mount that lists only some files would make the others Wanted. The server uses the count sent only for this check.

## Overlapping requests and leaving

One `busy` flag covers the scan and the whole save run. While it is set, the scan button, the save button and every Search TMDB are `aria-disabled="true"`, keep focus and ignore clicks. So the two actions that write the status line never overlap:

| First, still pending | Second | Result |
|---|---|---|
| Scan | Save | Impossible: the review is removed when the scan starts. |
| Save run | Scan | The click is ignored. No scan answer can replace the save's status. |
| Scan or save | The same again | The click is ignored. |
| Save of row 1 | Save of row 2 | Sent only after row 1 is answered or has failed, so statuses follow page order. |
| Save run | Search TMDB | The click is ignored. |
| Search | Scan, save or another dialog | Impossible: the page behind the dialog is inert. |
| Search | Another search or close | The earlier answer is ignored. |

- **Sign-out elsewhere:** the first 401 ends the run at once, sends no more rows and goes to the sign-in page. Shows already saved stay.
- **Leaving or reloading:** the run stops, and the request in flight may still be saved. The page returns to "before a scan". There is no leave warning because scanning again lists what is left.

## Refusal (`/library-scan`, User)

`h1` `Only the Admin can scan the Library.` and **Back to home**. The page does not call the API. The server also refuses a User's scan and save.

## Data the page needs

Fields only. The architect names and shapes them.

- **Scan, per folder:** folder name; file count (null when unreadable); outcome (matched or to check).
  - Matched: TMDB id, title, first-air year, poster URL; current choice (null when not subscribed to); number of Episodes that would be added; listed files, each with path relative to the folder, reason, Episodes (season, number; at most 20 that are not on TMDB) and how many more there are.
  - To check: reason.
- **Scan refused:** reason.
- **Save sends:** folder name, file count shown, TMDB id shown, and the choice, which is absent for a Show shown as already subscribed to.
- **Save answers:** number of Episodes added and the Show's choice after the save; or a refusal reason.
- **Search:** the title. Answer: per Show, TMDB id, title, first-air year, poster URL.

## Accessibility

- Tab order: Back to home, scan button, Search TMDB per To check row, then per Matched row its checkbox, select and summary; for a group, the select, then per folder its checkbox and summary; then Save selected Shows, then the summaries under Nothing to add. In the dialog, focus starts in the field, then Search and Cancel.
- Each row button is named `Search TMDB for <folder>`. The dialog is named by its h2.
- The label text `<Show> from <folder>` is the checkbox's name, so two folders of one Show stay distinct. The select of a Show with one folder has `aria-label="Episodes wanted for <Show> from <folder>"`, because two different Shows can have the same label; in a group it is `Episodes wanted for <Show>`. Both begin with the visible label. The summary names its folder.
- The poster has `alt=""` and is not rendered when its URL is null or fails, as on `/shows`.
- The page's only live regions are the one status and the alert. The dialog has its own pair, because the page's are inert behind it. The status gives one message per folder sent. The review and report are read from the focused h2.
- `disabled` on the fieldset cannot drop focus, because the save button is outside it.
- Default colors and focus rings. State is always text. Labels, selects, buttons, summaries and the dialog's field have `min-height: 24px`.
- At 320px and 390px wide, and at 200% zoom, nothing scrolls sideways: `overflow-wrap: anywhere` on `p`, `li`, `label` and `summary`, `min-width: 0` on the fieldset, `max-width: 100%` on the select. The dialog has `overflow-wrap: anywhere`, and its input `max-width: 100%` and `box-sizing: border-box`. There are no breakpoints.

## Playwright targets

`getByRole('link', { name: 'Library scan' })` · `getByRole('button', { name: 'Scan the TV Library folder' })` · `getByRole('heading', { name: 'Review' })` · `getByRole('checkbox', { name: 'Fallout (2024) from fallout_2024' })` · `getByRole('combobox', { name: 'Episodes wanted for Fallout (2024) from fallout_2024' })` · `getByRole('combobox', { name: 'Episodes wanted for Severance (2022)' })` (a group) · `getByText('2 files not fully used in fallout_2024')` · `getByRole('button', { name: 'Save selected Shows' })` · `getByRole('heading', { name: 'Report' })` · `getByRole('status')` / `getByRole('alert')` · `getByRole('button', { name: 'Search TMDB for night_ferry' })` · `getByRole('dialog', { name: 'Search TMDB for night_ferry' })`, and inside it `getByRole('textbox', { name: 'Show name' })`, its status and its alert.

## UI acceptance criteria

1. Only the Admin sees the home link. A User on `/library-scan` sees the refusal, and no scan request is sent.
2. After a scan, every folder that is not a link is in exactly one of Matched, Nothing to add and To check, with its file count unless it cannot be read. No save request is sent.
3. Every folder under Matched is checked and shows the title, year and folder; the poster is shown once per Show. A Show not subscribed to has one select, which reads `New Episodes only`. A subscribed Show shows its kept choice and no select.
4. Each listed-file reason shows its text. A response with 5,000 listed files in one folder renders one closed `<details>`, and Save selected Shows is still reachable by keyboard.
5. Two folders for one Show follow the section above: they form one group in one section; not subscribed to, the group has one choice and says what Everything does to a folder not saved.
6. Save sends one request at a time, in page order, only for checked folders, with the folder, the file count, the TMDB id and the choice shown for its Show. During the run the rows are disabled, and the buttons of "Overlapping requests and leaving" are `aria-disabled` and ignore clicks.
7. One refused row among several leaves the others saved. The report lists it under Not saved with its reason, followed by the sentence of "Save states" when a folder of the same Show was saved with Everything, and focus is on the Report h2.
8. A 401 during a run sends no further request and opens the sign-in page. A 403 sends no further request and lists the unsent rows as not saved.
9. Each refused or failed scan shows its alert, no review, and focus on the scan button. Scanning again works.
10. At 320px nothing scrolls sideways, and every control works by keyboard.
11. Every To check row but `bad_name` and `unreadable` has Search TMDB. The dialog follows "Search TMDB for a folder": it sends nothing before a search, shows only the latest answer, and returns focus to its button on Cancel and Escape.

## Affected surfaces (hints)

`web/src/App.svelte` (home link, route), a new `LibraryScan.svelte`, a new Playwright spec, and the README. The home link goes after the Migration links because `sonarr.spec.ts` checks that `Manage Users` is directly followed by `Migrate from sonarr`. `artists.spec.ts` lists the Admin's home links exactly, so it gains `Library scan` at the end. New elements: `<select>` and `<details>`, both native. No other dependency.

## Open questions

None blocking.
