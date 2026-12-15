<script lang="ts">
  const signIn = location.pathname === '/sign-in'

  let username = $state('')
  let password = $state('')
  let error = $state('')
  let me = $state<string | null>(null)

  async function submit(event: SubmitEvent) {
    event.preventDefault()
    error = ''
    try {
      const res = await fetch('/api/sign-in', {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ username, password }),
      })
      if (res.status === 204) location.assign('/')
      else if (res.status === 401) error = 'Wrong username or password.'
      else error = 'Sign-in failed. Try again.'
    } catch {
      error = 'Sign-in failed. Try again.'
    }
  }

  async function loadMe() {
    const res = await fetch('/api/me')
    if (res.status === 401) location.assign('/sign-in')
    else if (res.ok) {
      const body: unknown = await res.json()
      if (
        typeof body === 'object' &&
        body !== null &&
        'username' in body &&
        typeof body.username === 'string'
      ) {
        me = body.username
      }
    }
  }

  async function signOut() {
    await fetch('/api/sign-out', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: '{}',
    })
    location.assign('/sign-in')
  }

  if (!signIn) void loadMe()
</script>

<main>
  {#if signIn}
    <h1>Sign in</h1>
    <form onsubmit={submit}>
      <label>
        Username
        <input name="username" autocomplete="username" required bind:value={username} />
      </label>
      <label>
        Password
        <input
          name="password"
          type="password"
          autocomplete="current-password"
          required
          bind:value={password}
        />
      </label>
      {#if error}<p role="alert">{error}</p>{/if}
      <button type="submit">Sign in</button>
    </form>
  {:else if me !== null}
    <h1>Entertainarr</h1>
    <p>Signed in as {me}</p>
    <button type="button" onclick={signOut}>Sign out</button>
  {/if}
</main>
