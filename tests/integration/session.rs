//! Whole launcher sessions: search, menus and activation, through to the
//! helper running the (fake) password manager.

use serde_json::json;

use crate::common::{Sandbox, wait_for};

/// A sandbox with entries, a fake program printing `entry_text`, and a fake
/// clipboard.
fn sandbox(entry_text: &str, extra_config: &str) -> Sandbox {
    let sb = Sandbox::new();
    let program = sb.fake_program(&format!("printf '{entry_text}'"));
    sb.add_files(&["bank.gpg", "work/mail.gpg"])
        .fake_clipboard(0)
        .config(&format!("program = {program:?}\n{extra_config}"));
    sb
}

fn wait_for_argv(sb: &Sandbox, expected: &[&str]) {
    wait_for(&format!("argv {expected:?}"), || {
        (sb.path("argv.bin").exists() && sb.argv() == expected).then_some(())
    });
}

#[test]
fn copy_password_from_a_search() {
    let sb = sandbox("", "");
    let mut plugin = sb.plugin();
    assert_eq!(plugin.search("pass mail"), ["work/mail"]);
    plugin.send(r#"{"Activate":0}"#);
    assert_eq!(plugin.read(), "Close");
    assert!(plugin.exit().success());
    wait_for_argv(&sb, &["show", "--clip", "--", "work/mail"]);
}

#[test]
fn copy_username_from_the_context_menu() {
    let sb = sandbox("hunter2\\nlogin: alice\\n", "");
    let mut plugin = sb.plugin();
    assert_eq!(plugin.search("pass bank"), ["bank"]);
    plugin.send(r#"{"Context":0}"#);
    assert_eq!(
        plugin.read()["Context"]["options"][1],
        json!({"id": 1, "name": "Copy username"})
    );
    plugin.send(r#"{"ActivateContext":{"id":0,"context":1}}"#);
    assert_eq!(plugin.read(), "Close");
    assert!(plugin.exit().success());

    wait_for("the username on the clipboard", || {
        (sb.clipboard_events() == ["copy:alice"]).then_some(())
    });
    assert_eq!(sb.argv(), ["show", "--", "bank"]);
}

#[test]
fn copy_otp_from_the_context_menu() {
    let sb = sandbox("", "");
    let mut plugin = sb.plugin();
    plugin.search("pass bank");
    plugin.send(r#"{"ActivateContext":{"id":0,"context":0}}"#);
    assert_eq!(plugin.read(), "Close");
    assert!(plugin.exit().success());
    wait_for_argv(&sb, &["otp", "code", "--clip", "--", "bank"]);
}

/// There is no `pass gen` subcommand (the plugin never writes to the store):
/// "gen" is a search term like any other.
#[test]
fn gen_is_an_ordinary_search() {
    let sb = sandbox("", "");
    sb.add_files(&["generators/bank.gpg"]);
    let mut plugin = sb.plugin();
    assert_eq!(plugin.search("pass gen bank"), ["generators/bank"]);
    assert_eq!(plugin.search("pass gen web/new"), Vec::<String>::new());
    assert!(plugin.exit().success());
}

#[test]
fn tab_completion_fills_the_entry() {
    let sb = sandbox("", "");
    let mut plugin = sb.plugin();
    plugin.search("pass mail");
    plugin.send(r#"{"Complete":0}"#);
    assert_eq!(plugin.read(), json!({"Fill": "pass work/mail"}));
    // Typed with the short trigger, completed with it too.
    assert_eq!(plugin.search("p:mail"), ["work/mail"]);
    plugin.send(r#"{"Complete":0}"#);
    assert_eq!(plugin.read(), json!({"Fill": "p:work/mail"}));
    assert!(plugin.exit().success());
}

/// With `notify = true` but no notification service, the action still
/// succeeds; the failure to notify is only logged.
#[test]
fn missing_notification_service_does_not_fail_the_action() {
    let sb = sandbox("", "notify = true\nlog = true\n");
    let out = sb.helper("copy-password", "bank");
    assert!(out.status.success(), "{out:?}");
    assert!(
        sb.log().contains("could not show notification"),
        "log: {}",
        sb.log()
    );
}
