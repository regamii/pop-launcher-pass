//! Scenarios that need a real store: copying, usernames, OTP codes and
//! decryption failures, all through the real `pass` and `gpg`.

use std::fs;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::common::wait_for;
use crate::real::{RealStore, ok, require_tools};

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
