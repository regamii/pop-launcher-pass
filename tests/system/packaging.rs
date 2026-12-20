//! The plugin installed the ways users install it, then loaded by the real
//! pop-launcher. Other tests copy the binary into place themselves.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use crate::common::{BIN, wait_for};
use crate::real::{Launcher, RealStore, ok, require_tools};

const MANIFEST_DIR: &str = env!("CARGO_MANIFEST_DIR");

/// Search for `bank` and activate it; the password must be copied.
fn copies_bank(rs: &RealStore) {
    let mut launcher = Launcher::spawn(&rs.sb);
    let results = launcher.search("pass bank");
    assert_eq!(results[0]["name"], "bank");
    launcher.send(&format!(r#"{{"Activate":{}}}"#, results[0]["id"]));
    launcher.expect("Close", |r| r == "Close");
    wait_for("the password on the clipboard", || {
        rs.copies().contains(&"hunter2".to_owned()).then_some(())
    });
}

fn mode(path: &std::path::Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// Gap: the Makefile's install recipe (paths, file modes) was never run.
/// `-o build` skips the release build: this checks the install step, with
/// the binary under test.
#[test]
#[ignore = "system: run `make e2e`"]
fn make_install_is_loaded_by_pop_launcher() {
    require_tools(&["make"]);
    let rs = RealStore::new();
    rs.insert("bank", "hunter2\n");
    let plugin_dir = Launcher::plugin_dir(&rs.sb);

    ok(Command::new("make")
        .args(["-s", "-o", "build", "install"])
        .arg(format!("BIN={BIN}"))
        .arg(format!("PLUGIN_DIR={}", plugin_dir.display()))
        .current_dir(MANIFEST_DIR));
    assert_eq!(mode(&plugin_dir.join("pop-launcher-pass")), 0o755);
    assert_eq!(mode(&plugin_dir.join("plugin.ron")), 0o644);

    copies_bank(&rs);
}

/// Gap: the Nix package's layout (share/pop-launcher/plugins/pass with a
/// symlinked binary) was never loaded by pop-launcher.
#[test]
#[ignore = "system: run `make e2e`"]
fn nix_package_is_loaded_by_pop_launcher() {
    require_tools(&["nix"]);
    let rs = RealStore::new();
    rs.insert("bank", "hunter2\n");

    let out = ok(Command::new("nix")
        .args(["build", "--no-link", "--print-out-paths"])
        .arg(format!("{MANIFEST_DIR}#default")));
    let package = out.trim();
    let packaged = format!("{package}/share/pop-launcher/plugins/pass");
    assert!(
        fs::symlink_metadata(format!("{packaged}/pop-launcher-pass"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    // What a NixOS or home-manager setup does: link the package's plugin dir
    // into the place pop-launcher looks.
    let plugin_dir = Launcher::plugin_dir(&rs.sb);
    fs::create_dir_all(plugin_dir.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&packaged, &plugin_dir).unwrap();

    copies_bank(&rs);
}

/// Gap: the release archive (scripts/dist.sh: layout, file modes) was never
/// installed the way the README says, by extracting it into the plugin
/// directory. Packages the binary under test; the portability check that
/// `make dist` adds is for release builds, which are made outside Nix.
#[test]
#[ignore = "system: run `make e2e`"]
fn release_archive_is_loaded_by_pop_launcher() {
    require_tools(&["tar", "gzip", "git"]);
    let rs = RealStore::new();
    rs.insert("bank", "hunter2\n");
    let dist = rs.sb.path("dist");

    let out = ok(Command::new("sh")
        .arg("scripts/dist.sh")
        .env("BIN", BIN)
        .env("DIST_DIR", &dist)
        .current_dir(MANIFEST_DIR));
    let archive = out.lines().last().unwrap();
    let file_name = std::path::Path::new(archive).file_name().unwrap();
    assert!(
        file_name.to_str().unwrap().ends_with("-linux.tar.gz"),
        "{archive}"
    );

    // README: tar -xzf <archive> -C ~/.local/share/pop-launcher/plugins
    let plugin_dir = Launcher::plugin_dir(&rs.sb);
    let plugins = plugin_dir.parent().unwrap();
    fs::create_dir_all(plugins).unwrap();
    ok(Command::new("tar")
        .arg("-xzf")
        .arg(archive)
        .arg("-C")
        .arg(plugins));
    assert_eq!(mode(&plugin_dir.join("pop-launcher-pass")), 0o755);
    assert_eq!(mode(&plugin_dir.join("plugin.ron")), 0o644);
    assert!(plugin_dir.join("LICENSE").exists());

    copies_bank(&rs);
}
