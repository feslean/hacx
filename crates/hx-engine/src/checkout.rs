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

/// Rewrite the working copy from snapshot `from` to snapshot `to`. Only
/// paths that differ are touched; a path whose working file differs from
/// `from` (a local edit) aborts the whole update before anything is written.
/// Returns the paths written or removed.
pub fn update(repo: &Repo, from: &FlatTree, to: &FlatTree) -> Result<Vec<String>> {
    let changes = worktree::compare(from, to);
    if changes.is_empty() {
        return Ok(Vec::new());
    }
    let work = worktree::scan(repo, false)?;
    let id = |t: &FlatTree, p: &str| t.get(p).map(|e| e.id);
    let dirty: Vec<String> = changes
        .iter()
        .filter(|c| id(&work, &c.path) != id(from, &c.path) && id(&work, &c.path) != id(to, &c.path))
        .map(|c| c.path.clone())
        .collect();
    if !dirty.is_empty() {
        return Err(Dirty(dirty).into());
    }
    let root = repo.root();
    let mut out = Vec::with_capacity(changes.len());
    for c in &changes {
        let dest = root.join(&c.path);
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
    Ok(out)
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
