//! The `--run` helper: the exact argv handed to the password manager, the
//! clipboard hand-off for usernames, exit codes and failure reporting.
//!
//! The fake password manager records its argv NUL-separated, so entry names
//! with spaces, newlines or leading dashes are checked byte for byte.

use crate::common::{Sandbox, TRICKY_NAMES};

/// A sandbox whose config points at a fake program running `body`.
fn sandbox(body: &str) -> Sandbox {
    let sb = Sandbox::new();
    let program = sb.fake_program(body);
    sb.config(&format!("program = {program:?}\nlog = true\n"));
    sb
}

#[test]
fn copy_password_argv() {
    for name in TRICKY_NAMES {
        let sb = sandbox("exit 0");
        let out = sb.helper("copy-password", name);
        assert!(out.status.success(), "{name:?}: {out:?}");
        assert_eq!(sb.argv(), ["show", "--clip", "--", name], "{name:?}");
    }
}

#[test]
fn copy_otp_argv() {
    for name in TRICKY_NAMES {
        let sb = sandbox("exit 0");
        assert!(sb.helper("copy-otp", name).status.success(), "{name:?}");
        assert_eq!(sb.argv(), ["otp", "code", "--clip", "--", name], "{name:?}");
    }
}

#[test]
fn generate_argv() {
    for name in TRICKY_NAMES {
        let sb = sandbox("exit 0");
        assert!(sb.helper("generate", name).status.success(), "{name:?}");
        assert_eq!(
            sb.argv(),
            ["generate", "--clip", "--", name, "24"],
            "{name:?}"
        );
    }
}

#[test]
fn copy_login_argv_and_clipboard() {
    for name in TRICKY_NAMES {
        let sb = sandbox("printf 'hunter2\\nurl: x\\nlogin: alice\\n'");
        sb.fake_clipboard(0);
        let out = sb.helper("copy-login", name);
        assert!(out.status.success(), "{name:?}: {out:?}");
        assert_eq!(sb.argv(), ["show", "--", name], "{name:?}");
        // Only the username reaches the clipboard, never the password.
        assert_eq!(sb.clipboard_events(), ["copy:alice"]);
    }
}

#[test]
fn failures_exit_nonzero_and_are_logged() {
    let sb = sandbox("exit 3");
    for (verb, message) in [
        ("copy-password", "could not copy the password for bank"),
        ("copy-otp", "could not copy an OTP code for bank"),
        ("generate", "could not generate a password for bank"),
        ("copy-login", "could not decrypt bank"),
    ] {
        let out = sb.helper(verb, "bank");
        assert_eq!(out.status.code(), Some(1), "{verb}");
        assert!(sb.log().contains(message), "{verb}: {}", sb.log());
    }
}

#[test]
fn copy_login_without_username_fails() {
    let sb = sandbox("printf 'hunter2\\nurl: https://x\\n'");
    sb.fake_clipboard(0);
    let out = sb.helper("copy-login", "bank");
    assert_eq!(out.status.code(), Some(1));
    assert!(
        sb.log().contains("No username found in bank"),
        "{}",
        sb.log()
    );
    assert_eq!(sb.clipboard_events(), Vec::<String>::new());
    // The password must never end up in the log.
    assert!(!sb.log().contains("hunter2"));
}

#[test]
fn copy_login_clipboard_failure_is_reported() {
    let sb = sandbox("printf 'hunter2\\nalice\\n'");
    sb.fake_clipboard(1);
    let out = sb.helper("copy-login", "bank");
    assert_eq!(out.status.code(), Some(1));
    assert!(sb.log().contains("wl-copy exited with"), "{}", sb.log());
}

#[test]
fn missing_program_is_reported() {
    let sb = Sandbox::new();
    sb.config("program = \"/nonexistent/pop-launcher-pass-fake\"\nlog = true\n");
    let out = sb.helper("copy-password", "bank");
    assert_eq!(out.status.code(), Some(1));
    assert!(sb.log().contains("Failed to run"), "{}", sb.log());
}

#[test]
fn bad_helper_arguments_exit_2() {
    let sb = sandbox("exit 0");
    for args in [
        &["--run"][..],
        &["--run", "copy-password"],
        &["--run", "rm", "x"],
        &["--bogus"],
    ] {
        assert_eq!(sb.run_args(args).status.code(), Some(2), "{args:?}");
    }
    // The program was never run.
    assert!(!sb.path("argv.bin").exists());
}

#[test]
fn non_utf8_entry_text_is_rejected_without_leaking_it() {
    let sb = sandbox("printf 'hunter2\\nlogin: \\377\\376\\n'");
    sb.fake_clipboard(0);
    let out = sb.helper("copy-login", "bank");
    assert_eq!(out.status.code(), Some(1));
    assert!(sb.log().contains("bank is not valid UTF-8"), "{}", sb.log());
    assert_eq!(sb.clipboard_events(), Vec::<String>::new());
    assert!(!sb.log().contains("hunter2"));
}

/// Without Wayland, the username goes to the X11 clipboard via xclip.
#[test]
fn copy_login_uses_xclip_outside_wayland() {
    let sb = sandbox("printf 'hunter2\\nalice\\n'");
    let (args, stdin) = (sb.path("xclip.args"), sb.path("xclip.stdin"));
    crate::common::write_script(
        &sb.path("bin/xclip"),
        &format!("printf '%s ' \"$@\" > {args:?}\ncat > {stdin:?}\n"),
    );
    let out = sb
        .command(crate::common::BIN)
        .args(["--run", "copy-login", "bank"])
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        std::fs::read_to_string(args).unwrap(),
        "-selection clipboard "
    );
    assert_eq!(std::fs::read_to_string(stdin).unwrap(), "alice");
}

/// `pass generate` overwrites without asking when stdin isn't a terminal,
/// which is always the case for the helper. So the helper itself must refuse
/// when the entry exists by the time the user activates "Generate".
#[test]
fn generate_refuses_an_existing_entry() {
    let sb = sandbox("exit 0");
    sb.add_files(&["web/taken.gpg"]);
    let out = sb.helper("generate", "web/taken");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(
        sb.log().contains("web/taken already exists"),
        "log: {}",
        sb.log()
    );
    // The password manager was never run.
    assert!(!sb.path("argv.bin").exists());
}
