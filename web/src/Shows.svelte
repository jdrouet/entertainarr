<script lang="ts">
  import { tick } from 'svelte'
  import { SvelteSet } from 'svelte/reactivity'
  import { call, isShow, label, type Show } from './api'

  const failed = 'Something went wrong. Try again.'
  const tmdbDown = 'TMDB is not responding. Try again later.'

  let query = $state('')
  let searched = $state('')
  let results = $state<Show[] | null>(null)
  let searching = $state(false)
  let searchError = $state('')
  let subs = $state<Show[] | null>(null)
  let listError = $state('')
  let actionError = $state('')
  let status = $state('')
  let subscribing = $state(false)
  let subsHeading: HTMLHeadingElement | undefined
  const broken = new SvelteSet<number>()
  let searches = 0
  let loads = 0

  async function search(event: SubmitEvent) {
    event.preventDefault()
    const n = ++searches
    const submitted = query
    searching = true
    searchError = ''
    try {
      const res = await call('GET', `/api/shows?query=${encodeURIComponent(submitted)}`)
      const body: unknown = res.ok ? await res.json() : null
      if (n !== searches) return
      searching = false
      if (Array.isArray(body) && body.every(isShow)) {
        results = body
        searched = submitted
      } else {
        results = null
        if (res.status === 400) searchError = 'Enter a show name.'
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

  async function load() {
    const n = ++loads
    try {
      const res = await call('GET', '/api/subscriptions')
      const body: unknown = res.ok ? await res.json() : null
      if (n !== loads) return
      if (Array.isArray(body) && body.every(isShow)) {
        subs = body
        listError = ''
      } else if (res.status !== 401) listError = failed
    } catch {
      if (n === loads) listError = failed
    }
  }

  async function subscribe(show: Show, button: HTMLButtonElement) {
    status = ''
    actionError = ''
    subscribing = true
    try {
      const res = await call('POST', '/api/subscriptions', { tmdb_id: show.tmdb_id })
      if (res.status === 201) {
        status = `Subscribed to ${label(show)}.`
        void load()
      } else if (res.status === 200) status = `${label(show)} is already in the Subscriptions.`
      else if (res.status === 404) actionError = 'TMDB no longer knows this Show.'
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

  async function unsubscribe(show: Show) {
    status = ''
    actionError = ''
    try {
      const res = await call('DELETE', `/api/subscriptions/${String(show.tmdb_id)}`)
      if (res.status === 204 || res.status === 404) {
        subs = subs?.filter((s) => s.tmdb_id !== show.tmdb_id) ?? null
        status = `Unsubscribed from ${label(show)}.`
        void load()
        subsHeading?.focus()
      } else if (res.status !== 401) actionError = failed
    } catch {
      actionError = failed
    }
  }

  void load()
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

<h1>Shows</h1>
<a href="/">Back to home</a>
<h2>Find a Show</h2>
<form role="search" onsubmit={search}>
  <label>
    Show name
    <input name="query" type="search" autocomplete="off" required bind:value={query} />
  </label>
  <button type="submit">Search</button>
</form>
{#if searchError}
  <p role="alert">{searchError}</p>
{:else if searching}
  <p>Searching…</p>
{:else if results !== null && results.length === 0}
  <p>No Shows match "{searched}".</p>
{:else if results !== null}
  <ul>
    {#each results as s (s.tmdb_id)}
      <li>
        {@render poster(s)}
        {label(s)}
        <button
          type="button"
          disabled={subscribing}
          aria-label="Subscribe to {label(s)}"
          onclick={(e) => subscribe(s, e.currentTarget)}
        >
          Subscribe
        </button>
      </li>
    {/each}
  </ul>
{/if}
<p role="status">{status}</p>
<h2 tabindex="-1" bind:this={subsHeading}>Subscriptions</h2>
{#if listError || actionError}<p role="alert">{listError || actionError}</p>{/if}
{#if subs === null}
  {#if !listError}<p>Loading Subscriptions…</p>{/if}
{:else if subs.length === 0}
  <p>No Subscriptions yet. Find a Show above to subscribe.</p>
{:else}
  <ul>
    {#each subs as s (s.tmdb_id)}
      <li>
        {@render poster(s)}
        <a href="/shows/{s.tmdb_id}">{label(s)}</a>
        <button
          type="button"
          aria-label="Unsubscribe from {label(s)}"
          onclick={() => unsubscribe(s)}
        >
          Unsubscribe
        </button>
      </li>
    {/each}
  </ul>
{/if}

<style>
  li,
  p {
    overflow-wrap: anywhere;
  }
</style>
