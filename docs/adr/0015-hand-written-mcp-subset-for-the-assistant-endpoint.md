# A hand-written MCP subset serves the assistant endpoint

The assistant endpoint is `POST /mcp`, inside the app (#267, ADR-0014). It speaks a subset of the Model Context Protocol over streamable HTTP (revision 2025-06-18, also valid for 2025-03-26), written by hand on `serde_json`. The route sits outside `/api`. The session gate lets `/mcp` through and the handler never reads the cookie (ADR-0003, ADR-0014).

The handler checks in a fixed order:

1. Bearer token, checked by the `AccessTokens` use case. Every failure (no header, another scheme, unknown or revoked token) gets the same `401`, with `WWW-Authenticate: Bearer` and `{"error":"invalid access token"}`. Auth runs first, so an unauthenticated caller learns nothing about the other checks.
2. Origin. A request with an `Origin` header gets `403`. Assistants are not browsers and send none, so refusing any Origin is the smallest policy that meets the spec's rule against cross-site requests.
3. `MCP-Protocol-Version`. An absent header is accepted. A value other than `2025-06-18` or `2025-03-26` gets `400`.
4. HTTP method. Only POST is served. Anything else gets `405` with `Allow: POST`, because there is no SSE stream and no session.
5. Body. One JSON-RPC message per POST, with no batching. A request gets `200` and one JSON response. A notification gets `202` with an empty body. The body is read only after the checks above, and a body over 64 KiB gets `413`. A missing `id` makes a notification, and `"id":null` is still a request. The server never sends requests, so a message without `method` (a client response) is invalid.

Envelope errors (`-32700` parse error, `-32600` invalid request) get HTTP `400` with `"id":null`. Method-level errors get `200` with the request's id. Tool results are paged at 200 items, with an opaque cursor.

Considered options:

- The `rmcp` crate: rejected. It brings a dependency tree for a handful of methods. The only dependency added is `serde_json`, which is already compiled through axum.
- SSE: rejected. Nothing streams.
- Sessions (`Mcp-Session-Id`): rejected. The reads are stateless.
- An Origin allow-list: rejected, for the reason in step 2.
- No size limit on tool results: rejected. A large Library would flood the assistant's context.

Consequences:

- Protocol versions are maintained by hand.
- A browser-based MCP client cannot connect directly.
- A client that needs OAuth discovery must be configured with a static `Authorization` header.
- Offset paging can skip or repeat an item if the data changes between pages.
- Subscriptions are household-wide, so the endpoint exposes them to any User's token (ADR-0006).
