#!/bin/sh
# Deterministic performance ratchet.
# Usage: scripts/perf-ratchet.sh [--update]
#
# Measures
#   instructions.<bench>  CPU instructions per benchmark in benches/ratchet.rs
#                         (Valgrind/Callgrind via gungraun)
#   syscalls.<phase>.<group>  syscalls per search (scripts/syscall-probe.sh)
#   bytes.release_binary  size of the stripped release binary
# and compares them with the ceilings in perf/ratchet.toml:
#   - instructions and bytes may exceed their ceiling by at most 1% (noise
#     and dependency patch releases stay below that); syscalls may not
#     exceed theirs at all;
#   - a metric clearly below its ceiling (instructions and bytes 5%+,
#     syscalls by any amount) gets a warning to lower the ceiling, so gains
#     are locked in.
# With --update, the ceilings are lowered to this run where it is better
# (never raised: do that by hand, with a reason in the commit message).
#
# Instruction counts depend on the compiler: run inside `nix develop .#e2e`,
# whose toolchain is pinned by flake.lock, as CI does.
set -eu

ceilings=perf/ratchet.toml
update=false
case ${1:-} in
    --update) update=true ;;
    '') ;;
    *)
        echo "usage: $0 [--update]" >&2
        exit 2
        ;;
esac

: "${GUNGRAUN_RUNNER:?set GUNGRAUN_RUNNER to gungraun-runner 0.20.1 (make perf-ratchet does)}"
export GUNGRAUN_RUNNER

work=$(mktemp -d)
trap 'rm -rf "${work}"' EXIT

# Instructions, one JSON summary per benchmark on stdout.
cargo bench --quiet --locked --bench ratchet -- --output-format=json \
    >"${work}/bench.jsonl"
jq -r '"instructions.\(.function_name)\(if .id then "." + .id else "" end) = \(.profiles[0].data.total.metrics.Ir.values.new)"' \
    "${work}/bench.jsonl" >"${work}/measured"

# Syscalls, with the release binary.
cargo build --quiet --locked --release
size=$(wc -c <target/release/pop-launcher-pass)
printf 'bytes.release_binary = %s\n' "${size}" >>"${work}/measured"
sh scripts/syscall-probe.sh target/release/pop-launcher-pass >>"${work}/measured"

if [ "${update}" = true ]; then
    # Each ceiling becomes the lower of the old ceiling and this run, so an
    # update can only lock in gains, never absorb noise or a regression.
    # New metrics get this run's value; metrics no longer measured are
    # dropped. To raise a ceiling, edit the file by hand and give the reason
    # in the commit message.
    old=${work}/old
    if [ -f "${ceilings}" ]; then grep '^[a-z]' "${ceilings}" >"${old}" || :; else : >"${old}"; fi
    {
        echo "# Performance ceilings for \`make perf-ratchet\` (scripts/perf-ratchet.sh)."
        echo "# Ratchet: \`make perf-baseline\` only ever lowers them; raise one by hand,"
        echo "# with the reason in the commit message."
        awk '
            FNR == NR { old[$1] = $3; next }
            { value = ($1 in old && old[$1] < $3) ? old[$1] : $3; printf "%s = %d\n", $1, value }
        ' "${old}" "${work}/measured" | sort
    } >"${work}/new"
    mv "${work}/new" "${ceilings}"
    echo "Wrote ${ceilings}:"
    cat "${ceilings}"
    exit 0
fi

# Compare. Prints a report; exit status 1 on any regression.
awk '
    FNR == NR {
        if ($0 ~ /^[a-z]/) { ceiling[$1] = $3; known[$1] = 1 }
        next
    }
    {
        metric = $1; value = $3; seen[metric] = 1
        if (!(metric in known)) {
            printf "::error::%s = %d has no ceiling in perf/ratchet.toml (run make perf-baseline)\n", metric, value
            failed = 1; next
        }
        limit = ceiling[metric]
        if (metric ~ /^(instructions|bytes)\./) {
            unit = substr(metric, 1, index(metric, ".") - 1)
            if (value > limit * 1.01) {
                printf "::error::%s regressed: %d %s, ceiling %d (+%.2f%%)\n", metric, value, unit, limit, (value - limit) * 100 / limit
                failed = 1
            } else if (value < limit * 0.95) {
                printf "::warning::%s improved: %d %s, ceiling %d (%.2f%%); lower it with make perf-baseline\n", metric, value, unit, limit, (value - limit) * 100 / limit
            } else {
                printf "ok   %-40s %12d (ceiling %d)\n", metric, value, limit
            }
        } else {
            if (value > limit) {
                printf "::error::%s regressed: %d syscalls, ceiling %d\n", metric, value, limit
                failed = 1
            } else if (value < limit) {
                printf "::warning::%s improved: %d syscalls, ceiling %d; lower it with make perf-baseline\n", metric, value, limit
            } else {
                printf "ok   %-40s %12d (ceiling %d)\n", metric, value, limit
            }
        }
    }
    END {
        for (metric in known) if (!(metric in seen)) {
            printf "::error::%s has a ceiling but was not measured (stale entry?)\n", metric
            failed = 1
        }
        exit failed
    }
' "${ceilings}" "${work}/measured"
