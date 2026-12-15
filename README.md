# Entertainarr

A single-admin web app. The `entertainarr` binary serves a JSON API and the built web UI.

## Run

Build the web UI, then start the server with a config file:

```sh
cd web && npm ci && npm run build && cd ..
cargo run -p entertainarr
```

The server reads `entertainarr.toml` in the working directory. Set `ENTERTAINARR_CONFIG` to use another path. It logs `listening on <addr>` to stderr when ready.

## Admin password

The config holds an argon2 hash, never the password. Generate it from stdin:

```sh
printf '%s' 'secret' | entertainarr hash-password
```

## Configuration

Example `entertainarr.toml`:

```toml
listen = "0.0.0.0:8080"
database = "/data/entertainarr.sqlite"
web_dir = "web/dist"

[admin]
username = "admin"
password_hash = "$argon2id$..."
```

Each key can be overridden by an environment variable, which takes precedence over the file.

| Key                   | Environment variable               | Default    |
| --------------------- | ---------------------------------- | ---------- |
| `listen`              | `ENTERTAINARR_LISTEN`              | required   |
| `database`            | `ENTERTAINARR_DATABASE`            | required   |
| `web_dir`             | `ENTERTAINARR_WEB_DIR`             | `web/dist` |
| `admin.username`      | `ENTERTAINARR_ADMIN_USERNAME`      | required   |
| `admin.password_hash` | `ENTERTAINARR_ADMIN_PASSWORD_HASH` | required   |

In a compose file, write each `$` in the hash as `$$`, because compose interpolates `$`.

## Behind a reverse proxy

The server marks the session cookie `Secure` when `X-Forwarded-Proto` is `https`. The proxy must overwrite that header, not pass the client's value through. Traefik does this by default, so do not set `forwardedHeaders.insecure`.

## Checks

`just check` runs formatting, clippy, the Rust tests, the web type check and build, and an end-to-end script against the built binary.
