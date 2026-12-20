//! Passphrase-protected keys, the way most people use `pass`. gpg-agent asks
//! a scripted pinentry, which answers (or cancels) and records each call.

use std::fs;
use std::path::PathBuf;

use crate::common::write_script;
use crate::real::{Bus, Notification, RealStore};

const PASSPHRASE: &str = "correct horse battery staple";

/// A pinentry program speaking just enough of the Assuan protocol: `OK` to
/// everything, the configured passphrase for `GETPIN` (or a cancellation).
/// Its behaviour lives in files, so a test can change it between calls.
struct ScriptedPinentry {
    dir: tempfile::TempDir,
    program: PathBuf,
}

impl ScriptedPinentry {
    fn answering(passphrase: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        let program = path("pinentry");
        write_script(
            &program,
            &format!(
                r#"printf 'call\n' >> {log:?}
echo "OK scripted pinentry ready"
while IFS= read -r line; do
  case "$line" in
    GETPIN*)
      if [ "$(cat {mode:?})" = cancel ]; then
        echo "ERR 83886179 Operation cancelled <Pinentry>"
      else
        printf 'D %s\n' "$(cat {passphrase:?})"
        echo OK
      fi ;;
    BYE*) echo OK; exit 0 ;;
    *) echo OK ;;
  esac
done
"#,
                log = path("calls"),
                mode = path("mode"),
                passphrase = path("passphrase"),
            ),
        );
        fs::write(path("mode"), "answer").unwrap();
        fs::write(path("passphrase"), passphrase).unwrap();
        Self { dir, program }
    }

    fn cancel(&self) {
        fs::write(self.dir.path().join("mode"), "cancel").unwrap();
    }

    /// How often gpg-agent started the pinentry.
    fn calls(&self) -> usize {
        fs::read_to_string(self.dir.path().join("calls"))
            .unwrap_or_default()
            .lines()
            .count()
    }
}

fn store(pinentry: &ScriptedPinentry) -> RealStore {
    let rs = RealStore::builder()
        .passphrase(PASSPHRASE)
        .pinentry(&pinentry.program)
        .build();
    rs.insert("bank", "hunter2\n");
    rs
}

fn copy_failure_notification() -> Notification {
    Notification {
        app_name: "pop-launcher-pass".into(),
        icon: "dialog-error-symbolic".into(),
        summary: "Pass: action failed".into(),
        body: "pass could not copy the password for bank".into(),
    }
}

/// Gap: every other test uses a key without a passphrase, so the pinentry
/// path (gpg-agent prompting while our helper has no terminal) never ran.
#[test]
#[ignore = "system: run `make e2e`"]
fn correct_passphrase_copies_after_one_prompt() {
    let pinentry = ScriptedPinentry::answering(PASSPHRASE);
    let rs = store(&pinentry);

    let out = rs.sb.helper("copy-password", "bank");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(rs.copies().first().map(String::as_str), Some("hunter2"));
    assert_eq!(pinentry.calls(), 1);
}

/// Gap: separate helper processes must share gpg-agent's passphrase cache,
/// so users aren't prompted on every copy.
#[test]
#[ignore = "system: run `make e2e`"]
fn later_copies_use_the_agent_cache() {
    let pinentry = ScriptedPinentry::answering(PASSPHRASE);
    let rs = store(&pinentry);

    for _ in 0..3 {
        assert!(rs.sb.helper("copy-password", "bank").status.success());
    }
    assert_eq!(pinentry.calls(), 1, "prompted again despite the cache");
}

/// Gap: a wrong passphrase must fail visibly, leaving the clipboard alone.
#[test]
#[ignore = "system: run `make e2e`"]
fn wrong_passphrase_fails_with_a_notification() {
    let bus = Bus::start();
    let pinentry = ScriptedPinentry::answering("not the passphrase");
    let mut rs = store(&pinentry);
    rs.sb.set_dbus_address(&bus.address);

    let out = rs.sb.helper("copy-password", "bank");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(pinentry.calls() >= 1);
    assert_eq!(rs.copies(), Vec::<String>::new());
    assert_eq!(bus.notifications(), [copy_failure_notification()]);
}

/// Gap: dismissing the passphrase prompt must fail the same way.
#[test]
#[ignore = "system: run `make e2e`"]
fn cancelled_prompt_fails_with_a_notification() {
    let bus = Bus::start();
    let pinentry = ScriptedPinentry::answering(PASSPHRASE);
    pinentry.cancel();
    let mut rs = store(&pinentry);
    rs.sb.set_dbus_address(&bus.address);

    let out = rs.sb.helper("copy-password", "bank");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(pinentry.calls(), 1);
    assert_eq!(rs.copies(), Vec::<String>::new());
    assert_eq!(bus.notifications(), [copy_failure_notification()]);
}
