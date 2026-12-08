//! Line origin ("blame"): which change last touched each line.
//!
//! Walks first parents from the starting point. At each change the file is
//! diffed against its parent; lines that don't survive into the parent were
//! introduced by that change. Lines are not followed across renames yet.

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

fn line_count(data: &[u8]) -> usize {
    String::from_utf8_lossy(data).lines().count()
}

/// Origins for every line of `path`.
pub fn blame(repo: &Repo, path: &str, start: Start) -> Result<Vec<LineOrigin>> {
    let (mut cur_id, mut cur_text) = match start {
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
    let mut is_worktree = matches!(start, Start::WorkingCopy);

    while !pending.is_empty() {
        let Some(id) = cur_id else {
            // Working copy with no commits yet: everything is uncommitted.
            break;
        };
        let c = Change::load(repo, id)?;
        if is_worktree {
            // Step 1: working copy vs HEAD. Unmatched lines are uncommitted.
            let head_text = file_at(repo, &c, path)?.map(|x| x.1);
            let Some(head_text) = head_text else { break };
            let map = line_map(&head_text, &cur_text);
            pending = pending.into_iter().filter_map(|(f, i)| map[i].map(|j| (f, j))).collect();
            cur_text = head_text;
            is_worktree = false;
            continue;
        }
        // cur_text is the file as of change `c`.
        let parent = c.parents.first().copied();
        let parent_file = match parent {
            Some(p) => file_at(repo, &Change::load(repo, p)?, path)?,
            None => None,
        };
        match parent_file {
            None => {
                for (f, i) in pending.drain(..) {
                    out[f].change = Some(id);
                    out[f].orig_line = Some(i + 1);
                }
            }
            Some((_, ptext)) => {
                if ptext != cur_text {
                    let map = line_map(&ptext, &cur_text);
                    let mut next = Vec::with_capacity(pending.len());
                    for (f, i) in pending {
                        match map[i] {
                            Some(j) => next.push((f, j)),
                            None => {
                                out[f].change = Some(id);
                                out[f].orig_line = Some(i + 1);
                            }
                        }
                    }
                    pending = next;
                }
                cur_text = ptext;
            }
        }
        cur_id = parent;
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
}
