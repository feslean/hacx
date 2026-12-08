//! Working-copy watcher → live events.
//!
//! Filesystem notifications are debounced (150 ms of quiet), then the working
//! copy is rescanned — cheap thanks to the stat cache — and compared with the
//! previous scan, so ignore rules are applied exactly as in `hx status`.
//!
//! Events (JSON text frames on /api/events):
//! - `files_changed`: `{ changes: [{ path, edit: added|modified|deleted, vs_head: FileReport|null }] }`
//!   where `vs_head` is the file's full status against HEAD, symbols included.
//! - `head_changed`: `{ branch, head }` after a commit, amend or branch switch.
//! - `coord_changed`: `{ leases, lanes, marks }` when a lease, mark or lane changes.
//! - `tags_changed`: `{}` when a tag is created, moved or deleted.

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
}

fn is_relevant(root: &Path, p: &Path) -> Touched {
    let Ok(rel) = p.strip_prefix(root) else { return Touched::default() };
    let comps: Vec<_> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    match comps.first().map(String::as_str) {
        Some(".git") | None => Touched::default(),
        Some(".hacx") => match comps.get(1).map(String::as_str) {
            Some("HEAD" | "refs") => Touched { head: true, ..Default::default() },
            Some("leases" | "marks") => Touched { coord: true, ..Default::default() },
            Some("tags") => Touched { tags: true, ..Default::default() },
            // The registry (lanes/<name>.json), not files inside lane workspaces.
            Some("lanes") => Touched { coord: comps.len() == 3 && comps[2].ends_with(".json"), ..Default::default() },
            _ => Touched::default(),
        },
        Some(_) => Touched { work: true, ..Default::default() },
    }
}

fn coord_event(repo: &Repo) -> Result<String> {
    use hx_engine::{coord, lane};
    let lanes: Vec<_> = lane::list(repo)?.iter().map(|l| lane::status(repo, &l.name)).collect::<Result<_>>()?;
    let marks: Vec<_> = coord::marks(repo, None, None)?.into_iter().take(30).collect();
    Ok(json!({ "type": "coord_changed", "leases": coord::leases(repo)?, "lanes": lanes, "marks": marks }).to_string())
}

fn run(state: Arc<AppState>, rx: mpsc::Receiver<notify::Result<notify::Event>>) {
    let root = state.root.clone();
    let Ok(repo) = state.repo() else { return };
    let mut last_scan: FlatTree = worktree::scan(&repo, false).unwrap_or_default();
    let mut last_head: Option<Head> = repo.head().ok();

    loop {
        // Wait for the first event, then collect until things go quiet.
        let Ok(first) = rx.recv() else { return };
        let (mut work, mut head, mut coord, mut tags) = (false, false, false, false);
        let mut note = |ev: notify::Result<notify::Event>| {
            if let Ok(ev) = ev {
                for p in &ev.paths {
                    let t = is_relevant(&root, p);
                    work |= t.work;
                    head |= t.head;
                    coord |= t.coord;
                    tags |= t.tags;
                }
            }
        };
        note(first);
        while let Ok(ev) = rx.recv_timeout(QUIET) {
            note(ev);
        }

        // Re-open each round so config changes (eol, user) are picked up.
        let Ok(repo) = state.repo() else { continue };
        if head
            && let Ok(h) = repo.head()
                && Some(&h) != last_head.as_ref() {
                    let _ = state.events.send(json!({ "type": "head_changed", "branch": h.branch, "head": h.id }).to_string());
                    last_head = Some(h);
                    // A commit changes every file's status vs HEAD: let clients refresh.
                    work = true;
                }
        if tags {
            let _ = state.events.send(json!({ "type": "tags_changed" }).to_string());
        }
        if coord {
            match coord_event(&repo) {
                Ok(ev) => {
                    let _ = state.events.send(ev);
                }
                Err(e) => {
                    let _ = state.events.send(json!({ "type": "error", "error": format!("{e:#}") }).to_string());
                }
            }
        }
        if work
            && let Err(e) = rescan(&state, &repo, &mut last_scan) {
                let _ = state.events.send(json!({ "type": "error", "error": format!("{e:#}") }).to_string());
            }
    }
}

fn rescan(state: &AppState, repo: &Repo, last: &mut FlatTree) -> Result<()> {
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
    let changes: Vec<_> = edits
        .iter()
        .map(|e| {
            let vs_head = reports.iter().find(|r| r.path == e.path);
            json!({ "path": e.path, "edit": e.status, "vs_head": vs_head })
        })
        .collect();
    let _ = state.events.send(json!({ "type": "files_changed", "changes": changes }).to_string());
    Ok(())
}
