# pop-launcher looks for user plugins in ~/.local/share/pop-launcher/plugins
# and ignores XDG_DATA_HOME (verified by the e2e suite), so neither do we.
PLUGIN_DIR ?= $(HOME)/.local/share/pop-launcher/plugins/pass
BIN := target/release/pop-launcher-pass

# Minimum line coverage for `make coverage` (and CI). Ratchet: raise it when
# coverage improves; lower it only with a reason in the commit message.
COVERAGE_FLOOR := 99

.PHONY: all build test lint bench coverage e2e install uninstall smoke

all: build

build:
	cargo build --release

test:
	cargo test

lint:
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings

# End-to-end tests with the real tools; run inside `nix develop .#e2e`.
e2e:
	cargo test --locked --test e2e -- --ignored

# Unit + integration tests with line coverage; fails below COVERAGE_FLOOR.
coverage:
	scripts/coverage.sh $(COVERAGE_FLOOR)

# Timing and allocation numbers for the hot paths (see benches/core.rs).
bench:
	cargo bench --bench core

install: build
	install -Dm755 $(BIN) $(DESTDIR)$(PLUGIN_DIR)/pop-launcher-pass
	install -Dm644 plugin.ron $(DESTDIR)$(PLUGIN_DIR)/plugin.ron

uninstall:
	rm -f $(DESTDIR)$(PLUGIN_DIR)/pop-launcher-pass $(DESTDIR)$(PLUGIN_DIR)/plugin.ron
	-rmdir $(DESTDIR)$(PLUGIN_DIR)

# Pipe sample requests into the release binary (uses your real store; prints entry names only)
smoke: build
	printf '%s\n' '{"Search":"pass "}' '{"Search":"pass git"}' '{"Context":0}' '"Exit"' | ./$(BIN)
