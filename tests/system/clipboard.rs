//! Real clipboards. Every other test records clipboard writes with a shim;
//! these use a headless Wayland compositor (sway) and an X server (Xvfb), and
//! read the result back with the real paste tools.

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use crate::common::{Sandbox, TIMEOUT, wait_for};
use crate::real::{RealStore, require_tools};

/// A headless sway with its own runtime directory.
pub(crate) struct Compositor {
    child: Child,
    runtime: tempfile::TempDir,
    display: String,
}

impl Compositor {
    pub(crate) fn start() -> Self {
        require_tools(&["sway", "wl-copy", "wl-paste", "kill"]);
        let runtime = tempfile::Builder::new()
            .prefix("wl")
            .tempdir_in("/tmp")
            .unwrap();
        fs::set_permissions(runtime.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let config = runtime.path().join("sway.conf");
        // No Xwayland: nothing here needs X apps, and starting it can stall
        // sway's startup where X display numbers are scarce (CI runners).
        fs::write(
            &config,
            "output HEADLESS-1 resolution 640x480\nxwayland disable\n",
        )
        .unwrap();
        let log_path = runtime.path().join("sway.log");
        let log = fs::File::create(&log_path).unwrap();
        let mut child = Command::new("sway")
            .arg("-c")
            .arg(&config)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", runtime.path())
            .env("XDG_RUNTIME_DIR", runtime.path())
            .env("WLR_BACKENDS", "headless")
            .env("WLR_RENDERER", "pixman")
            .env("WLR_LIBINPUT_NO_DEVICES", "1")
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            // Its own process group, so Drop can stop sway together with any
            // wrapper or helper processes it runs under.
            .process_group(0)
            .spawn()
            .unwrap();

        let deadline = Instant::now() + TIMEOUT;
        let display = loop {
            let socket = fs::read_dir(runtime.path())
                .unwrap()
                .filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                // The socket is `wayland-N`; skip its `wayland-N.lock`.
                .find(|name| {
                    name.strip_prefix("wayland-")
                        .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
                });
            if let Some(socket) = socket {
                break socket;
            }
            let exited = child.try_wait().unwrap();
            if exited.is_some() || Instant::now() > deadline {
                let log = fs::read_to_string(&log_path).unwrap_or_default();
                let tail: Vec<&str> = log.lines().rev().take(30).collect();
                kill_group(&child);
                panic!(
                    "sway didn't start (exit: {exited:?}); last log lines:\n{}",
                    tail.into_iter().rev().collect::<Vec<_>>().join("\n")
                );
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        Self {
            child,
            runtime,
            display,
        }
    }

    /// Point everything the sandbox starts at this compositor.
    pub(crate) fn apply(&self, sb: &mut Sandbox) {
        sb.set_env("WAYLAND_DISPLAY", &self.display);
        sb.set_env("XDG_RUNTIME_DIR", self.runtime.path());
    }

    fn tool(&self, program: &str) -> Command {
        let mut cmd = Command::new(program);
        cmd.env("WAYLAND_DISPLAY", &self.display)
            .env("XDG_RUNTIME_DIR", self.runtime.path())
            .stdin(Stdio::null());
        cmd
    }

    /// Put `text` on the clipboard with the real `wl-copy`. It forks a
    /// process that serves the clipboard; null stdio keeps it from holding
    /// the test's pipes.
    fn copy(&self, text: &str) {
        let mut child = self
            .tool("wl-copy")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
        assert!(child.wait().unwrap().success());
    }

    /// The clipboard's content per the real `wl-paste`, if any.
    pub(crate) fn paste(&self) -> Option<String> {
        let out = self
            .tool("wl-paste")
            .arg("--no-newline")
            .stderr(Stdio::null())
            .output()
            .unwrap();
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

impl Drop for Compositor {
    fn drop(&mut self) {
        kill_group(&self.child);
        let _ = self.child.wait();
    }
}

/// SIGKILL `child`'s whole process group (it was started as the group's
/// leader). Plain `Child::kill` would only stop a wrapper and leave the real
/// compositor running. Clipboard servers exit once their compositor is gone.
fn kill_group(child: &Child) {
    let _ = Command::new("kill")
        .args(["-KILL", "--", &format!("-{}", child.id())])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// An Xvfb server on a display number no other test uses.
struct XServer {
    child: Child,
    display: String,
}

impl XServer {
    fn start() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        require_tools(&["Xvfb", "xclip"]);
        let base = 100 + std::process::id() % 400;
        let number = loop {
            let n = base + NEXT.fetch_add(1, Ordering::Relaxed);
            if !Path::new(&format!("/tmp/.X{n}-lock")).exists() {
                break n;
            }
        };
        let child = Command::new("Xvfb")
            .arg(format!(":{number}"))
            .args(["-nolisten", "tcp"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        wait_for("Xvfb's socket", || {
            Path::new(&format!("/tmp/.X11-unix/X{number}"))
                .exists()
                .then_some(())
        });
        Self {
            child,
            display: format!(":{number}"),
        }
    }

    /// Point everything the sandbox starts at this X server, and away from
    /// Wayland, so both `pass` and the plugin take their X11 path.
    fn apply(&self, sb: &mut Sandbox) {
        sb.set_env("DISPLAY", &self.display);
        sb.unset_env("WAYLAND_DISPLAY");
    }

    fn paste(&self) -> Option<String> {
        let out = Command::new("xclip")
            .args(["-o", "-selection", "clipboard"])
            .env("DISPLAY", &self.display)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .unwrap();
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

impl Drop for XServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn store_with_bank() -> RealStore {
    let rs = RealStore::builder().real_clipboard().build();
    rs.insert("bank", "hunter2\nlogin: alice\n");
    rs
}

/// Gap: no test sees a real clipboard. The password must be pasteable from a
/// real Wayland clipboard, and after `PASSWORD_STORE_CLIP_TIME` `pass` must
/// restore what was there before (the shim test could only see an empty one).
#[test]
#[ignore = "system: run `make e2e`"]
fn wayland_password_reaches_the_clipboard_and_the_old_content_returns() {
    let wayland = Compositor::start();
    let mut rs = store_with_bank();
    wayland.apply(&mut rs.sb);
    wayland.copy("before");

    let out = rs.sb.helper("copy-password", "bank");
    assert!(out.status.success(), "{out:?}");
    wait_for("the password on the clipboard", || {
        (wayland.paste().as_deref() == Some("hunter2")).then_some(())
    });
    wait_for("the old clipboard content back", || {
        (wayland.paste().as_deref() == Some("before")).then_some(())
    });
}

/// Gap: our own clipboard code (Copy username) against a real `wl-copy`.
#[test]
#[ignore = "system: run `make e2e`"]
fn wayland_username_reaches_the_clipboard() {
    let wayland = Compositor::start();
    let mut rs = store_with_bank();
    wayland.apply(&mut rs.sb);

    let out = rs.sb.helper("copy-login", "bank");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(wayland.paste().as_deref(), Some("alice"));
}

/// Gap: the X11 path of `pass --clip` (xclip) has never run.
#[test]
#[ignore = "system: run `make e2e`"]
fn x11_password_reaches_the_clipboard() {
    let x = XServer::start();
    let mut rs = store_with_bank();
    x.apply(&mut rs.sb);

    let out = rs.sb.helper("copy-password", "bank");
    assert!(out.status.success(), "{out:?}");
    wait_for("the password on the X clipboard", || {
        (x.paste().as_deref() == Some("hunter2")).then_some(())
    });
}

/// Gap: our xclip fallback for usernames was only checked against a fake
/// xclip; this needs a real X server to own the selection.
#[test]
#[ignore = "system: run `make e2e`"]
fn x11_username_reaches_the_clipboard() {
    let x = XServer::start();
    let mut rs = store_with_bank();
    x.apply(&mut rs.sb);

    let out = rs.sb.helper("copy-login", "bank");
    assert!(out.status.success(), "{out:?}");
    wait_for("the username on the X clipboard", || {
        (x.paste().as_deref() == Some("alice")).then_some(())
    });
}
