#!/bin/sh
# Syscalls per search, for the performance ratchet (scripts/perf-ratchet.sh).
# Usage: scripts/syscall-probe.sh <plugin-binary>
#
# Runs the plugin under `strace -f -c` against a fixed store of 1,000 entries
# in 10 directories, once with one search and once with two. Prints
#   syscalls.cold.<group> = N   for the first search
#   syscalls.warm.<group> = N   for the second search
# Each is a difference between runs (one search minus none, two minus one),
# so process startup is left out: the dynamic loader's syscalls differ
# between distributions (measured: NixOS vs Ubuntu CI runners). What's left
# only depends on the binary and the store, not on the machine. The
# store lives on tmpfs (/dev/shm), whose directory order is the same on every
# machine.
set -eu

binary=${1:?usage: $0 <plugin-binary>}
store=/dev/shm/pop-launcher-pass-ratchet/probe

if [ ! -e "${store}/.complete" ]; then
    rm -rf "${store}"
    mkdir -p "$(dirname "${store}")"
    awk -v store="${store}" 'BEGIN {
        for (i = 0; i < 1000; i++)
            printf "%s/group%02d/site%04d.example.com.gpg\n", store, int(i / 100), i
    }' >"${store}.list.tmp"
    while IFS= read -r file; do
        mkdir -p "$(dirname "${file}")"
        : >"${file}"
    done <"${store}.list.tmp"
    rm -f "${store}.list.tmp"
    : >"${store}/.complete"
fi

work=$(mktemp -d)
trap 'rm -rf "${work}"' EXIT

# One search, or two; then Exit. A fixed, minimal environment keeps startup
# identical between runs and machines.
run() {
    searches=$1
    output=$2
    {
        i=0
        while [ "${i}" -lt "${searches}" ]; do
            printf '%s\n' '{"Search":"pass site01"}'
            i=$((i + 1))
        done
        printf '%s\n' '"Exit"'
    } | env -i PATH="${PATH}" HOME="${work}" XDG_CONFIG_HOME="${work}" \
        XDG_STATE_HOME="${work}" PASSWORD_STORE_DIR="${store}" \
        strace -f -c -U name,calls -o "${output}" "${binary}" >/dev/null
}

run 0 "${work}/zero"
run 1 "${work}/one"
run 2 "${work}/two"

# Sum the calls of each group of syscalls in an `strace -c` table. Only
# syscalls our code makes on purpose are counted; the total would also include
# memory management (mmap, brk), which depends on the allocator and
# environment rather than on our logic.
groups() {
    awk '
        $1 == "getdents64" { g["dirread"] += $2 }
        $1 ~ /^(statx|newfstatat|stat|lstat|fstat|fstatat64)$/ { g["stat"] += $2 }
        $1 ~ /^(openat|open)$/ { g["open"] += $2 }
        $1 ~ /^(readlink|readlinkat)$/ { g["readlink"] += $2 }
        END {
            split("dirread stat open readlink", order, " ")
            for (i = 1; i <= 4; i++) printf "%s %d\n", order[i], g[order[i]] + 0
        }
    ' "$1"
}

groups "${work}/zero" >"${work}/zero.groups"
groups "${work}/one" >"${work}/one.groups"
groups "${work}/two" >"${work}/two.groups"

# Print `syscalls.<phase>.<group> = after - before` for two group files.
difference() {
    awk -v phase="$1" '
        NR == FNR { before[$1] = $2; next }
        { printf "syscalls.%s.%s = %d\n", phase, $1, $2 - before[$1] }
    ' "$2" "$3"
}

difference cold "${work}/zero.groups" "${work}/one.groups"
difference warm "${work}/one.groups" "${work}/two.groups"
