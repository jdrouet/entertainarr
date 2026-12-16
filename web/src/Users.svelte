<script lang="ts">
  type User = { id: number; username: string }

  function isUser(v: unknown): v is User {
    return (
      typeof v === 'object' &&
      v !== null &&
      'id' in v &&
      typeof v.id === 'number' &&
      'username' in v &&
      typeof v.username === 'string'
    )
  }

  const failed = 'Something went wrong. Try again.'

  let users = $state<User[] | null>(null)
  let username = $state('')
  let password = $state('')
  let formError = $state('')
  let listError = $state('')
  let removeError = $state('')
  let status = $state('')
  let creating = $state(false)
  let loads = 0
  let usernameInput = $state<HTMLInputElement>()
  let usersHeading = $state<HTMLHeadingElement>()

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
      const res = await call('GET', '/api/users')
      const body: unknown = res.ok ? await res.json() : null
      if (n !== loads) return
      if (Array.isArray(body) && body.every(isUser)) {
        users = body
        listError = ''
      } else if (res.status !== 401) listError = failed
    } catch {
      if (n === loads) listError = failed
    }
  }

  async function create(event: SubmitEvent) {
    event.preventDefault()
    formError = ''
    status = ''
    creating = true
    try {
      const res = await call('POST', '/api/users', { username, password })
      const body: unknown = res.status === 201 ? await res.json() : null
      if (isUser(body)) {
        username = ''
        password = ''
        status = `Created ${body.username}.`
        usernameInput?.focus()
        void load()
      } else if (res.status === 409) formError = 'That username is already taken.'
      else if (res.status === 400) formError = 'Enter a username and a password.'
      else if (res.status !== 401) formError = failed
    } catch {
      formError = failed
    } finally {
      creating = false
    }
  }

  async function remove(user: User) {
    if (!confirm(`Remove ${user.username}? They will be signed out and cannot sign in again.`))
      return
    status = ''
    removeError = ''
    try {
      const res = await call('DELETE', `/api/users/${String(user.id)}`)
      if (res.status === 204 || res.status === 404) {
        void load()
        users = users?.filter((u) => u.id !== user.id) ?? null
        status = `Removed ${user.username}.`
        usersHeading?.focus()
      } else if (res.status !== 401) removeError = failed
    } catch {
      removeError = failed
    }
  }

  void load()
</script>

<h1>Manage Users</h1>
<a href="/">Back to home</a>
<h2>Create a User</h2>
<form onsubmit={create}>
  <label>
    Username
    <input
      name="username"
      autocomplete="off"
      required
      bind:value={username}
      bind:this={usernameInput}
    />
  </label>
  <label>
    Password
    <input
      name="password"
      type="password"
      autocomplete="new-password"
      required
      bind:value={password}
    />
  </label>
  {#if formError}<p role="alert">{formError}</p>{/if}
  <button type="submit" disabled={creating}>Create User</button>
</form>
<p role="status">{status}</p>
<h2 tabindex="-1" bind:this={usersHeading}>Users</h2>
{#if listError || removeError}<p role="alert">{listError || removeError}</p>{/if}
{#if users === null}
  {#if !listError}<p>Loading Users…</p>{/if}
{:else if users.length === 0}
  <p>No Users yet.</p>
{:else}
  <ul>
    {#each users as u (u.id)}
      <li>
        {u.username}
        <button type="button" aria-label="Remove {u.username}" onclick={() => remove(u)}>
          Remove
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
