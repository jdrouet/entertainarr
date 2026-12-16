#!/usr/bin/env bash
set -euo pipefail

archive=${1:?usage: docker-publish.sh OCI_ARCHIVE REPO SHA}
repo=${2:?usage: docker-publish.sh OCI_ARCHIVE REPO SHA}
sha=${3:?usage: docker-publish.sh OCI_ARCHIVE REPO SHA}
platforms="linux/amd64 linux/arm64"

fail() {
  echo "docker-publish: FAIL: $*" >&2
  exit 1
}

# Plain HTTP only for a throwaway local registry, never for a real one.
inspect_tls=() copy_tls=()
case $repo in
  localhost:*)
    inspect_tls=(--tls-verify=false)
    copy_tls=(--dest-tls-verify=false)
    ;;
esac

platforms_of() {
  jq -r '[(.manifests // [])[] | "\(.platform.os)/\(.platform.architecture)"] | sort | join(" ")' "$1"
}

# Raw manifests go through files so their bytes are hashed unchanged.
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
skopeo inspect --raw "oci-archive:$archive" >"$dir/src" || fail "cannot read $archive"
have=$(platforms_of "$dir/src") || fail "$archive is not an image index"
[ "$have" = "$platforms" ] || fail "want platforms '$platforms' in $archive, got '$have'"
want=$(sha256sum <"$dir/src")

push() {
  skopeo copy --all --preserve-digests "${copy_tls[@]}" "oci-archive:$archive" "docker://$repo:$1" || fail "push $1 failed"
  skopeo inspect --raw "${inspect_tls[@]}" "docker://$repo:$1" >"$dir/remote" || fail "inspect $1 failed"
  [ "$(sha256sum <"$dir/remote")" = "$want" ] || fail "$1 differs from $archive"
  [ "$(platforms_of "$dir/remote")" = "$platforms" ] || fail "$1 platforms differ from $archive"
}

push "$sha"

# A slower, older run must not move latest back; only main's head may.
heads=$(git ls-remote origin refs/heads/main) || fail "git ls-remote failed"
head=${heads%%[[:space:]]*}
[ -n "$head" ] || fail "git ls-remote returned no main head"

if [ "$head" = "$sha" ]; then
  push latest
  echo "docker-publish: ok $repo:latest $repo:$sha"
else
  echo "docker-publish: main is at $head, not moving latest"
  echo "docker-publish: ok $repo:$sha"
fi
