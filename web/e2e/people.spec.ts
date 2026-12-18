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
    subscribed?: (gets: number) => Answer | Promise<Answer>
    remove?: (id: number) => Answer | Promise<Answer>
  } = {},
) {
  const queries: string[] = []
  const bodies: unknown[] = []
  const deletes: { id: number; contentType: string | undefined }[] = []
  let gets = 0
  let peopleGets = 0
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
      if (route.request().method() === 'GET') {
        const n = peopleGets++
        return answer(route, (await o.subscribed?.(n)) ?? [])
      }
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
    (url) => /^\/api\/person-subscriptions\/\d+$/.test(url.pathname),
    async (route) => {
      if (route.request().method() !== 'DELETE') {
        unexpected.push(`${route.request().method()} ${route.request().url()}`)
        return route.abort()
      }
      const id = Number(new URL(route.request().url()).pathname.split('/').pop())
      deletes.push({ id, contentType: route.request().headers()['content-type'] })
      return answer(route, (await o.remove?.(id)) ?? 204)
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
  return { queries, bodies, deletes, gets: () => gets, peopleGets: () => peopleGets }
}

function removeButton(page: Page, name: string) {
  return page.getByRole('button', { name: `Remove ${name}`, exact: true })
}

function peopleList(page: Page) {
  return page.getByRole('list', { name: 'Subscribed People' })
}

const subscribedPerson = (id: number, name: string) => ({ tmdb_id: id, name })

function movieRow(id: number, title: string) {
  return {
    tmdb_id: id,
    title,
    year: 2021,
    poster_url: null,
    released: true,
    in_library: false,
    watched: false,
    download: null,
  }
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
              watched: false,
              download: null,
            },
          ]
        : [],
    subscribed: () => (posts > 0 ? [subscribedPerson(21, 'Quentin Tarantino')] : []),
  })
  await openMovies(page, testInfo)
  await expect(page.getByText('No Movies yet. Find a Movie above to subscribe.')).toBeVisible()
  await expect(page.getByText('No People subscribed.')).toBeVisible()
  await searchPeople(page, 'quentin')
  const button = personButton(page, 'Quentin Tarantino')
  const status = page.getByRole('status')

  await button.click()
  await post.heldHit
  await expect(status).toHaveText('Subscribing to Quentin Tarantino…')
  await expect(button).toBeDisabled()
  const before = fake.gets()
  const peopleBefore = fake.peopleGets()
  await page.evaluate('document.activeElement?.blur()')
  await expect(button).not.toBeFocused()
  post.release()
  await expect(status).toHaveText('Subscribed to Quentin Tarantino. Their Movies are listed below.')
  await expect(
    page.getByRole('list', { name: 'Subscribed Movies' }).getByRole('listitem'),
  ).toContainText('Stub Credit (2021)')
  await expect(peopleList(page).getByRole('listitem')).toContainText('Quentin Tarantino')
  await expect(button).toBeFocused()
  expect(fake.gets()).toBe(before + 1)
  expect(fake.peopleGets()).toBe(peopleBefore + 1)
  expect(fake.bodies).toEqual([{ tmdb_id: 21 }])

  await button.click()
  await expect(status).toHaveText('Quentin Tarantino is already subscribed.')
  await page.waitForTimeout(250)
  expect(fake.gets()).toBe(before + 1)
  expect(fake.peopleGets()).toBe(peopleBefore + 2)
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

const ann = subscribedPerson(1, 'Ann')
const bob = subscribedPerson(2, 'Bob')

test('a User removes a Person and both lists reload', async ({ page }, testInfo) => {
  const del = hold()
  let removed = false
  const fake = await fakePeople(page, {
    list: () =>
      removed ? [movieRow(51, 'Direct')] : [movieRow(50, 'Person Only'), movieRow(51, 'Direct')],
    subscribed: () => (removed ? [bob] : [ann, bob]),
    remove: async () => {
      del.hit()
      await del.released
      removed = true
      return 204
    },
  })
  await openMovies(page, testInfo)
  const movies = page.getByRole('list', { name: 'Subscribed Movies' })
  await expect(movies).toContainText('Person Only (2021)')
  await expect(removeButton(page, 'Ann')).toBeVisible()
  const heading = page.getByRole('heading', { name: 'Subscribed People' })

  await removeButton(page, 'Ann').click()
  await del.heldHit
  const peopleBefore = fake.peopleGets()
  const moviesBefore = fake.gets()
  await page.evaluate('document.activeElement?.blur()')
  await expect(heading).not.toBeFocused()
  del.release()

  await expect(removeButton(page, 'Ann')).toHaveCount(0)
  await expect(removeButton(page, 'Bob')).toBeVisible()
  await expect(movies).toContainText('Direct (2021)')
  await expect(movies).not.toContainText('Person Only')
  await expect(page.getByRole('status')).toHaveText('Removed Ann.')
  await expect(heading).toBeFocused()
  expect(fake.deletes).toEqual([{ id: 1, contentType: 'application/json' }])
  expect(fake.peopleGets()).toBe(peopleBefore + 1)
  await expect.poll(() => fake.gets()).toBe(moviesBefore + 1)
})

test('removing a Person already gone reloads the lists', async ({ page }, testInfo) => {
  const fake = await fakePeople(page, {
    subscribed: (gets) => (gets === 0 ? [ann] : []),
    remove: () => 404,
  })
  await openMovies(page, testInfo)
  const heading = page.getByRole('heading', { name: 'Subscribed People' })
  await expect(removeButton(page, 'Ann')).toBeVisible()
  const moviesBefore = fake.gets()
  await page.evaluate('document.activeElement?.blur()')
  await expect(heading).not.toBeFocused()
  await removeButton(page, 'Ann').click()
  await expect(page.getByText('No People subscribed.')).toBeVisible()
  await expect(page.getByRole('alert')).toHaveCount(0)
  await expect(page.getByRole('status')).toHaveText('Removed Ann.')
  await expect(heading).toBeFocused()
  await expect.poll(() => fake.gets()).toBe(moviesBefore + 1)
})

for (const [name, remove] of [
  ['a server error', 500],
  ['a network error', 'abort'],
] as const) {
  test(`a Person removal that fails says so: ${name}`, async ({ page }, testInfo) => {
    const fake = await fakePeople(page, { subscribed: () => [ann], remove: () => remove })
    await openMovies(page, testInfo)
    await expect(removeButton(page, 'Ann')).toBeVisible()
    const peopleBefore = fake.peopleGets()
    const moviesBefore = fake.gets()
    await removeButton(page, 'Ann').click()
    await expect(page.getByRole('alert')).toHaveText(failed)
    await page.waitForTimeout(250)
    expect(fake.peopleGets()).toBe(peopleBefore)
    expect(fake.gets()).toBe(moviesBefore)
    await expect(removeButton(page, 'Ann')).toBeVisible()
    await expect(page.getByRole('status')).toHaveText('')
  })
}

for (const [name, subscribed] of [
  ['empty', []],
  ['a server error', 500],
  ['a malformed item', [{ tmdb_id: '1', name: 'x' }]],
  ['a network error', 'abort'],
] as const) {
  test(`the Subscribed People list shows its state: ${name}`, async ({ page }, testInfo) => {
    await fakePeople(page, { subscribed: () => subscribed })
    await openMovies(page, testInfo)
    if (name === 'empty') {
      await expect(page.getByText('No People subscribed.')).toBeVisible()
      await expect(page.getByRole('alert')).toHaveCount(0)
    } else {
      await expect(page.getByRole('alert')).toHaveText(failed)
      await expect(page.getByText('Loading People…')).toHaveCount(0)
    }
  })
}

test('a stale Subscribed People list never replaces a newer one', async ({ page }, testInfo) => {
  const old = hold()
  await fakePeople(page, {
    search: [tarantino],
    subscribed: async (gets) => {
      if (gets > 0) return [bob]
      old.hit()
      await old.released
      return [subscribedPerson(9, 'Old')]
    },
  })
  await openMovies(page, testInfo)
  await old.heldHit
  await searchPeople(page, 'quentin')
  await personButton(page, 'Quentin Tarantino').click()
  await expect(removeButton(page, 'Bob')).toBeVisible()
  await releaseAndSettle(page, '/api/person-subscriptions', old.release)
  expect(await removeButton(page, 'Old').count()).toBe(0)
  expect(await removeButton(page, 'Bob').count()).toBe(1)
})

test('the Subscribed People section fits the screen and sits after Find a Person', async ({
  page,
}, testInfo) => {
  const name = 'p'.repeat(120)
  await fakePeople(page, { subscribed: () => [subscribedPerson(30, name)] })
  await openMovies(page, testInfo)
  await expect(removeButton(page, name)).toBeVisible()
  expect(await overflow(page)).toBeLessThanOrEqual(0)

  const box = await removeButton(page, name).boundingBox()
  expect(box?.height).toBeGreaterThanOrEqual(24)
  expect(box?.width).toBeGreaterThanOrEqual(24)

  const search = await page.getByRole('search', { name: 'Find a Person' }).boundingBox()
  const heading = await page.getByRole('heading', { name: 'Subscribed People' }).boundingBox()
  const movies = await page.getByRole('heading', { name: 'Subscribed Movies' }).boundingBox()
  expect(heading?.y).toBeGreaterThan((search?.y ?? NaN) + (search?.height ?? NaN))
  expect(heading?.y).toBeLessThan(movies?.y ?? NaN)
})
