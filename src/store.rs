//! Indexing the password store, cached across keystrokes.
//!
//! pop-launcher sends a search for every keystroke. Re-walking the store each
//! time costs a `readdir` per directory and a `stat` per entry (about 10 ms for
//! 10,000 entries), so the index is kept and only rebuilt when the store
//! changed. Adding, removing or renaming an entry always updates the mtime of
//! the directory containing it, so re-`stat`ing the directories that were
//! walked is enough to detect any change.
//!
//! # Layout
//!
//! Names live in two arenas instead of one heap block per entry:
//!
//! - `lower`: every entry's lowercase name, in sorted order, each followed by
//!   `\0` (which can't occur in a file name). Matching scans this one
//!   contiguous buffer front to back.
//! - `display`: the original name, only for entries whose lowercase form
//!   differs (rare: most entries are already lowercase), `\0`-terminated.
//!
//! Each entry is a 12-byte [`Span`] into them, five per cache line. Directory
//! paths for the freshness check share one byte arena the same way.
//!
//! The index is built once, append-only, and dropped as a whole, so plain
//! growable buffers are the arena: a few allocations per build (buffer
//! growth), freed together, without an arena allocator crate.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rustix::fs::{AtFlags, CWD, FileType, Mode, OFlags, RawDir, Stat, fstat, openat, statat};

/// Where an entry's names live in the arenas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
struct Span {
    /// Offset of the lowercase name in `lower`.
    start: u32,
    /// Offset of the original name in `display`, or [`SAME_AS_LOWER`].
    display: u32,
    /// Length of the lowercase name in bytes.
    len: u16,
    /// Offset of the basename (after the last `/`) within the lowercase name.
    base: u16,
}

/// `Span::display` for names that are already lowercase.
const SAME_AS_LOWER: u32 = u32::MAX;

/// A walked directory: its path in `dir_paths`, and its mtime then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
struct DirStamp {
    start: u32,
    len: u32,
    /// Seconds and nanoseconds since the epoch, packed; or [`NO_MTIME`] if it
    /// couldn't be read
    /// (e.g. a missing store that may appear later).
    mtime: i64,
}

const NO_MTIME: i64 = i64::MIN;

/// The store's entries, sorted by name, plus what's needed to tell whether
/// they are still current.
#[derive(Debug, Default)]
pub struct StoreIndex {
    root: PathBuf,
    extension: Box<str>,
    built: bool,
    lower: String,
    display: String,
    spans: Vec<Span>,
    dir_paths: Vec<u8>,
    dirs: Vec<DirStamp>,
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
        let mut names = Names::default();
        let mut walker = Walker {
            extension: extension.as_bytes(),
            visited: HashSet::new(),
            path: root.to_path_buf(),
            prefix: String::new(),
            depth: 0,
            names: &mut names,
            index: &mut index,
        };
        walker.walk_root();
        index.fill(&names);
        index
    }

    /// An index of `names` held only in memory, with no store behind it
    /// (`refresh` would rebuild it from disk). For tests and benchmarks.
    #[must_use]
    pub fn from_names<S: AsRef<str>>(names: impl IntoIterator<Item = S>) -> Self {
        let mut staged = Names::default();
        for name in names {
            staged.push(name.as_ref());
        }
        let mut index = Self::default();
        index.fill(&staged);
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
        self.dirs.iter().all(|dir| {
            let path = &self.dir_paths[dir.start as usize..(dir.start + dir.len) as usize];
            mtime(Path::new(OsStr::from_bytes(path))) == dir.mtime
        })
    }

    /// The original name of entry `index` (as returned by `search::filter`),
    /// or `""` if out of range.
    #[must_use]
    pub fn name(&self, index: u32) -> &str {
        let Some(span) = self.spans.get(index as usize) else {
            return "";
        };
        if span.display == SAME_AS_LOWER {
            &self.lower[span.start as usize..span.start as usize + usize::from(span.len)]
        } else {
            let rest = &self.display[span.display as usize..];
            rest.split('\0').next().unwrap_or(rest)
        }
    }

    /// The byte length of [`StoreIndex::name`] for `index`, without
    /// searching the display arena when the name is already lowercase.
    pub(crate) fn name_len(&self, index: u32) -> usize {
        match self.spans.get(index as usize) {
            Some(span) if span.display == SAME_AS_LOWER => usize::from(span.len),
            _ => self.name(index).len(),
        }
    }

    /// Number of entries.
    pub(crate) fn count(&self) -> usize {
        self.spans.len()
    }

    /// The lowercase name of entry `index` and the offset of its basename.
    /// `index` must be below [`StoreIndex::count`].
    pub(crate) fn lower(&self, index: usize) -> (&str, usize) {
        let span = self.spans[index];
        let start = span.start as usize;
        (
            &self.lower[start..start + usize::from(span.len)],
            usize::from(span.base),
        )
    }

    /// The whole lowercase arena: every name followed by `\0`, in index order.
    pub(crate) fn arena(&self) -> &str {
        &self.lower
    }

    /// The entry whose lowercase name contains arena offset `offset`, which
    /// must lie in entry `hint` or after it.
    ///
    /// Gallops forward from `hint`, then binary-searches: about one step
    /// when successive offsets fall in neighbouring entries (a common term),
    /// logarithmic when they are far apart (a rare one). A plain binary
    /// search over all entries made a query matching every entry 14% slower
    /// than scoring each entry directly.
    pub(crate) fn entry_at(&self, offset: usize, hint: usize) -> usize {
        // Spans are in arena order, so their starts are sorted.
        let starts_at_or_before = |i: usize| self.spans[i].start as usize <= offset;
        let (mut low, mut step) = (hint, 1);
        while low + step < self.spans.len() && starts_at_or_before(low + step) {
            low += step;
            step *= 2;
        }
        let high = (low + step).min(self.spans.len());
        low + self.spans[low..high].partition_point(|span| span.start as usize <= offset) - 1
    }

    /// The arena offset just past entry `index`'s lowercase name (its `\0`).
    pub(crate) fn entry_end(&self, index: usize) -> usize {
        let span = self.spans[index];
        span.start as usize + usize::from(span.len)
    }

    /// Fill the arenas from staged names: sorted, lowercased, contiguous.
    fn fill(&mut self, names: &Names) {
        let mut order: Vec<u32> = (0..names.count()).collect();
        order.sort_unstable_by(|&a, &b| names.get(a).cmp(names.get(b)));

        self.lower.reserve(names.text.len());
        self.spans.reserve(order.len());
        for i in order {
            let name = names.get(i);
            let start = self.lower.len();
            if name.bytes().all(|b| !b.is_ascii_uppercase()) && name.is_ascii() {
                self.lower.push_str(name);
            } else {
                // Unicode lowercasing can change the byte length.
                self.lower.extend(name.chars().flat_map(char::to_lowercase));
            }
            let lower = &self.lower[start..];
            let display = if lower == name {
                SAME_AS_LOWER
            } else {
                let offset = self.display.len();
                self.display.push_str(name);
                self.display.push('\0');
                offset_u32(offset)
            };
            let base = lower.rfind('/').map_or(0, |slash| slash + 1);
            let (Ok(len), Ok(base)) = (u16::try_from(lower.len()), u16::try_from(base)) else {
                // Longer than any path the OS allows; can't happen in a store.
                self.lower.truncate(start);
                continue;
            };
            self.lower.push('\0');
            self.spans.push(Span {
                start: offset_u32(start),
                display,
                len,
                base,
            });
        }
    }

    /// Record a walked directory and its mtime (from [`mtime`] or
    /// [`pack_mtime`]).
    fn stamp_dir(&mut self, path: &Path, mtime: i64) {
        let bytes = path.as_os_str().as_bytes();
        let start = offset_u32(self.dir_paths.len());
        self.dir_paths.extend_from_slice(bytes);
        self.dirs.push(DirStamp {
            start,
            len: offset_u32(bytes.len()),
            mtime,
        });
    }
}

/// An arena offset. Arenas hold names of one store: far below 4 GiB.
fn offset_u32(offset: usize) -> u32 {
    u32::try_from(offset).unwrap_or(u32::MAX)
}

/// The mtime of `path` as one number (seconds and nanoseconds packed), or
/// [`NO_MTIME`]. Read straight from `stat`'s fields: building and converting
/// a `SystemTime` per directory made the freshness check 22% slower.
fn mtime(path: &Path) -> i64 {
    fs::metadata(path).map_or(NO_MTIME, |m| pack_mtime(m.mtime(), m.mtime_nsec()))
}

/// Names collected during a walk, before sorting: one text buffer plus
/// offsets, instead of an allocation per name.
#[derive(Debug, Default)]
struct Names {
    text: String,
    ends: Vec<u32>,
}

impl Names {
    fn push(&mut self, name: &str) {
        self.text.push_str(name);
        self.ends.push(offset_u32(self.text.len()));
    }

    /// Push `prefix` + `name` as one name, without building it first.
    fn push_parts(&mut self, prefix: &str, name: &str) {
        self.text.push_str(prefix);
        self.push(name);
    }

    fn count(&self) -> u32 {
        offset_u32(self.ends.len())
    }

    fn get(&self, i: u32) -> &str {
        let i = i as usize;
        let start = if i == 0 { 0 } else { self.ends[i - 1] as usize };
        &self.text[start..self.ends[i] as usize]
    }
}

/// Bytes of directory entries read per `getdents64` call: about 170 entries.
/// Each directory level being walked holds one such buffer on the stack
/// (measured: 4 KiB needed an extra call for every 100-entry directory).
const DIR_BUFFER: usize = 8192;

/// How many directory levels the walk reads, counting the root. Bounds the
/// stack used by [`DIR_BUFFER`]s to about 0.55 MiB, safe even on a thread
/// with Rust's 2 MiB default stack (a limit of 256 overflowed one in a
/// test). Deeper directories are skipped and logged, never a crash; real
/// stores are a few levels deep.
const MAX_DEPTH: usize = 64;

const OPEN_DIR: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);

/// State for one walk.
///
/// Directories are read with `getdents64` into a stack buffer, and names are
/// borrowed from it: nothing is allocated per entry. The kernel's `d_type`
/// tells files from directories without a `stat` per entry; only symlinks
/// (and filesystems that don't report a type) need one. Subdirectories are
/// opened relative to their parent's descriptor, and loop detection uses the
/// `(device, inode)` of each directory from `fstat`, so no path is resolved.
struct Walker<'a> {
    extension: &'a [u8],
    /// `(device, inode)` of every directory entered.
    visited: HashSet<(u64, u64)>,
    /// The directory being walked, for the freshness check's records.
    path: PathBuf,
    /// Its path relative to the store root, ending in `/` (or empty).
    prefix: String,
    /// How many directories below the root `path` is.
    depth: usize,
    names: &'a mut Names,
    index: &'a mut StoreIndex,
}

impl Walker<'_> {
    /// Walk the store root.
    fn walk_root(&mut self) {
        match openat(CWD, &self.path, OPEN_DIR, Mode::empty()) {
            Ok(dir) => self.walk(&dir),
            // Missing or not a directory: still recorded, so the freshness
            // check notices when it appears.
            Err(_) => self.index.stamp_dir(&self.path, mtime(&self.path)),
        }
    }

    /// Walk the open directory `dir`, which is at `self.path`.
    fn walk(&mut self, dir: &OwnedFd) {
        let stat = fstat(dir).ok();
        // Recorded before reading, so a change made during the walk shows up
        // as a changed mtime on the next check rather than being missed.
        let modified = stat
            .as_ref()
            .map_or(NO_MTIME, |s| pack_mtime(s.st_mtime, s.st_mtime_nsec));
        self.index.stamp_dir(&self.path, modified);
        // Don't descend into a directory already walked (a symlink loop), or
        // one that can't be identified.
        if !stat.is_some_and(|s| self.visited.insert(dev_ino(&s))) {
            return;
        }
        if self.depth >= MAX_DEPTH {
            crate::log!(
                "skipping {}: more than {MAX_DEPTH} levels deep",
                self.path.display()
            );
            return;
        }

        let mut buffer = [MaybeUninit::<u8>::uninit(); DIR_BUFFER];
        let mut entries = RawDir::new(dir, &mut buffer);
        while let Some(Ok(entry)) = entries.next() {
            let name = entry.file_name();
            let bytes = name.to_bytes();
            // Hidden entries, including `.` and `..`.
            if bytes.first() == Some(&b'.') {
                continue;
            }
            let kind = match entry.file_type() {
                // Follow symlinks, as `pass` does; ask when the filesystem
                // didn't say.
                FileType::Symlink | FileType::Unknown => {
                    match statat(dir, name, AtFlags::empty()) {
                        Ok(target) => FileType::from_raw_mode(target.st_mode),
                        Err(_) => continue,
                    }
                }
                known => known,
            };
            match kind {
                FileType::Directory => {
                    let Ok(utf8) = std::str::from_utf8(bytes) else {
                        continue;
                    };
                    let prefix_len = self.prefix.len();
                    self.prefix.push_str(utf8);
                    self.prefix.push('/');
                    self.path.push(utf8);
                    match openat(dir, name, OPEN_DIR, Mode::empty()) {
                        Ok(sub) => {
                            self.depth += 1;
                            self.walk(&sub);
                            self.depth -= 1;
                        }
                        // Unreadable: recorded, so it is noticed once it
                        // becomes readable.
                        Err(_) => self.index.stamp_dir(&self.path, mtime(&self.path)),
                    }
                    self.path.pop();
                    self.prefix.truncate(prefix_len);
                }
                FileType::RegularFile
                    if bytes.len() > self.extension.len() && bytes.ends_with(self.extension) =>
                {
                    let stem = &bytes[..bytes.len() - self.extension.len()];
                    if let Ok(stem) = std::str::from_utf8(stem) {
                        self.names.push_parts(&self.prefix, stem);
                    }
                }
                _ => {}
            }
        }
    }
}

/// `(device, inode)`: identifies a directory regardless of the path used.
#[allow(
    clippy::useless_conversion,
    reason = "the field types differ between architectures"
)]
fn dev_ino(stat: &Stat) -> (u64, u64) {
    (u64::from(stat.st_dev), u64::from(stat.st_ino))
}

/// Pack an mtime as [`mtime`] does, from `stat` fields.
#[allow(
    clippy::useless_conversion,
    reason = "the field types differ between architectures"
)]
fn pack_mtime(seconds: impl Into<i64>, nanoseconds: impl TryInto<i64>) -> i64 {
    seconds
        .into()
        .wrapping_mul(1_000_000_000)
        .wrapping_add(nanoseconds.try_into().unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(p: &Path) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, b"").unwrap();
    }

    fn names(root: &Path, extension: &str) -> Vec<String> {
        let index = StoreIndex::build(root, extension);
        index_names(&index).into_iter().map(str::to_owned).collect()
    }

    fn index_names(index: &StoreIndex) -> Vec<&str> {
        (0..index.count())
            .map(|i| index.name(u32::try_from(i).unwrap()))
            .collect()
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
        assert_eq!(index.count(), 0);
        touch(&root.join("bank.gpg"));
        assert!(index.refresh(&root, ".gpg"));
        assert_eq!(index_names(&index), ["bank"]);
    }

    #[test]
    fn originals_are_stored_only_when_they_differ() {
        // Sorted: "Work/ÄRZTE" (W < w) before "work/github.com".
        let index = StoreIndex::from_names(["work/github.com", "Work/ÄRZTE"]);
        assert_eq!(index.name(0), "Work/ÄRZTE");
        assert_eq!(index.lower(0), ("work/ärzte", 5));
        assert_eq!(index.name(1), "work/github.com");
        assert_eq!(index.lower(1), ("work/github.com", 5));
        // Only the mixed-case name has a separate original.
        assert_eq!(index.display, "Work/ÄRZTE\0");
        assert_eq!(index.spans[1].display, SAME_AS_LOWER);
    }

    #[test]
    fn lowercase_names_are_one_contiguous_sorted_buffer() {
        let index = StoreIndex::from_names(["b/two", "a", "c"]);
        assert_eq!(index.lower, "a\0b/two\0c\0");
        assert_eq!(index.lower(1), ("b/two", 2));
        assert_eq!(index.name(3), "", "out of range");
    }

    #[test]
    fn records_are_compact() {
        // Five entries per 64-byte cache line; directories in 16 bytes.
        assert_eq!(std::mem::size_of::<Span>(), 12);
        assert_eq!(std::mem::size_of::<DirStamp>(), 16);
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
        // A directory with such a name is skipped with everything inside.
        touch(
            &tmp.path()
                .join(std::ffi::OsStr::from_bytes(b"dir\xfe"))
                .join("inside.gpg"),
        );
        touch(&tmp.path().join("good.gpg"));
        assert_eq!(names(tmp.path(), ".gpg"), vec!["good"]);
    }

    #[test]
    fn names_too_long_for_a_span_are_skipped() {
        // No filesystem allows this (PATH_MAX is 4096), but an in-memory
        // index could be given one; it must not be truncated or corrupt
        // its neighbours.
        let long = "x".repeat(usize::from(u16::MAX) + 1);
        let index = StoreIndex::from_names(["a", long.as_str(), "b"]);
        assert_eq!(index.count(), 2);
        assert_eq!((index.name(0), index.name(1)), ("a", "b"));
        assert_eq!(index.lower, "a\0b\0");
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
        let index = StoreIndex::from_names(["\u{1c5}"]);
        assert_eq!(index.lower(0).0, "\u{1c6}");
        assert_eq!(index.name(0), "\u{1c5}");
    }

    #[test]
    fn all_caps_names_are_lowercased() {
        let index = StoreIndex::from_names(["ABC", "abc/X"]);
        assert_eq!(index.lower, "abc\0abc/x\0");
        assert_eq!(index_names(&index), ["ABC", "abc/X"]);
    }

    #[test]
    fn name_length_is_the_original_names() {
        // The Kelvin sign (3 bytes) lowercases to "k" (1 byte): ranking by
        // length must use the name shown, not its lowercase form.
        let index = StoreIndex::from_names(["\u{212a}\u{212a}a", "bbbba"]);
        let lengths: Vec<usize> = (0..2).map(|i| index.name_len(i)).collect();
        assert_eq!(lengths, [5, 7]);
        assert_eq!(index.lower(1).0, "kka");
    }

    #[test]
    fn many_sibling_directories_are_all_walked() {
        // More siblings than MAX_DEPTH: depth goes back down after each one.
        let tmp = tempfile::tempdir().unwrap();
        for i in 0..MAX_DEPTH + 6 {
            touch(&tmp.path().join(format!("d{i:03}/e.gpg")));
        }
        assert_eq!(names(tmp.path(), ".gpg").len(), MAX_DEPTH + 6);
    }
    #[test]
    fn walk_depth_is_bounded() {
        // A chain deeper than MAX_DEPTH: entries above the limit are found,
        // the deeper rest is skipped instead of exhausting the stack.
        let tmp = tempfile::tempdir().unwrap();
        let mut dir = tmp.path().to_path_buf();
        for level in 0..=MAX_DEPTH + 1 {
            touch(&dir.join(format!("e{level}.gpg")));
            dir.push("d");
        }
        let found = names(tmp.path(), ".gpg");
        // Levels 0..MAX_DEPTH (the root is level 0): one entry each.
        assert_eq!(found.len(), MAX_DEPTH);
        let deepest = format!("e{}", MAX_DEPTH - 1);
        assert!(
            found.iter().any(|n| n.ends_with(&deepest)),
            "{deepest} missing"
        );
        let skipped = format!("e{MAX_DEPTH}");
        assert!(
            !found.iter().any(|n| n.ends_with(&skipped)),
            "{skipped} read"
        );
    }
}
