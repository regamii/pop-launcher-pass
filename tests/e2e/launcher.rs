//! The real pop-launcher service, with our plugin installed the way
//! `make install` does, driven through its frontend protocol.

use crate::common::wait_for;
use crate::real::{Launcher, RealStore};

#[test]
#[ignore = "e2e: run `make e2e`"]
fn search_and_copy_through_pop_launcher() {
    let rs = RealStore::new();
    rs.insert("bank", "hunter2\n");
    rs.insert("work/mail", "s3cret\n");
    let mut launcher = Launcher::start(&rs.sb);

    // The trigger regex routes this to our plugin, and `isolate` keeps
    // other plugins' results out.
    let results = launcher.search("pass bank");
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0]["name"], "bank");
    assert_eq!(results[0]["description"], "Copy password to clipboard");

    launcher.send(&format!(r#"{{"Activate":{}}}"#, results[0]["id"]));
    launcher.expect("Close", |r| r == "Close");
    wait_for("the password on the clipboard", || {
        rs.copies()
            .first()
            .is_some_and(|c| c == "hunter2")
            .then_some(())
    });
}
