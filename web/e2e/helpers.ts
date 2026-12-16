import { expect, type Page, type TestInfo } from '@playwright/test'

export async function signIn(page: Page, username: string, password: string) {
  await page.goto('/sign-in')
  await page.getByLabel('Username').fill(username)
  await page.getByLabel('Password').fill(password)
  await page.getByRole('button', { name: 'Sign in' }).click()
}

export async function signInAsAdmin(page: Page) {
  await signIn(page, 'admin', 'correct horse')
  await expect(page.getByText('Signed in as admin')).toBeVisible()
}

export function uniqueName(testInfo: TestInfo): string {
  return `${testInfo.project.name}-${Math.random().toString(36).slice(2, 8)}`
}

export function hold() {
  let release: () => void = () => undefined
  const released = new Promise<void>((resolve) => {
    release = resolve
  })
  let hit: () => void = () => undefined
  const heldHit = new Promise<void>((resolve) => {
    hit = resolve
  })
  return { release, released, hit, heldHit }
}

// Waits until the held response has reached the page and had time to render.
export async function releaseAndSettle(page: Page, path: string, release: () => void) {
  const landed = page.waitForResponse((r) => new URL(r.url()).pathname === path)
  release()
  await (await landed).finished()
  await page.waitForTimeout(250)
  await page.evaluate('new Promise((resolve) => requestAnimationFrame(() => resolve(0)))')
}
