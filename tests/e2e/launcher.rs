//! The real pop-launcher service, with our plugin installed the way
//! `make install` does, driven through its frontend protocol.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc;

use serde_json::Value;

use crate::common::{BIN, TIMEOUT, wait_for};
use crate::real_store::RealStore;
use crate::require_tools;

/// pop-launcher on stdio. Responses are read on a thread so a silent
/// launcher fails the test after a timeout instead of hanging it.
struct Launcher {
    child: Child,
    stdin: ChildStdin,
    responses: mpsc::Receiver<Value>,
}

impl Launcher {
    fn start(rs: &RealStore) -> Self {
        require_tools(&["pop-launcher"]);
        // pop-launcher reads plugins from $HOME/.local/share (it doesn't
        // honour XDG_DATA_HOME); this is where `make install` puts them.
        let plugin_dir = rs.sb.path("home/.local/share/pop-launcher/plugins/pass");
        fs::create_dir_all(&plugin_dir).unwrap();
        fs::copy(BIN, plugin_dir.join("pop-launcher-pass")).unwrap();
        fs::copy(
            concat!(env!("CARGO_MANIFEST_DIR"), "/plugin.ron"),
            plugin_dir.join("plugin.ron"),
        )
        .unwrap();

        let mut cmd = rs.sb.command("pop-launcher");
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = crate::common::spawn_retrying(&mut cmd);
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (send, responses) = mpsc::channel();
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                if send.send(crate::common::parse_line(&line)).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin,
            responses,
        }
    }

    fn send(&mut self, request: &str) {
        writeln!(self.stdin, "{request}").unwrap();
        self.stdin.flush().unwrap();
    }

    /// The next response matching `want`, skipping others.
    fn expect(&self, what: &str, want: impl Fn(&Value) -> bool) -> Value {
        loop {
            let response = self
                .responses
                .recv_timeout(TIMEOUT)
                .unwrap_or_else(|_| panic!("pop-launcher never sent {what}"));
            if want(&response) {
                return response;
            }
        }
    }
}

impl Drop for Launcher {
    fn drop(&mut self) {
        let _ = writeln!(self.stdin, "\"Exit\"");
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
#[ignore = "e2e: run `make e2e`"]
fn search_and_copy_through_pop_launcher() {
    let rs = RealStore::new();
    rs.insert("bank", "hunter2\n");
    rs.insert("work/mail", "s3cret\n");
    let mut launcher = Launcher::start(&rs);

    // The trigger regex routes this to our plugin, and `isolate` keeps
    // other plugins' results out.
    launcher.send(r#"{"Search":"pass bank"}"#);
    let update = launcher.expect("our search results", |r| {
        r["Update"]
            .as_array()
            .is_some_and(|results| !results.is_empty())
    });
    let results = update["Update"].as_array().unwrap();
    assert_eq!(results.len(), 1, "{update}");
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
