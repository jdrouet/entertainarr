import { expect, test, type Page, type Route } from '@playwright/test'
import { hold, signInAsAdmin, signInAsNewUser } from './helpers.ts'

const key = 'test-radarr-key'
const path = '/api/radarr-migration'
const isMigration = (url: URL) => url.pathname === path

type Seen = { method: string; url: string; body: unknown }

async function openPage(page: Page) {
  await signInAsAdmin(page)
  await expect(page.locator('main')).toContainText('Migrate from sonarr Migrate from radarr')
  await page.getByRole('link', { name: 'Migrate from radarr' }).click()
  await expect(page.getByRole('heading', { name: 'Migrate from radarr' })).toBeVisible()
}

async function fill(page: Page) {
  await page.getByLabel('radarr URL').fill('http://radarr:7878')
  await expect(page.getByLabel('API key')).toHaveAttribute('type', 'password')
  await expect(page.getByLabel('API key')).toHaveAttribute('autocomplete', 'off')
  await page.getByLabel('API key').fill(key)
  await page.getByLabel('radarr path').fill('  /data/movies ')
  await page.getByLabel('entertainarr path').fill(' /movies  ')
}

async function mock(page: Page, answer: (route: Route) => Promise<void> | void): Promise<Seen[]> {
  const seen: Seen[] = []
  await page.route(isMigration, async (route) => {
    const request = route.request()
    seen.push({
      method: request.method(),
      url: request.url(),
      body: request.postDataJSON() as unknown,
    })
    await answer(route)
  })
  return seen
}

const submit = (page: Page) => page.getByRole('button', { name: 'Migrate from radarr' }).click()

test('admin runs the radarr migration and sees the list in display order', async ({ page }) => {
  const seen = await mock(page, (route) =>
    route.fulfill({
      json: {
        migrated: 2,
        not_migrated: [
          { title: 'Zed Movie', reason: 'outside_library' },
          { title: 'alpha movie', reason: 'no_tmdb_movie' },
          { title: 'beta', reason: 'new_reason' },
        ],
      },
    }),
  )
  await openPage(page)
  await fill(page)
  await submit(page)

  await expect(page.getByRole('status')).toHaveText('Migration finished.')
  expect(seen).toHaveLength(1)
  expect(seen[0]?.method).toBe('POST')
  expect(seen[0]?.body).toEqual({
    url: 'http://radarr:7878',
    api_key: key,
    from: '/data/movies',
    to: '/movies',
  })
  expect(seen[0]?.url).not.toContain(key)
  await expect(page.getByText('Movies migrated: 2')).toBeVisible()
  await expect(page.getByRole('listitem')).toHaveText([
    'alpha movie: radarr gives no TMDB id, or TMDB has no such Movie.',
    'beta: new_reason',
    'Zed Movie: Its file is outside the Library. Check the path mapping.',
  ])
  await expect(page.getByRole('heading', { name: 'Migration report' })).toBeFocused()
  await expect(page.getByLabel('API key')).toHaveValue('')
  await expect(page.getByLabel('radarr URL')).toHaveValue('http://radarr:7878')
  expect(await page.content()).not.toContain(key)
})

test('an empty radarr report says None', async ({ page }) => {
  await mock(page, (route) => route.fulfill({ json: { migrated: 0, not_migrated: [] } }))
  await openPage(page)
  await fill(page)
  await submit(page)

  await expect(page.getByText('Movies migrated: 0')).toBeVisible()
  await expect(page.getByText('None.')).toHaveCount(1)
  await expect(page.getByRole('listitem')).toHaveCount(0)
})

test('a radarr report the page cannot read shows the generic alert', async ({ page }) => {
  await mock(page, (route) =>
    route.fulfill({ json: { migrated: 1, not_migrated: [{ title: 'x' }] } }),
  )
  await openPage(page)
  await fill(page)
  await submit(page)

  await expect(page.getByRole('alert')).toHaveText('Something went wrong. Try again.')
  await expect(page.getByRole('listitem')).toHaveCount(0)
  await expect(page.getByRole('heading', { name: 'Migration report' })).toHaveCount(0)
})

test('a running radarr migration blocks a second submit', async ({ page }) => {
  const pending = hold()
  const seen = await mock(page, async (route) => {
    pending.hit()
    await pending.released
    await route.fulfill({ json: { migrated: 0, not_migrated: [] } })
  })
  await openPage(page)
  await fill(page)
  await submit(page)
  await pending.heldHit

  const button = page.getByRole('button', { name: 'Migrate from radarr' })
  await expect(button).toBeDisabled()
  await expect(page.getByRole('status')).toHaveText('Migrating from radarr. This may take a while.')
  await page.getByLabel('radarr URL').press('Enter')
  await button.click({ force: true })
  pending.release()

  await expect(page.getByRole('status')).toHaveText('Migration finished.')
  expect(seen).toHaveLength(1)
})

test('radarr errors show as plain messages, clear the key and the last report', async ({
  page,
}) => {
  const rows: { name: string; answer: (route: Route) => Promise<void> | void; alert: string }[] = [
    {
      name: 'refused',
      answer: (route) =>
        route.fulfill({ status: 400, json: { error: 'radarr refused the API key' } }),
      alert: 'radarr refused the API key',
    },
    {
      name: 'server error',
      answer: (route) => route.fulfill({ status: 500, json: { error: 'internal error' } }),
      alert: 'Something went wrong. Try again.',
    },
    {
      name: 'network',
      answer: (route) => route.abort(),
      alert: 'Something went wrong. Try again.',
    },
  ]
  const ok = {
    name: 'ok',
    answer: (route: Route) => route.fulfill({ json: { migrated: 0, not_migrated: [] } }),
    alert: '',
  }
  let current: (typeof rows)[number] = ok
  await page.route(isMigration, (route) => current.answer(route))
  await openPage(page)
  await fill(page)
  await submit(page)
  await expect(page.getByRole('heading', { name: 'Migration report' })).toBeVisible()
  for (const row of rows) {
    current = row
    await page.getByLabel('API key').fill(key)
    await submit(page)
    await expect(page.getByRole('alert'), row.name).toHaveText(row.alert)
    await expect(page.getByRole('button', { name: 'Migrate from radarr' })).toBeFocused()
    await expect(page.getByRole('status')).toHaveText('')
    await expect(page.getByLabel('API key')).toHaveValue('')
    expect(await page.content()).not.toContain(key)
    await expect(page.getByRole('heading', { name: 'Migration report' })).toHaveCount(0)
  }
  current = ok
  await page.getByLabel('API key').fill(key)
  await submit(page)
  await expect(page.getByRole('heading', { name: 'Migration report' })).toBeFocused()
  await expect(page.getByRole('alert')).toHaveCount(0)
})

test('an expired session on the radarr page goes to sign-in', async ({ page }) => {
  await mock(page, (route) => route.fulfill({ status: 401, json: { error: 'not signed in' } }))
  await openPage(page)
  await fill(page)
  await submit(page)

  await expect(page).toHaveURL(/\/sign-in$/)
})

test('the real route answers a dead radarr with an alert', async ({ page }) => {
  const realKey = 'test-radarr-key-real'
  await openPage(page)
  await page.getByLabel('radarr URL').fill('http://127.0.0.1:9')
  await page.getByLabel('API key').fill(realKey)
  await submit(page)

  await expect(page.getByRole('alert')).toHaveText('radarr failed')
  await expect(page.getByLabel('API key')).toHaveValue('')
  expect(await page.content()).not.toContain(realKey)
})

test('a user sees the radarr refusal and the page sends nothing', async ({ page }, testInfo) => {
  const sent: string[] = []
  page.on('request', (request) => {
    if (isMigration(new URL(request.url()))) sent.push(request.url())
  })
  await signInAsNewUser(page, testInfo)
  await expect(page.getByRole('link', { name: 'Migrate from radarr' })).toHaveCount(0)
  await page.goto('/radarr')

  await expect(
    page.getByRole('heading', { name: 'Only the Admin can migrate from radarr.' }),
  ).toBeVisible()
  await expect(page.getByLabel('API key')).toHaveCount(0)
  expect(sent).toEqual([])
})
