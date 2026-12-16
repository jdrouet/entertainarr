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

# An env override from the caller must not mask what the config file says.
app_env=(env -u ENTERTAINARR_TMDB_ACCESS_TOKEN -u ENTERTAINARR_TMDB_BASE_URL)

start() {
  log="$dir/log.$((++n))"
  ENTERTAINARR_CONFIG="$dir/config.toml" "${app_env[@]}" "$bin" 2>"$log" &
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
  if grep -qF 'e2e-dummy-token' "$log"; then fail "startup log echoes the token"; fi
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
tmdb = { access_token = "e2e-dummy-token" }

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

s=$(req POST /api/users -H "cookie: $cookie" -H "$json" -d '{"username":"  alice  ","password":"alice pw"}') || fail "create alice request"
expect_status 201 "$s" "create alice"
alice_id=$(sed -n 's/^{"id":\([0-9][0-9]*\),"username":"alice"}$/\1/p' "$dir/b")
[ -n "$alice_id" ] || fail "create alice: unexpected body: $(cat "$dir/b")"

s=$(req POST /api/users -H "cookie: $cookie" -H "$json" -d '{"username":"ALICE","password":"x"}') || fail "duplicate alice request"
expect_status 409 "$s" "duplicate alice"
grep -qF '"username already taken"' "$dir/b" || fail "duplicate alice: unexpected body: $(cat "$dir/b")"

s=$(req POST /api/users -H "cookie: $cookie" -H "$json" -d '{"username":"Admin","password":"x"}') || fail "reserved Admin name request"
expect_status 409 "$s" "reserved Admin name"

s=$(req POST /api/sign-in -H "$json" -d '{"username":"alice","password":"alice pw"}') || fail "alice sign-in request"
expect_status 204 "$s" "alice sign-in"
alice_cookie=$(grep -i '^set-cookie:' "$dir/h" | sed -n 's/.*\(entertainarr_session=[0-9a-f]\{64\}\).*/\1/p')
[ -n "$alice_cookie" ] || fail "no session cookie for alice"

s=$(req GET /api/me -H "cookie: $alice_cookie") || fail "alice /api/me request"
expect_status 200 "$s" "alice /api/me"
grep -qF '"username":"alice"' "$dir/b" || fail "alice /api/me lacks the username"
grep -qF '"admin":false' "$dir/b" || fail "alice /api/me flags the Admin"

s=$(req GET /api/users -H "cookie: $alice_cookie") || fail "alice list users request"
expect_status 403 "$s" "alice lists users"
s=$(req POST /api/users -H "cookie: $alice_cookie" -H "$json" -d '{"username":"bob","password":"x"}') || fail "alice create user request"
expect_status 403 "$s" "alice creates a user"
grep -qF '"error":' "$dir/b" || fail "alice create user: unexpected body: $(cat "$dir/b")"
s=$(req GET /users -H "cookie: $alice_cookie") || fail "alice /users request"
expect_status 403 "$s" "alice opens /users"
grep -q 'id="app"' "$dir/b" || fail "alice /users body lacks id=\"app\""
s=$(req GET /users -H "cookie: $cookie") || fail "Admin /users request"
expect_status 200 "$s" "Admin opens /users"

s=$(req GET /api/users -H "cookie: $cookie") || fail "Admin list users request"
expect_status 200 "$s" "Admin lists users"
grep -qF "{\"id\":$alice_id,\"username\":\"alice\"}" "$dir/b" || fail "Admin list lacks alice: $(cat "$dir/b")"

# Smoke check that the routes reach the real SQLite store; behaviour is covered by the http tests.
s=$(req GET /api/subscriptions -H "cookie: $cookie") || fail "Admin list subscriptions request"
expect_status 200 "$s" "Admin lists subscriptions"
[ "$(cat "$dir/b")" = '[]' ] || fail "Admin list subscriptions: unexpected body: $(cat "$dir/b")"
s=$(req GET /api/subscriptions/1/episodes -H "cookie: $cookie") || fail "Admin episodes request"
expect_status 404 "$s" "Admin episodes of an unknown Show"
[ "$(cat "$dir/b")" = '{"error":"unknown Show"}' ] || fail "Admin episodes: unexpected body: $(cat "$dir/b")"

stop
start
s=$(req GET /api/me -H "cookie: $cookie") || fail "/api/me after restart request"
expect_status 200 "$s" "/api/me after restart"

s=$(req GET /api/me -H "cookie: $alice_cookie") || fail "alice /api/me after restart request"
expect_status 200 "$s" "alice /api/me after restart"
grep -qF '"username":"alice"' "$dir/b" || fail "alice /api/me after restart lacks the username"
s=$(req GET /api/users -H "cookie: $cookie") || fail "Admin list users after restart request"
expect_status 200 "$s" "Admin lists users after restart"
grep -qF "{\"id\":$alice_id,\"username\":\"alice\"}" "$dir/b" || fail "Admin list after restart lacks alice: $(cat "$dir/b")"

s=$(req DELETE "/api/users/$alice_id" -H "cookie: $alice_cookie" -H "$json") || fail "alice removes herself request"
expect_status 403 "$s" "alice removes a user"
s=$(req DELETE "/api/users/$alice_id" -H "cookie: $cookie" -H "$json") || fail "Admin removes alice request"
expect_status 204 "$s" "Admin removes alice"
s=$(req DELETE "/api/users/$alice_id" -H "cookie: $cookie" -H "$json") || fail "Admin removes alice again request"
expect_status 404 "$s" "Admin removes alice again"
s=$(req GET /api/me -H "cookie: $alice_cookie") || fail "alice /api/me after removal request"
expect_status 401 "$s" "alice /api/me after removal"
s=$(req POST /api/sign-in -H "$json" -d '{"username":"alice","password":"alice pw"}') || fail "alice sign-in after removal request"
expect_status 401 "$s" "alice sign-in after removal"

s=$(req POST /api/sign-out -H "cookie: $cookie" -H "$json" -d '{}') || fail "sign-out request"
expect_status 204 "$s" "sign-out"
s=$(req GET /api/me -H "cookie: $cookie") || fail "/api/me after sign-out request"
expect_status 401 "$s" "/api/me after sign-out"

sed 's|^password_hash = .*|password_hash = "not-a-hash"|' "$dir/config.toml" >"$dir/bad.toml"
status=0
ENTERTAINARR_CONFIG="$dir/bad.toml" timeout 10 "${app_env[@]}" "$bin" 2>"$dir/bad.log" || status=$?
[ "$status" = 1 ] || fail "invalid password hash: want exit 1, got $status"
grep -qF 'Error: "invalid admin password hash: ' "$dir/bad.log" || fail "invalid password hash: unexpected stderr: $(cat "$dir/bad.log")"
if grep -qF 'e2e-dummy-token' "$dir/bad.log"; then fail "invalid password hash: stderr echoes the token"; fi

sed '/^tmdb = /d' "$dir/config.toml" >"$dir/no-token.toml"
status=0
ENTERTAINARR_CONFIG="$dir/no-token.toml" timeout 10 "${app_env[@]}" "$bin" 2>"$dir/no-token.log" || status=$?
[ "$status" = 1 ] || fail "missing TMDB token: want exit 1, got $status"
grep -qF 'missing tmdb.access_token' "$dir/no-token.log" || fail "missing TMDB token: unexpected stderr: $(cat "$dir/no-token.log")"
if grep -qF 'e2e-dummy-token' "$dir/no-token.log"; then fail "missing TMDB token: stderr echoes the token"; fi

sed 's|^tmdb = .*|tmdb = { access_token = "e2e-dummy-token" |' "$dir/config.toml" >"$dir/malformed.toml"
status=0
ENTERTAINARR_CONFIG="$dir/malformed.toml" timeout 10 "${app_env[@]}" "$bin" 2>"$dir/malformed.log" || status=$?
[ "$status" = 1 ] || fail "malformed config: want exit 1, got $status"
grep -qF 'invalid configuration' "$dir/malformed.log" || fail "malformed config: unexpected stderr: $(cat "$dir/malformed.log")"
if grep -qF 'e2e-dummy-token' "$dir/malformed.log"; then fail "malformed config: stderr echoes the token"; fi

sed 's|^tmdb = .*|tmdb = "e2e-dummy-token"|' "$dir/config.toml" >"$dir/wrong-type.toml"
status=0
ENTERTAINARR_CONFIG="$dir/wrong-type.toml" timeout 10 "${app_env[@]}" "$bin" 2>"$dir/wrong-type.log" || status=$?
[ "$status" = 1 ] || fail "wrong-type tmdb: want exit 1, got $status"
grep -qF 'invalid configuration' "$dir/wrong-type.log" || fail "wrong-type tmdb: unexpected stderr: $(cat "$dir/wrong-type.log")"
if grep -qF 'e2e-dummy-token' "$dir/wrong-type.log"; then fail "wrong-type tmdb: stderr echoes the token"; fi

echo "e2e: ok"
