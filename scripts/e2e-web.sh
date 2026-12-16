#!/usr/bin/env bash
# Browser e2e in the pinned Playwright image, with host networking because the server binds 127.0.0.1.
set -euo pipefail

pid=
dir=$(mktemp -d)
cleanup() {
  status=$?
  if [ -n "$pid" ]; then
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  fi
  rm -rf "$dir"
  exit "$status"
}
trap cleanup EXIT

bin=target/debug/entertainarr
hash=$(printf '%s' 'correct horse' | "$bin" hash-password)
cat >"$dir/config.toml" <<CONFIG
listen = "127.0.0.1:0"
database = "$dir/db.sqlite"
web_dir = "web/dist"
tmdb = { access_token = "e2e-dummy-token" }

[admin]
username = "admin"
password_hash = "$hash"
CONFIG

log="$dir/log"
ENTERTAINARR_CONFIG="$dir/config.toml" "$bin" 2>"$log" &
pid=$!
addr=
for _ in $(seq 50); do
  addr=$(sed -n 's/^listening on //p' "$log")
  [ -z "$addr" ] || break
  if ! kill -0 "$pid" 2>/dev/null; then
    echo "e2e-web: server exited before listening" >&2
    cat "$log" >&2
    exit 1
  fi
  sleep 0.1
done
if [ -z "$addr" ]; then
  echo "e2e-web: server did not report a listen address" >&2
  cat "$log" >&2
  exit 1
fi

version=$(node -p "require('./web/node_modules/@playwright/test/package.json').version")
status=0
docker run --rm --network host --ipc=host --user "$(id -u):$(id -g)" \
  -e HOME=/tmp -e BASE_URL="http://$addr" -v "$PWD/web:/web" -w /web \
  "mcr.microsoft.com/playwright:v$version-noble" node_modules/.bin/playwright test || status=$?
if [ "$status" -ne 0 ]; then cat "$log" >&2; fi
exit "$status"
