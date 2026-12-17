import { expect, test, type Page } from '@playwright/test'
import { hold, releaseAndSettle, signInAsAdmin, signInAsNewUser } from './helpers.ts'

type Body = Record<string, unknown>[]
type Answer = Body | (() => Promise<Body>)
type Write = number | 'abort' | (() => Promise<number>)

const episodesPath = (id: number) => `/api/subscriptions/${String(id)}/episodes`
const watchedPath = (id: number, season: number, number: number) =>
  `${episodesPath(id)}/${String(season)}/${String(number)}/watched`

function episode(number: number, title: string, status: string, watched = false, next = false) {
  const download = status === 'wanted' ? { state: 'downloading', progress: 10 } : null
  return { season: 1, number, title, air_date: '2005-03-24', status, download, watched, next }
}

const pilot = (watched: boolean) => [episode(1, 'Pilot', 'library', watched)]

// Answers the n-th list request with the n-th answer, then keeps repeating the last one.
async function fakeEpisodes(page: Page, id: number, answers: Answer[]) {
  let requests = 0
  await page.route(
    (url) => url.pathname === episodesPath(id),
    async (route) => {
      const answer = answers[Math.min(requests++, answers.length - 1)]
      return route.fulfill({ json: typeof answer === 'function' ? await answer() : answer })
    },
  )
  return { requests: () => requests }
}

async function fakeWrites(page: Page, id: number, answer: Write) {
  const calls: string[] = []
  await page.route(
    (url) => url.pathname.startsWith(`${episodesPath(id)}/`) && url.pathname.endsWith('/watched'),
    async (route) => {
      calls.push(`${route.request().method()} ${new URL(route.request().url()).pathname}`)
      if (answer === 'abort') return route.abort()
      return route.fulfill({ status: typeof answer === 'number' ? answer : await answer() })
    },
  )
  return calls
}

// Resolves with the body once released, after telling the test it was asked.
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

function heldWrite() {
  const h = hold()
  return {
    ...h,
    answer: async () => {
      h.hit()
      await h.released
      return 204
    },
  }
}

async function open(
  page: Page,
  testInfo: Parameters<typeof signInAsNewUser>[1],
  id: number,
  a: Answer[],
) {
  const fake = await fakeEpisodes(page, id, a)
  await page.clock.install()
  await signInAsNewUser(page, testInfo)
  await page.goto(`/shows/${String(id)}`)
  return fake
}

const checkbox = (page: Page) => page.getByRole('checkbox', { name: 'Watched Season 1 Episode 1' })
const nextToWatch = (page: Page) => page.getByText(/^(Next to watch:|You are caught up|No Episode)/)
const missingView = (page: Page) =>
  page.getByRole('heading', { name: 'This Show is not in the Subscriptions.' })

test('checking an Episode saves it and unchecking undoes it', async ({ page }, testInfo) => {
  const fake = await open(page, testInfo, 201, [pilot(false), pilot(true), pilot(false)])
  const calls = await fakeWrites(page, 201, 204)
  const box = checkbox(page)
  await expect(box).not.toBeChecked()

  await box.check()
  await expect.poll(() => fake.requests()).toBe(2)
  await expect(box).toBeChecked()
  expect(calls).toEqual([`PUT ${watchedPath(201, 1, 1)}`])

  await box.focus()
  await page.keyboard.press('Space')
  await expect.poll(() => fake.requests()).toBe(3)
  await expect(box).not.toBeChecked()
  expect(calls).toEqual([`PUT ${watchedPath(201, 1, 1)}`, `DELETE ${watchedPath(201, 1, 1)}`])
})

test('a not-aired row has no checkbox and the Admin sees no Watched controls', async ({
  page,
}, testInfo) => {
  await open(page, testInfo, 202, [
    [episode(1, 'Pilot', 'library'), episode(2, 'Future', 'not_aired')],
  ])
  await expect(page.getByRole('checkbox')).toHaveCount(1)
  await expect(page.getByRole('listitem').nth(1)).toContainText('2. Future')
  await expect(page.getByRole('listitem').nth(1).getByRole('checkbox')).toHaveCount(0)

  await page.context().clearCookies()
  await signInAsAdmin(page)
  await page.goto('/shows/202')
  await expect(page.getByRole('listitem')).toHaveCount(2)
  await expect(page.getByRole('checkbox')).toHaveCount(0)
  await expect(page.getByText(/^Next to watch:/)).toHaveCount(0)
  await expect(page.getByText('You are caught up.')).toHaveCount(0)
})

const long = 'x'.repeat(180)

test('Next to watch names the next Episode, then caught up, then nothing aired', async ({
  page,
}, testInfo) => {
  await open(page, testInfo, 203, [
    [
      episode(1, 'Pilot', 'library', true),
      episode(2, 'Diversity Day', 'wanted', true),
      episode(3, long, 'wanted', false, true),
      episode(4, 'Future', 'not_aired'),
    ],
    [episode(1, 'Pilot', 'library', true), episode(2, 'Future', 'not_aired')],
    [episode(1, 'Future', 'not_aired')],
  ])
  await expect(nextToWatch(page)).toHaveText(`Next to watch: Season 1 Episode 3 · ${long}`)
  expect(
    await page.evaluate<number>(
      'document.documentElement.scrollWidth - document.documentElement.clientWidth',
    ),
  ).toBeLessThanOrEqual(0)
  await page.goto('/shows/203')
  await expect(nextToWatch(page)).toHaveText('You are caught up.')
  await page.goto('/shows/203')
  await expect(nextToWatch(page)).toHaveText('No Episode has aired yet.')
})

for (const [name, failure, id] of [
  ['a server error', 500, 204],
  ['a conflict', 409, 205],
  ['a network failure', 'abort', 206],
] as const) {
  test(`a failed save returns the checkbox and explains: ${name}`, async ({ page }, testInfo) => {
    const refetch = held(pilot(false))
    const fake = await open(page, testInfo, id, [pilot(false), refetch.answer])
    await fakeWrites(page, id, failure)
    await checkbox(page).click()
    await expect(page.getByRole('alert')).toHaveText(
      'Could not save Watched for Season 1 Episode 1. Try again.',
    )
    await refetch.heldHit
    await expect(checkbox(page)).not.toBeChecked()
    expect(fake.requests()).toBe(2)
    await releaseAndSettle(page, episodesPath(id), refetch.release)
    await expect(checkbox(page)).not.toBeChecked()
  })
}

test('clicks on a pending checkbox are ignored', async ({ page }, testInfo) => {
  const put = heldWrite()
  const fake = await open(page, testInfo, 207, [pilot(false), pilot(true)])
  const calls = await fakeWrites(page, 207, put.answer)
  const box = checkbox(page)
  await box.click()
  await put.heldHit
  await box.click({ force: true })
  await expect(box).toHaveAttribute('aria-disabled', 'true')
  await expect(box).toBeFocused()
  await expect(box).toBeChecked()
  await page.waitForTimeout(200)
  expect(calls).toHaveLength(1)

  put.release()
  await expect.poll(() => fake.requests()).toBe(2)
  await expect(box).not.toHaveAttribute('aria-disabled', 'true')
  await expect(box).toBeChecked()
})

test('a poll during a pending save keeps the checkbox', async ({ page }, testInfo) => {
  const put = heldWrite()
  const poll = held([episode(1, 'Pilot', 'wanted', false)])
  await open(page, testInfo, 208, [
    [episode(1, 'Pilot', 'wanted', false)],
    poll.answer,
    [episode(1, 'Pilot', 'wanted', true)],
  ])
  await fakeWrites(page, 208, put.answer)
  const box = checkbox(page)
  await expect(box).not.toBeChecked()
  await box.click()
  await put.heldHit
  await page.clock.runFor(5000)
  await poll.heldHit
  await releaseAndSettle(page, episodesPath(208), poll.release)
  // Read once: the clock keeps running, so a retrying assertion would pass on the next poll.
  expect(await box.isChecked()).toBe(true)

  put.release()
  await expect(box).not.toHaveAttribute('aria-disabled', 'true')
  await expect(box).toBeChecked()
})

test("an older list response after a save's re-fetch is dropped", async ({ page }, testInfo) => {
  const poll = held([episode(1, 'Pilot', 'wanted', false)])
  await open(page, testInfo, 209, [
    [episode(1, 'Pilot', 'wanted', false)],
    poll.answer,
    [episode(1, 'Pilot', 'wanted', true)],
  ])
  await fakeWrites(page, 209, 204)
  const box = checkbox(page)
  await expect(box).not.toBeChecked()
  await page.clock.runFor(5000)
  await poll.heldHit
  await box.click()
  await expect(box).toBeChecked()
  await expect(box).not.toHaveAttribute('aria-disabled', 'true')
  await releaseAndSettle(page, episodesPath(209), poll.release)
  // Read once: a retrying assertion would pass when a later load fixes the row.
  expect(await box.isChecked()).toBe(true)
})

test('a save on a Show that is gone shows the missing-Show view', async ({ page }, testInfo) => {
  await open(page, testInfo, 210, [pilot(false)])
  await fakeWrites(page, 210, 404)
  await checkbox(page).click()
  await expect(missingView(page)).toBeVisible()
})
