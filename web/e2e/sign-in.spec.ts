import { expect, test, type Page } from '@playwright/test'

const home = /\/$/
const signInUrl = /\/sign-in$/

async function signIn(page: Page, password: string) {
  await page.goto('/sign-in')
  await page.getByLabel('Username').fill('admin')
  await page.getByLabel('Password').fill(password)
  await page.getByRole('button', { name: 'Sign in' }).click()
}

async function signInAsAdmin(page: Page) {
  await signIn(page, 'correct horse')
  await expect(page.getByText('Signed in as admin')).toBeVisible()
}

test('wrong password shows an error and stays signed out', async ({ page }) => {
  await signIn(page, 'wrong')
  await expect(page.getByRole('alert')).toHaveText('Wrong username or password.')
  await expect(page).toHaveURL(signInUrl)
  expect(await page.context().cookies()).toEqual([])
})

test('right password reaches the home page', async ({ page }) => {
  await signIn(page, 'correct horse')
  await expect(page).toHaveURL(home)
  await expect(page.getByRole('heading', { name: 'Entertainarr' })).toBeVisible()
  await expect(page.getByText('Signed in as admin')).toBeVisible()
})

test('reload keeps the user signed in', async ({ page }) => {
  await signInAsAdmin(page)
  await page.reload()
  await expect(page.getByText('Signed in as admin')).toBeVisible()
  await expect(page).toHaveURL(home)
})

test('sign-out returns to sign-in and Back does not show home', async ({ page }) => {
  await signInAsAdmin(page)
  await page.getByRole('button', { name: 'Sign out' }).click()
  await expect(page).toHaveURL(signInUrl)
  await expect(page.getByRole('heading', { name: 'Sign in' })).toBeVisible()
  await page.goBack()
  await expect(page).toHaveURL(signInUrl)
  await expect(page.getByText('Signed in as admin')).toHaveCount(0)
  await expect(page.getByRole('heading', { name: 'Sign in' })).toBeVisible()
})

test('opening home while signed out lands on sign-in', async ({ page }) => {
  await page.goto('/')
  await expect(page).toHaveURL(signInUrl)
  await expect(page.getByRole('heading', { name: 'Sign in' })).toBeVisible()
})
