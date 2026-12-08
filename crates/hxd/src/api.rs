//! HTTP + WebSocket routes. All responses are JSON.
//!
//! | route                                   | returns                                  |
//! |-----------------------------------------|------------------------------------------|
//! | GET  /api/info                          | root, branch, head, port                  |
//! | GET  /api/status                        | changed files + symbols vs HEAD           |
//! | GET  /api/files                         | working-copy files with language          |
//! | GET  /api/file?path=&rev=               | file text (working copy or revision)      |
//! | GET  /api/symbols?path=&rev=            | symbols defined in a file                 |
//! | GET  /api/origin?path=&line=&rev=       | change that last touched each/one line    |
//! | GET  /api/why?symbol=&path=&limit=      | history of one symbol                     |
//! | GET  /api/log?limit=&symbols=           | history                                   |
//! | GET  /api/graph                         | files, symbols, import + call edges       |
//! | GET  /api/coord                         | leases, lanes, marks                      |
//! | GET  /api/heat?limit=&since=&path=      | churn per file and symbol (since: secs)   |
//! | GET  /api/builds                        | build profiles (hacx.builds.toml)         |
//! | GET  /api/regions?path=&profile=&rev=   | #if / #[cfg] regions under a profile      |
//! | GET  /api/tags                          | tags with their patch stacks              |
//! | GET  /api/tagdiff?a=&b=                 | patches in one tag/rev but not the other  |
//! | GET  /api/events (WebSocket)            | live events (files_changed, head_changed) |
//! | POST /api/shutdown                      | stops the daemon                          |

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use hx_core::change::{self, Change};
use hx_core::{ObjectKind, Repo, rev, worktree};
use hx_engine::blame::{self, Start};
use hx_engine::{Side, flat_at, report};
use serde_json::{Value, json};

use crate::AppState;

type Q = Query<HashMap<String, String>>;
type ApiResult = Result<Json<Value>, ApiError>;

pub struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "ok": false, "error": self.1 }))).into_response()
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        ApiError(StatusCode::BAD_REQUEST, format!("{e:#}"))
    }
}

impl From<hx_core::Error> for ApiError {
    fn from(e: hx_core::Error) -> Self {
        ApiError(StatusCode::BAD_REQUEST, e.to_string())
    }
}

fn param<'a>(q: &'a HashMap<String, String>, k: &str) -> Result<&'a str, ApiError> {
    q.get(k).map(String::as_str).ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, format!("missing parameter: {k}")))
}

/// Run blocking repository work off the async executor.
async fn blocking<F>(state: Arc<AppState>, f: F) -> ApiResult
where
    F: FnOnce(&Repo) -> Result<Value, ApiError> + Send + 'static,
{
    tokio::task::spawn_blocking(move || {
        let repo = state.repo()?;
        f(&repo).map(Json)
    })
    .await
    .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
}

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/info", get(info))
        .route("/api/status", get(status))
        .route("/api/files", get(files))
        .route("/api/file", get(file))
        .route("/api/symbols", get(symbols))
        .route("/api/origin", get(origin))
        .route("/api/why", get(why))
        .route("/api/log", get(log))
        .route("/api/graph", get(graph))
        .route("/api/coord", get(coord))
        .route("/api/heat", get(heat))
        .route("/api/builds", get(builds))
        .route("/api/regions", get(regions))
        .route("/api/tags", get(tags))
        .route("/api/tagdiff", get(tagdiff))
        .route("/api/events", get(events))
        .route("/api/shutdown", post(shutdown))
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        // Outermost: answers CORS preflights (which carry no token) for the
        // Studio webview and the Vite dev server; real requests still need
        // the token.
        .layer(cors())
        .with_state(state)
}

fn cors() -> tower_http::cors::CorsLayer {
    use axum::http::{HeaderName, HeaderValue, Method};
    let origins = [
        "tauri://localhost",
        "http://tauri.localhost",
        "https://tauri.localhost",
        "http://localhost:1420",
        "http://127.0.0.1:1420",
    ];
    tower_http::cors::CorsLayer::new()
        .allow_origin(origins.map(HeaderValue::from_static).to_vec())
        .allow_methods([Method::GET, Method::POST])
        .allow_headers([HeaderName::from_static("x-hacx-token"), header::CONTENT_TYPE])
}

/// Loopback Host header + token check.
async fn guard(State(state): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    let host_ok = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .map(|h| h.rsplit_once(':').map_or(h, |(name, _)| name))
        .is_some_and(|name| matches!(name, "127.0.0.1" | "localhost" | "[::1]"));
    if !host_ok {
        return ApiError(StatusCode::FORBIDDEN, "bad host".into()).into_response();
    }
    let header_token = req.headers().get("x-hacx-token").and_then(|v| v.to_str().ok()).map(str::to_string);
    let query_token = req.uri().query().and_then(|q| {
        q.split('&').find_map(|kv| kv.strip_prefix("token=")).map(str::to_string)
    });
    let ok = header_token.or(query_token).is_some_and(|t| constant_time_eq(t.as_bytes(), state.token.as_bytes()));
    if !ok {
        return ApiError(StatusCode::UNAUTHORIZED, "missing or wrong token (see .hacx/daemon.json)".into()).into_response();
    }
    next.run(req).await
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn info(State(s): State<Arc<AppState>>) -> ApiResult {
    let port = s.port;
    blocking(s, move |repo| {
        let head = repo.head()?;
        Ok(json!({
            "root": repo.root(),
            "branch": head.branch,
            "head": head.id,
            "port": port,
            "version": env!("CARGO_PKG_VERSION"),
        }))
    })
    .await
}

async fn status(State(s): State<Arc<AppState>>) -> ApiResult {
    blocking(s, |repo| {
        let head = repo.head()?;
        let base = flat_at(repo, head.id)?;
        let work = worktree::scan(repo, false)?;
        let files = report(repo, &Side::Tree(&base), &Side::Work(&work), true)?;
        Ok(json!({ "branch": head.branch, "head": head.id, "clean": files.is_empty(), "files": files }))
    })
    .await
}

async fn files(State(s): State<Arc<AppState>>) -> ApiResult {
    blocking(s, |repo| {
        let work = worktree::scan(repo, false)?;
        let list: Vec<Value> = work
            .iter()
            .map(|(p, e)| json!({ "path": p, "id": e.id, "language": hx_symbols::language_for_path(p) }))
            .collect();
        Ok(json!({ "files": list }))
    })
    .await
}

fn read_at(repo: &Repo, path: &str, rev_spec: Option<&str>) -> Result<Vec<u8>, ApiError> {
    match rev_spec {
        Some(r) => {
            let id = rev::resolve(repo, r)?;
            let c = Change::load(repo, id)?;
            let e = hx_core::tree::lookup(repo, c.tree, path)?
                .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("{path} not in {r}")))?;
            Ok(repo.get_kind(e.id, ObjectKind::Blob)?)
        }
        None => worktree::read_file(repo, path).map_err(|e| ApiError(StatusCode::NOT_FOUND, e.to_string())),
    }
}

async fn file(State(s): State<Arc<AppState>>, Query(q): Q) -> ApiResult {
    blocking(s, move |repo| {
        let path = param(&q, "path")?;
        let data = read_at(repo, path, q.get("rev").map(String::as_str))?;
        let binary = data.contains(&0);
        Ok(json!({
            "path": path,
            "binary": binary,
            "text": if binary { None } else { Some(String::from_utf8_lossy(&data)) },
        }))
    })
    .await
}

async fn symbols(State(s): State<Arc<AppState>>, Query(q): Q) -> ApiResult {
    blocking(s, move |repo| {
        let path = param(&q, "path")?;
        let data = read_at(repo, path, q.get("rev").map(String::as_str))?;
        let syms = hx_symbols::extract(path, &data).unwrap_or_default();
        Ok(json!({ "path": path, "language": hx_symbols::language_for_path(path), "symbols": syms }))
    })
    .await
}

async fn origin(State(s): State<Arc<AppState>>, Query(q): Q) -> ApiResult {
    blocking(s, move |repo| {
        let path = param(&q, "path")?;
        let start = match q.get("rev") {
            Some(r) => Start::Change(rev::resolve(repo, r)?),
            None => Start::WorkingCopy,
        };
        let mut lines = blame::blame(repo, path, start)?;
        if let Some(l) = q.get("line") {
            let n: usize = l.parse().map_err(|_| ApiError(StatusCode::BAD_REQUEST, "line must be a number".into()))?;
            lines.retain(|o| o.line == n);
        }
        // Attach change metadata once per change.
        let mut changes = serde_json::Map::new();
        for o in &lines {
            if let Some(id) = o.change {
                let key = id.to_hex();
                if !changes.contains_key(&key) {
                    let c = Change::load(repo, id)?;
                    let git = hx_git::git_sha_for(repo, id)?;
                    changes.insert(
                        key,
                        json!({
                            "change_id": c.change_id,
                            "author": c.author,
                            "timestamp": c.timestamp,
                            "summary": c.summary(),
                            "intent": c.intent,
                            "git": git,
                        }),
                    );
                }
            }
        }
        Ok(json!({ "path": path, "lines": lines, "changes": changes }))
    })
    .await
}

async fn why(State(s): State<Arc<AppState>>, Query(q): Q) -> ApiResult {
    blocking(s, move |repo| {
        let symbol = param(&q, "symbol")?;
        let Some(tip) = repo.head()?.id else { return Ok(json!({ "events": [] })) };
        let limit = q.get("limit").and_then(|l| l.parse().ok());
        let ev = hx_engine::history::symbol_history(repo, tip, symbol, q.get("path").map(String::as_str), limit)?;
        Ok(json!({ "symbol": symbol, "events": ev }))
    })
    .await
}

async fn log(State(s): State<Arc<AppState>>, Query(q): Q) -> ApiResult {
    blocking(s, move |repo| {
        let Some(tip) = repo.head()?.id else { return Ok(json!({ "changes": [] })) };
        let limit: usize = q.get("limit").and_then(|l| l.parse().ok()).unwrap_or(50);
        let with_symbols = q.get("symbols").is_some_and(|v| v == "1" || v == "true");
        let mut out = Vec::new();
        for (id, c) in change::walk(repo, &[tip])?.into_iter().take(limit) {
            let files = if with_symbols { Some(hx_engine::change_report(repo, &c)?) } else { None };
            out.push(json!({ "id": id, "change": c, "files": files }));
        }
        Ok(json!({ "changes": out }))
    })
    .await
}

async fn graph(State(s): State<Arc<AppState>>) -> ApiResult {
    let st = s.clone();
    blocking(s, move |repo| {
        let work = worktree::scan(repo, false)?;
        let mut cache = st.analyses.lock().map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "cache poisoned".into()))?;
        let g = hx_engine::graph::build(repo, &work, &mut cache)?;
        serde_json::to_value(g).map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
    })
    .await
}

/// Coordination state: live leases, lanes with progress, latest marks.
async fn coord(State(s): State<Arc<AppState>>) -> ApiResult {
    blocking(s, move |repo| {
        use hx_engine::{coord, lane};
        let lanes: Vec<_> = lane::list(repo)?.iter().map(|l| lane::status(repo, &l.name)).collect::<anyhow::Result<_>>()?;
        let marks: Vec<_> = coord::marks(repo, None, None)?.into_iter().take(30).collect();
        Ok(json!({ "leases": coord::leases(repo)?, "lanes": lanes, "marks": marks, "lane": repo.lane() }))
    })
    .await
}

fn to_json<T: serde::Serialize>(v: T) -> Result<Value, ApiError> {
    serde_json::to_value(v).map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

/// Churn heatmap over recent history (touches are cached per change).
async fn heat(State(s): State<Arc<AppState>>, Query(q): Q) -> ApiResult {
    blocking(s, move |repo| {
        use hx_engine::heat::{HeatOpts, heat};
        let opts = HeatOpts {
            limit: Some(q.get("limit").and_then(|l| l.parse().ok()).unwrap_or(500)),
            since: q.get("since").and_then(|v| v.parse::<i64>().ok()).map(|secs| change::now().0 - secs),
            prefix: q.get("path").cloned(),
            half_life_days: q.get("half_life").and_then(|v| v.parse().ok()),
        };
        to_json(heat(repo, repo.head()?.id, &opts)?)
    })
    .await
}

async fn builds(State(s): State<Arc<AppState>>) -> ApiResult {
    blocking(s, move |repo| Ok(json!({ "file": hx_engine::builds::FILE, "profiles": hx_engine::builds::load(repo)? }))).await
}

/// Conditional regions of one file under a profile, plus the lines it compiles out.
async fn regions(State(s): State<Arc<AppState>>, Query(q): Q) -> ApiResult {
    blocking(s, move |repo| {
        use hx_engine::builds::{self, Env};
        let path = param(&q, "path")?;
        let profile = builds::find(repo, param(&q, "profile")?)?;
        let data = read_at(repo, path, q.get("rev").map(String::as_str))?;
        let env = Env::for_file(repo, &profile, path);
        let rs = builds::regions(path, &String::from_utf8_lossy(&data), &env);
        let inactive: Vec<usize> = builds::inactive_lines(&rs).into_iter().collect();
        let names: std::collections::BTreeSet<&String> = rs.iter().flat_map(|r| &r.names).collect();
        let macros: Vec<Value> = names
            .into_iter()
            .map(|n| {
                let (value, state) = builds::macro_state(&env, n);
                json!({ "name": n, "value": value, "state": state })
            })
            .collect();
        Ok(json!({
            "path": path,
            "profile": profile.name,
            "dialect": builds::dialect(path),
            "regions": rs,
            "inactive": inactive,
            "macros": macros,
        }))
    })
    .await
}

async fn tags(State(s): State<Arc<AppState>>) -> ApiResult {
    blocking(s, move |repo| Ok(json!({ "tags": hx_engine::tags::list(repo)? }))).await
}

async fn tagdiff(State(s): State<Arc<AppState>>, Query(q): Q) -> ApiResult {
    blocking(s, move |repo| {
        let (a, b) = (param(&q, "a")?, param(&q, "b")?);
        let (ia, ib) = (rev::resolve(repo, a)?, rev::resolve(repo, b)?);
        to_json(hx_engine::tags::diff(repo, a, ia, b, ib)?)
    })
    .await
}

async fn events(State(s): State<Arc<AppState>>, ws: WebSocketUpgrade) -> Response {
    let rx = s.events.subscribe();
    ws.on_upgrade(move |socket| forward(socket, rx))
}

async fn forward(mut socket: WebSocket, mut rx: tokio::sync::broadcast::Receiver<String>) {
    let hello = json!({ "type": "hello" }).to_string();
    if socket.send(Message::Text(hello.into())).await.is_err() {
        return;
    }
    loop {
        tokio::select! {
            msg = rx.recv() => match msg {
                Ok(text) => {
                    if socket.send(Message::Text(text.into())).await.is_err() {
                        return;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    let m = json!({ "type": "lagged", "missed": n }).to_string();
                    if socket.send(Message::Text(m.into())).await.is_err() {
                        return;
                    }
                }
                Err(_) => return,
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                _ => {}
            },
        }
    }
}

async fn shutdown(State(s): State<Arc<AppState>>) -> Json<Value> {
    s.shutdown.notify_one();
    Json(json!({ "ok": true }))
}
