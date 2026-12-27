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
  // Codes come from the answer, so `constructor` must not find an inherited member.
  const lookUp = (table: Record<string, string>, code: string | number) =>
    Object.hasOwn(table, code) ? table[code] : undefined
  const pad = (n: number) => String(n).padStart(2, '0')
  const fileCount = (n: number) => (n === 1 ? '1 file' : `${String(n)} files`)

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
      matched: matched.filter((f) => !hasNothingToAdd(f)),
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
    error = ''
    status = 'Scanning the TV Library folder. This can take a minute or more.'
    try {
      const res = await call('POST', '/api/library-scan')
      const body: unknown = res.ok ? await res.json() : null
      if (isScan(body)) {
        review = sections(body.folders)
        status = `Scan finished: ${String(review.matched.length)} matched, ${String(review.toCheck.length)} to check, ${String(review.nothingToAdd.length)} with nothing to add.`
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

{#snippet shows(rows: Matched[], note: string)}
  {#if rows.length === 0}
    <p>None.</p>
  {:else}
    <ul>
      {#each rows as { folder, files, match }, i (i)}
        <li>
          {@render poster(match.show)}
          {label(match.show)} from {folder}
          <p>{fileCount(files)}.{note}</p>
          {#if match.listed.length > 0}
            <details>
              <summary>{fileCount(listedFiles(match.listed))} not fully used in {folder}</summary>
              <ul>
                {#each match.listed as file, j (j)}
                  <li>{file.path}: {listedText(file)}</li>
                {/each}
              </ul>
            </details>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
{/snippet}

<h1>Library scan</h1>
<a href="/">Back to home</a>
<p>
  Each folder in the TV Library folder is read as one Show. Links are not listed. This page shows
  what a scan finds and saves nothing.
</p>
<button type="button" aria-disabled={busy ? 'true' : undefined} onclick={scan}>
  Scan the TV Library folder
</button>
<p role="status">{status}</p>
{#if error}<p role="alert">{error}</p>{/if}
{#if review}
  <h2 tabindex="-1" bind:this={reviewHeading}>Review</h2>
  <h3>Matched</h3>
  {@render shows(review.matched, '')}
  <h3>Nothing to add</h3>
  {@render shows(review.nothingToAdd, ' No Episode to add.')}
  <h3>To check</h3>
  {#if review.toCheck.length === 0}
    <p>None.</p>
  {:else}
    <ul>
      {#each review.toCheck as { folder, files, to_check }, i (i)}
        <li>{folder}: {files === null ? '' : `${fileCount(files)}. `}{checkText(to_check)}</li>
      {/each}
    </ul>
  {/if}
{/if}

<style>
  li,
  p,
  summary {
    overflow-wrap: anywhere;
  }
  button,
  summary {
    min-height: 24px;
  }
</style>
