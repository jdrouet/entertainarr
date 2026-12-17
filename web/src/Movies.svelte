<script lang="ts">
  import { tick } from 'svelte'
  import { SvelteSet } from 'svelte/reactivity'
  import { call, isMovie, isMovieRow, movieLabel, note, type Movie, type MovieRow } from './api'

  const failed = 'Something went wrong. Try again.'
  const tmdbDown = 'TMDB is not responding. Try again later.'

  let query = $state('')
  let searched = $state('')
  let results = $state<Movie[] | null>(null)
  let searching = $state(false)
  let searchError = $state('')
  let subs = $state<MovieRow[] | null>(null)
  let listError = $state('')
  let refreshFailed = $state(false)
  let actionError = $state('')
  let status = $state('')
  let subscribing = $state(false)
  const broken = new SvelteSet<number>()
  let searches = 0
  let loads = 0
  let timer: ReturnType<typeof setTimeout> | undefined
  const active = $derived(
    (subs ?? []).some(
      (m) =>
        m.released && (m.download?.state === 'searching' || m.download?.state === 'downloading'),
    ),
  )

  async function search(event: SubmitEvent) {
    event.preventDefault()
    const n = ++searches
    const submitted = query
    searching = true
    searchError = ''
    try {
      const res = await call('GET', `/api/movies?query=${encodeURIComponent(submitted)}`)
      const body: unknown = res.ok ? await res.json() : null
      if (n !== searches) return
      searching = false
      if (Array.isArray(body) && body.every(isMovie)) {
        results = body
        searched = submitted
      } else {
        results = null
        if (res.status === 400) searchError = 'Enter a movie name.'
        else if (res.status === 502) searchError = tmdbDown
        else if (res.status !== 401) searchError = failed
      }
    } catch {
      if (n !== searches) return
      searching = false
      results = null
      searchError = failed
    }
  }

  function fail() {
    if (subs === null || !active) listError = failed
    else refreshFailed = true
  }

  async function load() {
    clearTimeout(timer)
    const n = ++loads
    try {
      const res = await call('GET', '/api/movie-subscriptions')
      const body: unknown = res.ok ? await res.json() : null
      if (n !== loads) return
      if (Array.isArray(body) && body.every(isMovieRow)) {
        subs = body
        listError = ''
        refreshFailed = false
      } else if (res.status !== 401) fail()
    } catch {
      if (n !== loads) return
      fail()
    }
    if (active) timer = setTimeout(() => void load(), 5000)
  }

  async function subscribe(movie: Movie, button: HTMLButtonElement) {
    status = ''
    actionError = ''
    subscribing = true
    try {
      const res = await call('POST', '/api/movie-subscriptions', { tmdb_id: movie.tmdb_id })
      if (res.status === 201) {
        status = `Subscribed to ${movieLabel(movie)}.`
        void load()
      } else if (res.status === 200) status = `${movieLabel(movie)} is already subscribed.`
      else if (res.status === 404) actionError = 'TMDB no longer knows this Movie.'
      else if (res.status === 502) actionError = tmdbDown
      else if (res.status !== 401) actionError = failed
    } catch {
      actionError = failed
    } finally {
      subscribing = false
      await tick()
      button.focus()
    }
  }

  void load()
</script>

{#snippet poster(m: Movie)}
  {#if m.poster_url && !broken.has(m.tmdb_id)}
    <img
      src={m.poster_url}
      alt=""
      width="46"
      height="69"
      loading="lazy"
      onerror={() => broken.add(m.tmdb_id)}
    />
  {/if}
{/snippet}

<h1>Movies</h1>
<a href="/">Back to home</a>
<h2>Find a Movie</h2>
<form role="search" onsubmit={search}>
  <label>
    Movie name
    <input name="query" type="search" autocomplete="off" required bind:value={query} />
  </label>
  <button type="submit">Search</button>
</form>
{#if searchError}
  <p role="alert">{searchError}</p>
{:else if searching}
  <p>Searching…</p>
{:else if results !== null && results.length === 0}
  <p>No Movies match "{searched}".</p>
{:else if results !== null}
  <ul>
    {#each results as m (m.tmdb_id)}
      <li>
        {@render poster(m)}
        {movieLabel(m)}
        <button
          type="button"
          disabled={subscribing}
          aria-label="Subscribe to {movieLabel(m)}"
          onclick={(e) => subscribe(m, e.currentTarget)}
        >
          Subscribe
        </button>
      </li>
    {/each}
  </ul>
{/if}
<p role="status">{status}</p>
<h2 id="subscribed-movies">Subscribed Movies</h2>
{#if listError || actionError || refreshFailed}
  <p role="alert">
    {listError || actionError || 'Could not refresh the Movies. Retrying.'}
  </p>
{/if}
{#if subs === null}
  {#if !listError}<p>Loading Movies…</p>{/if}
{:else if subs.length === 0}
  <p>No Movies yet. Find a Movie above to subscribe.</p>
{:else}
  <ul aria-labelledby="subscribed-movies">
    {#each subs as m (m.tmdb_id)}
      <li>
        {@render poster(m)}
        {movieLabel(m)} · {m.in_library
          ? 'In Library'
          : m.released
            ? 'Released'
            : 'Not released'}{m.released && m.download ? ` · ${note(m.download)}` : ''}
      </li>
    {/each}
  </ul>
{/if}

<style>
  li,
  p {
    overflow-wrap: anywhere;
  }

  button,
  input {
    min-height: 24px;
  }
</style>
