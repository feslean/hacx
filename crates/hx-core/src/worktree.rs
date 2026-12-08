//! Working-copy scanning and comparison with snapshots.
//!
//! Ignore rules: `.gitignore` and `.hacxignore` files (gitignore syntax) are
//! honored everywhere; `.git/` and `.hacx/` are always skipped.

use std::fs;
use std::path::Path;

use serde::Serialize;

use crate::object::{self, ObjectId, ObjectKind};
use crate::repo::Eol;
use crate::tree::{FileEntry, FlatTree};
use crate::{Repo, Result};

pub const IGNORE_FILE: &str = ".hacxignore";

/// Apply the repository's line-ending policy to file content.
pub fn normalize(eol: Eol, data: Vec<u8>) -> Vec<u8> {
    if eol == Eol::Keep || data.contains(&0) || !data.windows(2).any(|w| w == b"\r\n") {
        return data;
    }
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        if data[i] == b'\r' && data.get(i + 1) == Some(&b'\n') {
            i += 1;
            continue;
        }
        out.push(data[i]);
        i += 1;
    }
    out
}

/// Read one working-copy file as it would be stored.
pub fn read_file(repo: &Repo, rel: &str) -> Result<Vec<u8>> {
    Ok(normalize(repo.config().eol, fs::read(repo.root().join(rel))?))
}

/// Walker over working-copy files, honoring ignore files.
fn walker(root: &Path) -> ignore::Walk {
    ignore::WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .git_exclude(false)
        .git_global(false)
        .require_git(false)
        .parents(false)
        .add_custom_ignore_filename(IGNORE_FILE)
        .filter_entry(|e| {
            if e.depth() == 0 || !e.file_type().is_some_and(|t| t.is_dir()) {
                return true;
            }
            let n = e.file_name();
            // Another repository inside this one (a nested clone, a git
            // worktree whose `.git` is a file, a submodule, a hacx repo) is
            // not part of it: skipped like git does.
            let p = e.path();
            !(n == ".git" || n == ".hacx" || p.join(".git").exists() || p.join(".hacx").is_dir())
        })
        .build()
}

fn exec_path(repo: &Repo) -> std::path::PathBuf {
    repo.local_dir().join("exec.json")
}

/// Pending exec-bit overrides (`hx chmod`), path -> executable. They win over
/// the filesystem until the next commit records them.
pub fn exec_overrides(repo: &Repo) -> std::collections::BTreeMap<String, bool> {
    fs::read(exec_path(repo)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Mark files executable or not, independent of the filesystem (Windows has
/// no exec bit). On Unix the file mode is changed too.
pub fn set_exec(repo: &Repo, paths: &[String], exec: bool) -> Result<()> {
    let mut ov = exec_overrides(repo);
    for p in paths {
        let full = repo.root().join(p);
        if !full.is_file() {
            return Err(std::io::Error::new(std::io::ErrorKind::NotFound, format!("{p} is not a file")).into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perm = fs::metadata(&full)?.permissions();
            let mode = perm.mode();
            perm.set_mode(if exec { mode | 0o111 } else { mode & !0o111 });
            fs::set_permissions(&full, perm)?;
        }
        ov.insert(p.clone(), exec);
    }
    crate::repo::write_atomic(&exec_path(repo), &serde_json::to_vec_pretty(&ov)?)?;
    Ok(())
}

/// Forget pending exec overrides (after a commit recorded them).
pub fn clear_exec_overrides(repo: &Repo) {
    let _ = fs::remove_file(exec_path(repo));
}

/// Scan the working copy. With `store`, blobs are written to the object store
/// (needed for commit); otherwise ids are only computed (status/diff).
///
/// Files whose size and mtime match the stat cache (`.hacx/index`) are not
/// re-read, so repeated scans cost roughly one `stat` per file.
pub fn scan(repo: &Repo, store: bool) -> Result<FlatTree> {
    let root = repo.root();
    // Tracked files are always scanned, even when an ignore rule matches them
    // (git keeps tracking force-added files). Off unix, this is also where a
    // file's exec bit comes from: those filesystems have none.
    let head: FlatTree = match repo.head()?.id {
        Some(id) => crate::tree::read_flat(repo, crate::Change::load(repo, id)?.tree)?,
        None => FlatTree::new(),
    };

    let overrides = exec_overrides(repo);
    let old_cache = StatCache::load(repo);
    let mut new_cache = StatCache::new(repo.config().eol);
    let mut out = FlatTree::new();
    let mut add = |rel: String, path: &Path, meta: Option<fs::Metadata>| -> Result<()> {
        let stat = meta.as_ref().map(|m| (m.len(), mtime_ns(m)));
        let cached = stat.and_then(|(size, mtime)| old_cache.lookup(&rel, size, mtime));
        let id = match cached {
            Some(id) if !store || repo.has(id) => id,
            _ => {
                let data = normalize(repo.config().eol, fs::read(path)?);
                if store { repo.put(ObjectKind::Blob, &data)? } else { object::encode(ObjectKind::Blob, &data).0 }
            }
        };
        if let Some((size, mtime)) = stat {
            new_cache.entries.insert(rel.clone(), CacheEntry { size, mtime_ns: mtime, id });
        }
        let exec = match overrides.get(&rel) {
            Some(x) => *x,
            None => is_exec(path) || (!cfg!(unix) && head.get(&rel).is_some_and(|e| e.exec)),
        };
        out.insert(rel, FileEntry { id, exec });
        Ok(())
    };
    let mut seen = std::collections::HashSet::new();
    for entry in walker(root) {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue, // unreadable entries are skipped, like git
        };
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let Some(rel) = rel_path(root, entry.path()) else { continue };
        seen.insert(rel.clone());
        add(rel, entry.path(), entry.metadata().ok())?;
    }
    for rel in head.keys() {
        if seen.contains(rel) {
            continue;
        }
        let path = root.join(rel);
        if let Ok(meta) = fs::symlink_metadata(&path)
            && meta.is_file()
        {
            add(rel.clone(), &path, Some(meta))?;
        }
    }
    if new_cache.entries != old_cache.entries || old_cache.eol != new_cache.eol {
        // Best effort: a failed cache write only costs speed next time.
        let _ = new_cache.save(repo);
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct CacheEntry {
    size: u64,
    mtime_ns: u128,
    id: ObjectId,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct StatCache {
    eol: Eol,
    /// When the cache was written. Entries modified within RACY_NS of this
    /// moment are not trusted: the file may have changed again in the same
    /// mtime tick ("racy git" problem).
    written_ns: u128,
    entries: std::collections::BTreeMap<String, CacheEntry>,
}

const RACY_NS: u128 = 2_000_000_000;

impl StatCache {
    fn new(eol: Eol) -> StatCache {
        StatCache { eol, written_ns: 0, entries: Default::default() }
    }

    fn path(repo: &Repo) -> std::path::PathBuf {
        repo.local_dir().join("index")
    }

    fn load(repo: &Repo) -> StatCache {
        fs::read(Self::path(repo))
            .ok()
            .and_then(|b| serde_json::from_slice::<StatCache>(&b).ok())
            .filter(|c| c.eol == repo.config().eol)
            .unwrap_or_else(|| StatCache::new(repo.config().eol))
    }

    fn lookup(&self, path: &str, size: u64, mtime_ns: u128) -> Option<ObjectId> {
        let e = self.entries.get(path)?;
        (e.size == size && e.mtime_ns == mtime_ns && mtime_ns + RACY_NS < self.written_ns).then_some(e.id)
    }

    fn save(&mut self, repo: &Repo) -> Result<()> {
        self.written_ns = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        crate::repo::write_atomic(&Self::path(repo), &serde_json::to_vec(self)?)
    }
}

fn mtime_ns(m: &fs::Metadata) -> u128 {
    m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos())
}

fn rel_path(root: &Path, p: &Path) -> Option<String> {
    let rel = p.strip_prefix(root).ok()?;
    let parts: Option<Vec<&str>> = rel.components().map(|c| c.as_os_str().to_str()).collect();
    Some(parts?.join("/"))
}

#[cfg(unix)]
fn is_exec(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(p).map(|m| m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

#[cfg(not(unix))]
fn is_exec(_: &Path) -> bool {
    false
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    /// Moved (and maybe edited); only produced by rename-aware reports.
    Renamed,
}

impl FileStatus {
    pub fn letter(self) -> char {
        match self {
            FileStatus::Added => 'A',
            FileStatus::Modified => 'M',
            FileStatus::Deleted => 'D',
            FileStatus::Renamed => 'R',
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct FileChange {
    pub path: String,
    pub status: FileStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old: Option<ObjectId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new: Option<ObjectId>,
}

/// File-level differences between two flat trees.
pub fn compare(old: &FlatTree, new: &FlatTree) -> Vec<FileChange> {
    let mut out = Vec::new();
    for (path, o) in old {
        match new.get(path) {
            None => out.push(FileChange { path: path.clone(), status: FileStatus::Deleted, old: Some(o.id), new: None }),
            Some(n) if n != o => {
                out.push(FileChange { path: path.clone(), status: FileStatus::Modified, old: Some(o.id), new: Some(n.id) })
            }
            _ => {}
        }
    }
    for (path, n) in new {
        if !old.contains_key(path) {
            out.push(FileChange { path: path.clone(), status: FileStatus::Added, old: None, new: Some(n.id) });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// Unified text diff; returns None for binary content.
pub fn unified_diff(path: &str, old: &[u8], new: &[u8], context: usize) -> Option<String> {
    if old.contains(&0) || new.contains(&0) {
        return None;
    }
    let (o, n) = (String::from_utf8_lossy(old), String::from_utf8_lossy(new));
    let diff = similar::TextDiff::from_lines(o.as_ref(), n.as_ref());
    Some(
        diff.unified_diff()
            .context_radius(context)
            .header(&format!("a/{path}"), &format!("b/{path}"))
            .to_string(),
    )
}

/// Count (added, removed) lines between two texts.
pub fn line_stats(old: &[u8], new: &[u8]) -> (usize, usize) {
    let (o, n) = (String::from_utf8_lossy(old), String::from_utf8_lossy(new));
    let diff = similar::TextDiff::from_lines(o.as_ref(), n.as_ref());
    let (mut add, mut del) = (0, 0);
    for c in diff.iter_all_changes() {
        match c.tag() {
            similar::ChangeTag::Insert => add += 1,
            similar::ChangeTag::Delete => del += 1,
            similar::ChangeTag::Equal => {}
        }
    }
    (add, del)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_skips_nested_repositories_like_git() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repo::init(tmp.path()).unwrap();
        let d = tmp.path();
        fs::write(d.join("a.txt"), "a").unwrap();
        // A git worktree: `.git` is a file pointing elsewhere.
        fs::create_dir_all(d.join(".claude/worktrees/w1/src")).unwrap();
        fs::write(d.join(".claude/worktrees/w1/.git"), "gitdir: elsewhere").unwrap();
        fs::write(d.join(".claude/worktrees/w1/src/b.txt"), "b").unwrap();
        // A nested clone and a nested hacx repo.
        fs::create_dir_all(d.join("vendor/clone/.git")).unwrap();
        fs::write(d.join("vendor/clone/c.txt"), "c").unwrap();
        Repo::init(d.join("sub")).unwrap();
        fs::write(d.join("sub/s.txt"), "s").unwrap();
        fs::write(d.join(".claude/settings.json"), "{}").unwrap();
        let t = scan(&repo, false).unwrap();
        let paths: Vec<&str> = t.keys().map(|k| k.as_str()).collect();
        assert_eq!(paths, vec![".claude/settings.json", "a.txt"], "{paths:?}");
    }

    #[test]
    fn scan_respects_ignores_and_normalizes() {
        let tmp = tempfile::tempdir().unwrap();
        let mut repo = Repo::init(tmp.path()).unwrap();
        let mut cfg = repo.config().clone();
        cfg.eol = Eol::Lf;
        repo.save_config(cfg).unwrap();
        fs::create_dir_all(tmp.path().join("src")).unwrap();
        fs::create_dir_all(tmp.path().join(".git")).unwrap();
        fs::write(tmp.path().join(".git/x"), "no").unwrap();
        fs::write(tmp.path().join("src/a.txt"), "l1\r\nl2\r\n").unwrap();
        fs::write(tmp.path().join("skip.log"), "no").unwrap();
        fs::write(tmp.path().join(".gitignore"), "*.log\n").unwrap();
        let flat = scan(&repo, true).unwrap();
        assert_eq!(scan(&repo, false).unwrap(), flat); // second scan via cache
        let keys: Vec<_> = flat.keys().cloned().collect();
        assert_eq!(keys, vec![".gitignore", "src/a.txt"]);
        assert_eq!(repo.get(flat["src/a.txt"].id).unwrap().1, b"l1\nl2\n");

        // A file the last change tracks stays tracked even though ignored.
        let mut tracked = flat.clone();
        tracked.insert("skip.log".into(), FileEntry { id: repo.put(ObjectKind::Blob, b"no").unwrap(), exec: false });
        let c = crate::Change {
            change_id: crate::change::new_change_id(),
            parents: vec![],
            tree: crate::tree::write_flat(&repo, &tracked).unwrap(),
            author: "t".into(),
            timestamp: 1,
            tz_offset: 0,
            message: "m\n".into(),
            intent: None,
            marks: vec![],
        };
        repo.update_head(c.store(&repo).unwrap()).unwrap();
        assert!(scan(&repo, false).unwrap().contains_key("skip.log"));
    }
}
