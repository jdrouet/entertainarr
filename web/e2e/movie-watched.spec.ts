import { expect, test, type Page } from '@playwright/test'
import {
  hold,
  password,
  releaseAndSettle,
  signIn,
  signInAsAdmin,
  signInAsNewUser,
} from './helpers.ts'

type Body = Record<string, unknown>[]
type Answer = Body | (() => Promise<Body>)
type Write = number | 'abort' | (() => Promise<number>)

const listPath = '/api/movie-subscriptions'

function row(
  id: number,
  title: string,
  o: { released?: boolean; in_library?: boolean; watched?: boolean; download?: unknown } = {},
) {
  return {
    tmdb_id: id,
    title,
    year: 2021,
    poster_url: null,
    released: o.released ?? true,
    in_library: o.in_library ?? false,
    download: o.download ?? null,
    watched: o.watched ?? false,
  }
}

// Answers the n-th list request with the n-th answer, then keeps repeating the last one.
async function fakeList(page: Page, answers: Answer[]) {
  let gets = 0
  await page.route(
    (url) => url.pathname === listPath,
    async (route) => {
      const answer = answers[Math.min(gets++, answers.length - 1)]
      return route.fulfill({ json: typeof answer === 'function' ? await answer() : answer })
    },
  )
  return { gets: () => gets }
}

async function fakeWrites(page: Page, answer: Write) {
  const calls: string[] = []
  await page.route(
    (url) => /^\/api\/movie-subscriptions\/\d+\/watched$/.test(url.pathname),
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

async function open(page: Page, testInfo: Parameters<typeof signInAsNewUser>[1], a: Answer[]) {
  const fake = await fakeList(page, a)
  await signInAsNewUser(page, testInfo)
  await page.goto('/movies')
  return fake
}

const box = (page: Page, label: string) =>
  page.getByRole('checkbox', { name: `Watched ${label}`, exact: true })
const filter = (page: Page) => page.getByRole('checkbox', { name: 'Unwatched only', exact: true })
const list = (page: Page) => page.getByRole('list', { name: 'Subscribed Movies', exact: true })
const heading = (page: Page) =>
  page.getByRole('heading', { name: 'Subscribed Movies', exact: true, level: 2 })

const alien = row(1, 'Alien')
const dune = row(2, 'Dune')
const future = row(3, 'Future', { released: false })
const kept = row(4, 'Kept', { in_library: true })
const watched = (r: ReturnType<typeof row>) => ({ ...r, watched: true })
const alienLabel = 'Alien (2021)'

test("a real Watched mark survives a reload, is the User's own and can be undone", async ({
  page,
}, testInfo) => {
  test.skip(testInfo.project.name !== 'desktop', 'Movie Subscriptions are household-wide')
  const name = await signInAsNewUser(page, testInfo)
  const made = await page.request.post(listPath, {
    headers: { 'content-type': 'application/json' },
    data: { tmdb_id: 11 },
  })
  expect([200, 201]).toContain(made.status())
  const mine = box(page, 'Stub Movie (2021)')
  const written = (method: string) =>
    page.waitForResponse(
      (r) =>
        r.request().method() === method && r.url().endsWith('/api/movie-subscriptions/11/watched'),
    )

  await page.goto('/movies')
  const put = written('PUT')
  await mine.check()
  expect((await put).status()).toBe(204)
  await page.reload()
  await expect(mine).toBeChecked()

  await page.context().clearCookies()
  await signInAsNewUser(page, testInfo)
  await page.goto('/movies')
  await expect(mine).toBeVisible()
  await expect(mine).not.toBeChecked()

  await page.context().clearCookies()
  await signIn(page, name, password)
  await expect(page.getByText(`Signed in as ${name}`)).toBeVisible()
  await page.goto('/movies')
  await expect(mine).toBeChecked()
  const del = written('DELETE')
  await mine.uncheck()
  expect((await del).status()).toBe(204)
  await page.reload()
  await expect(mine).not.toBeChecked()
})

test('checking a Movie saves it and unchecking undoes it', async ({ page }, testInfo) => {
  const fake = await open(page, testInfo, [[alien], [watched(alien)], [alien]])
  const calls = await fakeWrites(page, 204)
  const b = box(page, alienLabel)
  await expect(b).not.toBeChecked()

  const first = fake.gets()
  await b.check()
  await expect.poll(() => fake.gets()).toBeGreaterThan(first)
  await expect(b).toBeChecked()
  expect(calls).toEqual(['PUT /api/movie-subscriptions/1/watched'])

  const second = fake.gets()
  await b.focus()
  await page.keyboard.press('Space')
  await expect.poll(() => fake.gets()).toBeGreaterThan(second)
  await expect(b).not.toBeChecked()
  expect(calls).toEqual([
    'PUT /api/movie-subscriptions/1/watched',
    'DELETE /api/movie-subscriptions/1/watched',
  ])
})

test('only released Movies have a checkbox and the Admin sees no Watched checkbox', async ({
  page,
}, testInfo) => {
  await open(page, testInfo, [[alien, kept, future]])
  await expect(box(page, alienLabel)).toBeVisible()
  await expect(box(page, 'Kept (2021)')).toBeVisible()
  await expect(
    list(page).getByRole('listitem').filter({ hasText: 'Future' }).getByRole('checkbox'),
  ).toHaveCount(0)

  await page.context().clearCookies()
  await signInAsAdmin(page)
  await page.goto('/movies')
  await expect(list(page).getByRole('listitem')).toHaveCount(3)
  await expect(page.getByRole('checkbox')).toHaveCount(0)
})

const unreleased = row(1, 'Alien', { released: false })

for (const [name, failure, refreshed] of [
  ['a server error', 500, alien],
  ['a conflict', 409, unreleased],
  ['a network failure', 'abort', alien],
] as const) {
  test(`a failed save returns the checkbox and explains: ${name}`, async ({ page }, testInfo) => {
    const refetch = held([refreshed])
    const fake = await open(page, testInfo, [[alien], refetch.answer])
    await fakeWrites(page, failure)
    const b = box(page, alienLabel)
    const before = fake.gets()
    await b.click()
    await expect(page.getByRole('alert')).toHaveText(
      'Could not save Watched for Alien (2021). Try again.',
    )
    await refetch.heldHit
    expect(fake.gets()).toBeGreaterThan(before)
    await expect(b).not.toBeChecked()
    await releaseAndSettle(page, listPath, refetch.release)
    if (refreshed.released) await expect(b).not.toBeChecked()
    else await expect(b).toHaveCount(0)
  })
}

test('a save on a Movie that is gone says so and focuses the list heading', async ({
  page,
}, testInfo) => {
  await open(page, testInfo, [[alien, dune], [dune]])
  await fakeWrites(page, 404)
  const b = box(page, alienLabel)
  await b.focus()
  await expect(b).toBeFocused()
  await page.keyboard.press('Space')
  await expect(page.getByRole('alert')).toHaveText(
    'Alien (2021) is no longer in the Subscriptions.',
  )
  await expect(b).toHaveCount(0)
  await expect(heading(page)).toBeFocused()
})

test('a pending save ignores clicks and keeps its value through a poll', async ({
  page,
}, testInfo) => {
  const put = heldWrite()
  await page.clock.install()
  const polled = row(2, 'Dune', { download: { state: 'downloading', progress: 20 } })
  const fake = await open(page, testInfo, [
    [alien, row(2, 'Dune', { download: { state: 'downloading', progress: 10 } })],
    [alien, polled],
    [watched(alien), polled],
  ])
  const calls = await fakeWrites(page, put.answer)
  const b = box(page, alienLabel)
  await b.click()
  await put.heldHit
  await b.click({ force: true })
  await expect(b).toBeChecked()
  await page.waitForTimeout(200)
  expect(calls).toHaveLength(1)

  const before = fake.gets()
  await page.clock.runFor(5000)
  await expect.poll(() => fake.gets()).toBeGreaterThan(before)
  await expect(list(page)).toContainText('Downloading 20%')
  await expect(b).toBeChecked()

  put.release()
  await expect(b).not.toHaveAttribute('aria-disabled', 'true')
  await expect(b).toBeChecked()
})

test('long Movie titles fit and the Watched checkbox is a 24 px target', async ({
  page,
}, testInfo) => {
  const title = 'x'.repeat(180)
  const label = `${title} (2021)`
  await open(page, testInfo, [[row(1, title)]])
  const calls = await fakeWrites(page, 204)
  const b = box(page, label)
  await expect(b).toBeVisible()
  expect(
    await page.evaluate<number>(
      'document.documentElement.scrollWidth - document.documentElement.clientWidth',
    ),
  ).toBeLessThanOrEqual(0)
  const target = await page.locator('label', { has: b }).boundingBox()
  expect(target?.height).toBeGreaterThanOrEqual(24)
  expect(target?.width).toBeGreaterThanOrEqual(24)

  await b.focus()
  await page.keyboard.press('Space')
  await expect.poll(() => calls.length).toBe(1)
})

test('a Movie row with a malformed watched is a list error', async ({ page }, testInfo) => {
  await open(page, testInfo, [[{ ...alien, watched: 'yes' }]])
  await expect(page.getByRole('alert')).toHaveText('Something went wrong. Try again.')
})

test('the filter shows for a User and not for the Admin', async ({ page }, testInfo) => {
  await open(page, testInfo, [[alien]])
  await expect(filter(page)).toBeVisible()

  await page.context().clearCookies()
  await signInAsAdmin(page)
  await page.goto('/movies')
  await expect(list(page).getByRole('listitem')).toHaveCount(1)
  await expect(filter(page)).toHaveCount(0)
})

test('Unwatched only hides watched Movies and says when none are left', async ({
  page,
}, testInfo) => {
  await open(page, testInfo, [
    [watched(alien), dune, future],
    [watched(alien), watched(kept)],
  ])
  const items = list(page).getByRole('listitem')
  await expect(items).toHaveCount(3)

  await filter(page).check()
  await expect(items).toHaveCount(2)
  await expect(items.filter({ hasText: 'Alien' })).toHaveCount(0)
  await expect(items.filter({ hasText: 'Dune' })).toHaveCount(1)
  await expect(items.filter({ hasText: 'Future' })).toHaveCount(1)

  await filter(page).uncheck()
  await expect(items).toHaveCount(3)

  await page.goto('/movies')
  await filter(page).check()
  await expect(
    page.getByText('Every Movie is Watched. Clear Unwatched only to see them.'),
  ).toBeVisible()
  await expect(filter(page)).toBeVisible()
})

test('marking a Movie with Unwatched only on keeps it until the reload, then focuses the list heading', async ({
  page,
}, testInfo) => {
  const put = heldWrite()
  const refetch = held([watched(alien), dune])
  await open(page, testInfo, [[alien, dune], refetch.answer])
  await fakeWrites(page, put.answer)
  await filter(page).check()
  const b = box(page, alienLabel)
  const aliens = list(page).getByRole('listitem').filter({ hasText: 'Alien' })
  await b.focus()
  await page.keyboard.press('Space')
  await put.heldHit
  await expect(aliens).toHaveCount(1)
  await expect(b).toBeFocused()
  await expect(b).toBeChecked()
  await expect(b).toHaveAttribute('aria-disabled', 'true')

  put.release()
  await refetch.heldHit
  await expect(aliens).toHaveCount(1)
  await releaseAndSettle(page, listPath, refetch.release)
  await expect(aliens).toHaveCount(0)
  await expect(page.getByRole('status')).toHaveText('Marked Alien (2021) as Watched.')
  await expect(heading(page)).toBeFocused()
})

test('marking a Movie with Unwatched only on leaves focus where the User moved it during the reload', async ({
  page,
}, testInfo) => {
  const put = heldWrite()
  const refetch = held([watched(alien), dune])
  await open(page, testInfo, [[alien, dune], refetch.answer])
  await fakeWrites(page, put.answer)
  await filter(page).check()
  const b = box(page, alienLabel)
  const aliens = list(page).getByRole('listitem').filter({ hasText: 'Alien' })
  await b.focus()
  await page.keyboard.press('Space')
  await put.heldHit
  put.release()
  await refetch.heldHit
  await filter(page).focus()
  await expect(filter(page)).toBeFocused()
  await releaseAndSettle(page, listPath, refetch.release)
  await expect(aliens).toHaveCount(0)
  await expect(page.getByRole('status')).toHaveText('Marked Alien (2021) as Watched.')
  await expect(filter(page)).toBeFocused()
  await expect(heading(page)).not.toBeFocused()
})

test('a failed save with Unwatched only on keeps the row and its focus', async ({
  page,
}, testInfo) => {
  await open(page, testInfo, [[alien, dune]])
  await fakeWrites(page, 409)
  await filter(page).check()
  const b = box(page, alienLabel)
  await b.focus()
  await page.keyboard.press('Space')
  await expect(page.getByRole('alert')).toHaveText(
    'Could not save Watched for Alien (2021). Try again.',
  )
  await expect(b).toBeVisible()
  await expect(b).not.toBeChecked()
  await expect(b).toBeFocused()
})

test('the filter is not shown while the list is empty or failed to load', async ({
  page,
}, testInfo) => {
  await open(page, testInfo, [[]])
  await expect(page.getByText('No Movies yet. Find a Movie above to subscribe.')).toBeVisible()
  await expect(filter(page)).toHaveCount(0)

  const failing = await page.context().newPage()
  await failing.route(
    (url) => url.pathname === listPath,
    (route) => route.fulfill({ status: 500 }),
  )
  await failing.goto('/movies')
  await expect(failing.getByRole('alert')).toHaveText('Something went wrong. Try again.')
  await expect(filter(failing)).toHaveCount(0)
})

test('starting a save clears the previous status', async ({ page }, testInfo) => {
  await open(page, testInfo, [
    [alien, dune],
    [watched(alien), dune],
  ])
  const calls = await fakeWrites(page, 204)
  await filter(page).check()
  await box(page, alienLabel).click()
  await expect(page.getByRole('status')).toHaveText('Marked Alien (2021) as Watched.')

  await filter(page).uncheck()
  await box(page, 'Dune (2021)').check()
  await expect.poll(() => calls.length).toBe(2)
  await expect(page.getByRole('status')).toHaveText('')
})

test('the Unwatched only filter is a 24 px target and comes first in tab order', async ({
  page,
}, testInfo) => {
  await open(page, testInfo, [[alien, dune]])
  const target = await page.locator('label', { has: filter(page) }).boundingBox()
  expect(target?.height).toBeGreaterThanOrEqual(24)
  expect(target?.width).toBeGreaterThanOrEqual(24)

  await filter(page).focus()
  await page.keyboard.press('Tab')
  await expect(box(page, alienLabel)).toBeFocused()
})
