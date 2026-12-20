import { expect, test, type Page, type Route } from '@playwright/test'
import { hold, signInAsAdmin, signInAsNewUser } from './helpers.ts'

const key = 'test-lidarr-key'
const path = '/api/lidarr-migration'
const isMigration = (url: URL) => url.pathname === path

type Seen = { method: string; url: string; body: unknown }

async function openPage(page: Page) {
  await signInAsAdmin(page)
  await expect(page.locator('main')).toContainText('Migrate from radarr Migrate from lidarr')
  await page.getByRole('link', { name: 'Migrate from lidarr' }).click()
  await expect(page.getByRole('heading', { name: 'Migrate from lidarr' })).toBeVisible()
}

async function fill(page: Page) {
  await page.getByLabel('lidarr URL').fill('http://lidarr:8686')
  await expect(page.getByLabel('API key')).toHaveAttribute('type', 'password')
  await expect(page.getByLabel('API key')).toHaveAttribute('autocomplete', 'off')
  await page.getByLabel('API key').fill(key)
  await page.getByLabel('lidarr path').fill('  /data/music ')
  await page.getByLabel('entertainarr path').fill(' /music  ')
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

const submit = (page: Page) => page.getByRole('button', { name: 'Migrate from lidarr' }).click()

test('admin runs the lidarr migration and sees each list in display order', async ({ page }) => {
  const seen = await mock(page, (route) =>
    route.fulfill({
      json: {
        migrated: 2,
        not_migrated: [
          { title: 'Zed Artist', reason: 'outside_library' },
          { title: 'alpha artist', reason: 'no_musicbrainz_artist' },
          { title: 'beta', reason: 'new_reason' },
        ],
        unmatched: [
          { title: 'Zed Band', albums: ['Zebra EP', 'Apple Live'] },
          { title: 'alpha band', albums: ['Single'] },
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
    url: 'http://lidarr:8686',
    api_key: key,
    from: '/data/music',
    to: '/music',
  })
  expect(seen[0]?.url).not.toContain(key)
  await expect(page.getByText('Artists migrated: 2')).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Not migrated' })).toBeVisible()
  await expect(
    page.getByRole('heading', { name: 'Albums with files that matched no Album' }),
  ).toBeVisible()
  await expect(page.getByRole('listitem')).toHaveText([
    'alpha artist: lidarr gives no valid MusicBrainz id, or MusicBrainz has no such Artist.',
    'beta: new_reason',
    'Zed Artist: One of its albums has a file with no path, or files that share no folder inside the Library. Check the path mapping.',
    'alpha band: Single',
    'Zed Band: Zebra EP, Apple Live',
  ])
  await expect(page.getByRole('heading', { name: 'Migration report' })).toBeFocused()
  await expect(page.getByLabel('API key')).toHaveValue('')
  await expect(page.getByLabel('lidarr URL')).toHaveValue('http://lidarr:8686')
  expect(await page.content()).not.toContain(key)
})

test('an empty lidarr report says None for each list', async ({ page }) => {
  await mock(page, (route) =>
    route.fulfill({ json: { migrated: 0, not_migrated: [], unmatched: [] } }),
  )
  await openPage(page)
  await fill(page)
  await submit(page)

  await expect(page.getByText('Artists migrated: 0')).toBeVisible()
  await expect(page.getByText('None.')).toHaveCount(2)
  await expect(page.getByRole('listitem')).toHaveCount(0)
})

test('a lidarr report the page cannot read shows the generic alert', async ({ page }) => {
  await mock(page, (route) =>
    route.fulfill({
      json: { migrated: 1, not_migrated: [], unmatched: [{ title: 'x', albums: [1] }] },
    }),
  )
  await openPage(page)
  await fill(page)
  await submit(page)

  await expect(page.getByRole('alert')).toHaveText('Something went wrong. Try again.')
  await expect(page.getByRole('listitem')).toHaveCount(0)
  await expect(page.getByRole('heading', { name: 'Migration report' })).toHaveCount(0)
})

test('a running lidarr migration blocks a second submit', async ({ page }) => {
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

  const button = page.getByRole('button', { name: 'Migrate from lidarr' })
  await expect(button).toBeDisabled()
  await expect(page.getByRole('status')).toHaveText('Migrating from lidarr. This may take a while.')
  await page.getByLabel('lidarr URL').press('Enter')
  await button.click({ force: true })
  pending.release()

  await expect(page.getByRole('status')).toHaveText('Migration finished.')
  expect(seen).toHaveLength(1)
})

test('lidarr errors show as plain messages, clear the key and the last report', async ({
  page,
}) => {
  const rows: { name: string; answer: (route: Route) => Promise<void> | void; alert: string }[] = [
    {
      name: 'refused',
      answer: (route) =>
        route.fulfill({ status: 400, json: { error: 'lidarr refused the API key' } }),
      alert: 'lidarr refused the API key',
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
    answer: (route: Route) =>
      route.fulfill({ json: { migrated: 0, not_migrated: [], unmatched: [] } }),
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
    await expect(page.getByRole('button', { name: 'Migrate from lidarr' })).toBeFocused()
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

test('an expired session on the lidarr page goes to sign-in', async ({ page }) => {
  await mock(page, (route) => route.fulfill({ status: 401, json: { error: 'not signed in' } }))
  await page.addInitScript(`
    new MutationObserver(() => {
      if (document.querySelector('[role="alert"]')) sessionStorage.setItem('alert-seen', 'yes')
    }).observe(document, { childList: true, subtree: true })
  `)
  await openPage(page)
  await fill(page)
  await submit(page)

  await expect(page).toHaveURL(/\/sign-in$/)
  expect(await page.evaluate("sessionStorage.getItem('alert-seen')")).toBeNull()
})

test('the real route answers a dead lidarr with an alert', async ({ page }) => {
  const realKey = 'test-lidarr-key-real'
  await openPage(page)
  await page.getByLabel('lidarr URL').fill('http://127.0.0.1:9')
  await page.getByLabel('API key').fill(realKey)
  await submit(page)

  await expect(page.getByRole('alert')).toHaveText('lidarr failed')
  await expect(page.getByLabel('API key')).toHaveValue('')
  expect(await page.content()).not.toContain(realKey)
})

test('a user sees the lidarr refusal and the page sends nothing', async ({ page }, testInfo) => {
  const sent: string[] = []
  page.on('request', (request) => {
    if (isMigration(new URL(request.url()))) sent.push(request.url())
  })
  await signInAsNewUser(page, testInfo)
  await expect(page.getByRole('link', { name: 'Migrate from lidarr' })).toHaveCount(0)
  await page.goto('/lidarr')

  await expect(
    page.getByRole('heading', { name: 'Only the Admin can migrate from lidarr.' }),
  ).toBeVisible()
  await expect(page.getByLabel('API key')).toHaveCount(0)
  expect(sent).toEqual([])
})
