# Admin sessions: opaque cookie token, only its SHA-256 stored

The Admin signs in with a username and password; the server issues an opaque 256-bit random token in an `HttpOnly`, `SameSite=Lax`, `Path=/` cookie (with `Secure` when the request came over HTTPS) and stores only the SHA-256 of the token in SQLite. Sessions expire 30 days after sign-in without sliding (valid while `now < expires_at`); an expired row is deleted when its token is looked up, and each successful sign-in purges all expired rows. A request counts as HTTPS only when the first element of the first `X-Forwarded-Proto` header is `https`, which assumes Traefik overwrites that header from untrusted clients. State-changing `/api` requests (any method other than GET or HEAD) must carry a JSON content type, and the app never sends CORS headers, so an HTML form or a cross-origin `fetch` cannot forge them, including from sibling hosts that `SameSite=Lax` does not cover. Entropy and the clock are injected into the core crate as function pointers, so it stays free of I/O (ADR-0002).

Considered options:

- Signed stateless cookie or JWT: rejected because sign-out cannot revoke it.
- Storing the raw token: rejected because a leaked database would hand out working sessions.
- `getrandom` or `SystemTime` inside core: rejected because ADR-0002 forbids I/O in core.
