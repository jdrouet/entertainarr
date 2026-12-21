# Access tokens open the assistant endpoint only

A User can create access tokens so their AI assistant acts as them at the assistant endpoint (#265, #267). A token is an opaque 256-bit random value, hex-encoded. Only its SHA-256 is stored, in `access_tokens`, as sessions are (ADR-0007). The token is shown once, when it is created. The list shows each token's name and creation date.

A token has a name. Names are trimmed, must not be blank and are at most 100 characters. Duplicate names are allowed. Revoking a token deletes its row. A token stays valid until it is revoked or its User is removed. A User lists and revokes only their own tokens, and another User's token id gets the same answer as an unknown id. The Admin has no tokens, because the Admin is not a User (ADR-0006).

A token ends with its User: the table has a foreign key with `ON DELETE CASCADE`, and the lookup joins `users` (ADR-0008). Entropy and the clock are passed into the use case (ADR-0002, ADR-0007).

A token is accepted only as `Authorization: Bearer` at the assistant endpoint (#267). The session gate reads only the cookie, so a token cannot open `/api` or a web page.

Considered options:

- Reuse session cookies for the assistant: rejected. A 30-day browser credential would be handed to a third-party program, and the User could not revoke it apart from their browser.
- Let tokens sign in to `/api` or web pages: rejected. A leaked assistant token would become full read and write access as the User.
- Token expiry: rejected for now, by user decision. A token stays valid until it is revoked or its User is removed.
- Per-token scopes or permissions: rejected. The assistant is read-only (#265), so there is nothing to scope.
- The Admin managing other Users' tokens: rejected for now. The Admin is not a User.
- A separate stdio program: rejected by user decision on 2026-12-20. The MCP server runs inside the app, over HTTP.

Consequences:

- A leaked token reads its owner's data until the owner revokes it.
- Tokens have no expiry.
- Removing a User ends their tokens.
