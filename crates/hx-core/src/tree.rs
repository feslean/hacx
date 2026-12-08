//! Directory snapshots.
//!
//! On disk a tree is a JSON list of entries sorted by name (deterministic, so
//! identical directories share an id). In memory most code works with a
//! [`FlatTree`]: `path -> file` with `/`-separated relative paths.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::object::{ObjectId, ObjectKind};
use crate::{Repo, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    File,
    Dir,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeEntry {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: EntryKind,
    pub id: ObjectId,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exec: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct FileEntry {
    pub id: ObjectId,
    pub exec: bool,
}

pub type FlatTree = BTreeMap<String, FileEntry>;

#[derive(Default)]
struct Node {
    files: BTreeMap<String, FileEntry>,
    dirs: BTreeMap<String, Node>,
}

/// Store a flat tree (blobs must already be stored) and return the root id.
pub fn write_flat(repo: &Repo, flat: &FlatTree) -> Result<ObjectId> {
    let mut root = Node::default();
    for (path, entry) in flat {
        let mut parts: Vec<&str> = path.split('/').collect();
        let file = parts.pop().expect("non-empty path");
        let mut node = &mut root;
        for dir in parts {
            node = node.dirs.entry(dir.to_string()).or_default();
        }
        node.files.insert(file.to_string(), *entry);
    }
    write_node(repo, &root)
}

fn write_node(repo: &Repo, node: &Node) -> Result<ObjectId> {
    let mut entries = Vec::with_capacity(node.files.len() + node.dirs.len());
    for (name, sub) in &node.dirs {
        entries.push(TreeEntry { name: name.clone(), kind: EntryKind::Dir, id: write_node(repo, sub)?, exec: false });
    }
    for (name, f) in &node.files {
        entries.push(TreeEntry { name: name.clone(), kind: EntryKind::File, id: f.id, exec: f.exec });
    }
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    repo.put(ObjectKind::Tree, &serde_json::to_vec(&entries)?)
}

/// Store one directory level (children already stored), in the same
/// canonical form as [`write_flat`], so ids match.
pub fn write_entries(repo: &Repo, mut entries: Vec<TreeEntry>) -> Result<ObjectId> {
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    repo.put(ObjectKind::Tree, &serde_json::to_vec(&entries)?)
}

pub fn read_entries(repo: &Repo, id: ObjectId) -> Result<Vec<TreeEntry>> {
    Ok(serde_json::from_slice(&repo.get_kind(id, ObjectKind::Tree)?)?)
}

/// Find one file in a tree without loading the whole tree.
pub fn lookup(repo: &Repo, root: ObjectId, path: &str) -> Result<Option<FileEntry>> {
    let mut id = root;
    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        let last = parts.peek().is_none();
        let Some(e) = read_entries(repo, id)?.into_iter().find(|e| e.name == part) else { return Ok(None) };
        match (e.kind, last) {
            (EntryKind::File, true) => return Ok(Some(FileEntry { id: e.id, exec: e.exec })),
            (EntryKind::Dir, false) => id = e.id,
            _ => return Ok(None),
        }
    }
    Ok(None)
}

/// Load a tree recursively into a flat map.
pub fn read_flat(repo: &Repo, id: ObjectId) -> Result<FlatTree> {
    let mut out = FlatTree::new();
    read_into(repo, id, "", &mut out)?;
    Ok(out)
}

fn read_into(repo: &Repo, id: ObjectId, prefix: &str, out: &mut FlatTree) -> Result<()> {
    for e in read_entries(repo, id)? {
        let path = if prefix.is_empty() { e.name } else { format!("{prefix}/{}", e.name) };
        match e.kind {
            EntryKind::Dir => read_into(repo, e.id, &path, out)?,
            EntryKind::File => {
                out.insert(path, FileEntry { id: e.id, exec: e.exec });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_roundtrip_and_determinism() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repo::init(tmp.path()).unwrap();
        let a = repo.put(ObjectKind::Blob, b"a").unwrap();
        let b = repo.put(ObjectKind::Blob, b"b").unwrap();
        let mut flat = FlatTree::new();
        flat.insert("src/main.rs".into(), FileEntry { id: a, exec: false });
        flat.insert("src/util/mod.rs".into(), FileEntry { id: b, exec: false });
        flat.insert("run.sh".into(), FileEntry { id: b, exec: true });
        let t1 = write_flat(&repo, &flat).unwrap();
        assert_eq!(read_flat(&repo, t1).unwrap(), flat);
        assert_eq!(write_flat(&repo, &flat).unwrap(), t1);
        assert_eq!(lookup(&repo, t1, "src/util/mod.rs").unwrap().unwrap().id, b);
        assert!(lookup(&repo, t1, "src/util").unwrap().is_none());
        assert!(lookup(&repo, t1, "nope.rs").unwrap().is_none());
    }
}
