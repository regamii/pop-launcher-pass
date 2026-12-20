//! Desktop notifications over D-Bus (org.freedesktop.Notifications).
//!
//! Failures (no session bus, no notification daemon) are logged to stderr and
//! otherwise ignored: a missing notification must never break an action.

use notify_rust::{Notification, Urgency};

const APP_NAME: &str = "pop-launcher-pass";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Success,
    Error,
}

/// Show a notification, blocking until the notification server accepts it.
pub fn show(kind: Kind, body: &str) {
    if let Err(e) = build(kind, body).show() {
        crate::log!("could not show notification: {e}");
    }
}

fn build(kind: Kind, body: &str) -> Notification {
    let (summary, icon) = match kind {
        Kind::Success => ("Pass", "dialog-password-symbolic"),
        Kind::Error => ("Pass: action failed", "dialog-error-symbolic"),
    };
    let mut n = Notification::new();
    n.appname(APP_NAME)
        .summary(summary)
        .body(body)
        .icon(icon)
        // Critical would keep errors on screen until dismissed.
        .urgency(Urgency::Normal);
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_success_notification() {
        let n = build(Kind::Success, "Copied password for work/github.com");
        assert_eq!(n.appname, APP_NAME);
        assert_eq!(n.summary, "Pass");
        assert_eq!(n.body, "Copied password for work/github.com");
        assert_eq!(n.icon, "dialog-password-symbolic");
    }

    #[test]
    fn builds_error_notification() {
        let n = build(Kind::Error, "pass could not decrypt bank");
        assert_eq!(n.appname, APP_NAME);
        assert_eq!(n.summary, "Pass: action failed");
        assert_eq!(n.body, "pass could not decrypt bank");
        assert_eq!(n.icon, "dialog-error-symbolic");
    }
}
