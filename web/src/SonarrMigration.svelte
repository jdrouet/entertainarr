<script lang="ts">
  import { tick } from 'svelte'
  import { call } from './api'

  type Report = { migrated: number }

  const isReport = (v: unknown): v is Report =>
    typeof v === 'object' && v !== null && 'migrated' in v && typeof v.migrated === 'number'

  const failed = 'Something went wrong. Try again.'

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
    status = 'Migrating from sonarr. This may take a while.'
    try {
      const res = await call('POST', '/api/sonarr-migration', {
        url,
        api_key: apiKey,
        from: from.trim(),
        to: to.trim(),
      })
      const body: unknown = await res.json().catch(() => null)
      if (res.ok && isReport(body)) {
        report = body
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

<h1>Migrate from sonarr</h1>
<a href="/">Back to home</a>
<p>
  Every Episode sonarr has no file for becomes Wanted and is downloaded, including Episodes in
  seasons sonarr did not monitor.
</p>
<form onsubmit={run}>
  <label>
    sonarr URL <input name="url" type="url" autocomplete="off" required bind:value={url} />
  </label>
  <label>
    API key <input name="api_key" type="password" autocomplete="off" required bind:value={apiKey} />
  </label>
  <fieldset>
    <legend>Path mapping (optional)</legend>
    <p>Fill in both paths when sonarr sees the Library at a different path than entertainarr.</p>
    <label>sonarr path <input name="from" autocomplete="off" bind:value={from} /></label>
    <label>entertainarr path <input name="to" autocomplete="off" bind:value={to} /></label>
  </fieldset>
  {#if error}<p role="alert">{error}</p>{/if}
  <button type="submit" disabled={running} bind:this={button}>Migrate from sonarr</button>
</form>
<p role="status">{status}</p>
{#if report}
  <h2 tabindex="-1" bind:this={reportHeading}>Migration report</h2>
  <p>Shows migrated: {report.migrated}</p>
{/if}

<style>
  p {
    overflow-wrap: anywhere;
  }
</style>
