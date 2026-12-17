#!/usr/bin/env bash
# Reads commit subjects on stdin, one per line, and fails if any is not a conventional commit.
set -euo pipefail

re='^(feat|fix|docs|chore|refactor|test|ci|build|perf|style|revert)(\([^()]+\))?!?: [^[:space:]]'
failed=0

while IFS= read -r s || [ -n "$s" ]; do
  if ! [[ $s =~ $re ]]; then
    echo "not a conventional commit subject: $s" >&2
    failed=1
  fi
done

if [ "$failed" -ne 0 ]; then
  echo "See CONTRIBUTING.md. Expected: type(scope): description" >&2
  exit 1
fi
