#!/usr/bin/env bash
set -euo pipefail

image=${1:?usage: docker-publish.sh LOCAL_IMAGE REPO SHA}
repo=${2:?usage: docker-publish.sh LOCAL_IMAGE REPO SHA}
sha=${3:?usage: docker-publish.sh LOCAL_IMAGE REPO SHA}

fail() {
  echo "docker-publish: FAIL: $*" >&2
  exit 1
}

# A slower, older run must not move latest back; only main's head may.
heads=$(git ls-remote origin refs/heads/main) || fail "git ls-remote failed"
head=${heads%%[[:space:]]*}
[ -n "$head" ] || fail "git ls-remote returned no main head"

tags=("$sha")
if [ "$head" = "$sha" ]; then
  tags=(latest "$sha")
else
  echo "docker-publish: main is at $head, not moving latest"
fi

for t in "${tags[@]}"; do
  docker tag "$image" "$repo:$t" || fail "docker tag $t failed"
  docker push "$repo:$t" || fail "docker push $t failed"
done

# Drop the local copies so the pulls below come from the registry.
for t in "${tags[@]}"; do
  docker image rm "$repo:$t" >/dev/null || fail "docker image rm $t failed"
  docker pull --platform linux/arm64 "$repo:$t" || fail "docker pull $t failed"
done

platform=$(docker image inspect -f '{{.Os}}/{{.Architecture}}' "$repo:$sha") || fail "inspect platform failed"
[ "$platform" = linux/arm64 ] || fail "want linux/arm64, got $platform"

if [ "$head" = "$sha" ]; then
  sha_id=$(docker image inspect -f '{{.Id}}' "$repo:$sha") || fail "inspect $sha id failed"
  latest_id=$(docker image inspect -f '{{.Id}}' "$repo:latest") || fail "inspect latest id failed"
  [ "$sha_id" = "$latest_id" ] || fail "latest and $sha differ"
  echo "docker-publish: ok $repo:latest $repo:$sha"
else
  echo "docker-publish: ok $repo:$sha"
fi
