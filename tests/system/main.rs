//! The system suite: end-to-end tests for what no other test covers.
//!
//! Each test closes one gap left by the unit, integration and e2e suites,
//! named in its `/// Gap:` line, and must not re-test anything those suites
//! already check. Before adding a test here, read the `/// Gap:` lines of
//! the tests already in this suite.
//!
//! Like the e2e suite, everything runs against real tools: a real Wayland
//! compositor (headless sway) and X server (Xvfb) for the clipboard, GPG keys
//! with passphrases and a scripted pinentry, real passage, git, and the real
//! pop-launcher. The tests are `#[ignore]`d in a plain `cargo test`; run them
//! with `make e2e` inside `nix develop .#e2e`.

#[path = "../common/mod.rs"]
mod common;
#[path = "../common/real.rs"]
mod real;

mod clipboard;
mod launcher_flows;
mod packaging;
mod passage;
mod pinentry;
mod store_realism;
