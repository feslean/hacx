//! Lanes: per-agent workspaces that share the store and stay close to a
//! shared branch.
//!
//! `create` makes branch `lane/<name>` at the tip of `onto` (e.g. `main`)
//! and a workspace for it (default `.hacx/lanes/<name>/`). `sync` brings
//! the lane up to date with `onto`: a fast-forward when the lane has no
//! changes of its own, otherwise its changes are replayed on top (keeping
//! their change ids) — as long as both sides touched different files. When
//! they touched the same files, nothing is rewritten and the overlap is
//! reported down to the symbols each side changed, so agents learn about a
//! collision while it is still small. `land` syncs, then fast-forwards
//! `onto` to the lane (updating the main working copy if it is on `onto`).

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use hx_core::change::Change;
use hx_core::repo::write_atomic;
use hx_core::{FlatTree, ObjectId, ObjectKind, Repo, tree, worktree};
use serde::{Deserialize, Serialize};

use crate::{checkout, flat_at};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lane {
    pub name: String,
    /// Workspace directory.
    pub path: PathBuf,
    /// The lane's own branch, `lane/<name>`.
    pub branch: String,
    /// Shared branch the lane follows and lands on.
    pub onto: String,
    /// Tip of `onto` the lane was last synced with.
    pub base: ObjectId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    pub created: i64,
}

fn registry(repo: &Repo) -> PathBuf {
    repo.hacx_dir().join("lanes")
}

fn file(repo: &Repo, name: &str) -> PathBuf {
    registry(repo).join(format!("{name}.json"))
}

fn save(repo: &Repo, l: &Lane) -> Result<()> {
    Ok(write_atomic(&file(repo, &l.name), &serde_json::to_vec_pretty(l)?)?)
}

pub fn load(repo: &Repo, name: &str) -> Result<Lane> {
    let b = fs::read(file(repo, name)).with_context(|| format!("no lane {name}"))?;
    Ok(serde_json::from_slice(&b)?)
}

pub fn list(repo: &Repo) -> Result<Vec<Lane>> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(registry(repo)) else { return Ok(out) };
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "json")
            && let Some(l) = fs::read(&p).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
                out.push(l);
            }
    }
    out.sort_by(|a: &Lane, b| a.name.cmp(&b.name));
    Ok(out)
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && !name.starts_with(['.', '-']) && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

/// First-parent changes from `tip` back to (excluding) `stop`, newest first.
/// Errors if `stop` is not on that path.
fn chain(repo: &Repo, tip: ObjectId, stop: ObjectId) -> Result<Vec<(ObjectId, Change)>> {
    let mut out = Vec::new();
    let mut cur = tip;
    while cur != stop {
        let c = Change::load(repo, cur)?;
        let Some(&p) = c.parents.first() else { bail!("{} is not an ancestor of {}", stop.short(), tip.short()) };
        out.push((cur, c));
        cur = p;
    }
    Ok(out)
}

fn distance(repo: &Repo, tip: ObjectId, stop: ObjectId) -> usize {
    chain(repo, tip, stop).map_or(0, |c| c.len())
}

#[derive(Debug, Serialize)]
pub struct LaneStatus {
    pub name: String,
    pub path: PathBuf,
    pub branch: String,
    pub onto: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Lane changes not on `onto` yet.
    pub ahead: usize,
    /// `onto` changes the lane has not synced.
    pub behind: usize,
    pub tip: Option<ObjectId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_mark: Option<String>,
}

pub fn status(repo: &Repo, name: &str) -> Result<LaneStatus> {
    let l = load(repo, name)?;
    let tip = repo.read_branch(&l.branch)?;
    let onto = repo.read_branch(&l.onto)?;
    let last_mark = crate::coord::marks(repo, None, Some(Some(name)))?.into_iter().next().map(|m| m.summary);
    Ok(LaneStatus {
        ahead: tip.map_or(0, |t| distance(repo, t, l.base)),
        behind: onto.map_or(0, |o| distance(repo, o, l.base)),
        name: l.name,
        path: l.path,
        branch: l.branch,
        onto: l.onto,
        agent: l.agent,
        tip,
        last_mark,
    })
}

/// Create lane `name` following `onto` (default: the current branch).
pub fn create(repo: &Repo, name: &str, onto: Option<String>, path: Option<PathBuf>, agent: Option<String>) -> Result<Lane> {
    if !valid_name(name) {
        bail!("invalid lane name {name:?} (letters, digits, - _ .)");
    }
    if file(repo, name).exists() {
        bail!("lane {name} already exists");
    }
    let onto = match onto {
        Some(b) => b,
        None => repo.head()?.branch.context("HEAD is detached; pass --onto <branch>")?,
    };
    let base = repo.read_branch(&onto)?.with_context(|| format!("branch {onto} has no changes yet"))?;
    let branch = format!("lane/{name}");
    if repo.read_branch(&branch)?.is_some() {
        bail!("branch {branch} already exists");
    }
    let path = match path {
        Some(p) => std::path::absolute(p)?,
        None => registry(repo).join(name),
    };
    if path.exists() && fs::read_dir(&path)?.next().is_some() {
        bail!("{} exists and is not empty", path.display());
    }
    repo.write_branch(&branch, base)?;
    let lr = repo.init_lane(&path, name, &branch)?;
    checkout::update(&lr, &FlatTree::new(), &flat_at(repo, Some(base))?)?;
    let lane = Lane {
        name: name.into(),
        path: crate::display_path(path.canonicalize()?),
        branch,
        onto,
        base,
        agent,
        created: hx_core::change::now().0,
    };
    save(repo, &lane)?;
    Ok(lane)
}

/// Symbols one side changed in a file, relative to the common base.
fn changed_symbols(repo: &Repo, path: &str, base: &FlatTree, side: &FlatTree) -> Result<Vec<String>> {
    let read = |t: &FlatTree| -> Result<Option<Vec<u8>>> {
        Ok(match t.get(path) {
            Some(e) => Some(repo.get_kind(e.id, ObjectKind::Blob)?),
            None => None,
        })
    };
    let (o, n) = (read(base)?, read(side)?);
    Ok(hx_symbols::diff(path, o.as_deref(), n.as_deref())
        .unwrap_or_default()
        .into_iter()
        .map(|s| format!("{} {}", s.status.sigil(), s.path))
        .collect())
}

/// A file both sides changed that could not be merged automatically.
#[derive(Debug, Serialize)]
pub struct Overlap {
    pub path: String,
    /// Symbols changed on the lane since its base, `~ Name`.
    pub lane: Vec<String>,
    /// Symbols changed on `onto` since the lane's base.
    pub onto: Vec<String>,
    /// Where exactly the merge failed.
    pub conflicts: Vec<crate::merge::Conflict>,
    /// The conflict is in uncommitted lane edits.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub uncommitted: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case", tag = "result")]
pub enum SyncOut {
    UpToDate,
    FastForward {
        to: ObjectId,
        files: Vec<String>,
        /// Files whose uncommitted edits were merged with incoming changes.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        merged: Vec<String>,
    },
    Rebased {
        onto: ObjectId,
        replayed: usize,
        tip: ObjectId,
        files: Vec<String>,
        /// Files both sides changed, merged symbol by symbol.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        merged: Vec<String>,
    },
    Conflict { overlaps: Vec<Overlap> },
}

/// Open the lane's own workspace.
fn workspace(l: &Lane) -> Result<Repo> {
    let lr = Repo::discover(&l.path).with_context(|| format!("lane workspace {} is missing", l.path.display()))?;
    if lr.lane() != Some(l.name.as_str()) {
        bail!("{} is not the workspace of lane {}", l.path.display(), l.name);
    }
    Ok(lr)
}

/// Bring lane `name` up to date with its `onto` branch.
pub fn sync(repo: &Repo, name: &str) -> Result<SyncOut> {
    let mut l = load(repo, name)?;
    let lr = workspace(&l)?;
    let onto_tip = lr.read_branch(&l.onto)?.with_context(|| format!("branch {} is gone", l.onto))?;
    let lane_tip = lr.read_branch(&l.branch)?.with_context(|| format!("branch {} is gone", l.branch))?;
    if onto_tip == l.base || onto_tip == lane_tip {
        if onto_tip != l.base {
            l.base = onto_tip;
            save(repo, &l)?;
        }
        return Ok(SyncOut::UpToDate);
    }
    let base_flat = flat_at(repo, Some(l.base))?;
    let onto_flat = flat_at(repo, Some(onto_tip))?;
    let tip_flat = flat_at(repo, Some(lane_tip))?;
    let ours = chain(repo, lane_tip, l.base)?;
    let overlap = |p: &str, conflicts, uncommitted| -> Result<Overlap> {
        Ok(Overlap {
            path: p.to_string(),
            lane: changed_symbols(repo, p, &base_flat, &tip_flat)?,
            onto: changed_symbols(repo, p, &base_flat, &onto_flat)?,
            conflicts,
            uncommitted,
        })
    };
    let work_conflicts = |e: anyhow::Error| -> Result<SyncOut> {
        match e.downcast::<checkout::WorkConflicts>() {
            Ok(wc) => Ok(SyncOut::Conflict { overlaps: wc.0.into_iter().map(|f| overlap(&f.path, f.conflicts, true)).collect::<Result<_>>()? }),
            Err(e) => Err(e),
        }
    };

    if ours.is_empty() {
        let up = match checkout::update_merging(&lr, &tip_flat, &onto_flat) {
            Ok(u) => u,
            Err(e) => return work_conflicts(e),
        };
        lr.write_branch(&l.branch, onto_tip)?;
        l.base = onto_tip;
        save(repo, &l)?;
        return Ok(SyncOut::FastForward { to: onto_tip, files: up.files, merged: up.merged });
    }

    // Replay the lane's changes, oldest first, on top of `onto`; files both
    // sides changed are merged symbol by symbol.
    let blob = |e: Option<&hx_core::FileEntry>| -> Result<Option<Vec<u8>>> { e.map(|e| repo.get_kind(e.id, ObjectKind::Blob)).transpose().map_err(Into::into) };
    let mut cur = onto_tip;
    let mut cur_flat = onto_flat.clone();
    let mut merged = std::collections::BTreeSet::new();
    let mut failed: std::collections::BTreeMap<String, Vec<crate::merge::Conflict>> = Default::default();
    for (_, c) in ours.iter().rev() {
        let parent = flat_at(repo, c.parents.first().copied())?;
        let mine = tree::read_flat(repo, c.tree)?;
        for d in worktree::compare(&parent, &mine) {
            let (pe, me, ce) = (parent.get(&d.path), mine.get(&d.path), cur_flat.get(&d.path));
            if ce == pe || ce == me {
                match me {
                    Some(e) => cur_flat.insert(d.path, *e),
                    None => cur_flat.remove(&d.path),
                };
                continue;
            }
            let m = crate::merge::merge_file(&d.path, blob(pe)?.as_deref(), blob(ce)?.as_deref(), blob(me)?.as_deref());
            if !m.conflicts.is_empty() {
                failed.entry(d.path).or_default().extend(m.conflicts);
                continue;
            }
            let exec = me.or(ce).is_some_and(|e| e.exec);
            match m.content {
                Some(b) => cur_flat.insert(d.path.clone(), hx_core::FileEntry { id: repo.put(ObjectKind::Blob, &b)?, exec }),
                None => cur_flat.remove(&d.path),
            };
            merged.insert(d.path);
        }
        let replayed = Change { parents: vec![cur], tree: tree::write_flat(repo, &cur_flat)?, ..c.clone() };
        cur = replayed.store(repo)?;
    }
    if !failed.is_empty() {
        return Ok(SyncOut::Conflict { overlaps: failed.into_iter().map(|(p, c)| overlap(&p, c, false)).collect::<Result<_>>()? });
    }
    let up = match checkout::update_merging(&lr, &tip_flat, &cur_flat) {
        Ok(u) => u,
        Err(e) => return work_conflicts(e),
    };
    merged.extend(up.merged);
    lr.write_branch(&l.branch, cur)?;
    l.base = onto_tip;
    save(repo, &l)?;
    Ok(SyncOut::Rebased { onto: onto_tip, replayed: ours.len(), tip: cur, files: up.files, merged: merged.into_iter().collect() })
}

#[derive(Debug, Serialize)]
pub struct LandOut {
    pub sync: SyncOut,
    pub onto: String,
    /// Number of lane changes now on `onto`.
    pub landed: usize,
    pub tip: Option<ObjectId>,
    /// Files rewritten in the main working copy (when it is on `onto`).
    pub main_files: Vec<String>,
}

/// Sync, then fast-forward `onto` to the lane's tip.
pub fn land(repo: &Repo, name: &str) -> Result<LandOut> {
    let sync = sync(repo, name)?;
    let mut l = load(repo, name)?;
    if matches!(sync, SyncOut::Conflict { .. }) {
        return Ok(LandOut { sync, onto: l.onto, landed: 0, tip: None, main_files: Vec::new() });
    }
    let lane_tip = repo.read_branch(&l.branch)?.context("lane branch is gone")?;
    let onto_tip = repo.read_branch(&l.onto)?.context("onto branch is gone")?;
    let landed = distance(repo, lane_tip, onto_tip);
    if landed == 0 {
        return Ok(LandOut { sync, onto: l.onto, landed: 0, tip: Some(onto_tip), main_files: Vec::new() });
    }
    // Keep the main workspace consistent if it has `onto` checked out.
    let mut main_files = Vec::new();
    if let Ok(main) = Repo::discover(repo.main_root())
        && main.lane().is_none() && main.head()?.branch.as_deref() == Some(l.onto.as_str()) {
            main_files = checkout::update_merging(&main, &flat_at(repo, Some(onto_tip))?, &flat_at(repo, Some(lane_tip))?)
                .context("updating the main working copy")?
                .files;
        }
    repo.write_branch(&l.onto, lane_tip)?;
    l.base = lane_tip;
    save(repo, &l)?;
    Ok(LandOut { sync, onto: l.onto, landed, tip: Some(lane_tip), main_files })
}

#[derive(Debug, Serialize)]
pub struct RemoveOut {
    pub name: String,
    pub deleted_dir: bool,
}

/// Delete a lane: registry, branch and workspace. Refuses to drop unlanded
/// changes or uncommitted edits unless `force`.
pub fn remove(repo: &Repo, name: &str, force: bool) -> Result<RemoveOut> {
    let l = load(repo, name)?;
    if repo.lane() == Some(name) {
        bail!("cannot remove the lane you are in; run this from another workspace");
    }
    let st = status(repo, name)?;
    let ws = workspace(&l).ok();
    if !force {
        if st.ahead > 0 {
            bail!("lane {name} has {} change(s) not landed on {} (land it, or --force)", st.ahead, l.onto);
        }
        if let Some(lr) = &ws {
            let head = flat_at(lr, lr.head()?.id)?;
            let dirty = worktree::compare(&head, &worktree::scan(lr, false)?);
            if !dirty.is_empty() {
                bail!("lane {name} has uncommitted changes in {} file(s) (--force to drop them)", dirty.len());
            }
        }
    }
    let deleted_dir = match ws {
        Some(_) => {
            fs::remove_dir_all(&l.path).with_context(|| format!("removing {}", l.path.display()))?;
            true
        }
        None => false,
    };
    repo.delete_branch(&l.branch)?;
    fs::remove_file(file(repo, name))?;
    Ok(RemoveOut { name: name.into(), deleted_dir })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(r: &Repo, p: &str, s: &str) {
        fs::write(r.root().join(p), s).unwrap();
    }

    fn commit(r: &Repo, msg: &str) -> ObjectId {
        let mut r = Repo::discover(r.root()).unwrap();
        crate::commit(&mut r, msg.into(), None, Some("t".into()), false).unwrap().id
    }

    #[test]
    fn lane_lifecycle() {
        let tmp = tempfile::tempdir().unwrap();
        let main = Repo::init(tmp.path()).unwrap();
        write(&main, "a.rs", "fn a() {}\n");
        write(&main, "b.rs", "fn b() {}\nfn c() {}\n");
        let first_id = commit(&main, "first");

        let lane = create(&main, "ann", None, None, Some("ann".into())).unwrap();
        assert_eq!(lane.onto, "main");
        let lr = Repo::discover(&lane.path).unwrap();
        assert_eq!(lr.lane(), Some("ann"));
        assert_eq!(fs::read_to_string(lr.root().join("b.rs")).unwrap(), "fn b() {}\nfn c() {}\n");

        // Diverge on different files: sync replays the lane on top of main.
        write(&lr, "b.rs", "fn b() { 1; }\nfn c() {}\n");
        commit(&lr, "lane edits b");
        write(&main, "a.rs", "fn a() { 2; }\n");
        let main_tip = commit(&main, "main edits a");
        let st = status(&main, "ann").unwrap();
        assert_eq!((st.ahead, st.behind), (1, 1));
        match sync(&main, "ann").unwrap() {
            SyncOut::Rebased { replayed, onto, files, .. } => {
                assert_eq!(replayed, 1);
                assert_eq!(onto, main_tip);
                assert_eq!(files, vec!["a.rs".to_string()]);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(fs::read_to_string(lr.root().join("a.rs")).unwrap(), "fn a() { 2; }\n");
        let tip = lr.read_branch("lane/ann").unwrap().unwrap();
        assert_eq!(Change::load(&main, tip).unwrap().parents, vec![main_tip]);

        // Same file on both sides, different functions: merged symbol by symbol,
        // and an uncommitted lane edit in a third function is carried along.
        write(&lr, "b.rs", "fn b() { 1; }\nfn c() { 3; }\n");
        commit(&lr, "lane edits c");
        write(&main, "b.rs", "fn b() {}\nfn c() {}\nfn d() {}\n");
        commit(&main, "main adds d");
        write(&lr, "b.rs", "fn b() { 1; }\nfn c() { 3; }\n// local\n");
        match sync(&main, "ann").unwrap() {
            SyncOut::Rebased { replayed, merged, .. } => {
                assert_eq!(replayed, 2);
                assert_eq!(merged, vec!["b.rs".to_string()]);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(fs::read_to_string(lr.root().join("b.rs")).unwrap(), "fn b() { 1; }\nfn c() { 3; }\nfn d() {}\n// local\n");
        write(&lr, "b.rs", "fn b() { 1; }\nfn c() { 3; }\nfn d() {}\n");

        // Both change the same function: reported with the symbol, nothing rewritten.
        write(&lr, "b.rs", "fn b() { 5; }\nfn c() { 3; }\nfn d() {}\n");
        commit(&lr, "lane sets b to 5");
        write(&main, "b.rs", "fn b() { 6; }\nfn c() {}\nfn d() {}\n");
        commit(&main, "main sets b to 6");
        let before = lr.read_branch("lane/ann").unwrap();
        match sync(&main, "ann").unwrap() {
            SyncOut::Conflict { overlaps } => {
                assert_eq!(overlaps.len(), 1);
                assert_eq!(overlaps[0].path, "b.rs");
                assert_eq!(overlaps[0].conflicts[0].at, "b", "{:?}", overlaps[0]);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(lr.read_branch("lane/ann").unwrap(), before);
        assert!(remove(&main, "ann", false).is_err(), "unlanded changes are protected");

        // Main backs out its b() change; the lane can now land.
        write(&main, "b.rs", "fn b() {}\nfn c() {}\nfn d() {}\n");
        commit(&main, "main reverts b");
        let out = land(&main, "ann").unwrap();
        assert_eq!(out.landed, 3, "{out:?}");
        assert_eq!(main.read_branch("main").unwrap(), out.tip);
        assert_eq!(fs::read_to_string(main.root().join("b.rs")).unwrap(), "fn b() { 5; }\nfn c() { 3; }\nfn d() {}\n");
        let head = flat_at(&main, main.head().unwrap().id).unwrap();
        assert!(worktree::compare(&head, &worktree::scan(&main, false).unwrap()).is_empty(), "main working copy matches its HEAD");

        let rm = remove(&main, "ann", false).unwrap();
        assert!(rm.deleted_dir);
        assert!(list(&main).unwrap().is_empty());
        assert!(main.read_branch("lane/ann").unwrap().is_none());
        let _ = first_id;
    }

    #[test]
    fn switch_keeps_unrelated_edits_and_refuses_clobbering() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repo::init(tmp.path()).unwrap();
        write(&repo, "a.txt", "1\n");
        write(&repo, "b.txt", "1\n");
        commit(&repo, "one");
        checkout::switch(&repo, "feat", true).unwrap();
        write(&repo, "a.txt", "2\n");
        fs::create_dir_all(repo.root().join("d")).unwrap();
        write(&repo, "d/new.txt", "n\n");
        commit(&repo, "two");
        write(&repo, "b.txt", "local\n");
        let out = checkout::switch(&repo, "main", false).unwrap();
        assert_eq!(out.files, vec!["a.txt".to_string(), "d/new.txt".to_string()]);
        assert_eq!(fs::read_to_string(repo.root().join("a.txt")).unwrap(), "1\n");
        assert!(!repo.root().join("d").exists(), "emptied dirs are pruned");
        assert_eq!(fs::read_to_string(repo.root().join("b.txt")).unwrap(), "local\n", "unrelated edit kept");
        write(&repo, "a.txt", "mine\n");
        let err = checkout::switch(&repo, "feat", false).unwrap_err();
        assert!(err.to_string().contains("a.txt"), "{err}");
        assert_eq!(repo.head().unwrap().branch.as_deref(), Some("main"));
    }
}
