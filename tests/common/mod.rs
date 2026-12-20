//! Fixtures shared by the integration and e2e suites.
//!
//! A [`Sandbox`] is one temp dir holding everything the binary could touch:
//! the store, config, state (log), data and home directories, plus a `bin/`
//! that is put first on `PATH` for fake tools. Every process it starts gets
//! all of those via the environment, and an unreachable D-Bus address unless
//! a test provides a real one, so no test reads or writes the real user's
//! files, clipboard or desktop.

// Each test crate uses a different subset of these helpers.
#![allow(dead_code)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

/// The binary under test.
pub const BIN: &str = env!("CARGO_BIN_EXE_pop-launcher-pass");

/// Entry names that must reach `pass` as one literal argument.
pub const TRICKY_NAMES: &[&str] = &[
    "work/github.com",
    "-rf",
    "--clip",
    "-- --",
    "with space/and  two",
    "ünïcödé/ñame",
    "line\nbreak",
];

/// How long to wait for background helpers before failing a test.
pub const TIMEOUT: Duration = Duration::from_secs(15);

pub struct Sandbox {
    dir: tempfile::TempDir,
    dbus_address: String,
    extra_env: Vec<(String, std::ffi::OsString)>,
    removed_env: Vec<String>,
}

impl Sandbox {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for sub in ["store", "config", "state", "data", "home", "bin"] {
            fs::create_dir_all(dir.path().join(sub)).unwrap();
        }
        Self {
            dir,
            dbus_address: "unix:path=/nonexistent".into(),
            extra_env: Vec::new(),
            removed_env: Vec::new(),
        }
    }

    pub fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }

    pub fn store(&self) -> PathBuf {
        self.path("store")
    }

    /// Create empty entry files, e.g. `"work/github.com.gpg"`.
    pub fn add_files(&self, files: &[&str]) -> &Self {
        for file in files {
            let path = self.store().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"").unwrap();
        }
        self
    }

    /// Write `config.toml`.
    pub fn config(&self, toml: &str) -> &Self {
        let dir = self.path("config/pop-launcher-pass");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("config.toml"), toml).unwrap();
        self
    }

    pub fn log_path(&self) -> PathBuf {
        self.path("state/pop-launcher/pass.log")
    }

    /// The log file's contents, or `""` if there is none.
    pub fn log(&self) -> String {
        fs::read_to_string(self.log_path()).unwrap_or_default()
    }

    /// Pass `key=value` to every process started from this sandbox.
    pub fn set_env(&mut self, key: &str, value: impl Into<std::ffi::OsString>) {
        self.extra_env.push((key.into(), value.into()));
    }

    /// Don't pass `key` to processes started from this sandbox, even if the
    /// sandbox would normally set it (e.g. `WAYLAND_DISPLAY` for X11 tests).
    pub fn unset_env(&mut self, key: &str) {
        self.removed_env.push(key.into());
    }

    /// Use a real session bus (e2e) instead of the unreachable default.
    pub fn set_dbus_address(&mut self, address: &str) {
        self.dbus_address = address.into();
    }

    /// Install a fake password manager at `bin/fake-pass` that records its
    /// argv (NUL-separated) to `argv.bin`, then runs `body`. Returns its path,
    /// for `program = ...` in the config.
    pub fn fake_program(&self, body: &str) -> PathBuf {
        let program = self.path("bin/fake-pass");
        write_script(
            &program,
            &format!(
                "printf '%s\\0' \"$@\" > {:?}\n{body}\n",
                self.path("argv.bin")
            ),
        );
        program
    }

    /// The argv the fake program last received.
    pub fn argv(&self) -> Vec<String> {
        let raw = fs::read(self.path("argv.bin")).unwrap();
        raw.split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8(s.to_vec()).unwrap())
            .collect()
    }

    /// Install `wl-copy`/`wl-paste` shims. `wl-copy` records each event to
    /// `clipboard.log` and exits with `exit_code`; `wl-paste` prints the
    /// current content. Real `pass` uses both (it restores the previous
    /// clipboard after `PASSWORD_STORE_CLIP_TIME`).
    pub fn fake_clipboard(&self, exit_code: i32) -> &Self {
        let (log, current) = (self.path("clipboard.log"), self.path("clipboard.now"));
        write_script(
            &self.path("bin/wl-copy"),
            &format!(
                r#"case "$1" in
  -c|--clear) printf 'clear\0' >> {log:?}; : > {current:?} ;;
  *) content=$(cat; printf x); content=${{content%x}}
     printf 'copy:%s\0' "$content" >> {log:?}; printf '%s' "$content" > {current:?} ;;
esac
exit {exit_code}
"#
            ),
        );
        write_script(
            &self.path("bin/wl-paste"),
            &format!("cat {current:?} 2>/dev/null\n"),
        );
        self
    }

    /// Clipboard events so far: `"copy:<text>"` or `"clear"`.
    pub fn clipboard_events(&self) -> Vec<String> {
        let raw = fs::read(self.path("clipboard.log")).unwrap_or_default();
        raw.split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect()
    }

    /// A command for the binary with the sandboxed environment.
    pub fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let path = format!(
            "{}:{}",
            self.path("bin").display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let mut cmd = Command::new(program);
        cmd.env("PASSWORD_STORE_DIR", self.store())
            .env("XDG_CONFIG_HOME", self.path("config"))
            .env("XDG_STATE_HOME", self.path("state"))
            .env("XDG_DATA_HOME", self.path("data"))
            .env("HOME", self.path("home"))
            .env("PATH", path)
            .env("WAYLAND_DISPLAY", "fake-wayland")
            .env("DBUS_SESSION_BUS_ADDRESS", &self.dbus_address)
            .stdin(Stdio::null());
        cmd.envs(self.extra_env.iter().map(|(k, v)| (k, v)));
        for key in &self.removed_env {
            cmd.env_remove(key);
        }
        cmd
    }

    /// Run the `--run` helper to completion.
    pub fn helper(&self, verb: &str, entry: &str) -> Output {
        self.command(BIN)
            .args(["--run", verb, entry])
            .output()
            .unwrap()
    }

    /// Run the binary with `args`; returns its output.
    pub fn run_args(&self, args: &[&str]) -> Output {
        self.command(BIN).args(args).output().unwrap()
    }

    /// Start the plugin for an interactive session.
    pub fn plugin(&self) -> PluginProcess {
        PluginProcess::spawn(self.command(BIN))
    }

    /// Feed `input` to a fresh plugin and collect everything it says.
    /// Returns the parsed stdout lines and stderr.
    pub fn session(&self, input: &str) -> (Vec<Value>, String) {
        let mut child = self
            .command(BIN)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let lines = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(parse_line)
            .collect();
        (lines, String::from_utf8_lossy(&output.stderr).into_owned())
    }
}

/// A running plugin, driven one request at a time.
pub struct PluginProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl PluginProcess {
    pub fn spawn(mut cmd: Command) -> Self {
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = spawn_retrying(&mut cmd);
        let stdin = child.stdin.take();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdin,
            stdout,
        }
    }

    /// Send one request line, e.g. `{"Activate":0}`.
    pub fn send(&mut self, request: &str) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{request}").unwrap();
        stdin.flush().unwrap();
    }

    /// Read one response.
    pub fn read(&mut self) -> Value {
        let mut line = String::new();
        let n = self.stdout.read_line(&mut line).unwrap();
        assert!(n > 0, "plugin closed stdout");
        parse_line(&line)
    }

    /// Search and return the result names, up to `Finished`.
    pub fn search(&mut self, query: &str) -> Vec<String> {
        self.send(&serde_json::json!({ "Search": query }).to_string());
        let mut names = Vec::new();
        loop {
            let response = self.read();
            if response == "Finished" {
                return names;
            }
            names.push(response["Append"]["name"].as_str().unwrap().to_owned());
        }
    }

    /// Send `Exit`, close stdin and wait for the process.
    pub fn exit(mut self) -> ExitStatus {
        self.send("\"Exit\"");
        drop(self.stdin.take());
        self.child.wait().unwrap()
    }
}

/// Spawn `cmd`, retrying while the executable is "busy".
///
/// Executing a file just written by this process can fail with `ETXTBSY`:
/// while it was open for writing, another test thread may have forked, and
/// that child holds the write descriptor until it calls `exec`
/// (rust-lang/rust#114554). The window is short, so a few retries suffice.
pub fn spawn_retrying(cmd: &mut Command) -> Child {
    let mut attempts = 0;
    loop {
        match cmd.spawn() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && attempts < 50 => {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            result => return result.unwrap(),
        }
    }
}

/// Parse one stdout line, failing loudly if it isn't JSON.
pub fn parse_line(line: &str) -> Value {
    serde_json::from_str(line).unwrap_or_else(|e| panic!("non-JSON stdout line {line:?}: {e}"))
}

/// Parse a list of JSON literals, for comparing whole sessions.
pub fn json(lines: &[&str]) -> Vec<Value> {
    lines
        .iter()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}

/// The `name` of each `Append` response.
pub fn names(responses: &[Value]) -> Vec<&str> {
    responses
        .iter()
        .filter_map(|r| r["Append"]["name"].as_str())
        .collect()
}

pub fn write_script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Poll `check` until it returns `Some`, or fail after [`TIMEOUT`].
pub fn wait_for<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}
