#!/usr/bin/env bash
# Browser e2e in the pinned Playwright image, with host networking because the server binds 127.0.0.1.
set -euo pipefail

pid= spid= dpid= mpid=
dir=$(mktemp -d)
cleanup() {
  status=$?
  if [ -n "$spid" ]; then
    kill "$spid" 2>/dev/null || true
    wait "$spid" 2>/dev/null || true
  fi
  if [ -n "$dpid" ]; then
    kill "$dpid" 2>/dev/null || true
    wait "$dpid" 2>/dev/null || true
  fi
  if [ -n "$mpid" ]; then
    kill "$mpid" 2>/dev/null || true
    wait "$mpid" 2>/dev/null || true
  fi
  if [ -n "$pid" ]; then
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  fi
  rm -rf "$dir"
  exit "$status"
}
trap cleanup EXIT

bin=target/debug/entertainarr
# The waits tolerate a missing file: a background command creates it only once its shell runs.
python3 scripts/tmdb-stub.py 2>"$dir/stub.log" >"$dir/stub.out" &
spid=$!
stub=
for _ in $(seq 50); do
  stub=$(sed -n 's/^listening on //p' "$dir/stub.out" 2>/dev/null || true)
  [ -z "$stub" ] || break
  if ! kill -0 "$spid" 2>/dev/null; then
    echo "e2e-web: TMDB stub exited before listening" >&2
    cat "$dir/stub.log" >&2
    exit 1
  fi
  sleep 0.1
done
if [ -z "$stub" ]; then
  echo "e2e-web: TMDB stub did not report a listen address" >&2
  exit 1
fi
python3 scripts/download-stub.py 2>"$dir/download-stub.log" >"$dir/download-stub.out" &
dpid=$!
dstub=
for _ in $(seq 50); do
  dstub=$(sed -n 's/^listening on //p' "$dir/download-stub.out" 2>/dev/null || true)
  [ -z "$dstub" ] || break
  if ! kill -0 "$dpid" 2>/dev/null; then
    echo "e2e-web: download stub exited before listening" >&2
    cat "$dir/download-stub.log" >&2
    exit 1
  fi
  sleep 0.1
done
if [ -z "$dstub" ]; then
  echo "e2e-web: download stub did not report a listen address" >&2
  exit 1
fi
python3 scripts/musicbrainz-stub.py 2>"$dir/musicbrainz-stub.log" >"$dir/musicbrainz-stub.out" &
mpid=$!
mbstub=
for _ in $(seq 50); do
  mbstub=$(sed -n 's/^listening on //p' "$dir/musicbrainz-stub.out" 2>/dev/null || true)
  [ -z "$mbstub" ] || break
  if ! kill -0 "$mpid" 2>/dev/null; then
    echo "e2e-web: MusicBrainz stub exited before listening" >&2
    cat "$dir/musicbrainz-stub.log" >&2
    exit 1
  fi
  sleep 0.1
done
if [ -z "$mbstub" ]; then
  echo "e2e-web: MusicBrainz stub did not report a listen address" >&2
  exit 1
fi
hash=$(printf '%s' 'correct horse' | "$bin" hash-password)
mkdir "$dir/library" "$dir/movies" "$dir/music"
mkdir -p "$dir/library/by_nfo/S01" "$dir/library/unknown_2020"
echo '<tvshow><uniqueid type="tvdb">90001</uniqueid></tvshow>' >"$dir/library/by_nfo/tvshow.nfo"
echo video >"$dir/library/by_nfo/S01/Stub Other - S01E01.mkv"
echo video >"$dir/library/by_nfo/S01/Stub Other - S01E02 - Third.mkv"
echo video >"$dir/library/by_nfo/trailer.mkv"
echo video >"$dir/library/unknown_2020/Unknown - S01E01.mkv"
cat >"$dir/config.toml" <<CONFIG
listen = "127.0.0.1:0"
database = "$dir/db.sqlite"
web_dir = "web/dist"
tmdb = { base_url = "http://$stub", access_token = "e2e-token" }
prowlarr = { url = "http://$dstub", api_key = "e2e-prowlarr-key" }
torrent = { url = "http://$dstub" }
library = { tv = "$dir/library", movies = "$dir/movies", music = "$dir/music" }

[admin]
username = "admin"
password_hash = "$hash"
CONFIG

log="$dir/log"
ENTERTAINARR_CONFIG="$dir/config.toml" ENTERTAINARR_MUSICBRAINZ_BASE_URL="http://$mbstub" env -u ENTERTAINARR_TMDB_ACCESS_TOKEN -u ENTERTAINARR_TMDB_BASE_URL \
  -u ENTERTAINARR_PROWLARR_URL -u ENTERTAINARR_PROWLARR_API_KEY -u ENTERTAINARR_TORRENT_URL -u ENTERTAINARR_TORRENT_USERNAME -u ENTERTAINARR_TORRENT_PASSWORD -u ENTERTAINARR_LIBRARY_TV -u ENTERTAINARR_LIBRARY_MOVIES -u ENTERTAINARR_LIBRARY_MUSIC \
  -u ENTERTAINARR_SCHEDULE_SEARCH_INTERVAL_SECS -u ENTERTAINARR_SCHEDULE_SEARCH_SPACING_SECS "$bin" 2>"$log" &
pid=$!
addr=
for _ in $(seq 50); do
  addr=$(sed -n 's/^listening on //p' "$log" 2>/dev/null || true)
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
  "mcr.microsoft.com/playwright:v$version-noble" node_modules/.bin/playwright test "$@" || status=$?
if [ "$status" -ne 0 ]; then cat "$log" >&2; fi
exit "$status"
