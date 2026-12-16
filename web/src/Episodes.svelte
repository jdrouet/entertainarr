<script lang="ts">
  import { call, isShow, label } from './api'

  const { id }: { id: string } = $props()

  type Episode = {
    season: number
    number: number
    title: string
    air_date: string | null
    status: 'library' | 'wanted' | 'not_aired'
    download: Download | null
  }

  type Download =
    | { state: 'searching' }
    | { state: 'downloading'; progress: number | null }
    | { state: 'not_found' | 'failed'; searched_at: number }
    | { state: 'import_failed'; error: string }

  const couldNot = 'Could not start the search. Try again.'
  const text = { library: 'In Library', wanted: 'Wanted', not_aired: 'Not aired yet' }

  function isDownload(v: unknown): v is Download {
    if (typeof v !== 'object' || v === null || !('state' in v)) return false
    if (v.state === 'searching') return true
    if (v.state === 'downloading')
      return (
        'progress' in v &&
        (v.progress === null ||
          (Number.isInteger(v.progress) && Number(v.progress) >= 0 && Number(v.progress) <= 100))
      )
    if (v.state === 'import_failed') return 'error' in v && typeof v.error === 'string'
    return (
      (v.state === 'not_found' || v.state === 'failed') &&
      'searched_at' in v &&
      typeof v.searched_at === 'number' &&
      Number.isInteger(v.searched_at) &&
      Number.isFinite(new Date(v.searched_at * 1000).getTime())
    )
  }

  function isEpisode(v: unknown): v is Episode {
    return (
      typeof v === 'object' &&
      v !== null &&
      'season' in v &&
      typeof v.season === 'number' &&
      'number' in v &&
      typeof v.number === 'number' &&
      'title' in v &&
      typeof v.title === 'string' &&
      'air_date' in v &&
      (v.air_date === null || typeof v.air_date === 'string') &&
      'status' in v &&
      (v.status === 'library' || v.status === 'wanted' || v.status === 'not_aired') &&
      'download' in v &&
      (v.download === null || isDownload(v.download))
    )
  }

  let missing = $state(false)
  let title = $state('Episodes')
  let episodes = $state<Episode[] | null>(null)
  let error = $state('')
  let refreshFailed = $state(false)
  let status = $state('')
  let searchError = $state('')
  let posting = $state(false)
  let awaitingResult = false
  let marked: string[] = []
  let loads = 0
  let timer: ReturnType<typeof setTimeout> | undefined
  let unmounted = false
  const seasons = $derived([...new Set((episodes ?? []).map((e) => e.season))])
  const active = $derived(
    !missing &&
      (episodes ?? []).some(
        (e) =>
          e.status === 'wanted' &&
          (e.download?.state === 'searching' || e.download?.state === 'downloading'),
      ),
  )

  const searching = (e: Episode) => e.download?.state === 'searching'
  const hasWanted = $derived((episodes ?? []).some((e) => e.status === 'wanted'))
  const busy = $derived(posting || (episodes ?? []).some(searching))
  const key = (e: Episode) => `${String(e.season)}:${String(e.number)}`

  const lastSearch = ' · last search '
  const stamp = (seconds: number) => new Date(seconds * 1000)

  function note(d: Download) {
    if (d.state === 'searching') return 'Searching…'
    if (d.state === 'downloading')
      return d.progress === null ? 'Downloading' : `Downloading ${String(d.progress)}%`
    if (d.state === 'import_failed') return `Import failed: ${d.error}`
    return d.state === 'failed' ? 'Search failed' : 'No release found'
  }

  function fail() {
    if (episodes === null) error = 'Something went wrong. Try again.'
    else refreshFailed = true
  }

  function finish(list: Episode[]) {
    if (!awaitingResult || list.some(searching)) return
    awaitingResult = false
    const final = list.filter((e) => marked.includes(key(e)))
    const count = (state: string) => final.filter((e) => e.download?.state === state).length
    const failures = count('failed')
    status = `Search finished: ${String(count('downloading'))} downloading, ${String(count('not_found'))} with no release found${failures > 0 ? `, ${String(failures)} failed` : ''}.`
  }

  async function loadEpisodes() {
    clearTimeout(timer)
    const n = ++loads
    try {
      const res = await call('GET', `/api/subscriptions/${id}/episodes`)
      const body: unknown = res.ok ? await res.json() : null
      if (n !== loads) return
      if ((res.status === 404 || res.status === 400) && episodes === null) missing = true
      else if (Array.isArray(body) && body.every(isEpisode)) {
        episodes = body
        refreshFailed = false
        finish(body)
      } else if (res.status !== 401) fail()
    } catch {
      if (n !== loads) return
      fail()
    }
    if (active && !unmounted) timer = setTimeout(() => void loadEpisodes(), 5000)
  }

  async function searchNow() {
    if (busy) return
    status = ''
    searchError = ''
    posting = true
    try {
      const res = await call('POST', `/api/subscriptions/${id}/search`)
      if (res.status === 202) {
        const rows = (episodes ?? []).filter(
          (e) =>
            e.status === 'wanted' &&
            e.download?.state !== 'downloading' &&
            e.download?.state !== 'import_failed',
        )
        marked = rows.map(key)
        episodes = (episodes ?? []).map((e) =>
          marked.includes(key(e)) ? { ...e, download: { state: 'searching' } } : e,
        )
        status = `Searching for ${String(rows.length)} Wanted Episodes…`
        posting = false
        awaitingResult = true
        // Starts synchronously, so a pre-click poll can no longer land on the marks.
        void loadEpisodes()
        return
      }
      if (res.status === 404) {
        missing = true
        clearTimeout(timer)
        loads++
      } else if (res.status !== 401) searchError = couldNot
    } catch {
      searchError = couldNot
    }
    posting = false
    if (!missing) void loadEpisodes()
  }

  async function loadTitle() {
    try {
      const res = await call('GET', '/api/subscriptions')
      const shows: unknown = res.ok ? await res.json() : null
      const found = Array.isArray(shows)
        ? shows.filter(isShow).find((s) => s.tmdb_id === Number(id))
        : undefined
      if (found) title = label(found)
    } catch {
      // The heading keeps its default.
    }
  }

  function start() {
    if (/^\d+$/.test(id)) {
      void loadEpisodes()
      void loadTitle()
    } else missing = true
  }

  start()

  $effect(() => () => {
    unmounted = true
    clearTimeout(timer)
  })
</script>

{#if missing}
  <h1>This Show is not in the Subscriptions.</h1>
  <a href="/shows">Back to Shows</a>
{:else}
  <h1>{title}</h1>
  <a href="/shows">Back to Shows</a>
  {#if hasWanted}
    <button type="button" aria-disabled={busy ? 'true' : undefined} onclick={searchNow}>
      Search now
    </button>
  {/if}
  <p role="status">{status}</p>
  {#if searchError}<p role="alert">{searchError}</p>{/if}
  {#if error}
    <p role="alert">{error}</p>
  {:else if episodes === null}
    <p>Loading Episodes…</p>
  {:else if episodes.length === 0}
    <p>No Episodes yet.</p>
  {:else}
    {#if refreshFailed}
      <p role="alert">Could not refresh the Episodes. Retrying.</p>
    {/if}
    {#each seasons as season (season)}
      <h2>Season {season}</h2>
      <ol>
        {#each episodes.filter((e) => e.season === season) as e (e.number)}
          <li>
            {e.number}. {e.title} · {e.air_date ?? 'Air date unknown'} · {text[
              e.status
            ]}{#if e.status === 'wanted' && e.download}{@const d = e.download}{' · ' +
                note(d)}{#if 'searched_at' in d}{lastSearch}<time
                  datetime={stamp(d.searched_at).toISOString()}
                >
                  {stamp(d.searched_at).toLocaleString(undefined, {
                    dateStyle: 'medium',
                    timeStyle: 'short',
                  })}
                </time>{/if}{/if}
          </li>
        {/each}
      </ol>
    {/each}
  {/if}
{/if}

<style>
  ol {
    list-style: none;
    padding-left: 0;
  }
  h1,
  li {
    overflow-wrap: anywhere;
  }
</style>
