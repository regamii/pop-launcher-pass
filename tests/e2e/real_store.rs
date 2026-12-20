//! A real password store, and the scenarios that only need it: copying,
//! usernames, OTP codes, generating and decryption failures, all through the
//! real `pass` and `gpg`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::common::{Sandbox, wait_for};
use crate::require_tools;

/// A [`Sandbox`] whose store is initialised by real `pass` with a fresh,
/// passphrase-less GPG key, and whose clipboard is the recording shim.
pub struct RealStore {
    pub sb: Sandbox,
    gnupg: tempfile::TempDir,
}

impl RealStore {
    pub fn new() -> Self {
        require_tools(&["pass", "gpg", "gpgconf"]);
        let mut sb = Sandbox::new();
        // Short path: gpg-agent's socket path has a length limit.
        let gnupg = tempfile::Builder::new()
            .prefix("gpg")
            .tempdir_in("/tmp")
            .unwrap();
        fs::set_permissions(gnupg.path(), fs::Permissions::from_mode(0o700)).unwrap();
        sb.set_env("GNUPGHOME", gnupg.path());
        // pass restores the previous clipboard after this many seconds.
        sb.set_env("PASSWORD_STORE_CLIP_TIME", "1");
        sb.fake_clipboard(0);
        let store = Self { sb, gnupg };

        ok(store.sb.command("gpg").args([
            "--batch",
            "--pinentry-mode",
            "loopback",
            "--passphrase",
            "",
            "--quick-gen-key",
            "pop-launcher-pass e2e <e2e@example.invalid>",
            "default",
            "default",
            "never",
        ]));
        let keys = ok(store
            .sb
            .command("gpg")
            .args(["--with-colons", "--list-secret-keys"]));
        let fingerprint = keys
            .lines()
            .find_map(|l| l.strip_prefix("fpr:"))
            .and_then(|l| l.split(':').nth(8))
            .unwrap()
            .to_owned();
        ok(store.sb.command("pass").args(["init", &fingerprint]));
        store
    }

    /// `pass insert -m <name>` with `contents`.
    pub fn insert(&self, name: &str, contents: &str) {
        use std::io::Write;
        let mut child = self
            .sb
            .command("pass")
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

    /// `pass show <name>`.
    pub fn show(&self, name: &str) -> String {
        ok(self.sb.command("pass").args(["show", "--", name]))
    }

    /// The text of every `copy` clipboard event, in order.
    pub fn copies(&self) -> Vec<String> {
        self.sb
            .clipboard_events()
            .into_iter()
            .filter_map(|e| e.strip_prefix("copy:").map(str::to_owned))
            .collect()
    }
}

/// Run `cmd` (stdin closed), assert success, return stdout.
pub fn ok(cmd: &mut Command) -> String {
    let out = cmd.stdin(Stdio::null()).output().unwrap();
    assert!(out.status.success(), "{cmd:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

impl Drop for RealStore {
    fn drop(&mut self) {
        let _ = Command::new("gpgconf")
            .args(["--kill", "gpg-agent"])
            .env("GNUPGHOME", self.gnupg.path())
            .status();
    }
}

#[test]
#[ignore = "e2e: run `make e2e`"]
fn copy_password_and_restore_the_clipboard() {
    let rs = RealStore::new();
    rs.insert("bank", "hunter2\nlogin: alice\n");

    let mut plugin = rs.sb.plugin();
    assert_eq!(plugin.search("pass bank"), ["bank"]);
    plugin.send(r#"{"Activate":0}"#);
    assert_eq!(plugin.read(), "Close");
    assert!(plugin.exit().success());

    // pass copies the first line, then restores the previous (empty)
    // clipboard after PASSWORD_STORE_CLIP_TIME.
    wait_for("the copy and the restore", || {
        (rs.copies().len() >= 2).then_some(())
    });
    assert_eq!(rs.copies()[..2], ["hunter2".to_owned(), String::new()]);
}

#[test]
#[ignore = "e2e: run `make e2e`"]
fn tricky_names_through_real_pass() {
    let rs = RealStore::new();
    for (i, name) in ["-rf", "--clip", "with space/and  two", "ünïcödé/ñame"]
        .into_iter()
        .enumerate()
    {
        let secret = format!("secret-{i}");
        rs.insert(name, &format!("{secret}\n"));
        let out = rs.sb.helper("copy-password", name);
        assert!(out.status.success(), "{name:?}: {out:?}");
        assert!(rs.copies().contains(&secret), "{name:?}: {:?}", rs.copies());
    }
}

#[test]
#[ignore = "e2e: run `make e2e`"]
fn copy_username_from_a_real_entry() {
    let rs = RealStore::new();
    rs.insert("bank", "hunter2\nurl: https://bank.example\nlogin: alice\n");
    let out = rs.sb.helper("copy-login", "bank");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(rs.copies(), ["alice"]);
}

#[test]
#[ignore = "e2e: run `make e2e`"]
fn copy_otp_code_via_pass_otp() {
    require_tools(&["oathtool"]);
    let rs = RealStore::new();
    let secret = "JBSWY3DPEHPK3PXP";
    rs.insert(
        "otp/site",
        &format!("otpauth://totp/e2e?secret={secret}&issuer=e2e\n"),
    );
    let out = rs.sb.helper("copy-otp", "otp/site");
    assert!(out.status.success(), "{out:?}");

    let copied = rs.copies().first().cloned().unwrap();
    assert!(
        copied.len() == 6 && copied.bytes().all(|b| b.is_ascii_digit()),
        "{copied:?}"
    );
    // The code for this moment, allowing for a 30 s step boundary.
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let expected: Vec<String> = [now - 30, now, now + 30]
        .iter()
        .map(|t| {
            ok(Command::new("oathtool").args([
                "--totp",
                "--base32",
                &format!("--now=@{t}"),
                secret,
            ]))
            .trim()
            .to_owned()
        })
        .collect();
    assert!(expected.contains(&copied), "{copied} not in {expected:?}");
}

#[test]
#[ignore = "e2e: run `make e2e`"]
fn generate_creates_an_encrypted_entry() {
    let rs = RealStore::new();
    let out = rs.sb.helper("generate", "web/new");
    assert!(out.status.success(), "{out:?}");

    assert!(rs.sb.store().join("web/new.gpg").is_file());
    let password = rs.show("web/new").trim_end().to_owned();
    assert_eq!(password.chars().count(), 24);
    assert_eq!(rs.copies().first(), Some(&password));
}

#[test]
#[ignore = "e2e: run `make e2e`"]
fn generate_never_overwrites() {
    let rs = RealStore::new();
    rs.insert("bank", "hunter2\n");
    let file = rs.sb.store().join("bank.gpg");
    let before = fs::read(&file).unwrap();

    // Real pass would overwrite here (its prompt answers "yes" without a
    // terminal); the helper must refuse before running it.
    let out = rs.sb.helper("generate", "bank");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(fs::read(&file).unwrap(), before);
    assert_eq!(rs.show("bank"), "hunter2\n");
}

#[test]
#[ignore = "e2e: run `make e2e`"]
fn undecryptable_entry_fails_cleanly() {
    let rs = RealStore::new();
    rs.sb.config("log = true\n");
    fs::write(rs.sb.store().join("broken.gpg"), b"not an OpenPGP message").unwrap();

    let out = rs.sb.helper("copy-password", "broken");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(
        rs.sb
            .log()
            .contains("pass could not copy the password for broken"),
        "log: {}",
        rs.sb.log()
    );
    assert_eq!(rs.copies(), Vec::<String>::new());
}
