//! Live presence: sessions (one per connected `hxd`) and edit events.
//!
//! A session says who (hub user), where (machine), on which tree (repo and
//! branch, head) with which agents present, which files have uncommitted
//! edits, and — per file — the last live edit: which agent made it (none =
//! the person), which symbols it touched, when, and the file's text then.
//! State lives in memory only; sessions that stop posting expire.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::{ApiError, ApiResult, Caller, Hub, Q, now_ms};

/// A session that has not posted for this long is gone.
const EXPIRE_MS: i64 = 45_000;
const EVENT_CAP: usize = 1000;
const MAX_TEXT: usize = 256 * 1024;
const MAX_FILES: usize = 2000;

#[derive(Default)]
pub struct Live {
    inner: Mutex<Inner>,
    notify: Notify,
}

#[derive(Default)]
struct Inner {
    next: u64,
    events: VecDeque<Value>,
    sessions: HashMap<String, Session>,
}

#[derive(Serialize, Clone, PartialEq)]
struct Session {
    id: String,
    user: String,
    machine: String,
    repo: String,
    branch: Option<String>,
    head: Option<String>,
    agents: Vec<String>,
    leases: Value,
    files: BTreeMap<String, LiveFile>,
    connected: i64,
    #[serde(skip)]
    seen: i64,
}

#[derive(Serialize, Clone, PartialEq)]
struct LiveFile {
    status: String,
    added: u64,
    removed: u64,
    symbols: Vec<String>,
    /// Agent id of the last live edit; None means the person did it.
    agent: Option<String>,
    /// When the last live edit arrived (ms since epoch, hub clock).
    last_edit: Option<i64>,
    has_text: bool,
    #[serde(skip)]
    text: Option<String>,
}

impl Live {
    pub fn emit(&self, mut ev: Value) {
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            Self::push(&mut g, &mut ev);
        }
        self.notify.notify_waiters();
    }

    fn push(g: &mut Inner, ev: &mut Value) {
        g.next += 1;
        ev["seq"] = g.next.into();
        g.events.push_back(ev.clone());
        while g.events.len() > EVENT_CAP {
            g.events.pop_front();
        }
    }
}

#[derive(Deserialize)]
pub struct FileReq {
    path: String,
    #[serde(default)]
    status: String,
    #[serde(default)]
    added: u64,
    #[serde(default)]
    removed: u64,
    #[serde(default)]
    symbols: Vec<String>,
}

#[derive(Deserialize)]
pub struct EditReq {
    path: String,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    symbols: Vec<String>,
    #[serde(default)]
    text: Option<String>,
}

#[derive(Deserialize)]
pub struct StateReq {
    session: String,
    repo: String,
    #[serde(default)]
    machine: String,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    head: Option<String>,
    #[serde(default)]
    agents: Vec<String>,
    #[serde(default)]
    leases: Value,
    #[serde(default)]
    files: Vec<FileReq>,
    #[serde(default)]
    edits: Vec<EditReq>,
}

fn valid_session(s: &str) -> bool {
    (8..=64).contains(&s.len()) && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn bad(msg: impl Into<String>) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, msg.into())
}

pub async fn state(State(hub): State<Arc<Hub>>, Extension(c): Extension<Caller>, Json(req): Json<StateReq>) -> ApiResult {
    if !valid_session(&req.session) {
        return Err(bad("invalid session id"));
    }
    if !hx_remote::valid_repo_name(&req.repo) {
        return Err(bad("invalid repository name"));
    }
    if req.files.len() > MAX_FILES || req.edits.len() > MAX_FILES {
        return Err(bad("too many files"));
    }
    let now = now_ms();
    {
        let mut g = hub.live.inner.lock().unwrap_or_else(|e| e.into_inner());
        let joined = !g.sessions.contains_key(&req.session);
        if let Some(s) = g.sessions.get(&req.session)
            && s.user != c.0
        {
            return Err(ApiError(StatusCode::FORBIDDEN, "session belongs to another user".into()));
        }
        let old = g.sessions.get(&req.session).cloned();
        let mut files = BTreeMap::new();
        for f in req.files {
            let prev = old.as_ref().and_then(|s| s.files.get(&f.path));
            files.insert(
                f.path,
                LiveFile {
                    status: f.status,
                    added: f.added,
                    removed: f.removed,
                    symbols: if f.symbols.is_empty() { prev.map(|p| p.symbols.clone()).unwrap_or_default() } else { f.symbols },
                    agent: prev.and_then(|p| p.agent.clone()),
                    last_edit: prev.and_then(|p| p.last_edit),
                    has_text: prev.is_some_and(|p| p.has_text),
                    text: prev.and_then(|p| p.text.clone()),
                },
            );
        }
        let mut s = Session {
            id: req.session.clone(),
            user: c.0.clone(),
            machine: req.machine.chars().take(80).collect(),
            repo: req.repo.clone(),
            branch: req.branch,
            head: req.head,
            agents: req.agents.into_iter().take(50).collect(),
            leases: req.leases,
            files,
            connected: old.as_ref().map(|s| s.connected).unwrap_or(now),
            seen: now,
        };
        let mut events = Vec::new();
        for e in req.edits {
            let text = e.text.filter(|t| t.len() <= MAX_TEXT);
            let f = s.files.entry(e.path.clone()).or_insert_with(|| LiveFile {
                status: "modified".into(),
                added: 0,
                removed: 0,
                symbols: Vec::new(),
                agent: None,
                last_edit: None,
                has_text: false,
                text: None,
            });
            f.agent = e.agent.clone();
            f.last_edit = Some(now);
            if !e.symbols.is_empty() {
                f.symbols = e.symbols.clone();
            }
            f.has_text = text.is_some();
            f.text = text;
            events.push(json!({
                "type": "edit", "session": s.id, "user": s.user, "machine": s.machine, "repo": s.repo,
                "branch": s.branch, "path": e.path, "agent": e.agent, "symbols": e.symbols, "at": now,
            }));
        }
        let changed = old.as_ref().is_none_or(|o| {
            let mut o2 = o.clone();
            o2.seen = s.seen;
            o2 != s
        });
        g.sessions.insert(s.id.clone(), s.clone());
        if joined {
            events.insert(0, json!({ "type": "joined", "session": s.id, "user": s.user, "machine": s.machine, "repo": s.repo, "branch": s.branch, "at": now }));
        } else if changed && events.is_empty() {
            events.push(json!({ "type": "session", "session": s.id, "at": now }));
        }
        let any = !events.is_empty();
        for mut ev in events {
            Live::push(&mut g, &mut ev);
        }
        drop(g);
        if any {
            hub.live.notify.notify_waiters();
        }
    }
    Ok(Json(json!({ "ok": true, "user": c.0, "now": now })))
}

#[derive(Deserialize)]
pub struct LeaveReq {
    session: String,
}

pub async fn leave(State(hub): State<Arc<Hub>>, Extension(c): Extension<Caller>, Json(req): Json<LeaveReq>) -> ApiResult {
    let gone = {
        let mut g = hub.live.inner.lock().unwrap_or_else(|e| e.into_inner());
        match g.sessions.get(&req.session) {
            Some(s) if s.user == c.0 => g.sessions.remove(&req.session),
            Some(_) => return Err(ApiError(StatusCode::FORBIDDEN, "session belongs to another user".into())),
            None => None,
        }
    };
    if let Some(s) = gone {
        hub.live.emit(json!({ "type": "left", "session": s.id, "user": s.user, "machine": s.machine, "repo": s.repo, "at": now_ms() }));
    }
    Ok(Json(json!({ "ok": true })))
}

fn snapshot(g: &Inner, since: u64) -> Value {
    let mut sessions: Vec<&Session> = g.sessions.values().collect();
    sessions.sort_by(|a, b| (&a.repo, &a.branch, &a.user, &a.machine).cmp(&(&b.repo, &b.branch, &b.user, &b.machine)));
    // A client ahead of us saw a previous hub process: send everything.
    let reset = since > g.next;
    let events: Vec<&Value> = g.events.iter().filter(|e| reset || e["seq"].as_u64().unwrap_or(0) > since).collect();
    json!({ "seq": g.next, "now": now_ms(), "reset": reset, "sessions": sessions, "events": events })
}

pub async fn poll(State(hub): State<Arc<Hub>>, Extension(c): Extension<Caller>, Query(q): Q) -> ApiResult {
    let since: u64 = q.get("since").and_then(|s| s.parse().ok()).unwrap_or(0);
    let wait: u64 = q.get("wait").and_then(|s| s.parse().ok()).unwrap_or(0).min(55);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(wait);
    loop {
        let notified = hub.live.notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        {
            let g = hub.live.inner.lock().unwrap_or_else(|e| e.into_inner());
            if wait == 0 || g.next != since {
                let mut v = snapshot(&g, since);
                v["user"] = c.0.clone().into();
                return Ok(Json(v));
            }
        }
        if tokio::time::timeout_at(deadline, notified).await.is_err() {
            let g = hub.live.inner.lock().unwrap_or_else(|e| e.into_inner());
            let mut v = snapshot(&g, since);
            v["user"] = c.0.into();
            return Ok(Json(v));
        }
    }
}

pub async fn file(State(hub): State<Arc<Hub>>, Query(q): Q) -> ApiResult {
    let (Some(sid), Some(path)) = (q.get("session"), q.get("path")) else {
        return Err(bad("missing session or path"));
    };
    let g = hub.live.inner.lock().unwrap_or_else(|e| e.into_inner());
    let s = g.sessions.get(sid).ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "no such session".into()))?;
    let f = s.files.get(path).ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "that session has no live edit of this file".into()))?;
    Ok(Json(json!({
        "session": s.id, "user": s.user, "machine": s.machine, "path": path,
        "agent": f.agent, "last_edit": f.last_edit, "text": f.text,
    })))
}

/// Drop sessions that stopped posting.
pub async fn reaper(hub: Arc<Hub>) {
    loop {
        tokio::time::sleep(Duration::from_secs(10)).await;
        let cutoff = now_ms() - EXPIRE_MS;
        let gone: Vec<Session> = {
            let mut g = hub.live.inner.lock().unwrap_or_else(|e| e.into_inner());
            let ids: Vec<String> = g.sessions.values().filter(|s| s.seen < cutoff).map(|s| s.id.clone()).collect();
            ids.iter().filter_map(|id| g.sessions.remove(id)).collect()
        };
        for s in gone {
            hub.live.emit(json!({ "type": "left", "session": s.id, "user": s.user, "machine": s.machine, "repo": s.repo, "at": now_ms() }));
        }
    }
}
