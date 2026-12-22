# Contributing

Thanks for helping.

To report a vulnerability, follow [SECURITY.md](SECURITY.md) instead of
opening an issue.

## Setup

The Nix flake has everything, pinned:

```sh
nix develop          # toolchain, make, linters, cargo-deny, cargo-mutants
nix develop .#e2e    # adds pass, gpg, pop-launcher, sway, Xvfb, valgrind, ...
```

Without Nix you need Rust 1.89 or newer, GNU make, jq and shellcheck. The e2e
and system tests and the performance ratchet need the `.#e2e` shell.

`make help` lists every target. CI runs these same targets, so you can
reproduce a failing job locally with the command it ran.

## Making a change

1. Branch from `main` and open a pull request.
2. Write commit messages and the PR title as
   [Conventional Commits](https://www.conventionalcommits.org/): `feat: …`,
   `fix: …`, `perf: …`, `docs: …`. CI checks the PR title; it becomes a line
   in the release notes.
3. Keep each commit one logical change. Pull requests merge by rebasing, so
   your commits land on `main` as they are: no merge commits, no squashing.
   Rebase on `main` instead of merging it in.

## Before you open the pull request

```sh
make lint coverage deny
nix develop .#e2e -c make e2e perf-ratchet
```

For changes to `src/`, also run `make mutants` (about 10 minutes); CI runs it
weekly.

## Rules the checks enforce

- **stdout is the IPC stream.** In plugin mode it carries only JSON for
  pop-launcher. Log through `log!`; `print!` and `println!` fail the lint.
- **No panics on user data.** `unwrap`, `expect` and `todo!` fail the lint
  outside tests.
- **Coverage stays at or above `COVERAGE_FLOOR`** (Makefile). Raise the
  floor when coverage improves.
- **Performance only gets better.** `make perf-ratchet` fails when a metric
  exceeds its ceiling in `perf/ratchet.toml`. `make perf-baseline` lowers
  ceilings after an improvement. You may raise one if the commit message
  says why.
- **Warm searches allocate nothing.** `tests/alloc_budget.rs` holds the
  budgets; raise one only with a reason.
- **Every mutant gets caught.** If `make mutants` reports one that no test
  catches, add a test. Exclude it in `.cargo/mutants.toml` only when it can't
  change behaviour, and write down why.
- **Tests go in the right layer.** Unit tests sit next to the code,
  integration tests drive the binary with fakes (`tests/integration/`), e2e
  tests use real `pass` and `gpg` (`tests/e2e/`). A system test
  (`tests/system/`) must start with a `/// Gap:` line naming what no other
  layer covers.
- **Dependencies:** `make deny` checks licenses (MIT, Apache-2.0,
  Unicode-3.0), sources (crates.io only) and advisories. CI pins every
  GitHub Action to a commit SHA.

## License

By contributing you agree that your contribution is licensed under the
[Apache License 2.0](LICENSE), like the rest of the project.
