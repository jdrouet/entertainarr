#!/usr/bin/env bash
set -euo pipefail

report=${1:?usage: coverage-summary.sh REPORT_JSON MINIMUM}
minimum=${2:?usage: coverage-summary.sh REPORT_JSON MINIMUM}

# Assumes every source file lives under crates/<name>/ and fails otherwise.
# Percentages are floored so a total just under the minimum never prints as equal to it.
summary=$(jq -er --arg min "$minimum" '
  def pct: if .count == 0 then "-" else ((.covered * 10000 / .count | floor) / 100 | tostring + "%") end;
  .data[0] as $d
  | "## Rust line coverage", "",
    "| Crate | Lines | Coverage |", "|---|---:|---:|",
    ($d.files
      | map({crate: (.filename | capture("/crates/(?<c>[^/]+)/").c // error("not in a crate: \(.)")), lines: .summary.lines})
      | group_by(.crate)[]
      | "| \(.[0].crate) | \(map(.lines.count) | add) | \({covered: (map(.lines.covered) | add), count: (map(.lines.count) | add)} | pct) |"),
    "| **Total** | \($d.totals.lines.count) | **\($d.totals.lines | pct)** |", "",
    "Minimum: \($min)%"
' "$report")

echo "$summary"
if [[ -n ${GITHUB_STEP_SUMMARY:-} ]]; then
  echo "$summary" >>"$GITHUB_STEP_SUMMARY"
fi
