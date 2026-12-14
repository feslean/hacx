//! Working-copy watcher → live events.
//!
//! Filesystem notifications are debounced (150 ms of quiet), then the working
//! copy is rescanned — cheap thanks to the stat cache — and compared with the
//! previous scan, so ignore rules are applied exactly as in `hx status`.
//!
//! Events (JSON text frames on /api/events):
//! - `files_changed`: `{ changes: [{ path, edit: added|modified|deleted, vs_head: FileReport|null, delta, by }] }`
//!   where `vs_head` is the file's full status against HEAD, symbols included,
//!   `delta` the symbols this edit itself changed (vs the previous scan), and
//!   `by` who most likely made the edit: an agent present in this
//!   workspace holding a lease on it, the one agent active here, else the
//!   workspace's own identity (usually the human); `agent` is set only when
//!   an agent was identified. Each edit is also forwarded to the hub.
//! - `lease_violation`: `{ path, target, holder, by }` when a live edit
//!   touches code leased by someone other than its editor.
//! - `head_changed`: `{ branch, head }` after a commit, amend or branch switch.
//! - `coord_changed`: `{ leases, lanes, marks }` when a lease, mark or lane changes.
//! - `tags_changed`: `{}` when a tag is created, moved or deleted.
//! - `git_import`: `{ done, total }` while git history is being imported
//!   (first open of a git repository, or a big pull).
//! - `git_synced`: `{ branch, tip, imported, moved, switched, diverged, tags, message }`
//!   after hacx picked up something git did (commit, pull, checkout); HEAD
//!   changes it causes also arrive as `head_changed`.
//!
//! Every event carries a `seq`; `/api/changes?since=` serves them to pollers.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::Result;
use hx_core::tree::FlatTree;
use hx_core::{Head, Repo, worktree};
use hx_engine::{Side, flat_at, report};
use notify::{RecursiveMode, Watcher};
use serde_json::json;

use crate::AppState;

const QUIET: Duration = Duration::from_millis(150);

pub fn start(state: Arc<AppState>) -> Result<notify::RecommendedWatcher> {
    let (tx, rx) = mpsc::channel();
    let mut watcher = notify::recommended_watcher(tx)?;
    watcher.watch(&state.root, RecursiveMode::Recursive)?;
    std::thread::Builder::new().name("hxd-watch".into()).spawn(move || run(state, rx))?;
    Ok(watcher)
}

#[derive(Default, Clone, Copy)]
struct Touched {
    work: bool,
    head: bool,
    coord: bool,
    tags: bool,
    git: bool,
}

fn is_relevant(root: &Path, p: &Path) -> Touched {
    let Ok(rel) = p.strip_prefix(root) else { return Touched::default() };
    let comps: Vec<_> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    match comps.first().map(String::as_str) {
        // git moved a branch, committed or switched: follow it.
        Some(".git") => Touched {
            git: matches!(comps.get(1).map(String::as_str), Some("HEAD" | "refs" | "packed-refs")) && !comps.last().is_some_and(|n| n.ends_with(".lock")),
            ..Default::default()
        },
        None => Touched::default(),
        Some(".hacx") => match comps.get(1).map(String::as_str) {
            Some("HEAD" | "refs") => Touched { head: true, ..Default::default() },
            // `.lock` is the lease lock: taken and dropped on every claim.
            Some("leases") => Touched { coord: !comps.get(2).is_some_and(|n| n.starts_with('.')), ..Default::default() },
            Some("marks" | "presence") => Touched { coord: true, ..Default::default() },
            Some("tags") => Touched { tags: true, ..Default::default() },
            // The registry (lanes/<name>.json), not files inside lane workspaces.
            Some("lanes") => Touched { coord: comps.len() == 3 && comps[2].ends_with(".json"), ..Default::default() },
            _ => Touched::default(),
        },
        Some(_) => Touched { work: true, ..Default::default() },
    }
}

fn coord_event(repo: &Repo) -> Result<serde_json::Value> {
    use hx_engine::{coord, lane};
    let lanes: Vec<_> = lane::list(repo)?.iter().map(|l| lane::status(repo, &l.name)).collect::<Result<_>>()?;
    let marks: Vec<_> = coord::marks(repo, None, None)?.into_iter().take(30).collect();
    Ok(json!({ "type": "coord_changed", "leases": coord::leases(repo)?, "lanes": lanes, "marks": marks, "presence": coord::presences(repo, 600) }))
}

fn run(state: Arc<AppState>, rx: mpsc::Receiver<notify::Result<notify::Event>>) {
    let root = state.root.clone();
    let Ok(repo) = state.repo() else { return };
    let mut last_scan: FlatTree = worktree::scan(&repo, false).unwrap_or_default();
    let mut last_head: Option<Head> = repo.head().ok();
    // Content of files as of the last edit we saw (for per-edit deltas).
    let mut seen: HashMap<String, Vec<u8>> = HashMap::new();

    loop {
        // Wait for the first event, then collect until things go quiet.
        let Ok(first) = rx.recv() else { return };
        let (mut work, mut head, mut coord, mut tags, mut git) = (false, false, false, false, false);
        let mut note = |ev: notify::Result<notify::Event>| {
            if let Ok(ev) = ev {
                for p in &ev.paths {
                    let t = is_relevant(&root, p);
                    work |= t.work;
                    head |= t.head;
                    coord |= t.coord;
                    tags |= t.tags;
                    git |= t.git;
                }
            }
        };
        note(first);
        while let Ok(ev) = rx.recv_timeout(QUIET) {
            note(ev);
        }

        if git {
            git_sync(&state);
        }
        // Re-open each round so config changes (eol, user) are picked up.
        let Ok(repo) = state.repo() else { continue };
        if head
            && let Ok(h) = repo.head()
                && Some(&h) != last_head.as_ref() {
                    crate::hub::head_moved(&state);
                    state.emit(json!({ "type": "head_changed", "branch": h.branch, "head": h.id }));
                    last_head = Some(h);
                    // A commit changes every file's status vs HEAD: let clients refresh.
                    work = true;
                }
        if tags {
            state.emit(json!({ "type": "tags_changed" }));
        }
        if coord {
            match coord_event(&repo) {
                Ok(ev) => state.emit(ev),
                Err(e) => state.emit(json!({ "type": "error", "error": format!("{e:#}") })),
            }
        }
        if work
            && let Err(e) = rescan(&state, &repo, &mut last_scan, &mut seen) {
                state.emit(json!({ "type": "error", "error": format!("{e:#}") }));
            }
    }
}

/// Pick up what git did, reporting import progress. The branch and HEAD
/// moves it makes reach clients through the `.hacx/` watch as usual.
pub fn git_sync(state: &AppState) {
    let Ok(mut repo) = state.repo() else { return };
    let mut last = std::time::Instant::now() - Duration::from_secs(1);
    let mut progress = |done: usize, total: usize| {
        *state.importing.lock().unwrap_or_else(|e| e.into_inner()) = Some((done, total));
        if done == total || last.elapsed() >= Duration::from_millis(250) {
            last = std::time::Instant::now();
            state.emit(json!({ "type": "git_import", "done": done, "total": total }));
        }
    };
    let r = hx_engine::gitsync::sync(&mut repo, &mut progress);
    *state.importing.lock().unwrap_or_else(|e| e.into_inner()) = None;
    match r {
        Ok(Some(o)) => {
            let message = hx_engine::gitsync::describe(&o);
            let mut ev = serde_json::to_value(&o).unwrap_or_default();
            ev["type"] = "git_synced".into();
            ev["message"] = message.into();
            state.emit(ev);
            if !o.tags.is_empty() {
                state.emit(json!({ "type": "tags_changed" }));
            }
        }
        Ok(None) => {}
        Err(e) => state.emit(json!({ "type": "error", "error": format!("following git: {e:#}") })),
    }
}

fn rescan(state: &AppState, repo: &Repo, last: &mut FlatTree, seen: &mut HashMap<String, Vec<u8>>) -> Result<()> {
    let now = worktree::scan(repo, false)?;
    let edits = worktree::compare(last, &now);
    *last = now.clone();
    if edits.is_empty() {
        return Ok(());
    }
    // Status vs HEAD for just the edited paths.
    let head = flat_at(repo, repo.head()?.id)?;
    let pick = |f: &FlatTree| -> FlatTree {
        edits.iter().filter_map(|e| f.get(&e.path).map(|v| (e.path.clone(), *v))).collect()
    };
    let (h, w) = (pick(&head), pick(&now));
    let reports = report(repo, &Side::Tree(&h), &Side::Work(&w), true)?;
    let me = hx_engine::coord::agent(repo);
    let mut violations = Vec::new();
    let changes: Vec<_> = edits
        .iter()
        .map(|e| {
            let vs_head = reports.iter().find(|r| r.path == e.path);
            // What this edit changed: previous content we saw, else HEAD's.
            let new = worktree::read_file(repo, &e.path).ok();
            let old = seen.get(&e.path).cloned().or_else(|| head.get(&e.path).and_then(|f| repo.get_kind(f.id, hx_core::ObjectKind::Blob).ok()));
            let delta = if new.as_ref().is_some_and(|n| n.len() < 4 << 20) || new.is_none() {
                hx_symbols::diff(&e.path, old.as_deref(), new.as_deref())
            } else {
                None
            };
            match &new {
                Some(n) if n.len() < 4 << 20 => {
                    seen.insert(e.path.clone(), n.clone());
                }
                _ => {
                    seen.remove(&e.path);
                }
            }
            let targets: Vec<String> = match &delta {
                Some(d) if !d.is_empty() => d.iter().map(|s| format!("{}::{}", e.path, s.path)).collect(),
                _ => vec![e.path.clone()],
            };
            let agent = hx_engine::coord::attribute(repo, &targets);
            let by = agent.clone().unwrap_or_else(|| me.clone());
            // A file that now matches HEAD was written by a pull, switch or
            // revert, not edited: nothing to tell the team or to check leases on.
            if vs_head.is_none() {
                return json!({ "path": e.path, "edit": e.status, "vs_head": vs_head, "delta": delta, "by": by, "agent": agent });
            }
            crate::hub::send(
                state,
                crate::hub::Edit {
                    path: e.path.clone(),
                    agent: agent.clone(),
                    symbols: delta.as_deref().unwrap_or_default().iter().map(|s| s.path.clone()).collect(),
                    text: crate::hub::text_for(new.as_deref()),
                },
            );
            for (target, l) in hx_engine::coord::lease_conflicts(repo, &by, &targets).unwrap_or_default() {
                violations.push(json!({ "type": "lease_violation", "path": e.path, "target": target, "lease": l.target, "holder": l.holder, "by": by }));
            }
            json!({ "path": e.path, "edit": e.status, "vs_head": vs_head, "delta": delta, "by": by, "agent": agent })
        })
        .collect();
    let paths: Vec<String> = changes.iter().filter_map(|c| c["path"].as_str().map(str::to_string)).collect();
    state.emit(json!({ "type": "files_changed", "changes": changes }));
    state.lsp.changed(&paths);
    for v in violations {
        state.emit(v);
    }
    Ok(())
}
