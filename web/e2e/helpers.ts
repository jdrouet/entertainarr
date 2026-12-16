import { expect, type Page } from '@playwright/test'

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
