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
}

impl Org {
    pub fn to_json(&self) -> Value {
        json!({
            "remote": self.remote, "user": self.user, "session": self.session, "connected": self.connected,
            "error": self.error, "now": self.now, "sessions": if self.sessions.is_null() { json!([]) } else { self.sessions.clone() },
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

fn remote(state: &AppState) -> Option<Remote> {
    let repo = state.repo().ok()?;
    hx_remote::default(&repo).ok().flatten().filter(|r| !r.token.is_empty())
}

pub fn start(state: Arc<AppState>) {
    let (tx, rx) = mpsc::channel::<Edit>();
    *state.hub_tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    let session = crate::new_token()[..20].to_string();
    set(&state, |o| o.session = session.clone());
    let s1 = state.clone();
    let _ = std::thread::Builder::new().name("hxd-hub-pub".into()).spawn(move || publish(s1, rx));
    let _ = std::thread::Builder::new().name("hxd-hub-poll".into()).spawn(move || poll(state));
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

fn poll(state: Arc<AppState>) {
    let mut since = 0u64;
    loop {
        let Some(r) = remote(&state) else {
            std::thread::sleep(Duration::from_secs(5));
            continue;
        };
        let res = Hub::new(r).and_then(|h| h.poll(since, 25));
        match res {
            Ok(v) => {
                since = v["seq"].as_u64().unwrap_or(since);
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
