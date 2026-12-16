<script lang="ts">
  import { call, isShow, label } from './api'

  const { id }: { id: string } = $props()

  type Episode = {
    season: number
    number: number
    title: string
    air_date: string | null
    status: 'library' | 'wanted' | 'not_aired'
  }

  const text = { library: 'In Library', wanted: 'Wanted', not_aired: 'Not aired yet' }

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
      (v.status === 'library' || v.status === 'wanted' || v.status === 'not_aired')
    )
  }

  let missing = $state(false)
  let title = $state('Episodes')
  let episodes = $state<Episode[] | null>(null)
  let error = $state('')
  const seasons = $derived([...new Set((episodes ?? []).map((e) => e.season))])

  async function load() {
    if (!/^\d+$/.test(id)) {
      missing = true
      return
    }
    const list = call('GET', '/api/subscriptions')
      .then((res) => (res.ok ? (res.json() as Promise<unknown>) : null))
      .catch(() => null)
    try {
      const res = await call('GET', `/api/subscriptions/${id}/episodes`)
      const body: unknown = res.ok ? await res.json() : null
      if (res.status === 404 || res.status === 400) missing = true
      else if (Array.isArray(body) && body.every(isEpisode)) episodes = body
      else if (res.status !== 401) error = 'Something went wrong. Try again.'
    } catch {
      error = 'Something went wrong. Try again.'
    }
    const shows = await list
    const found = Array.isArray(shows)
      ? shows.filter(isShow).find((s) => s.tmdb_id === Number(id))
      : undefined
    if (found) title = label(found)
  }

  void load()
</script>

{#if missing}
  <h1>This Show is not in the Subscriptions.</h1>
  <a href="/shows">Back to Shows</a>
{:else}
  <h1>{title}</h1>
  <a href="/shows">Back to Shows</a>
  {#if error}
    <p role="alert">{error}</p>
  {:else if episodes === null}
    <p>Loading Episodes…</p>
  {:else if episodes.length === 0}
    <p>No Episodes yet.</p>
  {:else}
    {#each seasons as season (season)}
      <h2>Season {season}</h2>
      <ol>
        {#each episodes.filter((e) => e.season === season) as e (e.number)}
          <li>{e.number}. {e.title} · {e.air_date ?? 'Air date unknown'} · {text[e.status]}</li>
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
