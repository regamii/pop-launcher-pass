# pop-launcher-pass

A [pop-launcher](https://github.com/pop-os/launcher) plugin for
[`pass`](https://www.passwordstore.org/), the standard Unix password manager.
It works in COSMIC's `cosmic-launcher` and in Pop!_OS's launcher.

Type `pass <query>` and pick an entry to copy its password to your
clipboard. `pass` clears it after 45 seconds, as with `pass -c`.

## Features

- **Search**: `pass <query>` lists matching entries. Every word must appear
  in the entry path (case-insensitive). If nothing matches, it falls back to
  fuzzy matching, so `wgh` finds `work/github.com`.
- **Copy password** (Enter): runs `pass show --clip <entry>`.
- **Context menu**:
  - **Copy OTP code**: `pass otp code --clip <entry>` (needs [pass-otp](https://github.com/tadfisher/pass-otp)).
  - **Copy username**: takes the first `login:`, `user:` or `username:` line
    of the decrypted entry, or line 2 if it has no `key: value` form.
- **Generate**: `pass gen <path>` (or `pass generate <path>`) creates a
  24-character password with `pass generate --clip`. It refuses existing
  entries: they are checked while you type and again right before generating,
  because `pass generate` itself overwrites without asking when it has no
  terminal.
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

```sh
make install
```

This installs to `~/.local/share/pop-launcher/plugins/pass/`, where
pop-launcher looks for user plugins (it doesn't use `XDG_DATA_HOME`).
To install elsewhere, override the target directory:

```sh
sudo make install PLUGIN_DIR=/usr/lib/pop-launcher/plugins/pass
```

To load the plugin, restart the launcher or log out and back in.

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

# Show a notification when a copy or generate succeeds.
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

`program` must accept the same commands as `pass`: `show --clip`, `generate
--clip` and, for OTP codes, pass-otp's `otp code --clip`.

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

- The plugin never sees your passwords. Copying runs `<program> show --clip`
  (or `otp code --clip`, `generate --clip`) and `pass` puts the secret on the
  clipboard itself. Entry names always follow `--`, so a name starting with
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

## Development

```sh
make test       # unit, property, integration and allocation-budget tests
make coverage   # the same, with line coverage; fails below COVERAGE_FLOOR
make lint       # rustfmt + clippy with the project's lints (see Cargo.toml)
make bench      # timing and allocation numbers for the hot paths
make smoke      # pipe sample requests into the release binary
nix develop .#e2e -c make e2e   # end-to-end tests with the real tools
```

The plugin talks to pop-launcher over stdin/stdout with newline-delimited
JSON, so in plugin mode **stdout carries only that stream**. Diagnostics go
through the `log!` macro, and `print!`/`println!` are rejected by lint.

### Testing

There are three layers, each with a different job:

| Layer | Where | What's real | Runs |
|---|---|---|---|
| Unit | `#[cfg(test)]` in `src/` | one module's logic, including property tests (proptest) | `make test` |
| Integration | `tests/integration/` | the binary and its helper processes, driven like pop-launcher drives them; `pass`, the clipboard and D-Bus are faked | `make test` |
| End-to-end | `tests/e2e/` | real `pass` and `gpg` (with a throwaway key), pass-otp, a private D-Bus session with a recording notification server, and the real pop-launcher service loading our `plugin.ron` | `make e2e` |

The e2e tests need those tools, so a plain `cargo test` lists them as
ignored. `nix develop .#e2e` provides everything, the same way CI does. The
one thing they still fake is the clipboard, since real `wl-copy` needs a
running Wayland compositor. Shims record what `pass` copies and restores.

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
