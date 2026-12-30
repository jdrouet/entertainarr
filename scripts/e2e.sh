#!/usr/bin/env bash
set -euo pipefail

n=0 pid= spid= dpid= tpid= xpid= mpid= opid= rpid= lpid= kpid= log= addr= base=
dir=$(mktemp -d)
cleanup() {
  [ -z "${pid:-}" ] || kill "$pid" 2>/dev/null || true
  [ -z "${spid:-}" ] || kill "$spid" 2>/dev/null || true
  [ -z "${dpid:-}" ] || kill "$dpid" 2>/dev/null || true
  [ -z "${tpid:-}" ] || kill "$tpid" 2>/dev/null || true
  [ -z "${xpid:-}" ] || kill "$xpid" 2>/dev/null || true
  [ -z "${mpid:-}" ] || kill "$mpid" 2>/dev/null || true
  [ -z "${opid:-}" ] || kill "$opid" 2>/dev/null || true
  [ -z "${rpid:-}" ] || kill "$rpid" 2>/dev/null || true
  [ -z "${lpid:-}" ] || kill "$lpid" 2>/dev/null || true
  [ -z "${kpid:-}" ] || kill "$kpid" 2>/dev/null || true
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
app_env=(env -u ENTERTAINARR_TMDB_ACCESS_TOKEN -u ENTERTAINARR_TMDB_BASE_URL
  -u ENTERTAINARR_PROWLARR_URL -u ENTERTAINARR_PROWLARR_API_KEY -u ENTERTAINARR_TORRENT_URL -u ENTERTAINARR_TORRENT_USERNAME -u ENTERTAINARR_TORRENT_PASSWORD
  -u ENTERTAINARR_RELEASES_PREFERRED_RESOLUTION -u ENTERTAINARR_RELEASES_FALLBACK_RESOLUTION -u ENTERTAINARR_RELEASES_PREFERRED_AUDIO -u ENTERTAINARR_RELEASES_FALLBACK_AUDIO -u ENTERTAINARR_RELEASES_MAX_SIZE_MIB -u ENTERTAINARR_LIBRARY_TV -u ENTERTAINARR_LIBRARY_MOVIES -u ENTERTAINARR_LIBRARY_MUSIC
  -u ENTERTAINARR_SCHEDULE_SEARCH_INTERVAL_SECS -u ENTERTAINARR_SCHEDULE_SEARCH_SPACING_SECS)

# Extra arguments are env assignments for this start; $config picks the file.
# The waits tolerate a missing file: a background command creates it only once its shell runs.
start() {
  log="$dir/log.$((++n))"
  ENTERTAINARR_CONFIG="${config:-$dir/config.toml}" "${app_env[@]}" "$@" "$bin" 2>"$log" >"$log.out" &
  pid=$!
  addr=
  for _ in $(seq 50); do
    addr=$(sed -n 's/^listening on //p' "$log" 2>/dev/null || true)
    [ -z "$addr" ] || break
    kill -0 "$pid" 2>/dev/null || fail "server exited before listening"
    sleep 0.1
  done
  [ -n "$addr" ] || fail "server did not report a listen address"
  base="http://$addr"
  if grep -qF 'e2e-token' "$log"; then fail "startup log echoes the token"; fi
}

stop() {
  kill "$pid"
  wait "$pid" || true
}

# Prints the address a stub reports on its stdout file, or fails if it exits or stays silent.
listen_addr() {
  local found=
  for _ in $(seq 50); do
    found=$(sed -n 's/^listening on //p' "$1" 2>/dev/null || true)
    [ -z "$found" ] || { echo "$found"; return 0; }
    kill -0 "$2" 2>/dev/null || fail "$3 exited before listening"
    sleep 0.1
  done
  fail "$3 did not report a listen address"
}

bin=target/debug/entertainarr
python3 scripts/tmdb-stub.py 2>"$dir/stub.log" >"$dir/stub.out" &
spid=$!
stub=$(listen_addr "$dir/stub.out" "$spid" "TMDB stub")
# A copy, so the schedule section can add an Album between refresh passes.
cp -r scripts/musicbrainz-fixtures "$dir/musicbrainz"
python3 scripts/musicbrainz-stub.py "$dir/musicbrainz" 2>"$dir/musicbrainz-stub.log" >"$dir/musicbrainz-stub.out" &
mpid=$!
mbstub=$(listen_addr "$dir/musicbrainz-stub.out" "$mpid" "MusicBrainz stub")
# Every start uses the stub, never the real MusicBrainz.
app_env+=(ENTERTAINARR_MUSICBRAINZ_BASE_URL="http://$mbstub")
# One download for the import section: its folder under the downloads root is what the stub lists.
release="$dir/downloads/Stub.Show.S01E01.1080p.WEB"
mkdir -p "$release/Sample" "$dir/library" "$dir/movies" "$dir/music"
head -c 3000 /dev/urandom >"$release/Stub.Show.S01E01.1080p.WEB.mkv"
head -c 1000 /dev/urandom >"$release/Stub.Show.S01E01.1080p.WEB.mp4"
head -c 5000 /dev/urandom >"$release/Sample/stub.show.s01e01.sample.mkv"
echo subtitles >"$release/Stub.Show.S01E01.1080p.WEB.srt"
echo info >"$release/Stub.Show.S01E01.1080p.WEB.nfo"
python3 scripts/download-stub.py --auth --downloads "$dir/downloads" 2>"$dir/download-stub.log" >"$dir/download-stub.out" &
dpid=$!
dstub=$(listen_addr "$dir/download-stub.out" "$dpid" "download stub")
hash=$(printf '%s' 'correct horse' | "$bin" hash-password)
cat >"$dir/config.toml" <<EOF
listen = "127.0.0.1:0"
database = "$dir/db.sqlite"
web_dir = "web/dist"
tmdb = { base_url = "http://$stub", access_token = "e2e-token" }
prowlarr = { url = "http://$dstub", api_key = "e2e-prowlarr-key" }
torrent = { url = "http://$dstub", username = "e2e", password = "e2e-torrent-pw" }
library = { tv = "$dir/library", movies = "$dir/movies", music = "$dir/music" }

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

s=$(req POST /api/access-tokens -H "cookie: $alice_cookie" -H "$json" -d '{"name":"assistant"}') || fail "alice create access token request"
expect_status 201 "$s" "alice creates an access token"
token=$(sed -n 's/.*"token":"\([0-9a-f]\{64\}\)".*/\1/p' "$dir/b"); [ -n "$token" ] || fail "no access token in: $(cat "$dir/b")"
token_id=$(sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p' "$dir/b"); [ -n "$token_id" ] || fail "no access token id in: $(cat "$dir/b")"
s=$(req GET /api/access-tokens -H "cookie: $alice_cookie") || fail "alice list access tokens request"
expect_status 200 "$s" "alice lists access tokens"
grep -qF '"name":"assistant"' "$dir/b" || fail "access token list lacks the name: $(cat "$dir/b")"
grep -qF '"created_at":' "$dir/b" || fail "access token list lacks created_at: $(cat "$dir/b")"
if grep -qF "$token" "$dir/b"; then fail "token list shows the secret"; fi
s=$(req GET /api/me -H "authorization: Bearer $token") || fail "bearer /api/me request"
expect_status 401 "$s" "access token on /api/me"
s=$(req GET / -H "authorization: Bearer $token") || fail "bearer / request"
expect_status 303 "$s" "access token on /"
s=$(req GET /api/access-tokens -H "cookie: $cookie") || fail "Admin list access tokens request"
expect_status 403 "$s" "Admin lists access tokens"
ping='{"jsonrpc":"2.0","id":1,"method":"ping"}'
s=$(req POST /mcp -H "authorization: Bearer $token" -H "$json" -d "$ping") || fail "assistant ping request"
expect_status 200 "$s" "assistant ping"
grep -qF '"result":{}' "$dir/b" || fail "assistant ping: unexpected body: $(cat "$dir/b")"
init='{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}'
s=$(req POST /mcp -H "authorization: Bearer $token" -H "$json" -d "$init") || fail "assistant initialize request"
expect_status 200 "$s" "assistant initialize"
grep -qF '"protocolVersion":"2025-06-18"' "$dir/b" || fail "assistant initialize: unexpected body: $(cat "$dir/b")"
s=$(req POST /mcp -H "authorization: Bearer $token" -H "$json" -d '{"jsonrpc":"2.0","id":3,"method":"tools/list"}') || fail "assistant tools/list request"
expect_status 200 "$s" "assistant tools/list"
grep -qF '"name":"watched"' "$dir/b" || fail "assistant tools/list: unexpected body: $(cat "$dir/b")"
s=$(req POST /mcp -H "authorization: Bearer $token" -H "$json" -d '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"watched"}}') || fail "assistant watched request"
expect_status 200 "$s" "assistant watched"
grep -qF '"isError":false' "$dir/b" || fail "assistant watched: unexpected body: $(cat "$dir/b")"
s=$(req POST /mcp -H "authorization: Bearer $token" -H "$json" -d '{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"library"}}') || fail "assistant library request"
expect_status 200 "$s" "assistant library"
grep -qF '"isError":false' "$dir/b" || fail "assistant library: unexpected body: $(cat "$dir/b")"
s=$(req POST /mcp -H "authorization: Bearer $token" -H "$json" -d '{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"subscriptions"}}') || fail "assistant subscriptions request"
expect_status 200 "$s" "assistant subscriptions"
grep -qF '"isError":false' "$dir/b" || fail "assistant subscriptions: unexpected body: $(cat "$dir/b")"
s=$(req POST /mcp -H "$json" -d "$ping") || fail "assistant ping without token request"
expect_status 401 "$s" "assistant ping without a token"
s=$(req POST /mcp -H "cookie: $alice_cookie" -H "$json" -d "$ping") || fail "assistant ping with cookie request"
expect_status 401 "$s" "assistant ping with a session cookie only"
s=$(req POST /mcp -H "authorization: Bearer $token" -H "origin: http://evil.example" -H "$json" -d "$ping") || fail "assistant ping with origin request"
expect_status 403 "$s" "assistant ping with an Origin"
s=$(req DELETE "/api/access-tokens/$token_id" -H "cookie: $alice_cookie" -H "$json") || fail "alice revoke access token request"
expect_status 204 "$s" "alice revokes the access token"
s=$(req POST /mcp -H "authorization: Bearer $token" -H "$json" -d "$ping") || fail "revoked token on /mcp request"
expect_status 401 "$s" "revoked token on /mcp"
s=$(req GET /api/access-tokens -H "cookie: $alice_cookie") || fail "alice list access tokens after revoke request"
expect_status 200 "$s" "alice lists access tokens after revoke"
[ "$(cat "$dir/b")" = '[]' ] || fail "access tokens after revoke: unexpected body: $(cat "$dir/b")"
if grep -qF "$token" "$log"; then fail "server log echoes the access token"; fi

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

s=$(req GET "/api/shows?query=stub" -H "cookie: $cookie") || fail "search request"
expect_status 200 "$s" "search"
[ "$(cat "$dir/b")" = '[{"tmdb_id":7,"title":"Stub Show","first_air_year":2020,"poster_url":"https://image.tmdb.org/t/p/w342/stub.jpg"}]' ] || fail "search: unexpected body: $(cat "$dir/b")"

show='{"tmdb_id":7,"title":"Stub Show","first_air_year":2020,"poster_url":"https://image.tmdb.org/t/p/w342/stub.jpg"}'
# Season 0 (Specials) is in the fixtures and must not come back; season 1 ends with two Episodes not aired yet.
# Subscribing searches the Wanted Episodes: the stub offers S01E01 only, so S02E01 is not found.
# searched_at is a live time, so waits compare it as 0.
settled='[{"season":1,"number":1,"title":"Pilot","air_date":"2020-05-01","status":"wanted","download":{"state":"downloading","progress":42},"watched":false,"next":false},{"season":1,"number":2,"title":"Future","air_date":"2099-01-01","status":"not_aired","download":null,"watched":false,"next":false},{"season":1,"number":3,"title":"Undated","air_date":null,"status":"not_aired","download":null,"watched":false,"next":false},{"season":2,"number":1,"title":"Return","air_date":"2021-05-01","status":"wanted","download":{"state":"not_found","searched_at":0},"watched":false,"next":false}]'
sent='["magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"]'

wait_episodes() {
  local seen=
  for _ in $(seq 50); do
    s=$(req GET /api/subscriptions/7/episodes -H "cookie: $cookie") || fail "$1: episodes request"
    expect_status 200 "$s" "$1: episodes"
    seen=$(sed -E 's/"searched_at":[0-9]+/"searched_at":0/g' "$dir/b") || fail "$1: sed failed"
    [ "$seen" != "$settled" ] || return 0
    sleep 0.1
  done
  fail "$1: episodes did not settle: $seen"
}

expect_adds() {
  local seen
  seen=$(curl -s --max-time 5 "http://$dstub/stub/adds") || fail "$1: adds request"
  [ "$seen" = "$sent" ] || fail "$1: unexpected adds: $seen"
}

s=$(req POST /api/subscriptions -H "cookie: $cookie" -H "$json" -d '{"tmdb_id":7}') || fail "subscribe request"
expect_status 201 "$s" "subscribe"
s=$(req GET /api/subscriptions -H "cookie: $cookie") || fail "list subscriptions request"
expect_status 200 "$s" "list subscriptions"
[ "$(cat "$dir/b")" = "[$show]" ] || fail "list subscriptions: unexpected body: $(cat "$dir/b")"
wait_episodes "subscribe"
expect_adds "subscribe"

s=$(req POST /api/subscriptions -H "cookie: $cookie" -H "$json" -d '{"tmdb_id":7}') || fail "second subscribe request"
expect_status 200 "$s" "second subscribe"
s=$(req GET /api/subscriptions -H "cookie: $cookie") || fail "list subscriptions after second subscribe request"
[ "$(cat "$dir/b")" = "[$show]" ] || fail "second subscribe duplicated the Show: $(cat "$dir/b")"
wait_episodes "second subscribe"
expect_adds "second subscribe"

s=$(req POST /api/subscriptions/99/search -H "cookie: $cookie" -H "$json") || fail "search of an unknown Show request"
expect_status 404 "$s" "search of an unknown Show"
s=$(req POST /api/subscriptions/7/search -H "cookie: $cookie" -H "$json") || fail "search request"
expect_status 202 "$s" "search"
[ ! -s "$dir/b" ] || fail "search: unexpected body: $(cat "$dir/b")"
wait_episodes "search now"
expect_adds "search now"

stop
start
wait_episodes "restart"

# New Episodes only: any User switches it, and a left-out Episode is not searched.
switch() {
  s=$(req "$1" /api/subscriptions/7/new-episodes-only -H "cookie: $alice_cookie" -H "$json") || fail "$2 request"
  expect_status "$3" "$s" "$2"
}
search_now() {
  s=$(req POST /api/subscriptions/7/search -H "cookie: $cookie" -H "$json") || fail "$1 request"
  expect_status 202 "$s" "$1"
}
prowlarr_queries() {
  grep -c 'GET /api/v1/search' "$dir/download-stub.log"
}
everything=$settled
settled=${settled//'"status":"wanted"'/'"status":"left_out"'}
settled=${settled//'{"state":"not_found","searched_at":0}'/null}
switch PUT "switch to new Episodes only" 204
wait_episodes "new Episodes only"

stop
start
wait_episodes "restart with new Episodes only"
switch GET "choice after restart" 200
grep -qE '^\{"wanted_from":"[0-9]{4}-[0-9]{2}-[0-9]{2}"\}$' "$dir/b" || fail "choice after restart: unexpected body: $(cat "$dir/b")"

queries=$(prowlarr_queries)
search_now "search with every Episode left out"
# A search records its Episodes before the 202 and shows as searching once everything is Wanted,
# so the next wait cannot pass before a wrongly started one has finished.
switch DELETE "switch to everything" 204
settled=$everything
wait_episodes "everything"
search_now "search after switching back"
wait_episodes "search after switching back"
# S02E01 alone is searched, by id and by title, at each of two enabled indexers.
seen=$(prowlarr_queries)
[ "$seen" = "$((queries + 4))" ] || fail "left-out Episodes: want $((queries + 4)) Prowlarr queries, got $seen"
expect_adds "search after switching back"

s=$(req DELETE /api/subscriptions/7 -H "cookie: $cookie" -H "$json") || fail "unsubscribe request"
expect_status 204 "$s" "unsubscribe"
s=$(req GET /api/subscriptions -H "cookie: $cookie") || fail "list subscriptions after unsubscribe request"
[ "$(cat "$dir/b")" = '[]' ] || fail "unsubscribe left a Show: $(cat "$dir/b")"
s=$(req GET /api/subscriptions/7/episodes -H "cookie: $cookie") || fail "episodes after unsubscribe request"
expect_status 404 "$s" "episodes after unsubscribe"
[ -s "$dir/db.sqlite" ] || fail "unsubscribe removed the database"
if grep -qF 'e2e-token' "$log"; then fail "server log echoes the token"; fi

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

# An env var overrides the file's Release rules: 720p is preferred, so the 720p torrent file is sent.
stop
sed "s|^database = .*|database = \"$dir/rules.sqlite\"|" "$dir/config.toml" >"$dir/rules.toml"
config="$dir/rules.toml"
start ENTERTAINARR_RELEASES_PREFERRED_RESOLUTION=720p
s=$(req POST /api/sign-in -H "$json" -d '{"username":"admin","password":"correct horse"}') || fail "rules sign-in request"
expect_status 204 "$s" "rules sign-in"
cookie=$(grep -i '^set-cookie:' "$dir/h" | sed -n 's/.*\(entertainarr_session=[0-9a-f]\{64\}\).*/\1/p')
[ -n "$cookie" ] || fail "no session cookie for the rules run"
s=$(req POST /api/subscriptions -H "cookie: $cookie" -H "$json" -d '{"tmdb_id":7}') || fail "rules subscribe request"
expect_status 201 "$s" "rules subscribe"
wait_episodes "rules"
seen=$(curl -s --max-time 5 "http://$dstub/stub/adds") || fail "rules: adds request"
[ "$seen" = '["magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "file:8aa9d3c65b0164d222d9b2527a70f125668575ef"]' ] || fail "rules: unexpected adds: $seen"
stop

config=

sed 's|^password_hash = .*|password_hash = "not-a-hash"|' "$dir/config.toml" >"$dir/bad.toml"
status=0
ENTERTAINARR_CONFIG="$dir/bad.toml" timeout 10 "${app_env[@]}" "$bin" 2>"$dir/bad.log" || status=$?
[ "$status" = 1 ] || fail "invalid password hash: want exit 1, got $status"
grep -qF 'Error: "invalid admin password hash: ' "$dir/bad.log" || fail "invalid password hash: unexpected stderr: $(cat "$dir/bad.log")"
if grep -qF 'e2e-token' "$dir/bad.log"; then fail "invalid password hash: stderr echoes the token"; fi

sed '/^tmdb = /d' "$dir/config.toml" >"$dir/no-token.toml"
status=0
ENTERTAINARR_CONFIG="$dir/no-token.toml" timeout 10 "${app_env[@]}" "$bin" 2>"$dir/no-token.log" || status=$?
[ "$status" = 1 ] || fail "missing TMDB token: want exit 1, got $status"
grep -qF 'missing tmdb.access_token' "$dir/no-token.log" || fail "missing TMDB token: unexpected stderr: $(cat "$dir/no-token.log")"
if grep -qF 'e2e-token' "$dir/no-token.log"; then fail "missing TMDB token: stderr echoes the token"; fi

sed 's|^tmdb = .*|tmdb = { access_token = "e2e-token" |' "$dir/config.toml" >"$dir/malformed.toml"
status=0
ENTERTAINARR_CONFIG="$dir/malformed.toml" timeout 10 "${app_env[@]}" "$bin" 2>"$dir/malformed.log" || status=$?
[ "$status" = 1 ] || fail "malformed config: want exit 1, got $status"
grep -qF 'invalid configuration' "$dir/malformed.log" || fail "malformed config: unexpected stderr: $(cat "$dir/malformed.log")"
if grep -qF 'e2e-token' "$dir/malformed.log"; then fail "malformed config: stderr echoes the token"; fi

sed 's|^tmdb = .*|tmdb = "e2e-token"|' "$dir/config.toml" >"$dir/wrong-type.toml"
status=0
ENTERTAINARR_CONFIG="$dir/wrong-type.toml" timeout 10 "${app_env[@]}" "$bin" 2>"$dir/wrong-type.log" || status=$?
[ "$status" = 1 ] || fail "wrong-type tmdb: want exit 1, got $status"
grep -qF 'invalid configuration' "$dir/wrong-type.log" || fail "wrong-type tmdb: unexpected stderr: $(cat "$dir/wrong-type.log")"
if grep -qF 'e2e-token' "$dir/wrong-type.log"; then fail "wrong-type tmdb: stderr echoes the token"; fi

sed '/^library = /d' "$dir/config.toml" >"$dir/no-library.toml"
status=0
ENTERTAINARR_CONFIG="$dir/no-library.toml" timeout 10 "${app_env[@]}" "$bin" 2>"$dir/no-library.log" || status=$?
[ "$status" = 1 ] || fail "missing library.tv: want exit 1, got $status"
grep -qF 'missing library.tv' "$dir/no-library.log" || fail "missing library.tv: unexpected stderr: $(cat "$dir/no-library.log")"

sed "s|^library = .*|library = { tv = \"$dir/library\" }|" "$dir/config.toml" >"$dir/no-movies-library.toml"
status=0
ENTERTAINARR_CONFIG="$dir/no-movies-library.toml" timeout 10 "${app_env[@]}" "$bin" 2>"$dir/no-movies-library.log" || status=$?
[ "$status" = 1 ] || fail "missing library.movies: want exit 1, got $status"
grep -qF 'missing library.movies' "$dir/no-movies-library.log" || fail "missing library.movies: unexpected stderr: $(cat "$dir/no-movies-library.log")"

sed "s|^library = .*|library = { tv = \"$dir/library\", movies = \"$dir/movies\" }|" "$dir/config.toml" >"$dir/no-music-library.toml"
status=0
ENTERTAINARR_CONFIG="$dir/no-music-library.toml" timeout 10 "${app_env[@]}" "$bin" 2>"$dir/no-music-library.log" || status=$?
[ "$status" = 1 ] || fail "missing library.music: want exit 1, got $status"
grep -qF 'missing library.music' "$dir/no-music-library.log" || fail "missing library.music: unexpected stderr: $(cat "$dir/no-music-library.log")"

sed '/^prowlarr = /d' "$dir/config.toml" >"$dir/no-prowlarr.toml"
status=0
ENTERTAINARR_CONFIG="$dir/no-prowlarr.toml" timeout 10 "${app_env[@]}" "$bin" 2>"$dir/no-prowlarr.log" || status=$?
[ "$status" = 1 ] || fail "missing prowlarr: want exit 1, got $status"
grep -qF 'missing prowlarr.url' "$dir/no-prowlarr.log" || fail "missing prowlarr: unexpected stderr: $(cat "$dir/no-prowlarr.log")"

sed 's|^torrent = .*|torrent = { url = "http://127.0.0.1:9" }|' "$dir/config.toml" >"$dir/half-pair.toml"
status=0
ENTERTAINARR_CONFIG="$dir/half-pair.toml" timeout 10 "${app_env[@]}" ENTERTAINARR_TORRENT_PASSWORD=x "$bin" 2>"$dir/half-pair.log" || status=$?
[ "$status" = 1 ] || fail "half torrent credentials: want exit 1, got $status"
grep -qF 'set both torrent.username' "$dir/half-pair.log" || fail "half torrent credentials: unexpected stderr: $(cat "$dir/half-pair.log")"

sed 's|^torrent = .*|torrent = { url = "ftp://127.0.0.1:9" }|' "$dir/config.toml" >"$dir/ftp.toml"
status=0
ENTERTAINARR_CONFIG="$dir/ftp.toml" timeout 10 "${app_env[@]}" "$bin" 2>"$dir/ftp.log" || status=$?
[ "$status" = 1 ] || fail "ftp torrent URL: want exit 1, got $status"
grep -qF 'torrent: ' "$dir/ftp.log" || fail "ftp torrent URL: unexpected stderr: $(cat "$dir/ftp.log")"

sed 's|^prowlarr = .*|prowlarr = { url = "ftp://127.0.0.1:9", api_key = "e2e-prowlarr-key" }|' "$dir/config.toml" >"$dir/ftp-prowlarr.toml"
status=0
ENTERTAINARR_CONFIG="$dir/ftp-prowlarr.toml" timeout 10 "${app_env[@]}" "$bin" 2>"$dir/ftp-prowlarr.log" || status=$?
[ "$status" = 1 ] || fail "ftp prowlarr URL: want exit 1, got $status"
grep -qF 'prowlarr: ' "$dir/ftp-prowlarr.log" || fail "ftp prowlarr URL: unexpected stderr: $(cat "$dir/ftp-prowlarr.log")"

if grep -rqF -e 'e2e-prowlarr-key' -e 'e2e-torrent-pw' "$dir"/*.log "$dir"/log.*; then fail "a log echoes the Prowlarr key or the torrent password"; fi

# Watched marks belong to one User and survive a restart; the Admin has none.
start
s=$(req POST /api/sign-in -H "$json" -d '{"username":"admin","password":"correct horse"}') || fail "watched admin sign-in request"
expect_status 204 "$s" "watched admin sign-in"
cookie=$(grep -i '^set-cookie:' "$dir/h" | sed -n 's/.*\(entertainarr_session=[0-9a-f]\{64\}\).*/\1/p')
[ -n "$cookie" ] || fail "no session cookie for the watched run"
for u in bob carol; do
  s=$(req POST /api/users -H "cookie: $cookie" -H "$json" -d "{\"username\":\"$u\",\"password\":\"$u pw\"}") || fail "create $u request"
  expect_status 201 "$s" "create $u"
  s=$(req POST /api/sign-in -H "$json" -d "{\"username\":\"$u\",\"password\":\"$u pw\"}") || fail "$u sign-in request"
  expect_status 204 "$s" "$u sign-in"
  declare "${u}_cookie=$(grep -i '^set-cookie:' "$dir/h" | sed -n 's/.*\(entertainarr_session=[0-9a-f]\{64\}\).*/\1/p')"
done
s=$(req POST /api/subscriptions -H "cookie: $cookie" -H "$json" -d '{"tmdb_id":7}') || fail "watched subscribe request"
expect_status 201 "$s" "watched subscribe"
wait_episodes "watched"

# Fails unless the User's rows read as the given "<watched>/<next>" pairs, in order.
expect_marks() {
  local seen
  s=$(req GET /api/subscriptions/7/episodes -H "cookie: $2") || fail "$1: episodes request"
  expect_status 200 "$s" "$1: episodes"
  seen=$(grep -o '"watched":[a-z]*,"next":[a-z]*' "$dir/b" | sed 's/"watched":\([a-z]*\),"next":\([a-z]*\)/\1\/\2/' | tr '\n' ' ') || fail "$1: no marks in the body"
  [ "${seen% }" = "$3" ] || fail "$1: unexpected marks: $seen"
}
write() {
  s=$(req "$1" "/api/subscriptions/7/$2" -H "cookie: $3" -H "$json") || fail "$4 request"
  expect_status "$5" "$s" "$4"
}
none='false/true false/false false/false false/false'
first='true/false false/false false/false false/true'

write PUT episodes/1/1/watched "$bob_cookie" "bob marks S1E1" 204
[ ! -s "$dir/b" ] || fail "bob marks S1E1: unexpected body: $(cat "$dir/b")"
expect_marks "bob after marking" "$bob_cookie" "$first"
expect_marks "carol after bob marks" "$carol_cookie" "$none"
write PUT episodes/1/2/watched "$bob_cookie" "bob marks a not aired Episode" 409
stop
start
expect_marks "bob after restart" "$bob_cookie" "$first"
write DELETE episodes/1/1/watched "$bob_cookie" "bob unmarks S1E1" 204
expect_marks "bob after unmarking" "$bob_cookie" "$none"
write PUT seasons/1/watched "$bob_cookie" "bob marks Season 1" 204
expect_marks "bob after marking the season" "$bob_cookie" "$first"
write DELETE seasons/1/watched "$bob_cookie" "bob unmarks Season 1" 204
expect_marks "bob after unmarking the season" "$bob_cookie" "$none"
write PUT episodes/1/1/watched "$cookie" "Admin marks S1E1" 403
stop

# Movie subscriptions are shared: what bob subscribes to, carol lists. The list year falls back to the
# earlier digital or physical date when TMDB has no primary one.
start
poster='"poster_url":"https://image.tmdb.org/t/p/w342/movie.jpg"'
s=$(req GET "/api/movies?query=stub" -H "cookie: $bob_cookie") || fail "movie search request"
expect_status 200 "$s" "movie search"
[ "$(cat "$dir/b")" = "[{\"tmdb_id\":11,\"title\":\"Stub Movie\",\"year\":2021,$poster},{\"tmdb_id\":12,\"title\":\"Stub Sequel\",\"year\":null,\"poster_url\":null}]" ] || fail "movie search: unexpected body: $(cat "$dir/b")"
s=$(req POST /api/movie-subscriptions -H "cookie: $bob_cookie" -H "$json" -d '{"tmdb_id":11}') || fail "movie subscribe request"
expect_status 201 "$s" "movie subscribe"
s=$(req POST /api/movie-subscriptions -H "cookie: $bob_cookie" -H "$json" -d '{"tmdb_id":11}') || fail "second movie subscribe request"
expect_status 200 "$s" "second movie subscribe"
s=$(req POST /api/movie-subscriptions -H "cookie: $bob_cookie" -H "$json" -d '{"tmdb_id":12}') || fail "undated movie subscribe request"
expect_status 201 "$s" "subscribe to a Movie without a primary date"
s=$(req POST /api/movie-subscriptions -H "cookie: $bob_cookie" -H "$json" -d '{"tmdb_id":99}') || fail "unknown movie subscribe request"
expect_status 404 "$s" "subscribe to an unknown Movie"
[ "$(cat "$dir/b")" = '{"error":"unknown Movie"}' ] || fail "unknown Movie: unexpected body: $(cat "$dir/b")"
movies="[{\"tmdb_id\":11,\"title\":\"Stub Movie\",\"year\":2021,$poster,\"released\":true,\"in_library\":false,\"download\":{\"state\":\"not_found\",\"searched_at\":0},\"watched\":false},{\"tmdb_id\":12,\"title\":\"Stub Sequel\",\"year\":2098,\"poster_url\":null,\"released\":false,\"in_library\":false,\"download\":null,\"watched\":false}]"
# Subscribing to released Movie 11 starts its search, which the stub has nothing for; searched_at is a live time.
seen=
for _ in $(seq 50); do
  s=$(req GET /api/movie-subscriptions -H "cookie: $carol_cookie") || fail "movie list request"
  expect_status 200 "$s" "movie list"
  seen=$(sed -E 's/"searched_at":[0-9]+/"searched_at":0/g' "$dir/b") || fail "movie list: sed failed"
  [ "$seen" != "$movies" ] || break
  sleep 0.1
done
[ "$seen" = "$movies" ] || fail "movie list: unexpected body: $seen"
# Movie marks are per User and Movie 11 is released while Movie 12 is not. The list is checked on the
# tmdb_id and watched fields only: the download state may still change.
movie_marks() {
  local seen
  s=$(req GET /api/movie-subscriptions -H "cookie: $2") || fail "$1: movie list request"
  expect_status 200 "$s" "$1: movie list"
  seen=$(paste -d: <(grep -o '"tmdb_id":[0-9]*,' "$dir/b" | sed 's/[^0-9]//g') <(grep -o '"watched":[a-z]*' "$dir/b" | sed 's/"watched"://') | tr '\n' ' ') || fail "$1: no marks in the body"
  [ "${seen% }" = "$3" ] || fail "$1: unexpected marks: $seen"
}
movie_write() {
  s=$(req "$1" "/api/movie-subscriptions/$2/watched" -H "cookie: $3" -H "$json") || fail "$4 request"
  expect_status "$5" "$s" "$4"
}
movie_write PUT 11 "$bob_cookie" "bob marks Movie 11" 204
[ ! -s "$dir/b" ] || fail "bob marks Movie 11: unexpected body: $(cat "$dir/b")"
movie_marks "bob after marking" "$bob_cookie" "11:true 12:false"
movie_marks "carol after bob marks" "$carol_cookie" "11:false 12:false"
movie_write PUT 12 "$bob_cookie" "bob marks an unreleased Movie" 409
movie_write PUT 99 "$bob_cookie" "bob marks an unknown Movie" 404
movie_write PUT 11 "$cookie" "Admin marks Movie 11" 403
stop
start
s=$(req GET /api/movie-subscriptions -H "cookie: $carol_cookie") || fail "movie list after restart request"
expect_status 200 "$s" "movie list after restart"
seen=$(sed -E 's/"searched_at":[0-9]+/"searched_at":0/g' "$dir/b") || fail "movie list after restart: sed failed"
[ "$seen" = "$movies" ] || fail "movie list after restart: unexpected body: $seen"
movie_marks "bob after restart" "$bob_cookie" "11:true 12:false"
movie_write DELETE 11 "$bob_cookie" "bob unmarks Movie 11" 204
movie_marks "bob after unmarking" "$bob_cookie" "11:false 12:false"
stop

# A Movie covered by two People and a direct Subscription downloads once.
start
s=$(req GET "/api/people?query=stub" -H "cookie: $bob_cookie") || fail "people search request"
expect_status 200 "$s" "people search"
[ "$(cat "$dir/b")" = '[{"tmdb_id":21,"name":"Stub Director","known_for":["Stub Movie"],"profile_url":"https://image.tmdb.org/t/p/w185/p.jpg"}]' ] || fail "people search: unexpected body: $(cat "$dir/b")"
before=$(curl -s --max-time 5 "http://$dstub/stub/adds") || fail "person: adds request"
magnet_d="\"magnet:?xt=urn:btih:$(printf 'd%.0s' $(seq 40))\""
if [ "$before" = "[]" ]; then credit_adds="[$magnet_d]"; else credit_adds="${before%]}, $magnet_d]"; fi
# Movie 11 is Credited after Movie 10 and only retried after the search spacing, so this section sees Movie 10's search alone.
s=$(req POST /api/person-subscriptions -H "cookie: $bob_cookie" -H "$json" -d '{"tmdb_id":21}') || fail "person subscribe request"
expect_status 201 "$s" "person subscribe"
s=$(req POST /api/person-subscriptions -H "cookie: $bob_cookie" -H "$json" -d '{"tmdb_id":21}') || fail "second person subscribe request"
expect_status 200 "$s" "second person subscribe"
s=$(req POST /api/person-subscriptions -H "cookie: $bob_cookie" -H "$json" -d '{"tmdb_id":99}') || fail "unknown person subscribe request"
expect_status 404 "$s" "subscribe to an unknown Person"
[ "$(cat "$dir/b")" = '{"error":"unknown Person"}' ] || fail "unknown Person: unexpected body: $(cat "$dir/b")"
downloading=
for _ in $(seq 300); do
  s=$(req GET /api/movie-subscriptions -H "cookie: $carol_cookie") || fail "person movie list request"
  expect_status 200 "$s" "person movie list"
  if grep -qF '"tmdb_id":10,"title":"Stub Credit","year":2021,"poster_url":null,"released":true,"in_library":false,"download":{"state":"downloading"' "$dir/b"; then downloading=1; break; fi
  sleep 0.1
done
[ -n "$downloading" ] || fail "Movie 10 did not start downloading: $(cat "$dir/b")"
for id in 10 11; do
  [ "$(grep -oF "\"tmdb_id\":$id," "$dir/b" | wc -l)" = 1 ] || fail "person movie list: Movie $id is not listed once: $(cat "$dir/b")"
done
for id in 13 99; do
  if grep -qF "\"tmdb_id\":$id," "$dir/b"; then fail "person movie list: Movie $id is listed: $(cat "$dir/b")"; fi
done
seen=$(curl -s --max-time 5 "http://$dstub/stub/adds") || fail "person: adds request after the search"
[ "$seen" = "$credit_adds" ] || fail "person: unexpected adds: $seen, want $credit_adds"
s=$(req POST /api/movie-subscriptions -H "cookie: $bob_cookie" -H "$json" -d '{"tmdb_id":10}') || fail "covered movie subscribe request"
expect_status 201 "$s" "subscribe to a Movie a Person covers"
s=$(req POST /api/movie-subscriptions -H "cookie: $bob_cookie" -H "$json" -d '{"tmdb_id":10}') || fail "second covered movie subscribe request"
expect_status 200 "$s" "second subscribe to a Movie a Person covers"
s=$(req POST /api/person-subscriptions -H "cookie: $bob_cookie" -H "$json" -d '{"tmdb_id":22}') || fail "Person 22 subscribe request"
expect_status 201 "$s" "subscribe to a second Person"
sleep 1
seen=$(curl -s --max-time 5 "http://$dstub/stub/adds") || fail "person: final adds request"
[ "$seen" = "$credit_adds" ] || fail "person: Movie 10 was added again: $seen, want $credit_adds"
# Removing Person 21 keeps Movies 10 and 11, which are directly subscribed.
s=$(req GET /api/person-subscriptions -H "cookie: $bob_cookie") || fail "person list request"
expect_status 200 "$s" "person list"
[ "$(cat "$dir/b")" = '[{"tmdb_id":22,"name":"Stub Actor"},{"tmdb_id":21,"name":"Stub Director"}]' ] || fail "person list: unexpected body: $(cat "$dir/b")"
s=$(req DELETE /api/person-subscriptions/21 -H "cookie: $bob_cookie" -H "$json") || fail "person removal request"
expect_status 204 "$s" "person removal"
s=$(req GET /api/movie-subscriptions -H "cookie: $carol_cookie") || fail "movie list after the Person removal request"
expect_status 200 "$s" "movie list after the Person removal"
for id in 10 11; do
  [ "$(grep -oF "\"tmdb_id\":$id," "$dir/b" | wc -l)" = 1 ] || fail "Movie $id is not listed once after the Person removal: $(cat "$dir/b")"
done
[ "$(curl -s --max-time 5 "http://$dstub/stub/adds")" = "$seen" ] || fail "the Person removal changed the adds"
s=$(req GET /api/person-subscriptions -H "cookie: $bob_cookie") || fail "person list after removal request"
expect_status 200 "$s" "person list after removal"
[ "$(cat "$dir/b")" = '[{"tmdb_id":22,"name":"Stub Actor"}]' ] || fail "person list after removal: unexpected body: $(cat "$dir/b")"
# The MusicBrainz stub answers 403 without the descriptive User-Agent, so a 200 proves it was sent.
artist='{"mbid":"5e2e0000-0000-4000-8000-000000000001","name":"Stub Artist","kind":"Group","country":"gb","disambiguation":"e2e band"}'
s=$(req GET "/api/artists?query=stub" -H "cookie: $bob_cookie") || fail "artist search request"
expect_status 200 "$s" "artist search"
[ "$(cat "$dir/b")" = "[$artist]" ] || fail "artist search: unexpected body: $(cat "$dir/b")"
s=$(req POST /api/artist-subscriptions -H "cookie: $bob_cookie" -H "$json" -d '{"mbid":"5e2e0000-0000-4000-8000-000000000001"}') || fail "artist subscribe request"
expect_status 201 "$s" "artist subscribe"
[ "$(cat "$dir/b")" = '{"mbid":"5e2e0000-0000-4000-8000-000000000001"}' ] || fail "artist subscribe: unexpected body: $(cat "$dir/b")"
s=$(req POST /api/artist-subscriptions -H "cookie: $bob_cookie" -H "$json" -d '{"mbid":"5e2e0000-0000-4000-8000-000000000001"}') || fail "second artist subscribe request"
expect_status 200 "$s" "second artist subscribe"
[ "$(cat "$dir/b")" = '{"mbid":"5e2e0000-0000-4000-8000-000000000001"}' ] || fail "second artist subscribe: unexpected body: $(cat "$dir/b")"
s=$(req GET /api/artist-subscriptions -H "cookie: $bob_cookie") || fail "artist list request"
expect_status 200 "$s" "artist list"
[ "$(cat "$dir/b")" = "[$artist]" ] || fail "artist list: unexpected body: $(cat "$dir/b")"
s=$(req GET /api/artist-subscriptions/5e2e0000-0000-4000-8000-000000000001/albums -H "cookie: $bob_cookie") || fail "artist albums request"
expect_status 200 "$s" "artist albums"
[ "$(cat "$dir/b")" = '[{"mbid":"5e2e0000-0000-4000-8000-000000000002","title":"Stub Album","year":2020,"in_library":false,"needs_check":false,"import_error":null},{"mbid":"5e2e0000-0000-4000-8000-000000000003","title":"Undated Album","year":null,"in_library":false,"needs_check":false,"import_error":null}]' ] || fail "artist albums: unexpected body: $(cat "$dir/b")"
stop

# The refresh schedule runs on its own stubs and database. A first start waits a full day and an
# overdue refresh runs at once, so the TMDB stub's request log shows when each pass happened.
cp -r scripts/tmdb-fixtures "$dir/tmdb-schedule"
sed -i 's|"cast":\[[^]]*\]|"cast":[]|' "$dir/tmdb-schedule/3_person_22.json"
python3 scripts/tmdb-stub.py "$dir/tmdb-schedule" 2>"$dir/tmdb-schedule.log" >"$dir/tmdb-schedule.out" &
tpid=$!
tstub=$(listen_addr "$dir/tmdb-schedule.out" "$tpid" "schedule TMDB stub")
mkdir "$dir/schedule-downloads"
python3 scripts/download-stub.py --auth --downloads "$dir/schedule-downloads" 2>"$dir/schedule-download.log" >"$dir/schedule-download.out" &
xpid=$!
xstub=$(listen_addr "$dir/schedule-download.out" "$xpid" "schedule download stub")
sed -e "s|^database = .*|database = \"$dir/schedule.sqlite\"|" \
  -e "s|^tmdb = .*|tmdb = { base_url = \"http://$tstub\", access_token = \"e2e-token\" }|" \
  -e "s|^prowlarr = .*|prowlarr = { url = \"http://$xstub\", api_key = \"e2e-prowlarr-key\" }|" \
  -e "s|^torrent = .*|torrent = { url = \"http://$xstub\", username = \"e2e\", password = \"e2e-torrent-pw\" }|" \
  "$dir/config.toml" >"$dir/schedule.toml"
config="$dir/schedule.toml"
show_requests() { grep -cF '"GET /3/tv/7 HTTP' "$dir/tmdb-schedule.log" || true; }
search_requests() { grep -cF 'GET /api/v1/search' "$dir/schedule-download.log" || true; }
movie_requests() { grep -cF '"GET /3/movie/13?' "$dir/tmdb-schedule.log" || true; }
person_requests() { grep -cF '"GET /3/person/22?' "$dir/tmdb-schedule.log" || true; }
artist_requests() { grep -cF '"GET /ws/2/artist/5e2e0000-0000-4000-8000-000000000001?' "$dir/musicbrainz-stub.log" || true; }
# Fails unless the schedule run's list says Movie 13 is "$2" (true or false).
expect_movie_13() {
  s=$(req GET /api/movie-subscriptions -H "cookie: $cookie") || fail "$1: movie list request"
  expect_status 200 "$s" "$1: movie list"
  grep -qF "\"tmdb_id\":13,\"title\":\"Stub Pending\",\"year\":null,\"poster_url\":null,\"released\":$2,\"in_library\":false,\"download\":null,\"watched\":false}" "$dir/b" || fail "$1: Movie 13 is not released:$2: $(cat "$dir/b")"
}

start
s=$(req POST /api/sign-in -H "$json" -d '{"username":"admin","password":"correct horse"}') || fail "schedule sign-in request"
expect_status 204 "$s" "schedule sign-in"
cookie=$(grep -i '^set-cookie:' "$dir/h" | sed -n 's/.*\(entertainarr_session=[0-9a-f]\{64\}\).*/\1/p')
[ -n "$cookie" ] || fail "no session cookie for the schedule run"
s=$(req POST /api/subscriptions -H "cookie: $cookie" -H "$json" -d '{"tmdb_id":7}') || fail "schedule subscribe request"
expect_status 201 "$s" "schedule subscribe"
wait_episodes "schedule subscribe"
searches=$(search_requests)
s=$(req POST /api/movie-subscriptions -H "cookie: $cookie" -H "$json" -d '{"tmdb_id":13}') || fail "schedule movie subscribe request"
expect_status 201 "$s" "schedule movie subscribe"
expect_movie_13 "schedule movie subscribe" false
s=$(req POST /api/person-subscriptions -H "cookie: $cookie" -H "$json" -d '{"tmdb_id":22}') || fail "schedule person subscribe request"
expect_status 201 "$s" "schedule person subscribe"
s=$(req POST /api/artist-subscriptions -H "cookie: $cookie" -H "$json" -d '{"mbid":"5e2e0000-0000-4000-8000-000000000001"}') || fail "schedule artist subscribe request"
expect_status 201 "$s" "schedule artist subscribe"
s=$(req GET /api/movie-subscriptions -H "cookie: $cookie") || fail "schedule movie list request"
expect_status 200 "$s" "schedule movie list"
if grep -qF '"tmdb_id":12,' "$dir/b"; then fail "Movie 12 is listed before the refresh: $(cat "$dir/b")"; fi
sleep 1
[ "$(search_requests)" = "$searches" ] || fail "subscribing to an unreleased Movie searched"
stop

# A restart one day before the next refresh must not refresh at once.
baseline=$(show_requests)
searches=$(search_requests)
movies_seen=$(movie_requests)
people_seen=$(person_requests)
artists_seen=$(artist_requests)
start
sleep 1
[ "$(show_requests)" = "$baseline" ] || fail "a restart refreshed before the day was up"
[ "$(movie_requests)" = "$movies_seen" ] || fail "a restart refreshed the Movies before the day was up"
[ "$(person_requests)" = "$people_seen" ] || fail "a restart refreshed the People before the day was up"
[ "$(artist_requests)" = "$artists_seen" ] || fail "a restart refreshed the Artists before the day was up"
expect_movie_13 "restart before the day was up" false
[ "$(search_requests)" = "$searches" ] || fail "a restart searched before the interval was up"
stop

# Backdating the row makes the refresh overdue: the next start runs it once, then waits a day.
python3 -I -c 'import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); n=c.execute("UPDATE schedule SET last_run=last_run-100000 WHERE job=?",(sys.argv[2],)).rowcount; c.commit(); sys.exit(n!=1)' "$dir/schedule.sqlite" refresh || fail "the first start did not record the refresh schedule"
python3 -I -c 'import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); n=c.execute("UPDATE schedule SET last_run=last_run-100000 WHERE job=?",(sys.argv[2],)).rowcount; c.commit(); sys.exit(n!=1)' "$dir/schedule.sqlite" movie_refresh || fail "the first start did not record the movie refresh schedule"
python3 -I -c 'import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); n=c.execute("UPDATE schedule SET last_run=last_run-100000 WHERE job=?",(sys.argv[2],)).rowcount; c.commit(); sys.exit(n!=1)' "$dir/schedule.sqlite" artist_refresh || fail "the first start did not record the artist refresh schedule"
sed -i -e 's|"release-group-count":3|"release-group-count":4|' \
  -e 's|"release-groups":\[|"release-groups":[{"id":"5e2e0000-0000-4000-8000-000000000005","title":"New Album","primary-type":"Album","secondary-types":[],"first-release-date":"2021"},|' "$dir/musicbrainz/ws_2_release-group.json"
sed -i 's|"release_dates":\[{"type":3|"release_dates":[{"type":4,"release_date":"2020-01-01T00:00:00.000Z"},{"type":3|' "$dir/tmdb-schedule/3_movie_13.json"
sed -i 's|"name":"Future","air_date":"2099-01-01"|"name":"Future","air_date":"2020-05-08"|' "$dir/tmdb-schedule/3_tv_7_season_1.json"
sed -i 's|"episodes":\[|"episodes":[{"season_number":2,"episode_number":2,"name":"Second","air_date":"2021-05-08"},|' "$dir/tmdb-schedule/3_tv_7_season_2.json"
sed -i 's|"cast":\[\]|"cast":[{"id":12,"character":"Lead"}]|' "$dir/tmdb-schedule/3_person_22.json"
baseline=$(show_requests)
searches=$(search_requests)
people_seen=$(person_requests)
artists_seen=$(artist_requests)
start
future='"title":"Future","air_date":"2020-05-08"'
second='"season":2,"number":2,"title":"Second"'
seen=
for _ in $(seq 50); do
  s=$(req GET /api/subscriptions/7/episodes -H "cookie: $cookie") || fail "overdue refresh: episodes request"
  expect_status 200 "$s" "overdue refresh: episodes"
  seen=$(cat "$dir/b")
  if grep -qF "$future" <<<"$seen" && grep -qF "$second" <<<"$seen"; then break; fi
  sleep 0.1
done
grep -qF "$future" <<<"$seen" && grep -qF "$second" <<<"$seen" || fail "the overdue refresh did not run: $seen"
sleep 1
[ "$(show_requests)" = "$((baseline + 1))" ] || fail "the overdue refresh did not run exactly once"
[ "$(search_requests)" = "$searches" ] || fail "the refresh pass searched"
released=
for _ in $(seq 50); do
  s=$(req GET /api/movie-subscriptions -H "cookie: $cookie") || fail "movie refresh: list request"
  expect_status 200 "$s" "movie refresh: list"
  if grep -qF '"tmdb_id":13,"title":"Stub Pending","year":2020,"poster_url":null,"released":true,"in_library":false,"download":null,"watched":false}' "$dir/b"; then released=1; break; fi
  sleep 0.1
done
[ -n "$released" ] || fail "movie refresh did not run: $(cat "$dir/b")"
# The overdue refresh adds a Person's new Credit, an unreleased Movie, without starting a search.
covered=
for _ in $(seq 50); do
  s=$(req GET /api/movie-subscriptions -H "cookie: $cookie") || fail "person refresh: list request"
  expect_status 200 "$s" "person refresh: list"
  if grep -qF '"tmdb_id":12,"title":"Stub Sequel","year":2098,"poster_url":null,"released":false,"in_library":false,"download":null,"watched":false}' "$dir/b"; then covered=1; break; fi
  sleep 0.1
done
[ -n "$covered" ] || fail "the refresh did not add the Person's new Credit: $(cat "$dir/b")"
sleep 1
[ "$(person_requests)" = "$((people_seen + 1))" ] || fail "the overdue refresh did not read Person 22 exactly once"
# The overdue refresh adds an Artist's new Album, Wanted, and keeps the stored ones.
artist_albums='[{"mbid":"5e2e0000-0000-4000-8000-000000000002","title":"Stub Album","year":2020,"in_library":false,"needs_check":false,"import_error":null},{"mbid":"5e2e0000-0000-4000-8000-000000000005","title":"New Album","year":2021,"in_library":false,"needs_check":false,"import_error":null},{"mbid":"5e2e0000-0000-4000-8000-000000000003","title":"Undated Album","year":null,"in_library":false,"needs_check":false,"import_error":null}]'
for _ in $(seq 50); do
  s=$(req GET /api/artist-subscriptions/5e2e0000-0000-4000-8000-000000000001/albums -H "cookie: $cookie") || fail "artist refresh: albums request"
  expect_status 200 "$s" "artist refresh: albums"
  [ "$(cat "$dir/b")" != "$artist_albums" ] || break
  sleep 0.1
done
[ "$(cat "$dir/b")" = "$artist_albums" ] || fail "the artist refresh did not add the new Album: $(cat "$dir/b")"
[ "$(artist_requests)" = "$((artists_seen + 1))" ] || fail "the overdue refresh did not read the Artist exactly once"
[ "$(search_requests)" = "$searches" ] || fail "the movie refresh pass searched"
# Removing the only Person covering unreleased Movie 12 drops it, keeps the direct Movie 13 and starts no download.
adds=$(curl -s --max-time 5 "http://$xstub/stub/adds") || fail "adds request before the Person removal"
s=$(req GET /api/person-subscriptions -H "cookie: $cookie") || fail "person list request"
expect_status 200 "$s" "person list"
[ "$(cat "$dir/b")" = '[{"tmdb_id":22,"name":"Stub Actor"}]' ] || fail "person list: unexpected body: $(cat "$dir/b")"
s=$(req DELETE /api/person-subscriptions/22 -H "cookie: $cookie" -H "$json") || fail "person removal request"
expect_status 204 "$s" "person removal"
s=$(req GET /api/movie-subscriptions -H "cookie: $cookie") || fail "movie list after the Person removal request"
expect_status 200 "$s" "movie list after the Person removal"
if grep -qF '"tmdb_id":12,' "$dir/b"; then fail "Movie 12 is listed after its only Person was removed: $(cat "$dir/b")"; fi
[ "$(grep -oF '"tmdb_id":13,' "$dir/b" | wc -l)" = 1 ] || fail "Movie 13 is not listed once after the Person removal: $(cat "$dir/b")"
for id in 22 0; do
  s=$(req DELETE "/api/person-subscriptions/$id" -H "cookie: $cookie" -H "$json") || fail "second person removal request"
  expect_status 404 "$s" "person removal of $id"
  [ "$(cat "$dir/b")" = '{"error":"unknown Person"}' ] || fail "person removal of $id: unexpected body: $(cat "$dir/b")"
done
s=$(req GET /api/person-subscriptions -H "cookie: $cookie") || fail "person list after removal request"
expect_status 200 "$s" "person list after removal"
[ "$(cat "$dir/b")" = '[]' ] || fail "person list after removal: unexpected body: $(cat "$dir/b")"
[ "$(curl -s --max-time 5 "http://$xstub/stub/adds")" = "$adds" ] || fail "the Person removal changed the adds"
stop

# A search 61 s old is overdue under a 60 s interval, so it runs once at start, without pausing, and skips the Sent S01E01. The refresh
# above did not backdate it: each job keeps its own row.
searched_at() { python3 -I -c 'import json,sys; print(next((e["download"] or {}).get("searched_at", 0) for e in json.loads(sys.argv[1]) if (e["season"], e["number"]) == (2, 1)))' "$1"; }
before_at=$(searched_at "$seen") || fail "no S02E01 searched_at before the search run"
searches=$(search_requests)
adds=$(curl -s --max-time 5 "http://$xstub/stub/adds") || fail "adds request before the search run"
python3 -I -c 'import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); n=c.execute("UPDATE schedule SET last_run=last_run-61 WHERE job=?",(sys.argv[2],)).rowcount; c.commit(); sys.exit(n!=1)' "$dir/schedule.sqlite" search || fail "the first start did not record the search schedule"
start ENTERTAINARR_SCHEDULE_SEARCH_INTERVAL_SECS=60 ENTERTAINARR_SCHEDULE_SEARCH_SPACING_SECS=0 ENTERTAINARR_RELEASES_PREFERRED_AUDIO=mp3-320 ENTERTAINARR_RELEASES_FALLBACK_AUDIO=flac
for _ in $(seq 50); do
  s=$(req GET /api/subscriptions/7/episodes -H "cookie: $cookie") || fail "overdue search: episodes request"
  expect_status 200 "$s" "overdue search: episodes"
  seen=$(cat "$dir/b")
  after_at=$(searched_at "$seen") || fail "no S02E01 searched_at after the search run"
  if grep -qF '"title":"Future","air_date":"2020-05-08","status":"wanted","download":{"state":"not_found"' <<<"$seen" \
    && grep -qF '"title":"Second","air_date":"2021-05-08","status":"wanted","download":{"state":"not_found"' <<<"$seen" \
    && [ "$after_at" -gt "$before_at" ]; then break; fi
  sleep 0.1
done
grep -qF '"title":"Future","air_date":"2020-05-08","status":"wanted","download":{"state":"not_found"' <<<"$seen" \
  && grep -qF '"title":"Second","air_date":"2021-05-08","status":"wanted","download":{"state":"not_found"' <<<"$seen" \
  && [ "$after_at" -gt "$before_at" ] || fail "the overdue search did not run: $seen"
# The Movie pass follows the Episode pass: Movie 13 is Released now, and its year comes from the digital date.
downloading=
for _ in $(seq 50); do
  s=$(req GET /api/movie-subscriptions -H "cookie: $cookie") || fail "overdue search: movie list request"
  expect_status 200 "$s" "overdue search: movie list"
  if grep -qF '"tmdb_id":13,"title":"Stub Pending","year":2020,"poster_url":null,"released":true,"in_library":false,"download":{"state":"downloading","progress":42},"watched":false}' "$dir/b"; then downloading=1; break; fi
  sleep 0.1
done
[ -n "$downloading" ] || fail "the overdue search did not send Movie 13: $(cat "$dir/b")"
# The Album pass follows the Movie pass: the stub's MP3 320 Release is sent for Stub Album.
mp3="magnet:?xt=urn:btih:$(printf '8%.0s' $(seq 40))"
album_sent=
for _ in $(seq 50); do
  adds_now=$(curl -s --max-time 5 "http://$xstub/stub/adds") || fail "adds request while waiting for the Album send"
  if grep -qF "$mp3" <<<"$adds_now"; then album_sent=1; break; fi
  sleep 0.1
done
[ -n "$album_sent" ] || fail "the overdue search did not send the MP3 320 Release of Stub Album: $adds_now"
sleep 1
# At each of two enabled indexers, an Episode or Movie is searched by id and by title, an Album once.
[ "$(search_requests)" = "$((searches + 20))" ] || fail "the overdue search did not search exactly S01E02, S02E01, S02E02, Movie 13, Stub Album and New Album, not Undated Album"
# The 2020 Release is sent, not the 2019 one with more seeders, then the Album's MP3 320 Release, not the FLAC one with more seeders.
[ "$(curl -s --max-time 5 "http://$xstub/stub/adds")" = "${adds%]}, \"magnet:?xt=urn:btih:$(printf 'e%.0s' $(seq 40))\", \"$mp3\"]" ] || fail "the overdue search did not send exactly the 2020 Release of Movie 13 then the MP3 320 Release of Stub Album"
stop
config=

# The boot pass imports a completed download. A Library root that is not a folder keeps the Episode
# Wanted with the error; a real root gets the file. Both runs share one database. It runs last,
# because completing the stub's download would change what the earlier sections see.
sed "s|^database = .*|database = \"$dir/import.sqlite\"|" "$dir/config.toml" >"$dir/import.toml"
touch "$dir/not-a-folder"
sed "s|^library = .*|library = { tv = \"$dir/not-a-folder\", movies = \"$dir/movies\", music = \"$dir/music\" }|" "$dir/import.toml" >"$dir/import-failing.toml"
config="$dir/import.toml"
start
s=$(req POST /api/sign-in -H "$json" -d '{"username":"admin","password":"correct horse"}') || fail "import sign-in request"
expect_status 204 "$s" "import sign-in"
cookie=$(grep -i '^set-cookie:' "$dir/h" | sed -n 's/.*\(entertainarr_session=[0-9a-f]\{64\}\).*/\1/p')
[ -n "$cookie" ] || fail "no session cookie for the import run"
s=$(req POST /api/subscriptions -H "cookie: $cookie" -H "$json" -d '{"tmdb_id":7}') || fail "import subscribe request"
expect_status 201 "$s" "import subscribe"
wait_episodes "import subscribe"
source_sum=$(sha256sum "$release/Stub.Show.S01E01.1080p.WEB.mkv") || fail "source checksum"
s=$(curl -s --max-time 5 -o /dev/null -w '%{http_code}' -X POST "http://$dstub/stub/complete") || fail "complete request"
expect_status 200 "$s" "complete the download"
stub_lines=$(wc -l <"$dir/download-stub.log")
stop

wait_stub_line() {
  for _ in $(seq 50); do
    ! grep -qxF "$1" < <(tail -n +"$((stub_lines + 1))" "$dir/download-stub.log") || return 0
    sleep 0.1
  done
  fail "$2: the stub never saw '$1'"
}

wait_pilot() {
  local seen=
  for _ in $(seq 50); do
    s=$(req GET /api/subscriptions/7/episodes -H "cookie: $cookie") || fail "$1: episodes request"
    expect_status 200 "$s" "$1: episodes"
    seen=$(cat "$dir/b")
    ! grep -qF "$2" <<<"$seen" || return 0
    sleep 0.1
  done
  fail "$1: Pilot never showed '$2': $seen"
}

pilot='"title":"Pilot","air_date":"2020-05-01"'
config="$dir/import-failing.toml"
start
wait_stub_line "GET /api/v2/torrents/files" "failing import"
wait_pilot "failing import" "$pilot"',"status":"wanted","download":{"state":"import_failed","error":"could not copy into the Library: the Library folder is missing"},"watched":false,"next":false}'
[ -z "$(find "$dir" -name '.entertainarr-*')" ] || fail "failing import left a temporary file"
stop

season="$dir/library/Stub Show (2020)/Season 01"
config="$dir/import.toml"
start
for _ in $(seq 50); do
  [ ! -e "$season/Stub Show - S01E01 - Pilot.mkv" ] || break
  sleep 0.1
done
[ -e "$season/Stub Show - S01E01 - Pilot.mkv" ] || fail "import: the Episode was not copied into the Library"
wait_pilot "import" "$pilot"',"status":"library","download":null,"watched":false,"next":false}'
cmp "$release/Stub.Show.S01E01.1080p.WEB.mkv" "$season/Stub Show - S01E01 - Pilot.mkv" || fail "import: the copy differs from the source"
[ "$(ls -A "$season" | wc -l)" = 1 ] || fail "import: the Season folder holds more than the Episode: $(ls -A "$season")"
[ -z "$(find "$dir" -name '.entertainarr-*')" ] || fail "import left a temporary file"
[ "$(sha256sum "$release/Stub.Show.S01E01.1080p.WEB.mkv")" = "$source_sum" ] || fail "import changed the source"
others=$(tail -n +"$((stub_lines + 1))" "$dir/download-stub.log" | grep -vxE 'POST /api/v2/auth/login|GET /api/v2/torrents/info|GET /api/v2/torrents/files' || true)
[ -z "$others" ] || fail "import sent other requests to the client: $others"
stop

# Movie 13 and Stub Album are Sent in the schedule run's database and the schedule stub is the only
# one that has not completed its download. The stub lists every file under its root, so the Sent
# Episode there imports too, into a throwaway TV root, and the Album imports from its own folder.
movie_release="$dir/schedule-downloads/Stub.Pending.2020.1080p.WEB"
mkdir -p "$movie_release/Sample" "$dir/schedule-tv"
head -c 4000 /dev/urandom >"$movie_release/Stub.Pending.2020.1080p.WEB.mkv"
head -c 9000 /dev/urandom >"$movie_release/Sample/stub.pending.sample.mkv"
album_release="$dir/schedule-downloads/Stub Artist - Stub Album (2020)"
mkdir "$album_release"
python3 scripts/audio-fixture.py "$album_release/01.flac" "First Song" 1
python3 scripts/audio-fixture.py "$album_release/02.flac" "Second Song" 2
head -c 2000 /dev/urandom >"$album_release/cover.jpg"
head -c 1500 /dev/urandom >"$album_release/back.jpg"
touch "$dir/not-a-folder"
movie_sum=$(sha256sum "$movie_release/Stub.Pending.2020.1080p.WEB.mkv") || fail "movie source checksum"
s=$(curl -s --max-time 5 -o /dev/null -w '%{http_code}' -X POST "http://$xstub/stub/complete") || fail "movie complete request"
expect_status 200 "$s" "complete the Movie download"
sed "s|^library = .*|library = { tv = \"$dir/schedule-tv\", movies = \"$dir/not-a-folder\", music = \"$dir/not-a-folder\" }|" "$dir/schedule.toml" >"$dir/movie-failing.toml"
sed "s|^library = .*|library = { tv = \"$dir/schedule-tv\", movies = \"$dir/movies\", music = \"$dir/music\" }|" "$dir/schedule.toml" >"$dir/movie-import.toml"

wait_movie_13() {
  local seen=
  for _ in $(seq 50); do
    s=$(req GET /api/movie-subscriptions -H "cookie: $cookie") || fail "$1: movie list request"
    expect_status 200 "$s" "$1: movie list"
    seen=$(cat "$dir/b")
    ! grep -qF "$2" <<<"$seen" || return 0
    sleep 0.1
  done
  fail "$1: Movie 13 never showed '$2': $seen"
}

album_url=/api/artist-subscriptions/5e2e0000-0000-4000-8000-000000000001/albums
album_head='{"mbid":"5e2e0000-0000-4000-8000-000000000002","title":"Stub Album","year":2020,'

wait_album() {
  local seen=
  for _ in $(seq 50); do
    s=$(req GET "$album_url" -H "cookie: $cookie") || fail "$1: album list request"
    expect_status 200 "$s" "$1: album list"
    seen=$(cat "$dir/b")
    ! grep -qF "$album_head$2" <<<"$seen" || return 0
    sleep 0.1
  done
  fail "$1: Stub Album never showed '$2': $seen"
}

movie_head='"tmdb_id":13,"title":"Stub Pending","year":2020,"poster_url":null,"released":true,'
config="$dir/movie-failing.toml"
start
s=$(req POST /api/sign-in -H "$json" -d '{"username":"admin","password":"correct horse"}') || fail "movie import sign-in request"
expect_status 204 "$s" "movie import sign-in"
cookie=$(grep -i '^set-cookie:' "$dir/h" | sed -n 's/.*\(entertainarr_session=[0-9a-f]\{64\}\).*/\1/p')
[ -n "$cookie" ] || fail "no session cookie for the Movie import run"
wait_movie_13 "failing Movie import" "$movie_head"'"in_library":false,"download":{"state":"import_failed","error":"could not copy into the Library: the Library folder is missing"},"watched":false}'
wait_album "failing Album import" '"in_library":false,"needs_check":false,"import_error":"could not copy into the Library: the Library folder is missing"}'
[ -z "$(find "$dir" -name '.entertainarr-*')" ] || fail "failing Movie import left a temporary file"
stop

movie_folder="$dir/movies/Stub Pending (2020)"
config="$dir/movie-import.toml"
mb_lines=$(wc -l <"$dir/musicbrainz-stub.log")
start
s=$(req POST /api/sign-in -H "$json" -d '{"username":"admin","password":"correct horse"}') || fail "movie import sign-in request"
expect_status 204 "$s" "movie import sign-in"
cookie=$(grep -i '^set-cookie:' "$dir/h" | sed -n 's/.*\(entertainarr_session=[0-9a-f]\{64\}\).*/\1/p')
[ -n "$cookie" ] || fail "no session cookie for the Movie import run"
for _ in $(seq 50); do
  [ ! -e "$movie_folder/Stub Pending (2020).mkv" ] || break
  sleep 0.1
done
[ -e "$movie_folder/Stub Pending (2020).mkv" ] || fail "Movie import: the Movie was not copied into the Library"
wait_movie_13 "Movie import" "$movie_head"'"in_library":true,"download":null,"watched":false}'
cmp "$movie_release/Stub.Pending.2020.1080p.WEB.mkv" "$movie_folder/Stub Pending (2020).mkv" || fail "Movie import: the copy differs from the source"
[ "$(ls -A "$movie_folder" | wc -l)" = 1 ] || fail "Movie import: the Movie folder holds more than the Movie: $(ls -A "$movie_folder")"
album_folder="$dir/music/Stub Artist/Stub Album (2020)"
wait_album "Album import" '"in_library":true,"needs_check":true,"import_error":null}'
[ "$(ls -A "$album_folder" | wc -l)" = 3 ] || fail "Album import: the Album folder does not hold exactly the two tracks and the cover: $(ls -A "$album_folder")"
cmp "$album_release/01.flac" "$album_folder/01 - First Song.flac" || fail "Album import: track 1 differs from the source"
cmp "$album_release/02.flac" "$album_folder/02 - Second Song.flac" || fail "Album import: track 2 differs from the source"
cmp "$album_release/cover.jpg" "$album_folder/cover.jpg" || fail "Album import: the cover differs from the source"
tail -n +"$((mb_lines + 1))" "$dir/musicbrainz-stub.log" | grep -qE '"GET /ws/2/release\?release-group=5e2e0000-0000-4000-8000-000000000002&inc=media&[^ ]* HTTP/1\.1" 200 ' || fail "Album import: MusicBrainz did not answer the release lookup with 200"
[ -z "$(find "$dir" -name '.entertainarr-*')" ] || fail "Movie import left a temporary file"
[ "$(sha256sum "$movie_release/Stub.Pending.2020.1080p.WEB.mkv")" = "$movie_sum" ] || fail "Movie import changed the source"
stop

# A download the torrent client stops listing is released after an hour and searched again. It runs
# on its own database and stub, and time moves by editing the stored timestamps while the app is stopped.
mkdir "$dir/recover-downloads"
echo info >"$dir/recover-downloads/readme.nfo"
python3 scripts/download-stub.py --auth --downloads "$dir/recover-downloads" 2>"$dir/recover-stub.log" >"$dir/recover-stub.out" &
kpid=$!
kstub=$(listen_addr "$dir/recover-stub.out" "$kpid" "lost download stub")
sed -e "s|^database = .*|database = \"$dir/recover.sqlite\"|" \
  -e "s|^prowlarr = .*|prowlarr = { url = \"http://$kstub\", api_key = \"e2e-prowlarr-key\" }|" \
  -e "s|^torrent = .*|torrent = { url = \"http://$kstub\", username = \"e2e\", password = \"e2e-torrent-pw\" }|" \
  "$dir/config.toml" >"$dir/recover.toml"
config="$dir/recover.toml"
# Runs the Python statements in $1 against the database, as the connection c, and commits.
recover_db() { python3 -I -c 'import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); exec(sys.argv[2]); c.commit()' "$dir/recover.sqlite" "$1"; }
overdue_search() {
  recover_db 'assert c.execute("UPDATE schedule SET last_run=last_run-61 WHERE job=\"search\"").rowcount == 1' || fail "lost downloads: no search schedule was recorded"
  start ENTERTAINARR_SCHEDULE_SEARCH_INTERVAL_SECS=60 ENTERTAINARR_SCHEDULE_SEARCH_SPACING_SECS=0
}
wait_recover_adds() {
  local seen=
  for _ in $(seq 50); do
    seen=$(curl -s --max-time 5 "http://$kstub/stub/adds") || fail "$1: adds request"
    [ "$seen" != "$2" ] || return 0
    sleep 0.1
  done
  fail "$1: unexpected adds: $seen, want $2"
}
a="\"magnet:?xt=urn:btih:$(printf 'a%.0s' $(seq 40))\""
d="\"magnet:?xt=urn:btih:$(printf 'd%.0s' $(seq 40))\""
seven="\"magnet:?xt=urn:btih:$(printf '7%.0s' $(seq 40))\""
start
s=$(req POST /api/sign-in -H "$json" -d '{"username":"admin","password":"correct horse"}') || fail "lost downloads sign-in request"
expect_status 204 "$s" "lost downloads sign-in"
cookie=$(grep -i '^set-cookie:' "$dir/h" | sed -n 's/.*\(entertainarr_session=[0-9a-f]\{64\}\).*/\1/p')
[ -n "$cookie" ] || fail "no session cookie for the lost downloads run"
s=$(req POST /api/subscriptions -H "cookie: $cookie" -H "$json" -d '{"tmdb_id":7}') || fail "lost downloads subscribe request"
expect_status 201 "$s" "lost downloads subscribe"
wait_recover_adds "lost downloads subscribe" "[$a]"
s=$(req POST /api/movie-subscriptions -H "cookie: $cookie" -H "$json" -d '{"tmdb_id":10}') || fail "lost downloads movie subscribe request"
expect_status 201 "$s" "lost downloads movie subscribe"
wait_recover_adds "lost downloads movie subscribe" "[$a, $d]"
s=$(req POST /api/artist-subscriptions -H "cookie: $cookie" -H "$json" -d '{"mbid":"5e2e0000-0000-4000-8000-000000000001"}') || fail "lost downloads artist subscribe request"
expect_status 201 "$s" "lost downloads artist subscribe"
stop
overdue_search
wait_recover_adds "lost downloads first search" "[$a, $d, $seven]"
stop

s=$(curl -s --max-time 5 -o /dev/null -w '%{http_code}' -X POST "http://$kstub/stub/forget") || fail "forget request"
expect_status 200 "$s" "forget"
start
periods=
for _ in $(seq 50); do
  # Fails until the column exists and the pass has run.
  periods=$(recover_db 'print(sum(c.execute(f"SELECT COUNT(missing_since) FROM {t}").fetchone()[0] for t in ("episodes","movies","albums")))' 2>/dev/null) || periods=
  [ "$periods" != 3 ] || break
  sleep 0.1
done
[ "$periods" = 3 ] || fail "lost downloads: no missing period was stored"
stop

recover_db 'assert [c.execute(f"UPDATE {t} SET missing_since=missing_since-3600 WHERE missing_since IS NOT NULL").rowcount for t in ("episodes","movies","albums")] == [1,1,1]' || fail "lost downloads: not one missing period per kind"
start
released=
for _ in $(seq 50); do
  s=$(req GET /api/subscriptions/7/episodes -H "cookie: $cookie") || fail "lost downloads: episodes request"
  expect_status 200 "$s" "lost downloads: episodes"
  episodes=$(cat "$dir/b")
  s=$(req GET /api/movie-subscriptions -H "cookie: $cookie") || fail "lost downloads: movie list request"
  expect_status 200 "$s" "lost downloads: movie list"
  album=$(recover_db 'print(c.execute("SELECT COUNT(*) FROM albums WHERE mbid=\"5e2e0000-0000-4000-8000-000000000002\" AND torrent_hash IS NULL").fetchone()[0])') || fail "lost downloads: album query"
  if grep -qF '"title":"Pilot","air_date":"2020-05-01","status":"wanted","download":{"state":"failed"' <<<"$episodes" \
    && grep -qF '"tmdb_id":10,"title":"Stub Credit","year":2021,"poster_url":null,"released":true,"in_library":false,"download":{"state":"failed"' "$dir/b" \
    && [ "$album" = 1 ]; then released=1; break; fi
  sleep 0.1
done
[ -n "$released" ] || fail "lost downloads: not all three were released: $episodes $(cat "$dir/b") unclaimed Stub Album: $album"
stop

overdue_search
wait_recover_adds "lost downloads second search" "[$a, $d, $seven, $a, $d, $seven]"
sleep 1
wait_recover_adds "lost downloads second search, settled" "[$a, $d, $seven, $a, $d, $seven]"
stop
config=

# The sonarr Migration runs on its own database. The stub serves fixtures only for the key in the X-Api-Key
# header; every response, the app's logs and the database are checked for both keys.
sonarr_key=e2e-sonarr-key
wrong_key=e2e-wrong-sonarr-key
python3 scripts/arr-stub.py "$sonarr_key" scripts/sonarr-fixtures 2>"$dir/sonarr-stub.log" >"$dir/sonarr-stub.out" &
opid=$!
ostub=$(listen_addr "$dir/sonarr-stub.out" "$opid" "sonarr stub")
s=$(curl -s --max-time 5 -o /dev/null -w '%{http_code}' -H "X-Api-Key: $sonarr_key" "http://$ostub/api/v3/series?apikey=$sonarr_key") || fail "sonarr stub: key in the query request"
expect_status 400 "$s" "sonarr stub with the key in the query"
no_key() { if grep -qF -e "$sonarr_key" -e "$wrong_key" "$dir/h" "$dir/b"; then fail "$1: a response echoes a sonarr key"; fi; }
sed "s|^database = .*|database = \"$dir/sonarr.sqlite\"|" "$dir/config.toml" >"$dir/sonarr.toml"
config="$dir/sonarr.toml"
start
s=$(req POST /api/sign-in -H "$json" -d '{"username":"admin","password":"correct horse"}') || fail "sonarr sign-in request"
expect_status 204 "$s" "sonarr sign-in"
cookie=$(grep -i '^set-cookie:' "$dir/h" | sed -n 's/.*\(entertainarr_session=[0-9a-f]\{64\}\).*/\1/p')
[ -n "$cookie" ] || fail "no session cookie for the sonarr run"
s=$(req POST /api/users -H "cookie: $cookie" -H "$json" -d '{"username":"dave","password":"dave pw"}') || fail "create dave request"
expect_status 201 "$s" "create dave"
s=$(req POST /api/sign-in -H "$json" -d '{"username":"dave","password":"dave pw"}') || fail "dave sign-in request"
expect_status 204 "$s" "dave sign-in"
dave_cookie=$(grep -i '^set-cookie:' "$dir/h" | sed -n 's/.*\(entertainarr_session=[0-9a-f]\{64\}\).*/\1/p')
[ -n "$dave_cookie" ] || fail "no session cookie for dave"
run="{\"url\":\"http://$ostub\",\"api_key\":\"$sonarr_key\",\"from\":\"/sonarr/tv\",\"to\":\"$dir/library\"}"
s=$(req POST /api/sonarr-migration -H "cookie: $dave_cookie" -H "$json" -d "$run") || fail "dave migration request"
no_key "dave migration"
expect_status 403 "$s" "dave migration"
[ "$(cat "$dir/b")" = '{"error":"only the Admin may do this"}' ] || fail "dave migration: unexpected body: $(cat "$dir/b")"
s=$(req POST /api/sonarr-migration -H "cookie: $cookie" -H "$json" -d "${run/$sonarr_key/$wrong_key}") || fail "wrong key migration request"
no_key "wrong key migration"
expect_status 400 "$s" "wrong key migration"
[ "$(cat "$dir/b")" = '{"error":"sonarr refused the API key"}' ] || fail "wrong key migration: unexpected body: $(cat "$dir/b")"
# Stub Show maps through TVDB 81189 to Show 7; its 1x9 file has no TMDB Episode. A second run changes nothing.
report='{"migrated":1,"not_migrated":[{"title":"Elsewhere Show","reason":"outside_library"},{"title":"Unmappable Show","reason":"no_tmdb_show"}],"unmatched":[{"title":"Stub Show","episodes":[{"season":1,"number":9}]}]}'
migrated='[{"season":1,"number":1,"title":"Pilot","air_date":"2020-05-01","status":"library","download":null,"watched":false,"next":false},{"season":1,"number":2,"title":"Future","air_date":"2099-01-01","status":"library","download":null,"watched":false,"next":false},{"season":1,"number":3,"title":"Undated","air_date":null,"status":"not_aired","download":null,"watched":false,"next":false},{"season":2,"number":1,"title":"Return","air_date":"2021-05-01","status":"wanted","download":null,"watched":false,"next":false}]'
for round in first second; do
  s=$(req POST /api/sonarr-migration -H "cookie: $cookie" -H "$json" -d "$run") || fail "$round migration request"
  no_key "$round migration"
  expect_status 200 "$s" "$round migration"
  [ "$(cat "$dir/b")" = "$report" ] || fail "$round migration: unexpected body: $(cat "$dir/b")"
  s=$(req GET /api/subscriptions -H "cookie: $cookie") || fail "$round migration: subscriptions request"
  expect_status 200 "$s" "$round migration: subscriptions"
  [ "$(cat "$dir/b")" = "[$show]" ] || fail "$round migration: Show 7 is not the one Subscription: $(cat "$dir/b")"
  s=$(req GET /api/subscriptions/7/episodes -H "cookie: $cookie") || fail "$round migration: episodes request"
  expect_status 200 "$s" "$round migration: episodes"
  [ "$(cat "$dir/b")" = "$migrated" ] || fail "$round migration: unexpected episodes: $(cat "$dir/b")"
done
stop
paths=$(python3 -I -c 'import sqlite3,sys; print("|".join(f"{s}x{n}={p}" for s, n, p in sqlite3.connect(sys.argv[1]).execute("SELECT season, number, library_path FROM episodes WHERE library_path IS NOT NULL ORDER BY season, number")))' "$dir/sonarr.sqlite") || fail "library_path query"
[ "$paths" = "1x1=$dir/library/Stub Show/Season 01/Stub Show - S01E01.mkv|1x2=$dir/library/Stub Show/Season 01/Stub Show - S01E02.mkv" ] || fail "unexpected library_path rows: $paths"
# An overdue search runs once at start. The download stub offers S01E01, so searching it would change its
# download and the stub's adds; S02E01, searched after it, shows the pass ran.
python3 -I -c 'import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); n=c.execute("UPDATE schedule SET last_run=last_run-61 WHERE job=?",(sys.argv[2],)).rowcount; c.commit(); sys.exit(n!=1)' "$dir/sonarr.sqlite" search || fail "the sonarr start did not record the search schedule"
adds=$(curl -s --max-time 5 "http://$dstub/stub/adds") || fail "adds request before the sonarr search"
searched=${migrated/'"status":"wanted","download":null'/'"status":"wanted","download":{"state":"not_found","searched_at":0}'}
start ENTERTAINARR_SCHEDULE_SEARCH_INTERVAL_SECS=60 ENTERTAINARR_SCHEDULE_SEARCH_SPACING_SECS=0
seen=
for _ in $(seq 50); do
  s=$(req GET /api/subscriptions/7/episodes -H "cookie: $cookie") || fail "sonarr search: episodes request"
  expect_status 200 "$s" "sonarr search: episodes"
  seen=$(sed -E 's/"searched_at":[0-9]+/"searched_at":0/g' "$dir/b") || fail "sonarr search: sed failed"
  [ "$seen" != "$searched" ] || break
  sleep 0.1
done
[ "$seen" = "$searched" ] || fail "sonarr search: episodes did not settle: $seen"
[ "$(curl -s --max-time 5 "http://$dstub/stub/adds")" = "$adds" ] || fail "the sonarr search sent a migrated Episode"
stop
# Exit 1 is "no match": a missing file (exit 2) must not pass as clean.
status=0
grep -qaF -e "$sonarr_key" -e "$wrong_key" "$dir"/log.* "$dir"/sonarr.sqlite* || status=$?
[ "$status" = 1 ] || fail "an app log or the database holds a sonarr key (grep exit $status)"
config=

# The Library scan runs on its own database and TV Library folder, and writes nothing. Confirming a
# folder saves its Show and leaves the files alone.
mkdir -p "$dir/scan-tv/stub_show_2020/S01" "$dir/scan-tv/by_nfo/S01" "$dir/scan-tv/unknown_2020" "$dir/scan-tv/Stub Show (2020)"
for f in "S01E01 - Pilot.mkv" "S01E01 - Pilot.mp4" "S01E09 - Future.mkv"; do echo video >"$dir/scan-tv/stub_show_2020/S01/Stub Show 2020 - $f"; done
echo video >"$dir/scan-tv/stub_show_2020/S01/trailer.mkv"
echo video >"$dir/scan-tv/Stub Show (2020)/Stub Show - S01E02 - Past.mkv"
echo '<tvshow><uniqueid type="tvdb">90001</uniqueid></tvshow>' >"$dir/scan-tv/by_nfo/tvshow.nfo"
echo video >"$dir/scan-tv/by_nfo/S01/Stub Other - S01E01-E02.mkv"
echo video >"$dir/scan-tv/by_nfo/S01/Stub Other - S01E03 - Second.mkv"
echo video >"$dir/scan-tv/unknown_2020/Unknown - S01E03.mkv"
sed -e "s|^database = .*|database = \"$dir/scan.sqlite\"|" \
  -e "s|^library = .*|library = { tv = \"$dir/scan-tv\", movies = \"$dir/movies\", music = \"$dir/music\" }|" \
  "$dir/config.toml" >"$dir/scan.toml"
config="$dir/scan.toml"
start
s=$(req POST /api/sign-in -H "$json" -d '{"username":"admin","password":"correct horse"}') || fail "scan sign-in request"
expect_status 204 "$s" "scan sign-in"
cookie=$(grep -i '^set-cookie:' "$dir/h" | sed -n 's/.*\(entertainarr_session=[0-9a-f]\{64\}\).*/\1/p')
[ -n "$cookie" ] || fail "no session cookie for the scan run"
s=$(req POST /api/users -H "cookie: $cookie" -H "$json" -d '{"username":"dave","password":"dave pw"}') || fail "scan: create dave request"
expect_status 201 "$s" "scan: create dave"
s=$(req POST /api/sign-in -H "$json" -d '{"username":"dave","password":"dave pw"}') || fail "scan: dave sign-in request"
expect_status 204 "$s" "scan: dave sign-in"
dave_cookie=$(grep -i '^set-cookie:' "$dir/h" | sed -n 's/.*\(entertainarr_session=[0-9a-f]\{64\}\).*/\1/p')
[ -n "$dave_cookie" ] || fail "scan: no session cookie for dave"
scan_tree() {
  cd "$dir/scan-tv" && find . -printf '%P %y %s %T@\n' | sort && find . -type f -exec sha256sum {} + | sort
}
# The database, the tree, the torrent adds and the indexer searches. The schedules record their first
# start in the background, so their rows are left out.
scan_state() {
  python3 -I -c 'import sqlite3,sys; print("\n".join(l for l in sqlite3.connect(sys.argv[1]).iterdump() if not l.startswith("INSERT INTO \"schedule\"")))' "$dir/scan.sqlite" &&
    (scan_tree) &&
    curl -sf --max-time 5 "http://$dstub/stub/adds" &&
    prowlarr_queries
}
# confirm <cookie> <folder> <files> <tmdb_id> <new_episodes_only> <status> <body> [picked] [suggestions]
# `suggestions` replaces that part of the request, with any answer; empty leaves it out.
confirm() {
  s=$(req POST /api/library-scan/shows -H "cookie: $1" -H "$json" -d "{\"folder\":\"$2\",\"files\":$3,\"tmdb_id\":$4,\"new_episodes_only\":$5${8:+,\"picked\":$8}${9-,\"suggestions\":[]}}") || fail "confirm $2 request"
  expect_status "$6" "$s" "confirm $2"
  [ "$(cat "$dir/b")" = "$7" ] || fail "confirm $2: unexpected body: $(cat "$dir/b")"
}
# preview <cookie> <files> <status> <body>
preview() {
  s=$(req POST /api/library-scan/preview -H "cookie: $1" -H "$json" -d "{\"tmdb_id\":7,\"folders\":[{\"folder\":\"unknown_2020\",\"files\":$2}]}") || fail "preview request"
  expect_status "$3" "$s" "preview"
  [ "$(cat "$dir/b")" = "$4" ] || fail "preview: unexpected body: $(cat "$dir/b")"
}
tree_before=$(scan_tree) || fail "scan: tree before"
before=$(scan_state) || fail "scan: state before"
s=$(req POST /api/library-scan -H "cookie: $dave_cookie" -H "$json") || fail "dave scan request"
expect_status 403 "$s" "dave scan"
[ "$(cat "$dir/b")" = '{"error":"only the Admin may do this"}' ] || fail "dave scan: unexpected body: $(cat "$dir/b")"
other='{"tmdb_id":8,"title":"Stub Other","first_air_year":2019,"poster_url":null}'
# line <path> <reason> <season> <number>
line() { printf '{"path":"%s","reason":"%s","episodes":[{"season":%s,"number":%s}],"more":0}' "$@"; }
# answers <accepted: to add> <listed> <rejected: to add> <listed>
answers() { printf '{"accepted":{"episodes_to_add":%s,"listed":[%s]},"rejected":{"episodes_to_add":%s,"listed":[%s]}}' "$@"; }
pilot_extra=$(line "S01/Stub Show 2020 - S01E01 - Pilot.mp4" extra 1 1)
trailer='{"path":"S01/trailer.mkv","reason":"no_number","episodes":[],"more":0}'
listed="$pilot_extra,$trailer"
titled='{"path":"Stub Show - S01E02 - Past.mkv","reason":"other_title","episodes":[{"season":1,"number":2}],"more":0}'
future='{"path":"S01/Stub Show 2020 - S01E09 - Future.mkv","number":{"season":1,"number":9},"on_tmdb":false,"suggested":{"season":1,"number":2}}'
second='{"path":"S01/Stub Other - S01E03 - Second.mkv","number":{"season":1,"number":3},"on_tmdb":true,"suggested":{"season":1,"number":2}}'
past_extra=$(line "Stub Show - S01E02 - Past.mkv" extra 1 2)
second_extra=$(line "S01/Stub Other - S01E03 - Second.mkv" extra 1 2)
second_other=$(line "S01/Stub Other - S01E03 - Second.mkv" other_title 1 3)
future_extra=$(line "S01/Stub Show 2020 - S01E09 - Future.mkv" extra 1 2)
future_missing=$(line "S01/Stub Show 2020 - S01E09 - Future.mkv" not_on_tmdb 1 9)
scanned="{\"folders\":[{\"folder\":\"Stub Show (2020)\",\"files\":1,\"match\":{\"show\":$show,\"new_episodes_only\":null,\"episodes_to_add\":1,\"listed\":[$titled],\"suggested\":[],\"answers\":$(answers 0 "$past_extra,$titled" 1 "$titled")},\"to_check\":null},{\"folder\":\"by_nfo\",\"files\":2,\"match\":{\"show\":$other,\"new_episodes_only\":null,\"episodes_to_add\":2,\"listed\":[],\"suggested\":[$second],\"answers\":$(answers 2 "$second_extra" 3 "$second_other")},\"to_check\":null},{\"folder\":\"stub_show_2020\",\"files\":4,\"match\":{\"show\":$show,\"new_episodes_only\":null,\"episodes_to_add\":1,\"listed\":[$listed],\"suggested\":[$future],\"answers\":$(answers 2 "$listed" 1 "$pilot_extra,$future_missing,$trailer")},\"to_check\":null},{\"folder\":\"unknown_2020\",\"files\":1,\"match\":null,\"to_check\":{\"reason\":\"no_match\"}}]}"
s=$(req POST /api/library-scan -H "cookie: $cookie" -H "$json") || fail "scan request"
expect_status 200 "$s" "scan"
[ "$(cat "$dir/b")" = "$scanned" ] || fail "scan: unexpected body: $(cat "$dir/b")"
mv "$dir/scan-tv" "$dir/scan-tv.moved"
s=$(req POST /api/library-scan -H "cookie: $cookie" -H "$json") || fail "missing library scan request"
expect_status 409 "$s" "missing library scan"
[ "$(cat "$dir/b")" = '{"error":"the TV Library folder is missing","reason":"missing"}' ] || fail "missing library scan: unexpected body: $(cat "$dir/b")"
mkdir "$dir/scan-tv"
s=$(req POST /api/library-scan -H "cookie: $cookie" -H "$json") || fail "empty library scan request"
expect_status 409 "$s" "empty library scan"
[ "$(cat "$dir/b")" = '{"error":"the TV Library folder has no Show folder","reason":"empty"}' ] || fail "empty library scan: unexpected body: $(cat "$dir/b")"
rmdir "$dir/scan-tv"
mv "$dir/scan-tv.moved" "$dir/scan-tv"
confirm "$dave_cookie" by_nfo 1 8 true 403 '{"error":"only the Admin may do this"}'
confirm "$cookie" stub_show_2020 5 7 true 409 '{"error":"the Show folder has fewer files than at the scan","reason":"fewer_files"}'
confirm "$cookie" ../library 1 7 true 409 '{"error":"the Show folder is missing","reason":"folder_missing"}'
preview "$dave_cookie" 1 403 '{"error":"only the Admin may do this"}'
preview "$cookie" 1 200 "{\"folders\":[{\"folder\":\"unknown_2020\",\"files\":1,\"match\":{\"show\":$show,\"new_episodes_only\":null,\"episodes_to_add\":1,\"listed\":[],\"suggested\":[],\"answers\":null},\"to_check\":null}]}"
preview "$cookie" 2 409 '{"error":"the Show folder has fewer files than at the scan","reason":"fewer_files","folder":"unknown_2020"}'
confirm "$cookie" by_nfo 2 8 true 409 '{"error":"the request does not say which suggested Episodes were shown; reload the page","reason":"reload_page"}' "" ""
after=$(scan_state) || fail "scan: state after"
[ "$after" = "$before" ] || fail "the scan, a preview or a refused confirm changed something: $(diff <(echo "$before") <(echo "$after") || true)"

adds=$(curl -sf --max-time 5 "http://$dstub/stub/adds") || fail "adds request before the confirms"
queries=$(prowlarr_queries) || fail "indexer log before the confirms"
confirm "$cookie" by_nfo 2 8 true 200 '{"episodes_added":2,"new_episodes_only":true,"undecided":1}' "" ",\"suggestions\":[$second]"
confirm "$cookie" stub_show_2020 4 7 false 200 '{"episodes_added":1,"new_episodes_only":false,"undecided":1}'
# A later folder of the Show keeps the first choice.
confirm "$cookie" "Stub Show (2020)" 1 7 true 200 '{"episodes_added":1,"new_episodes_only":false,"undecided":0}'
episodes_8='[{"season":1,"number":1,"title":"First","air_date":"2019-03-01","status":"library","download":null,"watched":false,"next":false},{"season":1,"number":2,"title":"Second","air_date":"2019-03-08","status":"library","download":null,"watched":false,"next":false},{"season":1,"number":3,"title":"Third","air_date":"2019-03-15","status":"left_out","download":null,"watched":false,"next":false}]'
episodes_7='[{"season":1,"number":1,"title":"Pilot","air_date":"2020-05-01","status":"library","download":null,"watched":false,"next":false},{"season":1,"number":2,"title":"Future","air_date":"2099-01-01","status":"library","download":null,"watched":false,"next":false},{"season":1,"number":3,"title":"Undated","air_date":null,"status":"not_aired","download":null,"watched":false,"next":false},{"season":2,"number":1,"title":"Return","air_date":"2021-05-01","status":"wanted","download":null,"watched":false,"next":false}]'
for id in 8 7; do
  want=episodes_$id
  s=$(req GET "/api/subscriptions/$id/episodes" -H "cookie: $cookie") || fail "confirmed Show $id: episodes request"
  expect_status 200 "$s" "confirmed Show $id: episodes"
  [ "$(cat "$dir/b")" = "${!want}" ] || fail "confirmed Show $id: unexpected episodes: $(cat "$dir/b")"
done
[ "$(curl -sf --max-time 5 "http://$dstub/stub/adds")" = "$adds" ] || fail "a confirm sent a download"
[ "$(prowlarr_queries)" = "$queries" ] || fail "a confirm searched"
before=$(scan_state) || fail "scan: state before the second confirms"
confirm "$cookie" by_nfo 2 8 false 200 '{"episodes_added":0,"new_episodes_only":true,"undecided":1}'
confirm "$cookie" stub_show_2020 4 7 true 200 '{"episodes_added":0,"new_episodes_only":false,"undecided":1}'
after=$(scan_state) || fail "scan: state after the second confirms"
[ "$after" = "$before" ] || fail "a second confirm changed something: $(diff <(echo "$before") <(echo "$after") || true)"
tree_after=$(scan_tree) || fail "scan: tree after the confirms"
[ "$tree_after" = "$tree_before" ] || fail "a confirm changed the TV Library folder: $(diff <(echo "$tree_before") <(echo "$tree_after") || true)"
# A saved folder keeps its Show without its nfo.
mv "$dir/scan-tv/by_nfo/tvshow.nfo" "$dir/tvshow.nfo"
by_nfo_answers=$(answers 0 "$second_extra" 1 "$second_other")
rescanned="{\"folders\":[{\"folder\":\"Stub Show (2020)\",\"files\":1,\"match\":{\"show\":$show,\"new_episodes_only\":false,\"episodes_to_add\":0,\"listed\":[$titled],\"suggested\":[],\"answers\":$(answers 0 "$titled" 0 "$titled")},\"to_check\":null},{\"folder\":\"by_nfo\",\"files\":2,\"match\":{\"show\":$other,\"new_episodes_only\":true,\"episodes_to_add\":0,\"listed\":[],\"suggested\":[$second],\"answers\":$by_nfo_answers},\"to_check\":null},{\"folder\":\"stub_show_2020\",\"files\":4,\"match\":{\"show\":$show,\"new_episodes_only\":false,\"episodes_to_add\":0,\"listed\":[$listed],\"suggested\":[$future],\"answers\":$(answers 0 "$pilot_extra,$future_extra,$trailer" 0 "$pilot_extra,$future_missing,$trailer")},\"to_check\":null},{\"folder\":\"unknown_2020\",\"files\":1,\"match\":null,\"to_check\":{\"reason\":\"no_match\"}}]}"
s=$(req POST /api/library-scan -H "cookie: $cookie" -H "$json") || fail "scan without the nfo request"
expect_status 200 "$s" "scan without the nfo"
[ "$(cat "$dir/b")" = "$rescanned" ] || fail "scan without the nfo: unexpected body: $(cat "$dir/b")"
mv "$dir/tvshow.nfo" "$dir/scan-tv/by_nfo/tvshow.nfo"
# A picked Show is saved for a folder the scan matched to no Show.
changed='{"error":"the Show folder no longer matches this Show","reason":"match_changed"}'
confirm "$cookie" unknown_2020 1 7 true 409 "$changed"
confirm "$cookie" unknown_2020 1 9 true 404 '{"error":"unknown Show"}' true
confirm "$cookie" unknown_2020 1 7 true 200 '{"episodes_added":1,"new_episodes_only":false,"undecided":0}' true
episodes_7=${episodes_7/'"status":"not_aired"'/'"status":"library"'}
stop
paths=$(python3 -I -c 'import sqlite3,sys; print("|".join(f"{i}:{s}x{n}={p}" for i, s, n, p in sqlite3.connect(sys.argv[1]).execute("SELECT show_id, season, number, library_path FROM episodes WHERE library_path IS NOT NULL ORDER BY show_id, season, number")))' "$dir/scan.sqlite") || fail "scan: library_path query"
range="$dir/scan-tv/by_nfo/S01/Stub Other - S01E01-E02.mkv"
[ "$paths" = "7:1x1=$dir/scan-tv/stub_show_2020/S01/Stub Show 2020 - S01E01 - Pilot.mkv|7:1x2=$dir/scan-tv/Stub Show (2020)/Stub Show - S01E02 - Past.mkv|7:1x3=$dir/scan-tv/unknown_2020/Unknown - S01E03.mkv|8:1x1=$range|8:1x2=$range" ] || fail "scan: unexpected library_path rows: $paths"
# An overdue search runs once at start. It takes the Shows by title, so Stub Other is done before Stub
# Show's S02E01 settles.
python3 -I -c 'import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); n=c.execute("UPDATE schedule SET last_run=last_run-61 WHERE job=?",(sys.argv[2],)).rowcount; c.commit(); sys.exit(n!=1)' "$dir/scan.sqlite" search || fail "the scan start did not record the search schedule"
start ENTERTAINARR_SCHEDULE_SEARCH_INTERVAL_SECS=60 ENTERTAINARR_SCHEDULE_SEARCH_SPACING_SECS=0
searched=${episodes_7/'"status":"wanted","download":null'/'"status":"wanted","download":{"state":"not_found","searched_at":0}'}
seen=
for _ in $(seq 50); do
  s=$(req GET /api/subscriptions/7/episodes -H "cookie: $cookie") || fail "confirmed search: episodes request"
  expect_status 200 "$s" "confirmed search: episodes"
  seen=$(sed -E 's/"searched_at":[0-9]+/"searched_at":0/g' "$dir/b") || fail "confirmed search: sed failed"
  [ "$seen" != "$searched" ] || break
  sleep 0.1
done
[ "$seen" = "$searched" ] || fail "confirmed search: episodes did not settle: $seen"
[ "$(curl -sf --max-time 5 "http://$dstub/stub/adds")" = "$adds" ] || fail "the search after the confirms sent a download"
rows=$(python3 -I -c 'import sqlite3,sys; print("|".join(f"{i}:{s}x{n}" for i, s, n in sqlite3.connect(sys.argv[1]).execute("SELECT show_id, season, number FROM episodes WHERE searched_at IS NOT NULL ORDER BY show_id, season, number")))' "$dir/scan.sqlite") || fail "scan: searched query"
[ "$rows" = "7:2x1" ] || fail "the search after the confirms searched other than Stub Show S02E01: $rows"
# A picked Show also wins over the name's match. This comes after the search, which must see Stub
# Other's S01E03 Left out.
mkdir "$dir/scan-tv/stub-show-2020"
echo video >"$dir/scan-tv/stub-show-2020/S01E03 - Second.mkv"
confirm "$cookie" stub-show-2020 1 8 false 409 "$changed"
exact='{"path":"S01E03 - Second.mkv","number":{"season":1,"number":3},"on_tmdb":true,"suggested":{"season":1,"number":2}}'
confirm "$cookie" stub-show-2020 1 8 false 200 '{"episodes_added":1,"new_episodes_only":true,"undecided":0}' true ",\"suggestions\":[$exact],\"accept_suggestions\":false"
# Accepted, a number that TMDB does not have is saved as the suggested Episode.
echo video >"$dir/scan-tv/unknown_2020/Unknown - S01E09 - Return.mkv"
exact='{"path":"Unknown - S01E09 - Return.mkv","number":{"season":1,"number":9},"on_tmdb":false,"suggested":{"season":2,"number":1}}'
returned=$(line "Unknown - S01E09 - Return.mkv" not_on_tmdb 1 9)
preview "$cookie" 2 200 "{\"folders\":[{\"folder\":\"unknown_2020\",\"files\":2,\"match\":{\"show\":$show,\"new_episodes_only\":false,\"episodes_to_add\":0,\"listed\":[],\"suggested\":[$exact],\"answers\":$(answers 1 "" 0 "$returned")},\"to_check\":null}]}"
confirm "$cookie" unknown_2020 2 7 true 200 '{"episodes_added":1,"new_episodes_only":false,"undecided":0}' "" ",\"suggestions\":[$exact],\"accept_suggestions\":true"
second_picked=$(line "S01E03 - Second.mkv" other_title 1 3)
overridden=${rescanned/'{"folder":"stub_show_2020"'/"{\"folder\":\"stub-show-2020\",\"files\":1,\"match\":{\"show\":$other,\"new_episodes_only\":true,\"episodes_to_add\":0,\"listed\":[$second_picked],\"suggested\":[],\"answers\":$(answers 0 "$second_picked" 0 "$second_picked")},\"to_check\":null},{\"folder\":\"stub_show_2020\""}
overridden=${overridden/'"files":1,"match":null,"to_check":{"reason":"no_match"}'/"\"files\":2,\"match\":{\"show\":$show,\"new_episodes_only\":false,\"episodes_to_add\":0,\"listed\":[],\"suggested\":[],\"answers\":$(answers 0 "" 0 "")},\"to_check\":null"}
overridden=${overridden/"$by_nfo_answers"/"$(answers 0 "$second_extra" 0 "$(line "S01/Stub Other - S01E03 - Second.mkv" extra 1 3),$second_other")"}
s=$(req POST /api/library-scan -H "cookie: $cookie" -H "$json") || fail "scan after the picked saves request"
expect_status 200 "$s" "scan after the picked saves"
[ "$(cat "$dir/b")" = "$overridden" ] || fail "scan after the picked saves: unexpected body: $(cat "$dir/b")"
stop
paths=$(python3 -I -c 'import sqlite3,sys; print("|".join(p for p, in sqlite3.connect(sys.argv[1]).execute("SELECT library_path FROM episodes WHERE (show_id, season, number) IN (VALUES (7, 2, 1), (8, 1, 3)) ORDER BY show_id")))' "$dir/scan.sqlite") || fail "scan: picked library_path query"
[ "$paths" = "$dir/scan-tv/unknown_2020/Unknown - S01E09 - Return.mkv|$dir/scan-tv/stub-show-2020/S01E03 - Second.mkv" ] || fail "scan: unexpected picked library_path rows: $paths"
config=

# The radarr Migration runs on its own database. The stub serves fixtures only for the key in the X-Api-Key
# header; each response, and at the end every file under the e2e directory, is checked for both keys.
radarr_key=e2e-radarr-key
wrong_radarr_key=e2e-wrong-radarr-key
python3 scripts/arr-stub.py "$radarr_key" scripts/radarr-fixtures 2>"$dir/radarr-stub.log" >"$dir/radarr-stub.out" &
rpid=$!
rstub=$(listen_addr "$dir/radarr-stub.out" "$rpid" "radarr stub")
s=$(curl -s --max-time 5 -o /dev/null -w '%{http_code}' -H "X-Api-Key: $radarr_key" "http://$rstub/api/v3/movie?apikey=probe") || fail "radarr stub: key in the query request"
expect_status 400 "$s" "radarr stub with a key in the query"
# Exit 1 is "no match": a missing file (exit 2) must not pass as clean.
no_radarr_key() {
  local status=0
  grep -qaF -e "$radarr_key" -e "$wrong_radarr_key" "$dir/h" "$dir/b" || status=$?
  [ "$status" = 1 ] || fail "$1: a response holds a radarr key (grep exit $status)"
}
sed "s|^database = .*|database = \"$dir/radarr.sqlite\"|" "$dir/config.toml" >"$dir/radarr.toml"
config="$dir/radarr.toml"
start
s=$(req POST /api/sign-in -H "$json" -d '{"username":"admin","password":"correct horse"}') || fail "radarr sign-in request"
expect_status 204 "$s" "radarr sign-in"
cookie=$(grep -i '^set-cookie:' "$dir/h" | sed -n 's/.*\(entertainarr_session=[0-9a-f]\{64\}\).*/\1/p')
[ -n "$cookie" ] || fail "no session cookie for the radarr run"
s=$(req POST /api/users -H "cookie: $cookie" -H "$json" -d '{"username":"erin","password":"erin pw"}') || fail "create erin request"
expect_status 201 "$s" "create erin"
s=$(req POST /api/sign-in -H "$json" -d '{"username":"erin","password":"erin pw"}') || fail "erin sign-in request"
expect_status 204 "$s" "erin sign-in"
erin_cookie=$(grep -i '^set-cookie:' "$dir/h" | sed -n 's/.*\(entertainarr_session=[0-9a-f]\{64\}\).*/\1/p')
[ -n "$erin_cookie" ] || fail "no session cookie for erin"
run="{\"url\":\"http://$rstub\",\"api_key\":\"$radarr_key\",\"from\":\"/radarr/movies\",\"to\":\"$dir/movies\"}"
# A User is refused before the body is read, so a body that is not JSON gets the same 403.
for body in "$run" 'not json'; do
  s=$(req POST /api/radarr-migration -H "cookie: $erin_cookie" -H "$json" -d "$body") || fail "erin radarr migration request"
  no_radarr_key "erin radarr migration"
  expect_status 403 "$s" "erin radarr migration"
  [ "$(cat "$dir/b")" = '{"error":"only the Admin may do this"}' ] || fail "erin radarr migration: unexpected body: $(cat "$dir/b")"
done
s=$(req POST /api/radarr-migration -H "cookie: $cookie" -H "$json" -d "${run/$radarr_key/$wrong_radarr_key}") || fail "wrong key radarr migration request"
no_radarr_key "wrong key radarr migration"
expect_status 400 "$s" "wrong key radarr migration"
[ "$(cat "$dir/b")" = '{"error":"radarr refused the API key"}' ] || fail "wrong key radarr migration: unexpected body: $(cat "$dir/b")"
# Movie 10's file is inside the Library; Movie 11 has no file and comes last; Movie 12's file is outside.
# Neither the Migration nor the first start searches, and a second run changes nothing.
report='{"migrated":2,"not_migrated":[{"title":"Elsewhere Movie","reason":"outside_library"},{"title":"No Id Movie","reason":"no_tmdb_movie"},{"title":"Unknown Movie","reason":"no_tmdb_movie"}]}'
movies='[{"tmdb_id":10,"title":"Stub Credit","year":2021,"poster_url":null,"released":true,"in_library":true,"download":null,"watched":false},{"tmdb_id":11,"title":"Stub Movie","year":2021,"poster_url":"https://image.tmdb.org/t/p/w342/movie.jpg","released":true,"in_library":false,"download":null,"watched":false}]'
for round in first second; do
  s=$(req POST /api/radarr-migration -H "cookie: $cookie" -H "$json" -d "$run") || fail "$round radarr migration request"
  no_radarr_key "$round radarr migration"
  expect_status 200 "$s" "$round radarr migration"
  [ "$(cat "$dir/b")" = "$report" ] || fail "$round radarr migration: unexpected body: $(cat "$dir/b")"
  s=$(req GET /api/movie-subscriptions -H "cookie: $cookie") || fail "$round radarr migration: movie list request"
  expect_status 200 "$s" "$round radarr migration: movie list"
  [ "$(cat "$dir/b")" = "$movies" ] || fail "$round radarr migration: unexpected movie list: $(cat "$dir/b")"
done
stop
paths=$(python3 -I -c 'import sqlite3,sys; print("|".join(f"{t}={p}" for t, p in sqlite3.connect(sys.argv[1]).execute("SELECT tmdb_id, library_path FROM movies WHERE library_path IS NOT NULL ORDER BY tmdb_id")))' "$dir/radarr.sqlite") || fail "movie library_path query"
[ "$paths" = "10=$dir/movies/Stub Credit (2021)/Stub Credit.mkv" ] || fail "unexpected movie library_path rows: $paths"
# An overdue search runs once at start. The download stub offers Movie 10, so searching it would change the
# stub's adds; Movie 11, searched after it, shows the pass ran.
python3 -I -c 'import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); n=c.execute("UPDATE schedule SET last_run=last_run-61 WHERE job=?",(sys.argv[2],)).rowcount; c.commit(); sys.exit(n!=1)' "$dir/radarr.sqlite" search || fail "the radarr start did not record the search schedule"
adds=$(curl -s --max-time 5 "http://$dstub/stub/adds") || fail "adds request before the radarr search"
searched=${movies/'"in_library":false,"download":null'/'"in_library":false,"download":{"state":"not_found","searched_at":0}'}
start ENTERTAINARR_SCHEDULE_SEARCH_INTERVAL_SECS=60 ENTERTAINARR_SCHEDULE_SEARCH_SPACING_SECS=0
seen=
for _ in $(seq 100); do
  s=$(req GET /api/movie-subscriptions -H "cookie: $cookie") || fail "radarr search: movie list request"
  expect_status 200 "$s" "radarr search: movie list"
  seen=$(sed -E 's/"searched_at":[0-9]+/"searched_at":0/g' "$dir/b") || fail "radarr search: sed failed"
  [ "$seen" != "$searched" ] || break
  sleep 0.1
done
[ "$seen" = "$searched" ] || fail "radarr search: Movies did not settle: $seen"
[ "$(curl -s --max-time 5 "http://$dstub/stub/adds")" = "$adds" ] || fail "the radarr search sent a migrated Movie"
stop
# Responses, the app's stderr and stdout, the stubs' logs and the database files all live under $dir.
status=0
grep -rqaF -e "$radarr_key" -e "$wrong_radarr_key" "$dir" || status=$?
[ "$status" = 1 ] || fail "a file under the e2e directory holds a radarr key (grep exit $status)"
config=

# The lidarr Migration runs on its own database, with the same key checks as the radarr one. Stub Artist's
# Albums are matched or not by MusicBrainz's list; Zed Artist, last in lidarr's order, is a second Artist to migrate.
lidarr_key=e2e-lidarr-key
wrong_lidarr_key=e2e-wrong-lidarr-key
python3 scripts/arr-stub.py "$lidarr_key" scripts/lidarr-fixtures 2>"$dir/lidarr-stub.log" >"$dir/lidarr-stub.out" &
lpid=$!
lstub=$(listen_addr "$dir/lidarr-stub.out" "$lpid" "lidarr stub")
s=$(curl -s --max-time 5 -o /dev/null -w '%{http_code}' -H "X-Api-Key: $lidarr_key" "http://$lstub/api/v1/artist?apikey=probe") || fail "lidarr stub: key in the query request"
expect_status 400 "$s" "lidarr stub with a key in the query"
# Exit 1 is "no match": a missing file (exit 2) must not pass as clean.
no_lidarr_key() {
  local status=0
  grep -qaF -e "$lidarr_key" -e "$wrong_lidarr_key" "$dir/h" "$dir/b" || status=$?
  [ "$status" = 1 ] || fail "$1: a response holds a lidarr key (grep exit $status)"
}
zed=5e2e0000-0000-4000-8000-000000000007
outside=5e2e0000-0000-4000-8000-000000000006
unknown=5e2e0000-0000-4000-8000-000000000099
stub_artist=5e2e0000-0000-4000-8000-000000000001
stub_album=5e2e0000-0000-4000-8000-000000000002
new_album=5e2e0000-0000-4000-8000-000000000005
echo "{\"id\":\"$zed\",\"name\":\"Zed Artist\",\"type\":\"Group\",\"country\":\"GB\",\"disambiguation\":\"e2e zed\"}" >"$dir/musicbrainz/ws_2_artist_$zed.json"
mb_artist_lookups() { grep -cF '"GET /ws/2/artist/' "$dir/musicbrainz-stub.log" || true; }
sed "s|^database = .*|database = \"$dir/lidarr.sqlite\"|" "$dir/config.toml" >"$dir/lidarr.toml"
config="$dir/lidarr.toml"
start
s=$(req POST /api/sign-in -H "$json" -d '{"username":"admin","password":"correct horse"}') || fail "lidarr sign-in request"
expect_status 204 "$s" "lidarr sign-in"
cookie=$(grep -i '^set-cookie:' "$dir/h" | sed -n 's/.*\(entertainarr_session=[0-9a-f]\{64\}\).*/\1/p')
[ -n "$cookie" ] || fail "no session cookie for the lidarr run"
s=$(req POST /api/users -H "cookie: $cookie" -H "$json" -d '{"username":"erin","password":"erin pw"}') || fail "lidarr: create erin request"
expect_status 201 "$s" "lidarr: create erin"
s=$(req POST /api/sign-in -H "$json" -d '{"username":"erin","password":"erin pw"}') || fail "lidarr: erin sign-in request"
expect_status 204 "$s" "lidarr: erin sign-in"
erin_cookie=$(grep -i '^set-cookie:' "$dir/h" | sed -n 's/.*\(entertainarr_session=[0-9a-f]\{64\}\).*/\1/p')
[ -n "$erin_cookie" ] || fail "no session cookie for erin in the lidarr run"
run="{\"url\":\"http://$lstub\",\"api_key\":\"$lidarr_key\",\"from\":\"/lidarr/music\",\"to\":\"$dir/music\"}"
# A User is refused before the body is read, so a body that is not JSON gets the same 403.
for body in "$run" 'not json'; do
  s=$(req POST /api/lidarr-migration -H "cookie: $erin_cookie" -H "$json" -d "$body") || fail "erin lidarr migration request"
  no_lidarr_key "erin lidarr migration"
  expect_status 403 "$s" "erin lidarr migration"
  [ "$(cat "$dir/b")" = '{"error":"only the Admin may do this"}' ] || fail "erin lidarr migration: unexpected body: $(cat "$dir/b")"
done
s=$(req POST /api/lidarr-migration -H "cookie: $cookie" -H "$json" -d "${run/$lidarr_key/$wrong_lidarr_key}") || fail "wrong key lidarr migration request"
no_lidarr_key "wrong key lidarr migration"
expect_status 400 "$s" "wrong key lidarr migration"
[ "$(cat "$dir/b")" = '{"error":"lidarr refused the API key"}' ] || fail "wrong key lidarr migration: unexpected body: $(cat "$dir/b")"
# Stub Album's files sit in two folders under one Album folder; Stub Live is not among MusicBrainz's Albums;
# Elsewhere Artist's file is outside the Library and is never looked up; Unknown Artist is looked up each run.
report='{"migrated":2,"not_migrated":[{"title":"Elsewhere Artist","reason":"outside_library"},{"title":"No Id Artist","reason":"no_musicbrainz_artist"},{"title":"Unknown Artist","reason":"no_musicbrainz_artist"}],"unmatched":[{"title":"Stub Artist","albums":["Stub Live"]}]}'
albums="[{\"mbid\":\"$stub_album\",\"title\":\"Stub Album\",\"year\":2020,\"in_library\":true,\"needs_check\":false,\"import_error\":null},{\"mbid\":\"$new_album\",\"title\":\"New Album\",\"year\":2021,\"in_library\":false,\"needs_check\":false,\"import_error\":null},{\"mbid\":\"5e2e0000-0000-4000-8000-000000000003\",\"title\":\"Undated Album\",\"year\":null,\"in_library\":false,\"needs_check\":false,\"import_error\":null}]"
for round in first second; do
  lookups=$(mb_artist_lookups)
  # The throttle spaces MusicBrainz requests a second apart, so the first round takes several seconds.
  s=$(req POST /api/lidarr-migration -H "cookie: $cookie" -H "$json" -d "$run" --max-time 30) || fail "$round lidarr migration request"
  no_lidarr_key "$round lidarr migration"
  expect_status 200 "$s" "$round lidarr migration"
  [ "$(cat "$dir/b")" = "$report" ] || fail "$round lidarr migration: unexpected body: $(cat "$dir/b")"
  s=$(req GET "/api/artist-subscriptions/$stub_artist/albums" -H "cookie: $cookie") || fail "$round lidarr migration: albums request"
  expect_status 200 "$s" "$round lidarr migration: albums"
  [ "$(cat "$dir/b")" = "$albums" ] || fail "$round lidarr migration: unexpected albums: $(cat "$dir/b")"
  # The first round asks about Unknown, Stub and Zed; the second only about Unknown, whose id MusicBrainz does not know.
  want=$([ "$round" = first ] && echo 3 || echo 1)
  [ "$(($(mb_artist_lookups) - lookups))" = "$want" ] || fail "$round lidarr migration: want $want MusicBrainz Artist lookups, got $(($(mb_artist_lookups) - lookups))"
done
[ "$(grep -cF "\"GET /ws/2/artist/$unknown?" "$dir/musicbrainz-stub.log" || true)" = 2 ] || fail "MusicBrainz was not asked about Unknown Artist once a run"
status=0
grep -qF "$outside" "$dir/musicbrainz-stub.log" || status=$?
[ "$status" = 1 ] || fail "MusicBrainz was asked about the Artist outside the Library (grep exit $status)"
stop
paths=$(python3 -I -c 'import sqlite3,sys; print("|".join(f"{m}={p}" for m, p in sqlite3.connect(sys.argv[1]).execute("SELECT mbid, library_path FROM albums WHERE library_path IS NOT NULL ORDER BY mbid")))' "$dir/lidarr.sqlite") || fail "album library_path query"
[ "$paths" = "$stub_album=$dir/music/Stub Artist/Stub Album (2020)" ] || fail "unexpected album library_path rows: $paths"
# An overdue search runs once at start. The download stub offers Stub Album, so searching it would change the
# stub's adds; New Album, searched after it, shows the pass ran.
python3 -I -c 'import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); n=c.execute("UPDATE schedule SET last_run=last_run-61 WHERE job=?",(sys.argv[2],)).rowcount; c.commit(); sys.exit(n!=1)' "$dir/lidarr.sqlite" search || fail "the lidarr start did not record the search schedule"
adds=$(curl -s --max-time 5 "http://$dstub/stub/adds") || fail "adds request before the lidarr search"
searched_at() { python3 -I -c 'import sqlite3,sys; print(sqlite3.connect(sys.argv[1]).execute("SELECT searched_at FROM albums WHERE mbid = ?", (sys.argv[2],)).fetchone()[0])' "$dir/lidarr.sqlite" "$1"; }
start ENTERTAINARR_SCHEDULE_SEARCH_INTERVAL_SECS=60 ENTERTAINARR_SCHEDULE_SEARCH_SPACING_SECS=0
seen=None
for _ in $(seq 100); do
  seen=$(searched_at "$new_album") || fail "lidarr search: searched_at query"
  [ "$seen" = None ] || break
  sleep 0.1
done
[ "$seen" != None ] || fail "lidarr search: New Album was not searched"
[ "$(searched_at "$stub_album")" = None ] || fail "the lidarr search searched a migrated Album"
[ "$(curl -s --max-time 5 "http://$dstub/stub/adds")" = "$adds" ] || fail "the lidarr search sent a migrated Album"
stop
# Responses, the app's stderr and stdout, the stubs' logs and the database files all live under $dir.
status=0
grep -rqaF -e "$lidarr_key" -e "$wrong_lidarr_key" "$dir" || status=$?
[ "$status" = 1 ] || fail "a file under the e2e directory holds a lidarr key (grep exit $status)"
config=

# Stub Endless's numbers run on: its third Episode is found by number, past a range with more seeders.
sed "s|^database = .*|database = \"$dir/endless.sqlite\"|" "$dir/config.toml" >"$dir/endless.toml"
config="$dir/endless.toml"
start
s=$(req POST /api/sign-in -H "$json" -d '{"username":"admin","password":"correct horse"}') || fail "endless sign-in request"
expect_status 204 "$s" "endless sign-in"
cookie=$(grep -i '^set-cookie:' "$dir/h" | sed -n 's/.*\(entertainarr_session=[0-9a-f]\{64\}\).*/\1/p')
[ -n "$cookie" ] || fail "no session cookie for the endless run"
adds=$(curl -s --max-time 5 "http://$dstub/stub/adds") || fail "adds request before the endless subscription"
s=$(req POST /api/subscriptions -H "cookie: $cookie" -H "$json" -d '{"tmdb_id":16}') || fail "endless subscribe request"
expect_status 201 "$s" "endless subscribe"
seen=$adds
for _ in $(seq 100); do
  seen=$(curl -s --max-time 5 "http://$dstub/stub/adds") || fail "endless: adds request"
  [ "$seen" = "$adds" ] || break
  sleep 0.1
done
[ "$seen" = "${adds%]}, \"magnet:?xt=urn:btih:$(printf '3%.0s' $(seq 40))\"]" ] || fail "the endless search did not send exactly the grouped Release: $seen"
stop
config=

echo "e2e: ok"
