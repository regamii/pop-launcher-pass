//! Everything the real pop-launcher relays besides Search → Activate (which
//! the e2e suite covers): context menus, completion, and the
//! trigger not capturing unrelated queries.

use std::time::Duration;

use crate::common::wait_for;
use crate::real::{Launcher, RealStore};

const OTP_SECRET: &str = "JBSWY3DPEHPK3PXP";

/// Gap: `Context` / `ActivateContext` were never exchanged with the real
/// launcher: its menu must show our options and run both of them.
#[test]
#[ignore = "system: run `make e2e`"]
fn context_menu_copies_username_and_otp_code() {
    let rs = RealStore::new();
    rs.insert(
        "site",
        &format!("hunter2\nlogin: alice\notpauth://totp/e2e?secret={OTP_SECRET}&issuer=e2e\n"),
    );
    let mut launcher = Launcher::start(&rs.sb);

    let id = launcher.search("pass site")[0]["id"].clone();
    launcher.send(&format!(r#"{{"Context":{id}}}"#));
    let menu = launcher.expect("the context menu", |r| r.get("Context").is_some());
    let options: Vec<&str> = menu["Context"]["options"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|o| o["name"].as_str())
        .collect();
    assert_eq!(options, ["Copy OTP code", "Copy username"]);

    launcher.send(&format!(
        r#"{{"ActivateContext":{{"id":{id},"context":1}}}}"#
    ));
    launcher.expect("Close", |r| r == "Close");
    wait_for("the username", || {
        rs.copies().contains(&"alice".to_owned()).then_some(())
    });

    let id = launcher.search("pass site")[0]["id"].clone();
    launcher.send(&format!(
        r#"{{"ActivateContext":{{"id":{id},"context":0}}}}"#
    ));
    launcher.expect("Close", |r| r == "Close");
    wait_for("a 6-digit OTP code", || {
        rs.copies()
            .iter()
            .any(|c| c.len() == 6 && c.bytes().all(|b| b.is_ascii_digit()))
            .then_some(())
    });
}

/// Gap: tab completion's `Fill` must reach the frontend through the launcher.
#[test]
#[ignore = "system: run `make e2e`"]
fn tab_completion_fills_the_launcher_query() {
    let rs = RealStore::new();
    rs.insert("work/mail", "s3cret\n");
    let mut launcher = Launcher::start(&rs.sb);

    let id = launcher.search("pass mail")[0]["id"].clone();
    launcher.send(&format!(r#"{{"Complete":{id}}}"#));
    let fill = launcher.expect("Fill", |r| r.get("Fill").is_some());
    assert_eq!(fill["Fill"], "pass work/mail");
}

/// Gap: the short trigger `p:` must be routed to the plugin by the real
/// launcher (its regex in plugin.ron), with or without a space.
#[test]
#[ignore = "system: run `make e2e`"]
fn short_trigger_reaches_the_plugin() {
    let rs = RealStore::new();
    rs.insert("bank", "hunter2\n");
    let mut launcher = Launcher::start(&rs.sb);
    for query in ["p:bank", "p: bank"] {
        let results = launcher.search(query);
        assert_eq!(results[0]["name"], "bank", "{query:?}");
    }
}

/// Gap: plugin.ron's trigger regex was only tested matching. Queries that
/// merely start with "pass" or "p", or don't mention it, must not reach us.
#[test]
#[ignore = "system: run `make e2e`"]
fn unrelated_queries_get_no_password_results() {
    let rs = RealStore::new();
    rs.insert("passport", "s3cret\n");
    rs.insert("bank", "hunter2\n");
    let mut launcher = Launcher::start(&rs.sb);

    for query in ["passport", "bank", "pass", "p", "pgadmin", "P:bank"] {
        let results = launcher.results_within(query, Duration::from_millis(1500));
        assert!(
            results
                .iter()
                .all(|r| r["description"] != "Copy password to clipboard"),
            "{query:?} reached the plugin: {results:?}"
        );
    }
}
