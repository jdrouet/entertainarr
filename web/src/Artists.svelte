<script lang="ts">
  import { artistLine, call, isArtist, type Artist } from './api'

  let query = $state('')
  let searched = $state('')
  let results = $state<Artist[] | null>(null)
  let searching = $state(false)
  let searchError = $state('')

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
        else if (res.status === 502) searchError = 'MusicBrainz is not responding. Try again later.'
        else if (res.status !== 401) searchError = 'Something went wrong. Try again.'
      }
    } catch {
      results = null
      searchError = 'Something went wrong. Try again.'
    } finally {
      searching = false
    }
  }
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
      <li>{artistLine(a)}</li>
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
