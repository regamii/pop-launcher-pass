#!/bin/sh
# Mutation testing with cargo-mutants (config: .cargo/mutants.toml).
# Usage: scripts/mutants.sh [cargo-mutants options, e.g. --shard 1/4]
#
# Fails when a mutant is missed: the code was changed and every test still
# passed. A mutant that makes the tests hang until the timeout was detected
# (they did not pass), like other mutation tools count it; cargo-mutants
# reports timeouts separately, and its exit code puts them ahead of missed
# mutants, so the result is read from mutants.out/missed.txt instead.
set -eu

status=0
cargo mutants --no-shuffle "$@" || status=$?
case ${status} in
0 | 2 | 3) ;; # none missed / some missed / some timed out
*)
    echo "error: cargo mutants failed (exit ${status})" >&2
    exit "${status}"
    ;;
esac

if [ -s mutants.out/missed.txt ]; then
    echo "error: missed mutants (no test fails when the code changes like this):" >&2
    cat mutants.out/missed.txt >&2
    echo "add a test, or exclude an equivalent mutant in .cargo/mutants.toml with the reason" >&2
    exit 1
fi
echo "no missed mutants"
