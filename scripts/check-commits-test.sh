#!/usr/bin/env bash
set -euo pipefail

check="$(dirname "$0")/check-commits.sh"

expect() {
  local want=$1 subject=$2 got=0
  printf '%s\n' "$subject" | "$check" >/dev/null 2>&1 || got=$?
  if [ "$got" -ne "$want" ]; then
    echo "wrong result for '$subject': expected exit $want, got $got" >&2
    exit 1
  fi
}

expect 0 'feat(core): add a thing'
expect 0 'fix: a bug'
expect 0 'refactor(web)!: drop old route'
expect 0 'revert: feat(core): add a thing'
expect 1 'feature(core): add a thing'
expect 1 'feat(core) add a thing'
expect 1 'feat(core):add a thing'
expect 1 'feat(core): '
expect 1 'feat(core):'
expect 1 'Merge pull request #1 from x/y'

err=$(printf 'feat: good\nbad subject\n' | "$check" 2>&1 >/dev/null) && {
  echo "mixed input: expected exit 1, got 0" >&2
  exit 1
}
case $err in
  *'not a conventional commit subject: bad subject'*) ;;
  *) echo "mixed input: stderr does not name the bad subject: $err" >&2; exit 1 ;;
esac

got=0
printf '' | "$check" >/dev/null 2>&1 || got=$?
if [ "$got" -ne 0 ]; then
  echo "empty input: expected exit 0, got $got" >&2
  exit 1
fi

echo "check-commits: ok"
