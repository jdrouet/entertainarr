<script lang="ts">
  import { SvelteMap } from 'svelte/reactivity'
  import { call, isDownload, isShow, label, note, type Download } from './api'

  const { id, watching }: { id: string; watching: boolean } = $props()

  type Episode = {
    season: number
    number: number
    title: string
    air_date: string | null
    status: 'library' | 'wanted' | 'not_aired' | 'left_out'
    download: Download | null
    watched: boolean
    next: boolean
  }

  const couldNot = 'Could not start the search. Try again.'
  const text = {
    library: 'In Library',
    wanted: 'Wanted',
    not_aired: 'Not aired yet',
    left_out: 'Left out',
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
      (v.status === 'library' ||
        v.status === 'wanted' ||
        v.status === 'not_aired' ||
        v.status === 'left_out') &&
      'download' in v &&
      (v.download === null || isDownload(v.download)) &&
      'watched' in v &&
      typeof v.watched === 'boolean' &&
      'next' in v &&
      typeof v.next === 'boolean'
    )
  }

  // A Left out Episode can still have a download that was sent before the switch.
  const showsDownload = (e: Episode) => e.status === 'wanted' || e.status === 'left_out'

  let missing = $state(false)
  let title = $state('Episodes')
  let episodes = $state<Episode[] | null>(null)
  let error = $state('')
  let refreshFailed = $state(false)
  let status = $state('')
  let searchError = $state('')
  let watchError = $state('')
  // null until the choice is known; the checkbox is not shown before.
  let newOnly = $state<boolean | null>(null)
  let choiceError = $state('')
  let switchError = $state('')
  let switching = $state(false)
  let posting = $state(false)
  const saving = new SvelteMap<string, boolean>()
  let awaitingResult = false
  // Successful switches; a search answered after one must not replace its status.
  let switches = 0
  let marked: string[] = []
  let loads = 0
  let timer: ReturnType<typeof setTimeout> | undefined
  let unmounted = false
  const seasons = $derived([...new Set((episodes ?? []).map((e) => e.season))])
  const active = $derived(
    !missing &&
      (episodes ?? []).some(
        (e) =>
          showsDownload(e) &&
          (e.download?.state === 'searching' || e.download?.state === 'downloading'),
      ),
  )

  const searching = (e: Episode) => e.download?.state === 'searching'
  const hasWanted = $derived((episodes ?? []).some((e) => e.status === 'wanted'))
  const busy = $derived(posting || (episodes ?? []).some(searching))
  const key = (e: Episode) => `${String(e.season)}:${String(e.number)}`

  const markable = (e: Episode) => e.status !== 'not_aired'
  const nextLine = $derived.by(() => {
    const list = episodes ?? []
    const next = list.find((e) => e.next)
    if (next)
      return `Next to watch: Season ${String(next.season)} Episode ${String(next.number)} · ${next.title}`
    return list.some(markable) ? 'You are caught up.' : 'No Episode has aired yet.'
  })

  const lastSearch = ' · last search '
  const stamp = (seconds: number) => new Date(seconds * 1000)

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
        episodes = body.map((e) =>
          saving.has(key(e)) ? { ...e, watched: saving.get(key(e)) === true } : e,
        )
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
    const switchesBefore = switches
    try {
      const res = await call('POST', `/api/subscriptions/${id}/search`)
      if (res.status === 202) {
        if (switches === switchesBefore) {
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
          awaitingResult = true
        }
        posting = false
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

  function setWatched(e: Episode, watched: boolean) {
    episodes = (episodes ?? []).map((x) => (key(x) === key(e) ? { ...x, watched } : x))
  }

  async function toggle(e: Episode, event: Event) {
    const k = key(e)
    if (saving.has(k)) {
      event.preventDefault()
      return
    }
    const value = !e.watched
    watchError = ''
    setWatched(e, value)
    saving.set(k, value)
    try {
      const res = await call(
        value ? 'PUT' : 'DELETE',
        `/api/subscriptions/${id}/episodes/${String(e.season)}/${String(e.number)}/watched`,
      )
      if (res.status === 204) {
        saving.delete(k)
        void loadEpisodes()
        return
      }
      if (res.status === 404) {
        saving.delete(k)
        missing = true
        clearTimeout(timer)
        loads++
        return
      }
      if (res.status === 401) {
        saving.delete(k)
        return
      }
    } catch {
      // Handled like any other failure below.
    }
    setWatched(e, !value)
    watchError = `Could not save Watched for Season ${String(e.season)} Episode ${String(e.number)}. Try again.`
    saving.delete(k)
    void loadEpisodes()
  }

  const markableRows = (season: number) =>
    (episodes ?? []).filter((e) => e.season === season && markable(e))

  async function toggleSeason(season: number) {
    const rows = markableRows(season)
    if (rows.some((e) => saving.has(key(e)))) return
    const value = !rows.every((e) => e.watched)
    watchError = ''
    for (const e of rows) saving.set(key(e), e.watched)
    const release = () => {
      for (const e of rows) saving.delete(key(e))
    }
    try {
      const res = await call(
        value ? 'PUT' : 'DELETE',
        `/api/subscriptions/${id}/seasons/${String(season)}/watched`,
      )
      if (res.status === 204) {
        release()
        status = `Season ${String(season)} marked as ${value ? 'watched' : 'unwatched'}.`
        void loadEpisodes()
        return
      }
      if (res.status === 404) {
        release()
        missing = true
        clearTimeout(timer)
        loads++
        return
      }
      if (res.status === 401) {
        release()
        return
      }
    } catch {
      // Handled like any other failure below.
    }
    release()
    watchError = `Could not update Season ${String(season)}. Try again.`
    void loadEpisodes()
  }

  function isChoice(v: unknown): v is { wanted_from: string | null } {
    return (
      typeof v === 'object' &&
      v !== null &&
      'wanted_from' in v &&
      (v.wanted_from === null || typeof v.wanted_from === 'string')
    )
  }

  const choicePath = () => `/api/subscriptions/${id}/new-episodes-only`

  // A failed reload after a failed switch keeps the value and adds no second alert.
  async function loadChoice() {
    try {
      const res = await call('GET', choicePath())
      const body: unknown = res.ok ? await res.json() : null
      if (isChoice(body)) newOnly = body.wanted_from !== null
      else if (newOnly === null && res.status !== 404 && res.status !== 401) failChoice()
    } catch {
      if (newOnly === null) failChoice()
    }
  }

  function failChoice() {
    choiceError = 'Could not load New Episodes only. Reload the page.'
  }

  async function switchChoice(event: Event) {
    if (switching) {
      event.preventDefault()
      return
    }
    const value = !newOnly
    switching = true
    newOnly = value
    switchError = ''
    status = ''
    try {
      const res = await call(value ? 'PUT' : 'DELETE', choicePath())
      if (res.status === 204) {
        switching = false
        switches++
        // The next list has no searching row, and must not replace this status.
        awaitingResult = false
        status = value
          ? 'Only new Episodes are Wanted. Older ones not in the Library are Left out.'
          : 'Every aired Episode not in the Library is Wanted.'
        void loadEpisodes()
        return
      }
      if (res.status === 404) {
        switching = false
        missing = true
        clearTimeout(timer)
        loads++
        return
      }
      if (res.status === 401) {
        switching = false
        return
      }
    } catch {
      // Handled like any other failure below.
    }
    newOnly = !value
    switchError = 'Could not change New Episodes only. Try again.'
    void loadEpisodes()
    // Still pending, so this answer cannot overwrite a newer click.
    await loadChoice()
    switching = false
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
      void loadChoice()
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
  {#if newOnly !== null}
    <p>
      <label>
        <input
          type="checkbox"
          checked={newOnly}
          aria-disabled={switching ? 'true' : undefined}
          onclick={(event) => void switchChoice(event)}
        /> New Episodes only
      </label>
    </p>
  {/if}
  {#if hasWanted}
    <p>
      <button type="button" aria-disabled={busy ? 'true' : undefined} onclick={searchNow}>
        Search now
      </button>
    </p>
  {/if}
  <p role="status">{status}</p>
  {#if searchError}<p role="alert">{searchError}</p>{/if}
  {#if watchError}<p role="alert">{watchError}</p>{/if}
  {#if choiceError}<p role="alert">{choiceError}</p>{/if}
  {#if switchError}<p role="alert">{switchError}</p>{/if}
  {#if error}
    <p role="alert">{error}</p>
  {:else if episodes === null}
    <p>Loading Episodes…</p>
  {:else if episodes.length === 0}
    <p>No Episodes yet.</p>
  {:else}
    {#if watching}
      <p>{nextLine}</p>
    {/if}
    {#if refreshFailed}
      <p role="alert">Could not refresh the Episodes. Retrying.</p>
    {/if}
    {#each seasons as season (season)}
      <h2>Season {season}</h2>
      {#if watching}
        {@const rows = markableRows(season)}
        {#if rows.length > 0}
          <button
            type="button"
            aria-disabled={rows.some((e) => saving.has(key(e))) ? 'true' : undefined}
            onclick={() => void toggleSeason(season)}
          >
            Mark Season {season}
            {rows.every((e) => e.watched) ? 'unwatched' : 'watched'}
          </button>
        {/if}
      {/if}
      <ol>
        {#each episodes.filter((e) => e.season === season) as e (e.number)}
          <li>
            {#if watching && markable(e)}<label>
                <input
                  type="checkbox"
                  checked={e.watched}
                  aria-label="Watched Season {e.season} Episode {e.number}"
                  aria-disabled={saving.has(key(e)) ? 'true' : undefined}
                  onclick={(event) => void toggle(e, event)}
                /> Watched
              </label>
            {/if}
            {e.number}. {e.title} · {e.air_date ?? 'Air date unknown'} · {text[
              e.status
            ]}{#if showsDownload(e) && e.download}{@const d = e.download}{' · ' +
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
  button {
    min-height: 24px;
  }
  label {
    display: inline-flex;
    align-items: center;
    gap: 0.25em;
    min-height: 24px;
  }
  h1,
  p,
  li {
    overflow-wrap: anywhere;
  }
</style>
