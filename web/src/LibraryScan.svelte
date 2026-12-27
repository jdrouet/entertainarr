<script lang="ts">
  import { tick } from 'svelte'
  import { SvelteSet } from 'svelte/reactivity'
  import { call, isShow, label, type Show } from './api'

  type Matched = {
    folder: string
    files: number
    match: {
      show: Show
      new_episodes_only: boolean | null
      episodes_to_add: number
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

  const isMatch = (v: unknown) =>
    typeof v === 'object' &&
    v !== null &&
    'show' in v &&
    isShow(v.show) &&
    'new_episodes_only' in v &&
    (v.new_episodes_only === null || typeof v.new_episodes_only === 'boolean') &&
    'episodes_to_add' in v &&
    typeof v.episodes_to_add === 'number'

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

  const checkReasons: Record<string, string> = {
    no_match: 'No certain match on TMDB.',
    bad_name: 'Its name cannot be read.',
    unreadable: 'This folder cannot be read.',
  }
  const fileCount = (n: number) => (n === 1 ? '1 file' : `${String(n)} files`)

  function checkText({ reason, show }: ToCheck['to_check']) {
    if (reason === 'two_folders' && show)
      return `Matches ${label(show)}, and so does another folder.`
    return checkReasons[reason] ?? reason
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

  function fail() {
    status = ''
    error = 'The scan did not finish. Nothing was saved. Scan again.'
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
      } else if (res.status !== 401) fail()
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
  p {
    overflow-wrap: anywhere;
  }
  button {
    min-height: 24px;
  }
</style>
