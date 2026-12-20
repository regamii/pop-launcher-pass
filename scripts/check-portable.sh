#!/bin/sh
# Refuse a release binary that embeds a path from the build machine.
# Usage: scripts/check-portable.sh <binary>
#
#   /nix/store  built inside a Nix shell: it uses the Nix glibc (ELF
#               interpreter and rpath) and won't run on other distributions;
#   $HOME       the builder's home directory (user name, cargo registry):
#               the path remapping in the Makefile's RELEASE_RUSTFLAGS is
#               missing.
#
# `make dist` runs this before packaging; CI builds releases outside Nix.
set -eu

bin=${1:?usage: $0 <binary>}

if grep -aqF /nix/store "${bin}"; then
    echo "error: ${bin} was built inside a Nix shell and links the Nix glibc;" >&2
    echo "  build release archives outside Nix, as CI does" >&2
    exit 1
fi
if [ "${HOME:-/}" != / ] && grep -aqF "${HOME}" "${bin}"; then
    echo "error: ${bin} contains the build machine's home directory ${HOME};" >&2
    echo "  build it with make dist, which remaps those paths" >&2
    exit 1
fi
echo "${bin}: no build-machine paths"
