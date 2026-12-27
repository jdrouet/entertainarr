<script lang="ts">
  import { tick } from 'svelte'
  import { SvelteSet } from 'svelte/reactivity'
  import { call, isShow, label, type Show } from './api'

  type Episode = { season: number; number: number }
  type ListedFile = { path: string; reason: string; episodes: Episode[]; more: number }
  type Matched = {
    folder: string
    files: number
    match: {
      show: Show
      new_episodes_only: boolean | null
      episodes_to_add: number
      listed: ListedFile[]
    }
    to_check: null
  }
  type ToCheck = {
    folder: string
    files: number | null
    match: null
    to_check: { reason: string; show: Show | null }
  }
  type Folder = Matched | ToCheck
  // The choice is sent only for a Show that is not subscribed to.
  type Row = Matched & { selected: boolean; newOnly: boolean }

  const isEpisode = (v: unknown) =>
    typeof v === 'object' &&
    v !== null &&
    'season' in v &&
    typeof v.season === 'number' &&
    'number' in v &&
    typeof v.number === 'number'

  // The text of `extra` and `not_on_tmdb` names Episodes, so one of them must be there.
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
    (v.episodes.length > 0 || (v.reason !== 'extra' && v.reason !== 'not_on_tmdb')) &&
    'more' in v &&
    typeof v.more === 'number'

  const isMatch = (v: unknown) =>
    typeof v === 'object' &&
    v !== null &&
    'show' in v &&
    isShow(v.show) &&
    'new_episodes_only' in v &&
    (v.new_episodes_only === null || typeof v.new_episodes_only === 'boolean') &&
    'episodes_to_add' in v &&
    typeof v.episodes_to_add === 'number' &&
    'listed' in v &&
    Array.isArray(v.listed) &&
    v.listed.every(isListedFile)

  const isToCheck = (v: unknown, files: unknown) =>
    typeof v === 'object' &&
    v !== null &&
    'reason' in v &&
    typeof v.reason === 'string' &&
    'show' in v &&
    (isShow(v.show) || (v.show === null && v.reason !== 'two_folders')) &&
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
    match_changed: 'Its folder changed since the scan and no longer matches this Show. Scan again.',
    folder_unreadable: 'Its folder cannot be read. Scan again.',
    fewer_files: 'Its folder has fewer files than at the scan. Scan again.',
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
  const adminOnly = 'Only the Admin can save Shows.'
  const episodeCount = (n: number) => (n === 1 ? '1 Episode' : `${String(n)} Episodes`)
  const toAddText = (n: number) =>
    `${n === 0 ? 'No Episode' : episodeCount(n)} will be added to the Library.`

  function addedText(n: number) {
    if (n === 0) return 'No Episodes added to the Library.'
    return `${episodeCount(n)} added to the Library.`
  }

  const isSaved = (v: unknown): v is { episodes_added: number; new_episodes_only: boolean } =>
    typeof v === 'object' &&
    v !== null &&
    'episodes_added' in v &&
    typeof v.episodes_added === 'number' &&
    'new_episodes_only' in v &&
    typeof v.new_episodes_only === 'boolean'

  // Unreadable characters are replaced, so two `bad_name` files can share a path; each has one line.
  function listedFiles(listed: ListedFile[]) {
    const badNames = listed.filter((f) => f.reason === 'bad_name')
    const others = listed.filter((f) => f.reason !== 'bad_name')
    return badNames.length + new Set(others.map((f) => f.path)).size
  }

  function listedText({ reason, episodes, more }: ListedFile) {
    const codes = episodes.map((e) => `S${pad(e.season)}E${pad(e.number)}`).join(', ')
    if (reason === 'extra') return `extra file for ${codes}.`
    if (reason !== 'not_on_tmdb') return lookUp(listedReasons, reason) ?? reason
    if (more > 0) return `${codes} and ${String(more)} more are not on TMDB.`
    return `${codes} ${episodes.length === 1 ? 'is' : 'are'} not on TMDB.`
  }

  function checkText({ reason, show }: ToCheck['to_check']) {
    if (reason === 'two_folders' && show)
      return `Matches ${label(show)}, and so does another folder.`
    return lookUp(checkReasons, reason) ?? reason
  }

  const byShow = (a: Matched, b: Matched) =>
    label(a.match.show).localeCompare(label(b.match.show)) || a.folder.localeCompare(b.folder)

  function sections(folders: Folder[]) {
    const matched = folders.filter((f): f is Matched => f.match !== null).toSorted(byShow)
    const hasNothingToAdd = (f: Matched) =>
      f.match.new_episodes_only !== null && f.match.episodes_to_add === 0
    return {
      matched: matched
        .filter((f) => !hasNothingToAdd(f))
        .map((f): Row => ({ ...f, selected: true, newOnly: true })),
      nothingToAdd: matched.filter(hasNothingToAdd),
      toCheck: folders
        .filter((f): f is ToCheck => f.match === null)
        .toSorted((a, b) => a.folder.localeCompare(b.folder)),
    }
  }

  let busy = $state(false)
  let status = $state('')
  let error = $state('')
  let review = $state<ReturnType<typeof sections> | null>(null)
  let reviewHeading = $state<HTMLHeadingElement>()
  let report = $state<{ title: string; lines: string[] }[] | null>(null)
  let reportHeading = $state<HTMLHeadingElement>()
  let statusLine = $state<HTMLParagraphElement>()
  const broken = new SvelteSet<number>()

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
    review = null
    report = null
    error = ''
    status = 'Scanning the TV Library folder. This can take a minute or more.'
    try {
      const res = await call('POST', '/api/library-scan')
      const body: unknown = res.ok ? await res.json() : null
      if (isScan(body)) {
        review = sections(body.folders)
        status = `Scan finished: ${String(review.matched.length)} to save, ${String(review.toCheck.length)} to check, ${String(review.nothingToAdd.length)} with nothing to add.`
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
  async function send({ folder, files, match, newOnly }: Row) {
    try {
      const res = await call('POST', '/api/library-scan/shows', {
        folder,
        files,
        tmdb_id: match.show.tmdb_id,
        new_episodes_only: match.new_episodes_only === null ? newOnly : undefined,
      })
      const body: unknown = res.status === 200 || res.status === 409 ? await res.json() : null
      return { code: res.status, body }
    } catch {
      return { code: 0, body: null }
    }
  }

  function refusal(code: number, body: unknown) {
    if (code === 502) return alerts[502]
    const reason = code === 409 ? reasonOf(body) : ''
    return reason ? (lookUp(saveReasons, reason) ?? lookUp(alerts, reason) ?? reason) : noAnswer
  }

  async function save() {
    if (busy || !review) return
    const rows = review.matched.filter((r) => r.selected)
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
    const notSaved: string[] = []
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
        notSaved.push(...rows.slice(i).map((r) => `${rowName(r)}: ${adminOnly}`))
        break
      }
      if (code === 200 && isSaved(body))
        saved.push(
          `${rowName(row)}: ${addedText(body.episodes_added)} Episodes wanted: ${choice(body.new_episodes_only)}.`,
        )
      else notSaved.push(`${rowName(row)}: ${refusal(code, body)}`)
    }
    review = null
    report = [
      { title: 'Not saved', lines: notSaved },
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

{#snippet listedDetails(folder: string, listed: ListedFile[])}
  {#if listed.length > 0}
    <details>
      <summary>{fileCount(listedFiles(listed))} not fully used in {folder}</summary>
      <ul>
        {#each listed as file, j (j)}
          <li>{file.path}: {listedText(file)}</li>
        {/each}
      </ul>
    </details>
  {/if}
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
    <p>These folders are not saved. The next scan lists them again.</p>
    <ul>
      {#each review.toCheck as { folder, files, to_check }, i (i)}
        <li>{folder}: {files === null ? '' : `${fileCount(files)}. `}{checkText(to_check)}</li>
      {/each}
    </ul>
  {/if}
  {#if review.matched.length === 0}
    <p>Nothing to save.</p>
  {:else}
    <p>
      Nothing is saved until you select Save selected Shows. Keep this page open while it saves: if
      you leave, the Shows already saved stay, and you can scan again for the rest.
    </p>
    <p>
      With New Episodes only, Episodes that aired before today and have no file are Left out. With
      Everything, they are Wanted and searched for.
    </p>
    <fieldset disabled={busy}>
      <legend><h3>Matched</h3></legend>
      <ul>
        {#each review.matched as row, i (i)}
          <li>
            <label>
              <input type="checkbox" bind:checked={row.selected} />
              {@render poster(row.match.show)}
              {label(row.match.show)} from {row.folder}
            </label>
            <p>{fileCount(row.files)}. {toAddText(row.match.episodes_to_add)}</p>
            {#if row.match.new_episodes_only === null}
              <label>
                Episodes wanted
                <select
                  aria-label="Episodes wanted for {label(row.match.show)}"
                  bind:value={row.newOnly}
                >
                  <option value={true}>{choice(true)}</option>
                  <option value={false}>{choice(false)}</option>
                </select>
              </label>
            {:else}
              <p>
                Already subscribed. It keeps its choice: {choice(row.match.new_episodes_only)}.
              </p>
            {/if}
            {@render listedDetails(row.folder, row.match.listed)}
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
      {#each review.nothingToAdd as { folder, files, match }, i (i)}
        <li>
          {@render poster(match.show)}
          {label(match.show)} from {folder}
          <p>{fileCount(files)}. No Episode to add.</p>
          {@render listedDetails(folder, match.listed)}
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
  fieldset > ul > li {
    margin-bottom: 1em;
  }
  select {
    max-width: 100%;
  }
</style>
