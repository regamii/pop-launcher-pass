//! Notifications over a real (private) D-Bus session: a `dbus-daemon` per
//! test, and a recording `org.freedesktop.Notifications` server.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};

use zbus::OwnedVariant;

use crate::real_store::RealStore;
use crate::require_tools;

/// One `Notify` call as the server received it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub app_name: String,
    pub icon: String,
    pub summary: String,
    pub body: String,
}

struct Recorder(Arc<Mutex<Vec<Notification>>>);

#[zbus::interface(name = "org.freedesktop.Notifications")]
#[allow(
    clippy::unused_self,
    reason = "D-Bus methods take `&self` even when unused"
)]
impl Recorder {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedVariant>,
        expire_timeout: i32,
    ) -> u32 {
        let _ = (replaces_id, actions, hints, expire_timeout);
        let mut calls = self.0.lock().unwrap();
        calls.push(Notification {
            app_name,
            icon: app_icon,
            summary,
            body,
        });
        u32::try_from(calls.len()).unwrap()
    }

    fn get_capabilities(&self) -> Vec<String> {
        vec!["body".into()]
    }

    fn get_server_information(&self) -> (String, String, String, String) {
        (
            "e2e".into(),
            "pop-launcher-pass".into(),
            "0".into(),
            "1.2".into(),
        )
    }

    fn close_notification(&self, id: u32) {
        let _ = id;
    }
}

/// A private session bus with the recording notification server on it.
pub struct Bus {
    daemon: Child,
    _dir: tempfile::TempDir,
    pub address: String,
    calls: Arc<Mutex<Vec<Notification>>>,
}

impl Bus {
    pub fn start() -> Self {
        require_tools(&["dbus-daemon"]);
        let dir = tempfile::tempdir().unwrap();
        let mut daemon = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address=1"])
            .arg(format!(
                "--address=unix:path={}",
                dir.path().join("bus").display()
            ))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap())
            .read_line(&mut address)
            .unwrap();
        let address = address.trim().to_owned();

        let calls = Arc::new(Mutex::new(Vec::new()));
        let (ready, is_ready) = mpsc::channel();
        let (server_address, recorder) = (address.clone(), Recorder(Arc::clone(&calls)));
        std::thread::spawn(move || {
            zbus::block_on(async move {
                let connection = zbus::connection::Builder::address(server_address.as_str())
                    .name("org.freedesktop.Notifications")
                    .serve_at("/org/freedesktop/Notifications", recorder)
                    .build()
                    .await
                    .unwrap();
                ready.send(()).unwrap();
                // Keep serving until the test process exits.
                std::future::pending::<()>().await;
                drop(connection);
            });
        });
        is_ready
            .recv_timeout(crate::common::TIMEOUT)
            .expect("notification server didn't start");

        Self {
            daemon,
            _dir: dir,
            address,
            calls,
        }
    }

    pub fn notifications(&self) -> Vec<Notification> {
        self.calls.lock().unwrap().clone()
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

fn store_on(bus: &Bus, config: &str) -> RealStore {
    let mut rs = RealStore::new();
    rs.sb.set_dbus_address(&bus.address);
    rs.sb.config(config);
    rs.insert("bank", "hunter2\n");
    rs
}

#[test]
#[ignore = "e2e: run `make e2e`"]
fn success_notification_when_enabled() {
    let bus = Bus::start();
    let rs = store_on(&bus, "notify = true\n");
    assert!(rs.sb.helper("copy-password", "bank").status.success());
    assert_eq!(
        bus.notifications(),
        [Notification {
            app_name: "pop-launcher-pass".into(),
            icon: "dialog-password-symbolic".into(),
            summary: "Pass".into(),
            body: "Copied password for bank".into(),
        }]
    );
}

#[test]
#[ignore = "e2e: run `make e2e`"]
fn no_success_notification_by_default() {
    let bus = Bus::start();
    let rs = store_on(&bus, "");
    assert!(rs.sb.helper("copy-password", "bank").status.success());
    assert_eq!(bus.notifications(), []);
}

#[test]
#[ignore = "e2e: run `make e2e`"]
fn errors_always_notify() {
    let bus = Bus::start();
    let rs = store_on(&bus, "");
    let out = rs.sb.helper("copy-password", "missing");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        bus.notifications(),
        [Notification {
            app_name: "pop-launcher-pass".into(),
            icon: "dialog-error-symbolic".into(),
            summary: "Pass: action failed".into(),
            body: "pass could not copy the password for missing".into(),
        }]
    );
}
