//! Diagnostics for the [`log!`](crate::log) macro.
//!
//! Lines go to stderr when it is a terminal (running the binary by hand).
//! Inside the launcher stderr is a pipe that nobody may drain; writing to it
//! could eventually block the plugin, so it is skipped there.
//!
//! When `log = true` is set in the config, lines also go to
//! `$XDG_STATE_HOME/pop-launcher/pass.log` (default
//! `~/.local/state/pop-launcher/pass.log`), next to the logs of
//! pop-launcher's built-in plugins. The file is created owner-only (0600), and
//! any directories created for it are 0700. Never to stdout: that is reserved
//! for the JSON IPC stream.

use std::ffi::OsString;
use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io::{IsTerminal, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// The log file is truncated when it grows past this size.
const MAX_LOG_BYTES: u64 = 1024 * 1024;

/// Opened on first use; a failure is kept (with its reason) for the rest of
/// the process, which is short-lived anyway.
static LOG_FILE: OnceLock<Result<Mutex<File>, String>> = OnceLock::new();

/// Whether lines also go to the log file. Off until the config says otherwise.
static FILE_ENABLED: AtomicBool = AtomicBool::new(false);

/// Turn writing to the log file on or off (the `log` config key).
pub fn set_file_enabled(enabled: bool) {
    FILE_ENABLED.store(enabled, Ordering::Relaxed);
}

/// Write one log line. Logging must never fail an action, so errors are
/// ignored.
pub fn write(args: fmt::Arguments) {
    let stderr = std::io::stderr();
    write_console(&mut stderr.lock(), stderr.is_terminal(), args);
    if !FILE_ENABLED.load(Ordering::Relaxed) {
        return;
    }
    if let Ok(file) = LOG_FILE.get_or_init(open_log_file)
        && let Ok(mut file) = file.lock()
    {
        // Built first and written with one call: the plugin and its helpers
        // append to the same file, and O_APPEND keeps a single write whole.
        // Logging only happens on failures, so this allocation is off the
        // hot path.
        let line = format!(
            "{} [{}] {args}\n",
            UtcTimestamp(SystemTime::now()),
            std::process::id()
        );
        let _ = file.write_all(line.as_bytes());
    }
}

/// Open the log file if that hasn't been tried yet, and report whether it is
/// usable.
///
/// # Errors
///
/// The log file's path and the reason it can't be opened, for showing to
/// the user.
pub fn file_status() -> Result<(), String> {
    match LOG_FILE.get_or_init(open_log_file) {
        Ok(_) => Ok(()),
        Err(e) => Err(e.clone()),
    }
}

/// Location of the log file, or `None` if neither `$XDG_STATE_HOME` nor
/// `$HOME` is set.
#[must_use]
pub fn log_path() -> Option<PathBuf> {
    log_path_from(std::env::var_os("XDG_STATE_HOME"), std::env::var_os("HOME"))
}

fn log_path_from(state_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let base = match state_home {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => PathBuf::from(home.filter(|h| !h.is_empty())?).join(".local/state"),
    };
    Some(base.join("pop-launcher").join("pass.log"))
}

/// The stderr half of [`write`]: only when stderr is a terminal (see the
/// module docs for why).
fn write_console(out: &mut impl Write, is_terminal: bool, args: fmt::Arguments) {
    if is_terminal {
        let _ = writeln!(out, "pop-launcher-pass: {args}");
    }
}

fn open_log_file() -> Result<Mutex<File>, String> {
    let path = log_path().ok_or("neither XDG_STATE_HOME nor HOME is set")?;
    open_log_file_at(&path).map(Mutex::new)
}

/// Open (creating if needed) the log file at `path`, starting it over if it
/// has grown past [`MAX_LOG_BYTES`]. Errors name the path.
fn open_log_file_at(path: &Path) -> Result<File, String> {
    let fail = |e: std::io::Error| format!("{}: {e}", path.display());
    if let Some(parent) = path.parent() {
        // `mode` applies only to directories created here; existing ones
        // (like pop-launcher's own ~/.local/state/pop-launcher) are untouched.
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
            .map_err(fail)?;
    }
    let too_big = fs::metadata(path).is_ok_and(|m| m.len() > MAX_LOG_BYTES);
    let file = OpenOptions::new()
        .create(true)
        .append(!too_big)
        .write(true)
        .truncate(too_big)
        .mode(0o600)
        .open(path)
        .map_err(fail)?;
    // `mode` only applies on creation; tighten files made by older versions.
    let _ = file.set_permissions(Permissions::from_mode(0o600));
    Ok(file)
}

/// Formats as `YYYY-MM-DDTHH:MM:SSZ` without a date crate or an allocation.
struct UtcTimestamp(SystemTime);

impl fmt::Display for UtcTimestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let secs = self.0.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let (days, rem) = (secs / 86_400, secs % 86_400);
        let (y, m, d) = civil_from_days(days.try_into().unwrap_or(i64::MAX));
        write!(
            f,
            "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
            rem / 3600,
            rem % 3600 / 60,
            rem % 60
        )
    }
}

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian.
/// Howard Hinnant's `civil_from_days` algorithm.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    // Both are in range by construction (1..=31 and 1..=12).
    let day = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let month = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn at(secs: u64) -> String {
        UtcTimestamp(UNIX_EPOCH + Duration::from_secs(secs)).to_string()
    }

    #[test]
    fn formats_utc_timestamps() {
        assert_eq!(at(0), "1970-01-01T00:00:00Z");
        assert_eq!(at(951_782_400), "2000-02-29T00:00:00Z"); // leap day
        assert_eq!(at(1_798_212_345), "2026-12-25T15:25:45Z");
        assert_eq!(at(4_102_444_799), "2099-12-31T23:59:59Z");
        // Past 2100 the century terms of the algorithm come into play.
        assert_eq!(at(4_107_542_400), "2100-03-01T00:00:00Z"); // 2100: no leap day
        assert_eq!(at(13_574_608_496), "2400-02-29T12:34:56Z"); // 2400: leap day
    }

    fn mode(p: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn creates_private_directories_and_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a/b/pass.log");
        open_log_file_at(&path).unwrap();
        assert_eq!(mode(&tmp.path().join("a")), 0o700);
        assert_eq!(mode(&tmp.path().join("a/b")), 0o700);
        assert_eq!(mode(&path), 0o600);
    }

    #[test]
    fn tightens_existing_file_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("pass.log");
        fs::write(&path, b"old\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        open_log_file_at(&path).unwrap();
        assert_eq!(mode(&path), 0o600);
    }

    #[test]
    fn appends_until_too_big_then_starts_over() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("pass.log");

        fs::write(&path, b"old\n").unwrap();
        open_log_file_at(&path)
            .unwrap()
            .write_all(b"new\n")
            .unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "old\nnew\n");

        // A log that has grown well past a few lines is still appended to:
        // only one past the (1 MiB) limit starts over.
        fs::write(&path, vec![b'x'; 64 * 1024]).unwrap();
        open_log_file_at(&path).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().len(), 64 * 1024);

        let limit = usize::try_from(MAX_LOG_BYTES).unwrap();
        fs::write(&path, vec![b'x'; limit]).unwrap();
        open_log_file_at(&path).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().len(),
            MAX_LOG_BYTES,
            "at the limit: kept"
        );

        fs::write(&path, vec![b'x'; limit + 1]).unwrap();
        open_log_file_at(&path)
            .unwrap()
            .write_all(b"fresh\n")
            .unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "fresh\n");
    }

    #[test]
    fn unopenable_path_names_the_path() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("file");
        fs::write(&file, b"").unwrap();
        let err = open_log_file_at(&file.join("pass.log")).unwrap_err();
        assert!(err.contains("file/pass.log"), "{err}");
    }
    #[test]
    fn log_path_prefers_xdg_state_home() {
        let os = |s: &str| Some(std::ffi::OsString::from(s));
        assert_eq!(
            log_path_from(os("/state"), os("/home/u")),
            Some(PathBuf::from("/state/pop-launcher/pass.log"))
        );
        assert_eq!(
            log_path_from(os(""), os("/home/u")),
            Some(PathBuf::from("/home/u/.local/state/pop-launcher/pass.log"))
        );
        assert_eq!(log_path_from(None, os("")), None);
        assert_eq!(log_path_from(None, None), None);
    }

    #[test]
    fn console_output_only_on_a_terminal() {
        let mut out = Vec::new();
        write_console(&mut out, false, format_args!("quiet"));
        assert_eq!(out, b"");
        write_console(&mut out, true, format_args!("x = {}", 1));
        assert_eq!(out, b"pop-launcher-pass: x = 1\n");
    }
}
