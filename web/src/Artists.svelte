<script lang="ts">
  import { tick } from 'svelte'
  import { artistLine, call, isArtist, type Artist } from './api'

  const failed = 'Something went wrong. Try again.'
  const mbDown = 'MusicBrainz is not responding. Try again later.'

  let query = $state('')
  let searched = $state('')
  let results = $state<Artist[] | null>(null)
  let searching = $state(false)
  let searchError = $state('')
  let subs = $state<Artist[] | null>(null)
  let listError = $state('')
  let actionError = $state('')
  let status = $state('')
  let subscribing = $state(false)
  let loads = 0

  async function search(event: SubmitEvent) {
    event.preventDefault()
    if (searching) return
    const submitted = query
    searching = true
    searchError = ''
    try {
      const res = await call('GET', `/api/artists?query=${encodeURIComponent(submitted)}`)
      const body: unknown = res.ok ? await res.json() : null
      if (Array.isArray(body) && body.every(isArtist)) {
        results = body
        searched = submitted
      } else {
        results = null
        if (res.status === 400) searchError = 'Enter an artist name.'
        else if (res.status === 502) searchError = mbDown
        else if (res.status !== 401) searchError = failed
      }
    } catch {
      results = null
      searchError = failed
    } finally {
      searching = false
    }
  }

  async function subscribe(a: Artist, button: HTMLButtonElement) {
    status = `Subscribing to ${a.name}…`
    actionError = ''
    subscribing = true
    try {
      const res = await call('POST', '/api/artist-subscriptions', { mbid: a.mbid })
      status = ''
      if (res.status === 201) {
        status = `Subscribed to ${a.name}.`
        void load()
      } else if (res.status === 200) {
        status = `${a.name} is already subscribed.`
        void load()
      } else if (res.status === 404) actionError = 'MusicBrainz no longer knows this Artist.'
      else if (res.status === 502) actionError = mbDown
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

  async function load() {
    const n = ++loads
    try {
      const res = await call('GET', '/api/artist-subscriptions')
      const body: unknown = res.ok ? await res.json() : null
      if (n !== loads) return
      if (Array.isArray(body) && body.every(isArtist)) {
        subs = body
        listError = ''
      } else if (res.status !== 401) listError = failed
    } catch {
      if (n !== loads) return
      listError = failed
    }
  }

  void load()
</script>

<h1>Artists</h1>
<a href="/">Back to home</a>
<h2 id="find-artist">Find an Artist</h2>
<form role="search" aria-labelledby="find-artist" onsubmit={search}>
  <label>
    Artist name
    <input name="query" type="search" autocomplete="off" required bind:value={query} />
  </label>
  <button type="submit" aria-disabled={searching ? 'true' : undefined}>Search</button>
</form>
{#if searching}
  <p>Searching MusicBrainz… This can take a few seconds.</p>
{:else if searchError}
  <p role="alert">{searchError}</p>
{:else if results !== null && results.length === 0}
  <p>No Artists match "{searched}".</p>
{:else if results !== null}
  <ul>
    {#each results as a (a.mbid)}
      <li>
        {artistLine(a)}
        <button
          type="button"
          disabled={subscribing}
          aria-label="Subscribe to {artistLine(a)}"
          onclick={(e) => subscribe(a, e.currentTarget)}
        >
          Subscribe
        </button>
      </li>
    {/each}
  </ul>
{/if}
<p role="status">{status}</p>
<h2 id="subscribed-artists" tabindex="-1">Subscribed Artists</h2>
{#if listError || actionError}
  <p role="alert">{listError || actionError}</p>
{/if}
{#if subs === null}
  {#if !listError}
    <p>Loading Artists…</p>
  {/if}
{:else if subs.length === 0}
  <p>No Artists yet. Find an Artist above to subscribe.</p>
{:else}
  <ul aria-labelledby="subscribed-artists">
    {#each subs as a (a.mbid)}
      <li><a href="/artists/{a.mbid}">{artistLine(a)}</a></li>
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
