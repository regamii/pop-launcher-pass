#!/bin/sh
# Package the release binary as
#   target/dist/pop-launcher-pass-<version>-<arch>-linux.tar.gz
# holding pass/{pop-launcher-pass,plugin.ron,LICENSE,README.md}, so that
#   tar -xzf <archive> -C ~/.local/share/pop-launcher/plugins
# installs it. `make dist` builds the binary and runs check-portable.sh first.
# BIN and DIST_DIR override the binary and the output directory (the system
# tests package the binary under test).
#
# The archive is reproducible: entries sorted, owner and timestamps fixed to
# the last commit, gzip without a timestamp. Needs GNU tar.
set -eu

bin=${BIN:-target/release/pop-launcher-pass}
out=${DIST_DIR:-target/dist}

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)
arch=$(uname -m)
name=pop-launcher-pass-${version}-${arch}-linux

[ -f "${bin}" ] || {
    echo "error: ${bin} is missing; run make dist" >&2
    exit 1
}

stage=${out}/stage
rm -rf "${stage}"
mkdir -p "${stage}/pass"
install -m 755 "${bin}" "${stage}/pass/pop-launcher-pass"
install -m 644 plugin.ron LICENSE README.md "${stage}/pass/"

epoch=$(git log -1 --format=%ct 2>/dev/null || echo 0)
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@${epoch}" \
    -C "${stage}" -cf - pass | gzip -9n >"${out}/${name}.tar.gz"
rm -rf "${stage}"
echo "${out}/${name}.tar.gz"
