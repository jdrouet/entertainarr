<script lang="ts">
  import { onMount, tick, type Snippet } from 'svelte'
  import { on } from 'svelte/events'
  import { label, searchShows, type Show } from './api'

  // `preview` gives what applies its answer, the text of the alert, or null on the way to sign-in.
  let {
    folder,
    files,
    current,
    poster,
    preview,
    onclose,
  }: {
    folder: string
    files: string
    current: { show: Show; new_episodes_only: boolean | null } | null
    poster: Snippet<[Show]>
    preview: (show: Show) => Promise<((name: string) => void) | string | null>
    onclose: () => void
  } = $props()

  let dialog: HTMLDialogElement
  let messages: HTMLDivElement | undefined
  let query = $state('')
  let status = $state('')
  let error = $state('')
  let results = $state<Show[]>([])
  let searches = 0
  let pending = $state(false)

  // The last year of a folder name starts what is not the title, unless nothing is left before it.
  function title(folder: string) {
    const text = folder.replace(/\s/.test(folder) ? /_+/g : /[_.]+/g, ' ')
    const trim = (s: string) => s.trimStart().replace(/[\s\-([{]+$/, '')
    // Greedy, so this is the text before the last year.
    const before = /^.*(?<![\p{L}\p{N}])(?=(?:19|20)\d\d(?![\p{L}\p{N}]))/su.exec(text)?.[0] ?? ''
    return trim(before) || trim(text)
  }

  // Reads `onclose` once: a late close of a replaced dialog must not close the new one.
  onMount(() => {
    query = title(folder)
    dialog.showModal()
    if (query) void search()
    return on(dialog, 'close', onclose)
  })

  // Two Shows can share a label; their TMDB ids tell them apart.
  function name(s: Show) {
    const offered = current ? [...results, current.show] : results
    const shared = offered.some((o) => o.tmdb_id !== s.tmdb_id && label(o) === label(s))
    return shared ? `${label(s)}, TMDB ${String(s.tmdb_id)}` : label(s)
  }

  async function search() {
    if (pending) return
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

  // A result low in a long list leaves the status and the alert off screen.
  async function showMessages() {
    await tick()
    messages?.scrollIntoView({ block: 'nearest' })
  }

  async function choose(show: Show) {
    if (pending) return
    pending = true
    error = ''
    const chosen = name(show)
    status = `Reading the files for ${chosen}.`
    // Each opening has its own element, so a late answer finds this one closed.
    const shown = dialog
    void showMessages()
    const answer = await preview(show)
    if (!shown.open) return
    pending = false
    status = ''
    if (typeof answer !== 'function') {
      error = answer ?? ''
      await showMessages()
    } else {
      // Closed first: the focus goes back while the button that opened it still exists.
      shown.close()
      answer(chosen)
    }
  }
</script>

<dialog bind:this={dialog} aria-labelledby="show-picker-title">
  <h2 id="show-picker-title">Choose a Show for {folder}</h2>
  <p>{files}.{current ? ` Now matched to ${name(current.show)}.` : ''}</p>
  {#if current && current.new_episodes_only !== null}
    <p>
      {name(current.show)} stays subscribed, and its Episodes already in the Library stay there.
    </p>
  {/if}
  <form
    role="search"
    onsubmit={(e) => {
      e.preventDefault()
      void search()
    }}
  >
    <label>
      Show name
      <!-- Not a search field: Chromium's first Escape would clear it instead of closing. -->
      <input type="text" autocomplete="off" required bind:value={query} />
    </label>
    <button type="submit" aria-disabled={pending ? 'true' : undefined}>Search</button>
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
  <div bind:this={messages}>
    <p role="status">{status}</p>
    {#if error}<p role="alert">{error}</p>{/if}
  </div>
  {#if results.length > 0}
    <ul>
      {#each results as s (s.tmdb_id)}
        <li>
          {@render poster(s)}
          {name(s)}
          {#if s.tmdb_id === current?.show.tmdb_id}
            Current Show
          {:else}
            <button
              type="button"
              aria-label="Choose {name(s)}"
              aria-disabled={pending ? 'true' : undefined}
              onclick={() => choose(s)}
            >
              Choose
            </button>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
</dialog>

<style>
  dialog {
    overflow-wrap: anywhere;
  }
  li {
    margin-bottom: 0.5em;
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
