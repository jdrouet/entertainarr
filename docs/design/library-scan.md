# Library scan page (story #304)

Same rules as `users-page.md`: no design system, unstyled semantic HTML, no tokens, no new dependency, routing by `location.pathname` in `App.svelte`, 401 → `location.assign('/sign-in')`. It reuses the poster, `label()` and `call()` from `/shows`, the `aria-disabled` buttons from `/shows/<id>` and the report shape of `sonarr-migration.md`. All example titles, files and counts are invented or come from the issue.

## Job

When the household already has TV shows on disk, the Admin wants the app to recognise them in the TV Library folder, so that they are followed and their files are not downloaded again.

## Flow

1. Admin home shows a **Library scan** link (`<a href="/library-scan">`) after **Migrate from lidarr**. Only the Admin sees it.
2. The Admin selects **Scan the TV Library folder**. The scan saves nothing.
3. The review lists every folder. The Admin chooses the Show of a folder to check if wanted, changes a wrong Show, clears the folders not wanted, changes a choice if needed, answers the suggested Episodes of a Show, then selects **Save selected Shows**.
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
p   These folders are not saved. Choose a Show for a folder, or leave it: the next scan lists it again.
ul  li  night_ferry: 6 files. No certain match on TMDB.
        button "Choose a Show"
p   Nothing is saved until you select Save selected Shows. Keep this page open while it saves: if you leave, the Shows already saved stay, and you can scan again for the rest. A new scan discards the choices you have not saved.
p   With New Episodes only, Episodes that aired before today and are not added to the Library are Left out. With Everything, they are Wanted and searched for.
p   Some files have the title of another Episode than the one they are numbered as. For each Show under Matched, Accept uses the suggested Episodes, and Reject uses the numbers in the file names. With no answer, these files are not saved. After Reject, a file whose number is not on TMDB is not saved either. With Everything, an aired Episode found only in a file that is not saved is Wanted and may be downloaded.   (only when a folder under Matched has a suggestion)
fieldset  legend > h3 "Matched"
  ul
    li  label [x] [poster] Fallout (2024) from fallout_2024
        p  10 files. 7 Episodes will be added to the Library. 1 file with a suggested Episode will not be saved.
        label Episodes wanted [select: New Episodes only | Everything]
        label Suggested Episodes [select: Not answered | Accept | Reject]
        button "Change Show"
        details
          summary  1 file with a suggested Episode in fallout_2024
          ul  li  S01/Fallout 2024 - S01E02 - The Beginning.mkv: numbered S01E02, suggested S01E08.
        details
          summary  2 files not fully used in fallout_2024
          ul  li  S01/Fallout 2024 - S01E01 - The End.mp4: extra file for S01E01.
              li  trailer.mp4: no season and Episode number.
        details
          summary  1 file matched by number with another title in fallout_2024
          ul  li  S01/Fallout 2024 - S01E04 - Les goules.mkv: matched by number, but its title is not that of S01E04.
    li  [poster] Paper Moons (2020)                            <- a Show with two or more folders: a group
        p  2 folders are matched to this Show. An Episode in more than one selected folder is added once.
        p  With Everything, Episodes found only in a folder you do not save are Wanted.
        label Episodes wanted [select: New Episodes only | Everything]
        ul  li  label [x] Paper Moons (2020) from Paper Moons (2020)
                p  3 files. 3 Episodes will be added to the Library.
                button "Change Show"
            li  label [x] Paper Moons (2020) from paper_moons_2020
                p  1 file. 1 Episode will be added to the Library.
                button "Change Show"
    li  [poster] Severance (2022)                              <- a group already subscribed to
        p  2 folders are matched to this Show. An Episode in more than one selected folder is added once.
        p  Already subscribed. It keeps its choice: Everything.
        ul  li  label [x] Severance (2022) from Severance (2022)
                p  2 files. 2 Episodes will be added to the Library.
                button "Change Show"
            li  label [x] Severance (2022) from severance_2022
                p  9 files. No Episode will be added to the Library.
                button "Change Show"
                details
    li  label [x] [poster] The Wire (2002) from The Wire (2002)
        p  12 files. 2 Episodes will be added to the Library.
        p  Already subscribed. It keeps its choice: Everything.
        button "Change Show"
button  Save selected Shows
h3  Nothing to add
ul  li  [poster] Slow Tide (2018) from slow_tide_2018
        p  4 files. No Episode to add.
        button "Change Show"

-- report, after a save; replaces the review --
h2 tabindex=-1  Report
p   Wanted Episodes wait for the usual periodic search.
h3  Not saved
ul  li  The Wire (2002) from The Wire (2002): <reason>                  | or p "None."
h3  Saved
ul  li  Fallout (2024) from fallout_2024: 7 Episodes added to the Library. Episodes wanted: New Episodes only. 1 file with a suggested Episode was not saved. Scan again to review.

-- dialog, from Choose a Show; the page behind is inert --
dialog aria-labelledby=h2
  h2  Choose a Show for night_ferry
  p   6 files.
  form role=search
    label Show name [input type=text autocomplete=off required], prefilled: night ferry     button Search
  button  Cancel
  p   TMDB answers with 20 Shows at most. If yours is not listed, search for its full title.
  p role=status  (always in the dialog)
  p role=alert   (only when set)
  ul  li  [poster] Harbour Lights (2019)              button "Choose"
      li  [poster] Night Ferry (2020), TMDB 101       button "Choose"
      li  [poster] Night Ferry (2020), TMDB 102       button "Choose"

-- dialog, from Change Show of a subscribed folder --
dialog aria-labelledby=h2
  h2  Choose a Show for slow_tide_2018
  p   4 files. Now matched to Slow Tide (2018).
  p   Slow Tide (2018) stays subscribed, and its Episodes already in the Library stay there.
  ...  (search, Cancel, status and alert as above)
  ul  li  [poster] Slow Tide (2018)                   Current Show
      li  [poster] Harbour Lights (2019)              button "Choose"
```

- **Rows.** The folders matched to one Show share a row: the group. A Show with one folder has no group. Matched and Nothing to add are sorted by `label()` with `localeCompare`, then by TMDB id; the folders of a group and To check are sorted by folder name with `localeCompare`. The file count covers every video file in the folder, season folders included. Inside a Show's folder, folders whose name starts with `.` and files whose name starts with `._` are skipped. A Show's folder may itself start with `.`. `label()` omits a null year.
- **Matched** holds the Shows that a save can change: a Show not subscribed to, even with no usable file, or a subscribed Show with an Episode to add in any of its folders with no answer, with Accept or with Reject. The answer given does not move a Show. A Show is placed whole, so a group is never split over two sections. Every folder under Matched has a checkbox and is preselected, even with no Episode to add: otherwise, with one Episode in both folders, clearing the first would leave no way to save the second. **Nothing to add** holds subscribed Shows with no Episode to add in any folder, whatever the answer, so they have no checkbox and send no request. A group there says only `2 folders are matched to this Show.`
- **Choice.** One native `<select>` per Show, `New Episodes only` by default. It is one tab stop and shows the current value, and the choice is sent with each folder of the Show. A subscribed Show has no select of Episodes wanted. A Show under Matched with a suggestion in any folder, subscribed to or not, has a second select, **Suggested Episodes**, after the first or after the kept choice. Its options are `Not answered` (default), `Accept` and `Reject`, and the one answer is sent with each folder of the Show.
- **To check** comes first because its folders cannot be saved without a decision. Each row has **Choose a Show**, except `bad_name` and `unreadable`: the server cannot save those folders.
- **Change Show.** Each folder under Matched and Nothing to add has **Change Show**, also in a group.
- **Empty sections.** With no Matched Show, `<p>Nothing to save.</p>` replaces the explanatory paragraphs, the fieldset and the save button. An empty Nothing to add or To check list keeps its h3 and shows `None.`, as in the Migration reports. The same holds for both report lists.
- **Counts.** Use the singular for 1: `1 file.`, `1 Episode will be added to the Library.`, `1 file not fully used in …`. For 0: `No Episode will be added to the Library.` and `No Episodes added to the Library.` A folder with files that have a suggestion ends its counts, also under Nothing to add, with `1 file with a suggested Episode will not be saved.` (`2 files with a suggested Episode will not be saved.`); there is no sentence for 0. Under Matched, the sentence shows only while the Show is not answered.
- **No `<form>` in the review.** Its buttons are `type="button"`, so Enter on a checkbox cannot start a save. The dialog has one, so Enter in its field searches.

## Choose the Show of a folder

When the scan could not match a folder, or matched a folder to the wrong one, the Admin chooses its Show among the TMDB results, with **Choose a Show** or **Change Show**. The server reads the folder's files against that Show, together with the other folders the page gives that Show, and saves nothing. **Save selected Shows** then saves the folder like any matched one, and a folder left alone is not saved.

One native `<dialog>`, opened with `showModal()`, so a scan, a save or a second dialog cannot start while it is open. From **Change Show**, the first paragraph also says `Now matched to <Show>.`, and the result that is this Show reads `Current Show` in place of its button. When it is subscribed to, a second paragraph says `<Show> stays subscribed, and its Episodes already in the Library stay there.` The field is `type="text"`: with `search`, Chromium's first Escape clears the field instead of closing.

| State | What the Admin sees in the dialog |
|---|---|
| Just opened | Focused field, prefilled with the title in the folder's name. Its search starts at once, as under Searching. With an empty title, the field is empty, no request is sent and the status is empty. |
| Searching | The last results and alert are removed. Status `Searching…`. The field and Search stay usable. |
| Results | Status `3 Shows found.` or `1 Show found.` The list is in TMDB's order: poster, `label()`, **Choose**. |
| No result | Status `No Shows match "<title sent>".` |
| Blank title (400) | Alert `Enter a show name.` |
| 502 | Alert `TMDB is not responding. Try again later.` |
| 401 | Sign-in page. |
| Other status, network cut or malformed body | Alert `Something went wrong. Try again.` |

An alert leaves the status empty. A Show ends with `, TMDB <id>` when another Show, among the results or the current one, has the same label: in the list, in the name of its button, in the dialog's paragraphs and pending status, and, for the chosen Show, in the page's status after the choice. The search answers with TMDB's first 20 Shows, and the dialog says so. A folder to check whose Show is not listed can still be matched: name the folder `Title (Year)`, when TMDB has exactly one Show with that title and year, or put a TVDB id in its `tvshow.nfo`, then scan again.

**Title of a folder name.** Each run of `_` becomes one space. When the name has no space, so does each run of `.`, or of `.` and `_`. The text is cut before its last separate year from 1900 to 2099 (no letter or digit on either side), unless nothing would be left before it. Spaces are trimmed at the start; spaces, `-`, `(`, `[` and `{` at the end.

| Folder name | Title |
|---|---|
| `night_ferry` | `night ferry` |
| `The Wire (2002) [1080p]` | `The Wire` |
| `Harbour.Lights.2019.1080p` | `Harbour Lights` |
| `1923_2022` | `1923` |
| `What If...? (2021)` | `What If...?` |
| `space_1999` | `space` (the Admin corrects it) |
| `___` | empty |

| After a choice | What the Admin sees |
|---|---|
| Preview pending | Dialog status `Reading the files for Harbour Lights (2019).`, no alert, the results stay. Search and every Choose are `aria-disabled` and ignore activation, and submitting the form does nothing. Focus stays on the chosen button, and the status is scrolled into view, because a long list can hide it. |
| Done | The dialog closes and the folder is in its section, selected if under Matched. From To check, focus moves to the next **Choose a Show** button there, else the previous one, else the Review h2. From Change Show, every other box and choice of Episodes wanted stays (answers follow "Suggested Episodes"), and focus moves to the folder's **Change Show** in its new place. The page's alert is removed, and the page's status is `night_ferry is matched to Harbour Lights (2019). 6 files. 6 Episodes will be added to the Library.` When the chosen folder has files with a suggestion, their sentence comes next, such as `1 file with a suggested Episode will not be saved.` When the Show has other folders, the folder joins them as one group and the status goes on with `2 folders are matched to this Show.` When an answer is cleared and a suggestion is left, `The answer for <Show> is cleared, because its files were read again.` comes last, first for the chosen Show, then for the Show left behind. |
| Done, under Nothing to add | The same, with `6 files. No Episode to add.` and, after it, the sentence on the files not saved. A group is there only when the Show is subscribed to and no folder of it adds an Episode, whatever the answer. |
| 401 | Sign-in page. |
| 404 | Dialog alert `TMDB no longer knows this Show. Choose another.` |
| 404 for the Show left behind | Dialog alert `TMDB no longer knows <Show left behind>. Nothing changed. Scan again.` |
| 403 | Dialog alert `Only the Admin can scan the Library.` |
| 502 (TMDB) | Dialog alert `TMDB is not responding. Try again later.` |
| `folder_missing`, `folder_unreadable`, `fewer_files`, with the folder's name | Dialog alert `Nothing changed. <folder>: <text>`, with the reason's text in "Save states". |
| `missing`, `unreadable` | Dialog alert with the scan's alert text. |
| Other status, network cut, or an answer that is malformed or not for the folders asked and this Show | Dialog alert `The files could not be read. Nothing changed. Try again.`, empty status. The alert is scrolled into view. Nothing moves, and the results can be used again. |

A refusal behaves like the last row: empty status, nothing moves, and the results can be used again. A refusal that names a folder may name another folder of either Show.

**The Show's other folders.** Their counts, listed files and suggestions are read again, because an Episode in two folders is counted once. The Show's answer is cleared. Their checkboxes and the Show's choice of Episodes wanted stay as they were: a folder is selected unless the Admin cleared it, also in a group that comes from Nothing to add.

**The Show left behind.** When it keeps folders on the page, they are read again without the changed folder, after the chosen Show, because a file listed as extra may now be one to add. Both answers apply or neither. Its answer is cleared, also when it keeps no folder. The boxes and the choice of Episodes wanted stay. Its section follows its new counts, with and without an answer, and a single folder left is no longer a group.

**Closing.** Cancel and Escape close the dialog, and focus returns to the **Choose a Show** or **Change Show** button that opened it. Each opening starts with the title of its folder.

## Listed files

Three closed native `<details>` per folder, each only when it has a line: `<n> files with a suggested Episode in <folder>` (see "Suggested Episodes"), then `<n> files not fully used in <folder>`, then `<n> files matched by number with another title in <folder>` (`1 file` for one) for `other_title`, whose files are matched by number. Folders under Nothing to add have them too. Each count is the number of different files in its list, and in the last two lists a file with two reasons has two lines, in both of them if one of the reasons is `other_title`. Until the Show is answered, a file with a suggestion is in the first list only. After Accept it is a file of the suggested Episode and can be extra. After Reject it is matched by its number: it is in "matched by number with another title", and can also be extra, or it is in "not fully used" as not on TMDB. Paths are relative to the Show's folder and in the server's order (by path).

| Reason | Text after `<path>: ` |
|---|---|
| `no_number` | `no season and Episode number.` |
| `not_on_tmdb` | `S01E09 is not on TMDB.` / `S01E11, S01E12 are not on TMDB.` / with more than 20 numbers, the first 20, then `and 480 more are not on TMDB.` |
| `extra` | `extra file for S01E01.` / `extra file for S01E01, S01E02.` |
| `special` | `specials are not added.` |
| `bad_name` | `its name cannot be read.` |
| `other_title` | `matched by number, but its title is not that of S01E07.` |
| unknown | The raw code. |

- A range uses every Episode it can. `S01E05-E12` on a season of ten adds S01E05 to S01E10 and lists S01E11, S01E12 as not on TMDB.
- With two files for one Episode, the file already recorded in the Library is used, else one that does not look like a sample, else one that is not flagged, else the first by path. Each other file is extra. Until the Show is answered, a file with a suggestion takes no part. A single file for an Episode already in the Library is never extra, even when the Library holds no path for it (an Import stores none).
- **Long lists.** Files used without a problem are counted, never listed. The rest, flagged files and files with a suggestion included, stay closed, so the page length depends on the number of folders, not files. An open list has no focusable item, so Tab skips it. No cap and no paging: every listed file can be read.

## Flagged files

A file is flagged when it holds one Episode, TMDB has that number, and the title in its name is not that Episode's, ignoring case and punctuation. When TMDB has no title for that Episode, or only `TBA` or `Episode` and a number, the file is flagged only if its title is that of another Episode. It is still matched by number. A file recorded in the Library for the Episode with its number is flagged by the same rule. A file with one number that is recorded for another Episode of the Show keeps that Episode: its number is not used, so it is neither flagged nor listed as not on TMDB. A file that holds several Episodes, or whose number TMDB does not have, is never flagged, and neither is a file with a suggestion, until it is rejected. A flag changes neither the section, the status nor the report, nor the number of Episodes to add for the Show; with two files for one Episode, it can decide which is used. In a group, 4px separate a folder's counts from its Change Show.

- **Title.** The text after the numbering. When the whole text is no Episode's title, release tags at its end are left out: everything from a resolution such as `1080p` or a codec written in one word, such as `x264`, on. The other tags the app knows (sources, audio formats, some language tags, years, a group name in brackets or after another tag) are left out when no other word follows. A year, `WEB` or a similar word that a title can also hold is left out only before a tag that no title holds or a group name, or when it is the whole text.
- **No title.** `TBA`, or `Episode` and a number; or nothing but punctuation, release tags or a group name, unless it is an Episode's title.
- **Limits.** A title that TMDB writes differently is flagged although it is right: another language, missing accents, `and` for `&`, or a year or word added to it (`Pilot (2020)`, `Pilot Extended`). A wrong title that reads like a tag (`French`) or an attached group (`-extra`) is not flagged.

## Suggested Episodes

A file has a suggestion when its name holds one Episode, its title is that of exactly one Episode of the Show and not of the one with its number, and it is not recorded in the Library for this Show. Specials, and Episodes that TMDB titles only `TBA` or `Episode` and a number, are never suggested. TMDB may not have the number in the name. The line is `<path>: numbered S01E04, suggested S01E05.`, or, when TMDB does not have the number, `<path>: numbered S01E11, which is not on TMDB, suggested S01E04.`

A Show under Matched with a suggestion has one answer for all its folders:

- **Not answered** (default): a file with a suggestion is not saved. It adds no Episode, is not extra and makes no other file extra.
- **Accept**: the file is used for the suggested Episode.
- **Reject**: the file is used for the number in its name, when TMDB has it.

An answer sends no request. The counts and the two other lists of every folder of the Show follow it at once; the section does not change, so no row moves. The status is `Suggested Episodes accepted for <Show> from <folder>. The counts are updated.` (a group: `for <Show>`), with `rejected` or `not answered` in place of `accepted`. A scan clears every answer. A choice of Show clears the answers of the Shows read again, and the status adds `The answer for <Show> is cleared, because its files were read again.` when a suggestion is left. In a group whose folders share an Episode, only the total of the group is what the saves add.

The folder's counts while its Show is not answered, the status after a scan or a choice of Show, and each Saved line of the report say how many files are not saved. A subscribed Show whose only news is a suggestion is under Matched when an answer can add an Episode; until it is answered, its counts say `No Episode will be added to the Library.` When neither answer adds an Episode, it is under Nothing to add, with its list and no select. An answer is kept only through the files it records. The next scan suggests the others again: an extra file, a rejected file whose number TMDB does not have, or a file for an Episode already in the Library. When a folder under Matched has a suggestion, the paragraph of "Layout" says so before the fieldset. A suggestion only under Nothing to add shows its list without the paragraph.

The save looks for suggestions again. An answer applies only to a file for which the server finds the same suggestion again. While the Show is not answered, every file with a suggestion is left out and counted. With or without an answer, so is a file whose suggestion is new, different or gone. A file is not left out when it has been recorded for the Show since, and a file that is no longer in the folder is not counted. A page loaded before this rule sends no suggestions: when the folder has one, its save is refused before anything is written, and that page shows the code `reload_page`.

## Which Show a folder has

The scan and the save use the same rule. In this order, the folder's Show is:

1. the one subscribed Show whose recorded Episode files lie in the folder, when there is exactly one;
2. the Show of the TVDB id in `tvshow.nfo`;
3. the Show with the title and year of the folder name, when TMDB has exactly one.

A Show chosen by the Admin wins over this rule when that folder is saved. A choice that adds no Episode records nothing, so the next scan does not keep it.

Recorded files come from a save or from a sonarr Migration. An Import records no path, so a folder with only imported files is matched by nfo or name. A save that adds no Episode records nothing, so the next scan matches the folder as it did before. When recorded files of two Shows lie in one folder, or TMDB no longer has the recorded Show, the nfo and the name are used.

Unsubscribing from a Show removes its records. A folder matched only by them is then to check again, and saving it from an older review is refused with `match_changed`. A record stays when its file is gone, and it wins over an nfo corrected later: to have the scan match the folder by its nfo or name, the Admin unsubscribes from the Show. **Change Show** gives a folder another Show, and removes no record. So a folder saved for both can have recorded files of two Shows: the nfo and the name are then used, until the Admin unsubscribes from the first. Records hold the full path. After a change of `library.tv` or a rename of the folder, they no longer count for it.

## Two folders for one Show

The folders of one Show form one group, subscribed to or not, and each is saved by itself, because saving only adds files. This case is usual: an Import files new Episodes in `Fallout (2024)` beside an existing `fallout_2024`. A Show not subscribed to has one choice, sent with each folder, and the first folder saved sets it. The review counts an Episode to add that is in both folders once, in the folder whose file is used, and lists the other file as `extra`. A save reads one folder at a time, so the first folder saved gets the Episode and its file is recorded, even a sample or a file the review listed as `extra`. Later scans keep the recorded file as the one used and list the other as extra. The Episode is in the Library either way, and the report gives the real counts, which can be split differently between the folders. Clearing a checkbox does not recount the review.

With Everything, an aired Episode is Wanted when it is not in the Library. So once one folder is saved, an aired Episode found only in a folder that is not saved, or not saved yet, is Wanted and may be downloaded, unless it is in the Library already. The page says so before the save, in a group not subscribed to. After the save, the report says it only for a folder that was selected and not saved (see "Save states"). With New Episodes only, such an Episode is Left out if it aired before the day the Show was subscribed to. A new scan lists it as an addition again, and saving that folder then adds it.

## Scan states

| State | What the Admin sees |
|---|---|
| Before a scan | Intro, scan button, empty status. |
| Scanning | The previous review, report and alert are removed. Status `Scanning the TV Library folder. This can take a minute or more.` |
| Scanned | Status `Scan finished: 2 to save, 1 to check, 1 with nothing to add. 1 file with a suggested Episode will not be saved.` The first three counts are of folders: `to save` is the number of checkboxes. The last sentence gives the total over all folders of the scan, and is left out when it is 0. Every folder under Matched is selected, every choice is `New Episodes only` and every answer is `Not answered`. Focus moves to the Review h2. |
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

A failed folder does not stop the run, except on 401 and 403. The report shows the count and the choice the server returns, not those of the review: a Show subscribed to since the scan keeps its own choice. A Saved line also gives the number of files left out that the server returns, as `1 file with a suggested Episode was not saved. Scan again to review.` or `2 files with a suggested Episode were not saved. Scan again to review.`, and nothing for 0. The last sentence does not promise an answer, because the Show can then be under Nothing to add. The number can be above 0 for an answered Show.

| Not saved because | Text after `<Show> from <folder>: ` |
|---|---|
| `folder_missing` | `Its folder is no longer there. Scan again.` |
| `match_changed` | `Its folder no longer matches this Show. Scan again.` |
| `folder_unreadable` | `Its folder cannot be read. Scan again.` |
| `fewer_files` | `Its folder has fewer files than this page showed. Scan again.` |
| `not_subscribed` | `Someone unsubscribed from it since the scan. Scan again.` |
| `missing`, `unreadable` | The scan's alert text. |
| 404 | `TMDB no longer knows this Show. Scan again and choose another.` |
| 502 (TMDB) | `TMDB is not responding. Try again later.` |
| 403 | `Only the Admin can save Shows.` The run stops, and the rows not sent are listed with the same text. The sentence below applies to these lines too. |
| Cut, network, other status or a malformed body | `No answer. It may have been saved. Scan again to see.` |

A Not saved line gets one more sentence after its text, `Another folder of this Show was saved with Everything, so Episodes in this one may be Wanted and downloaded.`, when another folder of the same Show was saved in this run and the server's answer says Everything. It applies whatever the reason, including to the rows not sent after a 403. The reason is that with Everything, each aired Episode that is not in the Library is Wanted, so an Episode that is only in the folder not saved can be downloaded.

`not_subscribed` exists because the Admin saw no choice for that row: saving it would bring back a Subscription someone just removed, with a choice nobody made. Files added since the scan, with the same match, are not a refusal: the report shows the real count. Fewer files than the page showed are a refusal, because a network mount that lists only some files would make the others Wanted. The server uses the count sent only for this check.

## Overlapping requests and leaving

One `busy` flag covers the scan and the whole save run. While it is set, the scan button, the save button, every Choose a Show and every Change Show under Nothing to add are `aria-disabled="true"`, keep focus and ignore clicks. Under Matched, the disabled fieldset disables Change Show. So a scan and a save never write the status line at the same time. A choice writes it after its dialog has closed.

| First, still pending | Second | Result |
|---|---|---|
| Scan | Save | Impossible: the review is removed when the scan starts. |
| Save run | Scan | The click is ignored. No scan answer can replace the save's status. |
| Scan or save | The same again | The click is ignored. |
| Save of row 1 | Save of row 2 | Sent only after row 1 is answered or has failed, so statuses follow page order. |
| Save run | Choose a Show or Change Show | The click is ignored. |
| Search or preview | Scan, save or another dialog | Impossible: the page behind the dialog is inert. |
| Search | Another search or close | The earlier answer is ignored. |
| Preview | Search or another choice | Ignored. |
| Preview | Cancel or Escape | The dialog closes, and the late answer changes nothing. |
| Choice not saved | Scan | The choice and the answer are discarded. |

- **Sign-out elsewhere:** the first 401 ends the run at once, sends no more rows and goes to the sign-in page. Shows already saved stay.
- **Leaving or reloading:** the run stops, and the request in flight may still be saved. The page returns to "before a scan". There is no leave warning because scanning again lists what is left.

## Refusal (`/library-scan`, User)

`h1` `Only the Admin can scan the Library.` and **Back to home**. The page does not call the API. The server also refuses a User's scan and save.

## Data the page needs

Fields only. The architect names and shapes them.

- **Scan, per folder:** folder name; file count (null when unreadable); outcome (matched or to check).
  - Matched: TMDB id, title, first-air year, poster URL; current choice (null when not subscribed to); number of Episodes that would be added; listed files, each with path relative to the folder, reason, Episodes (season, number; at most 20 that are not on TMDB, exactly one for `other_title`) and how many more there are; files whose title is that of exactly one other Episode, each with path, the number in its name, whether TMDB has that number, and that other Episode; a file recorded for this Show is never among them. When a folder of the Show has a file with a suggestion, each folder of the Show also has the number of Episodes that would be added and the listed files, once with all the Show's suggestions accepted and once with all rejected. They are chosen over all the Show's folders together: an Episode that several folders hold counts for one of them, and the total is what saving all of them adds, in any order.
  - To check: reason.
- **Scan refused:** reason.
- **Save sends:** folder name, file count shown, TMDB id shown, and the choice, which is absent for a Show shown as already subscribed to; for a folder whose Show the Admin chose, a flag that says so; the suggestions the scan or preview gave for that folder, an empty list when there are none. The answer of the Show, accept or reject, is sent with each of its folders and is absent when the Show is not answered. It applies to a file only when the server finds exactly the suggestion that was sent; any other file with a suggestion is left out and counted.
- **Preview sends:** TMDB id of the chosen Show; name and file count shown of the folder and of each other folder of that Show; then, in a second request, the Show left behind with its folders.
- **Preview answers:** one row per folder, in the shape of a matched scan row; or a refusal, with its reason and the folder's name when one folder causes it.
- **Save answers:** number of Episodes added, the Show's choice after the save and the number of files left out; or a refusal reason.
- **Search:** the title. Answer: per Show, TMDB id, title, first-air year, poster URL.

## Accessibility

- Tab order: Back to home, scan button, Choose a Show per To check row, then per Matched row, each where it is shown: for a folder alone in its Show, its checkbox, selects, Change Show and its summaries; for a group, the selects (Episodes wanted, then Suggested Episodes), then per folder its checkbox, Change Show and its summaries; then Save selected Shows, then under Nothing to add each folder's Change Show and then its summaries. In the dialog, focus starts in the field, then Search, Cancel and each Choose.
- Each row button is named `Choose a Show for <folder>` or `Change Show of <folder>`, and each result button `Choose <label>`, with `, TMDB <id>` when shown. The dialog is named by its h2.
- After a choice from To check, focus is on the next **Choose a Show** button there, else the previous one, else the Review h2; after a change, on the folder's **Change Show**. The page's status is set after the dialog closes, or it would not be announced.
- The label text `<Show> from <folder>` is the checkbox's name, so two folders of one Show stay distinct. The select of a Show with one folder has `aria-label="Episodes wanted for <Show> from <folder>"`, because two different Shows can have the same label; in a group it is `Episodes wanted for <Show>`. The select of the suggestions is `Suggested Episodes for <Show> from <folder>` or `Suggested Episodes for <Show>` in the same way. All begin with the visible label. Every summary names its folder.
- The poster has `alt=""` and is not rendered when its URL is null or fails, as on `/shows`.
- The page's only live regions are the one status and the alert. The dialog has its own pair, because the page's are inert behind it. The status gives one message per folder sent, one after a choice of Show and one after an answer. The review and report are read from the focused h2.
- `disabled` on the fieldset cannot drop focus, because the save button is outside it.
- Default colors and focus rings. State is always text. Labels, selects, buttons, summaries and the dialog's field have `min-height: 24px`.
- At 320px and 390px wide, and at 200% zoom, nothing scrolls sideways: `overflow-wrap: anywhere` on `p`, `li`, `label` and `summary`, `min-width: 0` on the fieldset, `max-width: 100%` on the select. The dialog has `overflow-wrap: anywhere`, and its input `max-width: 100%` and `box-sizing: border-box`. There are no breakpoints.

## Playwright targets

`getByRole('link', { name: 'Library scan' })` · `getByRole('button', { name: 'Scan the TV Library folder' })` · `getByRole('heading', { name: 'Review' })` · `getByRole('checkbox', { name: 'Fallout (2024) from fallout_2024' })` · `getByRole('combobox', { name: 'Episodes wanted for Fallout (2024) from fallout_2024' })` · `getByRole('combobox', { name: 'Episodes wanted for Paper Moons (2020)' })` (a group) · `getByRole('combobox', { name: 'Suggested Episodes for Fallout (2024) from fallout_2024' })` · `getByRole('combobox', { name: 'Suggested Episodes for <Show>' })` (a group) · `getByText('1 file with a suggested Episode in fallout_2024')` · `getByText('2 files not fully used in fallout_2024')` · `getByText('1 file matched by number with another title in fallout_2024')` · `getByRole('button', { name: 'Save selected Shows' })` · `getByRole('heading', { name: 'Report' })` · `getByRole('status')` / `getByRole('alert')` · `getByRole('button', { name: 'Choose a Show for night_ferry' })` · `getByRole('button', { name: 'Change Show of fallout_2024' })` · `getByRole('dialog', { name: 'Choose a Show for night_ferry' })`, and inside it `getByRole('textbox', { name: 'Show name' })`, `getByRole('button', { name: 'Choose Harbour Lights (2019)' })`, its status and its alert.

## UI acceptance criteria

1. Only the Admin sees the home link. A User on `/library-scan` sees the refusal, and no scan request is sent.
2. After a scan, and after a choice, every folder that is not a link is in exactly one of Matched, Nothing to add and To check, with its file count unless it cannot be read. Neither sends a save request.
3. Every folder under Matched is checked and shows the title, year and folder; the poster is shown once per Show. A Show not subscribed to has one select of Episodes wanted, which reads `New Episodes only`. A subscribed Show shows its kept choice and no select of Episodes wanted.
4. Each listed-file reason shows its text. A response with 5,000 listed files in one folder renders one closed `<details>` per list, and Save selected Shows is still reachable by keyboard.
5. Two folders for one Show follow the section above: they form one group in one section; not subscribed to, the group has one choice and says what Everything does to a folder not saved.
6. Save sends one request at a time, in page order, only for checked folders, with the folder, the file count, the TMDB id, the choice shown for its Show, the suggestions shown for the folder (an empty list when none), the answer of its Show when there is one and, for a chosen folder, the flag. During the run the rows are disabled, and the buttons of "Overlapping requests and leaving" are `aria-disabled` and ignore clicks.
7. One refused row among several leaves the others saved. The report lists it under Not saved with its reason, followed by the sentence of "Save states" when a folder of the same Show was saved with Everything, and focus is on the Report h2.
8. A 401 during a run sends no further request and opens the sign-in page. A 403 sends no further request and lists the unsent rows as not saved.
9. Each refused or failed scan shows its alert, no review, and focus on the scan button. Scanning again works.
10. At 320px nothing scrolls sideways, and every control works by keyboard.
11. Every To check row but `bad_name` and `unreadable` has Choose a Show. The dialog follows "Choose the Show of a folder": a scan sends no search, and opening the dialog sends one, unless the title is empty. The dialog shows only the latest answer and returns focus to its button on Cancel and Escape.
12. Choosing a result sends one preview, a second one for the Show left behind when it keeps folders, and no save. Folders move only when each answer is for the folders asked and its Show. A Show that other folders on the page have can be chosen: its folders are read together and shown as one group.
13. Each folder under Matched and Nothing to add has Change Show. Its dialog names the current Show and does not offer it, and a change follows "Choose the Show of a folder".
14. A flagged file is in the "matched by number with another title" list of its folder. It is in "not fully used" only when it is also an extra. The number of Episodes to add includes it unless it is an extra or already in the Library. 5,000 flagged files render one closed `<details>`.
15. In a group, 4px separate a folder's counts from its Change Show.
16. Each suggestion shows its path, number and suggested Episode, says when TMDB does not have the number, and is listed per folder, also under Nothing to add. The paragraph shows only when a folder under Matched has one.
17. While a Show is not answered, the counts of each folder with a suggestion say how many files are not saved, and no other list names such a file. The status after a scan or a choice of Show and the report say it too, singular for 1.
18. Each Show under Matched with a suggestion has one select of Suggested Episodes, which reads `Not answered` after a scan. An answer sends no request, updates the counts and lists of all the Show's folders, keeps the focus, sets the status and never moves the row. A subscribed Show is under Matched when an Episode would be added with no answer, with Accept or with Reject.
19. A choice of Show clears the answers of the Shows read again, and the status says so when a suggestion is left.

## Affected surfaces (hints)

`web/src/App.svelte` (home link, route), a new `LibraryScan.svelte`, a new Playwright spec, and the README. The home link goes after the Migration links because `sonarr.spec.ts` checks that `Manage Users` is directly followed by `Migrate from sonarr`. `artists.spec.ts` lists the Admin's home links exactly, so it gains `Library scan` at the end. New elements: `<select>` and `<details>`, both native. No other dependency.

## Open questions

None blocking.
