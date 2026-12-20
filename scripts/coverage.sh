#!/bin/sh
# Line-coverage gate. Usage: scripts/coverage.sh <floor-percent>
#
# Runs the unit and integration tests under cargo-llvm-cov (child processes
# of the tests, like the plugin binary and its helpers, are measured too),
# writes an HTML report to target/llvm-cov/html, and fails if line coverage
# is below the floor.
#
# Ratchet: the floor only goes up. When coverage is 2+ points above it, this
# prints a warning (a GitHub annotation in CI) asking to raise COVERAGE_FLOOR
# in the Makefile, so gains are locked in instead of slowly eroding.
#
# POSIX sh: no pipefail, so command output is captured before it is piped,
# letting `set -e` see each command's own exit status.
set -eu

floor=${1:?usage: $0 <floor-percent>}

cargo llvm-cov clean --workspace
cargo llvm-cov --locked --no-report
cargo llvm-cov report --summary-only --show-missing-lines
cargo llvm-cov report --html >/dev/null
echo "HTML report: target/llvm-cov/html/index.html"

summary=$(cargo llvm-cov report --json --summary-only)
percent=$(printf '%s\n' "${summary}" | jq '.data[0].totals.lines.percent')
case ${percent} in
    '' | null | *[!0-9.]*)
        echo "::error::Could not read line coverage from cargo-llvm-cov (got '${percent}')."
        exit 1
        ;;
    *) ;; # a number: checked against the floor below
esac
echo "Line coverage: ${percent}% (floor: ${floor}%)"

if awk -v p="${percent}" -v f="${floor}" 'BEGIN { exit !(p < f) }'; then
    echo "::error::Line coverage ${percent}% is below the floor of ${floor}%."
    exit 1
fi
if awk -v p="${percent}" -v f="${floor}" 'BEGIN { exit !(p >= f + 2) }'; then
    echo "::warning::Line coverage ${percent}% is well above the floor of ${floor}%; raise COVERAGE_FLOOR in the Makefile."
fi
