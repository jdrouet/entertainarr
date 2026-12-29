<script lang="ts">
  import { tick } from 'svelte'
  import { SvelteMap, SvelteSet } from 'svelte/reactivity'
  import { call, isShow, label, type Show } from './api'
  import ShowPicker from './ShowPicker.svelte'

  type Episode = { season: number; number: number }
  type ListedFile = { path: string; reason: string; episodes: Episode[]; more: number }
  type Suggestion = { path: string; number: Episode; on_tmdb: boolean; suggested: Episode }
  // What saving a folder would add and list.
  type Outcome = { episodes_to_add: number; listed: ListedFile[] }
  type Matched = {
    folder: string
    files: number
    match: Outcome & {
      show: Show
      new_episodes_only: boolean | null
      suggested: Suggestion[]
      answers: { accepted: Outcome; rejected: Outcome } | null
    }
    to_check: null
    // The Admin chose the Show; the server then skips its own comparison when saving.
    picked?: boolean
  }
  type ToCheck = {
    folder: string
    files: number | null
    match: null
    to_check: { reason: string }
  }
  type Folder = Matched | ToCheck
  // The folders of one Show. `kept` is its choice, null when it is not subscribed to.
  type Group = { show: Show; kept: boolean | null; folders: Matched[] }

  const isEpisode = (v: unknown) =>
    typeof v === 'object' &&
    v !== null &&
    'season' in v &&
    typeof v.season === 'number' &&
    'number' in v &&
    typeof v.number === 'number'

  // The text of these reasons names Episodes, so one of them must be there.
  const namesEpisodes = ['extra', 'not_on_tmdb', 'other_title']
  const isListedFile = (v: unknown) =>
    typeof v === 'object' &&
    v !== null &&
    'path' in v &&
    typeof v.path === 'string' &&
    'reason' in v &&
    typeof v.reason === 'string' &&
    'episodes' in v &&
    Array.isArray(v.episodes) &&
    v.episodes.every(isEpisode) &&
    (v.episodes.length > 0 || !namesEpisodes.includes(v.reason)) &&
    'more' in v &&
    typeof v.more === 'number'

  const isSuggestion = (v: unknown) =>
    typeof v === 'object' &&
    v !== null &&
    'path' in v &&
    typeof v.path === 'string' &&
    'number' in v &&
    isEpisode(v.number) &&
    'on_tmdb' in v &&
    typeof v.on_tmdb === 'boolean' &&
    'suggested' in v &&
    isEpisode(v.suggested)

  const isOutcome = (v: unknown) =>
    typeof v === 'object' &&
    v !== null &&
    'episodes_to_add' in v &&
    typeof v.episodes_to_add === 'number' &&
    'listed' in v &&
    Array.isArray(v.listed) &&
    v.listed.every(isListedFile)

  const isAnswers = (v: unknown) =>
    typeof v === 'object' &&
    v !== null &&
    'accepted' in v &&
    isOutcome(v.accepted) &&
    'rejected' in v &&
    isOutcome(v.rejected)

  const isMatch = (v: unknown) =>
    typeof v === 'object' &&
    v !== null &&
    'show' in v &&
    isShow(v.show) &&
    'new_episodes_only' in v &&
    (v.new_episodes_only === null || typeof v.new_episodes_only === 'boolean') &&
    isOutcome(v) &&
    'suggested' in v &&
    Array.isArray(v.suggested) &&
    v.suggested.every(isSuggestion) &&
    'answers' in v &&
    (v.answers === null ? v.suggested.length === 0 : isAnswers(v.answers))

  const isToCheck = (v: unknown, files: unknown) =>
    typeof v === 'object' &&
    v !== null &&
    'reason' in v &&
    typeof v.reason === 'string' &&
    (v.reason === 'unreadable' ? files === null : typeof files === 'number')

  function isFolder(v: unknown): v is Folder {
    if (
      typeof v !== 'object' ||
      v === null ||
      !('folder' in v && typeof v.folder === 'string') ||
      !('files' in v && 'match' in v && 'to_check' in v)
    )
      return false
    return v.match === null
      ? isToCheck(v.to_check, v.files)
      : typeof v.files === 'number' && isMatch(v.match) && v.to_check === null
  }

  function isScan(v: unknown): v is { folders: Folder[] } {
    return (
      typeof v === 'object' &&
      v !== null &&
      'folders' in v &&
      Array.isArray(v.folders) &&
      v.folders.every(isFolder)
    )
  }

  const listedReasons: Record<string, string> = {
    no_number: 'no season and Episode number.',
    special: 'specials are not added.',
    bad_name: 'its name cannot be read.',
  }
  const checkReasons: Record<string, string> = {
    no_match: 'No certain match on TMDB.',
    bad_name: 'Its name cannot be read.',
    unreadable: 'This folder cannot be read.',
  }
  const alerts: Record<string, string> = {
    missing: 'The TV Library folder is missing. Check that its disk is mounted, then scan again.',
    empty:
      'The TV Library folder has no Show folder. Check that its disk is mounted, then scan again.',
    unreadable:
      'The TV Library folder cannot be read. Check its permissions and that its disk is mounted, then scan again.',
    403: 'Only the Admin can scan the Library.',
    502: 'TMDB is not responding. Try again later.',
  }
  const saveReasons: Record<string, string> = {
    folder_missing: 'Its folder is no longer there. Scan again.',
    match_changed: 'Its folder no longer matches this Show. Scan again.',
    folder_unreadable: 'Its folder cannot be read. Scan again.',
    fewer_files: 'Its folder has fewer files than this page showed. Scan again.',
    not_subscribed: 'Someone unsubscribed from it since the scan. Scan again.',
  }
  // Codes come from the answer, so `constructor` must not find an inherited member.
  const lookUp = (table: Record<string, string>, code: string | number) =>
    Object.hasOwn(table, code) ? table[code] : undefined
  const pad = (n: number) => String(n).padStart(2, '0')
  const fileCount = (n: number) => (n === 1 ? '1 file' : `${String(n)} files`)
  const choice = (newOnly: boolean) => (newOnly ? 'New Episodes only' : 'Everything')
  const rowName = ({ folder, match }: Matched) => `${label(match.show)} from ${folder}`
  const noAnswer = 'No answer. It may have been saved. Scan again to see.'
  const notRead = 'The files could not be read. Nothing changed. Try again.'
  const adminOnly = 'Only the Admin can save Shows.'
  const showGone = 'TMDB no longer knows this Show. Choose another.'
  const siblingWarning =
    'Another folder of this Show was saved with Everything, so Episodes in this one may be Wanted and downloaded.'
  const episodeCount = (n: number) => (n === 1 ? '1 Episode' : `${String(n)} Episodes`)
  const toAddText = (n: number) =>
    `${n === 0 ? 'No Episode' : episodeCount(n)} will be added to the Library.`

  // Empty for no file, so that it can end any line.
  const heldBackText = (n: number, verb = 'will not be') =>
    n === 0 ? '' : ` ${fileCount(n)} with a suggested Episode ${verb} saved.`

  function addedText(n: number) {
    if (n === 0) return 'No Episodes added to the Library.'
    return `${episodeCount(n)} added to the Library.`
  }

  type Saved = { episodes_added: number; new_episodes_only: boolean; undecided: number }
  const isSaved = (v: unknown): v is Saved =>
    typeof v === 'object' &&
    v !== null &&
    'episodes_added' in v &&
    typeof v.episodes_added === 'number' &&
    'new_episodes_only' in v &&
    typeof v.new_episodes_only === 'boolean' &&
    'undecided' in v &&
    typeof v.undecided === 'number'

  // Unreadable characters are replaced, so two `bad_name` files can share a path; each has one line.
  function listedFiles(listed: ListedFile[]) {
    const badNames = listed.filter((f) => f.reason === 'bad_name')
    const others = listed.filter((f) => f.reason !== 'bad_name')
    return badNames.length + new Set(others.map((f) => f.path)).size
  }

  const episodeCode = ({ season, number }: Episode) => `S${pad(season)}E${pad(number)}`

  const suggestedText = ({ number, on_tmdb, suggested }: Suggestion) =>
    `numbered ${episodeCode(number)}, ${on_tmdb ? '' : 'which is not on TMDB, '}suggested ${episodeCode(suggested)}.`

  function listedText({ reason, episodes, more }: ListedFile) {
    const codes = episodes.map(episodeCode).join(', ')
    if (reason === 'extra') return `extra file for ${codes}.`
    if (reason === 'other_title') return `matched by number, but its title is not that of ${codes}.`
    if (reason !== 'not_on_tmdb') return lookUp(listedReasons, reason) ?? reason
    if (more > 0) return `${codes} and ${String(more)} more are not on TMDB.`
    return `${codes} ${episodes.length === 1 ? 'is' : 'are'} not on TMDB.`
  }

  // Saving adds an Episode with no answer or with one of the two; the answer given does not count.
  const canAdd = ({ match }: Matched) =>
    [match, match.answers?.accepted, match.answers?.rejected].some(
      (o) => (o?.episodes_to_add ?? 0) > 0,
    )

  function sections(folders: Folder[]) {
    const matched = folders
      .filter((f): f is Matched => f.match !== null)
      .toSorted((a, b) => a.folder.localeCompare(b.folder))
    const byId: Record<number, Group> = {}
    for (const f of matched) {
      const { show, new_episodes_only: kept } = f.match
      byId[show.tmdb_id] ??= { show, kept, folders: [] }
      byId[show.tmdb_id].folders.push(f)
    }
    const groups = Object.values(byId).toSorted(
      (a, b) => label(a.show).localeCompare(label(b.show)) || a.show.tmdb_id - b.show.tmdb_id,
    )
    const hasSomethingToSave = (g: Group) => g.kept === null || g.folders.some(canAdd)
    return {
      matched: groups.filter(hasSomethingToSave),
      nothingToAdd: groups.filter((g) => !hasSomethingToSave(g)),
      toCheck: folders
        .filter((f): f is ToCheck => f.match === null)
        .toSorted((a, b) => a.folder.localeCompare(b.folder)),
    }
  }

  const folderCount = (groups: Group[]) => groups.reduce((n, g) => n + g.folders.length, 0)

  let busy = $state(false)
  let status = $state('')
  let error = $state('')
  // The rows are never copied or changed, so they can be compared by identity.
  let scanned = $state.raw<Folder[] | null>(null)
  const review = $derived(scanned && sections(scanned))
  const cleared = new SvelteSet<string>()
  // By TMDB id; no entry means New Episodes only.
  const choices = new SvelteMap<number, boolean>()
  const newOnly = (tmdbId: number) => choices.get(tmdbId) ?? true
  // By TMDB id, true for Accept; no entry means not answered.
  const answers = new SvelteMap<number, boolean>()
  let reviewHeading = $state<HTMLHeadingElement>()
  let report = $state<{ title: string; lines: string[] }[] | null>(null)
  let reportHeading = $state<HTMLHeadingElement>()
  let statusLine = $state<HTMLParagraphElement>()
  let checkList = $state<HTMLUListElement>()
  const broken = new SvelteSet<number>()
  type Opening = { row: Folder; files: number; button: HTMLButtonElement }
  // A new object for each opening, so that the same row gets a new dialog.
  let opening = $state.raw<Opening | null>(null)

  function outcome({ match }: Matched): Outcome {
    const accept = answers.get(match.show.tmdb_id)
    if (accept === undefined || !match.answers) return match
    return accept ? match.answers.accepted : match.answers.rejected
  }

  function setAnswer(tmdbId: number, name: string, accept: boolean | null) {
    if (accept === null) answers.delete(tmdbId)
    else answers.set(tmdbId, accept)
    error = ''
    const what = accept === null ? 'not answered' : accept ? 'accepted' : 'rejected'
    status = `Suggested Episodes ${what} for ${name}. The counts are updated.`
  }

  // Forgets the answer of a Show whose files were read again; says so if a suggestion is left.
  function dropAnswer({ tmdb_id }: Show, name: string, rows: Matched[]) {
    return answers.delete(tmdb_id) && rows.some((f) => f.match.suggested.length > 0)
      ? ` The answer for ${name} is cleared, because its files were read again.`
      : ''
  }

  // Safari does not focus a clicked button, and the dialog gives the focus back to what had it.
  function openPicker(row: Folder, files: number, button: HTMLButtonElement) {
    if (busy) return
    button.focus()
    opening = { row, files, button }
  }

  // The rows in the order asked, the text of a refusal, or null on the way to sign-in.
  async function readFolders(tmdb_id: number, asked: { folder: string; files: number }[]) {
    try {
      const res = await call('POST', '/api/library-scan/preview', {
        tmdb_id,
        folders: asked.map(({ folder, files }) => ({ folder, files })),
      })
      if (res.status === 401) return null
      if (!res.ok) return previewRefusal(res.status, res.status === 409 ? await res.json() : null)
      const body: unknown = await res.json()
      if (isScan(body) && body.folders.length === asked.length) {
        const read = asked.map(({ folder }) =>
          body.folders.find(
            (f): f is Matched => f.folder === folder && f.match?.show.tmdb_id === tmdb_id,
          ),
        )
        if (read.every((f) => f !== undefined)) return read
      }
      return notRead
    } catch {
      return notRead
    }
  }

  async function preview({ row, files, button }: Opening, { tmdb_id }: Show) {
    // The server reads all the folders of a Show together.
    const siblings = scanned?.filter((f): f is Matched => f.match?.show.tmdb_id === tmdb_id) ?? []
    const read = await readFolders(tmdb_id, [{ folder: row.folder, files }, ...siblings])
    if (!Array.isArray(read)) return read
    // The Show left behind is read too: a file listed as extra may now be one to add.
    const old = row.match?.show
    const left =
      scanned?.filter(
        (f): f is Matched => f !== row && !!old && f.match?.show.tmdb_id === old.tmdb_id,
      ) ?? []
    let behind: Matched[] = []
    if (old && left.length > 0) {
      const again = await readFolders(old.tmdb_id, left)
      // Choosing another result would not help here.
      if (again === showGone)
        return `TMDB no longer knows ${label(old)}. Nothing changed. Scan again.`
      if (!Array.isArray(again)) return again
      behind = again
    }
    return (name: string) =>
      void apply([row, ...siblings, ...left], [...read, ...behind], read.length, button, name)
  }

  // Replaces those very rows: another folder can be displayed with the same name.
  async function apply(
    asked: Folder[],
    read: Matched[],
    // How many of them are of the chosen Show.
    joined: number,
    button: HTMLButtonElement,
    showName: string,
  ) {
    error = ''
    // Taken before the rows change, while the chosen one is still between its neighbours.
    const buttons: (HTMLButtonElement | undefined)[] = [
      ...(checkList?.querySelectorAll('button') ?? []),
    ]
    const i = buttons.indexOf(button)
    const next = buttons[i + 1] ?? buttons[i - 1]
    const [opened] = read
    const shown = read.slice(0, joined)
    const old = asked[0].match?.show
    const dropped =
      dropAnswer(opened.match.show, showName, shown) +
      (old ? dropAnswer(old, label(old), read.slice(joined)) : '')
    scanned =
      scanned?.map((f) => {
        const i = asked.indexOf(f)
        if (i === -1) return f
        // Only the folder the dialog was opened from becomes picked; the others stay as they were.
        return { ...read[i], picked: i === 0 || (f.match !== null && f.picked) }
      }) ?? null
    cleared.delete(opened.folder)
    await tick()
    // A changed folder keeps the focus on its own button, in its new place.
    const target =
      asked[0].match === null
        ? next
        : [...document.querySelectorAll('button')].find(
            (b) => b.getAttribute('aria-label') === `Change Show of ${opened.folder}`,
          )
    ;(target ?? reviewHeading)?.focus()
    const { new_episodes_only: kept, episodes_to_add: add } = opened.match
    const none = kept !== null && !shown.some(canAdd)
    const toAdd = none ? 'No Episode to add.' : toAddText(add)
    const shared = joined > 1 ? ` ${String(joined)} folders are matched to this Show.` : ''
    const held = heldBackText(opened.match.suggested.length)
    status = `${opened.folder} is matched to ${showName}. ${fileCount(opened.files)}. ${toAdd}${held}${shared}${dropped}`
  }

  const reasonOf = (body: unknown) =>
    typeof body === 'object' && body !== null && 'reason' in body && typeof body.reason === 'string'
      ? body.reason
      : ''

  function fail(cause: string | number = '') {
    status = ''
    error = lookUp(alerts, cause) ?? 'The scan did not finish. Nothing was saved. Scan again.'
  }

  async function scan() {
    if (busy) return
    busy = true
    scanned = null
    cleared.clear()
    choices.clear()
    answers.clear()
    report = null
    error = ''
    status = 'Scanning the TV Library folder. This can take a minute or more.'
    try {
      const res = await call('POST', '/api/library-scan')
      const body: unknown = res.ok ? await res.json() : null
      if (isScan(body)) {
        scanned = body.folders
        const { matched, toCheck, nothingToAdd } = sections(body.folders)
        const held = body.folders.reduce((n, f) => n + (f.match?.suggested.length ?? 0), 0)
        status = `Scan finished: ${String(folderCount(matched))} to save, ${String(toCheck.length)} to check, ${String(folderCount(nothingToAdd))} with nothing to add.${heldBackText(held)}`
        await tick()
        reviewHeading?.focus()
      } else if (res.status !== 401) {
        fail(res.status === 409 ? reasonOf(await res.json()) : res.status)
      }
    } catch {
      fail()
    }
    busy = false
  }

  // The status and alert can be far above the save button on a long page.
  async function showStatus() {
    await tick()
    statusLine?.scrollIntoView({ block: 'nearest' })
  }

  // Status 0 stands for no readable answer.
  async function send({ folder, files, match, picked }: Matched) {
    try {
      const res = await call('POST', '/api/library-scan/shows', {
        folder,
        files,
        tmdb_id: match.show.tmdb_id,
        new_episodes_only:
          match.new_episodes_only === null ? newOnly(match.show.tmdb_id) : undefined,
        picked,
        suggestions: match.suggested,
        accept_suggestions: answers.get(match.show.tmdb_id),
      })
      const body: unknown = res.status === 200 || res.status === 409 ? await res.json() : null
      return { code: res.status, body }
    } catch {
      return { code: 0, body: null }
    }
  }

  function refusal(code: number, body: unknown) {
    if (code === 404) return 'TMDB no longer knows this Show. Scan again and choose another.'
    if (code === 502) return alerts[502]
    const reason = code === 409 ? reasonOf(body) : ''
    return reason ? (lookUp(saveReasons, reason) ?? lookUp(alerts, reason) ?? reason) : noAnswer
  }

  function previewRefusal(code: number, body: unknown) {
    if (code === 404) return showGone
    if (code === 403 || code === 502) return alerts[code]
    const reason = reasonOf(body)
    if (reason === 'missing' || reason === 'unreadable') return alerts[reason]
    const oneFolder =
      reason === 'folder_missing' || reason === 'folder_unreadable' || reason === 'fewer_files'
    return oneFolder &&
      typeof body === 'object' &&
      body !== null &&
      'folder' in body &&
      typeof body.folder === 'string'
      ? `Nothing changed. ${body.folder}: ${saveReasons[reason]}`
      : notRead
  }

  async function save() {
    if (busy || !review) return
    const rows = review.matched.flatMap((g) => g.folders).filter((f) => !cleared.has(f.folder))
    if (rows.length === 0) {
      status = ''
      // A screen reader stays silent if the same alert is only set again.
      error = ''
      await tick()
      error = 'Select at least one Show.'
      await showStatus()
      return
    }
    busy = true
    error = ''
    const saved: string[] = []
    const notSaved: { tmdbId: number; text: string }[] = []
    // Shows the server answered Everything for; a later folder can decide an earlier line.
    const everything = new SvelteSet<number>()
    const refused = (r: Matched, why: string) =>
      notSaved.push({ tmdbId: r.match.show.tmdb_id, text: `${rowName(r)}: ${why}` })
    for (const [i, row] of rows.entries()) {
      status = `Saving ${String(i + 1)} of ${String(rows.length)}: ${label(row.match.show)}.`
      if (i === 0) await showStatus()
      const { code, body } = await send(row)
      // `call` is already on its way to sign-in.
      if (code === 401) {
        busy = false
        return
      }
      if (code === 403) {
        for (const r of rows.slice(i)) refused(r, adminOnly)
        break
      }
      if (code === 200 && isSaved(body)) {
        const { undecided } = body
        const verb = undecided === 1 ? 'was not' : 'were not'
        const held = undecided === 0 ? '' : `${heldBackText(undecided, verb)} Scan again to review.`
        saved.push(
          `${rowName(row)}: ${addedText(body.episodes_added)} Episodes wanted: ${choice(body.new_episodes_only)}.${held}`,
        )
        if (!body.new_episodes_only) everything.add(row.match.show.tmdb_id)
      } else refused(row, refusal(code, body))
    }
    scanned = null
    report = [
      {
        title: 'Not saved',
        lines: notSaved.map(({ tmdbId, text }) =>
          everything.has(tmdbId) ? `${text} ${siblingWarning}` : text,
        ),
      },
      { title: 'Saved', lines: saved },
    ]
    status =
      notSaved.length === 0
        ? `Finished: ${String(saved.length)} saved.`
        : `Finished: ${String(saved.length)} saved, ${String(notSaved.length)} not saved.`
    busy = false
    await tick()
    reportHeading?.focus()
  }
</script>

{#snippet poster(s: Show)}
  {#if s.poster_url && !broken.has(s.tmdb_id)}
    <img
      src={s.poster_url}
      alt=""
      width="46"
      height="69"
      loading="lazy"
      onerror={() => broken.add(s.tmdb_id)}
    />
  {/if}
{/snippet}

{#snippet listedDetails(row: Matched)}
  {@const { folder, match } = row}
  {@const { suggested } = match}
  {@const { listed } = outcome(row)}
  {@const unused = listed.filter((f) => f.reason !== 'other_title')}
  {@const titled = listed.filter((f) => f.reason === 'other_title')}
  {@render fileList(
    `${fileCount(suggested.length)} with a suggested Episode in ${folder}`,
    suggested.map((f) => `${f.path}: ${suggestedText(f)}`),
  )}
  {@render fileList(
    `${fileCount(listedFiles(unused))} not fully used in ${folder}`,
    unused.map((f) => `${f.path}: ${listedText(f)}`),
  )}
  {@render fileList(
    `${fileCount(listedFiles(titled))} matched by number with another title in ${folder}`,
    titled.map((f) => `${f.path}: ${listedText(f)}`),
  )}
{/snippet}

{#snippet fileList(summary: string, lines: string[])}
  {#if lines.length > 0}
    <details>
      <summary>{summary}</summary>
      <ul>
        {#each lines as line, j (j)}
          <li>{line}</li>
        {/each}
      </ul>
    </details>
  {/if}
{/snippet}

{#snippet wanted({ show, kept }: Group, name: string)}
  {#if kept === null}
    <label>
      Episodes wanted
      <select
        aria-label="Episodes wanted for {name}"
        bind:value={() => newOnly(show.tmdb_id), (v) => choices.set(show.tmdb_id, v)}
      >
        <option value={true}>{choice(true)}</option>
        <option value={false}>{choice(false)}</option>
      </select>
    </label>
  {:else}
    <p>Already subscribed. It keeps its choice: {choice(kept)}.</p>
  {/if}
{/snippet}

{#snippet suggestedAnswer({ show, folders }: Group, name: string)}
  {#if folders.some((f) => f.match.suggested.length > 0)}
    <label>
      Suggested Episodes
      <select
        aria-label="Suggested Episodes for {name}"
        bind:value={
          () => answers.get(show.tmdb_id) ?? null,
          (v) => {
            setAnswer(show.tmdb_id, name, v)
          }
        }
      >
        <option value={null}>Not answered</option>
        <option value={true}>Accept</option>
        <option value={false}>Reject</option>
      </select>
    </label>
  {/if}
{/snippet}

{#snippet changeShow(row: Matched)}
  <button
    type="button"
    aria-label="Change Show of {row.folder}"
    aria-disabled={busy ? 'true' : undefined}
    onclick={(e) => {
      openPicker(row, row.files, e.currentTarget)
    }}
  >
    Change Show
  </button>
{/snippet}

<!-- A folder with its checkbox; a group shows the poster once, above its folders. -->
{#snippet selectable(row: Matched, withPoster: boolean)}
  <label>
    <input
      type="checkbox"
      bind:checked={
        () => !cleared.has(row.folder),
        (v) => (v ? cleared.delete(row.folder) : cleared.add(row.folder))
      }
    />
    {#if withPoster}{@render poster(row.match.show)}{/if}
    {rowName(row)}
  </label>
  {@const held = heldBackText(answers.has(row.match.show.tmdb_id) ? 0 : row.match.suggested.length)}
  <p>{fileCount(row.files)}. {toAddText(outcome(row).episodes_to_add)}{held}</p>
{/snippet}

{#snippet unchanged(row: Matched)}
  {rowName(row)}
  <p>{fileCount(row.files)}. No Episode to add.{heldBackText(row.match.suggested.length)}</p>
  {@render changeShow(row)}
  {@render listedDetails(row)}
{/snippet}

<h1>Library scan</h1>
<a href="/">Back to home</a>
<p>
  Each folder in the TV Library folder is read as one Show. Links are not listed. No file is moved,
  renamed or changed.
</p>
<button type="button" aria-disabled={busy ? 'true' : undefined} onclick={scan}>
  Scan the TV Library folder
</button>
<p role="status" bind:this={statusLine}>{status}</p>
{#if error}<p role="alert">{error}</p>{/if}
{#if review}
  <h2 tabindex="-1" bind:this={reviewHeading}>Review</h2>
  <h3>To check</h3>
  {#if review.toCheck.length === 0}
    <p>None.</p>
  {:else}
    <p>
      These folders are not saved. Choose a Show for a folder, or leave it: the next scan lists it
      again.
    </p>
    <ul bind:this={checkList}>
      {#each review.toCheck as row (row)}
        {@const { folder, files, to_check } = row}
        {@const why = lookUp(checkReasons, to_check.reason) ?? to_check.reason}
        <li>
          {folder}: {files === null ? '' : `${fileCount(files)}. `}{why}
          <!-- The server cannot save a `bad_name` or unreadable folder; the latter has no count. -->
          {#if files !== null && to_check.reason !== 'bad_name'}
            <button
              type="button"
              aria-label="Choose a Show for {folder}"
              aria-disabled={busy ? 'true' : undefined}
              onclick={(e) => {
                openPicker(row, files, e.currentTarget)
              }}
            >
              Choose a Show
            </button>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
  {#if review.matched.length === 0}
    <p>Nothing to save.</p>
  {:else}
    <p>
      Nothing is saved until you select Save selected Shows. Keep this page open while it saves: if
      you leave, the Shows already saved stay, and you can scan again for the rest. A new scan
      discards the choices you have not saved.
    </p>
    <p>
      With New Episodes only, Episodes that aired before today and are not added to the Library are
      Left out. With Everything, they are Wanted and searched for.
    </p>
    {#if review.matched.some((g) => g.folders.some((f) => f.match.suggested.length > 0))}
      <p>
        Some files have the title of another Episode than the one they are numbered as. For each
        Show under Matched, Accept uses the suggested Episodes, and Reject uses the numbers in the
        file names. With no answer, these files are not saved. After Reject, a file whose number is
        not on TMDB is not saved either. With Everything, an aired Episode found only in a file that
        is not saved is Wanted and may be downloaded.
      </p>
    {/if}
    <fieldset disabled={busy}>
      <legend><h3>Matched</h3></legend>
      <ul>
        {#each review.matched as group (group.show.tmdb_id)}
          {@const { show, folders } = group}
          <li>
            {#if folders.length === 1}
              {@render selectable(folders[0], true)}
              {@render wanted(group, rowName(folders[0]))}
              {@render suggestedAnswer(group, rowName(folders[0]))}
              {@render changeShow(folders[0])}
              {@render listedDetails(folders[0])}
            {:else}
              {@render poster(show)}
              {label(show)}
              <p>
                {folders.length} folders are matched to this Show. An Episode in more than one selected
                folder is added once.
              </p>
              {#if group.kept === null}
                <p>With Everything, Episodes found only in a folder you do not save are Wanted.</p>
              {/if}
              {@render wanted(group, label(show))}
              {@render suggestedAnswer(group, label(show))}
              <ul>
                {#each folders as row (row.folder)}
                  <li>
                    {@render selectable(row, false)}
                    {@render changeShow(row)}
                    {@render listedDetails(row)}
                  </li>
                {/each}
              </ul>
            {/if}
          </li>
        {/each}
      </ul>
    </fieldset>
    <button type="button" aria-disabled={busy ? 'true' : undefined} onclick={save}>
      Save selected Shows
    </button>
  {/if}
  <h3>Nothing to add</h3>
  {#if review.nothingToAdd.length === 0}
    <p>None.</p>
  {:else}
    <ul>
      {#each review.nothingToAdd as { show, folders } (show.tmdb_id)}
        <li>
          {@render poster(show)}
          {#if folders.length === 1}
            {@render unchanged(folders[0])}
          {:else}
            {label(show)}
            <p>{folders.length} folders are matched to this Show.</p>
            <ul>
              {#each folders as row (row.folder)}
                <li>{@render unchanged(row)}</li>
              {/each}
            </ul>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
{/if}
{#if report}
  <h2 tabindex="-1" bind:this={reportHeading}>Report</h2>
  <p>Wanted Episodes wait for the usual periodic search.</p>
  {#each report as { title, lines } (title)}
    <h3>{title}</h3>
    {#if lines.length === 0}
      <p>None.</p>
    {:else}
      <ul>
        {#each lines as line, i (i)}
          <li>{line}</li>
        {/each}
      </ul>
    {/if}
  {/each}
{/if}

{#if opening}
  {@const chosen = opening}
  {#key chosen}
    <ShowPicker
      folder={chosen.row.folder}
      files={fileCount(chosen.files)}
      current={chosen.row.match}
      {poster}
      preview={(show: Show) => preview(chosen, show)}
      onclose={() => {
        opening = null
      }}
    />
  {/key}
{/if}

<style>
  li,
  p,
  label,
  summary {
    overflow-wrap: anywhere;
  }
  button,
  summary,
  label,
  select {
    min-height: 24px;
  }
  fieldset {
    min-width: 0;
  }
  label {
    display: block;
  }
  li:has(> button) {
    margin-bottom: 0.5em;
  }
  fieldset > ul > li {
    margin-bottom: 1em;
  }
  li > ul {
    margin-top: 0.5em;
  }
  li > ul > li + li {
    margin-top: 0.5em;
  }
  li li > p {
    margin-block: 0;
  }
  select {
    max-width: 100%;
  }
  label + label {
    margin-top: 8px;
  }
  label + button {
    margin-top: 8px;
  }
  button + details,
  details + details {
    margin-top: 0.25em;
  }
  li li > button {
    margin-top: 4px;
  }
</style>
