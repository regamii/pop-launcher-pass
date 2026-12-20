//! Fixtures for the suites that use real tools (`tests/e2e`, `tests/system`):
//! a real `pass` store with GPG keys, a private D-Bus session with a
//! recording notification server, and a driver for the real pop-launcher.
//!
//! Included via `#[path]` next to `common/mod.rs`; the integration suite
//! doesn't use it.

// Each suite uses a different subset.
#![allow(dead_code)]

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::Value;
use zbus::OwnedVariant;

use crate::common::{BIN, Sandbox, TIMEOUT};

/// Fail clearly when a required tool isn't on `PATH`.
pub fn require_tools(tools: &[&str]) {
    let path = std::env::var_os("PATH").unwrap_or_default();
    for tool in tools {
        let found = std::env::split_paths(&path).any(|dir| dir.join(tool).is_file());
        assert!(
            found,
            "this suite needs `{tool}` on PATH; run `nix develop .#e2e -c make e2e`"
        );
    }
}

/// Run `cmd` (stdin closed), assert success, return stdout.
pub fn ok(cmd: &mut Command) -> String {
    let out = cmd.stdin(Stdio::null()).output().unwrap();
    assert!(out.status.success(), "{cmd:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

/// How to set up a [`RealStore`].
pub struct RealStoreBuilder {
    passphrase: Option<String>,
    pinentry: Option<PathBuf>,
    clipboard_shim: bool,
}

impl RealStoreBuilder {
    /// Protect the key with `passphrase` (default: no passphrase).
    pub fn passphrase(mut self, passphrase: &str) -> Self {
        self.passphrase = Some(passphrase.into());
        self
    }

    /// Make gpg-agent ask this pinentry program for passphrases.
    pub fn pinentry(mut self, program: &Path) -> Self {
        self.pinentry = Some(program.into());
        self
    }

    /// Don't install the recording clipboard shims; the test provides a
    /// real clipboard (compositor or X server) instead.
    pub fn real_clipboard(mut self) -> Self {
        self.clipboard_shim = false;
        self
    }

    pub fn build(self) -> RealStore {
        require_tools(&["pass", "gpg", "gpgconf"]);
        let mut sb = Sandbox::new();
        // Short path: gpg-agent's socket path has a length limit.
        let gnupg = tempfile::Builder::new()
            .prefix("gpg")
            .tempdir_in("/tmp")
            .unwrap();
        fs::set_permissions(gnupg.path(), fs::Permissions::from_mode(0o700)).unwrap();
        if let Some(program) = &self.pinentry {
            fs::write(
                gnupg.path().join("gpg-agent.conf"),
                format!("pinentry-program {}\n", program.display()),
            )
            .unwrap();
        }
        sb.set_env("GNUPGHOME", gnupg.path());
        // pass restores the previous clipboard after this many seconds.
        sb.set_env("PASSWORD_STORE_CLIP_TIME", "1");
        if self.clipboard_shim {
            sb.fake_clipboard(0);
        }
        let mut store = RealStore {
            sb,
            gnupg,
            fingerprint: String::new(),
        };
        store.fingerprint = store.add_key(
            "pop-launcher-pass e2e <e2e@example.invalid>",
            self.passphrase.as_deref().unwrap_or(""),
        );
        ok(store.sb.command("pass").args(["init", &store.fingerprint]));
        store
    }
}

/// A [`Sandbox`] whose store is initialised by real `pass` with a fresh GPG
/// key. By default the key has no passphrase and the clipboard is the
/// recording shim.
pub struct RealStore {
    pub sb: Sandbox,
    gnupg: tempfile::TempDir,
    pub fingerprint: String,
}

impl RealStore {
    pub fn new() -> Self {
        Self::builder().build()
    }

    pub fn builder() -> RealStoreBuilder {
        RealStoreBuilder {
            passphrase: None,
            pinentry: None,
            clipboard_shim: true,
        }
    }

    /// Generate a key for `uid` (loopback, so no pinentry is involved) and
    /// return its fingerprint.
    pub fn add_key(&self, uid: &str, passphrase: &str) -> String {
        ok(self.sb.command("gpg").args([
            "--batch",
            "--pinentry-mode",
            "loopback",
            "--passphrase",
            passphrase,
            "--quick-gen-key",
            uid,
            "default",
            "default",
            "never",
        ]));
        let keys = ok(self
            .sb
            .command("gpg")
            .args(["--with-colons", "--list-secret-keys", uid]));
        keys.lines()
            .find_map(|l| l.strip_prefix("fpr:"))
            .and_then(|l| l.split(':').nth(8))
            .unwrap()
            .to_owned()
    }

    /// `pass insert -m <name>` with `contents`.
    pub fn insert(&self, name: &str, contents: &str) {
        let mut child = self
            .sb
            .command("pass")
            .args(["insert", "--multiline", "--", name])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(contents.as_bytes())
            .unwrap();
        assert!(child.wait().unwrap().success(), "insert {name:?}");
    }

    /// `pass show <name>`.
    pub fn show(&self, name: &str) -> String {
        ok(self.sb.command("pass").args(["show", "--", name]))
    }

    /// The text of every `copy` event of the clipboard shim, in order.
    pub fn copies(&self) -> Vec<String> {
        self.sb
            .clipboard_events()
            .into_iter()
            .filter_map(|e| e.strip_prefix("copy:").map(str::to_owned))
            .collect()
    }
}

impl Drop for RealStore {
    fn drop(&mut self) {
        let _ = Command::new("gpgconf")
            .args(["--kill", "gpg-agent"])
            .env("GNUPGHOME", self.gnupg.path())
            .status();
    }
}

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
        // Our own minimal config rather than `--session`: the stock session
        // config includes the host's /etc/dbus-1 files, which differ between
        // distros (Ubuntu's adds listen addresses and AppArmor rules), so the
        // bus would behave differently on CI than on a developer machine.
        let config = dir.path().join("bus.conf");
        fs::write(
            &config,
            format!(
                r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path={}</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#,
                dir.path().join("bus").display()
            ),
        )
        .unwrap();
        let mut daemon = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--nopidfile", "--print-address=1"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(daemon.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        // A daemon may print several `;`-separated addresses; any one works.
        let address = line.trim().split(';').next().unwrap_or("").to_owned();
        if address.is_empty() {
            let mut stderr = String::new();
            let _ = daemon.stderr.take().unwrap().read_to_string(&mut stderr);
            panic!(
                "dbus-daemon didn't start ({:?}): {stderr}",
                daemon.wait().unwrap()
            );
        }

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

/// The real pop-launcher service on stdio. Responses are read on a thread,
/// so a silent launcher fails the test after a timeout instead of hanging.
pub struct Launcher {
    child: Child,
    stdin: ChildStdin,
    responses: mpsc::Receiver<Value>,
}

impl Launcher {
    /// Where pop-launcher looks for user plugins. It reads
    /// `$HOME/.local/share` and ignores `XDG_DATA_HOME`.
    pub fn plugin_dir(sb: &Sandbox) -> PathBuf {
        sb.path("home/.local/share/pop-launcher/plugins/pass")
    }

    /// Install the plugin by copying the binary and `plugin.ron`.
    pub fn install_plugin(sb: &Sandbox) {
        let dir = Self::plugin_dir(sb);
        fs::create_dir_all(&dir).unwrap();
        fs::copy(BIN, dir.join("pop-launcher-pass")).unwrap();
        fs::copy(
            concat!(env!("CARGO_MANIFEST_DIR"), "/plugin.ron"),
            dir.join("plugin.ron"),
        )
        .unwrap();
    }

    /// Install the plugin, then start pop-launcher.
    pub fn start(sb: &Sandbox) -> Self {
        Self::install_plugin(sb);
        Self::spawn(sb)
    }

    /// Start pop-launcher with whatever the test installed.
    pub fn spawn(sb: &Sandbox) -> Self {
        require_tools(&["pop-launcher"]);
        let mut cmd = sb.command("pop-launcher");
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

    pub fn send(&mut self, request: &str) {
        writeln!(self.stdin, "{request}").unwrap();
        self.stdin.flush().unwrap();
    }

    /// The next response matching `want`, skipping others.
    pub fn expect(&self, what: &str, want: impl Fn(&Value) -> bool) -> Value {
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

    /// Search and return the first non-empty result list.
    pub fn search(&mut self, query: &str) -> Vec<Value> {
        self.send(&serde_json::json!({ "Search": query }).to_string());
        let update = self.expect(&format!("results for {query:?}"), |r| {
            r["Update"]
                .as_array()
                .is_some_and(|results| !results.is_empty())
        });
        update["Update"].as_array().unwrap().clone()
    }

    /// Search, then collect every result pop-launcher sends within `settle`
    /// (for asserting that something does *not* show up).
    pub fn results_within(&mut self, query: &str, settle: Duration) -> Vec<Value> {
        self.send(&serde_json::json!({ "Search": query }).to_string());
        let deadline = Instant::now() + settle;
        let mut results = Vec::new();
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match self.responses.recv_timeout(left) {
                Ok(response) => {
                    if let Some(update) = response["Update"].as_array() {
                        results.extend(update.iter().cloned());
                    }
                }
                Err(_) => break,
            }
        }
        results
    }
}

impl Drop for Launcher {
    fn drop(&mut self) {
        let _ = writeln!(self.stdin, "\"Exit\"");
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
