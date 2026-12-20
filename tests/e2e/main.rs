//! End-to-end tests with the real tools: `pass` and `gpg` (a throwaway key),
//! pass-otp and oathtool, a private D-Bus session with a recording
//! notification server, and the real pop-launcher service loading our
//! `plugin.ron`.
//!
//! Only the clipboard is faked: real `wl-copy` needs a running Wayland
//! compositor, so shims record what `pass` copies and restores.
//!
//! These tests are `#[ignore]`d in a plain `cargo test`, so they show up as
//! ignored rather than silently passing. Run them with `make e2e`, inside
//! `nix develop .#e2e`, which provides every tool. A missing tool fails the
//! test with a message saying which.

#[path = "../common/mod.rs"]
mod common;

mod launcher;
mod notifications;
mod real_store;

use std::path::PathBuf;

/// Fail clearly when a required tool isn't on `PATH`.
pub(crate) fn require_tools(tools: &[&str]) {
    let path = std::env::var_os("PATH").unwrap_or_default();
    for tool in tools {
        let found = std::env::split_paths(&path)
            .map(|dir| dir.join(tool))
            .any(|p: PathBuf| p.is_file());
        assert!(
            found,
            "e2e needs `{tool}` on PATH; run `nix develop .#e2e -c make e2e`"
        );
    }
}
