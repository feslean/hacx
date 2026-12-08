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

/// Scan the working copy. With `store`, blobs are written to the object store
/// (needed for commit); otherwise ids are only computed (status/diff).
pub fn scan(repo: &Repo, store: bool) -> Result<FlatTree> {
    let root = repo.root();
    let walker = ignore::WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .git_exclude(false)
        .git_global(false)
        .require_git(false)
        .parents(false)
        .add_custom_ignore_filename(IGNORE_FILE)
        .filter_entry(|e| {
            let n = e.file_name();
            !(e.depth() > 0 && e.file_type().is_some_and(|t| t.is_dir()) && (n == ".git" || n == ".hacx"))
        })
        .build();

    // Filesystems without an exec bit (Windows) keep the flag from the last change.
    let inherited: FlatTree = if cfg!(unix) {
        FlatTree::new()
    } else {
        match repo.head()?.id {
            Some(id) => crate::tree::read_flat(repo, crate::Change::load(repo, id)?.tree)?,
            None => FlatTree::new(),
        }
    };

    let mut out = FlatTree::new();
    for entry in walker {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue, // unreadable entries are skipped, like git
        };
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let Some(rel) = rel_path(root, entry.path()) else { continue };
        let data = normalize(repo.config().eol, fs::read(entry.path())?);
        let id = if store { repo.put(ObjectKind::Blob, &data)? } else { object::encode(ObjectKind::Blob, &data).0 };
        let exec = is_exec(entry.path()) || inherited.get(&rel).is_some_and(|e| e.exec);
        out.insert(rel, FileEntry { id, exec });
    }
    Ok(out)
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
}

impl FileStatus {
    pub fn letter(self) -> char {
        match self {
            FileStatus::Added => 'A',
            FileStatus::Modified => 'M',
            FileStatus::Deleted => 'D',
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
        let keys: Vec<_> = flat.keys().cloned().collect();
        assert_eq!(keys, vec![".gitignore", "src/a.txt"]);
        assert_eq!(repo.get(flat["src/a.txt"].id).unwrap().1, b"l1\nl2\n");
    }
}
