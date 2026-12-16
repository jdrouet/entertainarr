#!/usr/bin/env bash
set -euo pipefail

n=0 pid= log= addr= base=
dir=$(mktemp -d)
cleanup() {
  [ -z "${pid:-}" ] || kill "$pid" 2>/dev/null || true
  rm -rf "$dir"
}
trap cleanup EXIT

fail() {
  echo "e2e: FAIL: $*" >&2
  if [ -n "${log:-}" ] && [ -f "$log" ]; then cat "$log" >&2; fi
  exit 1
}

# Prints the HTTP status; headers go to $dir/h, the body to $dir/b.
req() {
  local method=$1 path=$2
  shift 2
  curl -s --max-time 5 -X "$method" -D "$dir/h" -o "$dir/b" -w '%{http_code}' "$base$path" "$@"
}

expect_status() {
  [ "$2" = "$1" ] || fail "$3: want $1, got $2"
}

start() {
  log="$dir/log.$((++n))"
  ENTERTAINARR_CONFIG="$dir/config.toml" "$bin" 2>"$log" &
  pid=$!
  addr=
  for _ in $(seq 50); do
    addr=$(sed -n 's/^listening on //p' "$log")
    [ -z "$addr" ] || break
    kill -0 "$pid" 2>/dev/null || fail "server exited before listening"
    sleep 0.1
  done
  [ -n "$addr" ] || fail "server did not report a listen address"
  base="http://$addr"
}

stop() {
  kill "$pid"
  wait "$pid" || true
}

bin=target/debug/entertainarr
hash=$(printf '%s' 'correct horse' | "$bin" hash-password)
cat >"$dir/config.toml" <<EOF
listen = "127.0.0.1:0"
database = "$dir/db.sqlite"
web_dir = "web/dist"

[admin]
username = "admin"
password_hash = "$hash"
EOF

json='content-type: application/json'

start

s=$(req POST /api/sign-in -H "$json" -d '{"username":"admin","password":"wrong"}') || fail "wrong sign-in request"
expect_status 401 "$s" "wrong password"
if grep -qi '^set-cookie:' "$dir/h"; then fail "wrong password set a cookie"; fi

s=$(req GET /api/me) || fail "anonymous /api/me request"
expect_status 401 "$s" "anonymous /api/me"

for p in / /library; do
  s=$(req GET "$p") || fail "anonymous $p request"
  expect_status 303 "$s" "anonymous $p"
  grep -qi '^location: /sign-in' "$dir/h" || fail "anonymous $p does not redirect to /sign-in"
done

s=$(req GET /sign-in) || fail "/sign-in request"
expect_status 200 "$s" "/sign-in"

s=$(req POST /api/sign-in -H "$json" -d '{"username":"admin","password":"correct horse"}') || fail "sign-in request"
expect_status 204 "$s" "sign-in"
cookie=$(grep -i '^set-cookie:' "$dir/h" | sed -n 's/.*\(entertainarr_session=[0-9a-f]\{64\}\).*/\1/p')
[ -n "$cookie" ] || fail "no session cookie"
grep -qi '^set-cookie:.*HttpOnly' "$dir/h" || fail "session cookie is not HttpOnly"

[ -s "$dir/db.sqlite" ] || fail "configured database was not created"

s=$(req GET /api/me -H "cookie: $cookie") || fail "signed-in /api/me request"
expect_status 200 "$s" "signed-in /api/me"
grep -q '"username":"admin"' "$dir/b" || fail "/api/me body lacks the username"
grep -q '"admin":true' "$dir/b" || fail "/api/me does not flag the Admin"
grep -qi '^cache-control: no-store' "$dir/h" || fail "signed-in /api/me is cacheable"
s=$(req GET / -H "cookie: $cookie") || fail "signed-in / request"
expect_status 200 "$s" "signed-in /"
grep -q 'id="app"' "$dir/b" || fail "/ body lacks id=\"app\""
grep -qi '^cache-control: no-store' "$dir/h" || fail "signed-in / is cacheable"

stop
start
s=$(req GET /api/me -H "cookie: $cookie") || fail "/api/me after restart request"
expect_status 200 "$s" "/api/me after restart"

s=$(req POST /api/sign-out -H "cookie: $cookie" -H "$json" -d '{}') || fail "sign-out request"
expect_status 204 "$s" "sign-out"
s=$(req GET /api/me -H "cookie: $cookie") || fail "/api/me after sign-out request"
expect_status 401 "$s" "/api/me after sign-out"

sed 's|^password_hash = .*|password_hash = "not-a-hash"|' "$dir/config.toml" >"$dir/bad.toml"
status=0
ENTERTAINARR_CONFIG="$dir/bad.toml" timeout 10 "$bin" 2>"$dir/bad.log" || status=$?
[ "$status" = 1 ] || fail "invalid password hash: want exit 1, got $status"
grep -qF 'Error: "invalid admin password hash: ' "$dir/bad.log" || fail "invalid password hash: unexpected stderr: $(cat "$dir/bad.log")"

echo "e2e: ok"
