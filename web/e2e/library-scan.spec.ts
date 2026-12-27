import { expect, test, type Page, type Route } from '@playwright/test'
import { hold, signInAsAdmin, signInAsNewUser } from './helpers.ts'

const isScan = (url: URL) => url.pathname === '/api/library-scan'
const failed = 'The scan did not finish. Nothing was saved. Scan again.'
const scanning = 'Scanning the TV Library folder. This can take a minute or more.'
const png = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==',
  'base64',
)

type Answer = (route: Route) => Promise<void> | void

function show(tmdb_id: number, title: string, year: number | null = 2001, poster?: string) {
  return { tmdb_id, title, first_air_year: year, poster_url: poster ?? null }
}

function listed(path: string, reason: string, numbers: number[] = [], more = 0) {
  return { path, reason, episodes: numbers.map((number) => ({ season: 1, number })), more }
}

type Options = {
  files?: number
  add?: number
  newOnly?: boolean
  listed?: ReturnType<typeof listed>[]
}

function matched(folder: string, s: ReturnType<typeof show>, o: Options = {}) {
  return {
    folder,
    files: o.files ?? 2,
    match: {
      show: s,
      new_episodes_only: o.newOnly ?? null,
      episodes_to_add: o.add ?? 1,
      listed: o.listed ?? [],
    },
    to_check: null,
  }
}

function toCheck(
  folder: string,
  reason: string,
  files: number | null = 6,
  s: ReturnType<typeof show> | null = null,
) {
  return { folder, files, match: null, to_check: { reason, show: s } }
}

const answer =
  (...folders: unknown[]): Answer =>
  (route) =>
    route.fulfill({ json: { folders } })

const button = (page: Page) => page.getByRole('button', { name: 'Scan the TV Library folder' })
const review = (page: Page) => page.getByRole('heading', { name: 'Review' })
const rows = (page: Page, section: string) => page.locator(`h3:text-is("${section}") + ul > li`)

async function openPage(page: Page) {
  await signInAsAdmin(page)
  await page.goto('/library-scan')
  await expect(page.getByRole('heading', { name: 'Library scan' })).toBeVisible()
}

async function scanned(page: Page, ...folders: unknown[]) {
  await page.route(isScan, answer(...folders))
  await openPage(page)
  await button(page).click()
  await expect(review(page)).toBeVisible()
}

test('a scan puts each folder in one section, in display order, and saves nothing', async ({
  page,
}) => {
  const fallout = show(1, 'Fallout', 2024)
  await page.route(
    isScan,
    answer(
      toCheck('Zed_folder', 'unreadable', null),
      matched('harbour_lights_2019', show(2, 'Harbour Lights', 2019), {
        files: 4,
        add: 0,
        newOnly: true,
      }),
      matched('fallout_2024', fallout, { files: 10, newOnly: false }),
      toCheck('night_ferry', 'no_match'),
      matched('zulu', show(3, 'Zulu', null), { files: 1, add: 0 }),
      toCheck('copy_of_fallout', 'two_folders', 1, fallout),
      matched('amber', show(4, 'amber Tide'), { add: 0, newOnly: false }),
      toCheck('odd', 'constructor', 2),
      matched('Fallout (2024)', fallout, { files: 1, add: 3, newOnly: false }),
      toCheck('apple', 'bad_name', 3),
      toCheck('b?d', 'bad_name', 1),
      toCheck('b?d', 'bad_name', 2),
    ),
  )
  await openPage(page)
  const written: string[] = []
  page.on('request', (r) => {
    if (r.method() !== 'GET') written.push(`${r.method()} ${new URL(r.url()).pathname}`)
  })
  await button(page).click()

  await expect(rows(page, 'To check')).toHaveText([
    'apple: 3 files. Its name cannot be read.',
    'b?d: 1 file. Its name cannot be read.',
    'b?d: 2 files. Its name cannot be read.',
    'copy_of_fallout: 1 file. Matches Fallout (2024), and so does another folder.',
    'night_ferry: 6 files. No certain match on TMDB.',
    'odd: 2 files. constructor',
    'Zed_folder: This folder cannot be read.',
  ])
  await expect(rows(page, 'Matched')).toHaveText([
    'Fallout (2024) from Fallout (2024) 1 file.',
    'Fallout (2024) from fallout_2024 10 files.',
    'Zulu from zulu 1 file.',
  ])
  await expect(rows(page, 'Nothing to add')).toHaveText([
    'amber Tide (2001) from amber 2 files. No Episode to add.',
    'Harbour Lights (2019) from harbour_lights_2019 4 files. No Episode to add.',
  ])
  await expect(review(page)).toBeFocused()
  await expect(page.getByRole('status')).toHaveText(
    'Scan finished: 3 matched, 7 to check, 2 with nothing to add.',
  )
  expect(written).toEqual(['POST /api/library-scan'])

  await expect(page.getByRole('link', { name: 'Back to home' })).toHaveAttribute('href', '/')
  await expect(page.getByRole('checkbox')).toHaveCount(0)
  await expect(page.getByRole('combobox')).toHaveCount(0)
  await expect(page.getByRole('button')).toHaveText(['Scan the TV Library folder'])
  await expect(page.locator('main').getByText(/select/i)).toHaveCount(0)
  await expect(page.locator('main')).toContainText(
    'Each folder in the TV Library folder is read as one Show. Links are not listed. This page shows what a scan finds and saves nothing.',
  )
  await expect(page.locator('details')).toHaveCount(0)

  await page.getByRole('link', { name: 'Back to home' }).click()
  await expect(page.getByRole('link', { name: 'Manage Users' })).toBeVisible()
  await expect(page.locator('a[href="/library-scan"]')).toHaveCount(0)
})

test('each listed file says why, and the summary counts files', async ({ page }) => {
  const twenty = Array.from({ length: 20 }, (_, i) => i + 1)
  const codes = twenty.map((n) => `S01E${String(n).padStart(2, '0')}`).join(', ')
  await scanned(
    page,
    matched('a_show', show(1, 'A'), {
      listed: [
        listed('trailer.mp4', 'no_number'),
        listed('one.mkv', 'not_on_tmdb', [9]),
        listed('two.mkv', 'not_on_tmdb', [11, 12]),
        listed('many.mkv', 'not_on_tmdb', twenty, 480),
        listed('extra.mkv', 'extra', [1]),
        listed('extras.mkv', 'extra', [1, 2]),
        listed('S00/x.mkv', 'special'),
        listed('bad.mkv', 'bad_name'),
        listed('new.mkv', 'constructor'),
        listed('full.mkv', 'not_on_tmdb', twenty),
      ],
    }),
    matched('b_show', show(2, 'B'), {
      listed: [listed('S01/b.mp4', 'extra', [1]), listed('S01/b.mp4', 'not_on_tmdb', [9])],
    }),
    matched('c_show', show(3, 'C'), {
      add: 0,
      newOnly: false,
      listed: [listed('c.mkv', 'no_number')],
    }),
    matched('d_show', show(4, 'D')),
    matched('e_show', show(5, 'E'), {
      listed: [listed('b?d.mkv', 'bad_name'), listed('b?d.mkv', 'bad_name')],
    }),
  )

  await expect(page.locator('summary')).toHaveText([
    '10 files not fully used in a_show',
    '1 file not fully used in b_show',
    '2 files not fully used in e_show',
    '1 file not fully used in c_show',
  ])
  await expect(page.locator('details li')).toHaveText([
    'trailer.mp4: no season and Episode number.',
    'one.mkv: S01E09 is not on TMDB.',
    'two.mkv: S01E11, S01E12 are not on TMDB.',
    `many.mkv: ${codes} and 480 more are not on TMDB.`,
    'extra.mkv: extra file for S01E01.',
    'extras.mkv: extra file for S01E01, S01E02.',
    'S00/x.mkv: specials are not added.',
    'bad.mkv: its name cannot be read.',
    'new.mkv: constructor',
    `full.mkv: ${codes} are not on TMDB.`,
    'S01/b.mp4: extra file for S01E01.',
    'S01/b.mp4: S01E09 is not on TMDB.',
    'b?d.mkv: its name cannot be read.',
    'b?d.mkv: its name cannot be read.',
    'c.mkv: no season and Episode number.',
  ])
  await expect(rows(page, 'Nothing to add').locator('details')).toHaveCount(1)
})

test('a long list of files stays closed until the keyboard opens it', async ({ page }) => {
  const files = Array.from({ length: 5000 }, (_, i) =>
    listed(`file ${String(i + 1)}.mkv`, 'no_number'),
  )
  await scanned(page, matched('big', show(1, 'Big'), { listed: files }))
  const last = page.getByText('file 5000.mkv: no season and Episode number.')

  await expect(page.locator('details')).toHaveCount(1)
  await expect(last).toBeHidden()
  await page.locator('summary').press('Enter')
  await expect(last).toBeVisible()
})

test('a poster shows only when its image loads', async ({ page }) => {
  await page.route('**/posters/ok.png', (route) =>
    route.fulfill({ body: png, contentType: 'image/png' }),
  )
  await page.route('**/posters/gone.png', (route) => route.fulfill({ status: 404 }))
  await scanned(
    page,
    matched('a', show(1, 'A', 2001, '/posters/ok.png')),
    matched('b', show(2, 'B')),
    matched('c', show(3, 'C', 2001, '/posters/gone.png')),
  )
  const posters = rows(page, 'Matched')

  await expect(posters.nth(2).locator('img')).toHaveCount(0)
  await expect(posters.nth(1).locator('img')).toHaveCount(0)
  await expect(posters.nth(0).locator('img')).toHaveAttribute('src', '/posters/ok.png')
  await expect(posters.nth(0).locator('img')).toHaveAttribute('alt', '')
})

test('a running scan removes the last answer and ignores a second one', async ({ page }) => {
  let current = answer(matched('a', show(1, 'A')))
  await page.route(isScan, (route) => current(route))
  await openPage(page)
  const sent: string[] = []
  page.on('request', (r) => {
    if (isScan(new URL(r.url()))) sent.push(r.method())
  })
  await button(page).click()
  await expect(review(page)).toBeVisible()

  const first = hold()
  current = async (route) => {
    first.hit()
    await first.released
    await route.fulfill({ status: 500 })
  }
  await button(page).click()
  await first.heldHit
  await expect(page.getByRole('status')).toHaveText(scanning)
  await expect(review(page)).toHaveCount(0)
  await expect(button(page)).toHaveAttribute('aria-disabled', 'true')
  await expect(button(page)).toBeFocused()
  await button(page).click({ force: true })
  await button(page).press('Enter')
  first.release()
  await expect(page.getByRole('alert')).toHaveText(failed)
  expect(sent).toHaveLength(2)

  const second = hold()
  current = async (route) => {
    second.hit()
    await second.released
    await answer()(route)
  }
  await button(page).click()
  await second.heldHit
  await expect(page.getByRole('alert')).toHaveCount(0)
  second.release()
  await expect(review(page)).toBeFocused()
  await expect(page.getByText('None.', { exact: true })).toHaveCount(3)
  await expect(page.getByRole('status')).toHaveText(
    'Scan finished: 0 matched, 0 to check, 0 with nothing to add.',
  )
})

test('a failed scan shows one alert and the next scan works', async ({ page }) => {
  const good = matched('a', show(1, 'A'), { listed: [listed('x.mkv', 'extra', [1])] })
  const unmatched = toCheck('b', 'no_match')
  const status =
    (code: number, reason = 'x'): Answer =>
    (route) =>
      route.fulfill({ status: code, json: { error: 'x', reason } })
  const json =
    (body: unknown): Answer =>
    (route) =>
      route.fulfill({ json: body })
  const missing =
    'The TV Library folder is missing. Check that its disk is mounted, then scan again.'
  const empty =
    'The TV Library folder has no Show folder. Check that its disk is mounted, then scan again.'
  const unreadable =
    'The TV Library folder cannot be read. Check its permissions and that its disk is mounted, then scan again.'
  const failures: [string, Answer, string][] = [
    ['missing', status(409, 'missing'), missing],
    ['empty', status(409, 'empty'), empty],
    ['unreadable', status(409, 'unreadable'), unreadable],
    ['forbidden', status(403), 'Only the Admin can scan the Library.'],
    ['TMDB down', status(502), 'TMDB is not responding. Try again later.'],
    ['unknown refusal', status(409), failed],
    ['inherited name', status(409, 'constructor'), failed],
    ['refusal without a reason', (route) => route.fulfill({ status: 409, json: {} }), failed],
    ['refusal not JSON', (route) => route.fulfill({ status: 409, body: '<html>' }), failed],
    ['server error', status(500), failed],
    ['network cut', (route) => route.abort(), failed],
    ['not JSON', (route) => route.fulfill({ body: '<html>' }), failed],
    ['no folders', json({}), failed],
    ['neither', answer({ ...unmatched, to_check: null }), failed],
    ['both', answer({ ...good, to_check: unmatched.to_check }), failed],
    [
      'match without a Show',
      answer({ ...good, match: { ...good.match, show: undefined } }),
      failed,
    ],
    ['match without a count', answer({ ...good, files: null }), failed],
    ['no listed files', answer({ ...good, match: { ...good.match, listed: undefined } }), failed],
    [
      'listed file without Episodes',
      answer({
        ...good,
        match: { ...good.match, listed: [{ path: 'x', reason: 'extra', more: 0 }] },
      }),
      failed,
    ],
    [
      'extra with no Episode',
      answer({ ...good, match: { ...good.match, listed: [listed('x', 'extra')] } }),
      failed,
    ],
    [
      'not on TMDB with no Episode',
      answer({ ...good, match: { ...good.match, listed: [listed('x', 'not_on_tmdb')] } }),
      failed,
    ],
    ['no match without a count', answer(toCheck('b', 'no_match', null)), failed],
    ['unreadable with a count', answer(toCheck('b', 'unreadable', 6)), failed],
    ['two folders without a Show', answer(toCheck('b', 'two_folders')), failed],
  ]
  let current = answer()
  await page.route(isScan, (route) => current(route))
  await openPage(page)
  for (const [name, failure, text] of failures) {
    current = failure
    await button(page).click()
    await expect(page.getByRole('alert'), name).toHaveText(text)
    await expect(page.getByRole('status'), name).toHaveText('')
    await expect(review(page), name).toHaveCount(0)
    await expect(button(page), name).toBeFocused()
  }
  current = answer(good, unmatched)
  await button(page).click()
  await expect(review(page)).toBeFocused()
  await expect(page.getByRole('alert')).toHaveCount(0)
})

test('an expired session goes to sign-in', async ({ page }) => {
  await page.route(isScan, (route) => route.fulfill({ status: 401 }))
  await openPage(page)
  await button(page).click()

  await expect(page).toHaveURL(/\/sign-in$/)
})

test('a user sees the refusal and the page sends nothing', async ({ page }, testInfo) => {
  const sent: string[] = []
  page.on('request', (r) => {
    if (isScan(new URL(r.url()))) sent.push(r.url())
  })
  await signInAsNewUser(page, testInfo)
  await page.goto('/library-scan')

  await expect(
    page.getByRole('heading', { name: 'Only the Admin can scan the Library.' }),
  ).toBeVisible()
  await expect(button(page)).toHaveCount(0)
  await expect(page.getByRole('link', { name: 'Back to home' })).toBeVisible()
  expect(sent).toEqual([])
})

test('nothing scrolls sideways at 320px', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 640 })
  const long = 'unbroken'.repeat(20)
  await scanned(
    page,
    matched(long, show(1, long), { listed: [listed(`${long}.mkv`, 'no_number')] }),
    toCheck(`${long}2`, 'no_match'),
  )
  await page.locator('summary').click()
  await expect(page.getByText(`${long}.mkv`)).toBeVisible()

  expect(await page.evaluate<number>('document.documentElement.scrollWidth')).toBeLessThanOrEqual(
    320,
  )
})

// Subscriptions are household-wide and other specs change them, so Stub Other may be in either section.
test('the page reads the answer of the real server', async ({ page }) => {
  await openPage(page)
  await button(page).click()

  const row = page.getByRole('listitem').filter({ hasText: 'Stub Other (2019) from by_nfo' })
  await expect(row).toContainText('2 files.')
  await expect(row.locator('summary')).toHaveText('1 file not fully used in by_nfo')
  await row.locator('summary').click()
  await expect(row.getByText('trailer.mkv: no season and Episode number.')).toBeVisible()
  await expect(rows(page, 'To check')).toHaveText([
    'unknown_2020: 1 file. No certain match on TMDB.',
  ])
})
