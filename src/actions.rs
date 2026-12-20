//! Side effects: running the password manager, copying to the clipboard,
//! notifications.
//!
//! The plugin never runs an action itself. [`dispatch`] hands it to a
//! detached copy of this binary (`pop-launcher-pass --run <verb> <entry>`),
//! which runs it to completion and notifies. pop-launcher stops the plugin as
//! soon as the launcher closes, so anything still running inside the plugin
//! process (like waiting to send a notification) would be cut off.
//!
//! Every child process gets null stdio so nothing can leak onto the plugin's
//! stdout, which is reserved for the JSON IPC stream.

use std::env;
use std::fmt;
use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::thread;

use crate::config::Config;
use crate::notify::{self, Kind};
use zeroize::Zeroizing;

/// Length used for `generate`.
pub const GENERATED_LENGTH: u32 = 24;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    CopyPassword(String),
    CopyOtp(String),
    CopyLogin(String),
    Generate(String),
}

impl Action {
    /// `(verb, argument)` for the `--run` helper command line.
    #[must_use]
    pub fn to_args(&self) -> (&'static str, &str) {
        match self {
            Action::CopyPassword(e) => ("copy-password", e),
            Action::CopyOtp(e) => ("copy-otp", e),
            Action::CopyLogin(e) => ("copy-login", e),
            Action::Generate(p) => ("generate", p),
        }
    }

    /// Inverse of [`Action::to_args`].
    #[must_use]
    pub fn from_args(verb: &str, arg: &str) -> Option<Self> {
        let arg = arg.to_owned();
        Some(match verb {
            "copy-password" => Action::CopyPassword(arg),
            "copy-otp" => Action::CopyOtp(arg),
            "copy-login" => Action::CopyLogin(arg),
            "generate" => Action::Generate(arg),
            _ => return None,
        })
    }
}

/// Called by the plugin: run `action` in a detached helper process, in its own
/// process group so it outlives the plugin. Returns immediately.
pub fn dispatch(action: &Action) {
    let (verb, arg) = action.to_args();
    let mut cmd = Command::new(helper_executable());
    cmd.args(["--run", verb, arg])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    match cmd.spawn() {
        // Reap the helper if the plugin is still alive when it finishes.
        Ok(mut child) => {
            thread::spawn(move || child.wait());
        }
        Err(e) => {
            crate::log!("failed to start helper: {e}");
            // Off the IPC loop: a slow notification daemon must not stall
            // the launcher.
            thread::spawn(move || {
                notify::show(Kind::Error, &format!("Failed to start helper: {e}"));
            });
        }
    }
}

/// The binary to run as the helper: this very process image.
///
/// `/proc/self/exe` keeps working after the file on disk was replaced or
/// deleted (as `make install` does while a plugin is running), whereas
/// `current_exe()` would then return a path ending in ` (deleted)`.
fn helper_executable() -> PathBuf {
    helper_executable_via(Path::new("/proc/self/exe"))
}

fn helper_executable_via(proc_exe: &Path) -> PathBuf {
    if proc_exe.exists() {
        proc_exe.to_path_buf()
    } else {
        env::current_exe().unwrap_or_else(|_| "pop-launcher-pass".into())
    }
}

/// Why an action failed. `Display` is the message shown to the user (as a
/// notification) and written to the log.
#[derive(Debug)]
pub enum ActionError {
    /// A program could not be started, waited for, or read from.
    Io {
        program: String,
        doing: &'static str,
        source: io::Error,
    },
    /// The password manager ran but reported failure.
    Failed {
        program: String,
        what: Failure,
        entry: String,
    },
    /// The decrypted entry is not UTF-8, so no username can be read from it.
    NotUtf8 { entry: String },
    /// The decrypted entry has no username line.
    NoUsername { entry: String },
    /// `generate` was asked for an entry that already exists.
    AlreadyExists { entry: String },
    /// The clipboard tool exited unsuccessfully.
    Clipboard { program: String, status: ExitStatus },
}

/// Which password-manager operation failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    CopyPassword,
    CopyOtp,
    Generate,
    Decrypt,
}

impl fmt::Display for ActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io {
                program,
                doing,
                source,
            } => write!(f, "Failed to {doing} {program}: {source}"),
            Self::Failed {
                program,
                what,
                entry,
            } => match what {
                Failure::CopyPassword => {
                    write!(f, "{program} could not copy the password for {entry}")
                }
                Failure::CopyOtp => write!(
                    f,
                    "{program} could not copy an OTP code for {entry} (is OTP support installed?)"
                ),
                Failure::Generate => {
                    write!(f, "{program} could not generate a password for {entry}")
                }
                Failure::Decrypt => write!(f, "{program} could not decrypt {entry}"),
            },
            Self::NotUtf8 { entry } => {
                write!(f, "The decrypted text of {entry} is not valid UTF-8")
            }
            Self::NoUsername { entry } => write!(f, "No username found in {entry}"),
            Self::AlreadyExists { entry } => {
                write!(f, "{entry} already exists; not overwriting it")
            }
            Self::Clipboard { program, status } => write!(f, "{program} exited with {status}"),
        }
    }
}

impl std::error::Error for ActionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Helper side: run `action` to completion and return the success message.
///
/// # Errors
///
/// An [`ActionError`] when the password manager or clipboard tool can't be
/// run or reports failure, or the entry has no usable username.
pub fn execute(action: &Action, config: &Config) -> Result<String, ActionError> {
    match action {
        Action::CopyPassword(entry) => {
            run(
                command(config, &["show", "--clip", "--", entry]),
                config,
                Failure::CopyPassword,
                entry,
            )?;
            Ok(format!("Copied password for {entry}"))
        }
        Action::CopyOtp(entry) => {
            run(
                command(config, &["otp", "code", "--clip", "--", entry]),
                config,
                Failure::CopyOtp,
                entry,
            )?;
            Ok(format!("Copied OTP code for {entry}"))
        }
        Action::CopyLogin(entry) => {
            copy_login(entry, config)?;
            Ok(format!("Copied username for {entry}"))
        }
        Action::Generate(path) => {
            // `pass generate` asks before overwriting, but answers "yes" itself
            // when stdin isn't a terminal, which it never is here. The search
            // already hid "Generate" for existing entries; check again right
            // before running, in case the entry appeared since (a sync, another
            // window). pass offers no atomic create, so a window of
            // milliseconds remains between this check and pass writing.
            if let Some(dir) = &config.store_dir
                && dir.join(format!("{path}{}", config.extension)).exists()
            {
                return Err(ActionError::AlreadyExists {
                    entry: path.clone(),
                });
            }
            let length = GENERATED_LENGTH.to_string();
            run(
                command(config, &["generate", "--clip", "--", path, &length]),
                config,
                Failure::Generate,
                path,
            )?;
            Ok(format!("Generated {path} and copied the password"))
        }
    }
}

/// A `Command` for the configured password manager with `args`.
fn command(config: &Config, args: &[&str]) -> Command {
    let mut cmd = Command::new(&config.program);
    cmd.args(args);
    cmd
}

fn io_error(program: &str, doing: &'static str) -> impl FnOnce(io::Error) -> ActionError {
    let program = program.to_owned();
    move |source| ActionError::Io {
        program,
        doing,
        source,
    }
}

/// Run `cmd` with null stdio and wait for it.
fn run(mut cmd: Command, config: &Config, what: Failure, entry: &str) -> Result<(), ActionError> {
    let name = config.program_name();
    let status = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(io_error(name, "run"))?;
    if status.success() {
        Ok(())
    } else {
        crate::log!("{:?} exited with {status}", cmd.get_program());
        Err(ActionError::Failed {
            program: name.to_owned(),
            what,
            entry: entry.to_owned(),
        })
    }
}

/// Room for a typical decrypted entry, reserved up front so the buffer holding
/// it doesn't get reallocated (which would leave unwiped copies behind).
const DECRYPTED_CAPACITY: usize = 64 * 1024;

fn copy_login(entry: &str, config: &Config) -> Result<(), ActionError> {
    let name = config.program_name();
    let mut child = command(config, &["show", "--", entry])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(io_error(name, "run"))?;
    // The decrypted entry includes the password: wiped when this is dropped,
    // on every return path.
    let mut decrypted = Zeroizing::new(Vec::with_capacity(DECRYPTED_CAPACITY));
    if let Some(mut stdout) = child.stdout.take() {
        stdout
            .read_to_end(&mut decrypted)
            .map_err(io_error(name, "read from"))?;
    }
    let status = child.wait().map_err(io_error(name, "run"))?;
    if !status.success() {
        return Err(ActionError::Failed {
            program: name.to_owned(),
            what: Failure::Decrypt,
            entry: entry.to_owned(),
        });
    }
    // Validated in place: no lossy copy of the secret.
    let text = std::str::from_utf8(&decrypted).map_err(|_| ActionError::NotUtf8 {
        entry: entry.to_owned(),
    })?;
    let login = parse_login(text).ok_or_else(|| ActionError::NoUsername {
        entry: entry.to_owned(),
    })?;
    copy_to_clipboard(login)
}

fn copy_to_clipboard(text: &str) -> Result<(), ActionError> {
    let mut cmd = if env::var_os("WAYLAND_DISPLAY").is_some() {
        Command::new("wl-copy")
    } else {
        let mut c = Command::new("xclip");
        c.args(["-selection", "clipboard"]);
        c
    };
    let program = cmd.get_program().to_string_lossy().into_owned();
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(io_error(&program, "run"))?;
    if let Some(mut stdin) = child.stdin.take() {
        // Dropped at the end of this block, closing the pipe so the tool
        // sees end of input.
        stdin
            .write_all(text.as_bytes())
            .map_err(io_error(&program, "write to"))?;
    }
    let status = child.wait().map_err(io_error(&program, "run"))?;
    if status.success() {
        Ok(())
    } else {
        Err(ActionError::Clipboard { program, status })
    }
}

/// Extract the username from a decrypted entry: the first
/// `login:` / `user:` / `username:` line (case-insensitive), otherwise line 2
/// if it looks like a bare value (non-empty, no `key: value` shape).
#[must_use]
pub fn parse_login(text: &str) -> Option<&str> {
    for line in text.lines().skip(1) {
        if let Some((key, value)) = line.split_once(':') {
            let key = key.trim();
            let value = value.trim();
            let is_login = ["login", "user", "username"]
                .iter()
                .any(|k| key.eq_ignore_ascii_case(k));
            if is_login && !value.is_empty() {
                return Some(value);
            }
        }
    }
    let second = text.lines().nth(1)?.trim();
    (!second.is_empty() && !second.contains(':')).then_some(second)
}

#[cfg(test)]
mod tests {
    use super::{Action, parse_login};

    #[test]
    fn helper_args_round_trip() {
        for a in [
            Action::CopyPassword("work/github.com".into()),
            Action::CopyOtp("x".into()),
            Action::CopyLogin("-tricky name".into()),
            Action::Generate("web/new".into()),
        ] {
            let (verb, arg) = a.to_args();
            assert_eq!(Action::from_args(verb, arg), Some(a.clone()));
        }
        assert_eq!(Action::from_args("rm", "x"), None);
    }

    #[test]
    fn finds_labelled_login() {
        assert_eq!(parse_login("s3cret\nurl: x\nlogin: alice\n"), Some("alice"));
        assert_eq!(parse_login("s3cret\nUsername:  bob \n"), Some("bob"));
        assert_eq!(parse_login("s3cret\nuser:carol"), Some("carol"));
    }

    #[test]
    fn falls_back_to_second_line() {
        assert_eq!(
            parse_login("s3cret\ndave@example.com\n"),
            Some("dave@example.com")
        );
    }

    #[test]
    fn never_returns_the_password_line() {
        // A password that happens to look like a login field is ignored.
        assert_eq!(parse_login("login: tricky\n"), None);
        assert_eq!(parse_login("s3cret"), None);
        assert_eq!(parse_login("s3cret\n\nlogin:\n"), None);
        assert_eq!(parse_login("s3cret\nurl: https://example.com\n"), None);
    }

    #[test]
    fn error_messages_and_sources() {
        use super::{ActionError, Failure};
        use std::error::Error;
        use std::os::unix::process::ExitStatusExt;
        use std::process::ExitStatus;

        let io = ActionError::Io {
            program: "pass".into(),
            doing: "run",
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "gone"),
        };
        assert_eq!(io.to_string(), "Failed to run pass: gone");
        assert!(io.source().is_some());

        let failed = |what| ActionError::Failed {
            program: "pass".into(),
            what,
            entry: "e".into(),
        };
        for (err, message) in [
            (
                failed(Failure::CopyPassword),
                "pass could not copy the password for e",
            ),
            (
                failed(Failure::CopyOtp),
                "pass could not copy an OTP code for e (is OTP support installed?)",
            ),
            (
                failed(Failure::Generate),
                "pass could not generate a password for e",
            ),
            (failed(Failure::Decrypt), "pass could not decrypt e"),
            (
                ActionError::NotUtf8 { entry: "e".into() },
                "The decrypted text of e is not valid UTF-8",
            ),
            (
                ActionError::NoUsername { entry: "e".into() },
                "No username found in e",
            ),
            (
                ActionError::AlreadyExists { entry: "e".into() },
                "e already exists; not overwriting it",
            ),
            (
                ActionError::Clipboard {
                    program: "wl-copy".into(),
                    status: ExitStatus::from_raw(1 << 8),
                },
                "wl-copy exited with exit status: 1",
            ),
        ] {
            assert_eq!(err.to_string(), message);
            assert!(err.source().is_none(), "{message}");
        }
    }

    #[test]
    fn helper_executable_prefers_proc_self_exe() {
        use std::path::Path;
        let proc_exe = Path::new("/proc/self/exe");
        assert_eq!(super::helper_executable_via(proc_exe), proc_exe);
        // Without /proc (other platforms, restricted sandboxes) it falls back
        // to the current executable's path.
        assert_eq!(
            super::helper_executable_via(Path::new("/nonexistent/proc/self/exe")),
            std::env::current_exe().unwrap()
        );
    }

    mod props {
        use super::super::parse_login;
        use proptest::prelude::*;

        proptest! {
            /// Line 1 is the password; the username must come from the rest.
            #[test]
            fn login_never_comes_from_the_password_line(
                first in "[^\n]{0,30}",
                rest in "([^\n]{0,20}\n){0,5}[^\n]{0,20}",
            ) {
                let text = format!("{first}\n{rest}");
                if let Some(login) = parse_login(&text) {
                    prop_assert!(rest.contains(login), "{:?} not after line 1", login);
                }
            }
        }
    }
}
