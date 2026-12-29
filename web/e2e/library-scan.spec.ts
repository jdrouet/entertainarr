import { expect, test, type Page, type Route } from '@playwright/test'
import { hold, releaseAndSettle, signInAsAdmin, signInAsNewUser } from './helpers.ts'

const isScan = (url: URL) => url.pathname === '/api/library-scan'
const isSave = (url: URL) => url.pathname === '/api/library-scan/shows'
const previewPath = '/api/library-scan/preview'
const notRead = 'The files could not be read. Nothing changed. Try again.'
const noAnswer = 'No answer. It may have been saved. Scan again to see.'
const adminOnly = 'Only the Admin can save Shows.'
const siblingWarning =
  'Another folder of this Show was saved with Everything, so Episodes in this one may be Wanted and downloaded.'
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

function suggestion(path: string, number: number, other: number, on_tmdb = true) {
  const episode = (number: number) => ({ season: 1, number })
  return { path, number: episode(number), on_tmdb, suggested: episode(other) }
}

type Outcome = { episodes_to_add: number; listed: ReturnType<typeof listed>[] }

type Options = {
  files?: number
  add?: number
  newOnly?: boolean
  listed?: ReturnType<typeof listed>[]
  suggested?: ReturnType<typeof suggestion>[]
  answers?: { accepted: Outcome; rejected: Outcome }
}

function matched(folder: string, s: ReturnType<typeof show>, o: Options = {}) {
  const same = { episodes_to_add: o.add ?? 1, listed: o.listed ?? [] }
  return {
    folder,
    files: o.files ?? 2,
    match: {
      show: s,
      new_episodes_only: o.newOnly ?? null,
      episodes_to_add: o.add ?? 1,
      listed: o.listed ?? [],
      suggested: o.suggested ?? [],
      answers: o.answers ?? (o.suggested?.length ? { accepted: same, rejected: same } : null),
    },
    to_check: null,
  }
}

function toCheck(folder: string, reason: string, files: number | null = 6) {
  return { folder, files, match: null, to_check: { reason } }
}

const answer =
  (...folders: unknown[]): Answer =>
  (route) =>
    route.fulfill({ json: { folders } })

const button = (page: Page) => page.getByRole('button', { name: 'Scan the TV Library folder' })
const review = (page: Page) => page.getByRole('heading', { name: 'Review' })
// Matched is headed by a legend, and To check says it is not saved before its list.
const lists: Record<string, string> = {
  Matched: 'fieldset > ul',
  'To check': 'h3:text-is("To check") + p + ul',
}
const rows = (page: Page, section: string) =>
  page.locator(`${lists[section] ?? `h3:text-is("${section}") + ul`} > li`)
const saveButton = (page: Page) => page.getByRole('button', { name: 'Save selected Shows' })
const report = (page: Page) => page.getByRole('heading', { name: 'Report' })
const box = (page: Page, name: string) => page.getByRole('checkbox', { name })
const choiceOf = (page: Page, title: string) => page.getByLabel(`Episodes wanted for ${title}`)
const answerOf = (page: Page, name: string) =>
  page.getByRole('combobox', { name: `Suggested Episodes for ${name}`, exact: true })
const answerSelects = (page: Page) => page.getByRole('combobox', { name: /^Suggested Episodes/ })
const chooseButton = (page: Page, folder = 'night_ferry') =>
  page.getByRole('button', { name: `Choose a Show for ${folder}`, exact: true })
const changeButton = (page: Page, folder: string) =>
  page.getByRole('button', { name: `Change Show of ${folder}`, exact: true })
const picker = (page: Page, folder = 'night_ferry') =>
  page.getByRole('dialog', { name: `Choose a Show for ${folder}`, exact: true })
const resultButton = (page: Page, name: string, folder = 'night_ferry') =>
  picker(page, folder).getByRole('button', { name: `Choose ${name}`, exact: true })
const field = (page: Page) => page.getByRole('textbox', { name: 'Show name' })

async function searchFor(page: Page, title: string) {
  await field(page).fill(title)
  await field(page).press('Enter')
}

const found =
  (...shows: unknown[]): Answer =>
  (route) =>
    route.fulfill({ json: shows })

// Answers the searches in order of arrival and returns the queries sent so far.
async function searches(page: Page, ...answers: Answer[]) {
  const queries: (string | null)[] = []
  await page.route(
    (url) => url.pathname === '/api/shows',
    async (route) => {
      queries.push(new URL(route.request().url()).searchParams.get('query'))
      await (answers[queries.length - 1] ?? found())(route)
    },
  )
  return queries
}

const saved =
  (episodes_added = 1, new_episodes_only = true, undecided = 0): Answer =>
  (route) =>
    route.fulfill({ json: { episodes_added, new_episodes_only, undecided } })

// Answers the requests in order of arrival and returns the bodies sent so far.
async function posts(page: Page, is: (url: URL) => boolean, rest: Answer, answers: Answer[]) {
  const bodies: object[] = []
  await page.route(is, async (route) => {
    bodies.push(route.request().postDataJSON() as object)
    await (answers[bodies.length - 1] ?? rest)(route)
  })
  return bodies
}

const saves = (page: Page, ...answers: Answer[]) => posts(page, isSave, saved(), answers)
const previews = (page: Page, ...answers: Answer[]) =>
  posts(page, (url) => url.pathname === previewPath, answer(), answers)

async function choose(page: Page, name: string, folder = 'night_ferry') {
  await chooseButton(page, folder).click()
  await resultButton(page, name, folder).click()
}

function held(then: Answer = saved()) {
  const gate = hold()
  const answerIt: Answer = async (route) => {
    gate.hit()
    await gate.released
    await then(route)
  }
  return { ...gate, answer: answerIt }
}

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

  await expect(page.locator('h3')).toHaveText(['To check', 'Matched', 'Nothing to add'])
  await expect(rows(page, 'To check')).toHaveText([
    'apple: 3 files. Its name cannot be read.',
    'b?d: 1 file. Its name cannot be read.',
    'b?d: 2 files. Its name cannot be read.',
    'night_ferry: 6 files. No certain match on TMDB. Choose a Show',
    'odd: 2 files. constructor Choose a Show',
    'Zed_folder: This folder cannot be read.',
  ])
  await expect(rows(page, 'Matched')).toHaveText([
    'Fallout (2024) 2 folders are matched to this Show. An Episode in more than one selected folder is added once. Already subscribed. It keeps its choice: Everything. Fallout (2024) from Fallout (2024) 1 file. 3 Episodes will be added to the Library. Change Show Fallout (2024) from fallout_2024 10 files. 1 Episode will be added to the Library. Change Show',
    /^\s*Zulu from zulu\s+1 file\.\s+No Episode will be added to the Library\.\s+Episodes wanted\s+New Episodes only\s*Everything\s+Change Show\s*$/,
  ])
  await expect(rows(page, 'Nothing to add')).toHaveText([
    'amber Tide (2001) from amber 2 files. No Episode to add. Change Show',
    'Harbour Lights (2019) from harbour_lights_2019 4 files. No Episode to add. Change Show',
  ])
  await expect(review(page)).toBeFocused()
  await expect(page.getByRole('status')).toHaveText(
    'Scan finished: 3 to save, 6 to check, 2 with nothing to add.',
  )
  await box(page, 'Zulu from zulu').uncheck()
  await choiceOf(page, 'Zulu').selectOption('Everything')
  expect(written).toEqual(['POST /api/library-scan'])

  await expect(page.getByRole('link', { name: 'Back to home' })).toHaveAttribute('href', '/')
  await expect(page.getByRole('checkbox')).toHaveCount(3)
  await expect(page.getByRole('combobox')).toHaveCount(1)
  await expect(page.getByRole('button')).toHaveText([
    'Scan the TV Library folder',
    'Choose a Show',
    'Choose a Show',
    'Change Show',
    'Change Show',
    'Change Show',
    'Save selected Shows',
    'Change Show',
    'Change Show',
  ])
  for (const text of [
    'Each folder in the TV Library folder is read as one Show. Links are not listed. No file is moved, renamed or changed.',
    'Nothing is saved until you select Save selected Shows. Keep this page open while it saves: if you leave, the Shows already saved stay, and you can scan again for the rest. A new scan discards the choices you have not saved.',
    'With New Episodes only, Episodes that aired before today and are not added to the Library are Left out. With Everything, they are Wanted and searched for.',
    'These folders are not saved. Choose a Show for a folder, or leave it: the next scan lists it again.',
  ])
    await expect(page.getByRole('paragraph').filter({ hasText: text })).toHaveText(text)
  await expect(page.locator('details')).toHaveCount(0)

  await page.getByRole('link', { name: 'Back to home' }).click()
  await page.getByRole('link', { name: 'Library scan' }).click()
  await expect(page.getByRole('heading', { name: 'Library scan' })).toBeVisible()
  await expect(page).toHaveURL('/library-scan')
})

test('a group counts its folders and warns about Everything when not subscribed to', async ({
  page,
}) => {
  const three = show(1, 'A')
  const two = show(2, 'B')
  const kept = show(3, 'C')
  await scanned(
    page,
    matched('a1', three),
    matched('a2', three),
    matched('a3', three),
    matched('b1', two),
    matched('b2', two),
    matched('c1', kept, { newOnly: false }),
    matched('c2', kept, { newOnly: false }),
    matched('d', show(4, 'D')),
  )

  await expect(page.getByText('folders are matched to this Show.')).toHaveText([
    '3 folders are matched to this Show. An Episode in more than one selected folder is added once.',
    '2 folders are matched to this Show. An Episode in more than one selected folder is added once.',
    '2 folders are matched to this Show. An Episode in more than one selected folder is added once.',
  ])
  const warning = 'With Everything, Episodes found only in a folder you do not save are Wanted.'
  const [a, b, c, d] = [0, 1, 2, 3].map((i) => rows(page, 'Matched').nth(i))
  for (const group of [a, b]) {
    await expect(group).toHaveText(
      /added once\. With Everything, [^.]* are Wanted\.\s+Episodes wanted/,
    )
    await expect(group.getByText(warning, { exact: true })).toBeVisible()
  }
  await expect(c.getByText(warning)).toHaveCount(0)
  await expect(d.getByText(warning)).toHaveCount(0)
})

test('a Show is placed whole, with a checkbox on each folder under Matched', async ({ page }) => {
  const some = show(1, 'A')
  const none = show(2, 'B')
  await scanned(
    page,
    matched('a2', some, { add: 0, newOnly: true }),
    matched('b2', none, { add: 0, newOnly: true }),
    matched('b1', none, { add: 0, newOnly: true, listed: [listed('x.mkv', 'no_number')] }),
    matched('a1', some, { newOnly: true }),
  )
  const nothing = rows(page, 'Nothing to add')

  await expect(nothing).toHaveText([
    /^\s*B \(2001\)\s+2 folders are matched to this Show\.\s+B \(2001\) from b1\s+2 files\. No Episode to add\.\s+Change Show\s.*not fully used in b1.*B \(2001\) from b2\s+2 files\. No Episode to add\.\s+Change Show\s*$/,
  ])
  await expect(rows(page, 'Matched')).toHaveCount(1)
  await expect(rows(page, 'Matched').getByRole('checkbox')).toHaveCount(2)
  await expect(box(page, 'A (2001) from a1')).toBeChecked()
  await expect(box(page, 'A (2001) from a2')).toBeChecked()
  await expect(nothing.getByRole('checkbox')).toHaveCount(0)
  await expect(nothing.getByRole('combobox')).toHaveCount(0)
  await expect(nothing.getByRole('button')).toHaveText(['Change Show', 'Change Show'])
  await expect(page.getByRole('status')).toHaveText(
    'Scan finished: 2 to save, 0 to check, 2 with nothing to add.',
  )
})

test('clearing the first folder of a Show still saves the second', async ({ page }) => {
  const bodies = await saves(page)
  const a = show(1, 'A')
  await scanned(
    page,
    matched('a2', a, { add: 0, newOnly: true }),
    matched('a1', a, { newOnly: true }),
  )
  await expect(box(page, 'A (2001) from a2')).toBeChecked()
  await box(page, 'A (2001) from a1').uncheck()
  await saveButton(page).click()
  await expect(report(page)).toBeVisible()
  expect(bodies).toEqual([{ folder: 'a2', files: 2, tmdb_id: 1, suggestions: [] }])

  bodies.length = 0
  await button(page).click()
  await expect(review(page)).toBeVisible()
  await saveButton(page).click()
  await expect(report(page)).toBeVisible()
  expect(bodies).toEqual([
    { folder: 'a1', files: 2, tmdb_id: 1, suggestions: [] },
    { folder: 'a2', files: 2, tmdb_id: 1, suggestions: [] },
  ])
})

test('one choice of Episodes wanted is sent with every folder of its Show', async ({ page }) => {
  const bodies = await saves(page)
  const a = show(1, 'A')
  await scanned(page, matched('a1', a), matched('a2', a), matched('b', show(2, 'B')))
  const select = (name: string) => page.getByRole('combobox', { name, exact: true })

  await expect(page.getByRole('combobox')).toHaveCount(2)
  await expect(select('Episodes wanted for B (2001) from b')).toBeVisible()
  await select('Episodes wanted for A (2001)').selectOption('Everything')
  await saveButton(page).click()
  await expect(report(page)).toBeVisible()

  expect(bodies).toEqual([
    { folder: 'a1', files: 2, tmdb_id: 1, new_episodes_only: false, suggestions: [] },
    { folder: 'a2', files: 2, tmdb_id: 1, new_episodes_only: false, suggestions: [] },
    { folder: 'b', files: 2, tmdb_id: 2, new_episodes_only: true, suggestions: [] },
  ])
})

test('two Shows with one label stay apart, the lower TMDB id first', async ({ page }) => {
  await scanned(page, matched('a', show(2, 'Twin')), matched('z', show(1, 'Twin')))

  await expect(rows(page, 'Matched')).toHaveText([
    /^\s*Twin \(2001\) from z\s/,
    /^\s*Twin \(2001\) from a\s/,
  ])
})

test('a new scan selects every folder again with New Episodes only', async ({ page }) => {
  await scanned(page, matched('a', show(1, 'A'), { suggested: [suggestion('a.mkv', 1, 2)] }))
  const chosen = choiceOf(page, 'A (2001)')
  const answered = answerOf(page, 'A (2001) from a')
  await answered.selectOption('Accept')
  await box(page, 'A (2001) from a').uncheck()
  await chosen.selectOption('Everything')
  await expect(box(page, 'A (2001) from a')).not.toBeChecked()
  await expect(chosen.locator('option:checked')).toHaveText('Everything')

  await button(page).click()
  await expect(review(page)).toBeFocused()

  await expect(box(page, 'A (2001) from a')).toBeChecked()
  await expect(chosen.locator('option:checked')).toHaveText('New Episodes only')
  await expect(answered.locator('option:checked')).toHaveText('Not answered')
})

test('Tab goes through a group from its choice to each folder', async ({ page }) => {
  const a = show(1, 'A')
  await scanned(
    page,
    matched('a1', a, {
      listed: [listed('x.mkv', 'no_number')],
      suggested: [suggestion('y.mkv', 1, 2)],
    }),
    matched('a2', a),
  )
  await review(page).focus()

  for (const next of [
    choiceOf(page, 'A (2001)'),
    answerOf(page, 'A (2001)'),
    box(page, 'A (2001) from a1'),
    changeButton(page, 'a1'),
    page.locator('summary').nth(0),
    page.locator('summary').nth(1),
    box(page, 'A (2001) from a2'),
    changeButton(page, 'a2'),
    saveButton(page),
  ]) {
    await page.keyboard.press('Tab')
    await expect(next).toBeFocused()
  }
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

test('a file with another title has its own list and is not called unused', async ({ page }) => {
  const a = show(1, 'A')
  await scanned(
    page,
    matched('a1', a, {
      listed: [
        listed('both.mkv', 'extra', [1]),
        listed('both.mkv', 'other_title', [1]),
        listed('alone.mkv', 'other_title', [2]),
      ],
    }),
    matched('b_show', show(2, 'B'), { listed: [listed('b.mkv', 'other_title', [7])] }),
    matched('c_show', show(3, 'C'), {
      add: 0,
      newOnly: false,
      listed: [listed('c.mkv', 'other_title', [1])],
    }),
  )

  await expect(page.locator('summary')).toHaveText([
    '1 file not fully used in a1',
    '2 files matched by number with another title in a1',
    '1 file matched by number with another title in b_show',
    '1 file matched by number with another title in c_show',
  ])
  const lines = (i: number) => page.locator('details').nth(i).locator('li')
  await expect(lines(0)).toHaveText(['both.mkv: extra file for S01E01.'])
  await expect(lines(1)).toHaveText([
    'both.mkv: matched by number, but its title is not that of S01E01.',
    'alone.mkv: matched by number, but its title is not that of S01E02.',
  ])
  await expect(lines(2)).toHaveText([
    'b.mkv: matched by number, but its title is not that of S01E07.',
  ])
  await expect(lines(3)).toHaveText([
    'c.mkv: matched by number, but its title is not that of S01E01.',
  ])
  await expect(page.locator('details[open]')).toHaveCount(0)
  await expect(rows(page, 'Nothing to add').locator('details')).toHaveCount(1)
})

const suggestionNote =
  'Some files have the title of another Episode than the one they are numbered as. For each Show under Matched, Accept uses the suggested Episodes, and Reject uses the numbers in the file names. With no answer, these files are not saved. After Reject, a file whose number is not on TMDB is not saved either. With Everything, an aired Episode found only in a file that is not saved is Wanted and may be downloaded.'

test('a file with the title of another Episode is listed with the suggested one', async ({
  page,
}) => {
  const group = show(2, 'B')
  await scanned(
    page,
    matched('a', show(1, 'A'), {
      listed: [listed('three.mkv', 'other_title', [4]), listed('four.mkv', 'not_on_tmdb', [11])],
      suggested: [suggestion('two.mkv', 11, 4, false), suggestion('one.mkv', 4, 5)],
    }),
    matched('b1', group, { suggested: [suggestion('b1.mkv', 1, 2)] }),
    matched('b2', group),
    matched('b3', group, { suggested: [suggestion('b3.mkv', 3, 10)] }),
    matched('c', show(3, 'C'), { add: 0, newOnly: true, suggested: [suggestion('c.mkv', 2, 1)] }),
    matched('d', show(4, 'D')),
  )

  await expect(page.locator('summary')).toHaveText([
    '2 files with a suggested Episode in a',
    '1 file not fully used in a',
    '1 file matched by number with another title in a',
    '1 file with a suggested Episode in b1',
    '1 file with a suggested Episode in b3',
    '1 file with a suggested Episode in c',
  ])
  const lines = (i: number) => page.locator('details').nth(i).locator('li')
  await expect(lines(0)).toHaveText([
    'two.mkv: numbered S01E11, which is not on TMDB, suggested S01E04.',
    'one.mkv: numbered S01E04, suggested S01E05.',
  ])
  await expect(lines(3)).toHaveText(['b1.mkv: numbered S01E01, suggested S01E02.'])
  await expect(lines(4)).toHaveText(['b3.mkv: numbered S01E03, suggested S01E10.'])
  await expect(lines(5)).toHaveText(['c.mkv: numbered S01E02, suggested S01E01.'])
  await expect(page.locator('details[open]')).toHaveCount(0)
  await expect(page.getByText(suggestionNote, { exact: true })).toHaveCount(1)
  await expect(answerSelects(page)).toHaveCount(2)
  for (const name of ['A (2001) from a', 'B (2001)']) {
    await expect(answerOf(page, name).locator('option')).toHaveText([
      'Not answered',
      'Accept',
      'Reject',
    ])
    await expect(answerOf(page, name).locator('option:checked')).toHaveText('Not answered')
  }
  const counts = '2 files. 1 Episode will be added to the Library.'
  const one = ' 1 file with a suggested Episode will not be saved.'
  await expect(page.getByText(/^\d+ files?\. /)).toHaveText([
    `${counts} 2 files with a suggested Episode will not be saved.`,
    `${counts}${one}`,
    counts,
    `${counts}${one}`,
    counts,
    `2 files. No Episode to add.${one}`,
  ])
  await expect(page.getByRole('status')).toHaveText(
    'Scan finished: 5 to save, 0 to check, 1 with nothing to add. 5 files with a suggested Episode will not be saved.',
  )
})

test('a suggestion under Nothing to add is listed without the paragraph', async ({ page }) => {
  await scanned(
    page,
    matched('a', show(1, 'A')),
    matched('c', show(3, 'C'), { add: 0, newOnly: true, suggested: [suggestion('c.mkv', 2, 1)] }),
  )

  await expect(page.getByText(suggestionNote, { exact: true })).toHaveCount(0)
  await expect(page.locator('summary')).toHaveText(['1 file with a suggested Episode in c'])
  await expect(rows(page, 'Nothing to add').getByRole('combobox')).toHaveCount(0)
})

test('a Show whose only news is a suggestion is under Matched while an answer can add an Episode', async ({
  page,
}) => {
  const adds = (accepted: number, rejected: number) => ({
    accepted: { episodes_to_add: accepted, listed: [] },
    rejected: { episodes_to_add: rejected, listed: [] },
  })
  const only = (folder: string, s: ReturnType<typeof show>, o: Options) =>
    matched(folder, s, { add: 0, newOnly: true, ...o })
  const suggesting = (folder: string) => [suggestion(`${folder}.mkv`, 1, 2)]
  const d = show(4, 'D')
  await scanned(
    page,
    only('a', show(1, 'A'), { suggested: suggesting('a'), answers: adds(1, 0) }),
    only('b', show(2, 'B'), { suggested: suggesting('b'), answers: adds(0, 1) }),
    only('c', show(3, 'C'), { suggested: suggesting('c'), answers: adds(0, 0) }),
    only('d1', d, { suggested: suggesting('d1'), answers: adds(0, 0) }),
    only('d2', d, { answers: adds(1, 0) }),
  )
  const three = [/A \(2001\) from a/, /B \(2001\) from b/, /D \(2001\)/]
  await expect(rows(page, 'Matched')).toHaveText(three)
  await expect(rows(page, 'Nothing to add')).toHaveText([/C \(2001\) from c/])
  await expect(rows(page, 'Nothing to add').locator('summary')).toHaveText(
    '1 file with a suggested Episode in c',
  )
  await expect(rows(page, 'Nothing to add').getByRole('combobox')).toHaveCount(0)
  await expect(page.getByRole('status')).toHaveText(
    'Scan finished: 4 to save, 0 to check, 1 with nothing to add. 4 files with a suggested Episode will not be saved.',
  )
  const counts = rows(page, 'Matched')
    .nth(0)
    .getByText(/^\d+ files?\. /)
  const unanswered =
    '2 files. No Episode will be added to the Library. 1 file with a suggested Episode will not be saved.'
  const select = answerOf(page, 'A (2001) from a')
  await expect(counts).toHaveText(unanswered)
  await expect(select.locator('option:checked')).toHaveText('Not answered')

  for (const [option, says] of [
    ['Accept', '2 files. 1 Episode will be added to the Library.'],
    ['Reject', '2 files. No Episode will be added to the Library.'],
    ['Not answered', unanswered],
  ]) {
    await select.selectOption(option)
    await expect(counts).toHaveText(says)
    await expect(rows(page, 'Matched')).toHaveText(three)
  }
})

test('an answer changes the counts and lists of every folder of its Show, and sends nothing', async ({
  page,
}) => {
  const b = show(2, 'B')
  const of = (episodes_to_add: number, ...lines: ReturnType<typeof listed>[]) => ({
    episodes_to_add,
    listed: lines,
  })
  const folder = (name: string, s: typeof b, none: Outcome, accepted: Outcome, rejected: Outcome) =>
    matched(name, s, {
      add: none.episodes_to_add,
      listed: none.listed,
      suggested: name === 'b2' ? [] : [suggestion(`${name}s.mkv`, 1, 2)],
      answers: { accepted, rejected },
    })
  const title = (path: string, number: number) => listed(path, 'other_title', [number])
  await scanned(
    page,
    folder(
      'b1',
      b,
      of(5, listed('n.mkv', 'no_number')),
      of(6, listed('a.mkv', 'extra', [1])),
      of(7, listed('r.mkv', 'not_on_tmdb', [11])),
    ),
    folder('b2', b, of(2), of(1, listed('e.mkv', 'extra', [2])), of(3)),
    folder('b3', b, of(8, title('t.mkv', 3)), of(9), of(10, title('t.mkv', 3), title('u.mkv', 4))),
    folder('c', show(3, 'C'), of(4), of(11, title('c.mkv', 1)), of(12)),
  )
  const sent: string[] = []
  page.on('request', (r) => sent.push(r.url()))
  for (const checkbox of await page.getByRole('checkbox').all()) await checkbox.uncheck()
  await saveButton(page).click()
  await expect(page.getByRole('alert')).toHaveText('Select at least one Show.')

  const counts = (n: number) => `2 files. ${String(n)} Episodes will be added to the Library.`
  const one = '2 files. 1 Episode will be added to the Library.'
  const held = ' 1 file with a suggested Episode will not be saved.'
  const suggested = (name: string) => `1 file with a suggested Episode in ${name}`
  const line = (name: string) => `${name}s.mkv: numbered S01E01, suggested S01E02.`
  const titled = (path: string, n: number) =>
    `${path}: matched by number, but its title is not that of S01E0${String(n)}.`
  const unanswered = {
    option: 'Not answered',
    says: 'not answered',
    counts: [`${counts(5)}${held}`, counts(2), `${counts(8)}${held}`, `${counts(4)}${held}`],
    summaries: [
      suggested('b1'),
      '1 file not fully used in b1',
      suggested('b3'),
      '1 file matched by number with another title in b3',
      suggested('c'),
    ],
    lines: [
      line('b1'),
      'n.mkv: no season and Episode number.',
      line('b3'),
      titled('t.mkv', 3),
      line('c'),
    ],
  }
  const states = [
    {
      option: 'Accept',
      says: 'accepted',
      counts: [counts(6), one, counts(9), `${counts(4)}${held}`],
      summaries: [
        suggested('b1'),
        '1 file not fully used in b1',
        '1 file not fully used in b2',
        suggested('b3'),
        suggested('c'),
      ],
      lines: [
        line('b1'),
        'a.mkv: extra file for S01E01.',
        'e.mkv: extra file for S01E02.',
        line('b3'),
        line('c'),
      ],
    },
    {
      option: 'Reject',
      says: 'rejected',
      counts: [counts(7), counts(3), counts(10), `${counts(4)}${held}`],
      summaries: [
        suggested('b1'),
        '1 file not fully used in b1',
        suggested('b3'),
        '2 files matched by number with another title in b3',
        suggested('c'),
      ],
      lines: [
        line('b1'),
        'r.mkv: S01E11 is not on TMDB.',
        line('b3'),
        titled('t.mkv', 3),
        titled('u.mkv', 4),
        line('c'),
      ],
    },
    unanswered,
  ]
  const select = answerOf(page, 'B (2001)')
  for (const state of states) {
    await select.focus()
    await select.selectOption(state.option)
    await expect(page.getByText(/^\d+ files?\. /)).toHaveText(state.counts)
    await expect(page.locator('summary')).toHaveText(state.summaries)
    await expect(page.locator('details li')).toHaveText(state.lines)
    await expect(page.getByRole('status')).toHaveText(
      `Suggested Episodes ${state.says} for B (2001). The counts are updated.`,
    )
    await expect(page.getByRole('alert')).toHaveCount(0)
    await expect(select).toBeFocused()
  }
  expect(sent).toEqual([])
})

test('the save sends the answer of each Show with its suggestions', async ({ page }) => {
  const bodies = await saves(page, saved(1, true, 1))
  const suggested = [suggestion('x.mkv', 1, 2)]
  const b = show(2, 'B')
  await scanned(
    page,
    matched('a', show(1, 'A'), { suggested }),
    matched('b1', b),
    matched('b2', b, { suggested }),
    matched('c', show(3, 'C'), { suggested }),
    matched('d', show(4, 'D')),
  )
  await answerOf(page, 'A (2001) from a').selectOption('Accept')
  await answerOf(page, 'B (2001)').selectOption('Reject')
  await saveButton(page).click()
  await expect(report(page)).toBeVisible()

  const sent = { files: 2, new_episodes_only: true }
  expect(bodies).toEqual([
    { folder: 'a', tmdb_id: 1, ...sent, suggestions: suggested, accept_suggestions: true },
    { folder: 'b1', tmdb_id: 2, ...sent, suggestions: [], accept_suggestions: false },
    { folder: 'b2', tmdb_id: 2, ...sent, suggestions: suggested, accept_suggestions: false },
    { folder: 'c', tmdb_id: 3, ...sent, suggestions: suggested },
    { folder: 'd', tmdb_id: 4, ...sent, suggestions: [] },
  ])
  expect(bodies.map((body) => 'accept_suggestions' in body)).toEqual([
    true,
    true,
    true,
    false,
    false,
  ])
  await expect(rows(page, 'Saved').first()).toHaveText(
    'A (2001) from a: 1 Episode added to the Library. Episodes wanted: New Episodes only. 1 file with a suggested Episode was not saved. Scan again to review.',
  )
})

test('a choice of Show clears the answers of the Shows read again', async ({ page }) => {
  const bodies = await saves(page)
  const a = show(1, 'A')
  const suggesting = (folder: string, s: typeof a) =>
    matched(folder, s, {
      suggested: [suggestion(`${folder}.mkv`, 1, 2)],
      answers: {
        accepted: { episodes_to_add: 2, listed: [] },
        rejected: { episodes_to_add: 3, listed: [] },
      },
    })
  await previews(
    page,
    (route) => route.fulfill({ status: 500 }),
    answer(suggesting('a1', harbour), suggesting('h1', harbour)),
    answer(suggesting('a2', a), suggesting('a3', a)),
    answer(matched('a1', harbour), matched('a2', harbour), matched('h1', harbour)),
    answer(matched('a3', a)),
  )
  await searches(page, found(harbour), found(harbour), found(harbour))
  await scanned(
    page,
    suggesting('a1', a),
    suggesting('a2', a),
    suggesting('a3', a),
    suggesting('h1', harbour),
  )
  const ofA = answerOf(page, 'A (2001)')
  const counts = page.getByText(/^\d+ files?\. /)
  const cleared = (name: string) =>
    ` The answer for ${name} is cleared, because its files were read again.`
  const change = async (folder: string) => {
    await changeButton(page, folder).click()
    await resultButton(page, harbourName, folder).click()
  }
  await ofA.selectOption('Accept')
  await answerOf(page, `${harbourName} from h1`).selectOption('Reject')

  await change('a1')
  await expect(picker(page, 'a1').getByRole('alert')).toHaveText(notRead)
  await page.keyboard.press('Escape')
  await expect(ofA.locator('option:checked')).toHaveText('Accept')
  await expect(answerOf(page, `${harbourName} from h1`).locator('option:checked')).toHaveText(
    'Reject',
  )
  await expect(counts).toHaveText([/ 2 Episodes/, / 2 Episodes/, / 2 Episodes/, / 3 Episodes/])

  await change('a1')
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(page.getByRole('status')).toHaveText(
    `a1 is matched to ${harbourName}. 2 files. 1 Episode will be added to the Library. 1 file with a suggested Episode will not be saved. 2 folders are matched to this Show.${cleared(harbourName)}${cleared('A (2001)')}`,
  )
  await expect(ofA.locator('option:checked')).toHaveText('Not answered')
  await expect(answerOf(page, harbourName).locator('option:checked')).toHaveText('Not answered')

  await ofA.selectOption('Accept')
  await answerOf(page, harbourName).selectOption('Reject')
  await change('a2')
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(page.getByRole('status')).toHaveText(
    `a2 is matched to ${harbourName}. 2 files. 1 Episode will be added to the Library. 3 folders are matched to this Show.`,
  )
  await expect(answerSelects(page)).toHaveCount(0)
  await saveButton(page).click()
  await expect(report(page)).toBeVisible()
  expect(bodies.map((body) => 'accept_suggestions' in body)).toEqual([false, false, false, false])
})

test('a long list of files stays closed until the keyboard opens it', async ({ page }) => {
  const files = Array.from({ length: 5000 }, (_, i) =>
    listed(`file ${String(i + 1)}.mkv`, 'other_title', [1]),
  )
  await scanned(page, matched('big', show(1, 'Big'), { listed: files }))
  const last = page.getByText(
    'file 5000.mkv: matched by number, but its title is not that of S01E01.',
  )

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
  await expect(page.getByText('None.', { exact: true })).toHaveCount(2)
  await expect(page.getByText('These folders are not saved.')).toHaveCount(0)
  await expect(page.getByRole('status')).toHaveText(
    'Scan finished: 0 to save, 0 to check, 0 with nothing to add.',
  )
})

test('a failed scan shows one alert and the next scan works', async ({ page }) => {
  const good = matched('a', show(1, 'A'), { listed: [listed('x.mkv', 'extra', [1])] })
  const unmatched = toCheck('b', 'no_match')
  const other = suggestion('x.mkv', 1, 2)
  const outcome = { episodes_to_add: 1, listed: [] }
  const answers = { accepted: outcome, rejected: outcome }
  const suggesting = (item: object) =>
    answer({ ...good, match: { ...good.match, suggested: [item], answers } })
  const answered = (given: unknown) =>
    answer({ ...good, match: { ...good.match, suggested: [other], answers: given } })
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
    ['save-only reason', status(409, 'fewer_files'), failed],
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
    [
      'another title with no Episode',
      answer({ ...good, match: { ...good.match, listed: [listed('x', 'other_title')] } }),
      failed,
    ],
    [
      'no suggested files',
      answer({ ...good, match: { ...good.match, suggested: undefined } }),
      failed,
    ],
    ['suggestion with on_tmdb as text', suggesting({ ...other, on_tmdb: 'false' }), failed],
    ['suggestion without its number', suggesting({ ...other, number: null }), failed],
    ['suggestion without the other Episode', suggesting({ ...other, suggested: null }), failed],
    ['suggestion with a number as path', suggesting({ ...other, path: 42 }), failed],
    ['no answers', answer({ ...good, match: { ...good.match, answers: undefined } }), failed],
    ['suggestion with null answers', answered(null), failed],
    ['no accepted outcome', answered({ ...answers, accepted: null }), failed],
    [
      'rejected with a listed file without Episodes',
      answered({
        ...answers,
        rejected: { ...outcome, listed: [{ path: 'x', reason: 'extra', more: 0 }] },
      }),
      failed,
    ],
    ['no match without a count', answer(toCheck('b', 'no_match', null)), failed],
    ['unreadable with a count', answer(toCheck('b', 'unreadable', 6)), failed],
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

test('the selected rows are sent in page order, with the choice only for a new Show', async ({
  page,
}) => {
  const bodies = await saves(page)
  await scanned(
    page,
    matched('a', show(1, 'A')),
    matched('b', show(2, 'B'), { files: 7 }),
    matched('c', show(3, 'C')),
    matched('d', show(4, 'D'), { newOnly: true }),
    matched('e', show(5, 'E'), { newOnly: false }),
  )
  for (const name of ['A', 'B', 'C', 'D', 'E'])
    await expect(box(page, `${name} (2001) from ${name.toLowerCase()}`)).toBeChecked()
  await expect(choiceOf(page, 'A (2001)').locator('option:checked')).toHaveText('New Episodes only')
  await expect(rows(page, 'Matched').nth(3)).toContainText(
    'Already subscribed. It keeps its choice: New Episodes only.',
  )
  await expect(rows(page, 'Matched').nth(4)).toContainText(
    'Already subscribed. It keeps its choice: Everything.',
  )
  await expect(page.getByRole('combobox')).toHaveCount(3)

  await choiceOf(page, 'B (2001)').selectOption('Everything')
  await box(page, 'C (2001) from c').uncheck()
  await box(page, 'E (2001) from e').uncheck()
  await saveButton(page).click()
  await expect(report(page)).toBeVisible()

  expect('new_episodes_only' in (bodies.at(-1) ?? {})).toBe(false)
  expect(bodies).toEqual([
    { folder: 'a', files: 2, tmdb_id: 1, new_episodes_only: true, suggestions: [] },
    { folder: 'b', files: 7, tmdb_id: 2, new_episodes_only: false, suggestions: [] },
    { folder: 'd', files: 2, tmdb_id: 4, suggestions: [] },
  ])
})

test('rows are saved one at a time and nothing else can start meanwhile', async ({ page }) => {
  const first = held()
  const second = held()
  const bodies = await saves(page, first.answer, second.answer)
  let scans = 0
  page.on('request', (r) => {
    if (isScan(new URL(r.url()))) scans++
  })
  await scanned(
    page,
    matched('a', show(1, 'A')),
    matched('b', show(2, 'B')),
    matched('c', show(3, 'C')),
  )
  await saveButton(page).click()
  await first.heldHit
  await page.waitForTimeout(250)
  expect(bodies).toHaveLength(1)
  await expect(page.getByRole('status')).toHaveText('Saving 1 of 3: A (2001).')
  await expect(box(page, 'A (2001) from a')).toBeDisabled()
  await expect(choiceOf(page, 'A (2001)')).toBeDisabled()
  await expect(saveButton(page)).toBeFocused()

  for (const [other, count] of [
    [saveButton(page), () => bodies.length],
    [button(page), () => scans],
  ] as const) {
    await other.click({ force: true })
    await other.press('Enter')
    await page.waitForTimeout(250)
    expect(count()).toBe(1)
    await expect(other).toHaveAttribute('aria-disabled', 'true')
  }

  first.release()
  await second.heldHit
  await expect(page.getByRole('status')).toHaveText('Saving 2 of 3: B (2001).')
  second.release()
  await expect(report(page)).toBeFocused()
  expect(bodies).toHaveLength(3)
})

test('the report says what the server answered, and a new scan removes it', async ({ page }) => {
  await saves(
    page,
    saved(0, false, 1),
    (route) => route.fulfill({ status: 409, json: { error: 'x', reason: 'unreadable' } }),
    saved(1, true, 2),
    saved(2),
  )
  await scanned(
    page,
    matched('a', show(1, 'A')),
    matched('b', show(2, 'B')),
    matched('c', show(3, 'C')),
    matched('d', show(4, 'D')),
  )
  await saveButton(page).click()

  await expect(rows(page, 'Saved')).toHaveText([
    'A (2001) from a: No Episodes added to the Library. Episodes wanted: Everything. 1 file with a suggested Episode was not saved. Scan again to review.',
    'C (2001) from c: 1 Episode added to the Library. Episodes wanted: New Episodes only. 2 files with a suggested Episode were not saved. Scan again to review.',
    'D (2001) from d: 2 Episodes added to the Library. Episodes wanted: New Episodes only.',
  ])
  await expect(rows(page, 'Not saved')).toHaveText([
    'B (2001) from b: The TV Library folder cannot be read. Check its permissions and that its disk is mounted, then scan again.',
  ])
  await expect(page.locator('h3')).toHaveText(['Not saved', 'Saved'])
  await expect(page.getByText('Wanted Episodes wait for the usual periodic search.')).toBeVisible()
  await expect(page.getByRole('status')).toHaveText('Finished: 3 saved, 1 not saved.')
  await expect(report(page)).toBeFocused()
  await expect(review(page)).toHaveCount(0)

  await button(page).click()
  await expect(review(page)).toBeFocused()
  await expect(report(page)).toHaveCount(0)
})

test('each refused or unreadable save says why', async ({ page }) => {
  const refused =
    (reason?: string): Answer =>
    (route) =>
      route.fulfill({ status: 409, json: { error: 'x', reason } })
  const body =
    (status: number, text: string): Answer =>
    (route) =>
      route.fulfill({ status, body: text })
  const outcomes: [Answer, string][] = [
    [refused('folder_missing'), 'Its folder is no longer there. Scan again.'],
    [refused('match_changed'), 'Its folder no longer matches this Show. Scan again.'],
    [refused('folder_unreadable'), 'Its folder cannot be read. Scan again.'],
    [refused('fewer_files'), 'Its folder has fewer files than this page showed. Scan again.'],
    [refused('not_subscribed'), 'Someone unsubscribed from it since the scan. Scan again.'],
    [refused('constructor'), 'constructor'],
    [
      refused('missing'),
      'The TV Library folder is missing. Check that its disk is mounted, then scan again.',
    ],
    [
      refused('unreadable'),
      'The TV Library folder cannot be read. Check its permissions and that its disk is mounted, then scan again.',
    ],
    [refused(), noAnswer],
    [body(409, '<html>'), noAnswer],
    [body(404, '{"error":"x"}'), 'TMDB no longer knows this Show. Scan again and choose another.'],
    [body(502, ''), 'TMDB is not responding. Try again later.'],
    [body(500, ''), noAnswer],
    [(route) => route.abort(), noAnswer],
    [body(200, '<html>'), noAnswer],
    [body(200, '{"new_episodes_only":true,"undecided":0}'), noAnswer],
    [body(200, '{"episodes_added":1,"undecided":0}'), noAnswer],
    [body(200, '{"episodes_added":1,"new_episodes_only":true}'), noAnswer],
  ]
  const id = (i: number) => String(i + 10)
  await saves(page, ...outcomes.map(([outcome]) => outcome))
  await scanned(page, ...outcomes.map((_, i) => matched(id(i), show(i, `S${id(i)}`))))
  await saveButton(page).click()

  await expect(rows(page, 'Not saved')).toHaveText(
    outcomes.map(([, text], i) => `S${id(i)} (2001) from ${id(i)}: ${text}`),
  )
  await expect(page.getByText('None.', { exact: true })).toHaveCount(1)
  await expect(page.getByRole('status')).toHaveText('Finished: 0 saved, 18 not saved.')
})

test('a forbidden save stops the run and lists the rows not sent', async ({ page }) => {
  const bodies = await saves(page, saved(), (route) => route.fulfill({ status: 403 }))
  await scanned(
    page,
    matched('a', show(1, 'A')),
    matched('b', show(2, 'B')),
    matched('c', show(3, 'C')),
  )
  await saveButton(page).click()
  await expect(report(page)).toBeFocused()

  expect(bodies).toHaveLength(2)
  await expect(rows(page, 'Not saved')).toHaveText([
    `B (2001) from b: ${adminOnly}`,
    `C (2001) from c: ${adminOnly}`,
  ])
  await expect(page.getByRole('status')).toHaveText('Finished: 1 saved, 2 not saved.')
})

test('a folder not saved is warned about only when a sibling was saved with Everything', async ({
  page,
}) => {
  const refused: Answer = (route) =>
    route.fulfill({ status: 409, json: { error: 'x', reason: 'fewer_files' } })
  const reason = 'Its folder has fewer files than this page showed. Scan again.'
  const [a, b, c, d, e] = ['A', 'B', 'C', 'D', 'E'].map((title, i) => show(i, title))
  await saves(
    page,
    ...[refused, saved(1, false)],
    ...[saved(1, false), refused],
    ...[saved(1, true), refused],
    ...[refused, refused],
    refused,
  )
  // The review shows the opposite of what A, B and C answer.
  await scanned(
    page,
    matched('a1', a, { newOnly: true }),
    matched('a2', a, { newOnly: true }),
    matched('b1', b, { newOnly: true }),
    matched('b2', b, { newOnly: true }),
    matched('c1', c, { newOnly: false }),
    matched('c2', c, { newOnly: false }),
    matched('d1', d, { newOnly: false }),
    matched('d2', d, { newOnly: false }),
    matched('e', e),
  )
  await saveButton(page).click()

  await expect(rows(page, 'Not saved')).toHaveText([
    `A (2001) from a1: ${reason} ${siblingWarning}`,
    `B (2001) from b2: ${reason} ${siblingWarning}`,
    `C (2001) from c2: ${reason}`,
    `D (2001) from d1: ${reason}`,
    `D (2001) from d2: ${reason}`,
    `E (2001) from e: ${reason}`,
  ])
  await expect(rows(page, 'Saved')).toHaveText([
    'A (2001) from a2: 1 Episode added to the Library. Episodes wanted: Everything.',
    'B (2001) from b1: 1 Episode added to the Library. Episodes wanted: Everything.',
    'C (2001) from c1: 1 Episode added to the Library. Episodes wanted: New Episodes only.',
  ])
  await expect(page.getByRole('status')).toHaveText('Finished: 3 saved, 6 not saved.')
})

test('a sibling without a readable answer is warned about too', async ({ page }) => {
  const a = show(1, 'A')
  await saves(
    page,
    saved(1, false),
    (route) => route.abort(),
    (route) => route.fulfill({ body: '<html>' }),
  )
  await scanned(page, matched('a1', a), matched('a2', a), matched('a3', a))
  await saveButton(page).click()

  await expect(rows(page, 'Not saved')).toHaveText([
    `A (2001) from a2: ${noAnswer} ${siblingWarning}`,
    `A (2001) from a3: ${noAnswer} ${siblingWarning}`,
  ])
})

test('a sibling not sent after a forbidden save is warned about too', async ({ page }) => {
  const a = show(1, 'A')
  const bodies = await saves(page, saved(1, false), (route) => route.fulfill({ status: 403 }))
  await scanned(
    page,
    matched('a1', a),
    matched('a2', a),
    matched('a3', a),
    matched('b', show(2, 'B')),
  )
  await saveButton(page).click()

  await expect(rows(page, 'Not saved')).toHaveText([
    `A (2001) from a2: ${adminOnly} ${siblingWarning}`,
    `A (2001) from a3: ${adminOnly} ${siblingWarning}`,
    `B (2001) from b: ${adminOnly}`,
  ])
  expect(bodies).toHaveLength(2)
})

test('an expired session stops the save run at once', async ({ page }) => {
  const bodies = await saves(page, (route) => route.fulfill({ status: 401 }))
  await scanned(page, matched('a', show(1, 'A')), matched('b', show(2, 'B')))
  // The page stays alive while its navigation is held, so a second save would be seen.
  const signIn = hold()
  await page.route(
    (url) => url.pathname === '/sign-in',
    async (route) => {
      signIn.hit()
      await signIn.released
      await route.continue()
    },
  )
  // A click and a wait run in the page can both hang while the navigation they meet is held.
  await saveButton(page).dispatchEvent('click')
  await signIn.heldHit
  await new Promise((resolve) => setTimeout(resolve, 250))
  expect(bodies).toHaveLength(1)

  signIn.release()
  await expect(page).toHaveURL(/\/sign-in$/)
})

test('saving with nothing selected sends nothing and says so', async ({ page }) => {
  const bodies = await saves(page)
  await scanned(page, matched('a', show(1, 'A')), matched('b', show(2, 'B')))
  await box(page, 'A (2001) from a').uncheck()
  await box(page, 'B (2001) from b').uncheck()
  await saveButton(page).click()

  await expect(page.getByRole('alert')).toHaveText('Select at least one Show.')
  await expect(page.getByRole('status')).toHaveText('')
  await expect(saveButton(page)).toBeFocused()
  expect(bodies).toEqual([])

  await page.getByRole('alert').evaluate((el: { setAttribute(n: string, v: string): void }) => {
    el.setAttribute('data-old', '')
  })
  await saveButton(page).click()
  await expect(page.getByRole('alert')).toHaveText('Select at least one Show.')
  await expect(page.getByRole('alert')).not.toHaveAttribute('data-old')

  await box(page, 'B (2001) from b').check()
  await saveButton(page).click()
  await expect(page.getByRole('status')).toHaveText('Finished: 1 saved.')
  await expect(page.getByRole('alert')).toHaveCount(0)
})

test('with no matched folder there is nothing to save', async ({ page }) => {
  await scanned(
    page,
    matched('a', show(1, 'A'), { add: 0, newOnly: true }),
    toCheck('b', 'no_match'),
  )

  await expect(page.locator('h3')).toHaveText(['To check', 'Nothing to add'])
  await expect(page.getByText('Nothing to save.')).toBeVisible()
  await expect(page.locator('fieldset')).toHaveCount(0)
  await expect(saveButton(page)).toHaveCount(0)
  await expect(page.getByText('Nothing is saved until')).toHaveCount(0)
  await expect(page.getByText('With New Episodes only')).toHaveCount(0)
})

test('100 folders are chosen and saved by keyboard, with the progress in view', async ({
  page,
}) => {
  test.slow()
  const files = Array.from({ length: 5000 }, (_, i) => listed(`${String(i)}.mkv`, 'no_number'))
  const first = held()
  const bodies = await saves(page, first.answer)
  await scanned(
    page,
    ...Array.from({ length: 100 }, (_, i) => {
      const n = String(i + 100)
      return matched(n, show(i, `S${n}`), { listed: i === 0 ? files : [] })
    }),
  )
  const boxes = page.locator('input[type=checkbox]')
  const selects = page.locator('select')
  const clickEveryBox = 'document.querySelectorAll("input[type=checkbox]").forEach(b => b.click())'
  await page.evaluate(clickEveryBox)
  await saveButton(page).click()
  await expect(page.getByRole('alert')).toBeInViewport()
  await page.evaluate(clickEveryBox)

  await review(page).focus()
  for (let i = 0; i < 100; i++) {
    await page.keyboard.press('Tab')
    await expect(boxes.nth(i)).toBeFocused()
    if (i === 1) await page.keyboard.press('Space')
    await page.keyboard.press('Tab')
    await expect(selects.nth(i)).toBeFocused()
    if (i === 2) await page.keyboard.press('e')
    await page.keyboard.press('Tab')
    await expect(changeButton(page, String(i + 100))).toBeFocused()
    if (i === 0) {
      await page.keyboard.press('Tab')
      await expect(page.locator('summary')).toBeFocused()
    }
  }
  await page.keyboard.press('Tab')
  await expect(saveButton(page)).toBeFocused()
  await page.keyboard.press('Enter')
  await first.heldHit
  await expect(page.getByRole('status')).toBeInViewport()
  first.release()

  await expect(page.getByRole('status')).toHaveText('Finished: 99 saved.', { timeout: 30_000 })
  await expect(rows(page, 'Saved')).toHaveCount(99)
  expect(bodies).toHaveLength(99)
  expect(bodies[1]).toMatchObject({ folder: '102', new_episodes_only: false })
})

test('Choose a Show searches the title of the folder at once, used by keyboard', async ({
  page,
}) => {
  const queries = await searches(page)
  await scanned(page, toCheck('night_ferry', 'no_match'))
  expect(queries).toEqual([])
  await chooseButton(page).click()
  const dialog = picker(page)

  await expect(dialog).toBeVisible()
  await expect(dialog.locator('p:not([role])')).toHaveText([
    '6 files.',
    'TMDB answers with 20 Shows at most. If yours is not listed, search for its full title.',
  ])
  await expect(field(page)).toBeFocused()
  await expect(field(page)).toHaveValue('night ferry')
  await expect(dialog.getByRole('status')).toHaveText('No Shows match "night ferry".')
  await expect(dialog.getByRole('alert')).toHaveCount(0)
  await expect(dialog.getByRole('listitem')).toHaveCount(0)
  expect(queries).toEqual(['night ferry'])

  await page.keyboard.press('Tab')
  await expect(dialog.getByRole('button', { name: 'Search', exact: true })).toBeFocused()
  await page.keyboard.press('Tab')
  await expect(dialog.getByRole('button', { name: 'Cancel' })).toBeFocused()
  await searchFor(page, 'Night Ferry')
  await expect(dialog.getByRole('status')).toHaveText('No Shows match "Night Ferry".')
  expect(queries).toEqual(['night ferry', 'Night Ferry'])
})

test('Escape and Cancel close the dialog and give the focus back to its button', async ({
  page,
}) => {
  await searches(page)
  await scanned(page, toCheck('amber', 'no_match'), toCheck('night_ferry', 'no_match'))
  const texts = await rows(page, 'To check').allTextContents()

  // Like a click in Safari, this one does not focus the button.
  await chooseButton(page).dispatchEvent('click')
  await picker(page).getByLabel('Show name').fill('ferry')
  await expect(picker(page)).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(picker(page)).toHaveCount(0)
  await expect(chooseButton(page)).toBeFocused()

  await chooseButton(page).click()
  await picker(page).getByRole('button', { name: 'Cancel' }).click()
  await expect(picker(page)).toHaveCount(0)
  await expect(chooseButton(page)).toBeFocused()
  expect(await rows(page, 'To check').allTextContents()).toEqual(texts)
})

test('the results of a search replace the earlier ones', async ({ page }) => {
  await page.route('**/posters/ok.png', (route) =>
    route.fulfill({ body: png, contentType: 'image/png' }),
  )
  const queries = await searches(
    page,
    found(),
    found(show(1, 'Harbour Lights', 2019)),
    found(show(3, 'Night', 2020, '/posters/ok.png'), show(2, 'Ferry', null, '/posters/ok.png')),
  )
  await scanned(page, toCheck('night_ferry', 'no_match'))
  await chooseButton(page).click()
  const results = picker(page).getByRole('listitem')
  await expect(results).toHaveCount(0)

  await searchFor(page, 'Harbour Lights')
  await expect(results).toHaveText(['Harbour Lights (2019) Choose'])
  await searchFor(page, 'Night & Ferry')
  await expect(results).toHaveText(['Night (2020) Choose', 'Ferry Choose'])
  await expect(results.locator('img')).toHaveCount(2)
  expect(queries).toEqual(['night ferry', 'Harbour Lights', 'Night & Ferry'])
})

test('a search in progress removes the last answer and can be sent again', async ({ page }) => {
  const first = held(found(show(1, 'A')))
  const second = held()
  const queries = await searches(
    page,
    (route) => route.fulfill({ status: 500 }),
    first.answer,
    second.answer,
  )
  await scanned(page, toCheck('night_ferry', 'no_match'))
  await chooseButton(page).click()
  const dialog = picker(page)
  const search = dialog.getByRole('button', { name: 'Search', exact: true })
  await expect(dialog.getByRole('alert')).toBeVisible()

  await search.click()
  await first.heldHit
  await expect(dialog.getByRole('status')).toHaveText('Searching…')
  await expect(dialog.getByRole('alert')).toHaveCount(0)
  first.release()
  await expect(dialog.getByRole('listitem')).toHaveCount(1)

  await search.click()
  await second.heldHit
  await expect(dialog.getByRole('listitem')).toHaveCount(0)
  await expect(dialog.getByRole('status')).toHaveText('Searching…')
  await expect(field(page)).toBeEditable()
  await search.click()
  await expect.poll(() => queries.length).toBe(4)
})

test('only the answer to the latest search is shown', async ({ page }) => {
  const older = held(found(show(1, 'Older')))
  await searches(page, older.answer, found(show(2, 'Newer')))
  await scanned(page, toCheck('night_ferry', 'no_match'))
  await chooseButton(page).click()
  await older.heldHit
  await searchFor(page, 'newer')
  const results = picker(page).getByRole('listitem')
  await expect(results).toHaveText(['Newer (2001) Choose'])

  await releaseAndSettle(page, '/api/shows', older.release)
  await expect(results).toHaveText(['Newer (2001) Choose'])
})

test('a dialog opened after a cancelled search shows only its own answer', async ({ page }) => {
  const slow = held(found(show(1, 'A')))
  await searches(page, slow.answer, found(show(2, 'B')))
  await scanned(page, toCheck('amber', 'no_match'), toCheck('night_ferry', 'no_match'))
  await chooseButton(page, 'amber').click()
  await slow.heldHit
  await picker(page, 'amber').getByRole('button', { name: 'Cancel' }).click()
  await chooseButton(page).click()

  const own = async () => {
    await expect(picker(page).getByRole('listitem')).toHaveText(['B (2001) Choose'])
    await expect(picker(page).getByRole('status')).toHaveText('1 Show found.')
  }
  await own()
  await releaseAndSettle(page, '/api/shows', slow.release)
  await own()
})

test('a dialog opened before the last one reports its close stays open', async ({ page }) => {
  await searches(page)
  await scanned(page, toCheck('amber', 'no_match'), toCheck('night_ferry', 'no_match'))
  // Both clicks run in one task, so the close event of the first dialog comes after the second.
  const cancelThenSearch = (folder: string) =>
    page.evaluate(`
      document.querySelector('dialog button[type="button"]')?.click()
      document.querySelector('[aria-label="Choose a Show for ${folder}"]')?.click()
    `)
  await chooseButton(page, 'amber').click()

  for (const row of ['another row', 'the same row']) {
    await cancelThenSearch('night_ferry')
    await page.waitForTimeout(250)
    await expect(picker(page), row).toBeVisible()
  }
})

test('the status counts the Shows, or names the title that found none', async ({ page }) => {
  const none = held(found())
  await searches(
    page,
    found(show(1, 'A'), show(2, 'B'), show(3, 'C')),
    found(show(1, 'A')),
    none.answer,
  )
  await scanned(page, toCheck('night_ferry', 'no_match'))
  await chooseButton(page).click()
  const status = picker(page).getByRole('status')

  await expect(status).toHaveText('3 Shows found.')
  await searchFor(page, 'a')
  await expect(status).toHaveText('1 Show found.')
  await searchFor(page, 'sent title')
  await none.heldHit
  await field(page).fill('edited since')
  none.release()
  await expect(status).toHaveText('No Shows match "sent title".')
})

test('a failed search says why until the next search', async ({ page }) => {
  const somethingWrong = 'Something went wrong. Try again.'
  const cases: [string, Answer, string][] = [
    ['   ', (route) => route.fulfill({ status: 400 }), 'Enter a show name.'],
    ['a', (route) => route.fulfill({ status: 502 }), 'TMDB is not responding. Try again later.'],
    ['a', (route) => route.fulfill({ status: 500 }), somethingWrong],
    ['a', (route) => route.abort(), somethingWrong],
    ['a', (route) => route.fulfill({ body: 'not json' }), somethingWrong],
    ['a', found({ tmdb_id: 1, title: 'A' }), somethingWrong],
  ]
  const ok = found(show(1, 'A'))
  await searches(page, ok, ...cases.flatMap(([, failure]) => [failure, ok]))
  await scanned(page, toCheck('night_ferry', 'no_match'))
  await chooseButton(page).click()
  const dialog = picker(page)
  const status = dialog.getByRole('status')
  await expect(status).toHaveText('1 Show found.')

  for (const [title, , alert] of cases) {
    await searchFor(page, title)
    await expect(dialog.getByRole('alert')).toHaveText(alert)
    await expect(status).toHaveText('')
    await expect(dialog.getByRole('listitem')).toHaveCount(0)
    await searchFor(page, 'a')
    await expect(status).toHaveText('1 Show found.')
    await expect(dialog.getByRole('alert')).toHaveCount(0)
  }
})

test('a search with an expired session goes to sign-in', async ({ page }) => {
  await searches(page, (route) => route.fulfill({ status: 401 }))
  await scanned(page, toCheck('night_ferry', 'no_match'))
  await chooseButton(page).click()

  await expect(page).toHaveURL(/\/sign-in$/)
})

test('results that share a label show their TMDB ids', async ({ page }) => {
  await searches(
    page,
    found(
      show(101, 'Night Ferry', 2020),
      show(102, 'Night Ferry', 2020),
      show(103, 'Night Ferry', 2019),
    ),
  )
  await scanned(page, toCheck('night_ferry', 'no_match'))
  await chooseButton(page).click()

  await expect(picker(page).getByRole('listitem')).toHaveText([
    'Night Ferry (2020), TMDB 101 Choose',
    'Night Ferry (2020), TMDB 102 Choose',
    'Night Ferry (2019) Choose',
  ])
})

test('Choose a Show is ignored while a save runs', async ({ page }) => {
  await searches(page)
  const first = held()
  await saves(page, first.answer)
  await scanned(
    page,
    matched('a', show(1, 'A')),
    matched('b', show(2, 'B'), { add: 0, newOnly: true }),
    toCheck('night_ferry', 'no_match'),
  )
  await saveButton(page).click()
  await first.heldHit

  for (const control of [chooseButton(page), changeButton(page, 'b')]) {
    await expect(control).toHaveAttribute('aria-disabled', 'true')
    await control.click({ force: true })
    await control.press('Enter')
    await expect(page.getByRole('dialog')).toHaveCount(0)
  }
  await expect(changeButton(page, 'a').and(page.locator(':disabled'))).toHaveCount(1)

  first.release()
  await expect(report(page)).toBeVisible()
  await button(page).click()
  await chooseButton(page).click()
  await expect(picker(page)).toBeVisible()
  await page.keyboard.press('Escape')
  await changeButton(page, 'b').click()
  await expect(picker(page, 'b')).toBeVisible()
})

const harbour = show(8, 'Harbour Lights', 2019)
const harbourName = 'Harbour Lights (2019)'

test('choosing a Show reads the folder and moves it, selected, to Matched', async ({ page }) => {
  const bodies = await saves(page)
  const read = await previews(
    page,
    answer(
      matched('night_ferry', harbour, { files: 7, add: 5, listed: [listed('x.mkv', 'no_number')] }),
    ),
  )
  await searches(page, found(harbour))
  await scanned(
    page,
    matched('a', show(1, 'A')),
    matched('b', show(2, 'B')),
    toCheck('night_ferry', 'no_match'),
  )
  await box(page, 'A (2001) from a').uncheck()
  await choiceOf(page, 'B (2001)').selectOption('Everything')
  await chooseButton(page).click()
  await expect(resultButton(page, harbourName)).toBeVisible()
  await picker(page).getByRole('button', { name: 'Cancel' }).focus()
  await page.keyboard.press('Tab')
  await expect(resultButton(page, harbourName)).toBeFocused()
  await page.keyboard.press('Enter')

  await expect(rows(page, 'Matched').nth(2)).toContainText(
    'Harbour Lights (2019) from night_ferry 7 files. 5 Episodes will be added to the Library.',
  )
  expect(read).toEqual([{ tmdb_id: 8, folders: [{ folder: 'night_ferry', files: 6 }] }])
  await expect(box(page, 'Harbour Lights (2019) from night_ferry')).toBeChecked()
  await expect(choiceOf(page, harbourName).locator('option:checked')).toHaveText(
    'New Episodes only',
  )
  await expect(page.locator('summary')).toHaveText('1 file not fully used in night_ferry')
  await expect(page.locator('h3:text-is("To check") + p')).toHaveText('None.')
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(review(page)).toBeFocused()
  await expect(page.getByRole('status')).toHaveText(
    'night_ferry is matched to Harbour Lights (2019). 7 files. 5 Episodes will be added to the Library.',
  )
  await expect(box(page, 'A (2001) from a')).not.toBeChecked()
  await expect(choiceOf(page, 'B (2001)').locator('option:checked')).toHaveText('Everything')
  expect(bodies).toEqual([])
})

test('a chosen folder is placed like a scanned one', async ({ page }) => {
  await previews(
    page,
    answer(matched('amber', show(1, 'A'), { files: 6, add: 0, newOnly: true })),
    answer(matched('night_ferry', harbour, { files: 6, add: 0 })),
  )
  await searches(page, found(show(1, 'A')), found(harbour))
  await scanned(page, toCheck('amber', 'no_match'), toCheck('night_ferry', 'no_match'))

  await choose(page, 'A (2001)', 'amber')
  await expect(rows(page, 'Nothing to add')).toHaveText([
    'A (2001) from amber 6 files. No Episode to add. Change Show',
  ])
  await expect(page.getByRole('status')).toHaveText(
    'amber is matched to A (2001). 6 files. No Episode to add.',
  )

  await choose(page, harbourName)
  await expect(rows(page, 'Matched')).toContainText(['from night_ferry'])
  await expect(page.getByRole('status')).toHaveText(
    'night_ferry is matched to Harbour Lights (2019). 6 files. No Episode will be added to the Library.',
  )
})

test('only a chosen folder is saved as picked, until the next scan', async ({ page }) => {
  const bodies = await saves(page)
  const fitting = matched('night_ferry', harbour, { files: 7 })
  await previews(page, answer(fitting))
  await searches(page, found(show(5, 'Night Ferry')), found(harbour))
  await scanned(
    page,
    matched('a', show(1, 'A')),
    toCheck('night_ferry', 'no_match'),
    toCheck('other', 'no_match'),
  )
  await box(page, 'A (2001) from a').uncheck()
  await saveButton(page).click()
  await expect(page.getByRole('alert')).toHaveText('Select at least one Show.')

  await chooseButton(page).click()
  await expect(resultButton(page, 'Night Ferry (2001)')).toBeVisible()
  await searchFor(page, 'Harbour Lights')
  await resultButton(page, harbourName).click()
  await expect(box(page, 'Harbour Lights (2019) from night_ferry')).toBeVisible()
  await expect(page.getByRole('alert')).toHaveCount(0)
  await box(page, 'A (2001) from a').check()
  await saveButton(page).click()
  await expect(report(page)).toBeVisible()
  const plain = { folder: 'a', files: 2, tmdb_id: 1, new_episodes_only: true, suggestions: [] }
  const night = { folder: 'night_ferry', files: 7, tmdb_id: 8, new_episodes_only: true }
  const sent = { ...night, suggestions: [] }
  expect(bodies).toEqual([plain, { ...sent, picked: true }])

  bodies.length = 0
  await page.route(isScan, answer(fitting))
  await button(page).click()
  await expect(review(page)).toBeFocused()
  await saveButton(page).click()
  await expect(report(page)).toBeVisible()
  expect(bodies).toEqual([sent])
})

test('choosing moves only the row it was opened from', async ({ page }) => {
  await previews(page, answer(matched('x?', harbour, { files: 6 })))
  await searches(page, found(harbour))
  await scanned(page, toCheck('x?', 'bad_name', 2), toCheck('x?', 'no_match'))
  await choose(page, harbourName, 'x?')

  await expect(rows(page, 'To check')).toHaveText(['x?: 2 files. Its name cannot be read.'])
  await expect(rows(page, 'Matched')).toHaveCount(1)
})

test('a preview that fails or does not fit moves nothing', async ({ page }) => {
  const good = matched('night_ferry', harbour, { files: 6 })
  const failures: [string, Answer][] = [
    [
      'a folder reason without its folder',
      (route) => route.fulfill({ status: 409, json: { reason: 'fewer_files' } }),
    ],
    ['500', (route) => route.fulfill({ status: 500 })],
    ['network cut', (route) => route.abort()],
    ['not JSON', (route) => route.fulfill({ body: '<html>' })],
    ['other folder', answer({ ...good, folder: 'other' })],
    ['other Show', answer(matched('night_ferry', show(9, 'B')))],
    ['two rows', answer(good, matched('other', show(9, 'B')))],
    ['no row', answer()],
    ['row to check', answer(toCheck('night_ferry', 'no_match'))],
    ['malformed row', answer({ ...good, match: { ...good.match, listed: undefined } })],
  ]
  const last = held(answer(good))
  const read = await previews(page, ...failures.map(([, failure]) => failure), last.answer)
  await searches(page, found(harbour))
  await scanned(page, toCheck('night_ferry', 'no_match'))
  await chooseButton(page).click()
  const dialog = picker(page)
  const result = resultButton(page, harbourName)

  for (const [i, [name]] of failures.entries()) {
    await result.click()
    await expect.poll(() => read.length).toBe(i + 1)
    await expect(dialog.getByRole('alert'), name).toHaveText(notRead)
    await expect(dialog.getByRole('status'), name).toHaveText('')
    await expect(dialog.getByRole('listitem'), name).toHaveCount(1)
    await expect(result, name).not.toHaveAttribute('aria-disabled')
    await expect(page.locator('fieldset'), name).toHaveCount(0)
  }
  await result.click()
  await last.heldHit
  await expect(dialog.getByRole('alert')).toHaveCount(0)
  last.release()
  await expect(rows(page, 'Matched')).toHaveCount(1)
})

test('at 320px, a choice low in the list shows its status, then its alert', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 568 })
  const late = held((route) => route.fulfill({ status: 500 }))
  await previews(page, late.answer)
  await searches(page, found(...Array.from({ length: 20 }, (_, i) => show(i + 1, `S${String(i)}`))))
  await scanned(page, toCheck('night_ferry', 'no_match'))
  await chooseButton(page).click()
  const dialog = picker(page)
  const last = resultButton(page, 'S19 (2001)')
  await last.focus()
  await page.keyboard.press('Enter')
  await late.heldHit

  await expect(dialog.getByRole('status')).toBeInViewport()
  await expect(last).toBeFocused()

  await dialog.getByRole('listitem').last().scrollIntoViewIfNeeded()
  await expect(dialog.getByRole('status')).not.toBeInViewport()
  late.release()
  await expect(dialog.getByRole('alert')).toBeInViewport()
  await expect(last).toBeFocused()
})

test('a preview with an expired session goes to sign-in', async ({ page }) => {
  await previews(page, (route) => route.fulfill({ status: 401 }))
  await searches(page, found(harbour))
  await scanned(page, toCheck('night_ferry', 'no_match'))
  await choose(page, harbourName)

  await expect(page).toHaveURL(/\/sign-in$/)
})

test('a pending preview ignores another choice and another search', async ({ page }) => {
  const first = held((route) => route.fulfill({ status: 500 }))
  const read = await previews(page, first.answer)
  const both = found(harbour, show(9, 'B'))
  const queries = await searches(page, both, both)
  await scanned(page, toCheck('night_ferry', 'no_match'))
  await choose(page, harbourName)
  await first.heldHit
  const dialog = picker(page)
  const search = dialog.getByRole('button', { name: 'Search', exact: true })
  const chosen = resultButton(page, harbourName)
  const other = resultButton(page, 'B (2001)')

  await expect(chosen).toBeFocused()
  await expect(dialog.getByRole('status')).toHaveText(
    'Reading the files for Harbour Lights (2019).',
  )
  for (const control of [search, chosen, other])
    await expect(control).toHaveAttribute('aria-disabled', 'true')
  await other.click({ force: true })
  await field(page).press('Enter')
  await page.waitForTimeout(250)
  expect(read).toHaveLength(1)
  expect(queries).toHaveLength(1)

  first.release()
  await expect(dialog.getByRole('alert')).toBeVisible()
  for (const control of [search, chosen, other])
    await expect(control).not.toHaveAttribute('aria-disabled')
  await other.click()
  await expect.poll(() => read.length).toBe(2)
  await search.click()
  await expect.poll(() => queries.length).toBe(2)
})

for (const [how, reopened] of [
  ['Escape', 'night_ferry'],
  ['Cancel', 'amber'],
]) {
  test(`a preview answered after ${how} changes nothing`, async ({ page }) => {
    const late = held(answer(matched('night_ferry', harbour, { files: 6 })))
    await previews(page, late.answer)
    await searches(page, found(harbour))
    await scanned(page, toCheck('amber', 'no_match'), toCheck('night_ferry', 'no_match'))
    await choose(page, harbourName)
    await late.heldHit
    if (how === 'Escape') await page.keyboard.press('Escape')
    else await picker(page).getByRole('button', { name: 'Cancel' }).click()
    await chooseButton(page, reopened).click()

    await releaseAndSettle(page, previewPath, late.release)
    await expect(rows(page, 'To check')).toHaveCount(2)
    await expect(picker(page, reopened)).toBeVisible()
    await expect(picker(page, reopened).getByRole('listitem')).toHaveCount(0)
    await expect(picker(page, reopened).getByRole('status')).toHaveText(
      `No Shows match "${reopened.replace('_', ' ')}".`,
    )
  })
}

test('of two results with one label, the chosen one is read', async ({ page }) => {
  const read = await previews(page)
  await searches(page, found(show(101, 'Night Ferry', 2020), show(102, 'Night Ferry', 2020)))
  await scanned(page, toCheck('night_ferry', 'no_match'))
  await choose(page, 'Night Ferry (2020), TMDB 102')

  await expect.poll(() => read).toMatchObject([{ tmdb_id: 102 }])
})

test('choosing a Show reads its other folders with it and keeps their boxes and choice', async ({
  page,
}) => {
  const bodies = await saves(page)
  const both = [suggestion('b.mkv', 2, 3), suggestion('c.mkv', 4, 5)]
  const one = [suggestion('n.mkv', 6, 7)]
  const read = await previews(
    page,
    answer(
      matched('a1', harbour, {
        files: 5,
        add: 2,
        listed: [listed('a.mkv', 'extra', [1])],
        suggested: both,
      }),
      matched('night_ferry', harbour, { files: 7, add: 4, suggested: one }),
    ),
  )
  await searches(page, found(harbour))
  await scanned(
    page,
    matched('a1', harbour, { files: 4, add: 3 }),
    matched('z', show(1, 'A')),
    toCheck('a1', 'bad_name', 2),
    toCheck('night_ferry', 'no_match'),
  )
  await box(page, 'Harbour Lights (2019) from a1').uncheck()
  await choiceOf(page, harbourName).selectOption('Everything')
  await choose(page, harbourName)

  await expect
    .poll(() => read)
    .toEqual([
      {
        tmdb_id: 8,
        folders: [
          { folder: 'night_ferry', files: 6 },
          { folder: 'a1', files: 4 },
        ],
      },
    ])
  await expect(rows(page, 'To check')).toHaveText(['a1: 2 files. Its name cannot be read.'])
  const group = rows(page, 'Matched').filter({ hasText: harbourName })
  await expect(group.locator(':scope > ul > li > p')).toHaveText([
    '5 files. 2 Episodes will be added to the Library. 2 files with a suggested Episode will not be saved.',
    '7 files. 4 Episodes will be added to the Library. 1 file with a suggested Episode will not be saved.',
  ])
  await expect(group.locator(':scope > ul > li > label')).toHaveText([
    'Harbour Lights (2019) from a1',
    'Harbour Lights (2019) from night_ferry',
  ])
  await expect(page.locator('summary')).toHaveText([
    '2 files with a suggested Episode in a1',
    '1 file not fully used in a1',
    '1 file with a suggested Episode in night_ferry',
  ])
  await expect(rows(page, 'Matched').first()).toContainText(
    'A (2001) from z 2 files. 1 Episode will be added to the Library.',
  )
  await expect(box(page, 'Harbour Lights (2019) from a1')).not.toBeChecked()
  await expect(box(page, 'Harbour Lights (2019) from night_ferry')).toBeChecked()
  await expect(choiceOf(page, harbourName).locator('option:checked')).toHaveText('Everything')
  await expect(page.getByRole('status')).toHaveText(
    'night_ferry is matched to Harbour Lights (2019). 7 files. 4 Episodes will be added to the Library. 1 file with a suggested Episode will not be saved. 2 folders are matched to this Show.',
  )
  await expect(review(page)).toBeFocused()

  await box(page, 'Harbour Lights (2019) from a1').check()
  await saveButton(page).click()
  await expect(report(page)).toBeVisible()
  const sent = { tmdb_id: 8, new_episodes_only: false }
  expect(bodies).toEqual([
    { folder: 'z', files: 2, tmdb_id: 1, new_episodes_only: true, suggestions: [] },
    { folder: 'a1', files: 5, ...sent, suggestions: both },
    { folder: 'night_ferry', files: 7, ...sent, picked: true, suggestions: one },
  ])
})

test('a folder chosen earlier stays saved as picked when its Show gets another', async ({
  page,
}) => {
  const bodies = await saves(page)
  const amber = matched('amber', harbour, { files: 7 })
  const zulu = matched('zulu', harbour, { files: 3 })
  const plain = matched('plain', harbour, { files: 4 })
  const away = show(1, 'A')
  const read = await previews(
    page,
    answer(amber, zulu, plain),
    answer(matched('night_ferry', harbour, { files: 6 }), amber, zulu, plain),
    answer(matched('zulu', away, { files: 3 })),
    answer(amber, matched('night_ferry', harbour, { files: 6 }), plain),
  )
  await searches(page, found(harbour), found(harbour), found(away))
  await scanned(page, zulu, toCheck('amber', 'no_match'), toCheck('night_ferry', 'no_match'), plain)
  await choose(page, harbourName, 'amber')
  await choose(page, harbourName)
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(page.getByRole('status')).toHaveText(
    'night_ferry is matched to Harbour Lights (2019). 6 files. 1 Episode will be added to the Library. 4 folders are matched to this Show.',
  )
  expect(read[1]).toEqual({
    tmdb_id: 8,
    folders: [
      { folder: 'night_ferry', files: 6 },
      { folder: 'zulu', files: 3 },
      { folder: 'amber', files: 7 },
      { folder: 'plain', files: 4 },
    ],
  })

  await changeButton(page, 'zulu').click()
  await resultButton(page, 'A (2001)', 'zulu').click()
  await expect(page.getByRole('dialog')).toHaveCount(0)

  await saveButton(page).click()
  await expect(report(page)).toBeVisible()
  const sent = { new_episodes_only: true, picked: true, suggestions: [] }
  expect(bodies).toEqual([
    { folder: 'zulu', files: 3, tmdb_id: 1, ...sent },
    { folder: 'amber', files: 7, tmdb_id: 8, ...sent },
    { folder: 'night_ferry', files: 6, tmdb_id: 8, ...sent },
    { folder: 'plain', files: 4, tmdb_id: 8, new_episodes_only: true, suggestions: [] },
  ])
})

test('a Show that gets a chosen folder is placed and announced as a whole', async ({ page }) => {
  const cases = [
    {
      opened: 'x',
      s: show(11, 'P'),
      adds: 1,
      other: 0,
      section: 'Matched',
      says: '1 Episode will be added to the Library.',
    },
    {
      opened: 'y',
      s: show(12, 'Q'),
      adds: 0,
      other: 1,
      section: 'Matched',
      says: 'No Episode will be added to the Library.',
    },
    {
      opened: 'w',
      s: show(13, 'R'),
      adds: 0,
      other: 0,
      section: 'Nothing to add',
      says: 'No Episode to add.',
    },
    {
      opened: 'v',
      s: show(14, 'S'),
      adds: 0,
      other: 0,
      suggested: true,
      rejected: 1,
      section: 'Matched',
      says: 'No Episode will be added to the Library. 1 file with a suggested Episode will not be saved.',
    },
    {
      opened: 'u',
      s: show(15, 'T'),
      adds: 0,
      other: 0,
      suggested: true,
      section: 'Nothing to add',
      says: 'No Episode to add. 1 file with a suggested Episode will not be saved.',
    },
  ]
  const kept = (folder: string, s: ReturnType<typeof show>, add: number, o: Options = {}) =>
    matched(folder, s, { add, newOnly: true, ...o })
  // What a preview reads. With a suggestion, only the other folder's answers can add.
  const opened = (c: (typeof cases)[number]) =>
    kept(c.opened, c.s, c.adds, c.suggested ? { suggested: [suggestion('s.mkv', 1, 2)] } : {})
  const other = (c: (typeof cases)[number]) =>
    kept(`${c.s.title}1`, c.s, c.other, {
      answers: c.suggested
        ? {
            accepted: { episodes_to_add: 0, listed: [] },
            rejected: { episodes_to_add: c.rejected ?? 0, listed: [] },
          }
        : undefined,
    })
  const read = await previews(page, ...cases.map((c) => answer(opened(c), other(c))))
  await searches(page, ...cases.map((c) => found(c.s)))
  await scanned(
    page,
    ...cases.map((c) => kept(`${c.s.title}1`, c.s, c.other)),
    ...cases.map((c) => toCheck(c.opened, 'no_match', 2)),
  )

  for (const [i, c] of cases.entries()) {
    const name = `${c.s.title} (2001)`
    await choose(page, name, c.opened)
    await expect
      .poll(() => read[i])
      .toEqual({
        tmdb_id: c.s.tmdb_id,
        folders: [
          { folder: c.opened, files: 2 },
          { folder: `${c.s.title}1`, files: 2 },
        ],
      })
    await expect(page.getByRole('dialog')).toHaveCount(0)
    await expect(page.getByRole('status')).toHaveText(
      `${c.opened} is matched to ${name}. 2 files. ${c.says} 2 folders are matched to this Show.`,
    )
    const group = rows(page, c.section).filter({ hasText: name })
    await expect(group).toContainText(`from ${c.opened}`)
    await expect(group).toContainText(`from ${c.s.title}1`)
    if (c.section === 'Matched')
      for (const folder of [c.opened, `${c.s.title}1`])
        await expect(box(page, `${name} from ${folder}`)).toBeChecked()
  }
})

test('a refused preview or one that does not fit the folders asked says why and moves nothing', async ({
  page,
}) => {
  const a = matched('night_ferry', harbour, { files: 6 })
  const b = matched('b', harbour, { files: 5 })
  const c = matched('c', harbour)
  const status =
    (code: number): Answer =>
    (route) =>
      route.fulfill({ status: code })
  const refused =
    (reason: string, folder?: string): Answer =>
    (route) =>
      route.fulfill({ status: 409, json: { error: 'x', reason, folder } })
  const cases: [string, Answer, string][] = [
    ['404', status(404), 'TMDB no longer knows this Show. Choose another.'],
    ['403', status(403), 'Only the Admin can scan the Library.'],
    ['502', status(502), 'TMDB is not responding. Try again later.'],
    [
      'folder_missing',
      refused('folder_missing', 'b'),
      'Nothing changed. b: Its folder is no longer there. Scan again.',
    ],
    [
      'folder_unreadable',
      refused('folder_unreadable', 'night_ferry'),
      'Nothing changed. night_ferry: Its folder cannot be read. Scan again.',
    ],
    [
      'fewer_files',
      refused('fewer_files', 'b'),
      'Nothing changed. b: Its folder has fewer files than this page showed. Scan again.',
    ],
    [
      'missing',
      refused('missing'),
      'The TV Library folder is missing. Check that its disk is mounted, then scan again.',
    ],
    [
      'unreadable',
      refused('unreadable'),
      'The TV Library folder cannot be read. Check its permissions and that its disk is mounted, then scan again.',
    ],
    ['empty', refused('empty'), notRead],
    ['match_changed', refused('match_changed', 'b'), notRead],
    ['409 not JSON', (route) => route.fulfill({ status: 409, body: '<html>' }), notRead],
    ['opened folder twice', answer(a, a), notRead],
    ['other folder twice', answer(b, b), notRead],
    ['a folder not asked for one asked', answer(a, c), notRead],
    ['a row short', answer(a), notRead],
    ['a row too many', answer(a, b, c), notRead],
    ['other folder of another Show', answer(a, matched('b', show(9, 'B'))), notRead],
    ['other folder to check', answer(a, toCheck('b', 'no_match')), notRead],
  ]
  const read = await previews(page, ...cases.map(([, reply]) => reply), answer(b, a))
  await searches(page, found(harbour))
  await scanned(page, matched('b', harbour, { files: 4 }), toCheck('night_ferry', 'no_match'))
  await chooseButton(page).click()
  const dialog = picker(page)
  const result = resultButton(page, harbourName)

  for (const [i, [name, , alert]] of cases.entries()) {
    await result.click()
    await expect.poll(() => read.length).toBe(i + 1)
    await expect(result, name).not.toHaveAttribute('aria-disabled')
    await expect(dialog.getByRole('alert'), name).toHaveText(alert)
    await expect(dialog.getByRole('status'), name).toHaveText('')
    await expect(rows(page, 'To check'), name).toHaveCount(1)
    await expect(rows(page, 'Matched'), name).toHaveText([/from b\s+4 files\./])
  }
  await result.click()
  await expect(rows(page, 'Matched').locator('li p')).toHaveText([/^5 files\./, /^6 files\./])
})

test('nothing scrolls sideways at 320px', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 640 })
  const long = 'unbroken'.repeat(20)
  const twice = show(2, `${long}g`)
  await scanned(
    page,
    matched(long, show(1, long), {
      listed: [listed(`${long}.mkv`, 'no_number')],
      suggested: [suggestion(`${long}s.mkv`, 1, 2)],
    }),
    matched(`${long}3`, twice, {
      listed: [listed(`${long}3.mkv`, 'no_number'), listed(`${long}3t.mkv`, 'other_title', [1])],
      suggested: [suggestion(`${long}3s.mkv`, 1, 2)],
    }),
    matched(`${long}4`, twice),
    toCheck(`${long}2`, 'no_match'),
  )
  await saves(page, (route) => route.fulfill({ status: 409, json: { reason: long } }))
  await searches(page, found(show(9, long), twice))
  const width = () => page.evaluate<number>('document.documentElement.scrollWidth')
  await expect(page.getByRole('combobox')).toHaveCount(4)
  for (const summary of await page.locator('summary').all()) await summary.click()
  await expect(page.getByText(`${long}.mkv`)).toBeVisible()
  await expect(page.getByText(`${long}3.mkv`)).toBeVisible()
  await expect(page.getByText(`${long}3s.mkv`)).toBeVisible()
  expect(await width()).toBeLessThanOrEqual(320)
  const list = await page.locator('details ul', { hasText: `${long}3t.mkv` }).boundingBox()
  const next = await page
    .locator('fieldset li > ul > li')
    .filter({ has: box(page, `${long}g (2001) from ${long}4`) })
    .boundingBox()
  expect((next?.y ?? 0) - (list?.y ?? 0) - (list?.height ?? 0)).toBeGreaterThanOrEqual(8)
  const first = page
    .locator('fieldset li > ul > li')
    .filter({ has: box(page, `${long}g (2001) from ${long}3`) })
  const change = await first.locator('button').boundingBox()
  const [suggestions, files, titled] = await Promise.all(
    [0, 1, 2].map((i) => first.locator('details').nth(i).boundingBox()),
  )
  for (const [upper, lower] of [
    [suggestions, files],
    [files, titled],
  ]) {
    const between = (lower?.y ?? 0) - (upper?.y ?? 0) - (upper?.height ?? 0)
    expect(between).toBeGreaterThan(0)
    expect(between).toBeLessThan(8)
  }
  const gap = (suggestions?.y ?? 0) - (change?.y ?? 0) - (change?.height ?? 0)
  expect(gap).toBeGreaterThan(0)
  expect(gap).toBeLessThan(8)
  const counts = await first.locator('p').boundingBox()
  const under = (change?.y ?? 0) - (counts?.y ?? 0) - (counts?.height ?? 0)
  expect(under).toBeGreaterThanOrEqual(4)
  expect(under).toBeLessThan(8)
  const select = answerOf(page, `${long} (2001) from ${long}`)
  const lone = await changeButton(page, long).boundingBox()
  const low = await select.boundingBox()
  expect((lone?.y ?? 0) - (low?.y ?? 0) - (low?.height ?? 0)).toBeGreaterThanOrEqual(8)
  const wanted = choiceOf(page, `${long} (2001)`)
  for (const each of [wanted, select])
    expect((await each.boundingBox())?.height).toBeGreaterThanOrEqual(24)
  const [above, below] = await Promise.all(
    [wanted, select].map((each) => each.locator('..').boundingBox()),
  )
  const apart = (below?.y ?? 0) - (above?.y ?? 0) - (above?.height ?? 0)
  expect(apart).toBeGreaterThanOrEqual(8)

  await chooseButton(page, `${long}2`).click()
  const dialog = picker(page, `${long}2`)
  const fits = async () => {
    expect(await width()).toBeLessThanOrEqual(320)
    const over =
      'document.querySelector("dialog").scrollWidth - document.querySelector("dialog").clientWidth'
    expect(await page.evaluate<number>(over)).toBeLessThanOrEqual(0)
  }
  await expect(dialog.getByRole('listitem')).toHaveText([
    `${long} (2001) Choose`,
    `${long}g (2001) Choose`,
  ])
  await fits()
  await searchFor(page, long)
  await expect(dialog.getByRole('status')).toHaveText(`No Shows match "${long}".`)
  await fits()
  await page.keyboard.press('Escape')
  await expect(dialog).toHaveCount(0)

  for (const [folder, current] of [
    [long, long],
    [`${long}3`, `${long}g`],
  ]) {
    await changeButton(page, folder).click()
    await expect(picker(page, folder)).toContainText(`Now matched to ${current} (2001).`)
    await fits()
    await page.keyboard.press('Escape')
  }

  await saveButton(page).click()
  await expect(report(page)).toBeVisible()
  expect(await width()).toBeLessThanOrEqual(320)
})

test('the field starts with the title in the folder name, and only a title is searched', async ({
  page,
}) => {
  const titles: [string, string][] = [
    ['night_ferry', 'night ferry'],
    ['The Wire (2002) [1080p]', 'The Wire'],
    ['Harbour.Lights.2019.1080p', 'Harbour Lights'],
    ['space_1999', 'space'],
    ['1923_2022', '1923'],
    ['What If...? (2021)', 'What If...?'],
    ['mr._robot_-_2015', 'mr robot'],
    ['Dark_City [2017]', 'Dark City'],
    ['Dune {2021}', 'Dune'],
    ['_pilot', 'pilot'],
    ['1923', '1923'],
    ['(1923)', '(1923)'],
    ['Apollo_2019b_x2020', 'Apollo 2019b x2020'],
    // Not last, so a search sent for it would be in the list below.
    ['___', ''],
    ['x_1900', 'x'],
    ['y_2099', 'y'],
    ['x_1899', 'x 1899'],
    ['y_2100', 'y 2100'],
  ]
  const queries = await searches(page)
  await scanned(page, ...titles.map(([folder]) => toCheck(folder, 'no_match')))

  for (const [folder, title] of titles) {
    await chooseButton(page, folder).click()
    await expect(field(page), folder).toHaveValue(title)
    await expect(field(page), folder).toBeFocused()
    if (!title) await expect(picker(page, folder).getByRole('status'), folder).toHaveText('')
    await page.keyboard.press('Escape')
    await expect(picker(page, folder), folder).toHaveCount(0)
  }
  await expect.poll(() => queries).toEqual(titles.map(([, title]) => title).filter(Boolean))
})

test('after a choice the focus goes to the next folder to check', async ({ page }) => {
  const name = (i: number) => `c${String(i + 10)}`
  const chosen = [15, 17, 18, 29]
  const shows = chosen.map((i) => show(i, `T${String(i)}`))
  await searches(page, ...shows.map((s) => found(s)), found(show(1, 'Last')))
  await previews(
    page,
    ...chosen.map((i, n) => answer(matched(name(i), shows[n]))),
    answer(matched('b', show(1, 'Last'))),
  )
  await scanned(
    page,
    ...Array.from({ length: 30 }, (_, i) => toCheck(name(i), i === 16 ? 'bad_name' : 'no_match')),
    ...Array.from({ length: 70 }, (_, i) => matched(`m${String(i)}`, show(i + 100, 'M'))),
  )
  const byKeyboard = async (folder: string, result: string) => {
    await page.keyboard.press('Enter')
    const choice = resultButton(page, result, folder)
    await expect(choice).toBeVisible()
    for (let i = 0; i < 3; i++) await page.keyboard.press('Tab')
    await expect(choice).toBeFocused()
    await page.keyboard.press('Enter')
  }

  await chooseButton(page, name(15)).focus()
  for (const [i, next] of [
    [15, 17],
    [17, 18],
    [18, 19],
  ]) {
    await byKeyboard(name(i), `T${String(i)} (2001)`)
    await expect(chooseButton(page, name(next))).toBeFocused()
    await expect(chooseButton(page, name(next))).toBeInViewport()
  }
  await chooseButton(page, name(29)).focus()
  await byKeyboard(name(29), 'T29 (2001)')
  await expect(chooseButton(page, name(28))).toBeFocused()

  await page.route(isScan, answer(toCheck('a', 'bad_name'), toCheck('b', 'no_match')))
  await button(page).click()
  await expect(rows(page, 'To check')).toHaveCount(2)
  await chooseButton(page, 'b').focus()
  await byKeyboard('b', 'Last (2001)')
  await expect(review(page)).toBeFocused()
})

test('Change Show names the current Show, does not offer it, and Cancel moves nothing', async ({
  page,
}) => {
  const fallout = show(1, 'Fallout', 2024)
  await searches(page, found(fallout, harbour), found(fallout, harbour))
  await scanned(
    page,
    matched('fallout_2024', fallout, { files: 10, newOnly: false }),
    matched('harbour_lights_2019', harbour),
    toCheck('night_ferry', 'no_match'),
  )
  const texts = await rows(page, 'Matched').allTextContents()
  const advice =
    'TMDB answers with 20 Shows at most. If yours is not listed, search for its full title.'

  await changeButton(page, 'fallout_2024').click()
  const dialog = picker(page, 'fallout_2024')
  await expect(dialog.getByRole('listitem')).toHaveText([
    'Fallout (2024) Current Show',
    'Harbour Lights (2019) Choose',
  ])
  await expect(dialog.locator('p:not([role])')).toHaveText([
    '10 files. Now matched to Fallout (2024).',
    'Fallout (2024) stays subscribed, and its Episodes already in the Library stay there.',
    advice,
  ])
  await dialog.getByRole('button', { name: 'Cancel' }).click()
  await expect(dialog).toHaveCount(0)
  await expect(changeButton(page, 'fallout_2024')).toBeFocused()
  expect(await rows(page, 'Matched').allTextContents()).toEqual(texts)

  await changeButton(page, 'harbour_lights_2019').click()
  await expect(picker(page, 'harbour_lights_2019').locator('p:not([role])')).toHaveText([
    '2 files. Now matched to Harbour Lights (2019).',
    advice,
  ])
})

test('a changed folder is read alone, selected under its new Show, focused and saved as picked', async ({
  page,
}) => {
  const bodies = await saves(page)
  const suggested = [suggestion('x.mkv', 1, 2)]
  const read = await previews(
    page,
    answer(matched('fallout_2024', harbour, { files: 11, add: 4, suggested })),
  )
  await searches(page, found(harbour))
  await scanned(
    page,
    matched('keep', show(1, 'A')),
    matched('all', show(2, 'B')),
    matched('fallout_2024', show(3, 'Fallout', 2024), { files: 10 }),
    toCheck('night_ferry', 'no_match'),
  )
  await box(page, 'A (2001) from keep').uncheck()
  await box(page, 'Fallout (2024) from fallout_2024').uncheck()
  await choiceOf(page, 'B (2001)').selectOption('Everything')
  await changeButton(page, 'fallout_2024').click()
  await resultButton(page, harbourName, 'fallout_2024').click()
  await expect(page.getByRole('dialog')).toHaveCount(0)

  await expect(page.locator('summary')).toHaveText([
    '1 file with a suggested Episode in fallout_2024',
  ])
  await expect(page.locator('details li')).toHaveText(['x.mkv: numbered S01E01, suggested S01E02.'])
  await expect(page.getByText(suggestionNote, { exact: true })).toHaveCount(1)
  await expect(box(page, 'Harbour Lights (2019) from fallout_2024')).toBeChecked()
  await expect(box(page, 'A (2001) from keep')).not.toBeChecked()
  await expect(choiceOf(page, 'B (2001)').locator('option:checked')).toHaveText('Everything')
  await expect(rows(page, 'Matched').nth(2)).toContainText(
    'Harbour Lights (2019) from fallout_2024 11 files. 4 Episodes will be added to the Library. 1 file with a suggested Episode will not be saved.',
  )
  await expect(page.getByRole('status')).toHaveText(
    'fallout_2024 is matched to Harbour Lights (2019). 11 files. 4 Episodes will be added to the Library. 1 file with a suggested Episode will not be saved.',
  )
  await expect(box(page, 'Fallout (2024) from fallout_2024')).toHaveCount(0)
  expect(read).toEqual([{ tmdb_id: 8, folders: [{ folder: 'fallout_2024', files: 10 }] }])
  await expect(changeButton(page, 'fallout_2024')).toBeFocused()

  await saveButton(page).click()
  await expect(report(page)).toBeVisible()
  expect(bodies).toEqual([
    { folder: 'all', files: 2, tmdb_id: 2, new_episodes_only: false, suggestions: [] },
    {
      folder: 'fallout_2024',
      files: 11,
      tmdb_id: 8,
      new_episodes_only: true,
      picked: true,
      suggestions: suggested,
    },
  ])
})

test('a changed folder moves between Nothing to add and Matched, and keeps the focus', async ({
  page,
}) => {
  const kept = show(9, 'B')
  await previews(
    page,
    answer(matched('slow_tide_2018', harbour, { files: 4, add: 3 })),
    answer(matched('slow_tide_2018', kept, { files: 4, add: 0, newOnly: false })),
  )
  await searches(page, found(harbour), found(kept))
  await scanned(
    page,
    matched('slow_tide_2018', show(1, 'Slow Tide', 2018), { files: 4, add: 0, newOnly: true }),
    toCheck('night_ferry', 'no_match'),
  )
  const change = changeButton(page, 'slow_tide_2018')

  await change.click()
  await resultButton(page, harbourName, 'slow_tide_2018').click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(box(page, 'Harbour Lights (2019) from slow_tide_2018')).toBeChecked()
  await expect(change).toBeFocused()

  await change.click()
  await resultButton(page, 'B (2001)', 'slow_tide_2018').click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(rows(page, 'Nothing to add')).toHaveText([
    'B (2001) from slow_tide_2018 4 files. No Episode to add. Change Show',
  ])
  await expect(page.getByRole('status')).toHaveText(
    'slow_tide_2018 is matched to B (2001). 4 files. No Episode to add.',
  )
  await expect(change).toBeFocused()
})

test('a change that fails moves nothing, then joins the folder to a Show other folders have', async ({
  page,
}) => {
  const read = await previews(
    page,
    (route) => route.fulfill({ status: 500 }),
    answer(matched('lone', harbour), matched('h1', harbour), matched('h2', harbour)),
  )
  await searches(page, found(harbour))
  await scanned(page, matched('lone', show(1, 'A')), matched('h1', harbour), matched('h2', harbour))
  const texts = await rows(page, 'Matched').allTextContents()
  await changeButton(page, 'lone').click()
  const result = resultButton(page, harbourName, 'lone')

  await result.click()
  await expect(picker(page, 'lone').getByRole('alert')).toHaveText(notRead)
  expect(await rows(page, 'Matched').allTextContents()).toEqual(texts)

  await result.click()
  const sent = {
    tmdb_id: 8,
    folders: ['lone', 'h1', 'h2'].map((folder) => ({ folder, files: 2 })),
  }
  await expect.poll(() => read).toEqual([sent, sent])
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(rows(page, 'Matched')).toHaveCount(1)
  await expect(rows(page, 'Matched').getByRole('checkbox')).toHaveCount(3)
  await expect(page.getByRole('status')).toContainText(/3 folders are matched to this Show\.$/)
  await expect(changeButton(page, 'lone')).toBeFocused()
  await expect(page.getByRole('button', { name: 'Change Show' })).toHaveCount(3)
})

test('a folder that leaves a group changes both Shows or neither', async ({ page }) => {
  const a = show(1, 'A')
  const a1 = matched('a1', a, { files: 4 })
  const a2 = matched('a2', a, { files: 3, add: 0, listed: [listed('x.mkv', 'extra', [1])] })
  const a3 = matched('a3', a, { files: 5, add: 2 })
  const h1 = matched('h1', harbour)
  const first = answer(
    matched('a1', harbour, { files: 4, add: 6 }),
    matched('h1', harbour, { add: 5 }),
  )
  const behind = [matched('a2', a, { files: 3 }), matched('a3', a, { files: 5, add: 2 })]
  const status =
    (code: number, json?: object): Answer =>
    (route) =>
      route.fulfill({ status: code, json })
  const missing = status(409, { error: 'x', reason: 'folder_missing', folder: 'a2' })
  const cases: [string, Answer[], string][] = [
    [
      'the chosen Show refused',
      [status(409, { error: 'x', reason: 'fewer_files', folder: 'h1' })],
      'Nothing changed. h1: Its folder has fewer files than this page showed. Scan again.',
    ],
    [
      'a folder left behind is missing',
      [first, missing],
      'Nothing changed. a2: Its folder is no longer there. Scan again.',
    ],
    [
      'the Show left behind is gone',
      [first, status(404)],
      'TMDB no longer knows A (2001). Nothing changed. Scan again.',
    ],
    [
      'another Show',
      [first, answer(...behind.map((f) => matched(f.folder, harbour, { files: f.files })))],
      notRead,
    ],
    ['a row short', [first, answer(behind[0])], notRead],
    ['the folder that left', [first, answer(matched('a1', a, { files: 4 }), behind[1])], notRead],
  ]
  const read = await previews(
    page,
    ...cases.flatMap(([, replies]) => replies),
    first,
    answer(...behind),
  )
  await searches(page, found(harbour))
  await scanned(page, a1, a2, a3, h1, toCheck('night_ferry', 'no_match'))
  await box(page, 'A (2001) from a1').uncheck()
  await box(page, 'A (2001) from a3').uncheck()
  await box(page, 'Harbour Lights (2019) from h1').uncheck()
  await choiceOf(page, 'A (2001)').selectOption('Everything')
  const texts = await rows(page, 'Matched').allTextContents()
  await changeButton(page, 'a1').click()
  const dialog = picker(page, 'a1')
  const result = resultButton(page, harbourName, 'a1')

  let asked = 0
  for (const [name, replies, alert] of cases) {
    await result.click()
    asked += replies.length
    await expect.poll(() => read.length, name).toBe(asked)
    await expect(result, name).not.toHaveAttribute('aria-disabled')
    await expect.soft(dialog.getByRole('alert'), name).toHaveText(alert)
    expect.soft(await rows(page, 'Matched').allTextContents(), name).toEqual(texts)
    await expect.soft(dialog.getByRole('status'), name).toHaveText('')
  }
  await result.click()
  await expect(page.getByRole('dialog')).toHaveCount(0)

  expect(read.slice(-2)).toEqual([
    {
      tmdb_id: 8,
      folders: [
        { folder: 'a1', files: 4 },
        { folder: 'h1', files: 2 },
      ],
    },
    {
      tmdb_id: 1,
      folders: [
        { folder: 'a2', files: 3 },
        { folder: 'a3', files: 5 },
      ],
    },
  ])
  const group = (name: string) => rows(page, 'Matched').filter({ hasText: name })
  await expect(group('A (2001)').locator(':scope > ul > li > p')).toHaveText([
    '3 files. 1 Episode will be added to the Library.',
    '5 files. 2 Episodes will be added to the Library.',
  ])
  await expect(page.locator('summary')).toHaveCount(0)
  await expect(group(harbourName).locator(':scope > ul > li > label')).toHaveText([
    'Harbour Lights (2019) from a1',
    'Harbour Lights (2019) from h1',
  ])
  await expect(box(page, 'Harbour Lights (2019) from a1')).toBeChecked()
  await expect(box(page, 'Harbour Lights (2019) from h1')).not.toBeChecked()
  await expect(box(page, 'A (2001) from a2')).toBeChecked()
  await expect(box(page, 'A (2001) from a3')).not.toBeChecked()
  await expect(choiceOf(page, 'A (2001)').locator('option:checked')).toHaveText('Everything')
  await expect(page.getByRole('status')).toHaveText(
    'a1 is matched to Harbour Lights (2019). 4 files. 6 Episodes will be added to the Library. 2 folders are matched to this Show.',
  )
  await expect(changeButton(page, 'a1')).toBeFocused()
})

test('the Show a folder leaves is placed by its new counts', async ({ page }) => {
  const kept = (folder: string, s: ReturnType<typeof show>, add: number) =>
    matched(folder, s, { add, newOnly: true })
  const cases = [
    {
      s: show(1, 'P'),
      leaves: 'p1',
      stays: 'p2',
      before: 1,
      after: 0,
      to: show(3, 'R'),
      section: 'Nothing to add',
      row: 'P (2001) from p2 2 files. No Episode to add. Change Show',
      adds: 1,
      says: '1 Episode will be added to the Library.',
    },
    {
      s: show(2, 'Q'),
      leaves: 'q1',
      stays: 'q2',
      before: 0,
      after: 1,
      to: show(4, 'S'),
      section: 'Matched',
      row: 'Q (2001) from q2 2 files. 1 Episode will be added to the Library. Already subscribed. It keeps its choice: New Episodes only. Change Show',
      adds: 0,
      says: 'No Episode to add.',
    },
  ]
  await previews(
    page,
    ...cases.flatMap((c) => [
      answer(kept(c.leaves, c.to, c.adds)),
      answer(kept(c.stays, c.s, c.after)),
    ]),
  )
  await searches(page, ...cases.map((c) => found(c.to)))
  await scanned(
    page,
    ...cases.flatMap((c) => [kept(c.leaves, c.s, c.before), kept(c.stays, c.s, c.before)]),
  )

  for (const c of cases) {
    const name = `${c.to.title} (2001)`
    await changeButton(page, c.leaves).click()
    await resultButton(page, name, c.leaves).click()
    await expect(page.getByRole('dialog')).toHaveCount(0)
    await expect(rows(page, c.section).filter({ hasText: c.stays })).toHaveText([c.row])
    await expect(changeButton(page, c.leaves)).toBeFocused()
    await expect(page.getByRole('status')).toHaveText(
      `${c.leaves} is matched to ${name}. 2 files. ${c.says}`,
    )
  }
  await expect(box(page, 'Q (2001) from q2')).toBeChecked()
})

test('a Show that shares its label with the current one is named with its TMDB id', async ({
  page,
}) => {
  const one = show(101, 'Night Ferry', 2020)
  const two = show(102, 'Night Ferry', 2020)
  const late = held(answer(matched('night_ferry', two)))
  await previews(page, late.answer)
  await searches(page, found(one, two), found(one))
  await scanned(page, matched('night_ferry', one, { newOnly: true }))

  await changeButton(page, 'night_ferry').click()
  await expect(picker(page).getByRole('listitem')).toHaveText([
    'Night Ferry (2020), TMDB 101 Current Show',
    'Night Ferry (2020), TMDB 102 Choose',
  ])
  await expect(picker(page).locator('p:not([role])')).toHaveText([
    '2 files. Now matched to Night Ferry (2020), TMDB 101.',
    'Night Ferry (2020), TMDB 101 stays subscribed, and its Episodes already in the Library stay there.',
    'TMDB answers with 20 Shows at most. If yours is not listed, search for its full title.',
  ])
  await resultButton(page, 'Night Ferry (2020), TMDB 102').click()
  await late.heldHit
  await expect(picker(page).getByRole('status')).toHaveText(
    'Reading the files for Night Ferry (2020), TMDB 102.',
  )
  late.release()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(page.getByRole('status')).toHaveText(
    'night_ferry is matched to Night Ferry (2020), TMDB 102. 2 files. 1 Episode will be added to the Library.',
  )

  await changeButton(page, 'night_ferry').click()
  await expect(picker(page).getByRole('listitem')).toHaveText([
    'Night Ferry (2020), TMDB 101 Choose',
  ])
})

// Subscriptions are household-wide and other specs change them, so Stub Other may be in either section.
test('the page reads the answer of the real server', async ({ page }) => {
  const bodies = await saves(page)
  await page.route('https://image.tmdb.org/**', (route) =>
    route.fulfill({ body: png, contentType: 'image/png' }),
  )
  await openPage(page)
  await button(page).click()

  const row = page.getByRole('listitem').filter({ hasText: 'Stub Other (2019) from by_nfo' })
  await expect(row).toContainText('3 files.')
  await row.getByText('1 file not fully used in by_nfo', { exact: true }).click()
  await expect(row.getByText('trailer.mkv: no season and Episode number.')).toBeVisible()
  await expect(rows(page, 'To check')).toHaveText([
    'unknown_2020: 1 file. No certain match on TMDB. Choose a Show',
  ])

  await chooseButton(page, 'unknown_2020').click()
  await expect(field(page)).toHaveValue('unknown')
  await resultButton(page, 'Stub Show (2020)', 'unknown_2020').click()
  await expect(
    rows(page, 'Matched').filter({ hasText: 'Stub Show (2020) from unknown_2020' }),
  ).toContainText('1 file. 1 Episode will be added to the Library.')
  expect(bodies).toEqual([])
})
