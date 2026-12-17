import { expect, test, type Locator, type Page, type Route } from '@playwright/test'
import { hold, releaseAndSettle, signInAsNewUser } from './helpers.ts'

type Person = { tmdb_id: number; name: string; known_for: string[]; profile_url: string | null }
type Answer = readonly unknown[] | number | 'abort'

const unexpected: string[] = []

test.beforeEach(() => {
  unexpected.length = 0
})

test.afterEach(() => {
  expect(unexpected).toEqual([])
})

const failed = 'Something went wrong. Try again.'
const tmdbDown = 'TMDB is not responding. Try again later.'

function person(
  id: number,
  name: string,
  known_for: string[] = [],
  profile_url: string | null = null,
) {
  return { tmdb_id: id, name, known_for, profile_url } satisfies Person
}

function answer(route: Route, a: Answer) {
  if (a === 'abort') return route.abort()
  if (typeof a === 'number') return route.fulfill({ status: a })
  return route.fulfill({ json: a })
}

async function fakePeople(
  page: Page,
  o: {
    search?: Answer | ((query: string) => Answer | Promise<Answer>)
    post?: number | 'abort' | (() => number | Promise<number>)
    list?: (gets: number) => unknown[]
  } = {},
) {
  const queries: string[] = []
  const bodies: unknown[] = []
  let gets = 0
  await page.route(
    (url) => url.pathname === '/api/people',
    async (route) => {
      if (route.request().method() !== 'GET') {
        unexpected.push(`${route.request().method()} ${route.request().url()}`)
        return route.abort()
      }
      const query = new URL(route.request().url()).searchParams.get('query') ?? ''
      queries.push(query)
      return answer(
        route,
        (typeof o.search === 'function' ? await o.search(query) : o.search) ?? [],
      )
    },
  )
  await page.route(
    (url) => url.pathname === '/api/person-subscriptions',
    async (route) => {
      if (route.request().method() !== 'POST') {
        unexpected.push(`${route.request().method()} ${route.request().url()}`)
        return route.abort()
      }
      bodies.push(route.request().postDataJSON())
      const post = typeof o.post === 'function' ? await o.post() : (o.post ?? 201)
      return answer(route, post)
    },
  )
  await page.route(
    (url) => url.pathname === '/api/movie-subscriptions',
    (route) => {
      if (route.request().method() !== 'GET') {
        unexpected.push(`${route.request().method()} ${route.request().url()}`)
        return route.abort()
      }
      const list = o.list?.(gets) ?? []
      gets++
      return answer(route, list)
    },
  )
  return { queries, bodies, gets: () => gets }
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

async function searchPeople(page: Page, query: string) {
  await page.getByLabel('Person name').fill(query)
  await page.getByRole('button', { name: 'Search People', exact: true }).click()
}

function personButton(page: Page, name: string) {
  return page.getByRole('button', { name: `Subscribe to ${name}`, exact: true })
}

const tarantino = person(21, 'Quentin Tarantino', ['Pulp Fiction', 'Kill Bill'])

test("a User searches People and sees each one's best-known work", async ({ page }, testInfo) => {
  const fake = await fakePeople(page, { search: [tarantino, person(22, 'Bare')] })
  await openMovies(page, testInfo)
  await searchPeople(page, 'a&b')

  const item = (n: string) => page.getByRole('listitem').filter({ has: personButton(page, n) })
  await expect(item('Quentin Tarantino')).toContainText(
    'Quentin Tarantino · Known for Pulp Fiction, Kill Bill',
  )
  await expect(item('Bare')).toHaveText(/^\s*Bare\s*Subscribe\s*$/)
  expect(fake.queries).toEqual(['a&b'])
})

for (const [name, search, expected] of [
  ['a blank search', 400, 'Enter a person name.'],
  ['TMDB down', 502, tmdbDown],
  ['a server error', 500, failed],
  ['a network error', 'abort', failed],
  ['a malformed known_for', [{ tmdb_id: 1, name: 'x', known_for: [1], profile_url: null }], failed],
] as const) {
  test(`a Person search that fails shows its message: ${name}`, async ({ page }, testInfo) => {
    await fakePeople(page, { search })
    await openMovies(page, testInfo)
    await searchPeople(page, 'zz')
    await expect(page.getByRole('alert')).toHaveText(expected)
  })
}

test('a Person search with no match says so', async ({ page }, testInfo) => {
  await fakePeople(page, { search: [] })
  await openMovies(page, testInfo)
  await searchPeople(page, 'zz')
  await expect(page.getByText('No People match "zz".')).toBeVisible()
})

test('a User subscribes to a Person once and the list reloads', async ({ page }, testInfo) => {
  const post = hold()
  let posts = 0
  const fake = await fakePeople(page, {
    search: [tarantino],
    post: async () => {
      posts++
      if (posts === 1) {
        post.hit()
        await post.released
        return 201
      }
      return 200
    },
    list: () =>
      posts > 0
        ? [
            {
              tmdb_id: 50,
              title: 'Stub Credit',
              year: 2021,
              poster_url: null,
              released: true,
              in_library: false,
              download: null,
            },
          ]
        : [],
  })
  await openMovies(page, testInfo)
  await expect(page.getByText('No Movies yet. Find a Movie above to subscribe.')).toBeVisible()
  await searchPeople(page, 'quentin')
  const button = personButton(page, 'Quentin Tarantino')
  const status = page.getByRole('status')

  await button.click()
  await post.heldHit
  await expect(status).toHaveText('Subscribing to Quentin Tarantino…')
  await expect(button).toBeDisabled()
  const before = fake.gets()
  await page.evaluate('document.activeElement?.blur()')
  await expect(button).not.toBeFocused()
  post.release()
  await expect(status).toHaveText('Subscribed to Quentin Tarantino. Their Movies are listed below.')
  await expect(
    page.getByRole('list', { name: 'Subscribed Movies' }).getByRole('listitem'),
  ).toContainText('Stub Credit (2021)')
  await expect(button).toBeFocused()
  expect(fake.gets()).toBe(before + 1)
  expect(fake.bodies).toEqual([{ tmdb_id: 21 }])

  await button.click()
  await expect(status).toHaveText('Quentin Tarantino is already subscribed.')
  await page.waitForTimeout(250)
  expect(fake.gets()).toBe(before + 1)
  expect(fake.bodies).toEqual([{ tmdb_id: 21 }, { tmdb_id: 21 }])
})

for (const [name, post, expected] of [
  ['unknown Person', 404, 'TMDB no longer knows this Person.'],
  ['TMDB down', 502, tmdbDown],
  ['a server error', 500, failed],
  ['a network error', 'abort', failed],
] as const) {
  test(`a Person subscribe that fails shows its message: ${name}`, async ({ page }, testInfo) => {
    await fakePeople(page, { search: [tarantino], post })
    await openMovies(page, testInfo)
    await searchPeople(page, 'quentin')
    await personButton(page, 'Quentin Tarantino').click()
    await expect(page.getByRole('alert')).toHaveText(expected)
    await expect(page.getByRole('status')).toHaveText('')
  })
}

test('a stale Person search never replaces a newer one', async ({ page }, testInfo) => {
  const old = hold()
  await fakePeople(page, {
    search: async (q) => {
      if (q !== 'old') return [person(2, 'New')]
      old.hit()
      await old.released
      return [person(1, 'Old')]
    },
  })
  await openMovies(page, testInfo)

  await searchPeople(page, 'old')
  await old.heldHit
  await searchPeople(page, 'new')
  await expect(personButton(page, 'New')).toBeVisible()
  await releaseAndSettle(page, '/api/people', old.release)
  expect(await personButton(page, 'Old').count()).toBe(0)
  expect(await personButton(page, 'New').count()).toBe(1)
})

test('the Person section fits the screen and keeps keyboard order', async ({ page }, testInfo) => {
  const name = 'p'.repeat(120)
  await fakePeople(page, { search: [person(30, name, ['k'.repeat(120)])] })
  await openMovies(page, testInfo)
  await searchPeople(page, 'long')
  await expect(personButton(page, name)).toBeVisible()

  await expect(page.getByRole('search', { name: 'Find a Person' })).toBeVisible()
  await expect(page.getByRole('search', { name: 'Find a Movie' })).toBeVisible()
  expect(await overflow(page)).toBeLessThanOrEqual(0)

  const order = [
    page.getByLabel('Person name'),
    page.getByRole('button', { name: 'Search People', exact: true }),
    personButton(page, name),
  ]
  for (const target of order) {
    const box = await target.boundingBox()
    expect(box?.height).toBeGreaterThanOrEqual(24)
    expect(box?.width).toBeGreaterThanOrEqual(24)
  }

  const top = async (l: Locator) => (await l.boundingBox())?.y ?? NaN
  expect(await top(page.getByLabel('Person name'))).toBeLessThan(
    await top(page.getByRole('heading', { name: 'Subscribed Movies' })),
  )

  await page.getByRole('button', { name: 'Search', exact: true }).focus()
  for (const target of order) {
    await page.keyboard.press('Tab')
    await expect(target).toBeFocused()
  }
})
