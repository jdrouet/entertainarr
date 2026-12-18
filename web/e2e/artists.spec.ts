import { expect, test, type Page, type Route } from '@playwright/test'
import { hold, signInAsAdmin, signInAsNewUser } from './helpers.ts'

type Answer = readonly unknown[] | number | 'abort'

const unexpected: string[] = []

test.beforeEach(() => {
  unexpected.length = 0
})

test.afterEach(() => {
  expect(unexpected).toEqual([])
})

const failed = 'Something went wrong. Try again.'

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
) {
  const queries: string[] = []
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
    (route) => {
      unexpected.push(`${route.request().method()} ${route.request().url()}`)
      return route.abort()
    },
  )
  return { queries }
}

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

  await expect(page.getByRole('listitem')).toHaveText([
    'Radiohead · Group · GB · UK rock band',
    'Nirvana · Group · Japanese rock band',
    'Nirvana · Group · US · 90s US grunge band',
    'Various Artists · Group',
    'Euro Act · Group',
    'Kosovo Band · Group · XK',
    'Alpha Solo',
    'Blank Kind · US',
  ])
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
  const items = page.getByRole('listitem')

  await input.pressSequentially('one')
  await page.waitForTimeout(300)
  expect(fake.queries).toEqual([])
  await input.press('Enter')
  await expect(items).toHaveText(['One Result'])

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
  await expect(items).toHaveText(['Two Result'])
  await expect(submit).not.toHaveAttribute('aria-disabled')
})

for (const [name, answerWith, expected] of [
  ['a blank search', 400, 'Enter an artist name.'],
  ['MusicBrainz down', 502, 'MusicBrainz is not responding. Try again later.'],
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
    await expect(page.getByRole('listitem')).toHaveText(['Fine'])
  })
}

test('a search with no match says so', async ({ page }, testInfo) => {
  await fakeArtists(page)
  await openArtists(page, testInfo)
  await search(page, 'zz')
  await expect(page.getByText('No Artists match "zz".')).toBeVisible()
})

test('the Artists page fits the screen and keeps keyboard order', async ({ page }, testInfo) => {
  await fakeArtists(page, [artist(1, 'p'.repeat(120), 'Group', null, 'd'.repeat(120))])
  await openArtists(page, testInfo)
  await search(page, 'long')
  await expect(page.getByRole('listitem')).toHaveCount(1)
  expect(await overflow(page)).toBeLessThanOrEqual(0)

  const input = page.getByLabel('Artist name')
  const submit = page.getByRole('button', { name: 'Search', exact: true })
  for (const target of [input, submit]) {
    expect((await target.boundingBox())?.height).toBeGreaterThanOrEqual(24)
  }
  await page.getByRole('link', { name: 'Back to home' }).focus()
  for (const target of [input, submit]) {
    await page.keyboard.press('Tab')
    await expect(target).toBeFocused()
  }
})

test('a User searches the stub and sees its Artist', async ({ page }, testInfo) => {
  await openArtists(page, testInfo)
  await search(page, 'stub')
  await expect(page.getByRole('listitem')).toHaveText(['Stub Artist · Group · GB · e2e band'])
})
