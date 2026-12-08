//! Bringing histories together: merge-base, tree merge, `hx merge`.
//!
//! A merge that needs a decision leaves state in the workspace's
//! `.hacx/MERGE` (the other parent, the message, which files conflicted).
//! Conflicted files get diff3-style markers named after the symbol; once
//! they are resolved, `hx commit` records a change with both parents.

use std::collections::{BTreeSet, HashSet, VecDeque};
use std::fs;
use std::path::PathBuf;

use anyhow::{Result, bail};
use hx_core::change::Change;
use hx_core::repo::write_atomic;
use hx_core::{FileEntry, FlatTree, ObjectId, ObjectKind, Repo, worktree};
use serde::{Deserialize, Serialize};

use crate::merge::{FileConflict, merge_file};
use crate::{checkout, flat_at};

/// Nearest common ancestor (by generations from `b`).
pub fn merge_base(repo: &Repo, a: ObjectId, b: ObjectId) -> Result<Option<ObjectId>> {
    let anc: HashSet<ObjectId> = hx_core::change::walk(repo, &[a])?.into_iter().map(|x| x.0).collect();
    let mut seen = HashSet::from([b]);
    let mut q = VecDeque::from([b]);
    while let Some(x) = q.pop_front() {
        if anc.contains(&x) {
            return Ok(Some(x));
        }
        for p in Change::load(repo, x)?.parents {
            if seen.insert(p) {
                q.push_back(p);
            }
        }
    }
    Ok(None)
}

pub fn is_ancestor(repo: &Repo, anc: ObjectId, of: ObjectId) -> Result<bool> {
    Ok(anc == of || merge_base(repo, anc, of)? == Some(anc))
}

#[derive(Debug, Default, Serialize)]
pub struct TreeMerge {
    #[serde(skip)]
    pub tree: FlatTree,
    /// Files both sides changed, merged cleanly.
    pub merged: Vec<String>,
    pub conflicts: Vec<FileConflict>,
}

/// Three-way merge of snapshots. Conflicted files hold marker text in the
/// result tree (for writing to the working copy, never for committing).
/// Files one side renamed (from, to) that the other side still has under
/// the old name.
fn side_renames(repo: &Repo, base: &FlatTree, side: &FlatTree, other: &FlatTree) -> Vec<(String, String)> {
    let changes = worktree::compare(base, side);
    crate::find_renames(&changes, |c| c.new.or(c.old).and_then(|id| repo.get_kind(id, ObjectKind::Blob).ok()))
        .into_iter()
        .filter(|r| other.contains_key(&r.from) && !other.contains_key(&r.to))
        .map(|r| (r.from, r.to))
        .collect()
}

pub fn merge_trees(repo: &Repo, base: &FlatTree, ours: &FlatTree, theirs: &FlatTree) -> Result<TreeMerge> {
    // A rename on one side is merged as an edit under the old name, then
    // moved: the other side's changes to that file follow it.
    let mut moves = side_renames(repo, base, ours, theirs);
    let theirs_moves = side_renames(repo, base, theirs, ours);
    let (mut ours, mut theirs) = (ours.clone(), theirs.clone());
    for (from, to) in &moves {
        if let Some(e) = ours.remove(to) {
            ours.insert(from.clone(), e);
        }
    }
    for (from, to) in theirs_moves {
        if let Some(e) = theirs.remove(&to) {
            theirs.insert(from.clone(), e);
            moves.push((from, to));
        }
    }
    let (ours, theirs) = (&ours, &theirs);
    let mut out = merge_paths(repo, base, ours, theirs)?;
    for (from, to) in &moves {
        if let Some(e) = out.tree.remove(from) {
            out.tree.insert(to.clone(), e);
        }
        for p in out.merged.iter_mut().chain(out.conflicts.iter_mut().map(|c| &mut c.path)) {
            if p == from {
                *p = to.clone();
            }
        }
        if !out.merged.contains(to) && !out.conflicts.iter().any(|c| &c.path == to) {
            out.merged.push(to.clone());
        }
    }
    Ok(out)
}

fn merge_paths(repo: &Repo, base: &FlatTree, ours: &FlatTree, theirs: &FlatTree) -> Result<TreeMerge> {
    let mut out = TreeMerge { tree: ours.clone(), ..Default::default() };
    let paths: BTreeSet<&String> = base.keys().chain(ours.keys()).chain(theirs.keys()).collect();
    let blob = |e: Option<&FileEntry>| -> Result<Option<Vec<u8>>> { e.map(|e| repo.get_kind(e.id, ObjectKind::Blob)).transpose().map_err(Into::into) };
    for p in paths {
        let (b, o, t) = (base.get(p), ours.get(p), theirs.get(p));
        if o == t || b == t {
            continue;
        }
        if b == o {
            match t {
                Some(e) => out.tree.insert(p.clone(), *e),
                None => out.tree.remove(p),
            };
            continue;
        }
        let m = merge_file(p, blob(b)?.as_deref(), blob(o)?.as_deref(), blob(t)?.as_deref());
        // Exec bit: whichever side changed it.
        let exec = match (b, o, t) {
            (Some(b), Some(o), Some(t)) => if o.exec != b.exec { o.exec } else { t.exec },
            (_, Some(o), _) => o.exec,
            (_, _, Some(t)) => t.exec,
            _ => false,
        };
        match m.content {
            Some(c) => out.tree.insert(p.clone(), FileEntry { id: repo.put(ObjectKind::Blob, &c)?, exec }),
            None => out.tree.remove(p),
        };
        if m.conflicts.is_empty() {
            out.merged.push(p.clone());
        } else {
            out.conflicts.push(FileConflict { path: p.clone(), conflicts: m.conflicts });
        }
    }
    Ok(out)
}

/// An unfinished merge in this workspace.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeState {
    pub other: ObjectId,
    pub label: String,
    pub message: String,
    pub conflicted: Vec<String>,
    /// Every path the merge wrote (restored by `--abort`).
    pub touched: Vec<String>,
}

fn state_path(repo: &Repo) -> PathBuf {
    repo.local_dir().join("MERGE")
}

pub fn state(repo: &Repo) -> Result<Option<MergeState>> {
    match fs::read(state_path(repo)) {
        Ok(b) => Ok(Some(serde_json::from_slice(&b)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn clear_state(repo: &Repo) -> Result<()> {
    match fs::remove_file(state_path(repo)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// Conflicted files that still contain markers.
pub fn unresolved(repo: &Repo, st: &MergeState) -> Vec<String> {
    st.conflicted
        .iter()
        .filter(|p| fs::read(repo.root().join(p)).is_ok_and(|b| crate::merge::has_markers(&b)))
        .cloned()
        .collect()
}

#[derive(Debug, Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum MergeOut {
    UpToDate,
    FastForward { to: ObjectId, files: Vec<String> },
    Merged { id: Option<ObjectId>, files: Vec<String>, merged: Vec<String> },
    Conflicts { files: Vec<String>, merged: Vec<String>, conflicts: Vec<FileConflict> },
}

/// Merge change `other` into the working copy and current branch. A clean
/// merge is committed right away unless `commit` is false.
pub fn merge(repo: &mut Repo, other: ObjectId, label: &str, message: Option<String>, commit: bool) -> Result<MergeOut> {
    if state(repo)?.is_some() {
        bail!("a merge is already in progress: resolve and `hx commit`, or `hx merge --abort`");
    }
    let head = repo.head()?.id;
    if let Some(h) = head
        && is_ancestor(repo, other, h)? {
            return Ok(MergeOut::UpToDate);
        }
    let base = match head {
        Some(h) => merge_base(repo, h, other)?,
        None => None,
    };
    if base == head {
        let files = checkout::update(repo, &flat_at(repo, head)?, &flat_at(repo, Some(other))?)?;
        repo.update_head(other)?;
        return Ok(MergeOut::FastForward { to: other, files });
    }
    let ours = flat_at(repo, head)?;
    let tm = merge_trees(repo, &flat_at(repo, base)?, &ours, &flat_at(repo, Some(other))?)?;
    // Refuses (before writing anything) if local edits sit on touched files.
    let files = checkout::update(repo, &ours, &tm.tree)?;
    let st = MergeState {
        other,
        label: label.to_string(),
        message: message.unwrap_or_else(|| format!("merge {label}")),
        conflicted: tm.conflicts.iter().map(|c| c.path.clone()).collect(),
        touched: worktree::compare(&ours, &tm.tree).into_iter().map(|c| c.path).collect(),
    };
    write_atomic(&state_path(repo), &serde_json::to_vec_pretty(&st)?)?;
    if !tm.conflicts.is_empty() {
        return Ok(MergeOut::Conflicts { files, merged: tm.merged, conflicts: tm.conflicts });
    }
    if !commit {
        return Ok(MergeOut::Merged { id: None, files, merged: tm.merged });
    }
    let out = crate::commit(repo, st.message.clone(), None, None, false)?;
    Ok(MergeOut::Merged { id: Some(out.id), files, merged: tm.merged })
}

/// Undo an unfinished merge: restore every path it wrote to HEAD.
pub fn abort(repo: &Repo) -> Result<Vec<String>> {
    let Some(st) = state(repo)? else { bail!("no merge in progress") };
    checkout::force(repo, &flat_at(repo, repo.head()?.id)?, &st.touched)?;
    clear_state(repo)?;
    Ok(st.touched)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkout::switch;

    fn write(r: &Repo, p: &str, s: &str) {
        fs::write(r.root().join(p), s).unwrap();
    }

    fn commit(r: &mut Repo, msg: &str) -> ObjectId {
        crate::commit(r, msg.into(), None, Some("t".into()), false).unwrap().id
    }

    #[test]
    fn merge_clean_conflict_abort() {
        let tmp = tempfile::tempdir().unwrap();
        let mut repo = Repo::init(tmp.path()).unwrap();
        write(&repo, "a.rs", "fn a() {}\n\nfn b() {}\n");
        let base = commit(&mut repo, "base");
        switch(&repo, "feat", true).unwrap();
        write(&repo, "a.rs", "fn a() {}\n\nfn b() {}\n\nfn feat() {}\n");
        let feat = commit(&mut repo, "feat adds fn");
        switch(&repo, "main", false).unwrap();
        write(&repo, "a.rs", "fn a() {}\n\nfn b() {}\n\nfn main_fn() {}\n");
        commit(&mut repo, "main adds fn");
        assert_eq!(merge_base(&repo, repo.head().unwrap().id.unwrap(), feat).unwrap(), Some(base));

        // Both appended a function: clean, committed with two parents.
        match merge(&mut repo, feat, "feat", None, true).unwrap() {
            MergeOut::Merged { id: Some(id), merged, .. } => {
                assert_eq!(merged, vec!["a.rs".to_string()]);
                assert_eq!(Change::load(&repo, id).unwrap().parents.len(), 2);
            }
            other => panic!("{other:?}"),
        }
        let text = fs::read_to_string(repo.root().join("a.rs")).unwrap();
        assert!(text.contains("fn feat()") && text.contains("fn main_fn()"), "{text}");
        assert!(matches!(merge(&mut repo, feat, "feat", None, true).unwrap(), MergeOut::UpToDate));

        // Same function changed both ways: markers, commit refused until resolved.
        switch(&repo, "feat", false).unwrap();
        write(&repo, "a.rs", "fn a() { 1; }\n\nfn b() {}\n\nfn feat() {}\n");
        let feat2 = commit(&mut repo, "feat edits a");
        switch(&repo, "main", false).unwrap();
        let t = fs::read_to_string(repo.root().join("a.rs")).unwrap().replace("fn a() {}", "fn a() { 2; }");
        write(&repo, "a.rs", &t);
        commit(&mut repo, "main edits a");
        let before = fs::read_to_string(repo.root().join("a.rs")).unwrap();
        match merge(&mut repo, feat2, "feat", None, true).unwrap() {
            MergeOut::Conflicts { conflicts, .. } => assert_eq!(conflicts[0].conflicts[0].at, "a"),
            other => panic!("{other:?}"),
        }
        assert!(fs::read_to_string(repo.root().join("a.rs")).unwrap().contains("<<<<<<< ours (a)"));
        let err = crate::commit(&mut repo, "m".into(), None, None, false).unwrap_err();
        assert!(err.to_string().contains("unresolved"), "{err}");

        // Abort restores the file; merging again and resolving commits.
        abort(&repo).unwrap();
        assert_eq!(fs::read_to_string(repo.root().join("a.rs")).unwrap(), before);
        merge(&mut repo, feat2, "feat", None, true).unwrap();
        write(&repo, "a.rs", &before.replace("fn a() { 2; }", "fn a() { 3; }"));
        let id = commit(&mut repo, "resolve");
        assert_eq!(Change::load(&repo, id).unwrap().parents, vec![Change::load(&repo, id).unwrap().parents[0], feat2]);
        assert!(state(&repo).unwrap().is_none());
    }

    #[test]
    fn edits_follow_a_file_rename() {
        let tmp = tempfile::tempdir().unwrap();
        let mut repo = Repo::init(tmp.path()).unwrap();
        let body = "fn a() {\n    1;\n}\n\nfn b() {\n    2;\n}\n\nfn c() {\n    3;\n}\n";
        write(&repo, "old.rs", body);
        commit(&mut repo, "base");
        switch(&repo, "feat", true).unwrap();
        fs::remove_file(repo.root().join("old.rs")).unwrap();
        write(&repo, "new.rs", body);
        let feat = commit(&mut repo, "rename");
        switch(&repo, "main", false).unwrap();
        write(&repo, "old.rs", &body.replace("2;", "22;"));
        commit(&mut repo, "edit");
        match merge(&mut repo, feat, "feat", None, true).unwrap() {
            MergeOut::Merged { merged, .. } => assert_eq!(merged, vec!["new.rs".to_string()]),
            other => panic!("{other:?}"),
        }
        assert!(!repo.root().join("old.rs").exists());
        assert_eq!(fs::read_to_string(repo.root().join("new.rs")).unwrap(), body.replace("2;", "22;"));
    }
}
