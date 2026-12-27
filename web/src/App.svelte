<script lang="ts">
  import AccessTokens from './AccessTokens.svelte'
  import Albums from './Albums.svelte'
  import Artists from './Artists.svelte'
  import Episodes from './Episodes.svelte'
  import LibraryScan from './LibraryScan.svelte'
  import LidarrMigration from './LidarrMigration.svelte'
  import Movies from './Movies.svelte'
  import Shows from './Shows.svelte'
  import RadarrMigration from './RadarrMigration.svelte'
  import SonarrMigration from './SonarrMigration.svelte'
  import Users from './Users.svelte'

  const signIn = location.pathname === '/sign-in'
  const users = location.pathname === '/users'
  const accessTokens = location.pathname === '/access-tokens'
  const sonarr = location.pathname === '/sonarr'
  const radarr = location.pathname === '/radarr'
  const lidarr = location.pathname === '/lidarr'
  const libraryScan = location.pathname === '/library-scan'
  const shows = location.pathname === '/shows'
  const movies = location.pathname === '/movies'
  const artists = location.pathname === '/artists'
  const showId = location.pathname.startsWith('/shows/') ? location.pathname.slice(7) : null
  const artistId = location.pathname.startsWith('/artists/') ? location.pathname.slice(9) : null

  let username = $state('')
  let password = $state('')
  let error = $state('')
  let me = $state<{ username: string; admin: boolean } | null>(null)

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
        typeof body.username === 'string' &&
        'admin' in body &&
        typeof body.admin === 'boolean'
      ) {
        me = { username: body.username, admin: body.admin }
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
  {:else if me !== null && users}
    {#if me.admin}
      <Users />
    {:else}
      <h1>Only the Admin can manage Users.</h1>
      <a href="/">Back to home</a>
    {/if}
  {:else if me !== null && accessTokens}
    {#if !me.admin}
      <AccessTokens />
    {:else}
      <h1>Only a User has access tokens.</h1>
      <a href="/">Back to home</a>
    {/if}
  {:else if me !== null && sonarr}
    {#if me.admin}
      <SonarrMigration />
    {:else}
      <h1>Only the Admin can migrate from sonarr.</h1>
      <a href="/">Back to home</a>
    {/if}
  {:else if me !== null && radarr}
    {#if me.admin}
      <RadarrMigration />
    {:else}
      <h1>Only the Admin can migrate from radarr.</h1>
      <a href="/">Back to home</a>
    {/if}
  {:else if me !== null && lidarr}
    {#if me.admin}
      <LidarrMigration />
    {:else}
      <h1>Only the Admin can migrate from lidarr.</h1>
      <a href="/">Back to home</a>
    {/if}
  {:else if me !== null && libraryScan}
    {#if me.admin}
      <LibraryScan />
    {:else}
      <h1>Only the Admin can scan the Library.</h1>
      <a href="/">Back to home</a>
    {/if}
  {:else if me !== null && shows}
    <Shows />
  {:else if me !== null && movies}
    <Movies watching={!me.admin} />
  {:else if me !== null && artists}
    <Artists />
  {:else if me !== null && showId !== null}
    <Episodes id={showId} watching={!me.admin} />
  {:else if me !== null && artistId !== null}
    <Albums id={artistId} />
  {:else if me !== null}
    <h1>Entertainarr</h1>
    <p>Signed in as {me.username}</p>
    <a href="/shows">Shows</a>
    <a href="/movies">Movies</a>
    <a href="/artists">Artists</a>
    {#if !me.admin}<a href="/access-tokens">Access tokens</a>{/if}
    {#if me.admin}
      <a href="/users">Manage Users</a>
      <a href="/sonarr">Migrate from sonarr</a>
      <a href="/radarr">Migrate from radarr</a>
      <a href="/lidarr">Migrate from lidarr</a>
      <a href="/library-scan">Library scan</a>
    {/if}
    <button type="button" onclick={signOut}>Sign out</button>
  {/if}
</main>
