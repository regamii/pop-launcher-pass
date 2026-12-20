//! Notifications over a real (private) D-Bus session, recorded by a fake
//! `org.freedesktop.Notifications` server.

use crate::real::{Bus, Notification, RealStore};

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
