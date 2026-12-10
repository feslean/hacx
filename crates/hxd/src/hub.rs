//! Link to the organization's hub: publish this workspace's presence and
//! live edits, and relay everyone's sessions to Studio.
//!
//! Active when the repository has a remote with a token (`hx remote add`);
//! re-checked every few seconds, so adding one while hxd runs is enough.
//! Two threads: a publisher (posts state on every live edit and as a
//! heartbeat) and a poller (long-polls the hub and emits `org` events).
//!
//! `org` event: `{ type: "org", user, session, now, sessions, events }` —
//! `sessions` is every session on the hub (all repositories), `events` the
//! joins/edits/leaves/ref updates since the last one, `now` the hub's clock.
//!
//! Background fetch (a third thread): when the hub announces a push to a
//! followed branch (the current one, and `main`) of this repository — and
//! once after connecting, to catch up — fetch it, so `<remote>/<branch>` is
//! always current. Safeguards:
//! - it only writes objects and `<remote>/<branch>` refs of followed
//!   branches: never a local branch, HEAD, the working copy or other remote
//!   branches, and it never prunes (deleted branches go on a manual fetch);
//! - it takes the repository's fetch lock without waiting (a manual fetch,
//!   pull or push in progress wins; it retries a little later);
//! - pushes are batched and fetched after a random 0.5–2.5 s, so a team
//!   doesn't hit the hub at once; failures back off;
//! - `hx config auto_fetch off` turns it off.
//!
//! Auto-pull: when the hub has changes for the current branch, hxd then
//! fast-forwards it, only when that can't disturb anyone — the branch has no
//! changes of its own the hub lacks (a plain fast-forward, never a merge), no
//! merge is in progress, no uncommitted edit sits on a file the pull changes,
//! no lease claims one of those files, and no fetch, pull or push is running.
//! Otherwise nothing moves and the reason is reported. `hx config auto_pull
//! off` keeps fetching but never moves the branch.
//!
//! It then emits `{ type: "remote_updated", updated, incoming, pulled, held,
//! by }`: `pulled` is `{ branch, from, to, count, files }` when the branch
//! was fast-forwarded, else `incoming` is what the current branch doesn't
//! have yet and `held` why it wasn't pulled. While the branch is behind, the
//! event is also kept in the `org` state as `behind`, so a client that
//! connects later still sees it; any move of HEAD clears it.

use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use hx_core::{Repo, worktree};
use hx_engine::{Side, flat_at, report};
use hx_remote::{Hub, Remote};
use serde_json::{Value, json};

use crate::AppState;

/// One live edit to forward: path, editing agent (None = the person),
/// symbols it touched, the file's text now.
pub struct Edit {
    pub path: String,
    pub agent: Option<String>,
    pub symbols: Vec<String>,
    pub text: Option<String>,
}

const MAX_TEXT: usize = 256 * 1024;
const HEARTBEAT: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct Org {
    pub remote: Option<Value>,
    pub user: Option<String>,
    pub session: String,
    pub connected: bool,
    pub error: Option<String>,
    pub now: i64,
    pub sessions: Value,
    /// The last background fetch's error, if it failed.
    pub fetch_error: Option<String>,
    /// The last `remote_updated` event while the current branch is behind
    /// (cleared once it isn't), for clients that connect later.
    pub behind: Option<Value>,
}

impl Org {
    pub fn to_json(&self) -> Value {
        json!({
            "remote": self.remote, "user": self.user, "session": self.session, "connected": self.connected,
            "error": self.error, "fetch_error": self.fetch_error, "behind": self.behind, "now": self.now, "sessions": if self.sessions.is_null() { json!([]) } else { self.sessions.clone() },
        })
    }
}

pub fn machine_name() -> String {
    std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_else(|_| "machine".into())
}

/// Hand a live edit to the publisher (no-op without a hub).
pub fn send(state: &AppState, edit: Edit) {
    if let Some(tx) = state.hub_tx.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = tx.send(edit);
    }
}

pub fn text_for(bytes: Option<&[u8]>) -> Option<String> {
    let b = bytes?;
    if b.len() > MAX_TEXT {
        return None;
    }
    String::from_utf8(b.to_vec()).ok()
}

fn set<F: FnOnce(&mut Org)>(state: &AppState, f: F) {
    f(&mut state.org.lock().unwrap_or_else(|e| e.into_inner()));
}

/// HEAD moved (a pull, commit or switch): what was waiting may be stale.
pub fn head_moved(state: &AppState) {
    set(state, |o| o.behind = None);
}

fn remote(state: &AppState) -> Option<Remote> {
    let repo = state.repo().ok()?;
    hx_remote::default(&repo).ok().flatten().filter(|r| !r.token.is_empty())
}

pub fn start(state: Arc<AppState>) {
    let (tx, rx) = mpsc::channel::<Edit>();
    *state.hub_tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    let session = crate::new_token()[..20].to_string();
    set(&state, |o| o.session = session.clone());
    let (ftx, frx) = mpsc::channel::<Option<String>>();
    let s1 = state.clone();
    let s2 = state.clone();
    let _ = std::thread::Builder::new().name("hxd-hub-pub".into()).spawn(move || publish(s1, rx));
    let _ = std::thread::Builder::new().name("hxd-hub-fetch".into()).spawn(move || fetcher(s2, frx));
    let _ = std::thread::Builder::new().name("hxd-hub-poll".into()).spawn(move || poll(state, ftx));
}

/// Branches fetched in the background: the current one and `main`.
fn followed(repo: &Repo) -> Vec<String> {
    let mut b = vec!["main".to_string()];
    if let Ok(h) = repo.head()
        && let Some(cur) = h.branch
        && !b.contains(&cur)
    {
        b.push(cur);
    }
    b
}

/// A push event from the hub that concerns a followed branch of this repository.
fn wants_fetch(ev: &Value, repo_name: &str, followed: &[String]) -> bool {
    ev["type"] == "ref" && ev["repo"].as_str() == Some(repo_name) && ev["branch"].as_str().is_some_and(|b| followed.iter().any(|f| f == b))
}

fn jitter() -> Duration {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    Duration::from_millis(500 + (n % 2000) as u64)
}

/// Waits before retrying a background fetch that failed (then it waits for
/// the next push or reconnect).
const RETRY_BACKOFF: [Duration; 4] = [Duration::from_secs(5), Duration::from_secs(15), Duration::from_secs(60), Duration::from_secs(300)];

fn fetcher(state: Arc<AppState>, rx: mpsc::Receiver<Option<String>>) {
    while let Ok(first) = rx.recv() {
        // Batch pushes that arrive while we wait.
        let mut by: Vec<String> = first.into_iter().collect();
        std::thread::sleep(jitter());
        while let Ok(more) = rx.try_recv() {
            by.extend(more);
        }
        by.sort();
        by.dedup();
        let (mut tries, mut failures) = (0, 0);
        loop {
            match fetch_once(&state) {
                Ok(Some(ev)) => {
                    if let Some(mut ev) = ev {
                        ev["by"] = json!(by);
                        let behind = ev["incoming"].is_object().then(|| ev.clone());
                        set(&state, |o| o.behind = behind);
                        state.emit(ev);
                    }
                    set(&state, |o| o.fetch_error = None);
                    break;
                }
                // Another fetch, pull or push holds the lock: it may already
                // bring what we wanted; look again shortly.
                Ok(None) if tries < 5 => {
                    tries += 1;
                    std::thread::sleep(Duration::from_secs(3));
                }
                Ok(None) => break,
                // A network hiccup: try again, backing off, so a failed
                // catch-up doesn't wait for the next push.
                Err(e) => {
                    set(&state, |o| o.fetch_error = Some(format!("{e:#}")));
                    if failures >= RETRY_BACKOFF.len() {
                        break;
                    }
                    std::thread::sleep(RETRY_BACKOFF[failures]);
                    failures += 1;
                }
            }
        }
    }
}

/// `Ok(None)`: the lock was busy. `Ok(Some(None))`: nothing new, and the
/// current branch isn't behind.
fn fetch_once(state: &AppState) -> anyhow::Result<Option<Option<Value>>> {
    let mut repo = state.repo()?;
    if !repo.config().auto_fetch {
        return Ok(Some(None));
    }
    let Some(r) = hx_remote::default(&repo)?.filter(|r| !r.token.is_empty()) else { return Ok(Some(None)) };
    let name = r.name.clone();
    let opts = hx_remote::FetchOpts { only: Some(followed(&repo)), prune: false, wait: false };
    let Some(out) = hx_remote::fetch_with(&repo, r, &opts)? else { return Ok(None) };
    let mut incoming = match repo.head()?.branch {
        Some(b) => hx_remote::incoming(&repo, &name, &b)?,
        None => None,
    };
    // Also when nothing was new: what an earlier (manual) fetch brought may
    // still be waiting.
    if out.updated.is_empty() && incoming.is_none() {
        return Ok(Some(None));
    }
    let (mut pulled, mut held) = (None, None);
    if let Some(i) = &incoming {
        match auto_pull(&mut repo, i) {
            Pull::Off => {}
            Pull::Held(why) => held = Some(why),
            Pull::Done(p) => {
                pulled = Some(p);
                incoming = None;
            }
        }
    }
    Ok(Some(Some(json!({
        "type": "remote_updated", "remote": name, "updated": out.updated, "objects": out.objects,
        "incoming": incoming, "pulled": pulled, "held": held,
    }))))
}

enum Pull {
    /// `auto_pull` is off.
    Off,
    /// Not pulled, and why.
    Held(String),
    /// Fast-forwarded: `{ branch, from, to, count, files }`.
    Done(Value),
}

/// Fast-forward the current branch to `inc` when that can't disturb anyone
/// (see the module docs); otherwise say why not.
fn auto_pull(repo: &mut Repo, inc: &hx_remote::Incoming) -> Pull {
    if !repo.config().auto_pull {
        return Pull::Off;
    }
    match try_pull(repo, inc) {
        Ok(p) => p,
        Err(e) => Pull::Held(format!("{e:#}")),
    }
}

fn try_pull(repo: &mut Repo, inc: &hx_remote::Incoming) -> anyhow::Result<Pull> {
    use hx_engine::{checkout, coord, integrate};
    let held = |why: String| Ok(Pull::Held(why));
    if integrate::state(repo)?.is_some() {
        return held("a merge is in progress".into());
    }
    let head = repo.head()?;
    if let Some(h) = head.id
        && !integrate::is_ancestor(repo, h, inc.tip)?
    {
        return held(format!("{} has changes of its own that {} doesn't: `hx pull` merges them", inc.branch, inc.remote_branch));
    }
    let from = flat_at(repo, head.id)?;
    let to = flat_at(repo, Some(inc.tip))?;
    let touched = pull_touches(&from, &to);
    let work = worktree::scan(repo, false)?;
    let dirty: Vec<String> = worktree::compare(&from, &work).into_iter().map(|c| c.path).collect();
    if let Some(p) = touched.iter().find(|p| dirty.contains(p)) {
        return held(format!("uncommitted edits in {p}, which the pull changes"));
    }
    if let Some(l) = coord::leases(repo)?.into_iter().find(|l| claims_any(&l.target, &touched)) {
        return held(format!("{} has claimed {}, which the pull changes", l.holder, l.target));
    }
    // One fetch, pull or push at a time; a manual one wins.
    let Some(_lock) = hx_remote::FetchLock::take(repo, false)? else {
        return held("another fetch, pull or push is running".into());
    };
    if repo.head()?.id != head.id {
        return held(format!("{} moved meanwhile", inc.branch));
    }
    // Refuses before writing anything if a local edit appeared meanwhile.
    let files = checkout::update(repo, &from, &to)?;
    repo.update_head(inc.tip)?;
    Ok(Pull::Done(json!({ "branch": inc.branch, "from": head.id, "to": inc.tip, "count": inc.count, "files": files })))
}

/// Paths a fast-forward from `from` to `to` writes.
fn pull_touches(from: &hx_core::tree::FlatTree, to: &hx_core::tree::FlatTree) -> Vec<String> {
    worktree::compare(from, to).into_iter().map(|c| c.path).collect()
}

/// Does a lease on `target` (`path` or `path::Symbol`) cover one of `paths`?
fn claims_any(target: &str, paths: &[String]) -> bool {
    let path = target.split("::").next().unwrap_or(target);
    paths.iter().any(|p| p == path)
}

/// Files with uncommitted edits, as the hub wants them.
fn dirty_files(repo: &Repo) -> anyhow::Result<Vec<Value>> {
    let head = flat_at(repo, repo.head()?.id)?;
    let work = worktree::scan(repo, false)?;
    let reports = report(repo, &Side::Tree(&head), &Side::Work(&work), true)?;
    Ok(reports
        .into_iter()
        .map(|r| {
            let symbols: Vec<String> = r.symbols.as_deref().unwrap_or_default().iter().map(|s| s.path.clone()).collect();
            json!({ "path": r.path, "status": r.status, "added": r.added, "removed": r.removed, "symbols": symbols })
        })
        .collect())
}

fn build_state(state: &AppState, repo: &Repo, remote: &Remote, session: &str, edits: Vec<Edit>) -> anyhow::Result<Value> {
    let h = repo.head()?;
    let ws_agents: Vec<String> = hx_engine::coord::presences(repo, 600).into_iter().map(|p| p.agent).collect();
    let leases = hx_engine::coord::leases(repo).unwrap_or_default();
    let edits: Vec<Value> = edits.into_iter().map(|e| json!({ "path": e.path, "agent": e.agent, "symbols": e.symbols, "text": e.text })).collect();
    let _ = state;
    Ok(json!({
        "session": session, "repo": remote.repo, "machine": machine_name(),
        "branch": h.branch, "head": h.id, "agents": ws_agents, "leases": leases,
        "files": dirty_files(repo)?, "edits": edits,
    }))
}

fn publish(state: Arc<AppState>, rx: mpsc::Receiver<Edit>) {
    let session = state.org.lock().unwrap_or_else(|e| e.into_inner()).session.clone();
    let mut last_post = Instant::now() - HEARTBEAT;
    let mut pending: Vec<Edit> = Vec::new();
    loop {
        // Collect edits; a burst within 300 ms goes out as one post.
        match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(e) => {
                pending.push(e);
                while let Ok(e) = rx.recv_timeout(Duration::from_millis(300)) {
                    pending.push(e);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
        if pending.is_empty() && last_post.elapsed() < HEARTBEAT {
            continue;
        }
        let Some(r) = remote(&state) else {
            pending.clear();
            set(&state, |o| {
                o.remote = None;
                o.connected = false;
            });
            last_post = Instant::now();
            continue;
        };
        let result = (|| -> anyhow::Result<Value> {
            let repo = state.repo()?;
            // Keep only each file's latest edit.
            let mut latest: Vec<Edit> = Vec::new();
            for e in pending.drain(..) {
                latest.retain(|x| x.path != e.path);
                latest.push(e);
            }
            let body = build_state(&state, &repo, &r, &session, latest)?;
            Hub::new(r.clone())?.post_state(&body)
        })();
        last_post = Instant::now();
        match result {
            Ok(v) => set(&state, |o| {
                o.remote = Some(json!({ "name": r.name, "url": r.display_url(), "repo": r.repo }));
                o.user = v["user"].as_str().map(str::to_string);
                o.error = None;
            }),
            Err(e) => set(&state, |o| {
                o.remote = Some(json!({ "name": r.name, "url": r.display_url(), "repo": r.repo }));
                o.connected = false;
                o.error = Some(format!("{e:#}"));
            }),
        }
    }
}

fn poll(state: Arc<AppState>, fetch: mpsc::Sender<Option<String>>) {
    let mut since = 0u64;
    let mut caught_up = false;
    loop {
        let Some(r) = remote(&state) else {
            std::thread::sleep(Duration::from_secs(5));
            continue;
        };
        let repo_name = r.repo.clone();
        let res = Hub::new(r).and_then(|h| h.poll(since, 25));
        match res {
            Ok(v) => {
                since = v["seq"].as_u64().unwrap_or(since);
                // Pushes made while we were away, then each new one.
                let follow = state.repo().map(|r| followed(&r)).unwrap_or_default();
                if !caught_up {
                    caught_up = true;
                    let _ = fetch.send(None);
                }
                for ev in v["events"].as_array().into_iter().flatten() {
                    if wants_fetch(ev, &repo_name, &follow) {
                        let _ = fetch.send(ev["user"].as_str().map(str::to_string));
                    }
                }
                let (session, ev) = {
                    let mut o = state.org.lock().unwrap_or_else(|e| e.into_inner());
                    o.connected = true;
                    o.error = None;
                    o.user = v["user"].as_str().map(str::to_string).or(o.user.take());
                    o.now = v["now"].as_i64().unwrap_or(0);
                    o.sessions = v["sessions"].clone();
                    (o.session.clone(), o.to_json())
                };
                let mut ev = ev;
                ev["type"] = "org".into();
                ev["session"] = session.into();
                ev["events"] = v["events"].clone();
                state.emit(ev);
            }
            Err(e) => {
                set(&state, |o| {
                    o.connected = false;
                    o.error = Some(format!("{e:#}"));
                });
                // Catch up again after reconnecting.
                caught_up = false;
                std::thread::sleep(Duration::from_secs(5));
            }
        }
    }
}

/// End our session on the hub (best effort, at shutdown).
pub fn leave(state: &AppState) {
    let session = state.org.lock().unwrap_or_else(|e| e.into_inner()).session.clone();
    if let Some(r) = remote(state)
        && let Ok(h) = Hub::new(r)
    {
        let _ = h.leave(&session);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_pushes_to_followed_branches_of_this_repo_fetch() {
        let f = vec!["main".to_string(), "feature".to_string()];
        assert!(wants_fetch(&json!({ "type": "ref", "repo": "acme/app", "branch": "main", "user": "bob" }), "acme/app", &f));
        assert!(wants_fetch(&json!({ "type": "ref", "repo": "acme/app", "branch": "feature" }), "acme/app", &f));
        assert!(!wants_fetch(&json!({ "type": "ref", "repo": "acme/other", "branch": "main" }), "acme/app", &f));
        assert!(!wants_fetch(&json!({ "type": "ref", "repo": "acme/app", "branch": "experiment" }), "acme/app", &f));
        assert!(!wants_fetch(&json!({ "type": "edit", "repo": "acme/app", "branch": "main" }), "acme/app", &f));
    }

    #[test]
    fn leases_on_a_file_or_its_symbols_hold_the_pull() {
        let paths = vec!["src/a.rs".to_string()];
        assert!(claims_any("src/a.rs", &paths));
        assert!(claims_any("src/a.rs::Parser::parse", &paths));
        assert!(!claims_any("src/b.rs::x", &paths));
        assert!(!claims_any("src/a.rs.bak", &paths));
    }

    #[test]
    fn jitter_stays_in_range() {
        for _ in 0..50 {
            let j = jitter();
            assert!(j >= Duration::from_millis(500) && j < Duration::from_millis(2500));
        }
    }
}
