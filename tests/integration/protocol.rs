//! The stdio protocol, config handling and logging, seen from outside.

use std::fs;
use std::os::unix::fs::PermissionsExt;

use crate::common::{Sandbox, json, names, wait_for};

#[test]
fn search_over_stdio_emits_only_json() {
    let sb = Sandbox::new();
    sb.add_files(&[
        "work/github.com.gpg",
        "personal/gitlab.com.gpg",
        "bank.gpg",
        ".gpg-id",
    ])
    .config("log = true\n");

    let (lines, stderr) = sb.session(concat!(
        "{\"Search\":\"pass git\"}\n",
        "garbage that must be ignored\n",
        "{\"Context\":0}\n",
        "\"Interrupt\"\n",
        "\"Exit\"\n",
        "{\"Search\":\"pass bank\"}\n", // after Exit: must not be answered
    ));

    assert_eq!(
        lines,
        json(&[
            r#"{"Append":{"id":0,"name":"work/github.com","description":"Copy password to clipboard","icon":{"Name":"dialog-password-symbolic"}}}"#,
            r#"{"Append":{"id":1,"name":"personal/gitlab.com","description":"Copy password to clipboard","icon":{"Name":"dialog-password-symbolic"}}}"#,
            r#""Finished""#,
            r#"{"Context":{"id":0,"options":[{"id":0,"name":"Copy OTP code"},{"id":1,"name":"Copy username"}]}}"#,
        ])
    );
    // The bad line was reported in the log file. Not on stderr: inside the
    // launcher stderr is a pipe nobody may drain, so the plugin stays quiet there.
    assert!(stderr.is_empty(), "stderr: {stderr}");
    let log = sb.log();
    assert!(log.contains("started v"), "log: {log}");
    assert!(log.contains("unparseable"), "log: {log}");
}

#[test]
fn config_file_selects_store_and_extension() {
    let age = Sandbox::new();
    age.add_files(&["mail.age", "work/vpn.age", "legacy.gpg"]);
    // PASSWORD_STORE_DIR points elsewhere; the config's store_dir must win.
    let sb = Sandbox::new();
    sb.add_files(&["decoy.age"]).config(&format!(
        "program = \"passage\"\nextension = \"age\"\nstore_dir = {:?}\n",
        age.store()
    ));

    let (lines, _) = sb.session("{\"Search\":\"pass \"}\n\"Exit\"\n");
    assert_eq!(
        lines,
        json(&[
            r#"{"Append":{"id":0,"name":"mail","description":"Copy password to clipboard","icon":{"Name":"dialog-password-symbolic"}}}"#,
            r#"{"Append":{"id":1,"name":"work/vpn","description":"Copy password to clipboard","icon":{"Name":"dialog-password-symbolic"}}}"#,
            r#""Finished""#,
        ])
    );
}

#[test]
fn invalid_config_is_reported() {
    let sb = Sandbox::new();
    sb.add_files(&["bank.gpg"]).config("progam = \"typo\"\n");

    let (lines, _) = sb.session("{\"Search\":\"pass bank\"}\n\"Exit\"\n");
    assert_eq!(names(&lines), ["Config error, using defaults", "bank"]);
    assert!(
        lines[0]["Append"]["description"]
            .as_str()
            .unwrap()
            .contains("progam")
    );
}

#[test]
fn config_changes_apply_without_restart() {
    let sb = Sandbox::new();
    sb.add_files(&["bank.gpg"]).config("bogus = 1\n");

    let mut plugin = sb.plugin();
    assert_eq!(
        plugin.search("pass bank"),
        ["Config error, using defaults", "bank"]
    );
    sb.config("notify = true\n");
    assert_eq!(plugin.search("pass bank"), ["bank"]);
    assert!(plugin.exit().success());
}

/// pop-launcher stops the plugin as soon as the launcher closes. The action
/// must still run to completion and report its result afterwards.
#[test]
fn action_outlives_plugin_exit() {
    let sb = Sandbox::new();
    // A "password manager" that takes a moment and then fails.
    let program = sb.fake_program("sleep 1\nexit 1");
    sb.add_files(&["demo.gpg"]).config(&format!(
        "program = {program:?}\nnotify = true\nlog = true\n"
    ));

    // The plugin exits right away, long before the action finishes.
    let (_, _) = sb.session("{\"Search\":\"pass demo\"}\n{\"Activate\":0}\n\"Exit\"\n");

    // The helper logs the failure first and then tries to notify, which
    // logs again when there's no notification service: wait for both, not
    // just the first line, or the second may not be written yet.
    wait_for("the helper's report and notification attempt", || {
        let log = sb.log();
        (log.contains("could not copy the password for demo")
            && log.contains("could not show notification"))
        .then_some(())
    });
}

#[test]
fn log_file_is_opt_in_and_private() {
    let sb = Sandbox::new();
    sb.add_files(&["bank.gpg"]);
    let input = "garbage\n{\"Search\":\"pass bank\"}\n\"Exit\"\n";

    // Default: no file, and nothing on a piped stderr either.
    let (_, stderr) = sb.session(input);
    assert!(stderr.is_empty(), "stderr: {stderr}");
    assert!(!sb.log_path().exists());

    // Enabled: the file appears, owner-only, without the raw request text.
    sb.config("log = true\n");
    sb.session(input);
    let log = sb.log();
    assert!(
        log.contains("started v") && log.contains("unparseable"),
        "log: {log}"
    );
    assert!(!log.contains("garbage"), "log: {log}");
    let mode = |p| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(sb.log_path()), 0o600);
    // The directory the plugin created for it is private too.
    assert_eq!(mode(sb.log_path().parent().unwrap().to_path_buf()), 0o700);
}

#[test]
fn unusable_log_file_is_reported() {
    let sb = Sandbox::new();
    sb.add_files(&["bank.gpg"]).config("log = true\n");
    // A file where the log directory should be.
    let state = sb.path("state-is-a-file");
    fs::write(&state, b"").unwrap();

    let output = sb
        .command(crate::common::BIN)
        .env("XDG_STATE_HOME", &state)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            child
                .stdin
                .take()
                .unwrap()
                .write_all(b"{\"Search\":\"pass bank\"}\n\"Exit\"\n")?;
            child.wait_with_output()
        })
        .unwrap();
    let lines: Vec<_> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(crate::common::parse_line)
        .collect();
    assert_eq!(lines[0]["Append"]["name"], "Log file unavailable");
    assert!(
        lines[0]["Append"]["description"]
            .as_str()
            .unwrap()
            .contains("state-is-a-file")
    );
    assert_eq!(lines[1]["Append"]["name"], "bank");
}

#[test]
fn config_error_is_logged_once() {
    let sb = Sandbox::new();
    sb.add_files(&["bank.gpg"])
        .config("log = true\nprogam = \"typo\"\n");

    sb.session(
        "{\"Search\":\"pass b\"}\n{\"Search\":\"pass ba\"}\n{\"Search\":\"pass bank\"}\n\"Exit\"\n",
    );
    let log = sb.log();
    assert_eq!(log.matches("config error").count(), 1, "log: {log}");
    assert!(log.contains("progam"), "log: {log}");
}

/// `make install` replaces the binary while a plugin process may still be
/// running. Actions must keep working: the helper is the running binary, not
/// whatever is (or isn't) at its old path now.
#[test]
fn actions_work_after_the_binary_is_replaced() {
    let sb = Sandbox::new();
    let program = sb.fake_program("");
    sb.add_files(&["bank.gpg"])
        .config(&format!("program = {program:?}\n"));

    // Run a private copy of the binary so it can be deleted.
    let binary = sb.path("plugin-copy");
    fs::copy(crate::common::BIN, &binary).unwrap();
    let mut plugin = crate::common::PluginProcess::spawn(sb.command(&binary));
    assert_eq!(plugin.search("pass bank"), ["bank"]);

    fs::remove_file(&binary).unwrap();
    plugin.send("{\"Activate\":0}");
    assert_eq!(plugin.read(), "Close");
    assert!(plugin.exit().success());

    wait_for("the helper to run the program", || {
        { sb.path("argv.bin").exists() && sb.argv() == ["show", "--clip", "--", "bank"] }
            .then_some(())
    });
}
