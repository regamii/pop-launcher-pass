//! User configuration, read from
//! `$XDG_CONFIG_HOME/pop-launcher-pass/config.toml`
//! (default `~/.config/pop-launcher-pass/config.toml`).
//!
//! ```toml
//! program   = "pass"   # executable name or path
//! notify    = false    # success notifications (errors are always shown)
//! log       = false    # also write diagnostics to ~/.local/state/pop-launcher/pass.log
//! extension = ".gpg"   # entry file extension, e.g. ".age" for passage
//! store_dir = "~/.password-store"  # default: $PASSWORD_STORE_DIR, else ~/.password-store
//! ```

use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::Deserialize;

/// Why a config file was rejected. `Display` is the message shown to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    /// Malformed TOML, an unknown key, or a value of the wrong type.
    Syntax(String),
    EmptyProgram,
    /// `program` contains `/` but is not absolute.
    RelativeProgram,
    EmptyExtension,
    /// `extension` contains `/`, whitespace or control characters.
    BadExtension,
    RelativeStoreDir,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Syntax(message) => message,
            Self::EmptyProgram => "`program` must not be empty",
            Self::RelativeProgram => {
                "`program` must be a command name or an absolute path (or start with ~/)"
            }
            Self::EmptyExtension => "`extension` must not be empty",
            Self::BadExtension => {
                "`extension` must not contain `/`, whitespace or control characters"
            }
            Self::RelativeStoreDir => "`store_dir` must be an absolute path (or start with ~/)",
        })
    }
}

impl std::error::Error for ConfigError {}

/// Effective settings, with defaults applied and paths resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Command used for `show` and `otp`.
    pub program: String,
    /// Show a notification when an action succeeds.
    pub notify: bool,
    /// Write diagnostics to the log file.
    pub log: bool,
    /// Extension of entry files, always with a leading dot.
    pub extension: String,
    /// Directory to index; `None` if it can't be determined (no `$HOME`).
    pub store_dir: Option<PathBuf>,
}

/// The file as written by the user. Every key is optional.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RawConfig {
    program: Option<String>,
    notify: Option<bool>,
    log: Option<bool>,
    extension: Option<String>,
    store_dir: Option<String>,
}

/// The environment variables configuration depends on. Injected so tests
/// never read or modify the real process environment.
#[derive(Debug, Clone, Default)]
pub struct Env {
    pub home: Option<OsString>,
    pub xdg_config_home: Option<OsString>,
    pub password_store_dir: Option<OsString>,
}

impl Env {
    #[must_use]
    pub fn current() -> Self {
        Self {
            home: std::env::var_os("HOME"),
            xdg_config_home: std::env::var_os("XDG_CONFIG_HOME"),
            password_store_dir: std::env::var_os("PASSWORD_STORE_DIR"),
        }
    }

    fn home(&self) -> Option<&Path> {
        self.home
            .as_deref()
            .filter(|h| !h.is_empty())
            .map(Path::new)
    }
}

impl Config {
    /// Settings when no config file exists.
    #[must_use]
    pub fn defaults(env: &Env) -> Self {
        Self::resolve(RawConfig::default(), env)
    }

    /// Parse the contents of a config file.
    ///
    /// # Errors
    ///
    /// A [`ConfigError`] when the TOML is malformed, has unknown keys or wrong
    /// types, or a value is empty, relative or otherwise unusable.
    pub fn parse(text: &str, env: &Env) -> Result<Self, ConfigError> {
        let raw: RawConfig =
            toml::from_str(text).map_err(|e| ConfigError::Syntax(e.message().trim().to_owned()))?;
        if raw.program.as_deref().is_some_and(|p| p.trim().is_empty()) {
            return Err(ConfigError::EmptyProgram);
        }
        if let Some(ext) = raw.extension.as_deref() {
            let ext = ext.trim().trim_start_matches('.');
            if ext.is_empty() {
                return Err(ConfigError::EmptyExtension);
            }
            if ext.contains(|c: char| c == '/' || c.is_whitespace() || c.is_control()) {
                return Err(ConfigError::BadExtension);
            }
        }
        let store_dir_set = raw
            .store_dir
            .as_deref()
            .is_some_and(|d| !d.trim().is_empty());
        let config = Self::resolve(raw, env);
        // pop-launcher's working directory is arbitrary, so relative paths
        // would silently resolve somewhere unexpected.
        if config.program.contains('/') && !Path::new(&config.program).is_absolute() {
            return Err(ConfigError::RelativeProgram);
        }
        if store_dir_set && !config.store_dir.as_deref().is_some_and(Path::is_absolute) {
            return Err(ConfigError::RelativeStoreDir);
        }
        Ok(config)
    }

    /// Read the config file. A missing file yields the defaults; an
    /// unreadable or invalid one yields the defaults plus an error message.
    ///
    /// When the file is invalid but still contains a valid `log = true`, that
    /// setting is kept, so the error itself can reach the log file.
    #[must_use]
    pub fn load(env: &Env) -> (Self, Option<String>) {
        let Some(path) = config_path(env) else {
            return (Self::defaults(env), None);
        };
        let error = |e: &dyn std::fmt::Display| Some(format!("{}: {e}", path.display()));
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return (Self::defaults(env), None),
            Err(e) => return (Self::defaults(env), error(&e)),
        };
        match Self::parse(&text, env) {
            Ok(config) => (config, None),
            Err(e) => {
                let mut config = Self::defaults(env);
                config.log = salvage_log(&text);
                (config, error(&e))
            }
        }
    }

    /// Short program name for messages, e.g. `gopass` for `/usr/bin/gopass`.
    #[must_use]
    pub fn program_name(&self) -> &str {
        Path::new(&self.program)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&self.program)
    }

    fn resolve(raw: RawConfig, env: &Env) -> Self {
        let home = env.home();
        let program = raw
            .program
            .map_or_else(|| "pass".into(), |p| expand_tilde(p.trim(), home));
        let extension = match raw.extension {
            Some(ext) => format!(".{}", ext.trim().trim_start_matches('.')),
            None => ".gpg".into(),
        };
        let store_dir = match raw.store_dir.filter(|d| !d.trim().is_empty()) {
            Some(dir) => Some(PathBuf::from(expand_tilde(dir.trim(), home))),
            None => match env.password_store_dir.as_deref() {
                Some(dir) if !dir.is_empty() => Some(PathBuf::from(dir)),
                _ => home.map(|h| h.join(".password-store")),
            },
        };
        Self {
            program,
            notify: raw.notify.unwrap_or(false),
            log: raw.log.unwrap_or(false),
            extension,
            store_dir,
        }
    }
}

/// The `log` key from a file that failed validation, if the TOML itself is
/// readable and the key is a boolean.
fn salvage_log(text: &str) -> bool {
    toml::from_str::<toml::Table>(text)
        .ok()
        .and_then(|table| table.get("log")?.as_bool())
        .unwrap_or(false)
}

/// Location of the config file.
#[must_use]
pub fn config_path(env: &Env) -> Option<PathBuf> {
    let base = match env.xdg_config_home.as_deref() {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => env.home()?.join(".config"),
    };
    Some(base.join("pop-launcher-pass").join("config.toml"))
}

/// Expand a leading `~` or `~/` to the home directory.
fn expand_tilde(s: &str, home: Option<&Path>) -> String {
    match (s, home) {
        ("~", Some(h)) => h.display().to_string(),
        (s, Some(h)) if s.starts_with("~/") => h.join(&s[2..]).display().to_string(),
        _ => s.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> Env {
        Env {
            home: Some("/home/u".into()),
            xdg_config_home: None,
            password_store_dir: None,
        }
    }

    #[test]
    fn empty_file_gives_defaults() {
        let c = Config::parse("", &env()).unwrap();
        assert_eq!(c, Config::defaults(&env()));
        assert_eq!(
            c,
            Config {
                program: "pass".into(),
                notify: false,
                log: false,
                extension: ".gpg".into(),
                store_dir: Some("/home/u/.password-store".into()),
            }
        );
    }

    #[test]
    fn parses_every_key() {
        let c = Config::parse(
            "program = \"~/bin/passage\"\nnotify = true\nlog = true\nextension = \".age\"\nstore_dir = \"~/.passage/store\"\n",
            &env(),
        )
        .unwrap();
        assert_eq!(
            c,
            Config {
                program: "/home/u/bin/passage".into(),
                notify: true,
                log: true,
                extension: ".age".into(),
                store_dir: Some("/home/u/.passage/store".into()),
            }
        );
        assert_eq!(c.program_name(), "passage");
    }

    #[test]
    fn normalises_extension() {
        let c = Config::parse("extension = \"age\"", &env()).unwrap();
        assert_eq!(c.extension, ".age");
    }

    #[test]
    fn rejects_bad_files() {
        let err = |text: &str| Config::parse(text, &env()).unwrap_err();
        assert!(
            matches!(err("progam = \"gopass\""), ConfigError::Syntax(m) if m.contains("progam"))
        );
        assert!(matches!(err("notify = \"yes\""), ConfigError::Syntax(_)));
        assert!(matches!(err("not toml at all"), ConfigError::Syntax(_)));
        assert_eq!(err("program = \"  \""), ConfigError::EmptyProgram);
        assert_eq!(err("extension = \".\""), ConfigError::EmptyExtension);
    }

    #[test]
    fn store_dir_precedence() {
        let mut e = env();
        e.password_store_dir = Some("/env/store".into());
        assert_eq!(
            Config::defaults(&e).store_dir,
            Some(PathBuf::from("/env/store"))
        );
        assert_eq!(
            Config::parse("store_dir = \"/cfg/store\"", &e)
                .unwrap()
                .store_dir,
            Some(PathBuf::from("/cfg/store"))
        );
        e.password_store_dir = Some("".into());
        assert_eq!(
            Config::defaults(&e).store_dir,
            Some(PathBuf::from("/home/u/.password-store"))
        );
        assert_eq!(Config::defaults(&Env::default()).store_dir, None);
    }

    #[test]
    fn invalid_file_keeps_a_valid_log_setting() {
        let tmp = tempfile::tempdir().unwrap();
        let mut e = env();
        e.xdg_config_home = Some(tmp.path().into());
        let dir = tmp.path().join("pop-launcher-pass");
        fs::create_dir_all(&dir).unwrap();

        // Typo elsewhere: still invalid, but `log = true` survives.
        fs::write(dir.join("config.toml"), "log = true\nprogam = \"x\"\n").unwrap();
        let (c, err) = Config::load(&e);
        assert!(err.is_some());
        assert!(c.log);
        assert_eq!(c.program, "pass");

        // Unreadable TOML or a non-boolean value: logging stays off.
        fs::write(dir.join("config.toml"), "log = true\n[[[\n").unwrap();
        assert!(!Config::load(&e).0.log);
        fs::write(dir.join("config.toml"), "log = \"yes\"\n").unwrap();
        assert!(!Config::load(&e).0.log);
    }

    #[test]
    fn expands_tilde() {
        let h = Some(Path::new("/home/u"));
        assert_eq!(expand_tilde("~", h), "/home/u");
        assert_eq!(expand_tilde("~/x/y", h), "/home/u/x/y");
        assert_eq!(expand_tilde("~other/x", h), "~other/x");
        assert_eq!(expand_tilde("gopass", h), "gopass");
        assert_eq!(expand_tilde("~/x", None), "~/x");
    }

    #[test]
    fn config_path_respects_xdg() {
        let mut e = env();
        assert_eq!(
            config_path(&e),
            Some(PathBuf::from(
                "/home/u/.config/pop-launcher-pass/config.toml"
            ))
        );
        e.xdg_config_home = Some("/xdg".into());
        assert_eq!(
            config_path(&e),
            Some(PathBuf::from("/xdg/pop-launcher-pass/config.toml"))
        );
        // Empty counts as unset (XDG Base Directory specification).
        e.xdg_config_home = Some("".into());
        assert_eq!(
            config_path(&e),
            Some(PathBuf::from(
                "/home/u/.config/pop-launcher-pass/config.toml"
            ))
        );
    }

    #[test]
    fn load_handles_missing_and_invalid_files() {
        let tmp = tempfile::tempdir().unwrap();
        let mut e = env();
        e.xdg_config_home = Some(tmp.path().into());

        let (c, err) = Config::load(&e);
        assert_eq!((c, err), (Config::defaults(&e), None));

        let dir = tmp.path().join("pop-launcher-pass");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("config.toml"), "notify = true\n").unwrap();
        let (c, err) = Config::load(&e);
        assert!(c.notify && err.is_none());

        fs::write(dir.join("config.toml"), "bogus = 1\n").unwrap();
        let (c, err) = Config::load(&e);
        assert_eq!(c, Config::defaults(&e));
        assert!(err.unwrap().contains("config.toml"));
    }

    #[test]
    fn every_config_error_has_a_message() {
        for (err, needle) in [
            (ConfigError::Syntax("bad".into()), "bad"),
            (ConfigError::EmptyProgram, "`program` must not be empty"),
            (
                ConfigError::RelativeProgram,
                "`program` must be a command name",
            ),
            (ConfigError::EmptyExtension, "`extension` must not be empty"),
            (ConfigError::BadExtension, "`extension` must not contain"),
            (
                ConfigError::RelativeStoreDir,
                "`store_dir` must be an absolute",
            ),
        ] {
            assert!(err.to_string().starts_with(needle), "{err:?}");
        }
    }

    #[test]
    fn load_without_any_home_uses_defaults() {
        let (c, err) = Config::load(&Env::default());
        assert_eq!((c, err), (Config::defaults(&Env::default()), None));
    }

    #[test]
    fn unreadable_config_is_an_error_naming_the_path() {
        let tmp = tempfile::tempdir().unwrap();
        let mut e = env();
        e.xdg_config_home = Some(tmp.path().into());
        // A directory where the file should be.
        fs::create_dir_all(tmp.path().join("pop-launcher-pass/config.toml")).unwrap();
        let (c, err) = Config::load(&e);
        assert_eq!(c, Config::defaults(&e));
        assert!(err.unwrap().contains("pop-launcher-pass/config.toml"));
    }

    #[test]
    fn program_name_is_the_file_name() {
        let mut c = Config::defaults(&env());
        assert_eq!(c.program_name(), "pass");
        c.program = "/usr/local/bin/gopass".into();
        assert_eq!(c.program_name(), "gopass");
    }

    mod props {
        use super::super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn parse_never_panics(s in "\\PC{0,80}") {
                let _ = Config::parse(&s, &Env::default());
            }

            #[test]
            fn extension_gets_exactly_one_leading_dot(ext in "\\.{0,3}[a-z]{1,5}") {
                let c = Config::parse(&format!("extension = {ext:?}"), &Env::default()).unwrap();
                prop_assert!(c.extension.starts_with('.'));
                prop_assert!(!c.extension[1..].starts_with('.'), "{}", c.extension);
            }
        }
    }

    #[test]
    fn relative_paths_are_rejected() {
        // pop-launcher's working directory is arbitrary, so a relative path
        // would silently point somewhere unexpected.
        for (text, expected) in [
            ("store_dir = \"pass\"", ConfigError::RelativeStoreDir),
            ("store_dir = \"./pass\"", ConfigError::RelativeStoreDir),
            ("program = \"bin/pass\"", ConfigError::RelativeProgram),
            ("program = \"./pass\"", ConfigError::RelativeProgram),
        ] {
            assert_eq!(Config::parse(text, &env()), Err(expected), "{text}");
        }
        // Absolute, ~/ and bare program names stay fine.
        for text in [
            "store_dir = \"/srv/pass\"",
            "store_dir = \"~/pass\"",
            "program = \"gopass\"",
            "program = \"/usr/bin/pass\"",
            "program = \"~/bin/pass\"",
        ] {
            Config::parse(text, &env()).unwrap();
        }
    }

    #[test]
    fn odd_extensions_are_rejected() {
        for ext in ["a/b", "g pg", ".gpg\\u0000", "a\\tb"] {
            let text = format!("extension = \"{ext}\"");
            assert_eq!(
                Config::parse(&text, &env()),
                Err(ConfigError::BadExtension),
                "{text}"
            );
        }
        // Whitespace only is trimmed away: empty, not malformed.
        assert_eq!(
            Config::parse("extension = \"\\t\"", &env()),
            Err(ConfigError::EmptyExtension)
        );
        Config::parse("extension = \"tar.gpg\"", &env()).unwrap();
    }
}
