<script lang="ts">
  import { call, isAlbum, isArtist, type Album } from './api'

  const { id }: { id: string } = $props()

  const failed = 'Something went wrong. Try again.'

  let missing = $state(false)
  let title = $state('Albums')
  let albums = $state<Album[] | null>(null)
  let error = $state('')

  async function loadAlbums() {
    try {
      const res = await call('GET', `/api/artist-subscriptions/${encodeURIComponent(id)}/albums`)
      const body: unknown = res.ok ? await res.json() : null
      if (res.status === 404) missing = true
      else if (Array.isArray(body) && body.every(isAlbum)) albums = body
      else if (res.status !== 401) error = failed
    } catch {
      error = failed
    }
  }

  async function loadTitle() {
    try {
      const res = await call('GET', '/api/artist-subscriptions')
      const body: unknown = res.ok ? await res.json() : null
      const found = Array.isArray(body)
        ? body.filter(isArtist).find((a) => a.mbid === id)
        : undefined
      if (found) title = found.name
    } catch {
      // The heading keeps its default.
    }
  }

  function stateText(a: Album) {
    if (a.in_library) return a.needs_check ? 'In Library · Needs check' : 'In Library'
    return a.import_error === null ? 'Wanted' : `Wanted · Import failed: ${a.import_error}`
  }

  void loadAlbums()
  void loadTitle()
</script>

{#if missing}
  <h1>This Artist is not in the Subscriptions.</h1>
  <a href="/artists">Back to Artists</a>
{:else}
  <h1>{title}</h1>
  <a href="/artists">Back to Artists</a>
  {#if error}
    <p role="alert">{error}</p>
  {:else if albums === null}
    <p>Loading Albums…</p>
  {:else if albums.length === 0}
    <p>No Albums yet.</p>
  {:else}
    <ul>
      {#each albums as a (a.mbid)}
        <li>{a.title} · {a.year ?? 'Unknown year'} · {stateText(a)}</li>
      {/each}
    </ul>
  {/if}
{/if}

<style>
  h1,
  li {
    overflow-wrap: anywhere;
  }
</style>
