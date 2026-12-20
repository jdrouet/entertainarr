<script lang="ts">
  import { tick } from 'svelte'
  import { call } from './api'

  type Report = {
    migrated: number
    not_migrated: { title: string; reason: string }[]
    unmatched: { title: string; albums: string[] }[]
  }

  const isNotMigrated = (v: unknown) =>
    typeof v === 'object' &&
    v !== null &&
    'title' in v &&
    typeof v.title === 'string' &&
    'reason' in v &&
    typeof v.reason === 'string'

  const isUnmatched = (v: unknown) =>
    typeof v === 'object' &&
    v !== null &&
    'title' in v &&
    typeof v.title === 'string' &&
    'albums' in v &&
    Array.isArray(v.albums) &&
    v.albums.every((a) => typeof a === 'string')

  function isReport(v: unknown): v is Report {
    return (
      typeof v === 'object' &&
      v !== null &&
      'migrated' in v &&
      typeof v.migrated === 'number' &&
      'not_migrated' in v &&
      Array.isArray(v.not_migrated) &&
      v.not_migrated.every(isNotMigrated) &&
      'unmatched' in v &&
      Array.isArray(v.unmatched) &&
      v.unmatched.every(isUnmatched)
    )
  }

  const reasons: Record<string, string> = {
    no_musicbrainz_artist:
      'lidarr gives no valid MusicBrainz id, or MusicBrainz has no such Artist.',
    outside_library:
      'One of its albums has a file with no path, or files that share no folder inside the Library. Check the path mapping.',
  }
  const failed = 'Something went wrong. Try again.'
  // The API sorts byte-wise; the page sorts case-insensitively for display.
  const byTitle = (a: { title: string }, b: { title: string }) => a.title.localeCompare(b.title)

  let url = $state('')
  let apiKey = $state('')
  let from = $state('')
  let to = $state('')
  let running = $state(false)
  let status = $state('')
  let error = $state('')
  let report = $state<Report | null>(null)
  let reportHeading = $state<HTMLHeadingElement>()
  let button = $state<HTMLButtonElement>()

  async function run(event: SubmitEvent) {
    event.preventDefault()
    running = true
    report = null
    error = ''
    status = 'Migrating from lidarr. This may take a while.'
    try {
      const res = await call('POST', '/api/lidarr-migration', {
        url,
        api_key: apiKey,
        from: from.trim(),
        to: to.trim(),
      })
      const body: unknown = await res.json().catch(() => null)
      if (res.ok && isReport(body)) {
        report = {
          ...body,
          not_migrated: body.not_migrated.toSorted(byTitle),
          unmatched: body.unmatched.toSorted(byTitle),
        }
        status = 'Migration finished.'
        await tick()
        reportHeading?.focus()
      } else {
        status = ''
        if (
          (res.status === 400 || res.status === 502) &&
          typeof body === 'object' &&
          body !== null &&
          'error' in body &&
          typeof body.error === 'string'
        )
          error = body.error
        else if (res.status !== 401) error = failed
      }
    } catch {
      status = ''
      error = failed
    } finally {
      apiKey = ''
      running = false
      if (error) {
        await tick()
        button?.focus()
      }
    }
  }
</script>

<h1>Migrate from lidarr</h1>
<a href="/">Back to home</a>
<p>
  Every Album of a migrated Artist that this run does not mark in the Library, including Albums
  lidarr did not monitor, is Wanted unless it is already in the Library. A Wanted Album with a known
  release year is searched like any Subscription once that year has come. The run sends MusicBrainz
  at most one request a second, so a large library can take a long time. If the run is cut, run it
  again: it resumes.
</p>
<form onsubmit={run}>
  <label>
    lidarr URL <input name="url" type="url" autocomplete="off" required bind:value={url} />
  </label>
  <label>
    API key <input name="api_key" type="password" autocomplete="off" required bind:value={apiKey} />
  </label>
  <fieldset>
    <legend>Path mapping (optional)</legend>
    <p>Fill in both paths when lidarr sees the Library at a different path than entertainarr.</p>
    <label>lidarr path <input name="from" autocomplete="off" bind:value={from} /></label>
    <label>entertainarr path <input name="to" autocomplete="off" bind:value={to} /></label>
  </fieldset>
  {#if error}<p role="alert">{error}</p>{/if}
  <button type="submit" disabled={running} bind:this={button}>Migrate from lidarr</button>
</form>
<p role="status">{status}</p>
{#if report}
  <h2 tabindex="-1" bind:this={reportHeading}>Migration report</h2>
  <p>Artists migrated: {report.migrated}</p>
  <h3>Not migrated</h3>
  {#if report.not_migrated.length === 0}
    <p>None.</p>
  {:else}
    <ul>
      {#each report.not_migrated as n, i (i)}<li>
          {n.title}: {reasons[n.reason] ?? n.reason}
        </li>{/each}
    </ul>
  {/if}
  <h3>Albums with files that matched no Album</h3>
  {#if report.unmatched.length === 0}
    <p>None.</p>
  {:else}
    <ul>
      {#each report.unmatched as u, i (i)}
        <li>{u.title}: {u.albums.join(', ')}</li>
      {/each}
    </ul>
  {/if}
{/if}

<style>
  li,
  p {
    overflow-wrap: anywhere;
  }
</style>
