#!/bin/sh
# Check a release archive before it's published, the way a user would get it:
# extracted from the archive, run without the build environment.
# Usage: scripts/dist-check.sh <glibc-floor> [archive]
#   (default archive: target/dist/*-<this machine's arch>-linux.tar.gz)
#
#   - the archive holds pass/{pop-launcher-pass,plugin.ron,LICENSE,README.md};
#   - the binary needs no newer glibc than <glibc-floor>, the version the
#     README promises (GLIBC_FLOOR in the Makefile);
#   - `--version` names the version in Cargo.toml;
#   - a session against a small store answers a search and a completion.
set -eu

floor=${1:?usage: $0 <glibc-floor> [archive]}
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
archive=${2:-target/dist/pop-launcher-pass-${version}-$(uname -m)-linux.tar.gz}

fail() {
    echo "error: ${archive}: $*" >&2
    exit 1
}

[ -f "${archive}" ] || fail "missing; run make dist first"
work=$(mktemp -d)
trap 'rm -rf "${work}"' EXIT
tar -xzf "${archive}" -C "${work}"

for file in pop-launcher-pass plugin.ron LICENSE README.md; do
    [ -f "${work}/pass/${file}" ] || fail "pass/${file} is missing"
done
bin=${work}/pass/pop-launcher-pass
[ -x "${bin}" ] || fail "pass/pop-launcher-pass is not executable"

# The newest glibc symbol version the binary uses.
needed=$(objdump -T "${bin}" | sed -n 's/.*GLIBC_\([0-9][0-9.]*\).*/\1/p' | sort -uV | tail -n 1)
newest=$(printf '%s\n%s\n' "${needed}" "${floor}" | sort -V | tail -n 1)
[ "${newest}" = "${floor}" ] ||
    fail "needs glibc ${needed}, newer than the documented ${floor} (README, GLIBC_FLOOR)"

got=$("${bin}" --version)
[ "${got}" = "pop-launcher-pass ${version}" ] || fail "--version printed: ${got}"

# A plugin session with nothing from the build environment: a store of two
# entries, no config file, an empty environment.
mkdir -p "${work}/store/web"
: >"${work}/store/web/github.com.gpg"
: >"${work}/store/bank.gpg"
got=$(printf '%s\n' '{"Search":"p:git"}' '{"Complete":0}' '"Exit"' |
    env -i HOME="${work}" PASSWORD_STORE_DIR="${work}/store" "${bin}")
expected='{"Append":{"id":0,"name":"web/github.com","description":"Copy password to clipboard","icon":{"Name":"dialog-password-symbolic"}}}
"Finished"
{"Fill":"p:web/github.com"}'
[ "${got}" = "${expected}" ] || fail "unexpected session output:
${got}"

echo "${archive}: layout, glibc ${needed} (floor ${floor}), version and a session ok"
