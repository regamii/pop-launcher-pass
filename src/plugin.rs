//! Request handling: turns each [`Request`] into responses written to a
//! [`Sink`], plus an optional [`Action`] for the caller to run. It never runs
//! the password manager itself, which keeps it testable.
//!
//! Per-keystroke work is designed not to allocate once warm: the store index
//! is cached ([`StoreIndex`]), matching reuses [`search::Scratch`], results are
//! kept as indices into the index, and responses borrow from it.

use std::fs;
use std::io;
use std::path::PathBuf;
use std::time::SystemTime;

use crate::actions::{Action, GENERATED_LENGTH};
use crate::config::{self, Config, Env};
use crate::ipc::{ContextOption, IconSource, PluginResponse, PluginSearchResult, Request, Sink};
use crate::logging;
use crate::search::{self, Query};
use crate::store::StoreIndex;

const ICON: &str = "dialog-password-symbolic";
const CONTEXT_OTP: u32 = 0;
const CONTEXT_LOGIN: u32 = 1;
const CONTEXT_OPTIONS: &[ContextOption<'static>] = &[
    ContextOption {
        id: CONTEXT_OTP,
        name: "Copy OTP code",
    },
    ContextOption {
        id: CONTEXT_LOGIN,
        name: "Copy username",
    },
];

/// What a result row of the last search stands for, by row id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    /// An index into the store index's entries.
    Entry(u32),
    /// Generate the entry named in `Plugin::generate`.
    Generate,
    /// Informational row; activating it does nothing.
    Info,
}

/// Identifies a version of the config file without reading it: modification
/// time and size, or `None` when the file doesn't exist.
type ConfigStamp = Option<(SystemTime, u64)>;

#[derive(Debug)]
pub struct Plugin {
    config: Config,
    config_error: Option<String>,
    /// Where the config comes from; `None` means fixed settings.
    env: Option<Env>,
    /// Resolved once; `None` when it can't be determined or settings are fixed.
    config_path: Option<PathBuf>,
    /// The config file version last loaded. `None` until the first load.
    config_stamp: Option<ConfigStamp>,
    index: StoreIndex,
    scratch: search::Scratch,
    items: Vec<Item>,
    /// The path offered by the last `pass gen` search.
    generate: String,
}

impl Plugin {
    /// A plugin that loads (and keeps reloading) the user's config file.
    #[must_use]
    #[allow(
        clippy::new_without_default,
        reason = "reads the environment and config file; `Default` would hide that"
    )]
    pub fn new() -> Self {
        Self::with_env(Env::current())
    }

    /// Like [`Plugin::new`], with an explicit environment.
    #[must_use]
    pub fn with_env(env: Env) -> Self {
        let mut plugin = Self::with_config(Config::defaults(&env));
        plugin.config_path = config::config_path(&env);
        plugin.env = Some(env);
        plugin.reload_config_if_changed();
        plugin
    }

    /// A plugin with fixed settings; never touches the config file. Used by
    /// tests and benchmarks.
    #[must_use]
    pub fn with_config(config: Config) -> Self {
        Self {
            config,
            config_error: None,
            env: None,
            config_path: None,
            config_stamp: None,
            index: StoreIndex::default(),
            scratch: search::Scratch::default(),
            items: Vec::new(),
            generate: String::new(),
        }
    }

    /// Settings in effect.
    #[must_use]
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Re-read the config when the file changed since the last load, so edits
    /// apply without restarting pop-launcher. Checking costs one `stat`; the
    /// file is only read and parsed when its mtime or size differs.
    fn reload_config_if_changed(&mut self) {
        let Some(env) = &self.env else { return };
        let stamp: ConfigStamp = self
            .config_path
            .as_deref()
            .and_then(|p| fs::metadata(p).ok())
            .and_then(|m| Some((m.modified().ok()?, m.len())));
        if self.config_stamp == Some(stamp) {
            return;
        }
        self.config_stamp = Some(stamp);
        let (config, error) = Config::load(env);
        logging::set_file_enabled(config.log);
        if let Some(e) = &error
            && error != self.config_error
        {
            crate::log!("config error, using defaults: {e}");
        }
        self.config = config;
        self.config_error = error;
    }

    /// Answer one request, writing any responses to `out`. Returns the action
    /// to run, if the request triggers one.
    ///
    /// # Errors
    ///
    /// Only errors from writing to `out`.
    pub fn handle(
        &mut self,
        request: Request<'_>,
        out: &mut impl Sink,
    ) -> io::Result<Option<Action>> {
        let item = |id: u32| self.items.get(id as usize).copied();
        match request {
            Request::Search(query) => {
                self.reload_config_if_changed();
                self.search(&query, out)?;
                Ok(None)
            }
            Request::Activate(id) => {
                let action = match item(id) {
                    Some(Item::Entry(i)) => Action::CopyPassword(self.entry_name(i).to_owned()),
                    Some(Item::Generate) => Action::Generate(self.generate.clone()),
                    _ => return Ok(None),
                };
                out.send(&PluginResponse::Close)?;
                Ok(Some(action))
            }
            Request::Context(id) => {
                let options = match item(id) {
                    Some(Item::Entry(_)) => CONTEXT_OPTIONS,
                    _ => &[],
                };
                out.send(&PluginResponse::Context { id, options })?;
                Ok(None)
            }
            Request::ActivateContext { id, context } => {
                let Some(Item::Entry(i)) = item(id) else {
                    return Ok(None);
                };
                let name = self.entry_name(i).to_owned();
                let action = match context {
                    CONTEXT_OTP => Action::CopyOtp(name),
                    CONTEXT_LOGIN => Action::CopyLogin(name),
                    _ => return Ok(None),
                };
                out.send(&PluginResponse::Close)?;
                Ok(Some(action))
            }
            Request::Complete(id) => {
                if let Some(Item::Entry(i)) = item(id) {
                    let fill = format!("pass {}", self.entry_name(i));
                    out.send(&PluginResponse::Fill(fill.into()))?;
                }
                Ok(None)
            }
            Request::Interrupt | Request::Quit(_) | Request::Exit => Ok(None),
        }
    }

    fn entry_name(&self, index: u32) -> &str {
        self.index
            .entries()
            .get(index as usize)
            .map_or("", |e| e.name())
    }

    fn search(&mut self, raw: &str, out: &mut impl Sink) -> io::Result<()> {
        self.items.clear();
        let mut rows = Rows {
            out,
            items: &mut self.items,
        };

        // Problems the user should know about come first. These rows are rare
        // and may allocate; result rows below never do.
        if let Some(err) = &self.config_error {
            rows.info("Config error, using defaults", err)?;
        }
        // `log = true` is set precisely when something is wrong, so a log
        // that can't be written must not fail silently.
        if self.config.log
            && let Err(err) = logging::file_status()
        {
            rows.info("Log file unavailable", &err)?;
        }
        let Some(root) = self.config.store_dir.as_deref().filter(|p| p.is_dir()) else {
            let shown = self.config.store_dir.as_ref().map_or_else(
                || "The password store".to_owned(),
                |p| p.display().to_string(),
            );
            rows.info(
                "Password store not found",
                &format!(
                    "{shown} does not exist; set store_dir in the config or PASSWORD_STORE_DIR"
                ),
            )?;
            return rows.out.send(&PluginResponse::Finished);
        };

        match search::parse_query(raw) {
            Query::Find(terms) => {
                self.index.refresh(root, &self.config.extension);
                let entries = self.index.entries();
                for &i in search::filter(entries, terms, &mut self.scratch) {
                    rows.row(
                        Item::Entry(i),
                        entries[i as usize].name(),
                        "Copy password to clipboard",
                    )?;
                }
            }
            Query::Generate(path) => {
                if path.is_empty() {
                    rows.info(
                        "Generate a password",
                        "Type a path, e.g. pass gen web/example.com",
                    )?;
                } else if !search::is_valid_new_entry(path) {
                    rows.info(
                        &format!("Invalid entry name: {path}"),
                        "Use a relative path like web/example.com",
                    )?;
                } else if root
                    // Only valid names reach the filesystem.
                    .join(format!("{path}{}", self.config.extension))
                    .exists()
                {
                    rows.info(
                        &format!("{path} already exists"),
                        "Choose another name; existing entries are never overwritten",
                    )?;
                } else {
                    self.generate.clear();
                    self.generate.push_str(path);
                    rows.row(
                        Item::Generate,
                        &format!("Generate password: {path}"),
                        &format!("Create a {GENERATED_LENGTH}-character password and copy it"),
                    )?;
                }
            }
        }
        rows.out.send(&PluginResponse::Finished)
    }
}

/// Emits result rows, numbering them and recording what each stands for.
struct Rows<'a, S> {
    out: &'a mut S,
    items: &'a mut Vec<Item>,
}

impl<S: Sink> Rows<'_, S> {
    fn row(&mut self, item: Item, name: &str, description: &str) -> io::Result<()> {
        // Rows per search are bounded (MAX_RESULTS plus a few info rows).
        let id = u32::try_from(self.items.len()).unwrap_or(u32::MAX);
        self.items.push(item);
        self.out.send(&PluginResponse::Append(PluginSearchResult {
            id,
            name,
            description,
            keywords: None,
            icon: Some(IconSource::Name(ICON)),
            exec: None,
            window: None,
        }))
    }

    fn info(&mut self, name: &str, description: &str) -> io::Result<()> {
        self.row(Item::Info, name, description)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::path::Path;

    /// Collects responses as JSON values, exactly as they'd be sent.
    impl Sink for Vec<Value> {
        fn send(&mut self, response: &PluginResponse<'_>) -> io::Result<()> {
            self.push(serde_json::to_value(response)?);
            Ok(())
        }
    }

    fn h(p: &mut Plugin, request: Request<'_>) -> (Vec<Value>, Option<Action>) {
        let mut out = Vec::new();
        let action = p.handle(request, &mut out).unwrap();
        (out, action)
    }

    fn search(p: &mut Plugin, query: &str) -> Vec<Value> {
        h(p, Request::Search(query.into())).0
    }

    fn names(responses: &[Value]) -> Vec<&str> {
        responses
            .iter()
            .filter_map(|r| r["Append"]["name"].as_str())
            .collect()
    }

    fn config(store: &Path, extension: &str) -> Config {
        Config {
            program: "pass".into(),
            notify: false,
            log: false,
            extension: extension.into(),
            store_dir: Some(store.to_path_buf()),
        }
    }

    fn fixture() -> (tempfile::TempDir, Plugin) {
        let tmp = tempfile::tempdir().unwrap();
        for f in ["work/github.com.gpg", "personal/gitlab.com.gpg", "bank.gpg"] {
            let p = tmp.path().join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, b"").unwrap();
        }
        let plugin = Plugin::with_config(config(tmp.path(), ".gpg"));
        (tmp, plugin)
    }

    #[test]
    fn search_then_activate_and_context() {
        let (_tmp, mut p) = fixture();
        let (out, action) = h(&mut p, Request::Search("pass git".into()));
        assert_eq!(action, None);
        assert_eq!(names(&out), ["work/github.com", "personal/gitlab.com"]);
        assert_eq!(out.last(), Some(&json!("Finished")));

        let (out, action) = h(&mut p, Request::Activate(1));
        assert_eq!(out, [json!("Close")]);
        assert_eq!(
            action,
            Some(Action::CopyPassword("personal/gitlab.com".into()))
        );

        let (out, _) = h(&mut p, Request::Context(0));
        assert_eq!(
            out,
            [json!({"Context": {"id": 0, "options": [
                {"id": 0, "name": "Copy OTP code"},
                {"id": 1, "name": "Copy username"},
            ]}})]
        );

        let (_, action) = h(
            &mut p,
            Request::ActivateContext {
                id: 0,
                context: CONTEXT_OTP,
            },
        );
        assert_eq!(action, Some(Action::CopyOtp("work/github.com".into())));
        let (_, action) = h(
            &mut p,
            Request::ActivateContext {
                id: 0,
                context: CONTEXT_LOGIN,
            },
        );
        assert_eq!(action, Some(Action::CopyLogin("work/github.com".into())));
        let (out, action) = h(&mut p, Request::ActivateContext { id: 0, context: 9 });
        assert!(out.is_empty() && action.is_none());

        let (out, _) = h(&mut p, Request::Complete(0));
        assert_eq!(out, [json!({"Fill": "pass work/github.com"})]);
    }

    #[test]
    fn out_of_range_ids_are_ignored() {
        let (_tmp, mut p) = fixture();
        search(&mut p, "pass bank");
        assert_eq!(h(&mut p, Request::Activate(5)), (vec![], None));
        assert_eq!(h(&mut p, Request::Complete(5)), (vec![], None));
        // Context always answers, with no options for unknown rows.
        let (out, _) = h(&mut p, Request::Context(5));
        assert_eq!(out, [json!({"Context": {"id": 5, "options": []}})]);
    }

    #[test]
    fn rows_are_numbered_from_zero_per_search() {
        let (_tmp, mut p) = fixture();
        search(&mut p, "pass git");
        let out = search(&mut p, "pass bank");
        assert_eq!(out[0]["Append"]["id"], 0);
        assert_eq!(
            h(&mut p, Request::Activate(0)).1,
            Some(Action::CopyPassword("bank".into()))
        );
    }

    #[test]
    fn generate_flow() {
        let (_tmp, mut p) = fixture();
        let out = search(&mut p, "pass gen web/new");
        assert_eq!(names(&out), ["Generate password: web/new"]);
        assert_eq!(
            h(&mut p, Request::Activate(0)).1,
            Some(Action::Generate("web/new".into()))
        );

        let out = search(&mut p, "pass gen bank");
        assert_eq!(names(&out), ["bank already exists"]);
        assert_eq!(h(&mut p, Request::Activate(0)), (vec![], None));

        let out = search(&mut p, "pass generate ../x");
        assert_eq!(names(&out), ["Invalid entry name: ../x"]);
        assert_eq!(h(&mut p, Request::Activate(0)), (vec![], None));

        let out = search(&mut p, "pass gen ");
        assert_eq!(names(&out), ["Generate a password"]);
        assert_eq!(h(&mut p, Request::Activate(0)), (vec![], None));
    }

    #[test]
    fn generate_checks_configured_extension() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("mail.age"), b"").unwrap();
        fs::write(tmp.path().join("bank.gpg"), b"").unwrap();
        let mut p = Plugin::with_config(config(tmp.path(), ".age"));

        assert_eq!(
            names(&search(&mut p, "pass gen mail")),
            ["mail already exists"]
        );
        // bank.gpg is not an entry when the extension is .age.
        assert_eq!(
            names(&search(&mut p, "pass gen bank")),
            ["Generate password: bank"]
        );
    }

    #[test]
    fn config_error_is_shown_first() {
        let (_tmp, mut p) = fixture();
        p.config_error = Some("config.toml: unknown field `bogus`".into());
        let out = search(&mut p, "pass bank");
        assert_eq!(names(&out), ["Config error, using defaults", "bank"]);
        assert_eq!(h(&mut p, Request::Activate(0)), (vec![], None));
        assert_eq!(
            h(&mut p, Request::Activate(1)).1,
            Some(Action::CopyPassword("bank".into()))
        );
    }

    #[test]
    fn missing_store_reports_info_row() {
        let mut p =
            Plugin::with_config(config(Path::new("/nonexistent/pop-launcher-pass"), ".gpg"));
        let out = search(&mut p, "pass ");
        assert_eq!(names(&out), ["Password store not found"]);
        assert_eq!(out.last(), Some(&json!("Finished")));
        assert_eq!(h(&mut p, Request::Activate(0)), (vec![], None));
    }

    #[test]
    fn new_entries_appear_on_the_next_search() {
        let (tmp, mut p) = fixture();
        assert_eq!(names(&search(&mut p, "pass mail")), Vec::<&str>::new());
        fs::write(tmp.path().join("work/mail.gpg"), b"").unwrap();
        assert_eq!(names(&search(&mut p, "pass mail")), ["work/mail"]);
    }

    #[test]
    fn config_is_only_reparsed_when_the_file_changes() {
        use std::time::Duration;

        let (store, _) = fixture();
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("pop-launcher-pass/config.toml");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let env = Env {
            home: Some(home.path().into()),
            xdg_config_home: Some(home.path().into()),
            password_store_dir: Some(store.path().into()),
        };
        let stamp = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let write = |text: &str, mtime: SystemTime| {
            fs::write(&file, text).unwrap();
            fs::File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_modified(mtime)
                .unwrap();
        };

        write("notify = true\n", stamp);
        let mut p = Plugin::with_env(env);
        assert!(p.config().notify);

        // Same size and mtime: treated as unchanged, not re-read.
        write("notify = fals\n", stamp);
        search(&mut p, "pass ");
        assert!(p.config().notify);
        assert!(p.config_error.is_none());

        // A new mtime triggers a reload (and here, a parse error).
        write("notify = fals\n", stamp + Duration::from_secs(1));
        search(&mut p, "pass ");
        assert!(p.config_error.is_some());

        // Deleting the file goes back to defaults.
        fs::remove_file(&file).unwrap();
        search(&mut p, "pass ");
        assert!(!p.config().notify && p.config_error.is_none());
    }
    #[test]
    fn info_rows_have_no_actions() {
        let mut p = Plugin::with_config(config(Path::new("/nonexistent"), ".gpg"));
        search(&mut p, "pass ");
        for request in [
            Request::Activate(0),
            Request::Complete(0),
            Request::ActivateContext {
                id: 0,
                context: CONTEXT_OTP,
            },
        ] {
            assert_eq!(h(&mut p, request), (vec![], None));
        }
        let (out, _) = h(&mut p, Request::Context(0));
        assert_eq!(out, [json!({"Context": {"id": 0, "options": []}})]);
    }

    #[test]
    fn generate_rows_have_no_context_menu() {
        let (_tmp, mut p) = fixture();
        search(&mut p, "pass gen web/new");
        let (out, _) = h(&mut p, Request::Context(0));
        assert_eq!(out, [json!({"Context": {"id": 0, "options": []}})]);
    }

    #[test]
    fn unknown_store_location_is_explained() {
        let mut c = config(Path::new("/x"), ".gpg");
        c.store_dir = None;
        let mut p = Plugin::with_config(c);
        let out = search(&mut p, "pass ");
        assert_eq!(
            out[0]["Append"]["description"],
            "The password store does not exist; set store_dir in the config or PASSWORD_STORE_DIR"
        );
    }
}
