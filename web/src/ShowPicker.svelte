<script lang="ts">
  import { onMount, type Snippet } from 'svelte'
  import { on } from 'svelte/events'
  import { label, searchShows, type Show } from './api'

  let {
    folder,
    poster,
    onclose,
  }: { folder: string; poster: Snippet<[Show]>; onclose: () => void } = $props()

  let dialog: HTMLDialogElement
  let query = $state('')
  let status = $state('')
  let error = $state('')
  let results = $state<Show[]>([])
  let searches = 0

  // Reads `onclose` once: a late close of a replaced dialog must not close the new one.
  onMount(() => {
    dialog.showModal()
    return on(dialog, 'close', onclose)
  })

  // Two results can share a label; their TMDB ids tell them apart.
  function name(s: Show) {
    const shared = results.filter((r) => label(r) === label(s)).length > 1
    return shared ? `${label(s)}, TMDB ${String(s.tmdb_id)}` : label(s)
  }

  async function search(event: SubmitEvent) {
    event.preventDefault()
    const n = ++searches
    const sent = query
    results = []
    error = ''
    status = 'Searching…'
    const found = await searchShows(sent)
    if (n !== searches) return
    status = ''
    if (!Array.isArray(found)) error = found ?? ''
    else {
      results = found
      const count = found.length === 1 ? '1 Show' : `${String(found.length)} Shows`
      status = found.length === 0 ? `No Shows match "${sent}".` : `${count} found.`
    }
  }
</script>

<dialog bind:this={dialog} aria-labelledby="show-picker-title">
  <h2 id="show-picker-title">Search TMDB for {folder}</h2>
  <p>Name the folder like its Show, as in Title (Year), then scan again.</p>
  <form role="search" onsubmit={search}>
    <label>
      Show name
      <!-- Not a search field: Chromium's first Escape would clear it instead of closing. -->
      <input type="text" autocomplete="off" required bind:value={query} />
    </label>
    <button type="submit">Search</button>
  </form>
  <button
    type="button"
    onclick={() => {
      dialog.close()
    }}
  >
    Cancel
  </button>
  <p>TMDB answers with 20 Shows at most. If yours is not listed, search for its full title.</p>
  <p role="status">{status}</p>
  {#if error}<p role="alert">{error}</p>{/if}
  {#if results.length > 0}
    <ul>
      {#each results as s (s.tmdb_id)}
        <li>
          {@render poster(s)}
          {name(s)}
        </li>
      {/each}
    </ul>
  {/if}
</dialog>

<style>
  dialog {
    overflow-wrap: anywhere;
  }
  input {
    max-width: 100%;
    box-sizing: border-box;
  }
  button,
  input {
    min-height: 24px;
  }
</style>
