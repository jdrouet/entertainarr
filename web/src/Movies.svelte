<script lang="ts">
  import { tick } from 'svelte'
  import { SvelteMap, SvelteSet } from 'svelte/reactivity'
  import { call, isMovie, isMovieRow, movieLabel, note, type Movie, type MovieRow } from './api'
  import { isPerson, isSubscribedPerson, type Person, type SubscribedPerson } from './api'

  const { watching }: { watching: boolean } = $props()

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
  let watchError = $state('')
  let unwatchedOnly = $state(false)
  let moviesHeading: HTMLHeadingElement | undefined
  const saving = new SvelteMap<number, boolean>()
  const broken = new SvelteSet<number>()
  let searches = 0
  let loads = 0
  let timer: ReturnType<typeof setTimeout> | undefined
  const shown = $derived(
    unwatchedOnly ? (subs ?? []).filter((m) => !m.watched || saving.has(m.tmdb_id)) : (subs ?? []),
  )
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

  let personQuery = $state('')
  let personSearched = $state('')
  let people = $state<Person[] | null>(null)
  let searchingPeople = $state(false)
  let personError = $state('')
  let personSearches = 0

  async function searchPeople(event: SubmitEvent) {
    event.preventDefault()
    const n = ++personSearches
    const submitted = personQuery
    searchingPeople = true
    personError = ''
    try {
      const res = await call('GET', `/api/people?query=${encodeURIComponent(submitted)}`)
      const body: unknown = res.ok ? await res.json() : null
      if (n !== personSearches) return
      searchingPeople = false
      if (Array.isArray(body) && body.every(isPerson)) {
        people = body
        personSearched = submitted
      } else {
        people = null
        if (res.status === 400) personError = 'Enter a person name.'
        else if (res.status === 502) personError = tmdbDown
        else if (res.status !== 401) personError = failed
      }
    } catch {
      if (n !== personSearches) return
      searchingPeople = false
      people = null
      personError = failed
    }
  }

  async function subscribePerson(person: Person, button: HTMLButtonElement) {
    status = `Subscribing to ${person.name}…`
    actionError = ''
    subscribing = true
    try {
      const res = await call('POST', '/api/person-subscriptions', { tmdb_id: person.tmdb_id })
      status = ''
      if (res.status === 201) {
        status = `Subscribed to ${person.name}. Their Movies are listed below.`
        void load()
        void loadPeople()
      } else if (res.status === 200) {
        status = `${person.name} is already subscribed.`
        void loadPeople()
      } else if (res.status === 404) actionError = 'TMDB no longer knows this Person.'
      else if (res.status === 502) actionError = tmdbDown
      else if (res.status !== 401) actionError = failed
    } catch {
      status = ''
      actionError = failed
    } finally {
      subscribing = false
      await tick()
      button.focus()
    }
  }

  let subscribed = $state<SubscribedPerson[] | null>(null)
  let peopleError = $state('')
  let peopleHeading: HTMLHeadingElement | undefined
  let peopleLoads = 0

  async function loadPeople() {
    const n = ++peopleLoads
    try {
      const res = await call('GET', '/api/person-subscriptions')
      const body: unknown = res.ok ? await res.json() : null
      if (n !== peopleLoads) return
      if (Array.isArray(body) && body.every(isSubscribedPerson)) {
        subscribed = body
        peopleError = ''
      } else if (res.status !== 401) peopleError = failed
    } catch {
      if (n !== peopleLoads) return
      peopleError = failed
    }
  }

  async function removePerson(p: SubscribedPerson) {
    status = ''
    peopleError = ''
    try {
      const res = await call('DELETE', `/api/person-subscriptions/${String(p.tmdb_id)}`)
      if (res.status === 204 || res.status === 404) {
        status = `Removed ${p.name}.`
        void loadPeople()
        void load()
        await tick()
        peopleHeading?.focus()
      } else if (res.status !== 401) peopleError = failed
    } catch {
      peopleError = failed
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
        subs = body.map((m) =>
          saving.has(m.tmdb_id) ? { ...m, watched: saving.get(m.tmdb_id) === true } : m,
        )
        listError = ''
        refreshFailed = false
      } else if (res.status !== 401) fail()
    } catch {
      if (n !== loads) return
      fail()
    }
    if (active) timer = setTimeout(() => void load(), 5000)
  }

  function setWatched(m: MovieRow, watched: boolean) {
    subs = (subs ?? []).map((x) => (x.tmdb_id === m.tmdb_id ? { ...x, watched } : x))
  }

  async function toggle(m: MovieRow, event: Event) {
    if (saving.has(m.tmdb_id)) {
      event.preventDefault()
      return
    }
    const value = !m.watched
    const name = movieLabel(m)
    status = ''
    watchError = ''
    setWatched(m, value)
    saving.set(m.tmdb_id, value)
    try {
      const res = await call(
        value ? 'PUT' : 'DELETE',
        `/api/movie-subscriptions/${String(m.tmdb_id)}/watched`,
      )
      if (res.status === 204) {
        const leaves = unwatchedOnly && value
        if (leaves) status = `Marked ${name} as Watched.`
        await load()
        saving.delete(m.tmdb_id)
        if (leaves) {
          await tick()
          // Only recover focus the removed checkbox dropped; keep a User's own move.
          if (!document.activeElement || document.activeElement === document.body) {
            moviesHeading?.focus()
          }
        }
        return
      }
      if (res.status === 404) {
        saving.delete(m.tmdb_id)
        watchError = `${name} is no longer in the Subscriptions.`
        await load()
        await tick()
        moviesHeading?.focus()
        return
      }
      if (res.status === 401) {
        saving.delete(m.tmdb_id)
        return
      }
    } catch {
      // Handled like any other failure below.
    }
    setWatched(m, !value)
    watchError = `Could not save Watched for ${name}. Try again.`
    saving.delete(m.tmdb_id)
    void load()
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
  void loadPeople()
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
<h2 id="find-movie">Find a Movie</h2>
<form role="search" aria-labelledby="find-movie" onsubmit={search}>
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
<h2 id="find-person">Find a Person</h2>
<form role="search" aria-labelledby="find-person" onsubmit={searchPeople}>
  <label>
    Person name
    <input name="person" type="search" autocomplete="off" required bind:value={personQuery} />
  </label>
  <button type="submit">Search People</button>
</form>
{#if personError}
  <p role="alert">{personError}</p>
{:else if searchingPeople}
  <p>Searching…</p>
{:else if people !== null && people.length === 0}
  <p>No People match "{personSearched}".</p>
{:else if people !== null}
  <ul>
    {#each people as p (p.tmdb_id)}
      <li>
        {p.name}{p.known_for.length > 0 ? ` · Known for ${p.known_for.join(', ')}` : ''}
        <button
          type="button"
          disabled={subscribing}
          aria-label="Subscribe to {p.name}"
          onclick={(e) => subscribePerson(p, e.currentTarget)}
        >
          Subscribe
        </button>
      </li>
    {/each}
  </ul>
{/if}
<h2 id="subscribed-people" tabindex="-1" bind:this={peopleHeading}>Subscribed People</h2>
{#if peopleError}
  <p role="alert">{peopleError}</p>
{/if}
{#if subscribed === null}
  {#if !peopleError}<p>Loading People…</p>{/if}
{:else if subscribed.length === 0}
  <p>No People subscribed.</p>
{:else}
  <ul aria-labelledby="subscribed-people">
    {#each subscribed as p (p.tmdb_id)}
      <li>
        {p.name}
        <button type="button" aria-label="Remove {p.name}" onclick={() => removePerson(p)}>
          Remove
        </button>
      </li>
    {/each}
  </ul>
{/if}
<h2 id="subscribed-movies" tabindex="-1" bind:this={moviesHeading}>Subscribed Movies</h2>
{#if listError || actionError || refreshFailed}
  <p role="alert">
    {listError || actionError || 'Could not refresh the Movies. Retrying.'}
  </p>
{/if}
{#if watchError}
  <p role="alert">{watchError}</p>
{/if}
{#if subs === null}
  {#if !listError}<p>Loading Movies…</p>{/if}
{:else if subs.length === 0}
  <p>No Movies yet. Find a Movie above to subscribe.</p>
{:else}
  {#if watching}
    <label class="target">
      <input type="checkbox" bind:checked={unwatchedOnly} /> Unwatched only
    </label>
  {/if}
  {#if shown.length === 0}
    <p>Every Movie is Watched. Clear Unwatched only to see them.</p>
  {:else}
    <ul aria-labelledby="subscribed-movies">
      {#each shown as m (m.tmdb_id)}
        <li>
          {#if watching && m.released}<label class="target">
              <input
                type="checkbox"
                checked={m.watched}
                aria-label="Watched {movieLabel(m)}"
                aria-disabled={saving.has(m.tmdb_id) ? 'true' : undefined}
                onclick={(event) => void toggle(m, event)}
              /> Watched
            </label>
          {/if}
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
{/if}

<style>
  li,
  p {
    overflow-wrap: anywhere;
  }

  .target {
    display: inline-flex;
    align-items: center;
    min-height: 24px;
  }

  button,
  input {
    min-height: 24px;
  }
</style>
