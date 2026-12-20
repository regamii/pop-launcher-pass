<!-- Title: a Conventional Commit, e.g. "fix: keep the trigger when completing".
     It becomes a line in the release notes. -->

## What and why

## Checklist

- [ ] `make lint coverage deny` passes
- [ ] `nix develop .#e2e -c make e2e perf-ratchet` passes
- [ ] For changes to `src/`: `make mutants` reports no missed mutants
- [ ] A raised ceiling, budget or mutant exclusion has its reason in the commit message
- [ ] README updated if behaviour or configuration changed
