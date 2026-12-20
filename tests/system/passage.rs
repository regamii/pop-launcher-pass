//! passage (pass with age instead of GPG), configured the way the README
//! says: `program`, `extension` and `store_dir`.
//!
//! These use the real headless compositor rather than the clipboard shim:
//! Nix's passage wrapper puts its own wl-clipboard first on PATH.

use std::fs;
use std::io::Write;
use std::process::Stdio;

use crate::clipboard::Compositor;
use crate::common::{Sandbox, wait_for};
use crate::real::{Launcher, ok, require_tools};

struct PassageStore {
    sb: Sandbox,
}

impl PassageStore {
    fn new(wayland: &Compositor) -> Self {
        require_tools(&["passage", "age", "age-keygen"]);
        let mut sb = Sandbox::new();
        let (store, identities) = (sb.path("passage-store"), sb.path("age-identities"));
        fs::create_dir_all(&store).unwrap();
        ok(sb.command("age-keygen").arg("-o").arg(&identities));
        let recipient = ok(sb.command("age-keygen").arg("-y").arg(&identities));
        fs::write(store.join(".age-recipients"), recipient).unwrap();
        sb.set_env("PASSAGE_DIR", &store);
        sb.set_env("PASSAGE_IDENTITIES_FILE", &identities);
        sb.set_env("PASSWORD_STORE_CLIP_TIME", "30");
        wayland.apply(&mut sb);
        sb.config(&format!(
            "program = \"passage\"\nextension = \".age\"\nstore_dir = {store:?}\n"
        ));
        Self { sb }
    }

    fn insert(&self, name: &str, contents: &str) {
        let mut child = self
            .sb
            .command("passage")
            .args(["insert", "--multiline", "--", name])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(contents.as_bytes())
            .unwrap();
        assert!(child.wait().unwrap().success(), "insert {name:?}");
    }
}

/// Gap: the README promises passage works; nothing ran real passage. Its
/// `.age` entries must be listed by the real launcher and copied through it.
#[test]
#[ignore = "system: run `make e2e`"]
fn passage_entries_are_listed_and_copied() {
    let wayland = Compositor::start();
    let ps = PassageStore::new(&wayland);
    ps.insert("bank", "hunter2\n");
    ps.insert("work/mail", "s3cret\n");
    let mut launcher = Launcher::start(&ps.sb);

    let results = launcher.search("pass ");
    let names: Vec<&str> = results.iter().filter_map(|r| r["name"].as_str()).collect();
    assert_eq!(names, ["bank", "work/mail"]);

    launcher.send(&format!(r#"{{"Activate":{}}}"#, results[0]["id"]));
    launcher.expect("Close", |r| r == "Close");
    wait_for("the password on the clipboard", || {
        (wayland.paste().as_deref() == Some("hunter2")).then_some(())
    });
}
