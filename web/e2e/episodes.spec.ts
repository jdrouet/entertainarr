import { expect, test, type Page } from '@playwright/test'
import { hold, releaseAndSettle, signInAsAdmin } from './helpers.ts'

type Download =
  | { state: 'searching' }
  | { state: 'downloading'; progress: number | null }
  | { state: 'not_found' | 'failed'; searched_at: number }
  | { state: 'import_failed'; error: string }

type Body = Record<string, unknown>[]
type Answer = Body | number | 'abort' | (() => Promise<Body>)

const searchedAt = 1_700_000_000
const importError = 'could not copy into the Library: Input/output error (os error 5)'
const importFailed = { state: 'import_failed', error: importError } as const
const alert = 'Could not refresh the Episodes. Retrying.'

function episode(number: number, title: string, status: string, download: unknown = null) {
  return {
    season: 1,
    number,
    title,
    air_date: '2005-03-24',
    status,
    download,
    watched: false,
    next: false,
  }
}

function wanted(download: Download | null) {
  return [episode(1, 'Pilot', 'wanted', download)]
}

// Answers the n-th request with the n-th answer, then keeps repeating the last one.
async function fakeEpisodes(page: Page, id: number, answers: Answer[]) {
  let requests = 0
  await page.route(
    (url) => url.pathname === `/api/subscriptions/${String(id)}/episodes`,
    async (route) => {
      const answer = answers[Math.min(requests++, answers.length - 1)]
      if (answer === 'abort') return route.abort()
      if (typeof answer === 'number') return route.fulfill({ status: answer })
      if (typeof answer === 'function') return route.fulfill({ json: await answer() })
      return route.fulfill({ json: answer })
    },
  )
  return { requests: () => requests }
}

async function fakeSearch(
  page: Page,
  id: number,
  answer: number | 'abort' | (() => Promise<number>),
) {
  let posts = 0
  await page.route(
    (url) => url.pathname === `/api/subscriptions/${String(id)}/search`,
    async (route) => {
      posts++
      if (answer === 'abort') return route.abort()
      return route.fulfill({ status: typeof answer === 'number' ? answer : await answer() })
    },
  )
  return { posts: () => posts }
}

// Resolves with the final list once released, after telling the test it was asked.
function held(body: Body) {
  const h = hold()
  return {
    ...h,
    answer: async () => {
      h.hit()
      await h.released
      return body
    },
  }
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

test('an import failure shows its error on the Wanted row', async ({ page }) => {
  await open(page, 141, [
    [episode(1, 'Pilot', 'wanted', importFailed), episode(2, 'Diversity Day', 'library')],
  ])
  await expect(rows(page)).toHaveText([
    `1. Pilot · 2005-03-24 · Wanted · Import failed: ${importError}`,
    '2. Diversity Day · 2005-03-24 · In Library',
  ])
})

test('an import failure alone starts no polling', async ({ page }) => {
  const fake = await open(page, 142, [wanted(importFailed)])
  await expect(rows(page)).toHaveText(
    `1. Pilot · 2005-03-24 · Wanted · Import failed: ${importError}`,
  )
  await page.clock.runFor(6000)
  await page.waitForTimeout(200)
  expect(fake.requests()).toBe(1)
})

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
  ['a missing import error', { state: 'import_failed' }],
  ['a numeric import error', { state: 'import_failed', error: 5 }],
] as const) {
  test(`${name} in the download gives the error alert`, async ({ page }) => {
    await open(page, 127, [wanted(download as unknown as Download)])
    await expect(page.getByRole('alert')).toHaveText('Something went wrong. Try again.')
    await expect(rows(page)).toHaveCount(0)
  })
}

const searchNow = (page: Page) => page.getByRole('button', { name: 'Search now' })
const episodesPath = (id: number) => `/api/subscriptions/${String(id)}/episodes`
const status = (page: Page) => page.getByRole('status')

test('a Show with no Wanted Episode has no Search now button', async ({ page }) => {
  await open(page, 130, [[episode(1, 'Pilot', 'library'), episode(2, 'Next', 'not_aired')]])
  await expect(rows(page)).toHaveCount(2)
  await expect(searchNow(page)).toHaveCount(0)
})

test('Search now keeps focus and ignores clicks while its request is pending', async ({ page }) => {
  const post = hold()
  const get = held(wanted({ state: 'downloading', progress: 5 }))
  await open(page, 131, [wanted(null), get.answer])
  const fake = await fakeSearch(page, 131, async () => {
    post.hit()
    await post.released
    return 202
  })
  await searchNow(page).click()
  await post.heldHit
  await expect(searchNow(page)).toHaveAttribute('aria-disabled', 'true')
  await expect(searchNow(page)).toBeFocused()
  await searchNow(page).click({ force: true })
  await page.waitForTimeout(200)
  expect(fake.posts()).toBe(1)

  post.release()
  await get.heldHit
  await expect(status(page)).toHaveText('Searching for 1 Wanted Episodes…')
  await expect(searchNow(page)).toBeFocused()
  await releaseAndSettle(page, episodesPath(131), get.release)
  await expect(status(page)).toHaveText('Search finished: 1 downloading, 0 with no release found.')
  await expect(searchNow(page)).toBeFocused()
})

test('Search now is aria-disabled while an Episode is searching and sends nothing', async ({
  page,
}) => {
  await open(page, 132, [wanted({ state: 'searching' })])
  const fake = await fakeSearch(page, 132, 202)
  await expect(searchNow(page)).toHaveAttribute('aria-disabled', 'true')
  await searchNow(page).click({ force: true })
  await page.waitForTimeout(200)
  expect(fake.posts()).toBe(0)
})

test('Search now on a Show that is gone shows the missing-Show view', async ({ page }) => {
  await open(page, 133, [wanted(null)])
  await fakeSearch(page, 133, 404)
  await searchNow(page).click()
  await expect(
    page.getByRole('heading', { name: 'This Show is not in the Subscriptions.' }),
  ).toBeVisible()
})

test('Search now on a Show that is gone stops polling', async ({ page }) => {
  const fake = await open(page, 140, [wanted({ state: 'downloading', progress: 42 })])
  await fakeSearch(page, 140, 404)
  await searchNow(page).click()
  await expect(
    page.getByRole('heading', { name: 'This Show is not in the Subscriptions.' }),
  ).toBeVisible()
  await page.clock.runFor(6000)
  await page.waitForTimeout(200)
  expect(fake.requests()).toBe(1)
})

for (const [name, failure, id] of [
  ['a server error', 500, 134],
  ['a network failure', 'abort', 135],
] as const) {
  test(`${name} on Search now shows the alert and reloads the rows`, async ({ page }) => {
    await open(page, id, [wanted(null), wanted({ state: 'downloading', progress: 7 })])
    await fakeSearch(page, id, failure)
    await searchNow(page).click()
    await expect(page.getByRole('alert')).toHaveText('Could not start the search. Try again.')
    await expect(rows(page)).toHaveText('1. Pilot · 2005-03-24 · Wanted · Downloading 7%')
    await expect(searchNow(page)).not.toHaveAttribute('aria-disabled', 'true')
  })
}

test('Search now does not mark an import failure as searching', async ({ page }) => {
  const failed = episode(1, 'Pilot', 'wanted', importFailed)
  const get = held([
    failed,
    episode(2, 'Diversity Day', 'wanted', { state: 'downloading', progress: 5 }),
  ])
  await open(page, 143, [[failed, episode(2, 'Diversity Day', 'wanted')], get.answer])
  await fakeSearch(page, 143, 202)
  await searchNow(page).click()
  await get.heldHit
  await expect(status(page)).toHaveText('Searching for 1 Wanted Episodes…')
  await expect(rows(page).nth(1)).toHaveText('2. Diversity Day · 2005-03-24 · Wanted · Searching…')
  await expect(rows(page).nth(0)).toHaveText(
    `1. Pilot · 2005-03-24 · Wanted · Import failed: ${importError}`,
  )
  await releaseAndSettle(page, episodesPath(143), get.release)
  await expect(status(page)).toHaveText('Search finished: 1 downloading, 0 with no release found.')
})

function race() {
  return [
    episode(1, 'One', 'wanted'),
    episode(2, 'Two', 'wanted', { state: 'not_found', searched_at: searchedAt }),
    episode(3, 'Three', 'wanted', { state: 'downloading', progress: 50 }),
  ]
}

for (const [name, first, copy, id] of [
  [
    'a downloading and a missing Release',
    { state: 'downloading', progress: 10 },
    'Search finished: 1 downloading, 1 with no release found.',
    136,
  ],
  [
    'a failed and a missing Release',
    { state: 'failed', searched_at: searchedAt },
    'Search finished: 0 downloading, 1 with no release found, 1 failed.',
    137,
  ],
] as const) {
  test(`the final states of ${name} give the finished status`, async ({ page }) => {
    const [one, two, three] = race()
    const final = held([
      { ...one, download: first },
      { ...two, download: { state: 'not_found', searched_at: searchedAt } },
      three,
    ])
    await open(page, id, [race(), final.answer])
    await fakeSearch(page, id, 202)
    await searchNow(page).click()
    await final.heldHit
    await expect(rows(page).nth(0)).toContainText('Searching…')
    await expect(rows(page).nth(1)).toContainText('Searching…')
    await expect(rows(page).nth(2)).toContainText('Downloading 50%')
    await expect(status(page)).toHaveText('Searching for 2 Wanted Episodes…')
    await releaseAndSettle(page, episodesPath(id), final.release)
    await expect(status(page)).toHaveText(copy)
  })
}

test('an older poll that answers after the Search now re-fetch is dropped', async ({ page }) => {
  const poll = held([
    episode(1, 'Pilot', 'wanted', { state: 'downloading', progress: 10 }),
    episode(2, 'Next', 'wanted', { state: 'searching' }),
  ])
  await open(page, 138, [
    [
      episode(1, 'Pilot', 'wanted', { state: 'downloading', progress: 10 }),
      episode(2, 'Next', 'wanted'),
    ],
    poll.answer,
    [
      episode(1, 'Pilot', 'wanted', { state: 'downloading', progress: 10 }),
      episode(2, 'Next', 'wanted', { state: 'not_found', searched_at: searchedAt }),
    ],
  ])
  await fakeSearch(page, 138, 202)
  await expect(rows(page)).toHaveCount(2)
  await page.clock.runFor(5000)
  await poll.heldHit
  await searchNow(page).click()
  await expect(status(page)).toHaveText('Search finished: 0 downloading, 1 with no release found.')
  await releaseAndSettle(page, episodesPath(138), poll.release)
  // Read once: a retrying assertion would pass when a later poll fixes the rows.
  expect(await rows(page).nth(1).textContent()).toContain('No release found')
  expect(await status(page).textContent()).toBe(
    'Search finished: 0 downloading, 1 with no release found.',
  )
})

test('no poll starts a second request while the Search now re-fetch is in flight', async ({
  page,
}) => {
  const get = held([
    episode(1, 'Pilot', 'wanted', { state: 'downloading', progress: 10 }),
    episode(2, 'Next', 'wanted', { state: 'downloading', progress: 1 }),
  ])
  const fake = await open(page, 139, [
    [
      episode(1, 'Pilot', 'wanted', { state: 'downloading', progress: 10 }),
      episode(2, 'Next', 'wanted'),
    ],
    get.answer,
  ])
  await fakeSearch(page, 139, 202)
  await searchNow(page).click()
  await get.heldHit
  await page.clock.runFor(6000)
  await page.waitForTimeout(200)
  expect(fake.requests()).toBe(2)
  await releaseAndSettle(page, episodesPath(139), get.release)
  await expect(status(page)).toHaveText('Search finished: 1 downloading, 0 with no release found.')
})

test('a Left out row shows its sent download', async ({ page }) => {
  await open(page, 144, [
    [
      episode(1, 'Old', 'left_out'),
      episode(2, 'Moving', 'left_out', { state: 'downloading', progress: 42 }),
      episode(3, 'Stuck', 'left_out', importFailed),
    ],
  ])
  await expect(rows(page)).toHaveText([
    '1. Old · 2005-03-24 · Left out',
    '2. Moving · 2005-03-24 · Left out · Downloading 42%',
    `3. Stuck · 2005-03-24 · Left out · Import failed: ${importError}`,
  ])
})

test('a Left out download is polled until it is in the Library', async ({ page }) => {
  const fake = await open(page, 145, [
    [episode(1, 'Pilot', 'left_out', { state: 'downloading', progress: 42 })],
    [episode(1, 'Pilot', 'library')],
  ])
  await expect(rows(page)).toHaveText('1. Pilot · 2005-03-24 · Left out · Downloading 42%')
  await page.clock.runFor(5000)
  await expect(rows(page)).toHaveText('1. Pilot · 2005-03-24 · In Library')
  expect(fake.requests()).toBe(2)
})

test('a Show with only Left out Episodes has no Search now button', async ({ page }) => {
  await open(page, 146, [[episode(1, 'Pilot', 'left_out'), episode(2, 'Next', 'left_out')]])
  await expect(rows(page)).toHaveCount(2)
  await expect(searchNow(page)).toHaveCount(0)
})
