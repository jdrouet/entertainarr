#!/usr/bin/env bash
set -euo pipefail

image=${1:?usage: docker-smoke.sh IMAGE PLATFORM}
want=${2:?usage: docker-smoke.sh IMAGE PLATFORM}
name=entertainarr-smoke-$$
dir=$(mktemp -d)
started=
cleanup() {
  docker rm -f "$name" "$name-hash" "$name-fs" >/dev/null 2>&1 || true
  rm -rf "$dir"
}
trap cleanup EXIT

fail() {
  echo "docker-smoke: FAIL: $*" >&2
  if [ -n "$started" ]; then docker logs "$name" >&2 || true; fi
  exit 1
}

docker create --name "$name-fs" "$image" >/dev/null || fail "docker create failed"
docker export "$name-fs" >"$dir/fs.tar" || fail "docker export failed"
tar -tf "$dir/fs.tar" >"$dir/files" || fail "tar listing failed"
tools=$(grep -E '(^|/)(cargo|rustc|rustup|gcc|cc1|cc|ld|node|npm|aarch64-linux-gnu-gcc|x86_64-linux-gnu-gcc)$' "$dir/files" || true)
[ -z "$tools" ] || fail "toolchain in image: $tools"
grep -qx 'app/entertainarr' "$dir/files" || fail "missing app/entertainarr"
grep -qx 'app/web/dist/index.html' "$dir/files" || fail "missing app/web/dist/index.html"

user=$(docker image inspect -f '{{.Config.User}}' "$image") || fail "inspect user failed"
case $user in
  "" | root | 0*) fail "image runs as root" ;;
esac

platform=$(docker image inspect -f '{{.Os}}/{{.Architecture}}' "$image") || fail "inspect platform failed"
[ "$platform" = "$want" ] || fail "want $want, got $platform"

hash=$(printf '%s' 'correct horse' | timeout 120 docker run --rm -i --name "$name-hash" "$image" hash-password) || fail "hash-password failed or timed out"
case $hash in
  '$argon2'*) ;;
  *) fail "hash-password printed no argon2 hash" ;;
esac

mkdir "$dir/config" "$dir/data" "$dir/data/library" "$dir/data/movies" "$dir/data/music"
cat >"$dir/config/entertainarr.toml" <<EOF
listen = "0.0.0.0:8080"
database = "/data/entertainarr.sqlite"
tmdb = { access_token = "smoke-dummy-token" }
prowlarr = { url = "http://127.0.0.1:9", api_key = "smoke-dummy-key" }
torrent = { url = "http://127.0.0.1:9" }
library = { tv = "/data/library", movies = "/data/movies", music = "/data/music" }

[admin]
username = "admin"
password_hash = "$hash"
EOF

docker run -d --name "$name" --user "$(id -u):$(id -g)" \
  -v "$dir/config:/config:ro" -v "$dir/data:/data" \
  -p 127.0.0.1::8080 "$image" >/dev/null || fail "docker run failed"
started=1

ready=
for _ in $(seq 120); do
  logs=$(docker logs "$name" 2>&1) || fail "docker logs failed"
  case $logs in
    *"listening on 0.0.0.0:8080"*)
      ready=1
      break
      ;;
  esac
  running=$(docker inspect -f '{{.State.Running}}' "$name") || fail "docker inspect failed"
  [ "$running" = true ] || fail "container exited before listening"
  sleep 0.5
done
[ -n "$ready" ] || fail "container did not report listening"

docker port "$name" 8080/tcp >"$dir/port" || fail "docker port failed"
addr=$(sed -n 1p "$dir/port")
base=http://$addr

s=$(curl -s --max-time 10 -o "$dir/b" -w '%{http_code}' "$base/sign-in") || fail "/sign-in request"
[ "$s" = 200 ] || fail "/sign-in: want 200, got $s"
grep -q 'id="app"' "$dir/b" || fail "/sign-in body lacks id=\"app\""

js=$(grep -o '/assets/[^"]*\.js' "$dir/b" | sed -n 1p || true)
[ -n "$js" ] || fail "no script asset in /sign-in body"
s=$(curl -s --max-time 10 -o "$dir/b" -w '%{http_code} %{content_type}' "$base$js") || fail "$js request"
case $s in
  "200 text/javascript"* | "200 application/javascript"*) ;;
  *) fail "$js: want 200 javascript, got $s" ;;
esac

[ -s "$dir/data/entertainarr.sqlite" ] || fail "database not created on the data volume"
echo "docker-smoke: ok"
