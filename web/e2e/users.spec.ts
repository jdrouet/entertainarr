import {
  expect,
  test,
  type Browser,
  type BrowserContext,
  type Page,
  type TestInfo,
} from '@playwright/test'
import { signIn, signInAsAdmin, uniqueName } from './helpers.ts'

const password = 'pw for tests'

async function adminCreatesUser(page: Page, username: string, pw: string): Promise<void> {
  await signInAsAdmin(page)
  await expect(page.getByRole('link', { name: 'Movies', exact: true })).toBeVisible()
  await page.goto('/movies')
  await expect(page.getByLabel('Movie name')).toBeVisible()
  await page.goto('/')
  await page.getByRole('link', { name: 'Manage Users' }).click()
  await expect(page.getByRole('heading', { name: 'Manage Users' })).toBeVisible()
  await page.getByLabel('Username').fill(username)
  await page.getByLabel('Password').fill(pw)
  await page.getByRole('button', { name: 'Create User' }).click()
  await expect(page.getByRole('status')).toHaveText(`Created ${username}.`)
}

async function userPage(
  browser: Browser,
  testInfo: TestInfo,
): Promise<{ context: BrowserContext; page: Page }> {
  const context = await browser.newContext({
    baseURL: testInfo.project.use.baseURL,
    viewport: testInfo.project.use.viewport,
  })
  return { context, page: await context.newPage() }
}

function removeButton(page: Page, username: string) {
  return page.getByRole('button', { name: `Remove ${username}`, exact: true })
}

test('admin creates a user who can sign in', async ({ page, browser }, testInfo) => {
  const name = uniqueName(testInfo)
  await adminCreatesUser(page, name, password)
  await expect(removeButton(page, name)).toBeVisible()
  await expect(page.getByLabel('Username')).toHaveValue('')
  await expect(page.getByLabel('Password')).toHaveValue('')
  await expect(page.getByLabel('Username')).toBeFocused()

  const user = await userPage(browser, testInfo)
  try {
    await signIn(user.page, name, password)
    await expect(user.page.getByText(`Signed in as ${name}`)).toBeVisible()
    await expect(user.page.getByRole('link', { name: 'Manage Users' })).toHaveCount(0)
    await expect(user.page.getByRole('link', { name: 'Movies', exact: true })).toBeVisible()
  } finally {
    await user.context.close()
  }
})

test('duplicate username in another case is refused with a clear message', async ({
  page,
}, testInfo) => {
  const name = uniqueName(testInfo)
  await adminCreatesUser(page, name, password)
  await page.getByLabel('Username').fill(name.toUpperCase())
  await page.getByLabel('Password').fill(password)
  await page.getByRole('button', { name: 'Create User' }).click()
  await expect(page.getByRole('alert')).toHaveText('That username is already taken.')
  await expect(page.getByLabel('Username')).toHaveValue(name.toUpperCase())
  await page.reload()
  await expect(removeButton(page, name)).toBeVisible()
  await expect(removeButton(page, name.toUpperCase())).toHaveCount(0)
})

test('user opening the users page is refused', async ({ page, browser }, testInfo) => {
  const name = uniqueName(testInfo)
  await adminCreatesUser(page, name, password)

  const user = await userPage(browser, testInfo)
  try {
    await signIn(user.page, name, password)
    await expect(user.page.getByText(`Signed in as ${name}`)).toBeVisible()
    const res = await user.page.goto('/users')
    expect(res?.status()).toBe(403)
    await expect(
      user.page.getByRole('heading', { name: 'Only the Admin can manage Users.' }),
    ).toBeVisible()
    await expect(user.page.getByLabel('Username')).toHaveCount(0)
    expect((await user.page.request.get('/api/users')).status()).toBe(403)
  } finally {
    await user.context.close()
  }
})

test('removed user is signed out and cannot sign in again', async ({ page, browser }, testInfo) => {
  const name = uniqueName(testInfo)
  await adminCreatesUser(page, name, password)

  const user = await userPage(browser, testInfo)
  try {
    await signIn(user.page, name, password)
    await expect(user.page.getByText(`Signed in as ${name}`)).toBeVisible()

    page.once('dialog', (d) => void d.dismiss())
    await removeButton(page, name).click()
    await expect(removeButton(page, name)).toBeVisible()

    page.once('dialog', (d) => void d.accept())
    await removeButton(page, name).click()
    await expect(removeButton(page, name)).toHaveCount(0)
    await expect(page.getByRole('status')).toHaveText(`Removed ${name}.`)
    await expect(page.getByRole('heading', { name: 'Users', exact: true })).toBeFocused()

    await user.page.reload()
    await expect(user.page).toHaveURL(/\/sign-in$/)
    await signIn(user.page, name, password)
    await expect(user.page.getByRole('alert')).toHaveText('Wrong username or password.')
  } finally {
    await user.context.close()
  }
})

test('removing a user someone else already removed still clears the row', async ({
  page,
}, testInfo) => {
  const name = uniqueName(testInfo)
  await adminCreatesUser(page, name, password)
  await expect(removeButton(page, name)).toBeVisible()

  const list: unknown = await (await page.request.get('/api/users')).json()
  const id = (list as { id: number; username: string }[]).find((u) => u.username === name)?.id
  expect(id).toBeDefined()
  const gone = await page.request.delete(`/api/users/${String(id)}`, {
    headers: { 'content-type': 'application/json' },
  })
  expect(gone.status()).toBe(204)
  await expect(removeButton(page, name)).toBeVisible()

  // A second real DELETE could hit an id reused by another test's User.
  await page.route(`**/api/users/${String(id)}`, (route) =>
    route.request().method() === 'DELETE' ? route.fulfill({ status: 404 }) : route.continue(),
  )
  page.once('dialog', (d) => void d.accept())
  await removeButton(page, name).click()
  await expect(removeButton(page, name)).toHaveCount(0)
  await expect(page.getByRole('status')).toHaveText(`Removed ${name}.`)
  await expect(page.getByRole('heading', { name: 'Users', exact: true })).toBeFocused()
  await expect(page.getByRole('alert')).toHaveCount(0)
})

test('a stale list response does not hide a newly created user', async ({ page }, testInfo) => {
  const name = uniqueName(testInfo)
  let release: () => void = () => undefined
  const held = new Promise<void>((resolve) => {
    release = resolve
  })
  let fulfilled: () => void = () => undefined
  const done = new Promise<void>((resolve) => {
    fulfilled = resolve
  })
  let first = true
  await page.route('**/api/users', async (route) => {
    if (route.request().method() !== 'GET' || !first) return route.continue()
    first = false
    const response = await route.fetch()
    await held
    await route.fulfill({ response })
    fulfilled()
  })
  await adminCreatesUser(page, name, password)
  await expect(removeButton(page, name)).toBeVisible()
  release()
  await done
  await page.waitForTimeout(500)
  await expect(removeButton(page, name)).toBeVisible()
})

test('removing a user while the list refreshes keeps a newly created user', async ({
  page,
}, testInfo) => {
  const a = uniqueName(testInfo)
  const b = uniqueName(testInfo)
  await adminCreatesUser(page, a, password)
  await expect(removeButton(page, a)).toBeVisible()

  let release: () => void = () => undefined
  const held = new Promise<void>((resolve) => {
    release = resolve
  })
  let isHeld: () => void = () => undefined
  const heldHit = new Promise<void>((resolve) => {
    isHeld = resolve
  })
  let first = true
  await page.route('**/api/users', async (route) => {
    if (route.request().method() !== 'GET' || !first) return route.continue()
    first = false
    const response = await route.fetch()
    isHeld()
    await held
    await route.fulfill({ response })
  })
  await page.getByLabel('Username').fill(b)
  await page.getByLabel('Password').fill(password)
  await page.getByRole('button', { name: 'Create User' }).click()
  await expect(page.getByRole('status')).toHaveText(`Created ${b}.`)
  await heldHit

  page.once('dialog', (d) => void d.accept())
  await removeButton(page, a).click()
  await expect(page.getByRole('status')).toHaveText(`Removed ${a}.`)
  release()
  await expect(removeButton(page, b)).toBeVisible()
  await expect(removeButton(page, a)).toHaveCount(0)
})

test('a failed removal keeps its alert when an earlier reload lands', async ({
  page,
}, testInfo) => {
  const a = uniqueName(testInfo)
  const b = uniqueName(testInfo)
  const c = uniqueName(testInfo)
  await adminCreatesUser(page, a, password)
  await page.getByLabel('Username').fill(b)
  await page.getByLabel('Password').fill(password)
  await page.getByRole('button', { name: 'Create User' }).click()
  await expect(page.getByRole('status')).toHaveText(`Created ${b}.`)
  await expect(removeButton(page, b)).toBeVisible()

  const list: unknown = await (await page.request.get('/api/users')).json()
  const bId = (list as { id: number; username: string }[]).find((u) => u.username === b)?.id
  expect(bId).toBeDefined()
  await page.route(`**/api/users/${String(bId)}`, (route) =>
    route.request().method() === 'DELETE' ? route.fulfill({ status: 500 }) : route.continue(),
  )

  let release: () => void = () => undefined
  const held = new Promise<void>((resolve) => {
    release = resolve
  })
  let isHeld: () => void = () => undefined
  const heldHit = new Promise<void>((resolve) => {
    isHeld = resolve
  })
  let first = true
  await page.route('**/api/users', async (route) => {
    if (route.request().method() !== 'GET' || !first) return route.continue()
    first = false
    isHeld()
    await held
    await route.continue()
  })

  page.once('dialog', (d) => void d.accept())
  await removeButton(page, a).click()
  await expect(page.getByRole('status')).toHaveText(`Removed ${a}.`)
  await heldHit
  const made = await page.request.post('/api/users', {
    headers: { 'content-type': 'application/json' },
    data: { username: c, password },
  })
  expect(made.status()).toBe(201)

  page.once('dialog', (d) => void d.accept())
  await removeButton(page, b).click()
  await expect(page.getByRole('alert')).toBeVisible()
  release()
  await expect(removeButton(page, c)).toBeVisible()
  await expect(page.getByRole('alert')).toBeVisible()
  await expect(removeButton(page, b)).toBeVisible()
})

test('long usernames wrap and every control is reachable by keyboard', async ({
  page,
}, testInfo) => {
  const name = uniqueName(testInfo) + 'x'.repeat(120)
  await adminCreatesUser(page, name, password)
  await expect(removeButton(page, name)).toBeVisible()
  const overflow = await page.evaluate<number>(
    'document.documentElement.scrollWidth - document.documentElement.clientWidth',
  )
  expect(overflow).toBeLessThanOrEqual(0)

  await page.getByRole('link', { name: 'Back to home' }).focus()
  await page.keyboard.press('Tab')
  await expect(page.getByLabel('Username')).toBeFocused()
  await page.keyboard.press('Tab')
  await expect(page.getByLabel('Password')).toBeFocused()
  await page.keyboard.press('Tab')
  await expect(page.getByRole('button', { name: 'Create User' })).toBeFocused()
  const focused = page.locator(':focus')
  for (let i = 0; i < 50; i++) {
    await page.keyboard.press('Tab')
    if ((await focused.getAttribute('aria-label'))?.startsWith('Remove ')) break
  }
  await expect(focused).toHaveRole('button')
  await expect(focused).toHaveAttribute('aria-label', /^Remove /)
})
