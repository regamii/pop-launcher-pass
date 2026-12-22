# pop-launcher looks for user plugins in ~/.local/share/pop-launcher/plugins
# and ignores XDG_DATA_HOME (verified by the e2e suite), so neither do we.
PLUGIN_DIR ?= $(HOME)/.local/share/pop-launcher/plugins/pass
BIN := target/release/pop-launcher-pass

# Minimum line coverage for `make coverage` (and CI). Ratchet: raise it when
# coverage improves; lower it only with a reason in the commit message.
COVERAGE_FLOOR := 99

# The instruction-count ratchet needs gungraun-runner at exactly the version of
# the gungraun crate in Cargo.toml; it is installed into target/tools.
GUNGRAUN_VERSION := 0.20.1
GUNGRAUN_RUNNER := $(CURDIR)/target/tools/bin/gungraun-runner

# Release builds replace build-machine paths (the cargo registry under your
# home directory, this checkout) in the binary; otherwise every binary carries
# its builder's home directory in panic locations. Cargo's own `trim-paths`
# is still unstable.
CARGO_HOME ?= $(HOME)/.cargo
RELEASE_RUSTFLAGS := --remap-path-prefix=$(CARGO_HOME)=/cargo --remap-path-prefix=$(CURDIR)=.
build dist perf-ratchet perf-baseline: export RUSTFLAGS = $(RELEASE_RUSTFLAGS)

# The oldest glibc the release binaries run on, as the README says; make
# dist-check fails a build that needs a newer one.
GLIBC_FLOOR := 2.34

# `make mutants SHARD=k/n` runs one of n slices of the mutants (as CI does).
SHARD ?=

# Every command CI runs is a target here (CI steps only `run: make <target>`),
# so `make <target>` reproduces a CI job locally. --locked everywhere: builds
# use exactly Cargo.lock, as in CI.
#
# A `## description` after a target is what `make help` shows for it.

.PHONY: all help build test lint deny mutants bench coverage e2e perf-ratchet perf-baseline dist dist-check release-check checksums release-publish install uninstall clean smoke

all: build ## Build the release binary (the default)

help: ## List the targets with what they do
	@awk 'BEGIN { FS = ":.*## " } /^[a-z0-9][a-z0-9-]*:.*## / { printf "  %-16s %s\n", $$1, $$2 }' $(MAKEFILE_LIST)

build: ## Build the release binary
	cargo build --locked --release

test: ## Unit, property, integration and allocation-budget tests
	cargo test --locked

# The [lints] table in Cargo.toml makes clippy's findings the project's rules;
# --all-targets also type-checks the benchmarks, so they can't rot.
lint: ## rustfmt, clippy with the project's lints, and shellcheck
	cargo fmt --check
	cargo clippy --locked --all-targets -- -D warnings
	shellcheck --shell=sh --severity=style --enable=all scripts/*.sh

# Policy in deny.toml: RustSec advisories, licenses, duplicate crates, sources.
deny: ## Vulnerabilities, licenses, duplicates and crate sources (cargo-deny)
	cargo deny --locked check

# Changes the code one small way at a time and checks a test fails; config and
# documented exclusions in .cargo/mutants.toml. Slow: CI runs it weekly.
mutants: ## Mutation testing: every code change must fail a test (cargo-mutants)
	scripts/mutants.sh $(if $(SHARD),--shard $(SHARD))

e2e: ## End-to-end and system tests with the real tools (in nix develop .#e2e)
	cargo test --locked --test e2e --test system -- --ignored

coverage: ## Tests with line coverage; fails below COVERAGE_FLOOR
	scripts/coverage.sh $(COVERAGE_FLOOR)

# Deterministic: instructions, syscalls and binary size against the ceilings in
# perf/ratchet.toml. Needs the pinned toolchain of `nix develop .#e2e`.
perf-ratchet: $(GUNGRAUN_RUNNER) ## Check performance against perf/ratchet.toml (in nix develop .#e2e)
	GUNGRAUN_RUNNER=$(GUNGRAUN_RUNNER) scripts/perf-ratchet.sh

perf-baseline: $(GUNGRAUN_RUNNER) ## Lower the perf ceilings to this run's numbers (never raises them)
	GUNGRAUN_RUNNER=$(GUNGRAUN_RUNNER) scripts/perf-ratchet.sh --update

$(GUNGRAUN_RUNNER):
	cargo install --quiet --locked gungraun-runner --version $(GUNGRAUN_VERSION) --root target/tools

# Release archives (see scripts/dist.sh). Build them outside Nix, as CI does: a
# binary built in a Nix shell links the Nix glibc.
dist: build ## Release archive in target/dist (portable only when built outside Nix)
	scripts/check-portable.sh $(BIN)
	scripts/dist.sh

dist-check: ## Run the release archive as a user would: layout, glibc floor, a session
	scripts/dist-check.sh $(GLIBC_FLOOR)

release-check: ## Check the release tag (TAG=vX.Y.Z, or the CI tag) against Cargo.toml
	scripts/release-check.sh $(TAG)

checksums: ## SHA256SUMS for the release archives in target/dist
	cd target/dist && sha256sum -- *.tar.gz >SHA256SUMS

# Releases are immutable once published, so CI creates them as drafts with
# all files attached and publishes them last (.github/workflows/release.yml).
release-publish: ## Publish the drafted release for the tag (TAG=vX.Y.Z, or the CI tag)
	gh release edit "$(or $(TAG),$(GITHUB_REF_NAME))" --draft=false

bench: ## Timing and allocation numbers for the hot paths (benches/core.rs)
	cargo bench --locked --bench core

install: build ## Install the plugin into PLUGIN_DIR (default: ~/.local/share/pop-launcher/plugins/pass)
	install -Dm755 $(BIN) $(DESTDIR)$(PLUGIN_DIR)/pop-launcher-pass
	install -Dm644 plugin.ron $(DESTDIR)$(PLUGIN_DIR)/plugin.ron

uninstall: ## Remove the installed plugin
	rm -f $(DESTDIR)$(PLUGIN_DIR)/pop-launcher-pass $(DESTDIR)$(PLUGIN_DIR)/plugin.ron
	-rmdir $(DESTDIR)$(PLUGIN_DIR)

# target/ includes the coverage report, gungraun profiles and gungraun-runner.
clean: ## Remove target/, the benchmark fixtures in /dev/shm and the nix result link
	cargo clean
	rm -rf /dev/shm/pop-launcher-pass-ratchet
	rm -f result

smoke: build ## Pipe sample requests into the release binary (uses your real store)
	printf '%s\n' '{"Search":"pass "}' '{"Search":"pass git"}' '{"Context":0}' '"Exit"' | ./$(BIN)
