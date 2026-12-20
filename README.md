# pop-launcher-pass

A [pop-launcher](https://github.com/pop-os/launcher) plugin for
[`pass`](https://www.passwordstore.org/), the standard Unix password manager.
It works in COSMIC's `cosmic-launcher` and in Pop!_OS's launcher.

Type `pass <query>` (or `p:<query>`) and pick an entry to copy its password
to your clipboard. `pass` clears it after 45 seconds, as with `pass -c`.

## Features

- **Search**: `pass <query>` lists matching entries. Every word must appear
  in the entry path (case-insensitive). If nothing matches, it falls back to
  fuzzy matching, so `wgh` finds `work/github.com`.
- **Short trigger**: `p:<query>` (or `p: <query>`) does the same, like the
  terminal plugin's `t:`. The launcher's help list shows `pass `.
- **Complete** (Tab): fills in the entry's full name, keeping the trigger you
  typed.
- **Copy password** (Enter): runs `pass show --clip <entry>`.
- **Context menu**:
  - **Copy OTP code**: `pass otp code --clip <entry>` (needs [pass-otp](https://github.com/tadfisher/pass-otp)).
  - **Copy username**: takes the first `login:`, `user:` or `username:` line
    of the decrypted entry, or line 2 if it has no `key: value` form.
- Respects `$PASSWORD_STORE_DIR` (default `~/.password-store`).
- Configurable: you can switch to another pass-compatible program and turn on
  success notifications. See [Configuration](#configuration).

## Requirements

- `pass`
- A clipboard tool: `wl-copy` from wl-clipboard on Wayland, or `xclip` on X11
- A graphical pinentry (pinentry-gnome3, pinentry-qt, ...). The launcher has
  no terminal, so curses and tty pinentries can't prompt for your passphrase.
- Optional: `pass-otp` for OTP codes. Notifications need a notification daemon,
  which every desktop (COSMIC included) runs.
- Rust 1.89+ to build

## Install

### From a release

Each [release](../../releases) has an archive for x86_64 and aarch64 Linux
(glibc 2.34 or newer) and a `SHA256SUMS` file. Check the download and extract
it into pop-launcher's plugin directory:

```sh
sha256sum --check --ignore-missing SHA256SUMS
mkdir -p ~/.local/share/pop-launcher/plugins
tar -xzf pop-launcher-pass-*-x86_64-linux.tar.gz -C ~/.local/share/pop-launcher/plugins
```

The archives are built by GitHub Actions from the tagged commit, with a build
provenance attestation you can verify:

```sh
gh attestation verify pop-launcher-pass-*-x86_64-linux.tar.gz --repo regamii/pop-launcher-pass
```

To update, extract a newer archive the same way. To uninstall, remove the
plugin's directory:

```sh
rm -r ~/.local/share/pop-launcher/plugins/pass
```

Restart the launcher (or log out and back in) after installing, updating or
uninstalling.

### From source

```sh
make install
```

This installs to `~/.local/share/pop-launcher/plugins/pass/`, where
pop-launcher looks for user plugins (it doesn't use `XDG_DATA_HOME`).
To install elsewhere, override the target directory:

```sh
sudo make install PLUGIN_DIR=/usr/lib/pop-launcher/plugins/pass
```

To load the plugin, restart the launcher or log out and back in. `make
uninstall` removes it again (with the same `PLUGIN_DIR`, if you set one).

### Nix

The flake provides a package (with the plugin under
`share/pop-launcher/plugins/pass`) and a dev shell:

```sh
nix build
nix develop -c make test
```

## Configuration

The plugin reads `~/.config/pop-launcher-pass/config.toml` (or
`$XDG_CONFIG_HOME/pop-launcher-pass/config.toml`). Every key is optional, and
without the file you get the defaults below. The plugin checks the file on
each search and rereads it when it changed, so you don't need to restart the
launcher after editing it.

```toml
# Command to run: a name on your PATH, or an absolute path (or one starting
# with "~/"). Relative paths are rejected, since the launcher's working
# directory is unpredictable.
program = "pass"

# Show a notification when a copy succeeds.
# Errors always show a notification.
notify = false

# Write failures to ~/.local/state/pop-launcher/pass.log. Turn this on
# while you track down a problem.
log = false

# File extension of entries in the store.
extension = ".gpg"

# Directory to search for entries (absolute, or starting with "~/").
# Default: $PASSWORD_STORE_DIR, otherwise ~/.password-store
# store_dir = "~/.password-store"
```

`program` must accept the same commands as `pass`: `show --clip`, `show`
and, for OTP codes, pass-otp's `otp code --clip`.

`store_dir` only tells the plugin where to find entry names. The program still
finds its store the usual way, so make sure both point at the same directory.

For example, to use [passage](https://github.com/FiloSottile/passage):

```toml
program = "passage"
extension = ".age"
store_dir = "~/.passage/store"
```

If the file has a typo, an unknown key or an invalid value, the first search
result shows the error and the plugin falls back to the defaults.

## Security

- The plugin never writes to your store. It reads entry names (file names)
  and runs `show` and `otp`; adding, editing and removing entries stay with
  `pass`.
- The plugin never sees your passwords. Copying runs `<program> show --clip`
  (or `otp code --clip`) and `pass` puts the secret on the clipboard itself. Entry names always follow `--`, so a name starting with
  `-` can't be read as an option.
- **Copy username** is the exception: it has to decrypt the entry to find the
  username line. That text, password included, stays in one buffer that is
  wiped (`zeroize`) right after parsing, and only the username reaches the
  clipboard.
- Entry names aren't secret in `pass` (they're file names), but be aware of
  where they show up: in the command line of the helper process (visible in
  `ps`, as with `pass` itself), in the log when `log = true`, and in success
  notifications when `notify = true`, which some desktops show on the lock
  screen.

To report a vulnerability, see [SECURITY.md](SECURITY.md).

## Development

```sh
make test       # unit, property, integration and allocation-budget tests
make coverage   # the same, with line coverage; fails below COVERAGE_FLOOR
make lint       # rustfmt + clippy with the project's lints, shellcheck
make deny       # vulnerabilities, licenses, duplicate crates, sources (deny.toml)
make mutants    # mutation testing: each code change must fail a test (slow)
make bench      # timing and allocation numbers for the hot paths
make smoke      # pipe sample requests into the release binary
make clean      # remove build output, benchmark fixtures and the nix result link
make help       # every target with a one-line description
nix develop .#e2e -c make e2e            # end-to-end tests with the real tools
nix develop .#e2e -c make perf-ratchet   # performance ceilings (see below)
```

CI runs exactly these targets (each step is `run: make <target>`), so any
failing job can be reproduced locally with the same command. The tests also
run on arm64 (aarch64), once the repository is public: GitHub's arm64 runners
are free for public repositories only. Mutation testing runs weekly
(`.github/workflows/mutants.yml`, in four parallel shards); mutants that can't
change behaviour are excluded in `.cargo/mutants.toml`, each with its reason.

### Pull requests

Changes reach `main` through pull requests, merged by rebasing: the history
stays linear, one commit per change, with no merge commits. Commit messages
and PR titles follow [Conventional Commits](https://www.conventionalcommits.org/)
(`feat: …`, `fix: …`); a check enforces it for PR titles, which become the
lines of the release notes.

### Releasing

1. Set the version in `Cargo.toml` (in a pull request, like any change).
2. Tag the merged commit and push the tag: `git tag -s vX.Y.Z && git push origin vX.Y.Z`.

The tag starts `.github/workflows/release.yml`. `make release-check` stops the
release unless the tag matches `Cargo.toml`. GitHub writes the release notes
from the pull requests merged since the previous release, sorted by
`.github/release.yml`; there is no changelog to edit by hand. `make dist` builds each
archive on Ubuntu 22.04 and refuses a binary that contains a path from the
build machine: release builds remap the cargo registry and the checkout
(`RELEASE_RUSTFLAGS` in the Makefile), and a binary built in a Nix shell would
need the Nix glibc. Running the workflow by hand is a dry run that builds the
archives without publishing.

The plugin talks to pop-launcher over stdin/stdout with newline-delimited
JSON, so in plugin mode **stdout carries only that stream**. Diagnostics go
through the `log!` macro, and `print!`/`println!` are rejected by lint.

### Testing

There are four layers, each with a different job:

| Layer | Where | What's real | Runs |
|---|---|---|---|
| Unit | `#[cfg(test)]` in `src/` | one module's logic, including property tests (proptest) | `make test` |
| Integration | `tests/integration/` | the binary and its helper processes, driven like pop-launcher drives them; `pass`, the clipboard and D-Bus are faked | `make test` |
| End-to-end | `tests/e2e/` | real `pass` and `gpg` (with a throwaway key), pass-otp, a private D-Bus session with a recording notification server, and the real pop-launcher service loading our `plugin.ron` | `make e2e` |
| System | `tests/system/` | only what no other layer covers: real Wayland (headless sway) and X11 (Xvfb) clipboards, passphrase-protected keys with a scripted pinentry, passage, launcher context menus and completion, both triggers routed and unrelated queries not, `make install`, the Nix package and the release archive loaded by pop-launcher, large stores | `make e2e` |

The e2e and system tests need those tools, so a plain `cargo test` lists
them as ignored. `nix develop .#e2e` provides everything, the same way CI
does, and `make e2e` runs both suites from one build. The e2e suite records
clipboard writes with shims; the system suite uses real clipboards.

The system suite must not overlap with the other layers: every test there
starts with a `/// Gap:` line naming what nothing else covers. The gaps it
closes:

- **Real clipboards:** Wayland (password, restore of the previous content,
  username) and X11 (password and username via xclip).
- **Passphrase-protected keys:** pinentry prompted once, gpg-agent caching
  across copies, wrong and cancelled passphrases giving an error
  notification.
- **passage:** entries listed and copied through the launcher, with `.age`
  files.
- **Launcher relaying:** context menu (username, OTP), completion, the `p:`
  trigger, and unrelated queries not reaching the plugin.
- **Packaging:** `make install`, the Nix package and the release archive,
  each loaded by the real pop-launcher.
- **Store realism:** a 3,000-entry store staying responsive through the
  launcher.

Before adding a test anywhere, check it isn't already covered by one of these
or by an earlier layer.

Fixtures shared by both process-level suites live in `tests/common/`. Every
process they start gets its own store, config, state, home and `PATH`, so no
test touches your real files, clipboard or desktop.

**Coverage.** `make coverage` measures line coverage over the unit and
integration tests, including the code run inside the spawned plugin and
helper processes. It fails below `COVERAGE_FLOOR` in the `Makefile`. The
floor works as a ratchet:

- raise it when coverage improves (CI warns when coverage is 2+ points above
  it);
- lower it only with a reason in the commit message.

The few lines left uncovered are defensive branches that can't trigger, plus
the notification success path, which the e2e tests cover.

### Performance

pop-launcher sends a search on every keystroke, so that path is kept cheap:

- the store index is cached and only rebuilt when a directory in the store
  changed (checked with one `stat` per directory);
- matching reuses its buffers, results are indices into the index, and
  responses borrow from it;
- each search reaches pop-launcher in a single write.

Once warm, a search makes **no heap allocations**, whatever the store size.
`tests/alloc_budget.rs` enforces this in CI, because allocation counts are
deterministic and timing on shared CI machines is not. If a change has a good
reason to allocate on that path, raise the budget there deliberately and
explain why. `make bench` (divan) reports time and allocations per benchmark
for comparing before and after a change.

How the hot paths stay fast:

- **Index:** all lowercase names live in one contiguous `\0`-separated
  buffer, sorted, with a 12-byte record per entry. Original spellings are
  stored only for names that differ from their lowercase form.
- **Store walk:** `getdents64` into a stack buffer, file types from the
  directory entry instead of a `stat` per file, and directories opened
  relative to their parent. A rebuild allocates a few dozen times in total,
  not per entry.
- **Matching:** one SIMD scan (`memchr::memmem`) of the whole name buffer for
  the longest term, with a searcher built once per query for each other
  term.
- **Ranking:** each hit packs into one `u64` key (score, name length,
  index), so picking the best 50 is integer sorting, not string comparison.

#### Performance ratchet

`make perf-ratchet` measures numbers that don't depend on machine load, and
CI fails when one exceeds its ceiling in `perf/ratchet.toml`:

| Metric | Measured with | Tolerance |
|---|---|---|
| Instructions per benchmark (`benches/ratchet.rs`) | Valgrind's Callgrind via [gungraun](https://github.com/gungraun/gungraun) | 1% |
| Syscalls for a cold and a warm search (`scripts/syscall-probe.sh`) | `strace` | none |
| Release binary size | `wc -c` | 1% |

Instruction counts depend on the compiler, so the ratchet runs with the
toolchain pinned by `flake.lock`: `nix develop .#e2e -c make perf-ratchet`.
They also differ between CPU architectures, so the ratchet runs on x86_64
only.
When a metric drops, the script says so; `make perf-baseline` then lowers the
ceilings, and never raises them. To raise one, edit the file and explain why
in the commit message.

The ratchet's starting point against today, on a 10,000-entry store unless
noted:

| Metric | Before | Now |
|---|---|---|
| Keystroke, instructions | 5,884,436 | 720,522 (−88%) |
| One-term filter, instructions | 5,760,008 | 593,436 (−90%) |
| Two-term filter, instructions | 21,663,989 | 9,967,736 (−54%) |
| Fuzzy filter, instructions | 8,730,487 | 3,752,272 (−57%) |
| Keystroke on 150 entries, instructions | 250,377 | 154,881 (−38%) |
| `stat` calls for a first search (1,000 entries) | 1,034 | 13 |
| `readlink` calls for a first search | 54 | 0 |
| Allocations to build the index | ~3 per entry | 59 in total |

## Troubleshooting

- **Nothing happens on Enter**: gpg likely had no way to show a passphrase
  prompt. Configure a graphical `pinentry-program` in
  `~/.gnupg/gpg-agent.conf`.
- **Logs**: set `log = true` in the config, reproduce the problem, then read
  `~/.local/state/pop-launcher/pass.log` (or
  `$XDG_STATE_HOME/pop-launcher/pass.log`), for example with
  `tail -f ~/.local/state/pop-launcher/pass.log`. The plugin logs failures
  only. That can include entry names but never passwords or decrypted
  contents. Only you can read the file, and it starts over once it passes
  1 MiB. Without `log = true`, the same lines go to stderr only, which you see
  when you run the plugin by hand.

  If the plugin can't write the file, the first search result says
  **Log file unavailable** and gives the reason. Directories it creates for
  the log are owner-only (`0700`). If your config has an error but its
  `log = true` line is valid, logging stays on, so the error itself is logged.

## License

Licensed under the [Apache License, Version 2.0](LICENSE).

Unless you explicitly state otherwise, any contribution you intentionally
submit for inclusion in this project is licensed under the same terms,
without any additional terms or conditions.
