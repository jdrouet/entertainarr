<script lang="ts">
  type Token = { id: number; name: string; created_at: number }

  function isToken(v: unknown): v is Token {
    return (
      typeof v === 'object' &&
      v !== null &&
      'id' in v &&
      typeof v.id === 'number' &&
      'name' in v &&
      typeof v.name === 'string' &&
      'created_at' in v &&
      typeof v.created_at === 'number'
    )
  }

  const failed = 'Something went wrong. Try again.'

  let tokens = $state<Token[] | null>(null)
  let name = $state('')
  let secret = $state('')
  let secretId = $state<number | null>(null)
  let formError = $state('')
  let listError = $state('')
  let removeError = $state('')
  let creating = $state(false)
  let loads = 0

  async function call(method: string, path: string, body?: unknown): Promise<Response> {
    const res = await fetch(path, {
      method,
      headers: { 'content-type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
    })
    if (res.status === 401) location.assign('/sign-in')
    return res
  }

  async function load() {
    const n = ++loads
    try {
      const res = await call('GET', '/api/access-tokens')
      const body: unknown = res.ok ? await res.json() : null
      if (n !== loads) return
      if (Array.isArray(body) && body.every(isToken)) {
        tokens = body
        listError = ''
      } else if (res.status !== 401) listError = failed
    } catch {
      if (n === loads) listError = failed
    }
  }

  async function create(event: SubmitEvent) {
    event.preventDefault()
    formError = ''
    secret = ''
    secretId = null
    creating = true
    try {
      const res = await call('POST', '/api/access-tokens', { name })
      const body: unknown = res.status === 201 ? await res.json() : null
      if (isToken(body) && 'token' in body && typeof body.token === 'string') {
        name = ''
        secret = body.token
        secretId = body.id
        void load()
      } else if (res.status === 400) formError = 'Enter a name of at most 100 characters.'
      else if (res.status !== 401) formError = failed
    } catch {
      formError = failed
    } finally {
      creating = false
    }
  }

  async function revoke(token: Token) {
    if (!confirm(`Revoke ${token.name}? Anything using it will stop working.`)) return
    removeError = ''
    try {
      const res = await call('DELETE', `/api/access-tokens/${String(token.id)}`)
      if (res.status === 204 || res.status === 404) {
        if (secretId === token.id) secret = ''
        void load()
        tokens = tokens?.filter((t) => t.id !== token.id) ?? null
      } else if (res.status !== 401) removeError = failed
    } catch {
      removeError = failed
    }
  }

  void load()
</script>

<svelte:window onpagehide={() => (secret = '')} />
<h1>Access tokens</h1>
<a href="/">Back to home</a>
<h2>Create a token</h2>
<form onsubmit={create}>
  <label>
    Name
    <input name="name" autocomplete="off" required maxlength="100" bind:value={name} />
  </label>
  {#if formError}<p role="alert">{formError}</p>{/if}
  <button type="submit" disabled={creating}>Create token</button>
</form>
{#if secret}
  <p role="status">Copy this token now. It will not be shown again. <code>{secret}</code></p>
{/if}
<h2>Your tokens</h2>
{#if listError || removeError}<p role="alert">{listError || removeError}</p>{/if}
{#if tokens === null}
  {#if !listError}<p>Loading tokens…</p>{/if}
{:else if tokens.length === 0}
  <p>No tokens yet.</p>
{:else}
  <ul>
    {#each tokens as t (t.id)}
      <li>
        {t.name}
        <time datetime={new Date(t.created_at * 1000).toISOString()}>
          {new Date(t.created_at * 1000).toLocaleDateString()}
        </time>
        <button type="button" aria-label="Revoke {t.name}" onclick={() => revoke(t)}>
          Revoke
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
