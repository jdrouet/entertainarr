import { expect, test, type Page } from '@playwright/test'
import { signInAsAdmin } from './helpers.ts'

type Download =
  | { state: 'searching' }
  | { state: 'downloading'; progress: number | null }
  | { state: 'not_found' | 'failed'; searched_at: number }

type Body = Record<string, unknown>[]
type Answer = Body | number | 'abort'

const searchedAt = 1_700_000_000
const alert = 'Could not refresh the Episodes. Retrying.'

function episode(number: number, title: string, status: string, download: unknown = null) {
  return { season: 1, number, title, air_date: '2005-03-24', status, download }
}

function wanted(download: Download | null) {
  return [episode(1, 'Pilot', 'wanted', download)]
}

// Answers the n-th request with the n-th answer, then keeps repeating the last one.
async function fakeEpisodes(page: Page, id: number, answers: Answer[]) {
  let requests = 0
  await page.route(
    (url) => url.pathname === `/api/subscriptions/${String(id)}/episodes`,
    (route) => {
      const answer = answers[Math.min(requests++, answers.length - 1)]
      if (answer === 'abort') return route.abort()
      if (typeof answer === 'number') return route.fulfill({ status: answer })
      return route.fulfill({ json: answer })
    },
  )
  return { requests: () => requests }
}

async function open(page: Page, id: number, answers: Answer[]) {
  const fake = await fakeEpisodes(page, id, answers)
  await page.clock.install()
  await signInAsAdmin(page)
  await page.goto(`/shows/${String(id)}`)
  return fake
}

const rows = (page: Page) => page.getByRole('listitem')

test('each download state shows its text on the Wanted Episode row', async ({ page }) => {
  await open(page, 120, [
    [
      episode(1, 'Idle', 'wanted'),
      episode(2, 'Looking', 'wanted', { state: 'searching' }),
      episode(3, 'Moving', 'wanted', { state: 'downloading', progress: 42 }),
      episode(4, 'Queued', 'wanted', { state: 'downloading', progress: null }),
      episode(5, 'Missing', 'wanted', { state: 'not_found', searched_at: searchedAt }),
      episode(6, 'Broken', 'wanted', { state: 'failed', searched_at: searchedAt }),
    ],
  ])
  const when = await page.evaluate(
    (s) =>
      new Date(s * 1000).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' }),
    searchedAt,
  )
  const row = (n: number, title: string, rest: string) =>
    `${String(n)}. ${title} · 2005-03-24 · Wanted${rest}`
  await expect(rows(page)).toHaveText([
    row(1, 'Idle', ''),
    row(2, 'Looking', ' · Searching…'),
    row(3, 'Moving', ' · Downloading 42%'),
    row(4, 'Queued', ' · Downloading'),
    row(5, 'Missing', ` · No release found · last search ${when}`),
    row(6, 'Broken', ` · Search failed · last search ${when}`),
  ])
  await expect(rows(page).nth(4).locator('time')).toHaveAttribute(
    'datetime',
    new Date(searchedAt * 1000).toISOString(),
  )
})

test('a poll moves Searching to Downloading without a reload', async ({ page }) => {
  const fake = await open(page, 121, [
    wanted({ state: 'searching' }),
    wanted({ state: 'downloading', progress: 42 }),
  ])
  await expect(rows(page)).toHaveText('1. Pilot · 2005-03-24 · Wanted · Searching…')
  await page.evaluate('window.kept = true')
  await page.clock.runFor(5000)
  await expect(rows(page)).toHaveText('1. Pilot · 2005-03-24 · Wanted · Downloading 42%')
  expect(await page.evaluate('window.kept === true')).toBe(true)
  expect(fake.requests()).toBe(2)
})

test('no Episode request is sent when no Wanted Episode is active', async ({ page }) => {
  const fake = await open(page, 122, [wanted(null)])
  await expect(rows(page)).toHaveText('1. Pilot · 2005-03-24 · Wanted')
  await page.clock.runFor(6000)
  await page.waitForTimeout(200)
  expect(fake.requests()).toBe(1)
})

test('polling stops once a poll finds nothing active', async ({ page }) => {
  const fake = await open(page, 123, [
    wanted({ state: 'searching' }),
    wanted({ state: 'not_found', searched_at: searchedAt }),
  ])
  await expect(rows(page)).toContainText('Searching…')
  await page.clock.runFor(5000)
  await expect(rows(page)).toContainText('No release found')
  await page.clock.runFor(6000)
  await page.waitForTimeout(200)
  expect(fake.requests()).toBe(2)
})

for (const [name, failure, id] of [
  ['a server error', 500, 124],
  ['a network failure', 'abort', 125],
  ['a 404', 404, 128],
] as const) {
  test(`${name} on a refresh keeps the rows, shows the alert and the next poll clears it`, async ({
    page,
  }) => {
    const fake = await open(page, id, [
      wanted({ state: 'searching' }),
      failure,
      wanted({ state: 'downloading', progress: 42 }),
    ])
    await expect(rows(page)).toContainText('Searching…')
    await page.clock.runFor(5000)
    await expect(page.getByRole('alert')).toHaveText(alert)
    await expect(rows(page)).toHaveText('1. Pilot · 2005-03-24 · Wanted · Searching…')
    await page.clock.runFor(5000)
    await expect(rows(page)).toContainText('Downloading 42%')
    await expect(page.getByRole('alert')).toHaveCount(0)
    expect(fake.requests()).toBe(3)
  })
}

test('a non-Wanted row ignores its download', async ({ page }) => {
  const fake = await open(page, 126, [
    [episode(1, 'Pilot', 'library', { state: 'downloading', progress: 42 })],
  ])
  await expect(rows(page)).toHaveText('1. Pilot · 2005-03-24 · In Library')
  await page.clock.runFor(6000)
  await page.waitForTimeout(200)
  expect(fake.requests()).toBe(1)
})

for (const [name, download] of [
  ['an unknown state', { state: 'paused' }],
  ['a text progress', { state: 'downloading', progress: '42' }],
  ['a progress above 100', { state: 'downloading', progress: 101 }],
  ['a fractional progress', { state: 'downloading', progress: 4.5 }],
  ['a missing progress', { state: 'downloading' }],
  ['a text search time', { state: 'failed', searched_at: 'yesterday' }],
  ['a missing search time', { state: 'not_found' }],
] as const) {
  test(`${name} in the download gives the error alert`, async ({ page }) => {
    await open(page, 127, [wanted(download as unknown as Download)])
    await expect(page.getByRole('alert')).toHaveText('Something went wrong. Try again.')
    await expect(rows(page)).toHaveCount(0)
  })
}
