import { expect, test, type Page } from '@playwright/test'
import { signIn, signInAsAdmin, uniqueName } from './helpers.ts'

// Only the desktop-only journey may touch the real Subscriptions or Show 7.

type Show = {
  tmdb_id: number
  title: string
  first_air_year: number | null
  poster_url: string | null
}

type SubscriptionsOptions = {
  known?: Show[]
  get?: number
  post?: number | 'abort'
  beforeGet?: (snapshot: Show[]) => Promise<void>
}

type Answer = Show[] | number | 'abort' | 'real'

const password = 'pw for tests'
const failed = 'Something went wrong. Try again.'
const tmdbDown = 'TMDB is not responding. Try again later.'
const png = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==',
  'base64',
)

function fake(id: number, title: string, year: number | null = 2001, poster: string | null = null) {
  return { tmdb_id: id, title, first_air_year: year, poster_url: poster } satisfies Show
}

async function fakeSubscriptions(page: Page, list: Show[], o: SubscriptionsOptions = {}) {
  await page.route(
    (url) => url.pathname === '/api/subscriptions',
    async (route) => {
      if (route.request().method() === 'GET') {
        const snapshot = [...list]
        await o.beforeGet?.(snapshot)
        return route.fulfill({ status: o.get ?? 200, json: snapshot })
      }
      const post = o.post ?? 201
      if (post === 'abort') return route.abort()
      if (post === 201) {
        const body = route.request().postDataJSON() as { tmdb_id: number }
        const show = o.known?.find((s) => s.tmdb_id === body.tmdb_id)
        if (show) list.push(show)
      }
      return route.fulfill({ status: post })
    },
  )
}

async function fakeSearch(page: Page, answer: (query: string) => Answer | Promise<Answer>) {
  await page.route(
    (url) => url.pathname === '/api/shows',
    async (route) => {
      const query = new URL(route.request().url()).searchParams.get('query') ?? ''
      const a = await answer(query)
      if (a === 'real') return route.continue()
      if (a === 'abort') return route.abort()
      if (typeof a === 'number') return route.fulfill({ status: a })
      return route.fulfill({ json: a })
    },
  )
}

function hold() {
  let release: () => void = () => undefined
  const released = new Promise<void>((resolve) => {
    release = resolve
  })
  let hit: () => void = () => undefined
  const heldHit = new Promise<void>((resolve) => {
    hit = resolve
  })
  return { release, released, hit, heldHit }
}

// Waits until the held response has reached the page and had time to render.
async function releaseAndSettle(page: Page, path: string, release: () => void) {
  const landed = page.waitForResponse((r) => new URL(r.url()).pathname === path)
  release()
  await (await landed).finished()
  await page.waitForTimeout(250)
  await page.evaluate('new Promise((resolve) => requestAnimationFrame(() => resolve(0)))')
}

async function openShows(page: Page) {
  await signInAsAdmin(page)
  await page.goto('/shows')
  await expect(page.getByRole('heading', { name: 'Shows', exact: true })).toBeVisible()
}

async function search(page: Page, query: string) {
  await page.getByLabel('Show name').fill(query)
  await page.getByRole('button', { name: 'Search', exact: true }).click()
}

function subscribeButton(page: Page, l: string) {
  return page.getByRole('button', { name: `Subscribe to ${l}`, exact: true })
}

function subscription(page: Page, l: string) {
  return page.getByRole('listitem').filter({ hasText: l, hasNot: page.getByRole('button') })
}

test('search results show title, year and poster, never a broken image', async ({ page }) => {
  await page.route('https://image.tmdb.org/**', (route) =>
    route.request().url().endsWith('/ok.jpg')
      ? route.fulfill({ contentType: 'image/png', body: png })
      : route.abort(),
  )
  await fakeSubscriptions(page, [])
  await fakeSearch(page, () => [
    fake(101, 'Loaded', 2001, 'https://image.tmdb.org/t/p/w92/ok.jpg'),
    fake(102, 'Undated', null),
    fake(103, 'Broken', 2003, 'https://image.tmdb.org/t/p/w92/broken.jpg'),
  ])
  await openShows(page)
  await search(page, 'any')

  const row = (l: string) => page.getByRole('listitem').filter({ has: subscribeButton(page, l) })
  await expect(subscribeButton(page, 'Loaded (2001)')).toBeVisible()
  await expect(row('Loaded (2001)').locator('img')).toHaveJSProperty('naturalWidth', 1)
  await expect(subscribeButton(page, 'Undated')).toBeVisible()
  await expect(row('Undated')).not.toContainText('(')
  await expect(subscribeButton(page, 'Broken (2003)')).toBeVisible()
  await expect(row('Broken (2003)').locator('img')).toHaveCount(0)
})

test('a search that finds nothing or reaches no TMDB says so', async ({ page }) => {
  await fakeSubscriptions(page, [])
  await fakeSearch(page, (q) => (q === 'none' ? [] : q === 'down' ? 502 : 'real'))
  await openShows(page)

  await search(page, 'none')
  await expect(page.getByText('No Shows match "none".')).toBeVisible()
  await search(page, 'down')
  await expect(page.getByRole('alert')).toHaveText(tmdbDown)
  await search(page, '   ')
  await expect(page.getByRole('alert')).toHaveText('Enter a show name.')
})

for (const [name, answer] of [
  ['500', 500],
  ['a network error', 'abort'],
] as const) {
  test(`a search that fails with ${name} explains why`, async ({ page }) => {
    await fakeSubscriptions(page, [])
    await fakeSearch(page, () => answer)
    await openShows(page)
    await search(page, 'any')
    await expect(page.getByRole('alert')).toHaveText(failed)
  })
}

test('a list that cannot load says so', async ({ page }) => {
  await fakeSubscriptions(page, [], { get: 500 })
  await openShows(page)
  await expect(page.getByRole('alert')).toHaveText(failed)
})

test('a User subscribes to a searched Show only once', async ({ page }, testInfo) => {
  test.skip(
    testInfo.project.name !== 'desktop',
    'Subscriptions are household-wide and the stub has one Show',
  )
  const name = uniqueName(testInfo)
  await signInAsAdmin(page)
  const made = await page.request.post('/api/users', {
    headers: { 'content-type': 'application/json' },
    data: { username: name, password },
  })
  expect(made.status()).toBe(201)
  await page.context().clearCookies()
  await page.route('https://image.tmdb.org/**', (route) => route.abort())
  await signIn(page, name, password)
  await expect(page.getByText(`Signed in as ${name}`)).toBeVisible()

  await page.getByRole('link', { name: 'Shows', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Shows', exact: true })).toBeVisible()
  await expect(
    page.getByText('No Subscriptions yet. Find a Show above to subscribe.'),
  ).toBeVisible()

  await search(page, 'stub')
  const button = subscribeButton(page, 'Stub Show (2020)')
  await button.click()
  await expect(page.getByRole('status')).toHaveText('Subscribed to Stub Show (2020).')
  await expect(button).toBeFocused()
  await expect(subscription(page, 'Stub Show (2020)')).toHaveCount(1)

  await button.click()
  await expect(page.getByRole('status')).toHaveText(
    'Stub Show (2020) is already in the Subscriptions.',
  )
  await page.reload()
  await expect(subscription(page, 'Stub Show (2020)')).toHaveCount(1)
})

test('subscribing a Show already in the Subscriptions adds no second row', async ({ page }) => {
  const dup = fake(104, 'Dup', 2004)
  await fakeSubscriptions(page, [dup], { post: 200 })
  await fakeSearch(page, () => [dup])
  await openShows(page)
  await expect(subscription(page, 'Dup (2004)')).toHaveCount(1)

  await search(page, 'dup')
  await subscribeButton(page, 'Dup (2004)').click()
  await expect(page.getByRole('status')).toHaveText('Dup (2004) is already in the Subscriptions.')
  await expect(subscription(page, 'Dup (2004)')).toHaveCount(1)
})

test('a stale search response does not replace newer results', async ({ page }) => {
  const old = hold()
  await fakeSubscriptions(page, [])
  await fakeSearch(page, async (q) => {
    if (q !== 'old') return [fake(102, 'New Show')]
    old.hit()
    await old.released
    return [fake(101, 'Old Show')]
  })
  await openShows(page)

  await search(page, 'old')
  await old.heldHit
  await search(page, 'new')
  await expect(subscribeButton(page, 'New Show (2001)')).toBeVisible()
  await releaseAndSettle(page, '/api/shows', old.release)
  await expect(subscribeButton(page, 'Old Show (2001)')).toHaveCount(0)
  await expect(subscribeButton(page, 'New Show (2001)')).toBeVisible()
})

test('the no-match message names the submitted search, not later typing', async ({ page }) => {
  const pending = hold()
  await fakeSubscriptions(page, [])
  await fakeSearch(page, async () => {
    pending.hit()
    await pending.released
    return []
  })
  await openShows(page)

  await search(page, 'old')
  await pending.heldHit
  await page.getByLabel('Show name').fill('new')
  await releaseAndSettle(page, '/api/shows', pending.release)
  await expect(page.getByText('No Shows match "old".')).toBeVisible()
})

test('a stale list response does not hide a newer Subscription', async ({ page }) => {
  const alpha = fake(101, 'Alpha', 2001)
  const bravo = fake(102, 'Bravo', 2002)
  const stale = hold()
  let armed = true
  await fakeSubscriptions(page, [], {
    known: [alpha, bravo],
    beforeGet: async (snapshot) => {
      if (snapshot.length === 0 || !armed) return
      armed = false
      stale.hit()
      await stale.released
    },
  })
  await fakeSearch(page, () => [alpha, bravo])
  await openShows(page)
  await search(page, 'any')

  await subscribeButton(page, 'Alpha (2001)').click()
  await expect(page.getByRole('status')).toHaveText('Subscribed to Alpha (2001).')
  await stale.heldHit
  await subscribeButton(page, 'Bravo (2002)').click()
  await expect(page.getByRole('status')).toHaveText('Subscribed to Bravo (2002).')
  await expect(subscription(page, 'Bravo (2002)')).toHaveCount(1)
  await releaseAndSettle(page, '/api/subscriptions', stale.release)
  await expect(subscription(page, 'Bravo (2002)')).toHaveCount(1)
  await expect(subscription(page, 'Alpha (2001)')).toHaveCount(1)
})

for (const [name, post, copy] of [
  ['502', 502, tmdbDown],
  ['404', 404, 'TMDB no longer knows this Show.'],
  ['500', 500, failed],
  ['a network error', 'abort', failed],
] as const) {
  test(`a Subscribe that fails with ${name} explains why`, async ({ page }) => {
    await fakeSubscriptions(page, [], { post })
    await fakeSearch(page, () => [fake(103, 'Gone')])
    await openShows(page)
    await search(page, 'gone')
    await subscribeButton(page, 'Gone (2001)').click()
    await expect(page.getByRole('alert')).toHaveText(copy)
    await expect(page.getByRole('status')).toHaveText('')
    await expect(subscribeButton(page, 'Gone (2001)')).toBeEnabled()
  })
}
