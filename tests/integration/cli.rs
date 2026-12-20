//! Command-line behaviour of the binary itself.

use std::io::Write;
use std::process::Stdio;

use crate::common::{BIN, Sandbox};

#[test]
fn version_goes_to_stdout() {
    let out = Sandbox::new().run_args(&["--version"]);
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        format!("pop-launcher-pass {}\n", env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(out.stderr, b"");
}

#[test]
fn unknown_arguments_exit_2_without_output() {
    let out = Sandbox::new().run_args(&["--frobnicate"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(out.stdout, b"");
}

/// When pop-launcher goes away, writing the answer fails. The plugin must
/// notice, log it and exit with a failure instead of spinning or crashing.
#[test]
fn plugin_exits_with_failure_when_its_reader_is_gone() {
    let sb = Sandbox::new();
    sb.add_files(&["bank.gpg"]).config("log = true\n");
    let mut child = sb
        .command(BIN)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take()); // the reader disappears
    let mut stdin = child.stdin.take().unwrap();
    // Many requests, not one: a process forked concurrently by another test
    // can briefly hold a copy of the pipe's read end, during which writes
    // still succeed. Writing for longer than that window makes EPIPE certain.
    let requests = "{\"Search\":\"pass \"}\n".repeat(1_000);
    // Ignore write errors: the plugin may already have exited.
    let _ = stdin.write_all(requests.as_bytes());
    drop(stdin);
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(1), "{status:?}");
    assert!(sb.log().contains("I/O error"), "log: {}", sb.log());
}

#[test]
fn helper_reports_config_errors_and_still_runs() {
    let sb = Sandbox::new();
    // `log = true` survives the typo, so the error reaches the log; the
    // program falls back to the default, which must not exist on PATH here.
    sb.config("log = true\nprogam = \"typo\"\n");
    let out = sb
        .command(BIN)
        .args(["--run", "copy-password", "bank"])
        .env("PATH", sb.path("bin"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let log = sb.log();
    assert!(log.contains("config error, using defaults"), "log: {log}");
    assert!(log.contains("Failed to run pass"), "log: {log}");
}
