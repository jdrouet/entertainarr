import { expect, test, type Page, type Route } from '@playwright/test'
import { hold, signInAsAdmin, signInAsNewUser } from './helpers.ts'

const key = 'test-sonarr-key'
const path = '/api/sonarr-migration'
const isMigration = (url: URL) => url.pathname === path

type Seen = { method: string; url: string; body: unknown }

async function openPage(page: Page) {
  await signInAsAdmin(page)
  await expect(page.locator('main')).toContainText('Manage Users Migrate from sonarr')
  await page.getByRole('link', { name: 'Migrate from sonarr' }).click()
  await expect(page.getByRole('heading', { name: 'Migrate from sonarr' })).toBeVisible()
}

async function fill(page: Page) {
  await page.getByLabel('sonarr URL').fill('http://sonarr:8989')
  await page.getByLabel('API key').fill(key)
  await page.getByLabel('sonarr path').fill('  /data/tv ')
  await page.getByLabel('entertainarr path').fill(' /tv  ')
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

const submit = (page: Page) => page.getByRole('button', { name: 'Migrate from sonarr' }).click()

test('admin runs the migration and sees each list in display order', async ({ page }) => {
  const seen = await mock(page, (route) =>
    route.fulfill({
      json: {
        migrated: 2,
        not_migrated: [
          { title: 'Zed Show', reason: 'outside_library' },
          { title: 'alpha show', reason: 'no_tmdb_show' },
        ],
        unmatched: [
          {
            title: 'Zed Show',
            episodes: [
              { season: 1, number: 9 },
              { season: 10, number: 120 },
            ],
          },
          { title: 'beta', episodes: [{ season: 2, number: 3 }] },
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
    url: 'http://sonarr:8989',
    api_key: key,
    from: '/data/tv',
    to: '/tv',
  })
  expect(seen[0]?.url).not.toContain(key)
  await expect(page.getByText('Shows migrated: 2')).toBeVisible()
  await expect(page.getByRole('listitem')).toHaveText([
    'alpha show: TMDB has no Show for this series.',
    'Zed Show: Its folder is outside the Library. Check the path mapping.',
    'beta: S02E03',
    'Zed Show: S01E09, S10E120',
  ])
  await expect(page.getByRole('heading', { name: 'Migration report' })).toBeFocused()
  await expect(page.getByLabel('API key')).toHaveValue('')
  await expect(page.getByLabel('sonarr URL')).toHaveValue('http://sonarr:8989')
  expect(await page.content()).not.toContain(key)
})

test('an empty report says None for each list', async ({ page }) => {
  await mock(page, (route) =>
    route.fulfill({ json: { migrated: 0, not_migrated: [], unmatched: [] } }),
  )
  await openPage(page)
  await fill(page)
  await submit(page)

  await expect(page.getByText('Shows migrated: 0')).toBeVisible()
  await expect(page.getByText('None.')).toHaveCount(2)
  await expect(page.getByRole('listitem')).toHaveCount(0)
})

test('a report the page cannot read shows the generic alert', async ({ page }) => {
  await mock(page, (route) =>
    route.fulfill({ json: { migrated: 1, not_migrated: [{ title: 'x' }], unmatched: [] } }),
  )
  await openPage(page)
  await fill(page)
  await submit(page)

  await expect(page.getByRole('alert')).toHaveText('Something went wrong. Try again.')
  await expect(page.getByRole('listitem')).toHaveCount(0)
  await expect(page.getByRole('heading', { name: 'Migration report' })).toHaveCount(0)
})

test('a running migration blocks a second submit', async ({ page }) => {
  const pending = hold()
  const seen = await mock(page, async (route) => {
    pending.hit()
    await pending.released
    await route.fulfill({ json: { migrated: 0, not_migrated: [], unmatched: [] } })
  })
  await openPage(page)
  await fill(page)
  await submit(page)
  await pending.heldHit

  const button = page.getByRole('button', { name: 'Migrate from sonarr' })
  await expect(button).toBeDisabled()
  await expect(page.getByRole('status')).toHaveText('Migrating from sonarr. This may take a while.')
  await page.getByLabel('sonarr URL').press('Enter')
  await button.click({ force: true })
  pending.release()

  await expect(page.getByRole('status')).toHaveText('Migration finished.')
  expect(seen).toHaveLength(1)
})

test('errors show as plain messages and clear the key', async ({ page }) => {
  const rows: { name: string; answer: (route: Route) => Promise<void> | void; alert: string }[] = [
    {
      name: 'refused',
      answer: (route) =>
        route.fulfill({ status: 400, json: { error: 'sonarr refused the API key' } }),
      alert: 'sonarr refused the API key',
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
  let current = rows[0]
  await page.route(isMigration, (route) => current.answer(route))
  await openPage(page)
  await fill(page)
  for (const row of rows) {
    current = row
    await page.getByLabel('API key').fill(key)
    await submit(page)
    await expect(page.getByRole('alert'), row.name).toHaveText(row.alert)
    await expect(page.getByRole('button', { name: 'Migrate from sonarr' })).toBeFocused()
    await expect(page.getByRole('status')).toHaveText('')
    await expect(page.getByLabel('API key')).toHaveValue('')
    expect(await page.content()).not.toContain(key)
    await expect(page.getByRole('heading', { name: 'Migration report' })).toHaveCount(0)
  }
})

test('an expired session goes to sign-in', async ({ page }) => {
  await mock(page, (route) => route.fulfill({ status: 401, json: { error: 'not signed in' } }))
  await openPage(page)
  await fill(page)
  await submit(page)

  await expect(page).toHaveURL(/\/sign-in$/)
})

test('the real route answers a dead sonarr with an alert', async ({ page }) => {
  const realKey = 'test-sonarr-key-real'
  await openPage(page)
  await page.getByLabel('sonarr URL').fill('http://127.0.0.1:9')
  await page.getByLabel('API key').fill(realKey)
  await submit(page)

  await expect(page.getByRole('alert')).toHaveText('sonarr failed')
  await expect(page.getByLabel('API key')).toHaveValue('')
  expect(await page.content()).not.toContain(realKey)
})

test('a user sees the refusal and the page sends nothing', async ({ page }, testInfo) => {
  const sent: string[] = []
  page.on('request', (request) => {
    if (isMigration(new URL(request.url()))) sent.push(request.url())
  })
  await signInAsNewUser(page, testInfo)
  await expect(page.getByRole('link', { name: 'Migrate from sonarr' })).toHaveCount(0)
  await page.goto('/sonarr')

  await expect(
    page.getByRole('heading', { name: 'Only the Admin can migrate from sonarr.' }),
  ).toBeVisible()
  await expect(page.getByLabel('API key')).toHaveCount(0)
  expect(sent).toEqual([])
})
