//! Workspace file operations: a sandboxed directory of `.sql` files.
//!
//! Every path handed to [`Workspace`] is validated to live inside the root
//! before it is touched.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Errors from workspace operations.
#[derive(Debug, thiserror::Error)]
pub enum WorkspaceError {
    /// The path resolves outside the workspace root.
    #[error("path is outside the workspace")]
    OutsideWorkspace,
    /// The file or directory name is not acceptable.
    #[error("invalid name")]
    InvalidName,
    /// The target already exists.
    #[error("already exists")]
    AlreadyExists,
    /// The file is not valid UTF-8.
    #[error("file is not valid UTF-8")]
    NotUtf8,
    /// A case-only rename failed and so did the way back: the file is left
    /// at `left_at`.
    #[error("rename failed ({source}) and could not be undone; the file is at {}", left_at.display())]
    RenameNotUndone {
        /// Where the file was left (the temporary name).
        left_at: PathBuf,
        /// The error of the second step.
        source: std::io::Error,
    },
    /// Underlying I/O failure.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Whether `target`, which exists, is the very entry `from` (same device
/// and inode on unix) and not another directory entry of the same file: on
/// a case-insensitive file system the directory lists only the stored name,
/// so a target name that is listed too is a different entry (a hard link).
/// Without inodes (other platforms), the canonical paths decide.
fn same_entry(from: &Path, target: &Path) -> bool {
    let (Ok(a), Ok(b)) = (fs::symlink_metadata(from), fs::symlink_metadata(target)) else {
        return false;
    };
    #[cfg(unix)]
    let same = {
        use std::os::unix::fs::MetadataExt;
        (a.dev(), a.ino()) == (b.dev(), b.ino())
    };
    #[cfg(not(unix))]
    let same = {
        let _ = (&a, &b);
        matches!((fs::canonicalize(from), fs::canonicalize(target)),
            (Ok(x), Ok(y)) if x.to_string_lossy().to_lowercase() == y.to_string_lossy().to_lowercase())
    };
    if !same {
        return false;
    }
    let listed = target
        .parent()
        .zip(target.file_name())
        .is_some_and(|(dir, name)| {
            fs::read_dir(dir).is_ok_and(|rd| rd.flatten().any(|e| e.file_name() == name))
        });
    !listed
}

/// Result alias for workspace operations.
pub type Result<T> = std::result::Result<T, WorkspaceError>;

/// One visible row of the workspace tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Absolute path.
    pub path: PathBuf,
    /// File name.
    pub name: String,
    /// Whether this is a directory.
    pub is_dir: bool,
    /// Nesting depth (0 for the root's children).
    pub depth: usize,
}

/// File content read from disk, normalized to `\n` line endings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedFile {
    /// Text with `\n` line endings.
    pub text: String,
    /// Whether the file used CRLF line endings.
    pub crlf: bool,
}

/// A sandboxed directory holding the user's SQL files.
#[derive(Debug, Clone)]
pub struct Workspace {
    root: PathBuf,
}

impl Workspace {
    /// Opens (creating if needed) the workspace at `root`.
    pub fn new(root: PathBuf) -> Result<Self> {
        fs::create_dir_all(&root)?;
        Ok(Workspace {
            root: root.canonicalize()?,
        })
    }

    /// The canonical root directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Whether `path` is a file inside the root: what [`Workspace::read`]
    /// checks before reading it.
    pub fn is_file(&self, path: &Path) -> bool {
        self.check(path).is_ok_and(|p| p.is_file())
    }

    /// Canonicalizes an existing path and checks it is inside the root.
    fn check(&self, path: &Path) -> Result<PathBuf> {
        let canon = match path.canonicalize() {
            Ok(c) => c,
            // A path that does not exist cannot be proven inside the root.
            Err(_) if path.is_absolute() && !path.starts_with(&self.root) => {
                return Err(WorkspaceError::OutsideWorkspace);
            }
            Err(e) => return Err(e.into()),
        };
        if canon.starts_with(&self.root) {
            Ok(canon)
        } else {
            Err(WorkspaceError::OutsideWorkspace)
        }
    }

    /// Validates a path for delete/rename without following its last
    /// component: the parent must resolve inside the root, and the returned
    /// path is that parent joined with the final name. The root itself has a
    /// parent outside the root, so it is refused as `OutsideWorkspace`.
    fn check_entry(&self, path: &Path) -> Result<PathBuf> {
        let name = path.file_name().ok_or(WorkspaceError::InvalidName)?;
        let parent = path.parent().ok_or(WorkspaceError::OutsideWorkspace)?;
        Ok(self.check(parent)?.join(name))
    }

    fn validate_name(name: &str) -> Result<&str> {
        if name.trim().is_empty()
            || name.contains('/')
            || name.contains('\\')
            || name.contains("..")
            || name.starts_with('.')
        {
            Err(WorkspaceError::InvalidName)
        } else {
            Ok(name)
        }
    }

    /// Validates `dir` (an existing directory inside the root) and `name`,
    /// returning the not-yet-existing target path.
    fn target_in(&self, dir: &Path, name: &str) -> Result<PathBuf> {
        let target = self.target_path(dir, name)?;
        if target.symlink_metadata().is_ok() {
            return Err(WorkspaceError::AlreadyExists);
        }
        Ok(target)
    }

    /// Validates `dir` and `name` like [`target_in`](Self::target_in) but
    /// accepts a target that exists.
    fn target_path(&self, dir: &Path, name: &str) -> Result<PathBuf> {
        let name = Self::validate_name(name)?;
        let dir = self.check(dir)?;
        if !dir.is_dir() {
            return Err(WorkspaceError::InvalidName);
        }
        Ok(dir.join(name))
    }

    /// Lists the visible tree: directories first, then case-insensitive
    /// alphabetical; hidden entries excluded; children only of expanded dirs.
    pub fn list(&self, expanded: &HashSet<PathBuf>) -> Result<Vec<Entry>> {
        let mut out = Vec::new();
        self.list_into(&self.root, 0, Some(expanded), usize::MAX, &mut out, true)?;
        Ok(out)
    }

    /// Every entry of the workspace in tree order (same order and rules as
    /// [`list`](Self::list), every directory open; symlinked directories are
    /// not descended), up to `limit` entries. The flag says the walk stopped
    /// at the limit.
    pub fn list_all(&self, limit: usize) -> Result<(Vec<Entry>, bool)> {
        let mut out = Vec::new();
        let truncated = self.list_into(&self.root, 0, None, limit, &mut out, true)?;
        Ok((out, truncated))
    }

    fn list_into(
        &self,
        dir: &Path,
        depth: usize,
        expanded: Option<&HashSet<PathBuf>>,
        limit: usize,
        out: &mut Vec<Entry>,
        top: bool,
    ) -> Result<bool> {
        let rd = match fs::read_dir(dir) {
            Ok(rd) => rd,
            Err(e) if top => return Err(e.into()),
            // An unreadable subdirectory just shows no children.
            Err(_) => return Ok(false),
        };
        let mut items: Vec<Entry> = rd
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                if name.starts_with('.') {
                    return None;
                }
                let path = e.path();
                let is_dir = match e.file_type().ok()? {
                    ft if ft.is_symlink() => {
                        // Only links whose canonical target is inside the root
                        // are shown; escaping and dangling links are hidden.
                        let canon = path.canonicalize().ok()?;
                        if !canon.starts_with(&self.root) {
                            return None;
                        }
                        canon.is_dir()
                    }
                    ft => ft.is_dir(),
                };
                Some(Entry {
                    path,
                    name,
                    is_dir,
                    depth,
                })
            })
            // One more than the room left: enough to know the cap was hit,
            // and a huge directory never costs more than the cap.
            .take(limit.saturating_sub(out.len()).saturating_add(1))
            .collect();
        items.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.name.cmp(&b.name))
        });
        for item in items {
            if out.len() >= limit {
                return Ok(true);
            }
            let descend = item.is_dir
                && match expanded {
                    Some(set) => set.contains(&item.path),
                    // Everything open, but never through a link (cycles).
                    None => {
                        !fs::symlink_metadata(&item.path).is_ok_and(|m| m.file_type().is_symlink())
                    }
                };
            let path = item.path.clone();
            out.push(item);
            if descend && self.list_into(&path, depth + 1, expanded, limit, out, false)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Creates an empty file in `dir`, appending `.sql` when `name` has no
    /// extension.
    pub fn create_file(&self, dir: &Path, name: &str) -> Result<PathBuf> {
        let mut name = name.trim().to_string();
        Self::validate_name(&name)?;
        if Path::new(&name).extension().is_none() {
            name.push_str(".sql");
        }
        let target = self.target_in(dir, &name)?;
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)?;
        Ok(target)
    }

    /// Creates a directory in `dir`.
    pub fn create_dir(&self, dir: &Path, name: &str) -> Result<PathBuf> {
        let target = self.target_in(dir, name.trim())?;
        fs::create_dir(&target)?;
        Ok(target)
    }

    /// Renames `path` (within its directory) to `new_name`.
    ///
    /// A target that only differs in case and is the same file (a
    /// case-insensitive file system, as on macOS: `a.sql` to `A.sql`) is
    /// reached through a temporary name.
    pub fn rename(&self, path: &Path, new_name: &str) -> Result<PathBuf> {
        self.rename_with(path, new_name, same_entry, |a, b| fs::rename(a, b))
    }

    /// [`rename`](Self::rename) with the "is the existing target the
    /// source itself?" check given, so that the case-insensitive path can be
    /// tested on a case-sensitive file system. The check gets the source and
    /// the existing target. `step` renames one entry (`fs::rename`), given
    /// so that a failing step can be tested.
    fn rename_with(
        &self,
        path: &Path,
        new_name: &str,
        same_file: impl Fn(&Path, &Path) -> bool,
        step: impl Fn(&Path, &Path) -> std::io::Result<()>,
    ) -> Result<PathBuf> {
        let from = self.check_entry(path)?;
        fs::symlink_metadata(&from)?;
        let parent = from.parent().ok_or(WorkspaceError::OutsideWorkspace)?;
        let target = self.target_path(parent, new_name.trim())?;
        if target.symlink_metadata().is_err() {
            fs::rename(&from, &target)?;
            return Ok(target);
        }
        // Only case is compared, not Unicode normalisation: a rename that
        // only changes NFC to NFD (or back) is refused as already existing.
        let case_only = target != from
            && target
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                == from.file_name().map(|n| n.to_string_lossy().to_lowercase());
        if !case_only || !same_file(&from, &target) {
            return Err(WorkspaceError::AlreadyExists);
        }
        let mut tmp_name = from
            .file_name()
            .map(|n| n.to_os_string())
            .unwrap_or_default();
        tmp_name.push(format!(".dbtui-rename-{}", std::process::id()));
        let tmp = parent.join(tmp_name);
        if tmp.symlink_metadata().is_ok() {
            return Err(WorkspaceError::AlreadyExists);
        }
        step(&from, &tmp)?;
        if let Err(e) = step(&tmp, &target) {
            // Back to the original name; the error of the second step is
            // the one reported, unless the way back failed too.
            if step(&tmp, &from).is_err() {
                return Err(WorkspaceError::RenameNotUndone {
                    left_at: tmp,
                    source: e,
                });
            }
            return Err(e.into());
        }
        Ok(target)
    }

    /// Deletes a file, a symlink (the link only), or a directory recursively.
    /// The root cannot be deleted.
    pub fn delete(&self, path: &Path) -> Result<()> {
        let p = self.check_entry(path)?;
        // `symlink_metadata` does not follow links: a link is removed itself.
        if fs::symlink_metadata(&p)?.file_type().is_dir() {
            fs::remove_dir_all(p)?;
        } else {
            fs::remove_file(p)?;
        }
        Ok(())
    }

    /// Reads a UTF-8 file, normalizing CRLF to `\n`.
    pub fn read(&self, path: &Path) -> Result<LoadedFile> {
        let p = self.check(path)?;
        let bytes = fs::read(p)?;
        let raw = String::from_utf8(bytes).map_err(|_| WorkspaceError::NotUtf8)?;
        let crlf = raw.contains("\r\n");
        let text = if crlf { raw.replace("\r\n", "\n") } else { raw };
        Ok(LoadedFile { text, crlf })
    }

    /// Atomically writes `text` (using `\n` internally) to `path`, converting
    /// to CRLF when `crlf` is set.
    ///
    /// A file deleted behind our back is recreated as long as its folder is
    /// still inside the root. The data goes to a fresh `.<name>.tmp` (never
    /// an existing one, which could be a planted link) that replaces the file
    /// with a rename; the file's permissions are kept.
    pub fn write(&self, path: &Path, text: &str, crlf: bool) -> Result<()> {
        let p = match self.check(path) {
            Ok(p) => p,
            Err(WorkspaceError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                self.check_entry(path)?
            }
            Err(e) => return Err(e),
        };
        let name = p
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or(WorkspaceError::InvalidName)?;
        let tmp = p.with_file_name(format!(".{name}.tmp"));
        let data = if crlf {
            text.replace('\n', "\r\n")
        } else {
            text.to_string()
        };
        let perms = fs::metadata(&p).ok().map(|m| m.permissions());
        // A leftover temp file (or link) is removed, never written through.
        match fs::remove_file(&tmp) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        let res = write_new(&tmp, data.as_bytes(), perms).and_then(|_| fs::rename(&tmp, &p));
        if let Err(e) = res {
            let _ = fs::remove_file(&tmp);
            return Err(e.into());
        }
        // Persist the rename itself. Best effort: the file is already written
        // and renamed, so a failure here (or a platform that cannot sync a
        // directory) must not turn a successful save into an error.
        if let Some(dir) = p.parent() {
            if let Ok(d) = fs::File::open(dir) {
                let _ = d.sync_all();
            }
        }
        Ok(())
    }
}

/// Writes `data` to a file that must not exist yet, applying `perms`.
fn write_new(path: &Path, data: &[u8], perms: Option<fs::Permissions>) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    f.write_all(data)?;
    if let Some(perms) = perms {
        f.set_permissions(perms)?;
    }
    f.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::path::Path;

    fn ws() -> (tempfile::TempDir, Workspace) {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::new(dir.path().to_path_buf()).unwrap();
        (dir, ws)
    }

    fn names(v: &[Entry]) -> Vec<&str> {
        v.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn list_all_walks_and_truncates() {
        let (d, ws) = ws();
        std::fs::create_dir_all(d.path().join("d/e")).unwrap();
        std::fs::write(d.path().join("a.sql"), "").unwrap();
        std::fs::write(d.path().join("d/b.sql"), "").unwrap();
        std::fs::write(d.path().join("d/e/report.sql"), "").unwrap();
        let (all, truncated) = ws.list_all(100).unwrap();
        assert_eq!(names(&all), ["d", "e", "report.sql", "b.sql", "a.sql"]);
        assert!(!truncated);
        let (some, truncated) = ws.list_all(2).unwrap();
        assert_eq!(names(&some), ["d", "e"]);
        assert!(truncated);
    }

    #[test]
    fn list_dirs_first_sorted_hidden_excluded() {
        let (d, ws) = ws();
        std::fs::write(d.path().join("b.sql"), "").unwrap();
        std::fs::write(d.path().join("A.sql"), "").unwrap();
        std::fs::write(d.path().join(".hidden"), "").unwrap();
        std::fs::create_dir(d.path().join("zdir")).unwrap();
        let list = ws.list(&HashSet::new()).unwrap();
        assert_eq!(names(&list), ["zdir", "A.sql", "b.sql"]);
    }

    #[test]
    fn expanded_dir_shows_children_with_depth() {
        let (d, ws) = ws();
        std::fs::create_dir(d.path().join("zdir")).unwrap();
        std::fs::write(d.path().join("zdir/x.sql"), "").unwrap();
        std::fs::write(d.path().join("a.sql"), "").unwrap();
        let mut exp = HashSet::new();
        exp.insert(ws.root().join("zdir"));
        let list = ws.list(&exp).unwrap();
        assert_eq!(names(&list), ["zdir", "x.sql", "a.sql"]);
        assert_eq!(list[1].depth, 1);
        assert_eq!(list[0].depth, 0);
    }

    #[test]
    fn create_file_adds_extension_and_rejects_duplicate() {
        let (_d, ws) = ws();
        let root = ws.root().to_path_buf();
        let p = ws.create_file(&root, "q").unwrap();
        assert_eq!(p.file_name().unwrap(), "q.sql");
        assert!(p.exists());
        assert!(matches!(
            ws.create_file(&root, "q"),
            Err(WorkspaceError::AlreadyExists)
        ));
    }

    #[test]
    fn rejects_escape_and_bad_names() {
        let (_d, ws) = ws();
        let root = ws.root().to_path_buf();
        for bad in ["../x", "a/b", "a\\b", "", "  ", ".hid", ".."] {
            assert!(
                matches!(ws.create_file(&root, bad), Err(WorkspaceError::InvalidName)),
                "{bad:?}"
            );
        }
        assert!(matches!(
            ws.rename(Path::new("/etc/passwd"), "x"),
            Err(WorkspaceError::OutsideWorkspace)
        ));
        assert!(matches!(
            ws.delete(&root),
            Err(WorkspaceError::OutsideWorkspace)
        ));
        assert!(matches!(
            ws.create_dir(Path::new("/tmp"), "x"),
            Err(WorkspaceError::OutsideWorkspace)
        ));
    }

    #[test]
    fn rename_and_delete() {
        let (_d, ws) = ws();
        let root = ws.root().to_path_buf();
        let f = ws.create_file(&root, "a").unwrap();
        let g = ws.rename(&f, "b.sql").unwrap();
        assert!(!f.exists() && g.exists());
        let dir = ws.create_dir(&root, "sub").unwrap();
        ws.create_file(&dir, "n").unwrap();
        ws.delete(&dir).unwrap();
        assert!(!dir.exists());
        ws.delete(&g).unwrap();
        assert!(ws.list(&HashSet::new()).unwrap().is_empty());
    }

    #[test]
    fn crlf_roundtrip() {
        let (d, ws) = ws();
        let p = d.path().join("c.sql");
        std::fs::write(&p, b"a\r\nb\r\n").unwrap();
        let f = ws.read(&p).unwrap();
        assert_eq!(f.text, "a\nb\n");
        assert!(f.crlf);
        ws.write(&p, &f.text, true).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"a\r\nb\r\n");
        assert!(!d.path().join(".c.sql.tmp").exists());
        ws.write(&p, "x\n", false).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"x\n");
    }

    #[test]
    fn non_utf8_is_error() {
        let (d, ws) = ws();
        let p = d.path().join("bin.sql");
        std::fs::write(&p, [0xff, 0xfe]).unwrap();
        assert!(matches!(ws.read(&p), Err(WorkspaceError::NotUtf8)));
    }

    #[cfg(unix)]
    mod links {
        use super::*;
        use std::os::unix::fs::symlink;

        fn outside() -> tempfile::TempDir {
            let o = tempfile::tempdir().unwrap();
            std::fs::write(o.path().join("secret.sql"), "s").unwrap();
            o
        }

        #[test]
        fn read_write_through_escaping_link_rejected() {
            let (_d, ws) = ws();
            let o = outside();
            let l = ws.root().join("l.sql");
            symlink(o.path().join("secret.sql"), &l).unwrap();
            assert!(matches!(ws.read(&l), Err(WorkspaceError::OutsideWorkspace)));
            assert!(matches!(
                ws.write(&l, "x", false),
                Err(WorkspaceError::OutsideWorkspace)
            ));
            assert_eq!(
                std::fs::read_to_string(o.path().join("secret.sql")).unwrap(),
                "s"
            );
        }

        #[test]
        fn delete_inroot_link_removes_only_link() {
            let (_d, ws) = ws();
            let real = ws.create_dir(ws.root(), "real").unwrap();
            ws.create_file(&real, "f").unwrap();
            let l = ws.root().join("link");
            symlink(&real, &l).unwrap();
            ws.delete(&l).unwrap();
            assert!(l.symlink_metadata().is_err());
            assert!(real.join("f.sql").exists());
        }

        #[test]
        fn delete_escaping_and_dangling_links() {
            let (_d, ws) = ws();
            let o = outside();
            let l = ws.root().join("out");
            symlink(o.path(), &l).unwrap();
            ws.delete(&l).unwrap();
            assert!(l.symlink_metadata().is_err());
            assert!(o.path().join("secret.sql").exists());
            let dl = ws.root().join("dangling");
            symlink(ws.root().join("nope"), &dl).unwrap();
            ws.delete(&dl).unwrap();
            assert!(dl.symlink_metadata().is_err());
        }

        #[test]
        fn rename_moves_link_itself() {
            let (_d, ws) = ws();
            let real = ws.create_dir(ws.root(), "real").unwrap();
            let l = ws.root().join("link");
            symlink(&real, &l).unwrap();
            let n = ws.rename(&l, "link2").unwrap();
            assert!(n.symlink_metadata().is_ok() && real.exists());
        }

        #[test]
        fn list_hides_escaping_links_and_does_not_descend() {
            let (_d, ws) = ws();
            let o = outside();
            symlink(o.path(), ws.root().join("out")).unwrap();
            symlink(ws.root().join("nope"), ws.root().join("dangling")).unwrap();
            let real = ws.create_dir(ws.root(), "real").unwrap();
            symlink(&real, ws.root().join("good")).unwrap();
            let mut exp = HashSet::new();
            exp.insert(ws.root().join("out"));
            let list = ws.list(&exp).unwrap();
            assert_eq!(names(&list), ["good", "real"]);
            assert!(list[0].is_dir);
        }
    }

    #[test]
    fn write_recreates_a_file_deleted_externally() {
        let (d, ws) = ws();
        let p = ws.root().join("gone.sql");
        std::fs::write(&p, "old").unwrap();
        std::fs::remove_file(&p).unwrap();
        ws.write(&p, "new", false).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "new");
        assert!(!d.path().join(".gone.sql.tmp").exists());
        // The parent is still validated: no writing into a missing folder or
        // outside the root.
        assert!(ws
            .write(&ws.root().join("nodir/x.sql"), "x", false)
            .is_err());
        let o = tempfile::tempdir().unwrap();
        assert!(matches!(
            ws.write(&o.path().join("x.sql"), "x", false),
            Err(WorkspaceError::OutsideWorkspace)
        ));
        assert!(!o.path().join("x.sql").exists());
    }

    #[test]
    fn write_replaces_a_stale_temp_file() {
        let (_d, ws) = ws();
        let p = ws.root().join("s.sql");
        std::fs::write(&p, "old").unwrap();
        std::fs::write(ws.root().join(".s.sql.tmp"), "stale leftovers").unwrap();
        ws.write(&p, "new", false).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "new");
        assert!(!ws.root().join(".s.sql.tmp").exists());
    }

    #[cfg(unix)]
    #[test]
    fn write_does_not_follow_a_planted_temp_link() {
        use std::os::unix::fs::symlink;
        let (_d, ws) = ws();
        let o = tempfile::tempdir().unwrap();
        let victim = o.path().join("victim");
        std::fs::write(&victim, "keep").unwrap();
        let p = ws.root().join("a.sql");
        std::fs::write(&p, "old").unwrap();
        symlink(&victim, ws.root().join(".a.sql.tmp")).unwrap();
        ws.write(&p, "new", false).unwrap();
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "new");
        assert!(!p.symlink_metadata().unwrap().file_type().is_symlink());
    }

    #[cfg(unix)]
    #[test]
    fn write_preserves_the_file_mode() {
        use std::os::unix::fs::PermissionsExt;
        let (_d, ws) = ws();
        let p = ws.root().join("m.sql");
        std::fs::write(&p, "old").unwrap();
        for mode in [0o600, 0o640] {
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
            ws.write(&p, "new", false).unwrap();
            let got = p.metadata().unwrap().permissions().mode() & 0o777;
            assert_eq!(got, mode, "{got:o}");
        }
    }

    #[test]
    fn failed_rename_removes_temp_file() {
        let (d, ws) = ws();
        let p = d.path().join("t.sql");
        std::fs::write(&p, "a").unwrap();
        // Replace the target with a non-empty directory so the rename fails.
        std::fs::remove_file(&p).unwrap();
        std::fs::create_dir(&p).unwrap();
        std::fs::write(p.join("keep"), "").unwrap();
        assert!(ws.write(&p, "x", false).is_err());
        assert!(!d.path().join(".t.sql.tmp").exists());
    }

    #[test]
    fn case_only_rename() {
        let (_d, ws) = ws();
        let root = ws.root().to_path_buf();
        let a = ws.create_file(&root, "a.sql").unwrap();
        // A distinct name works as always, and an existing other file is
        // still refused.
        let g = ws.create_file(&root, "g.sql").unwrap();
        assert!(matches!(
            ws.rename(&a, "g.sql"),
            Err(WorkspaceError::AlreadyExists)
        ));
        assert!(g.exists());
        let up = ws.rename(&a, "A.sql").unwrap();
        assert_eq!(up.file_name().unwrap(), "A.sql");
        assert!(up.exists());
        let names: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.contains(&"A.sql".to_string()), "{names:?}");
        assert!(!names.contains(&"a.sql".to_string()), "{names:?}");
    }

    /// Whether `dir` tells names apart by case. Linux file systems do;
    /// macOS APFS (by default) does not, and there `A.sql` already names
    /// `a.sql` — the situation the tests below simulate elsewhere.
    fn case_sensitive(dir: &Path) -> bool {
        let probe = dir.join("case-probe");
        std::fs::write(&probe, "").unwrap();
        let sensitive = !dir.join("CASE-PROBE").exists();
        std::fs::remove_file(&probe).unwrap();
        sensitive
    }

    #[test]
    fn case_only_rename_on_a_case_insensitive_system_goes_through_a_temp_name() {
        let (_d, ws) = ws();
        let root = ws.root().to_path_buf();
        let a = ws.create_file(&root, "a.sql").unwrap();
        std::fs::write(&a, "body").unwrap();
        if case_sensitive(&root) {
            // Another entry with the name (a copy, or a hard link: a second
            // name of the file) is not the case-insensitive alias: refused.
            // (Neither can exist on a case-insensitive file system.)
            std::fs::write(root.join("A.sql"), "other").unwrap();
            assert!(matches!(
                ws.rename(&a, "A.sql"),
                Err(WorkspaceError::AlreadyExists)
            ));
            std::fs::remove_file(root.join("A.sql")).unwrap();
            std::fs::hard_link(&a, root.join("A.sql")).unwrap();
            assert!(matches!(
                ws.rename(&a, "A.sql"),
                Err(WorkspaceError::AlreadyExists)
            ));
            std::fs::remove_file(root.join("A.sql")).unwrap();
            // Simulates the file system: `A.sql` "exists" and the check
            // says it is the same file.
            std::fs::write(root.join("A.sql"), "alias").unwrap();
        }
        let to = ws
            .rename_with(&a, "A.sql", |_, _| true, |a, b| fs::rename(a, b))
            .unwrap();
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "body");
        assert!(!root
            .join(format!("a.sql.dbtui-rename-{}", std::process::id()))
            .exists());
        // A different name is never "the same file".
        ws.create_file(&root, "b.sql").unwrap();
        let d = ws.create_file(&root, "d.sql").unwrap();
        assert!(matches!(
            ws.rename_with(&d, "b.sql", |_, _| true, |a, b| fs::rename(a, b)),
            Err(WorkspaceError::AlreadyExists)
        ));
    }

    #[test]
    fn case_only_rename_second_step_failure_goes_back() {
        let (_d, ws) = ws();
        let root = ws.root().to_path_buf();
        let a = ws.create_file(&root, "a.sql").unwrap();
        std::fs::write(&a, "body").unwrap();
        // The target is listed (on a case-insensitive file system it
        // already is: it names `a.sql`). The second step fails; the first
        // and the way back work.
        let t = root.join("A.sql");
        let sensitive = case_sensitive(&root);
        if sensitive {
            std::fs::create_dir(&t).unwrap();
            std::fs::write(t.join("keep"), "").unwrap();
        }
        let calls = std::cell::Cell::new(0);
        assert!(ws
            .rename_with(
                &a,
                "A.sql",
                |_, _| true,
                |x, y| {
                    calls.set(calls.get() + 1);
                    if calls.get() == 2 {
                        Err(std::io::Error::other("boom"))
                    } else {
                        fs::rename(x, y)
                    }
                },
            )
            .is_err());
        assert_eq!(calls.get(), 3);
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "body");
        assert!(!root
            .join(format!("a.sql.dbtui-rename-{}", std::process::id()))
            .exists());
        if sensitive {
            assert!(t.join("keep").exists());
        }
    }

    #[test]
    fn case_only_rename_reports_where_a_failed_rollback_left_the_file() {
        let (_d, ws) = ws();
        let root = ws.root().to_path_buf();
        let a = ws.create_file(&root, "a.sql").unwrap();
        // The target is listed (as on a case-insensitive file system, where
        // it already is); the first step works, the second and the way back
        // fail.
        if case_sensitive(&root) {
            std::fs::create_dir(root.join("A.sql")).unwrap();
        }
        let calls = std::cell::Cell::new(0);
        let err = ws
            .rename_with(
                &a,
                "A.sql",
                |_, _| true,
                |x, y| {
                    calls.set(calls.get() + 1);
                    if calls.get() == 1 {
                        fs::rename(x, y)
                    } else {
                        Err(std::io::Error::other("boom"))
                    }
                },
            )
            .unwrap_err();
        let tmp = root.join(format!("a.sql.dbtui-rename-{}", std::process::id()));
        assert!(tmp.is_file());
        match err {
            WorkspaceError::RenameNotUndone { left_at, .. } => assert_eq!(left_at, tmp),
            e => panic!("{e}"),
        }
    }
}
