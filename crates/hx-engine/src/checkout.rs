//! Moving a working copy between snapshots without losing local edits.

use std::fs;
use std::path::Path;

use anyhow::{Result, bail};
use hx_core::worktree::{self, FileStatus};
use hx_core::{FlatTree, ObjectKind, Repo};

use crate::flat_at;

#[derive(Debug, thiserror::Error)]
#[error("uncommitted changes in {} would be overwritten; commit them first", .0.join(", "))]
pub struct Dirty(pub Vec<String>);

/// Local edits that could not be merged with incoming changes.
#[derive(Debug, thiserror::Error)]
#[error("local edits conflict with incoming changes: {}", .0.iter().map(|f| format!("{} ({})", f.path, f.conflicts.iter().map(|c| c.at.as_str()).collect::<Vec<_>>().join(", "))).collect::<Vec<_>>().join("; "))]
pub struct WorkConflicts(pub Vec<crate::merge::FileConflict>);

#[derive(Debug, Default, serde::Serialize)]
pub struct UpdateOut {
    /// Paths written or removed.
    pub files: Vec<String>,
    /// Paths where local edits were merged with the incoming version.
    pub merged: Vec<String>,
}

/// Like [`update`], but local edits to incoming paths are three-way merged
/// (symbol-aware) instead of refused. Nothing is written unless every such
/// merge is clean; otherwise the error is [`WorkConflicts`].
pub fn update_merging(repo: &Repo, from: &FlatTree, to: &FlatTree) -> Result<UpdateOut> {
    update_impl(repo, from, to, true)
}

/// Rewrite the working copy from snapshot `from` to snapshot `to`. Only
/// paths that differ are touched; a path whose working file differs from
/// `from` (a local edit) aborts the whole update before anything is written.
/// Returns the paths written or removed.
pub fn update(repo: &Repo, from: &FlatTree, to: &FlatTree) -> Result<Vec<String>> {
    Ok(update_impl(repo, from, to, false)?.files)
}

fn update_impl(repo: &Repo, from: &FlatTree, to: &FlatTree, merge: bool) -> Result<UpdateOut> {
    let changes = worktree::compare(from, to);
    if changes.is_empty() {
        return Ok(UpdateOut::default());
    }
    let work = worktree::scan(repo, false)?;
    let id = |t: &FlatTree, p: &str| t.get(p).map(|e| e.id);
    let dirty: Vec<String> = changes
        .iter()
        .filter(|c| id(&work, &c.path) != id(from, &c.path) && id(&work, &c.path) != id(to, &c.path))
        .map(|c| c.path.clone())
        .collect();
    // Local edits: refuse, or merge them with the incoming version.
    let mut merged: std::collections::BTreeMap<String, Option<Vec<u8>>> = Default::default();
    if !dirty.is_empty() {
        if !merge {
            return Err(Dirty(dirty).into());
        }
        let blob = |t: &FlatTree, p: &str| -> Result<Option<Vec<u8>>> { t.get(p).map(|e| repo.get_kind(e.id, ObjectKind::Blob)).transpose().map_err(Into::into) };
        let mut bad = Vec::new();
        for p in &dirty {
            let local = if work.contains_key(p) { Some(worktree::read_file(repo, p)?) } else { None };
            let m = crate::merge::merge_file(p, blob(from, p)?.as_deref(), local.as_deref(), blob(to, p)?.as_deref());
            if m.conflicts.is_empty() {
                merged.insert(p.clone(), m.content);
            } else {
                bad.push(crate::merge::FileConflict { path: p.clone(), conflicts: m.conflicts });
            }
        }
        if !bad.is_empty() {
            return Err(WorkConflicts(bad).into());
        }
    }
    let root = repo.root();
    let mut out = Vec::with_capacity(changes.len());
    for c in &changes {
        let dest = root.join(&c.path);
        if let Some(content) = merged.get(&c.path) {
            match content {
                Some(b) => fs::write(&dest, b)?,
                None => {
                    if dest.exists() {
                        fs::remove_file(&dest)?;
                    }
                    prune_dirs(root, dest.parent());
                }
            }
            out.push(c.path.clone());
            continue;
        }
        match (c.status, to.get(&c.path)) {
            (FileStatus::Deleted, _) | (_, None) => {
                if dest.exists() {
                    fs::remove_file(&dest)?;
                }
                prune_dirs(root, dest.parent());
            }
            (_, Some(e)) => {
                if id(&work, &c.path) != Some(e.id) {
                    if let Some(dir) = dest.parent() {
                        fs::create_dir_all(dir)?;
                    }
                    fs::write(&dest, repo.get_kind(e.id, ObjectKind::Blob)?)?;
                }
                set_exec(&dest, e.exec);
            }
        }
        out.push(c.path.clone());
    }
    let _ = worktree::scan(repo, false); // refresh the stat cache
    Ok(UpdateOut { files: out, merged: merged.into_keys().collect() })
}

/// Overwrite `paths` with their content in `tree` (removing those absent),
/// discarding whatever is in the working copy. Used by `merge --abort`.
pub fn force(repo: &Repo, tree: &FlatTree, paths: &[String]) -> Result<()> {
    let root = repo.root();
    for p in paths {
        let dest = root.join(p);
        match tree.get(p) {
            Some(e) => {
                if let Some(dir) = dest.parent() {
                    fs::create_dir_all(dir)?;
                }
                fs::write(&dest, repo.get_kind(e.id, ObjectKind::Blob)?)?;
                set_exec(&dest, e.exec);
            }
            None => {
                if dest.exists() {
                    fs::remove_file(&dest)?;
                }
                prune_dirs(root, dest.parent());
            }
        }
    }
    let _ = worktree::scan(repo, false);
    Ok(())
}

/// Remove now-empty directories up to (not including) the root.
fn prune_dirs(root: &Path, mut dir: Option<&Path>) {
    while let Some(d) = dir {
        if d == root || !d.starts_with(root) || fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
}

#[cfg(unix)]
fn set_exec(p: &Path, exec: bool) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(m) = fs::metadata(p) {
        let mut perm = m.permissions();
        let mode = perm.mode();
        perm.set_mode(if exec { mode | 0o111 } else { mode & !0o111 });
        let _ = fs::set_permissions(p, perm);
    }
}

#[cfg(not(unix))]
fn set_exec(_: &Path, _: bool) {}

#[derive(Debug, serde::Serialize)]
pub struct SwitchOut {
    pub branch: String,
    pub created: bool,
    pub files: Vec<String>,
}

/// Point HEAD at `branch` and update the working copy to its tip. With
/// `create`, the branch is made at the current change and no file moves.
pub fn switch(repo: &Repo, branch: &str, create: bool) -> Result<SwitchOut> {
    let head = repo.head()?;
    if create {
        if repo.read_branch(branch)?.is_some() {
            bail!("branch {branch} already exists");
        }
        let Some(id) = head.id else { bail!("nothing to branch from yet") };
        repo.write_branch(branch, id)?;
        repo.set_head_branch(branch)?;
        return Ok(SwitchOut { branch: branch.into(), created: true, files: Vec::new() });
    }
    let Some(target) = repo.read_branch(branch)? else { bail!("no branch {branch}") };
    let files = update(repo, &flat_at(repo, head.id)?, &flat_at(repo, Some(target))?)?;
    repo.set_head_branch(branch)?;
    Ok(SwitchOut { branch: branch.into(), created: false, files })
}
