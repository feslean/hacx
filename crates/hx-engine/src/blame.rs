//! Line origin ("blame"): which change last touched each line.
//!
//! Walks back from the starting point, newest change first. At each change
//! the file is diffed against every parent in turn (first parent first):
//! lines a parent has are handed to it, lines no parent has were introduced
//! by that change. When a parent lacks the path, rename detection finds the
//! file it was moved from and the lines follow it there.

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use hx_core::change::Change;
use hx_core::{ObjectId, ObjectKind, Repo, tree, worktree};
use serde::Serialize;

/// Origin of one line.
#[derive(Debug, Clone, Serialize)]
pub struct LineOrigin {
    /// 1-based line number in the requested version.
    pub line: usize,
    /// None: the line is uncommitted (only in the working copy).
    pub change: Option<ObjectId>,
    /// 1-based line number in `change`'s version of the file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orig_line: Option<usize>,
}

/// Where to start blaming from.
pub enum Start {
    WorkingCopy,
    Change(ObjectId),
}

fn file_at(repo: &Repo, change: &Change, path: &str) -> Result<Option<(ObjectId, Vec<u8>)>> {
    match tree::lookup(repo, change.tree, path)? {
        Some(e) => Ok(Some((e.id, repo.get_kind(e.id, ObjectKind::Blob)?))),
        None => Ok(None),
    }
}

/// For each line of `new`, the matching line index in `old` (if unchanged).
fn line_map(old: &[u8], new: &[u8]) -> Vec<Option<usize>> {
    let (o, n) = (String::from_utf8_lossy(old), String::from_utf8_lossy(new));
    let diff = similar::TextDiff::from_lines(o.as_ref(), n.as_ref());
    let mut map = vec![None; diff.new_slices().len()];
    for op in diff.ops() {
        if let similar::DiffOp::Equal { old_index, new_index, len } = *op {
            for k in 0..len {
                map[new_index + k] = Some(old_index + k);
            }
        }
    }
    map
}

/// The file `path` (in `child`) was renamed from, as of `parent`.
fn renamed_from(repo: &Repo, parent: &Change, child: &Change, path: &str) -> Result<Option<(String, Vec<u8>)>> {
    let (old, new) = (tree::read_flat(repo, parent.tree)?, tree::read_flat(repo, child.tree)?);
    let changes = worktree::compare(&old, &new);
    let renames = crate::find_renames(&changes, |c| c.new.or(c.old).and_then(|id| repo.get_kind(id, ObjectKind::Blob).ok()));
    match renames.into_iter().find(|r| r.to == path) {
        Some(r) => {
            let id = old[&r.from].id;
            Ok(Some((r.from, repo.get_kind(id, ObjectKind::Blob)?)))
        }
        None => Ok(None),
    }
}

fn line_count(data: &[u8]) -> usize {
    String::from_utf8_lossy(data).lines().count()
}

/// Origins for every line of `path`.
pub fn blame(repo: &Repo, path: &str, start: Start) -> Result<Vec<LineOrigin>> {
    let (cur_id, mut cur_text) = match start {
        Start::WorkingCopy => (repo.head()?.id, worktree::read_file(repo, path)?),
        Start::Change(id) => {
            let c = Change::load(repo, id)?;
            match file_at(repo, &c, path)? {
                Some((_, data)) => (Some(id), data),
                None => bail!("{path} does not exist in {}", id.short()),
            }
        }
    };
    let total = line_count(&cur_text);
    let mut out: Vec<LineOrigin> = (1..=total).map(|line| LineOrigin { line, change: None, orig_line: None }).collect();
    // (final line index, line index in the version being examined)
    let mut pending: Vec<(usize, usize)> = (0..total).map(|i| (i, i)).collect();
    let Some(head) = cur_id else {
        // Working copy with no commits yet: everything is uncommitted.
        return Ok(out);
    };
    let mut cur_path = path.to_string();
    if matches!(start, Start::WorkingCopy) {
        // Working copy vs HEAD: unmatched lines are uncommitted.
        let c = Change::load(repo, head)?;
        let head_text = match file_at(repo, &c, path)? {
            Some((_, t)) => t,
            // Not committed under this path: every line is uncommitted.
            None => return Ok(out),
        };
        let map = line_map(&head_text, &cur_text);
        pending = pending.into_iter().filter_map(|(f, i)| map[i].map(|j| (f, j))).collect();
        cur_text = head_text;
        cur_path = path.to_string();
    }

    // Newest first; a (change, path) reached by two routes is merged.
    type Item = (ObjectId, Vec<u8>, Vec<(usize, usize)>);
    let mut queue: BTreeMap<(i64, String, String), Item> = BTreeMap::new();
    let ts = |id: ObjectId| -> Result<i64> { Ok(Change::load(repo, id)?.timestamp) };
    if !pending.is_empty() {
        queue.insert((ts(head)?, head.to_string(), cur_path), (head, cur_text, pending));
    }
    while let Some(((_, _, p), (id, text, mut pending))) = queue.pop_last() {
        let c = Change::load(repo, id)?;
        for parent in &c.parents {
            if pending.is_empty() {
                break;
            }
            let pc = Change::load(repo, *parent)?;
            let (pp, ptext) = match file_at(repo, &pc, &p)? {
                Some((_, t)) => (p.clone(), t),
                None => match renamed_from(repo, &pc, &c, &p)? {
                    Some(x) => x,
                    None => continue,
                },
            };
            let map = if ptext == text { (0..line_count(&text)).map(Some).collect() } else { line_map(&ptext, &text) };
            let (mut moved, mut rest) = (Vec::new(), Vec::new());
            for (f, i) in pending {
                match map.get(i).copied().flatten() {
                    Some(j) => moved.push((f, j)),
                    None => rest.push((f, i)),
                }
            }
            pending = rest;
            if !moved.is_empty() {
                let e = queue.entry((pc.timestamp, parent.to_string(), pp)).or_insert_with(|| (*parent, ptext, Vec::new()));
                e.2.extend(moved);
            }
        }
        for (f, i) in pending {
            out[f].change = Some(id);
            out[f].orig_line = Some(i + 1);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hx_core::change::new_change_id;
    use hx_core::tree::{FileEntry, FlatTree};

    fn commit(repo: &Repo, parent: Option<ObjectId>, text: &str) -> ObjectId {
        let blob = repo.put(ObjectKind::Blob, text.as_bytes()).unwrap();
        let mut flat = FlatTree::new();
        flat.insert("f.txt".into(), FileEntry { id: blob, exec: false });
        let t = tree::write_flat(repo, &flat).unwrap();
        let c = Change {
            change_id: new_change_id(),
            parents: parent.into_iter().collect(),
            tree: t,
            author: "t".into(),
            timestamp: 0,
            tz_offset: 0,
            message: "m".into(),
            intent: None,
            marks: Vec::new(),
        };
        let id = c.store(repo).unwrap();
        repo.update_head(id).unwrap();
        id
    }

    #[test]
    fn attributes_lines() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repo::init(tmp.path()).unwrap();
        let a = commit(&repo, None, "one\ntwo\nthree\n");
        let b = commit(&repo, Some(a), "one\nTWO\nthree\nfour\n");
        std::fs::write(tmp.path().join("f.txt"), "zero\none\nTWO\nthree\nfour\n").unwrap();

        let r = blame(&repo, "f.txt", Start::WorkingCopy).unwrap();
        let got: Vec<_> = r.iter().map(|o| o.change).collect();
        assert_eq!(got, vec![None, Some(a), Some(b), Some(a), Some(b)]);
        assert_eq!(r[3].orig_line, Some(3));

        let r = blame(&repo, "f.txt", Start::Change(a)).unwrap();
        assert!(r.iter().all(|o| o.change == Some(a)));
    }

    #[test]
    fn follows_renames_and_merge_parents() {
        let tmp = tempfile::tempdir().unwrap();
        let mut repo = Repo::init(tmp.path()).unwrap();
        let w = |p: &str, s: &str| std::fs::write(tmp.path().join(p), s).unwrap();
        let c = |r: &mut Repo, m: &str| crate::commit(r, m.into(), None, Some("t".into()), false).unwrap().id;
        w("a.txt", "one\ntwo\nthree\nfour\n");
        let base = c(&mut repo, "base");
        // Rename with an edit.
        std::fs::remove_file(tmp.path().join("a.txt")).unwrap();
        w("b.txt", "one\ntwo\nTHREE\nfour\n");
        let moved = c(&mut repo, "move");
        // A side branch edits line 1, merged back.
        crate::checkout::switch(&repo, "side", true).unwrap();
        w("b.txt", "ONE\ntwo\nTHREE\nfour\n");
        let side = c(&mut repo, "side");
        crate::checkout::switch(&repo, "main", false).unwrap();
        w("b.txt", "one\ntwo\nTHREE\nfour\nfive\n");
        let main = c(&mut repo, "main");
        crate::integrate::merge(&mut repo, side, "side", None, true).unwrap();
        let r = blame(&repo, "b.txt", Start::WorkingCopy).unwrap();
        let got: Vec<_> = r.iter().map(|o| o.change).collect();
        assert_eq!(got, vec![Some(side), Some(base), Some(moved), Some(base), Some(main)]);
    }
}
