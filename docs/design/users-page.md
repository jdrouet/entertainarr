# User management page (story #9, PR5)

The app has no design system yet: it is unstyled semantic HTML. This page stays that way, with no CSS, no tokens and no new dependencies. Copy and patterns follow the sign-in page: `<label>` wrapping the input, `role="alert"` for errors, full-page navigation through `location.assign` and plain links.

## Job

When a new person joins the household, the Admin wants to give them a sign-in, or remove one, so that each person can sign in with their own account.

## Flow

1. The Admin signs in and lands on home (`/`). Home shows a **Manage Users** link (`<a href="/users">`) after "Signed in as X". Only the Admin sees this link (`admin: true` from `/api/me`).
2. `/users` loads `/api/me`, then `GET /api/users`, and shows the form and the list.
3. To create a User, the Admin enters a Username and Password and selects **Create User**. The new User appears in the list.
4. To remove a User, the Admin selects **Remove** on that User's row and confirms. The row disappears.
5. Exit: the **Back to home** link (`<a href="/">`) on every state of the page.

A User (non-Admin) who opens `/users` gets HTTP 403 with the SPA page. The page shows the refusal and does not call `/api/users`.

## Layout (`/users`, Admin)

```
h1  Manage Users
a   Back to home
h2  Create a User
form
  label Username  [input name=username autocomplete=off required]
  label Password  [input name=password type=password autocomplete=new-password required]
  p role=alert    (form error, only when set)
  button[type=submit]  Create User
p role=status     (success message, always in the DOM, empty by default)
h2  Users
p role=alert      (list or remove error, only when set)
ul
  li  alice  button "Remove" (aria-label "Remove alice")
  li  bob    button "Remove" (aria-label "Remove bob")
```

The form comes before the list, so that on a phone the primary action is visible without scrolling. The list uses `<ul>` in API order (sorted by name). Each `<li>` holds the username as text, then a `<button type="button">`.

## Refusal (`/users`, User)

```
h1  Only the Admin can manage Users.
a   Back to home
```

## Accessible names (Playwright targets)

| Element | Locator |
|---|---|
| Home link | `getByRole('link', { name: 'Manage Users' })` |
| Page heading | `getByRole('heading', { name: 'Manage Users' })` |
| Back link | `getByRole('link', { name: 'Back to home' })` |
| Fields | `getByLabel('Username')`, `getByLabel('Password')` |
| Create | `getByRole('button', { name: 'Create User' })` |
| Per-row remove | `getByRole('button', { name: 'Remove <username>' })`. The `aria-label` starts with the visible text "Remove", as WCAG 2.5.3 Label in Name requires. |
| List | `getByRole('listitem').filter({ hasText: '<username>' })` |
| Refusal | `getByRole('heading', { name: 'Only the Admin can manage Users.' })` |
| Messages | `getByRole('alert')` for errors, `getByRole('status')` for success |

## States

| State | What the user sees |
|---|---|
| `/api/me` pending | Nothing. This matches home today. |
| 401 on any call (`/api/me`, `/api/users`, POST, DELETE) | `location.assign('/sign-in')` |
| Non-Admin | Refusal view (see above) |
| List loading | `<p>Loading Users…</p>` in place of the `ul`. The form is already usable. |
| List empty | `<p>No Users yet.</p>` in place of the `ul` |
| List load failed | Alert under the "Users" h2: "Something went wrong. Try again." |
| Creating | **Create User** is `disabled` until the response arrives, which prevents a double submit. The previous messages are cleared on submit. |
| Created (201) | The User is added to the list in name order (re-fetch `GET /api/users`). Both fields are reset. The status shows "Created <username>." with the trimmed name from the response. Focus returns to Username, ready for the next person. |
| 409 | Form alert: "That username is already taken." The fields keep their values. |
| 400 | Form alert: "Enter a username and a password." |
| Other or network error | Form alert: "Something went wrong. Try again." |
| Remove: dialog cancelled | No request is sent and nothing changes. |
| Removed (204), or 404 (already gone) | Remove the row. The status shows "Removed <username>." and focus moves to the "Users" h2 (`tabindex="-1"`). A 404 means the User no longer exists, which is the outcome the Admin wanted, so it is not an error. |
| Remove: other error | The row stays. The list alert shows "Something went wrong. Try again." |

Status messages are cleared on the next create or remove action. Errors are text in an alert and never rely on color.

## Remove confirmation

**Decision: native `confirm()` with the text `Remove <username>? They will be signed out and cannot sign in again.`**

Removing a User cannot be undone. It ends the User's sessions at once, and the Admin would have to re-create the account with a new password. One stray tap on a phone row should not cause that. A native dialog costs one line, needs no state or extra markup, and is keyboard- and screen-reader-accessible on every browser. It also traps focus correctly by default. An inline "Are you sure?" row would need extra state, focus management and copy, for no gain at this scale. Playwright handles the dialog with `page.once('dialog', (d) => d.accept())` before the click, and a cancel test can use `d.dismiss()`.

## Accessibility

- Tab order: Back to home, Username, Password, Create User, then each Remove button in list order. Everything is native elements, so Enter and Space work without extra code.
- Labels wrap the inputs, as on sign-in. Placeholders are not used.
- The form error `role="alert"` is rendered only when it is set, as on sign-in, so that it is announced. `role="status"` stays mounted so that its text changes are announced politely.
- Focus after create: Username. Focus after remove: the "Users" h2, because the button that had focus no longer exists.
- Default browser focus rings are kept. The page has no CSS that could remove them.
- 390px phone: unstyled block flow wraps naturally. Native buttons and inputs meet the 24x24 px minimum target size. Long usernames wrap, and nothing scrolls horizontally.

## Copy (exact strings)

`Manage Users` · `Back to home` · `Create a User` · `Username` · `Password` · `Create User` · `Users` · `Remove` (aria-label `Remove <username>`) · `Loading Users…` · `No Users yet.` · `Created <username>.` · `Removed <username>.` · `That username is already taken.` · `Enter a username and a password.` · `Something went wrong. Try again.` · `Only the Admin can manage Users.` · confirm: `Remove <username>? They will be signed out and cannot sign in again.`

## Affected surfaces (hints for the architect)

- Home view in `web/src/App.svelte`: parse `admin` from `/api/me`, add the Admin-only link, and route `/users`.
- A new `/users` view, `Users.svelte` in the plan.
- `web/e2e/`: the new users spec and a shared sign-in helper.

## UI acceptance criteria

1. Admin home shows the link "Manage Users". User home does not show it.
2. On `/users`, the Admin sees the h1 "Manage Users", the form and the list. Each row has a "Remove <username>" button.
3. After a successful create: the row appears, both fields are empty, Username has focus, and the status reads "Created <username>.".
4. Creating `ALICE` when `alice` exists shows the alert "That username is already taken." and adds no row.
5. A User who opens `/users` gets a 403 response, sees the h1 "Only the Admin can manage Users." and no form.
6. Remove, then accept the dialog: the row is gone and the status reads "Removed <username>.". Dismissing the dialog leaves the row in place.
7. At 390px width, the page has no horizontal scroll and every control can be reached with the keyboard alone.

## Open questions

None blocking. The page has no "Sign out" button. The Admin goes back to home to sign out. Add a "Sign out" button here only if it is asked for.
