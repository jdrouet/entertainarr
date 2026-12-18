import { expect, test, type Page } from '@playwright/test'
import { hold, releaseAndSettle, signInAsNewUser } from './helpers.ts'

type Movie = { tmdb_id: number; title: string; year: number | null; poster_url: string | null }
type Download =
  | { state: 'searching' }
  | { state: 'downloading'; progress: number | null }
  | { state: 'not_found' | 'failed'; searched_at: number }
  | { state: 'import_failed'; error: string }
type Row = Movie & {
  released: boolean
  in_library: boolean
  download: Download | null
  watched: boolean
}
type Answer<T> = T[] | number | 'abort'

const unexpected: string[] = []

test.beforeEach(() => {
  unexpected.length = 0
})

test.afterEach(() => {
  expect(unexpected).toEqual([])
})

const failed = 'Something went wrong. Try again.'
const tmdbDown = 'TMDB is not responding. Try again later.'
const png = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==',
  'base64',
)

function movie(
  id: number,
  title: string,
  year: number | null = 2021,
  poster: string | null = null,
) {
  return { tmdb_id: id, title, year, poster_url: poster } satisfies Movie
}

function row(m: Movie, released = true, download: Download | null = null, in_library = false): Row {
  return { ...m, released, in_library, download, watched: false }
}

function answer(route: Parameters<Parameters<Page['route']>[1]>[0], a: Answer<unknown>) {
  if (a === 'abort') return route.abort()
  if (typeof a === 'number') return route.fulfill({ status: a })
  return route.fulfill({ json: a })
}

async function fakeMovies(
  page: Page,
  o: {
    search?: Answer<Movie> | ((query: string) => Answer<Movie> | Promise<Answer<Movie>>)
    list?: Answer<Row>
    lists?: Answer<Row>[]
    post?: number | 'abort'
    known?: Movie[]
    beforeGet?: (snapshot: Row[]) => Promise<void>
  } = {},
) {
  const rows: Row[] = []
  let gets = 0
  await page.route(
    (url) => url.pathname === '/api/movies',
    async (route) => {
      if (route.request().method() !== 'GET') {
        unexpected.push(`${route.request().method()} ${route.request().url()}`)
        return route.abort()
      }
      const query = new URL(route.request().url()).searchParams.get('query') ?? ''
      return answer(
        route,
        (typeof o.search === 'function' ? await o.search(query) : o.search) ?? [],
      )
    },
  )
  await page.route(
    (url) => url.pathname === '/api/movie-subscriptions',
    async (route) => {
      if (route.request().method() === 'GET') {
        const snapshot = o.lists
          ? o.lists[Math.min(gets, o.lists.length - 1)]
          : o.known
            ? [...rows]
            : o.list
        gets++
        if (Array.isArray(snapshot)) await o.beforeGet?.(snapshot)
        return answer(route, snapshot ?? [])
      }
      const body = route.request().postDataJSON() as { tmdb_id: number }
      const found = o.known?.find((m) => m.tmdb_id === body.tmdb_id)
      if (found && (o.post ?? 201) === 201) rows.push(row(found))
      return answer(route, o.post ?? 201)
    },
  )
  return { gets: () => gets }
}

function overflow(page: Page) {
  return page.evaluate<number>(
    'document.documentElement.scrollWidth - document.documentElement.clientWidth',
  )
}

async function openMovies(page: Page, testInfo: Parameters<typeof signInAsNewUser>[1]) {
  await signInAsNewUser(page, testInfo)
  await page.getByRole('link', { name: 'Movies', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Movies', exact: true })).toBeVisible()
}

async function search(page: Page, query: string) {
  await page.getByLabel('Movie name').fill(query)
  await page.getByRole('button', { name: 'Search', exact: true }).click()
}

function subscribeButton(page: Page, l: string) {
  return page.getByRole('button', { name: `Subscribe to ${l}`, exact: true })
}

function subscribed(page: Page) {
  return page.getByRole('list', { name: 'Subscribed Movies', exact: true })
}

test('a User searches Movies and sees title, year and poster', async ({ page }, testInfo) => {
  await page.route('https://image.tmdb.org/**', (route) =>
    route.fulfill({ contentType: 'image/png', body: png }),
  )
  const poster = 'https://image.tmdb.org/t/p/w92/dune.jpg'
  await fakeMovies(page, {
    search: () => [movie(101, 'Dune', 2021, poster), movie(102, 'Arrival', null)],
  })
  await openMovies(page, testInfo)
  await search(page, 'any')

  const item = (l: string) => page.getByRole('listitem').filter({ has: subscribeButton(page, l) })
  await expect(item('Dune (2021)')).toContainText('Dune (2021)')
  await expect(item('Dune (2021)').locator('img')).toHaveAttribute('src', poster)
  await expect(subscribeButton(page, 'Arrival')).toBeVisible()
  await expect(item('Arrival')).not.toContainText('(')
})

test('a User subscribes to a searched Movie once', async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== 'desktop', 'Movie Subscriptions are household-wide')
  await openMovies(page, testInfo)
  await search(page, 'stub')
  const button = subscribeButton(page, 'Stub Movie (2021)')
  const posted = () =>
    page.waitForResponse(
      (r) => r.request().method() === 'POST' && r.url().endsWith('/api/movie-subscriptions'),
    )

  const first = posted()
  await button.click()
  const created = (await first).status()
  expect([200, 201]).toContain(created)
  await expect(page.getByRole('status')).toHaveText(
    created === 201
      ? 'Subscribed to Stub Movie (2021).'
      : 'Stub Movie (2021) is already subscribed.',
  )
  const second = posted()
  await button.click()
  expect((await second).status()).toBe(200)
  await expect(page.getByRole('status')).toHaveText('Stub Movie (2021) is already subscribed.')

  const items = subscribed(page).getByRole('listitem')
  await expect(items).toHaveCount(1)
  await expect(items).toContainText('Stub Movie (2021)')
  await expect(items).toContainText('Released')
})

test('a User subscribes to a Person and gets their Movies', async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== 'desktop', 'Movie Subscriptions are household-wide')
  await openMovies(page, testInfo)
  await page.getByLabel('Person name').fill('stub')
  await page.getByRole('button', { name: 'Search People', exact: true }).click()
  await expect(page.getByRole('listitem').filter({ hasText: 'Stub Director' })).toContainText(
    'Stub Director · Known for Stub Movie',
  )
  const posted = page.waitForResponse(
    (r) => r.request().method() === 'POST' && r.url().endsWith('/api/person-subscriptions'),
  )
  await subscribeButton(page, 'Stub Director').click()
  expect((await posted).status()).toBe(201)

  const items = subscribed(page).getByRole('listitem')
  await expect(items).toHaveCount(2)
  await expect(items.filter({ hasText: 'Stub Credit (2021)' })).toHaveCount(1)
  await expect(items.filter({ hasText: 'Stub Movie (2021)' })).toHaveCount(1)

  await expect(
    page.getByRole('list', { name: 'Subscribed People' }).getByRole('listitem'),
  ).toContainText('Stub Director')
  await expect(items.filter({ hasText: 'Stub Credit (2021)' })).toContainText('Downloading', {
    timeout: 15_000,
  })
  let deleted = false
  const removed = page.waitForResponse((r) => {
    const match =
      r.request().method() === 'DELETE' && r.url().includes('/api/person-subscriptions/')
    if (match) deleted = true
    return match
  })
  const reloaded = page.waitForResponse(
    (r) =>
      deleted && r.request().method() === 'GET' && r.url().endsWith('/api/movie-subscriptions'),
  )
  await page.getByRole('button', { name: 'Remove Stub Director', exact: true }).click()
  expect((await removed).status()).toBe(204)
  await reloaded
  await expect(page.getByText('No People subscribed.')).toBeVisible()
  await expect(items).toHaveCount(2)
  await expect(items.filter({ hasText: 'Stub Credit (2021)' })).toHaveCount(1)
  await expect(items.filter({ hasText: 'Stub Movie (2021)' })).toHaveCount(1)
})

test('each subscribed Movie says Released or Not released', async ({ page }, testInfo) => {
  await fakeMovies(page, {
    list: [row(movie(101, 'Out', 2020)), row(movie(102, 'Soon', 2099), false)],
  })
  await openMovies(page, testInfo)
  const items = subscribed(page).getByRole('listitem')
  await expect(items).toHaveText(['Watched Out (2020) · Released', 'Soon (2099) · Not released'])
})

for (const [name, o, copy] of [
  ['a blank search', { search: 400 }, 'Enter a movie name.'],
  ['a search with TMDB down', { search: 502 }, tmdbDown],
  ['a search network error', { search: 'abort' }, failed],
  ['a subscribe that finds no Movie', { post: 404 }, 'TMDB no longer knows this Movie.'],
  ['a subscribe with TMDB down', { post: 502 }, tmdbDown],
  ['a subscribe network error', { post: 'abort' }, failed],
  ['a list that fails', { list: 500 }, failed],
  ['a list network error', { list: 'abort' }, failed],
] as const) {
  test(`a failed search, subscribe or list explains why: ${name}`, async ({ page }, testInfo) => {
    await fakeMovies(page, { search: () => [movie(103, 'Gone')], ...o })
    await openMovies(page, testInfo)
    if (!('list' in o)) {
      await search(page, 'gone')
      if ('post' in o) await subscribeButton(page, 'Gone (2021)').click()
    }
    await expect(page.getByRole('alert')).toHaveText(copy)
  })
}

test('a stale search response does not replace newer results', async ({ page }, testInfo) => {
  const old = hold()
  await fakeMovies(page, {
    search: async (q) => {
      if (q !== 'old') return [movie(102, 'New Movie')]
      old.hit()
      await old.released
      return [movie(101, 'Old Movie')]
    },
  })
  await openMovies(page, testInfo)

  await search(page, 'old')
  await old.heldHit
  await search(page, 'new')
  await expect(subscribeButton(page, 'New Movie (2021)')).toBeVisible()
  await releaseAndSettle(page, '/api/movies', old.release)
  expect(await subscribeButton(page, 'Old Movie (2021)').count()).toBe(0)
  expect(await subscribeButton(page, 'New Movie (2021)').count()).toBe(1)
})

test('a stale list response does not hide a newer Movie Subscription', async ({
  page,
}, testInfo) => {
  const alpha = movie(101, 'Alpha')
  const bravo = movie(102, 'Bravo')
  const stale = hold()
  let armed = true
  await fakeMovies(page, {
    known: [alpha, bravo],
    search: [alpha, bravo],
    beforeGet: async (snapshot) => {
      if (snapshot.length === 0 || !armed) return
      armed = false
      stale.hit()
      await stale.released
    },
  })
  await openMovies(page, testInfo)
  await search(page, 'any')

  await subscribeButton(page, 'Alpha (2021)').click()
  await expect(page.getByRole('status')).toHaveText('Subscribed to Alpha (2021).')
  await stale.heldHit
  await subscribeButton(page, 'Bravo (2021)').click()
  await expect(page.getByRole('status')).toHaveText('Subscribed to Bravo (2021).')
  await expect(subscribed(page).getByRole('listitem')).toHaveCount(2)
  await releaseAndSettle(page, '/api/movie-subscriptions', stale.release)
  const texts = await subscribed(page).getByRole('listitem').allTextContents()
  expect(texts.map((t) => t.replace(/\s+/g, ' ').trim())).toEqual([
    'Watched Alpha (2021) · Released',
    'Watched Bravo (2021) · Released',
  ])
})

test('long titles wrap and every Movies control is reachable by keyboard', async ({
  page,
}, testInfo) => {
  test.skip(testInfo.project.name !== 'phone', 'The 390 px width is the phone project')
  const long = movie(110, 'x'.repeat(120))
  const l = `${long.title} (2021)`
  await fakeMovies(page, {
    search: () => [long],
    list: [row(long, true, { state: 'downloading', progress: 100 })],
  })
  await openMovies(page, testInfo)
  await search(page, 'long')
  await expect(subscribeButton(page, l)).toBeVisible()
  await expect(subscribed(page).getByRole('listitem')).toContainText(l)
  await expect(subscribed(page).getByRole('listitem')).toContainText('Downloading 100%')

  expect(await overflow(page)).toBeLessThanOrEqual(0)

  for (const target of [
    page.getByLabel('Movie name'),
    page.getByRole('button', { name: 'Search', exact: true }),
    subscribeButton(page, l),
  ]) {
    const box = await target.boundingBox()
    expect(box?.height).toBeGreaterThanOrEqual(24)
    expect(box?.width).toBeGreaterThanOrEqual(24)
  }

  await page.getByRole('link', { name: 'Back to home' }).focus()
  for (const target of [
    page.getByLabel('Movie name'),
    page.getByRole('button', { name: 'Search', exact: true }),
    subscribeButton(page, l),
  ]) {
    await page.keyboard.press('Tab')
    await expect(target).toBeFocused()
  }
  await expect(subscribed(page).locator('a, button, [tabindex]')).toHaveCount(0)
  await expect(subscribed(page).locator('input')).toHaveCount(1)
  await expect(
    subscribed(page).getByRole('checkbox', { name: `Watched ${l}`, exact: true }),
  ).toHaveCount(1)
})

const at = 1_700_000_000
const a = movie(1, 'A', 2020)

async function openWithClock(page: Page, testInfo: Parameters<typeof openMovies>[1]) {
  await page.clock.install()
  await openMovies(page, testInfo)
}

test('each subscribed Movie shows its download state', async ({ page }, testInfo) => {
  await fakeMovies(page, {
    list: [
      row(movie(1, 'A', 2020), true, { state: 'searching' }),
      row(movie(2, 'B', 2020), true, { state: 'downloading', progress: 42 }),
      row(movie(3, 'C', 2020), true, { state: 'downloading', progress: null }),
      row(movie(4, 'D', 2020), true, { state: 'not_found', searched_at: at }),
      row(movie(5, 'E', 2020), true, { state: 'failed', searched_at: at }),
      row(movie(6, 'F', 2020)),
      row(movie(7, 'Soon', 2099), false, { state: 'searching' }),
    ],
  })
  await openWithClock(page, testInfo)
  await expect(subscribed(page).getByRole('listitem')).toHaveText([
    'Watched A (2020) · Released · Searching…',
    'Watched B (2020) · Released · Downloading 42%',
    'Watched C (2020) · Released · Downloading',
    'Watched D (2020) · Released · No release found',
    'Watched E (2020) · Released · Search failed',
    'Watched F (2020) · Released',
    'Soon (2099) · Not released',
  ])
})

test('the Movie list refreshes while a Movie is searching', async ({ page }, testInfo) => {
  await fakeMovies(page, {
    lists: [
      [row(a, true, { state: 'searching' })],
      [row(a, true, { state: 'downloading', progress: 42 })],
    ],
  })
  await openWithClock(page, testInfo)
  await expect(subscribed(page).getByRole('listitem')).toHaveText(
    'Watched A (2020) · Released · Searching…',
  )
  await page.clock.runFor(6000)
  await expect(subscribed(page).getByRole('listitem')).toHaveText(
    'Watched A (2020) · Released · Downloading 42%',
  )
})

test('the Movie list stops polling once nothing is searching or downloading', async ({
  page,
}, testInfo) => {
  const fake = await fakeMovies(page, {
    lists: [
      [row(a, true, { state: 'searching' })],
      [row(a, true, { state: 'not_found', searched_at: at })],
    ],
  })
  await openWithClock(page, testInfo)
  await expect(subscribed(page).getByRole('listitem')).toHaveText(
    'Watched A (2020) · Released · Searching…',
  )
  await page.clock.runFor(6000)
  await expect(subscribed(page).getByRole('listitem')).toHaveText(
    'Watched A (2020) · Released · No release found',
  )
  const before = fake.gets()
  await page.clock.runFor(12000)
  await page.waitForTimeout(200)
  expect(fake.gets()).toBe(before)
})

test('a failed poll keeps the rows, shows the alert and the next poll clears it', async ({
  page,
}, testInfo) => {
  await fakeMovies(page, {
    lists: [
      [row(a, true, { state: 'searching' })],
      500,
      [row(a, true, { state: 'not_found', searched_at: at })],
    ],
  })
  await openWithClock(page, testInfo)
  await expect(subscribed(page).getByRole('listitem')).toHaveText(
    'Watched A (2020) · Released · Searching…',
  )
  await page.clock.runFor(6000)
  await expect(page.getByRole('alert')).toHaveText('Could not refresh the Movies. Retrying.')
  await expect(subscribed(page).getByRole('listitem')).toHaveText(
    'Watched A (2020) · Released · Searching…',
  )
  await page.clock.runFor(6000)
  await expect(subscribed(page).getByRole('listitem')).toHaveText(
    'Watched A (2020) · Released · No release found',
  )
  await expect(page.getByRole('alert')).toHaveCount(0)
})

test('a Movie row with a malformed download is a list error', async ({ page }, testInfo) => {
  const bad = { ...row(a), download: { state: 'nope' } }
  await fakeMovies(page, { list: [bad] as unknown as Row[] })
  await openMovies(page, testInfo)
  await expect(page.getByRole('alert')).toHaveText(failed)
})

test('a Movie row with a malformed in_library is a list error', async ({ page }, testInfo) => {
  const bad = { ...row(a), in_library: 'yes' }
  await fakeMovies(page, { list: [bad] as unknown as Row[] })
  await openMovies(page, testInfo)
  await expect(page.getByRole('alert')).toHaveText(failed)
})

test('a Movie in the Library says In Library and a failed import says why', async ({
  page,
}, testInfo) => {
  const error = 'could not copy into the Library: the Library folder is missing'
  await fakeMovies(page, {
    list: [
      row(movie(1, 'Kept', 2021), true, null, true),
      row(movie(2, 'Broken', 2021), true, { state: 'import_failed', error }),
    ],
  })
  await openMovies(page, testInfo)
  await expect(subscribed(page).getByRole('listitem')).toHaveText([
    'Watched Kept (2021) · In Library',
    `Watched Broken (2021) · Released · Import failed: ${error}`,
  ])
})

test('a Movie that is not released is never polled', async ({ page }, testInfo) => {
  const fake = await fakeMovies(page, {
    list: [row(movie(7, 'Soon', 2099), false, { state: 'searching' })],
  })
  await openWithClock(page, testInfo)
  await expect(subscribed(page).getByRole('listitem')).toHaveText('Soon (2099) · Not released')
  const before = fake.gets()
  await page.clock.runFor(12000)
  await page.waitForTimeout(200)
  expect(fake.gets()).toBe(before)
})

test('a failed reload with nothing in progress says Something went wrong', async ({
  page,
}, testInfo) => {
  await fakeMovies(page, { search: [a], lists: [[], 500] })
  await openMovies(page, testInfo)
  await search(page, 'a')
  await subscribeButton(page, 'A (2020)').click()
  await expect(page.getByRole('alert')).toHaveText(failed)
  await expect(page.getByText('Retrying.')).toHaveCount(0)
})
