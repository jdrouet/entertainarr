import { expect, test } from '@playwright/test'
import { signInAsAdmin, signInAsNewUser } from './helpers.ts'

test('user creates a token, sees it once, and revokes it', async ({
  page,
  playwright,
}, testInfo) => {
  await signInAsNewUser(page, testInfo)
  await page.getByRole('link', { name: 'Access tokens' }).click()
  await expect(page.getByRole('heading', { name: 'Access tokens', level: 1 })).toBeVisible()

  await page.getByLabel('Name').fill('assistant')
  await page.getByRole('button', { name: 'Create token' }).click()
  const token = await page.locator('code').innerText()
  expect(token).toMatch(/^[0-9a-f]{64}$/)
  await expect(page.getByRole('status')).toContainText('Copy this token now.')

  const anonymous = await playwright.request.newContext({
    baseURL: testInfo.project.use.baseURL,
  })
  try {
    const res = await anonymous.get('/api/me', { headers: { authorization: `Bearer ${token}` } })
    expect(res.status()).toBe(401)
  } finally {
    await anonymous.dispose()
  }

  await page.evaluate(
    "window.dispatchEvent(new PageTransitionEvent('pagehide', { persisted: true }))",
  )
  await expect(page.locator('code')).toHaveCount(0)
  await expect(page.getByRole('status')).toHaveCount(0)

  await page.reload()
  const row = page.getByRole('listitem').filter({ hasText: 'assistant' })
  await expect(row).toBeVisible()
  const listed = await page.request.get('/api/access-tokens')
  const [{ created_at }] = (await listed.json()) as { created_at: number }[]
  await expect(row.locator('time')).toHaveAttribute(
    'datetime',
    new Date(created_at * 1000).toISOString(),
  )
  await expect(page.getByText(token)).toHaveCount(0)

  page.once('dialog', (dialog) => void dialog.accept())
  await page.getByRole('button', { name: 'Revoke assistant' }).click()
  await expect(row).toHaveCount(0)
  await page.reload()
  await expect(page.getByRole('heading', { name: 'Your tokens' })).toBeVisible()
  await expect(row).toHaveCount(0)
})

test('revoking the token on screen clears its secret', async ({ page }, testInfo) => {
  await signInAsNewUser(page, testInfo)
  await page.goto('/access-tokens')
  await page.getByLabel('Name').fill('on screen')
  await page.getByRole('button', { name: 'Create token' }).click()
  await expect(page.locator('code')).toBeVisible()

  page.once('dialog', (dialog) => void dialog.accept())
  await page.getByRole('button', { name: 'Revoke on screen' }).click()
  await expect(page.locator('code')).toHaveCount(0)
  await expect(page.getByRole('status')).toHaveCount(0)
})

test('admin sees that only Users have tokens', async ({ page }) => {
  await signInAsAdmin(page)
  await expect(page.getByRole('link', { name: 'Access tokens' })).toHaveCount(0)
  await page.goto('/access-tokens')
  await expect(page.getByRole('heading', { name: 'Only a User has access tokens.' })).toBeVisible()
})
