//! Following git automatically.
//!
//! A hacx repository that shares its folder with a git repository mirrors
//! git without any command: on first use the whole history is imported,
//! and afterwards every new git commit, pull or branch switch is picked up
//! the next time hx (or hxd) looks — before each `hx` command, and on every
//! change under `.git/` while hxd runs.
//!
//! - git's current branch `b` is imported as hacx branch `b` and HEAD
//!   follows it; `git/<b>` always records where git is.
//! - hacx's branch only fast-forwards: changes made in hacx and not yet
//!   exported are never thrown away; if both sides moved, the result says
//!   `diverged` and `hx merge git/<b>` joins them.
//! - git tags on imported commits become hacx tags.
//!
//! Off with `hx config git_sync off` (or `HX_NO_GIT_SYNC=1`). Lanes never
//! sync (they have no git of their own).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::Result;
use hx_core::{ObjectId, Repo, sync};
use serde::Serialize;

#[derive(Debug, Default, Serialize)]
pub struct SyncOut {
    pub branch: Option<String>,
    pub tip: Option<ObjectId>,
    /// Commits imported this time.
    pub imported: usize,
    /// The hacx branch fast-forwarded to git.
    pub moved: bool,
    /// HEAD switched to follow a git branch switch.
    pub switched: bool,
    /// Both hacx and git have changes the other lacks.
    pub diverged: bool,
    /// Git tags brought over.
    pub tags: Vec<String>,
}

/// Is this repository one that follows git?
pub fn follows_git(repo: &Repo) -> bool {
    repo.lane().is_none()
        && repo.config().git_sync
        && std::env::var("HX_NO_GIT_SYNC").map_or(true, |v| v.is_empty() || v == "0")
        && repo.root().join(".git").exists()
}

/// A hacx repository at the git root above `start`, created and imported
/// on first use. None when `start` is not inside a git repository.
pub fn open_or_adopt(start: &Path, progress: hx_git::Progress) -> Result<Option<Repo>> {
    let Some(root) = hx_git::git_root(start) else { return Ok(None) };
    let mut repo = match Repo::discover(&root) {
        // A hacx repo above the git root is someone else's: start our own.
        Ok(r) if r.root() == root => r,
        _ => Repo::init(&root)?,
    };
    sync(&mut repo, progress)?;
    Ok(Some(repo))
}

struct Lock(PathBuf);

impl Lock {
    /// Take the sync lock; None if another process holds it (a stale lock,
    /// older than an hour, is taken over).
    fn take(repo: &Repo) -> Option<Lock> {
        let p = repo.hacx_dir().join("git").join("sync.lock");
        let _ = fs::create_dir_all(p.parent()?);
        for _ in 0..2 {
            match fs::OpenOptions::new().write(true).create_new(true).open(&p) {
                Ok(_) => return Some(Lock(p)),
                Err(_) => {
                    let old = fs::metadata(&p)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| SystemTime::now().duration_since(t).ok())
                        .is_some_and(|age| age > Duration::from_secs(3600));
                    if !old {
                        return None;
                    }
                    let _ = fs::remove_file(&p);
                }
            }
        }
        None
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn synced_path(repo: &Repo) -> PathBuf {
    repo.hacx_dir().join("git").join("synced")
}

/// Bring hacx up to date with git. Cheap when nothing changed (reads a few
/// files under `.git/`). Returns None when there was nothing to do (or no
/// git, or another process is syncing right now).
pub fn sync(repo: &mut Repo, progress: hx_git::Progress) -> Result<Option<SyncOut>> {
    if !follows_git(repo) {
        return Ok(None);
    }
    let root = repo.root().to_path_buf();
    let gh = hx_git::git_head(&root)?;
    let Some(sha) = gh.sha.clone() else { return Ok(None) };
    let head = repo.head()?;
    let mark = format!("{sha} {}", gh.branch.as_deref().unwrap_or(""));
    let same_branch = gh.branch.is_none() || head.branch == gh.branch;
    if same_branch && fs::read_to_string(synced_path(repo)).is_ok_and(|s| s.trim() == mark) {
        return Ok(None);
    }
    let Some(_lock) = Lock::take(repo) else { return Ok(None) };

    let mut out = SyncOut { branch: gh.branch.clone(), ..Default::default() };
    let id = match hx_git::hx_for(repo, &sha)? {
        Some(id) => id,
        None => {
            hx_git::prepare(repo, &root)?;
            let r = hx_git::import_rev(repo, &root, &sha, progress)?;
            out.imported = r.imported;
            match r.tip {
                Some(t) => t,
                None => return Ok(None),
            }
        }
    };
    out.tip = Some(id);
    if let Some(b) = &gh.branch {
        repo.write_branch(&format!("git/{b}"), id)?;
        match repo.read_branch(b)? {
            None => {
                repo.write_branch(b, id)?;
                out.moved = true;
            }
            Some(l) if l == id => {}
            Some(l) => {
                if sync::reachable_changes(repo, &[id])?.contains(&l) {
                    repo.write_branch(b, id)?;
                    out.moved = true;
                } else if !sync::reachable_changes(repo, &[l])?.contains(&id) {
                    out.diverged = true;
                }
                // else: hacx is ahead (changes not exported yet) — keep them.
            }
        }
        if head.branch.as_deref() != Some(b.as_str()) {
            // git switched branches: its files are in the folder now.
            repo.set_head_branch(b)?;
            out.switched = true;
        }
    } else if head.branch.is_none() && head.id != Some(id) {
        repo.update_head(id)?;
        out.moved = true;
    }
    if out.imported > 0 {
        out.tags = import_git_tags(repo, &root).unwrap_or_default();
    }
    hx_core::repo::write_atomic(&synced_path(repo), mark.as_bytes())?;
    Ok(Some(out))
}

/// Create hacx tags for git tags on imported commits that hacx doesn't
/// have yet (oldest first, so each stack is measured from the previous).
pub fn import_git_tags(repo: &Repo, git_dir: &Path) -> Result<Vec<String>> {
    let mut gtags = hx_git::git_tags(repo, git_dir)?;
    gtags.sort_by_key(|t| (hx_core::Change::load(repo, t.target).map(|c| c.timestamp).unwrap_or(0), t.name.clone()));
    let mut out = Vec::new();
    for t in gtags {
        if crate::tags::validate_name(&t.name).is_err() || repo.tag_target(&t.name).is_some() {
            continue; // existing hacx tags win; export pushes them back to git
        }
        let opts = crate::tags::CreateOpts { message: t.message, profile: None, base: None, force: false };
        crate::tags::create(repo, &t.name, t.target, opts)?;
        out.push(t.name);
    }
    Ok(out)
}

/// One line for humans, None when nothing worth saying happened.
pub fn describe(o: &SyncOut) -> Option<String> {
    let mut parts = Vec::new();
    if o.imported > 0 {
        parts.push(format!("imported {} git commit(s)", o.imported));
    }
    if o.switched {
        parts.push(format!("followed git to branch {}", o.branch.as_deref().unwrap_or("?")));
    } else if o.moved {
        parts.push(format!("{} moved to {}", o.branch.as_deref().unwrap_or("HEAD"), o.tip.map(|t| t.short()).unwrap_or_default()));
    }
    if o.diverged {
        let b = o.branch.as_deref().unwrap_or("HEAD");
        parts.push(format!("{b} has hacx changes git lacks and git has new commits: hx merge git/{b}"));
    }
    if !o.tags.is_empty() {
        parts.push(format!("tags: {}", o.tags.join(", ")));
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
        assert!(ok.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&ok.stderr));
    }

    #[test]
    fn follows_git_without_commands() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        git(d, &["init", "-q", "-b", "main"]);
        git(d, &["config", "user.name", "t"]);
        git(d, &["config", "user.email", "t@t.invalid"]);
        git(d, &["config", "core.autocrlf", "false"]);
        fs::create_dir_all(d.join("src")).unwrap();
        fs::write(d.join("src/a.rs"), "fn a() {}\n").unwrap();
        fs::write(d.join(".gitignore"), "*.log\n").unwrap();
        fs::write(d.join("forced.log"), "kept\n").unwrap();
        git(d, &["add", "."]);
        git(d, &["add", "-f", "forced.log"]);
        git(d, &["commit", "-qm", "one"]);
        git(d, &["tag", "v1"]);

        // First use adopts the folder and imports everything.
        let mut repo = open_or_adopt(&d.join("src"), &mut |_, _| {}).unwrap().unwrap();
        assert_eq!(repo.head().unwrap().branch.as_deref(), Some("main"));
        assert!(repo.tag_target("v1").is_some());
        let st = crate::report(&repo, &crate::Side::Tree(&crate::flat_at(&repo, repo.head().unwrap().id).unwrap()), &crate::Side::Work(&hx_core::worktree::scan(&repo, false).unwrap()), false).unwrap();
        assert!(st.is_empty(), "clean after adoption (force-added file included): {st:?}");
        assert!(sync(&mut repo, &mut |_, _| {}).unwrap().is_none(), "nothing new");

        // A git commit shows up on its own.
        fs::write(d.join("src/a.rs"), "fn a() { 1 }\n").unwrap();
        git(d, &["commit", "-qam", "two"]);
        let o = sync(&mut repo, &mut |_, _| {}).unwrap().unwrap();
        assert_eq!((o.imported, o.moved), (1, true));
        assert_eq!(hx_core::Change::load(&repo, repo.head().unwrap().id.unwrap()).unwrap().summary(), "two");

        // So does a branch switch.
        git(d, &["checkout", "-qb", "feature"]);
        let o = sync(&mut repo, &mut |_, _| {}).unwrap().unwrap();
        assert!(o.switched);
        assert_eq!(repo.head().unwrap().branch.as_deref(), Some("feature"));

        // A hacx commit not yet exported is kept, not rewound.
        fs::write(d.join("src/b.rs"), "fn b() {}\n").unwrap();
        let mine = crate::commit(&mut repo, "hacx side".into(), None, None, false).unwrap().id;
        git(d, &["checkout", "-q", "main"]);
        git(d, &["checkout", "-q", "feature"]);
        sync(&mut repo, &mut |_, _| {}).unwrap();
        assert_eq!(repo.head().unwrap().id, Some(mine));
    }
}
