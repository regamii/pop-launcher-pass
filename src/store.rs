//! Indexing the password store, cached across keystrokes.
//!
//! pop-launcher sends a search for every keystroke. Re-walking the store each
//! time costs a `readdir` per directory and a `stat` per entry (about 10 ms for
//! 10,000 entries), so the index is kept and only rebuilt when the store
//! changed. Adding, removing or renaming an entry always updates the mtime of
//! the directory containing it, so re-`stat`ing the directories that were
//! walked is enough to detect any change.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// One entry: its `pass` name and the lowercase form used for matching.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    name: Box<str>,
    /// Only stored when it differs from `name`.
    lower: Option<Box<str>>,
}

impl Entry {
    /// An entry named `name`, e.g. `work/github.com`.
    #[must_use]
    pub fn new(name: &str) -> Self {
        let already_lower = name
            .chars()
            .all(|c| c.to_lowercase().eq(std::iter::once(c)));
        Self {
            name: name.into(),
            lower: (!already_lower).then(|| name.to_lowercase().into_boxed_str()),
        }
    }

    /// The entry's name as `pass` knows it.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The name in lowercase, for case-insensitive matching.
    #[must_use]
    pub fn lower(&self) -> &str {
        self.lower.as_deref().unwrap_or(&self.name)
    }
}

/// The store's entries, sorted by name, plus what's needed to tell whether
/// they are still current.
#[derive(Debug, Default)]
pub struct StoreIndex {
    root: PathBuf,
    extension: Box<str>,
    entries: Vec<Entry>,
    /// Every directory walked, with its mtime at the time (`None` if it
    /// couldn't be read, e.g. a missing store that may appear later).
    dirs: Vec<(PathBuf, Option<SystemTime>)>,
    built: bool,
}

impl StoreIndex {
    /// Walk `root` for files ending in `extension`. Hidden files and
    /// directories (`.git`, `.extensions`, ...) are skipped; symlinked
    /// directories are followed, with loop protection; names that aren't
    /// valid UTF-8 are skipped.
    #[must_use]
    pub fn build(root: &Path, extension: &str) -> Self {
        let mut index = Self {
            root: root.to_path_buf(),
            extension: extension.into(),
            built: true,
            ..Self::default()
        };
        let mut walker = Walker {
            root,
            extension,
            visited: HashSet::new(),
            path: root.to_path_buf(),
            index: &mut index,
        };
        walker.walk();
        index.entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        index
    }

    /// Make the index current for `root` and `extension`, rebuilding only
    /// when they changed or the store did. Returns whether it rebuilt.
    pub fn refresh(&mut self, root: &Path, extension: &str) -> bool {
        if self.built && self.root == root && *self.extension == *extension && self.is_current() {
            return false;
        }
        *self = Self::build(root, extension);
        true
    }

    /// Whether no walked directory changed since the walk. One `stat` per
    /// directory, no allocations.
    fn is_current(&self) -> bool {
        self.dirs.iter().all(|(dir, mtime)| modified(dir) == *mtime)
    }

    /// All entries, sorted by name.
    #[must_use]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok()?.modified().ok()
}

/// State for one walk. `path` is a single buffer pushed and popped while
/// descending, instead of a fresh `PathBuf` per directory entry.
struct Walker<'a> {
    root: &'a Path,
    extension: &'a str,
    visited: HashSet<PathBuf>,
    path: PathBuf,
    index: &'a mut StoreIndex,
}

impl Walker<'_> {
    /// Walk the directory at `self.path`.
    fn walk(&mut self) {
        // Recorded before reading, so a change made during the walk shows up
        // as a changed mtime on the next check rather than being missed.
        self.index
            .dirs
            .push((self.path.clone(), modified(&self.path)));
        let Ok(canonical) = self.path.canonicalize() else {
            return;
        };
        if !self.visited.insert(canonical) {
            return;
        }
        let Ok(read_dir) = fs::read_dir(&self.path) else {
            return;
        };
        for entry in read_dir.flatten() {
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            self.path.push(name);
            // fs::metadata follows symlinks.
            if let Ok(meta) = fs::metadata(&self.path) {
                if meta.is_dir() {
                    self.walk();
                } else if meta.is_file()
                    && name.len() > self.extension.len()
                    && name.ends_with(self.extension)
                    && let Some(entry) = self.relative_name()
                {
                    self.index.entries.push(Entry::new(entry));
                }
            }
            self.path.pop();
        }
    }

    /// The current file's name relative to the root, without the extension.
    /// On Unix the separator is already `/`, as `pass` uses.
    fn relative_name(&self) -> Option<&str> {
        self.path
            .strip_prefix(self.root)
            .ok()?
            .to_str()?
            .strip_suffix(self.extension)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(p: &Path) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, b"").unwrap();
    }

    fn names(root: &Path, extension: &str) -> Vec<String> {
        StoreIndex::build(root, extension)
            .entries()
            .iter()
            .map(|e| e.name().to_owned())
            .collect()
    }

    fn index_names(index: &StoreIndex) -> Vec<&str> {
        index.entries().iter().map(Entry::name).collect()
    }

    #[test]
    fn refresh_keeps_an_unchanged_index() {
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join("a/b.gpg"));
        let mut index = StoreIndex::default();
        assert!(index.refresh(tmp.path(), ".gpg"), "first use builds");
        assert!(!index.refresh(tmp.path(), ".gpg"), "nothing changed");
        assert!(index.refresh(tmp.path(), ".age"), "extension changed");
        assert!(
            index.refresh(tmp.path().join("a").as_path(), ".age"),
            "root changed"
        );
    }

    #[test]
    fn refresh_sees_every_kind_of_store_change() {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        touch(&r.join("work/deep/a.gpg"));
        let mut index = StoreIndex::build(r, ".gpg");

        touch(&r.join("work/deep/b.gpg"));
        assert!(index.refresh(r, ".gpg"));
        assert_eq!(index_names(&index), ["work/deep/a", "work/deep/b"]);

        fs::rename(r.join("work/deep/a.gpg"), r.join("work/deep/c.gpg")).unwrap();
        assert!(index.refresh(r, ".gpg"));
        assert_eq!(index_names(&index), ["work/deep/b", "work/deep/c"]);

        fs::remove_file(r.join("work/deep/b.gpg")).unwrap();
        assert!(index.refresh(r, ".gpg"));
        assert_eq!(index_names(&index), ["work/deep/c"]);

        touch(&r.join("new/dir/d.gpg"));
        assert!(index.refresh(r, ".gpg"));
        assert_eq!(index_names(&index), ["new/dir/d", "work/deep/c"]);

        fs::remove_dir_all(r.join("work")).unwrap();
        assert!(index.refresh(r, ".gpg"));
        assert_eq!(index_names(&index), ["new/dir/d"]);
        assert!(!index.refresh(r, ".gpg"));
    }

    #[test]
    fn refresh_notices_a_store_that_appears_later() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("store");
        let mut index = StoreIndex::default();
        index.refresh(&root, ".gpg");
        assert_eq!(index.entries(), []);
        touch(&root.join("bank.gpg"));
        assert!(index.refresh(&root, ".gpg"));
        assert_eq!(index_names(&index), ["bank"]);
    }

    #[test]
    fn entries_store_a_lowercase_form_only_when_needed() {
        let plain = Entry::new("work/github.com");
        assert_eq!(plain.lower(), "work/github.com");
        assert!(plain.lower.is_none());
        let mixed = Entry::new("Work/ÄRZTE");
        assert_eq!(mixed.name(), "Work/ÄRZTE");
        assert_eq!(mixed.lower(), "work/ärzte");
    }

    #[test]
    fn indexes_nested_gpg_files_only() {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        touch(&r.join("email.gpg"));
        touch(&r.join("work/github.com.gpg"));
        touch(&r.join("work/deep/vpn.gpg"));
        touch(&r.join(".gpg-id"));
        touch(&r.join("work/.gpg-id"));
        touch(&r.join("notes.txt"));
        touch(&r.join(".gpg"));
        touch(&r.join(".git/objects/x.gpg"));
        touch(&r.join(".extensions/otp.bash"));
        assert_eq!(
            names(r, ".gpg"),
            vec!["email", "work/deep/vpn", "work/github.com"]
        );
    }

    #[test]
    fn uses_configured_extension() {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        touch(&r.join("mail.age"));
        touch(&r.join("work/vpn.age"));
        touch(&r.join("legacy.gpg"));
        touch(&r.join(".age-recipients"));
        assert_eq!(names(r, ".age"), vec!["mail", "work/vpn"]);
    }

    #[test]
    fn follows_symlinked_dirs_without_looping() {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path();
        let shared = tempfile::tempdir().unwrap();
        touch(&shared.path().join("team.gpg"));
        std::os::unix::fs::symlink(shared.path(), r.join("shared")).unwrap();
        touch(&r.join("a/b.gpg"));
        // A loop back to the root must not recurse forever.
        std::os::unix::fs::symlink(r, r.join("a/loop")).unwrap();
        assert_eq!(names(r, ".gpg"), vec!["a/b", "shared/team"]);
    }

    #[test]
    fn missing_store_is_empty() {
        assert_eq!(
            names(Path::new("/nonexistent/pop-launcher-pass-test"), ".gpg"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn skips_non_utf8_names() {
        use std::os::unix::ffi::OsStrExt;
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join(std::ffi::OsStr::from_bytes(b"bad\xff.gpg")));
        touch(&tmp.path().join("good.gpg"));
        assert_eq!(names(tmp.path(), ".gpg"), vec!["good"]);
    }

    #[test]
    fn follows_symlinked_entry_files_and_skips_dangling_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        touch(&outside.path().join("real.gpg"));
        std::os::unix::fs::symlink(
            outside.path().join("real.gpg"),
            tmp.path().join("alias.gpg"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            tmp.path().join("missing.gpg"),
            tmp.path().join("dangling.gpg"),
        )
        .unwrap();
        assert_eq!(names(tmp.path(), ".gpg"), vec!["alias"]);
    }

    #[test]
    fn extension_is_case_sensitive_like_pass() {
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join("UPPER.GPG"));
        touch(&tmp.path().join("lower.gpg"));
        assert_eq!(names(tmp.path(), ".gpg"), vec!["lower"]);
    }
    #[test]
    fn unreadable_directories_are_skipped() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join("ok.gpg"));
        touch(&tmp.path().join("locked/secret.gpg"));
        let locked = tmp.path().join("locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        // Root ignores permissions; nothing to test then.
        let readable_anyway = fs::read_dir(&locked).is_ok();
        let found = names(tmp.path(), ".gpg");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
        if !readable_anyway {
            assert_eq!(found, ["ok"]);
        }
    }

    #[test]
    fn a_file_as_root_has_no_entries() {
        let tmp = tempfile::tempdir().unwrap();
        touch(&tmp.path().join("store"));
        assert_eq!(
            names(&tmp.path().join("store"), ".gpg"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn title_case_letters_get_a_lowercase_form() {
        // U+01C5 is neither upper nor lower case, but lowercases to U+01C6.
        assert_eq!(Entry::new("\u{1c5}").lower(), "\u{1c6}");
    }
}
