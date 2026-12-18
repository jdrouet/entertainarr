import { expect, test, type Page, type Route } from '@playwright/test'
import { hold, releaseAndSettle, signInAsAdmin, signInAsNewUser } from './helpers.ts'

type Answer = readonly unknown[] | number | 'abort'

const unexpected: string[] = []

test.beforeEach(() => {
  unexpected.length = 0
})

test.afterEach(() => {
  expect(unexpected).toEqual([])
})

const failed = 'Something went wrong. Try again.'
const mbDown = 'MusicBrainz is not responding. Try again later.'
const empty = 'No Artists yet. Find an Artist above to subscribe.'

function artist(
  n: number,
  name: string,
  kind: string | null = null,
  country: string | null = null,
  disambiguation: string | null = null,
) {
  const mbid = `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`
  return { mbid, name, kind, country, disambiguation }
}

function answer(route: Route, a: Answer) {
  if (a === 'abort') return route.abort()
  if (typeof a === 'number') return route.fulfill({ status: a })
  return route.fulfill({ json: a })
}

async function fakeArtists(
  page: Page,
  search: Answer | ((query: string) => Answer | Promise<Answer>) = [],
  o: {
    post?: (mbid: string) => Answer | Promise<Answer>
    list?: (n: number) => Answer | Promise<Answer>
  } = {},
) {
  const queries: string[] = []
  const bodies: { mbid: string }[] = []
  let lists = 0
  await page.route(
    (url) => url.pathname === '/api/artists',
    async (route) => {
      const query = new URL(route.request().url()).searchParams.get('query') ?? ''
      queries.push(query)
      return answer(route, typeof search === 'function' ? await search(query) : search)
    },
  )
  await page.route(
    (url) => url.pathname.startsWith('/api/artist-subscriptions'),
    async (route) => {
      const request = route.request()
      const exact = new URL(request.url()).pathname === '/api/artist-subscriptions'
      if (exact && request.method() === 'GET') {
        const n = lists++
        return answer(route, (await o.list?.(n)) ?? [])
      }
      if (exact && request.method() === 'POST') {
        const { mbid } = request.postDataJSON() as { mbid: string }
        bodies.push({ mbid })
        return answer(route, (await o.post?.(mbid)) ?? 201)
      }
      unexpected.push(`${request.method()} ${request.url()}`)
      return route.abort()
    },
  )
  return { queries, bodies, lists: () => lists }
}

const results = (page: Page) => page.getByRole('listitem').filter({ has: page.getByRole('button') })
const row = (l: string) => new RegExp(`^\\s*${l}\\s*Subscribe\\s*$`)
const subscribeButton = (page: Page, l: string) =>
  page.getByRole('button', { name: `Subscribe to ${l}`, exact: true })
const subscribed = (page: Page) =>
  page.getByRole('list', { name: 'Subscribed Artists', exact: true })
const blur = (page: Page) => page.evaluate('document.activeElement?.blur()')

async function openArtists(page: Page, testInfo: Parameters<typeof signInAsNewUser>[1]) {
  await signInAsNewUser(page, testInfo)
  await page.getByRole('link', { name: 'Artists', exact: true }).click()
  await expect(page.getByRole('heading', { name: 'Artists', exact: true })).toBeVisible()
}

async function search(page: Page, query: string) {
  await page.getByLabel('Artist name').fill(query)
  await page.getByRole('button', { name: 'Search', exact: true }).click()
}

function overflow(page: Page) {
  return page.evaluate<number>(
    'document.documentElement.scrollWidth - document.documentElement.clientWidth',
  )
}

test('every User sees Artists on home right after Movies', async ({ page }, testInfo) => {
  const links = page.getByRole('link')
  await signInAsAdmin(page)
  await expect(links).toHaveText(['Shows', 'Movies', 'Artists', 'Manage Users'])
  await page.context().clearCookies()
  await signInAsNewUser(page, testInfo)
  await expect(links).toHaveText(['Shows', 'Movies', 'Artists'])
})

test('search results read name, kind, country and comment in API order', async ({
  page,
}, testInfo) => {
  const fake = await fakeArtists(page, [
    artist(1, 'Radiohead', 'Group', 'gb', 'UK rock band'),
    artist(2, 'Nirvana', 'Group', null, 'Japanese rock band'),
    artist(3, 'Nirvana', 'Group', 'us', '90s US grunge band'),
    artist(4, 'Various Artists', 'Group', 'xw', null),
    artist(5, 'Euro Act', 'Group', 'XE', ''),
    artist(6, 'Kosovo Band', 'Group', 'xk', null),
    artist(7, 'Alpha Solo'),
    artist(8, 'Blank Kind', '', 'us', null),
  ])
  await openArtists(page, testInfo)
  await search(page, 'a&b')

  await expect(results(page)).toHaveText(
    [
      'Radiohead · Group · GB · UK rock band',
      'Nirvana · Group · Japanese rock band',
      'Nirvana · Group · US · 90s US grunge band',
      'Various Artists · Group',
      'Euro Act · Group',
      'Kosovo Band · Group · XK',
      'Alpha Solo',
      'Blank Kind · US',
    ].map(row),
  )
  expect(fake.queries).toEqual(['a&b'])
})

test('a search runs only on submit and once while pending', async ({ page }, testInfo) => {
  const two = hold()
  const fake = await fakeArtists(page, async (query) => {
    if (query === 'one') return [artist(1, 'One Result')]
    two.hit()
    await two.released
    return [artist(2, 'Two Result')]
  })
  await openArtists(page, testInfo)
  const input = page.getByLabel('Artist name')
  const submit = page.getByRole('button', { name: 'Search', exact: true })
  const items = results(page)

  await input.pressSequentially('one')
  await page.waitForTimeout(300)
  expect(fake.queries).toEqual([])
  await input.press('Enter')
  await expect(items).toHaveText([row('One Result')])

  await input.fill('two')
  await submit.click()
  await two.heldHit
  await expect(submit).toBeFocused()
  await expect(page.getByText('Searching MusicBrainz… This can take a few seconds.')).toBeVisible()
  await expect(items).toHaveCount(0)
  await expect(submit).toHaveAttribute('aria-disabled', 'true')
  await expect(input).toBeEditable()

  const before = fake.queries.length
  await submit.press('Enter')
  await input.press('Enter')
  await page.waitForTimeout(250)
  expect(fake.queries.length).toBe(before)
  expect(page.url()).not.toContain('?')

  two.release()
  await expect(items).toHaveText([row('Two Result')])
  await expect(submit).not.toHaveAttribute('aria-disabled')
})

for (const [name, answerWith, expected] of [
  ['a blank search', 400, 'Enter an artist name.'],
  ['MusicBrainz down', 502, mbDown],
  ['a server error', 500, failed],
  ['a network error', 'abort', failed],
  ['a malformed item', [{ ...artist(1, 'x'), country: 1 }], failed],
] as const) {
  test(`a search that fails shows its message: ${name}`, async ({ page }, testInfo) => {
    await fakeArtists(page, (query) => (query === 'zz' ? answerWith : [artist(1, 'Fine')]))
    await openArtists(page, testInfo)
    await search(page, 'zz')
    await expect(page.getByRole('alert')).toHaveText(expected)
    await search(page, 'ok')
    await expect(page.getByRole('alert')).toHaveCount(0)
    await expect(results(page)).toHaveText([row('Fine')])
  })
}

test('a search with no match says so', async ({ page }, testInfo) => {
  await fakeArtists(page)
  await openArtists(page, testInfo)
  await search(page, 'zz')
  await expect(page.getByText('No Artists match "zz".')).toBeVisible()
})

const ra = artist(1, 'Radiohead', 'Group', 'gb', 'UK rock band')
const raLine = 'Radiohead · Group · GB · UK rock band'
const pr = artist(2, 'Prince', 'Person', 'us')

test('each Subscribe is named by its line and subscribes its own Artist', async ({
  page,
}, testInfo) => {
  const jp = 'Nirvana · Group · Japanese rock band'
  const us = 'Nirvana · Group · US · 90s US grunge band'
  const fake = await fakeArtists(page, [
    artist(1, 'Nirvana', 'Group', null, 'Japanese rock band'),
    artist(2, 'Nirvana', 'Group', 'us', '90s US grunge band'),
    artist(3, 'Twin', 'Group'),
    artist(4, 'Twin', 'Group'),
  ])
  await openArtists(page, testInfo)
  await search(page, 'n')
  const twin = subscribeButton(page, 'Twin · Group')
  await expect(subscribeButton(page, jp)).toHaveCount(1)
  await expect(subscribeButton(page, us)).toHaveCount(1)
  await expect(twin).toHaveCount(2)

  const status = page.getByRole('status')
  await subscribeButton(page, us).click()
  await expect(status).toHaveText('Subscribed to Nirvana.')
  await twin.nth(1).click()
  await expect(status).toHaveText('Subscribed to Twin.')
  await twin.nth(0).click()
  await expect.poll(() => fake.bodies.length).toBe(3)
  await expect(twin.nth(0)).toBeEnabled()
  const id = (n: number) => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`
  expect(fake.bodies).toEqual([{ mbid: id(2) }, { mbid: id(4) }, { mbid: id(3) }])
})

test('a User subscribes to an Artist and the list reloads', async ({ page }, testInfo) => {
  const pending = hold()
  const stored = artist(9, 'Stored', 'Group')
  let posts = 0
  const fake = await fakeArtists(page, [ra, pr], {
    list: () => (posts < 2 ? [] : posts === 2 ? [ra] : [stored]),
    post: async () => {
      posts++
      if (posts === 1) return 404
      if (posts === 3) return 200
      pending.hit()
      await pending.released
      return 201
    },
  })
  await openArtists(page, testInfo)
  await expect(page.getByText(empty)).toBeVisible()
  await search(page, 'r')
  const status = page.getByRole('status')
  const alert = page.getByRole('alert')
  const links = subscribed(page).getByRole('link')
  const radiohead = subscribeButton(page, raLine)

  await radiohead.click()
  await expect(alert).toHaveText('MusicBrainz no longer knows this Artist.')
  await radiohead.click()
  await pending.heldHit
  await expect(status).toHaveText('Subscribing to Radiohead…')
  await expect(alert).toHaveCount(0)
  await expect(radiohead).toBeDisabled()
  await expect(subscribeButton(page, 'Prince · Person · US')).toBeDisabled()
  const before = fake.lists()
  await blur(page)
  await expect(radiohead).not.toBeFocused()

  pending.release()
  await expect(status).toHaveText('Subscribed to Radiohead.')
  await expect(links).toHaveText([raLine])
  await expect(radiohead).toBeFocused()
  await expect.poll(() => fake.lists()).toBe(before + 1)

  await radiohead.click()
  await expect(status).toHaveText('Radiohead is already subscribed.')
  await expect(links).toHaveText(['Stored · Group'])
  await expect(links).toHaveAttribute('href', `/artists/${stored.mbid}`)
  await expect.poll(() => fake.lists()).toBe(before + 2)
})

for (const [name, answerWith, expected] of [
  ['an unknown Artist', 404, 'MusicBrainz no longer knows this Artist.'],
  ['MusicBrainz down', 502, mbDown],
  ['a server error', 500, failed],
  ['a network error', 'abort', failed],
] as const) {
  test(`a Subscribe that fails shows its message: ${name}`, async ({ page }, testInfo) => {
    const pending = hold()
    const fake = await fakeArtists(page, [ra], {
      post: async () => {
        pending.hit()
        await pending.released
        return answerWith
      },
    })
    await openArtists(page, testInfo)
    await expect(page.getByText(empty)).toBeVisible()
    await search(page, 'r')
    const button = subscribeButton(page, raLine)
    await button.click()
    await pending.heldHit
    const before = fake.lists()
    await blur(page)
    await expect(button).not.toBeFocused()

    pending.release()
    await expect(page.getByRole('alert')).toHaveText(expected)
    await expect(page.getByRole('status')).toHaveText('')
    await expect(button).toBeFocused()
    await page.waitForTimeout(250)
    expect(fake.lists()).toBe(before)
  })
}

for (const [name, answerWith, expected] of [
  ['empty', [], null],
  ['a server error', 500, failed],
  ['a malformed item', [{ ...ra, kind: 1 }], failed],
  ['a network error', 'abort', failed],
] as const) {
  test(`the Subscribed Artists list shows its state: ${name}`, async ({ page }, testInfo) => {
    await fakeArtists(page, [], { list: () => answerWith })
    await openArtists(page, testInfo)
    if (expected === null) {
      await expect(page.getByText(empty)).toBeVisible()
      await expect(page.getByRole('alert')).toHaveCount(0)
    } else {
      await expect(page.getByRole('alert')).toHaveText(expected)
      await expect(page.getByText(empty)).toHaveCount(0)
    }
    await expect(page.getByText('Loading Artists…')).toHaveCount(0)
  })
}

test('the Subscribed Artists list shows Loading, then links in API order', async ({
  page,
}, testInfo) => {
  const pending = hold()
  const zed = artist(5, 'Zed')
  await fakeArtists(page, [], {
    list: async (n) => {
      if (n === 0) await pending.released
      return [zed, ra]
    },
  })
  await openArtists(page, testInfo)
  await expect(page.getByText('Loading Artists…')).toBeVisible()

  pending.release()
  const links = subscribed(page).getByRole('link')
  await expect(links).toHaveText(['Zed', raLine])
  await expect(links.nth(0)).toHaveAttribute('href', `/artists/${zed.mbid}`)
  await expect(links.nth(1)).toHaveAttribute('href', `/artists/${ra.mbid}`)
  await expect(page.getByText('Loading Artists…')).toHaveCount(0)
})

test('a stale Subscribed Artists list never replaces a newer one', async ({ page }, testInfo) => {
  const old = hold()
  await fakeArtists(page, [ra], {
    list: async (n) => {
      if (n > 0) return [artist(7, 'New')]
      old.hit()
      await old.released
      return [artist(8, 'Old')]
    },
  })
  await openArtists(page, testInfo)
  await old.heldHit
  await search(page, 'r')
  await subscribeButton(page, raLine).click()
  const links = subscribed(page).getByRole('link')
  await expect(links.filter({ hasText: 'New' })).toBeVisible()

  await releaseAndSettle(page, '/api/artist-subscriptions', old.release)
  await expect(links.filter({ hasText: 'Old' })).toHaveCount(0)
  await expect(links.filter({ hasText: 'New' })).toHaveCount(1)
})

test('the Artists page fits the screen and keeps keyboard order', async ({ page }, testInfo) => {
  const line = `${'p'.repeat(120)} · Group · ${'d'.repeat(120)}`
  await fakeArtists(page, [artist(1, 'p'.repeat(120), 'Group', null, 'd'.repeat(120))], {
    list: () => [artist(2, 'q'.repeat(120), 'Group', null, 'e'.repeat(120))],
  })
  await openArtists(page, testInfo)
  await search(page, 'long')
  const link = subscribed(page).getByRole('link')
  await expect(results(page)).toHaveCount(1)
  await expect(link).toHaveCount(1)
  expect(await overflow(page)).toBeLessThanOrEqual(0)

  const input = page.getByLabel('Artist name')
  const submit = page.getByRole('button', { name: 'Search', exact: true })
  const subscribe = subscribeButton(page, line)
  for (const target of [input, submit, subscribe]) {
    expect((await target.boundingBox())?.height).toBeGreaterThanOrEqual(24)
  }
  await page.getByRole('link', { name: 'Back to home' }).focus()
  for (const target of [input, submit, subscribe, link]) {
    await page.keyboard.press('Tab')
    await expect(target).toBeFocused()
  }
})

const stubLine = 'Stub Artist · Group · GB · e2e band'

test('a User searches the stub and sees its Artist', async ({ page }, testInfo) => {
  await openArtists(page, testInfo)
  await search(page, 'stub')
  await expect(subscribeButton(page, stubLine)).toBeVisible({ timeout: 15_000 })
  await expect(results(page)).toHaveText([row(stubLine)])
})

test('a User subscribes to the stub Artist once', async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== 'desktop', 'Artist Subscriptions are household-wide')
  await openArtists(page, testInfo)
  await search(page, 'stub')
  const button = subscribeButton(page, stubLine)
  const status = page.getByRole('status')
  const links = subscribed(page).getByRole('link')
  await button.click()
  await expect(status).toHaveText('Subscribed to Stub Artist.', { timeout: 15_000 })
  await expect(links).toHaveText([stubLine])
  await expect(links).toHaveAttribute('href', '/artists/5e2e0000-0000-4000-8000-000000000001')
  await expect(button).toBeFocused()

  await button.click()
  await expect(status).toHaveText('Stub Artist is already subscribed.', { timeout: 15_000 })
  await expect(links).toHaveCount(1)
})
