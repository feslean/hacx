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
//! | GET  /api/coord                         | leases, lanes, marks, agents present      |
//! | GET  /api/calls?path=&symbol=&names=    | callers/callees (language server or names)|
//! | GET  /api/returns?path=&symbol=&rev=    | return type and every exit of a function  |
//! | GET  /api/refs?path=&symbol=&names=     | references (language server or names)     |
//! | GET  /api/definition?path=&line=&col=   | where the name there is defined (server)  |
//! | GET  /api/lsp                           | language servers running and available    |
//! | GET  /api/heat?limit=&since=&path=      | churn per file and symbol (since: secs)   |
//! | GET  /api/builds                        | build profiles (hacx.builds.toml)         |
//! | GET  /api/regions?path=&profile=&rev=   | #if / #[cfg] regions under a profile      |
//! | GET  /api/tags                          | tags with their patch stacks              |
//! | GET  /api/tagdiff?a=&b=                 | patches in one tag/rev but not the other  |
//! | GET  /api/events (WebSocket)            | live events (files_changed, head_changed) |
//! | GET  /api/changes?since=&wait=&path=&symbol= | events after `since` (long-poll)     |
//! | GET  /api/merge                         | unfinished merge and unresolved files     |
//! | POST /api/write {path,text,expect?}     | save a working-copy file (409 if stale)   |
//! | POST /api/commit {message,intent?}      | record the working copy                   |
//! | POST /api/claim {target,ttl?,note?,force?} | lease a file or symbol                 |
//! | POST /api/release {target?,force?}      | release one lease, or all of yours        |
//! | POST /api/tag {name,at?,message?,profile?,force?} | tag with its patch stack       |
//! | POST /api/merge/abort                   | abandon an unfinished merge               |
//! | GET  /api/org                           | hub link, our session, everyone's sessions|
//! | GET  /api/org/file?session=&path=       | another session's live text of a file     |
//! | POST /api/shutdown                      | stops the daemon                          |
//!
//! Writes act as the workspace's own identity (`hx` config / git user), i.e.
//! the person at Studio.

use std::collections::{HashMap, HashSet, VecDeque};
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
        .route("/api/calls", get(calls))
        .route("/api/returns", get(returns))
        .route("/api/refs", get(refs))
        .route("/api/definition", get(definition))
        .route("/api/lsp", get(lsp_status))
        .route("/api/heat", get(heat))
        .route("/api/builds", get(builds))
        .route("/api/regions", get(regions))
        .route("/api/tags", get(tags))
        .route("/api/tagdiff", get(tagdiff))
        .route("/api/checkpoints", get(checkpoints))
        .route("/api/checkpoint", post(checkpoint_new))
        .route("/api/events", get(events))
        .route("/api/changes", get(changes))
        .route("/api/merge", get(merge_state))
        .route("/api/write", post(write_file))
        .route("/api/commit", post(commit))
        .route("/api/claim", post(claim))
        .route("/api/release", post(release))
        .route("/api/tag", post(tag_new))
        .route("/api/merge/abort", post(merge_abort))
        .route("/api/org", get(org))
        .route("/api/org/file", get(org_file))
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
    let importing = *s.importing.lock().unwrap_or_else(|e| e.into_inner());
    blocking(s, move |repo| {
        let head = repo.head()?;
        Ok(json!({
            "importing": importing.map(|(done, total)| json!({ "done": done, "total": total })),
            "root": repo.root(),
            "branch": head.branch,
            "head": head.id,
            "port": port,
            "version": env!("CARGO_PKG_VERSION"),
            "agent": hx_engine::coord::agent(repo),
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
            "hash": blake3::hash(&data).to_hex().to_string(),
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
        let skip: usize = q.get("skip").and_then(|l| l.parse().ok()).unwrap_or(0);
        let with_symbols = q.get("symbols").is_some_and(|v| v == "1" || v == "true");
        let mut out = Vec::new();
        for (id, c) in change::walk(repo, &[tip])?.into_iter().skip(skip).take(limit) {
            let files = if with_symbols { Some(hx_engine::change_report(repo, &c)?) } else { None };
            // Agents whose marks (context checkpoints) are behind the change.
            let mut agents: Vec<String> = Vec::new();
            if with_symbols {
                for m in hx_engine::coord::marks_for_change(repo, &c).unwrap_or_default() {
                    if !agents.contains(&m.agent) {
                        agents.push(m.agent);
                    }
                }
            }
            out.push(json!({ "id": id, "change": c, "files": files, "agents": agents }));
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
        Ok(json!({ "leases": coord::leases(repo)?, "lanes": lanes, "marks": marks, "lane": repo.lane(), "presence": coord::presences(repo, 600) }))
    })
    .await
}

/// Callers and callees: the language server when there is one (exact),
/// else the name-matched graph. `names=1` skips the server.
async fn calls(State(s): State<Arc<AppState>>, Query(q): Q) -> ApiResult {
    let st = s.clone();
    blocking(s, move |repo| {
        let path = param(&q, "path")?.to_string();
        let symbol = param(&q, "symbol")?.to_string();
        let names = q.get("names").is_some_and(|v| v == "1" || v == "true");
        let timeout = std::time::Duration::from_secs(q.get("timeout").and_then(|t| t.parse().ok()).unwrap_or(90));
        let lsp = hx_symbols::language_for_path(&path).and_then(hx_engine::lsp::server_for).filter(|_| !names);
        let mut note = None;
        let c = match lsp.map(|_| st.lsp.calls(repo, &path, &symbol, timeout)) {
            Some(Ok(c)) => c,
            other => {
                if let Some(Err(e)) = other {
                    note = Some(format!("language server failed: {e:#}"));
                }
                let mut cache = st.analyses.lock().map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "cache poisoned".into()))?;
                hx_engine::graph::name_calls(repo, &path, &symbol, &mut cache)?
            }
        };
        Ok(json!({ "calls": c, "note": note }))
    })
    .await
}

/// How a function can end: declared return type and each exit with its value.
async fn returns(State(s): State<Arc<AppState>>, Query(q): Q) -> ApiResult {
    blocking(s, move |repo| {
        let path = param(&q, "path")?;
        let symbol = param(&q, "symbol")?;
        let data = read_at(repo, path, q.get("rev").map(String::as_str))?;
        let syms = hx_symbols::extract(path, &data).unwrap_or_default();
        let sym = syms
            .iter()
            .find(|s| s.path == symbol)
            .or_else(|| syms.iter().find(|s| hx_engine::symbol_matches(&s.path, symbol)))
            .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("no symbol {symbol} in {path}")))?;
        let macros = included_macros(repo, path, &data);
        let ex = hx_symbols::exits_with(path, &data, sym.start_byte, sym.end_byte, &macros)
            .ok_or_else(|| ApiError(StatusCode::UNPROCESSABLE_ENTITY, format!("{path}: unsupported language")))?;
        let mut v = to_json(ex)?;
        v["path"] = json!(path);
        v["symbol"] = json!(sym.path);
        v["signature"] = json!(sym.signature);
        Ok(v)
    })
    .await
}

/// Returning macros (`CHECK(x)` that does `return`) from the headers a C/C++
/// file includes, following includes from header to header.
fn included_macros(repo: &Repo, path: &str, data: &[u8]) -> Vec<hx_symbols::ReturningMacro> {
    const MAX_FILES: usize = 48;
    if !matches!(path.rsplit('.').next(), Some("c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "inl")) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::from([path.to_string()]);
    let mut queue: VecDeque<(String, Vec<u8>)> = VecDeque::from([(path.to_string(), data.to_vec())]);
    while let Some((from, text)) = queue.pop_front() {
        if from != path {
            out.extend(hx_symbols::returning_macros(&from, &text));
        }
        for name in include_names(&text) {
            if seen.len() >= MAX_FILES {
                return out;
            }
            if let Some((p, d)) = resolve_include(repo, &from, &name)
                && seen.insert(p.clone())
            {
                queue.push_back((p, d));
            }
        }
    }
    out
}

/// Targets of `#include "x"` and `#include <x>` lines.
fn include_names(text: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(text)
        .lines()
        .filter_map(|l| {
            let l = l.trim_start().strip_prefix('#')?.trim_start().strip_prefix("include")?.trim();
            let (open, close) = match l.chars().next()? {
                '"' => ('"', '"'),
                '<' => ('<', '>'),
                _ => return None,
            };
            let rest = l.strip_prefix(open)?;
            Some(rest[..rest.find(close)?].to_string())
        })
        .collect()
}

/// A repository file for an include: next to the including file, from the
/// root, or under an `include/` folder of the file's folder or any parent.
fn resolve_include(repo: &Repo, from: &str, name: &str) -> Option<(String, Vec<u8>)> {
    let dir = from.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let mut cands = vec![format!("{dir}/{name}"), name.to_string()];
    let mut d = Some(dir);
    while let Some(cur) = d {
        cands.push(if cur.is_empty() { format!("include/{name}") } else { format!("{cur}/include/{name}") });
        d = if cur.is_empty() { None } else { Some(cur.rsplit_once('/').map(|(p, _)| p).unwrap_or("")) };
    }
    cands.into_iter().filter_map(|c| normalize_rel(&c)).find_map(|c| worktree::read_file(repo, &c).ok().map(|d| (c, d)))
}

/// `a/./b/../c` as `a/c`; None when it climbs out of the repository.
fn normalize_rel(p: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Line text and enclosing definition for each place, reading each file once.
/// `word`: for places without a column (0), the column of that whole word on the line.
fn describe(repo: &Repo, places: impl IntoIterator<Item = (String, usize, usize)>, word: Option<&str>) -> Vec<Value> {
    type Parsed = Option<(Vec<String>, Vec<hx_symbols::Symbol>)>;
    let mut files: HashMap<String, Parsed> = HashMap::new();
    places
        .into_iter()
        .map(|(path, line, col)| {
            let f = files.entry(path.clone()).or_insert_with(|| {
                let data = worktree::read_file(repo, &path).ok()?;
                let syms = hx_symbols::extract(&path, &data).unwrap_or_default();
                Some((String::from_utf8_lossy(&data).lines().map(str::to_string).collect(), syms))
            });
            let raw = f.as_ref().and_then(|(lines, _)| lines.get(line.wrapping_sub(1)));
            let col = match (col, word, raw) {
                (0, Some(w), Some(l)) => word_col(l, w).unwrap_or(1),
                (0, _, _) => 1,
                (c, _, _) => c,
            };
            let (text, sym) = match f {
                Some((lines, syms)) => (
                    lines.get(line.wrapping_sub(1)).map(|l| l.trim().chars().take(200).collect::<String>()),
                    syms.iter().filter(|s| s.start_line <= line && line <= s.end_line).min_by_key(|s| s.end_line - s.start_line).map(|s| s.path.clone()),
                ),
                None => (None, None),
            };
            json!({ "path": path, "line": line, "col": col, "text": text, "in": sym })
        })
        .collect()
}

/// 1-based column (UTF-16 units, as Monaco counts) of `word` as a whole word in `line`.
fn word_col(line: &str, word: &str) -> Option<usize> {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    line.match_indices(word)
        .find(|(i, _)| !line[..*i].chars().next_back().is_some_and(is_word) && !line[i + word.len()..].chars().next().is_some_and(is_word))
        .map(|(i, _)| line[..i].encode_utf16().count() + 1)
}

/// References to a symbol: the language server's, or whole-word name matches.
async fn refs(State(s): State<Arc<AppState>>, Query(q): Q) -> ApiResult {
    let st = s.clone();
    blocking(s, move |repo| {
        let path = param(&q, "path")?.to_string();
        let symbol = param(&q, "symbol")?.to_string();
        let names = q.get("names").is_some_and(|v| v == "1" || v == "true");
        let timeout = std::time::Duration::from_secs(q.get("timeout").and_then(|t| t.parse().ok()).unwrap_or(90));
        let lsp = hx_symbols::language_for_path(&path).and_then(hx_engine::lsp::server_for).filter(|_| !names);
        let mut note = None;
        if lsp.is_some() {
            match st.lsp.references(repo, &path, &symbol, timeout) {
                Ok((server, locs)) => {
                    let refs = describe(repo, locs.into_iter().map(|l| (l.path, l.line, l.col)), None);
                    return Ok(json!({ "server": server, "refs": refs, "note": null }));
                }
                Err(e) => note = Some(format!("language server failed: {e:#}")),
            }
        }
        // By name: whole-word matches of the bare name, minus the definition itself.
        let data = worktree::read_file(repo, &path)?;
        let syms = hx_symbols::extract(&path, &data).unwrap_or_default();
        let sym = syms
            .iter()
            .find(|s| s.path == symbol)
            .or_else(|| syms.iter().find(|s| hx_engine::symbol_matches(&s.path, &symbol)))
            .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("no symbol {symbol} in {path}")))?;
        let opts = hx_engine::nav::GrepOpts { pattern: sym.name.clone(), paths: Vec::new(), ignore_case: false, word: true, fixed: true, max: 500, per_file: 200 };
        let out = hx_engine::nav::grep(repo, &opts)?;
        let mut places = Vec::new();
        for f in &out.files {
            for g in &f.groups {
                for h in &g.hits {
                    if f.path == path && h.line == sym.start_line {
                        continue;
                    }
                    places.push((f.path.clone(), h.line, 0));
                }
            }
        }
        let refs = describe(repo, places, Some(&sym.name));
        Ok(json!({ "server": "names", "refs": refs, "note": note, "total": out.total }))
    })
    .await
}

/// Where the name at a position is defined, from the language server.
/// `server: null` when there is none for the language: callers then match by name.
async fn definition(State(s): State<Arc<AppState>>, Query(q): Q) -> ApiResult {
    let st = s.clone();
    blocking(s, move |repo| {
        let path = param(&q, "path")?.to_string();
        let num = |k: &str| -> Result<usize, ApiError> { param(&q, k)?.parse().map_err(|_| ApiError(StatusCode::BAD_REQUEST, format!("bad {k}"))) };
        let (line, col) = (num("line")?, num("col")?);
        let timeout = std::time::Duration::from_secs(q.get("timeout").and_then(|t| t.parse().ok()).unwrap_or(30));
        if hx_symbols::language_for_path(&path).and_then(hx_engine::lsp::server_for).is_none() {
            return Ok(json!({ "server": null, "locations": [], "note": "no language server for this language" }));
        }
        match st.lsp.definition(repo, &path, line, col, timeout) {
            Ok((server, locs)) => {
                let locations = describe(repo, locs.into_iter().map(|l| (l.path, l.line, l.col)), None);
                Ok(json!({ "server": server, "locations": locations, "note": null }))
            }
            Err(e) => Ok(json!({ "server": null, "locations": [], "note": format!("language server failed: {e:#}") })),
        }
    })
    .await
}

/// Language servers: which are running, and which languages have one installed.
async fn lsp_status(State(s): State<Arc<AppState>>) -> ApiResult {
    let running = to_json(s.lsp.status())?;
    let available: Vec<Value> = [
        hx_symbols::Lang::Rust,
        hx_symbols::Lang::C,
        hx_symbols::Lang::Cpp,
        hx_symbols::Lang::Go,
        hx_symbols::Lang::Python,
        hx_symbols::Lang::TypeScript,
        hx_symbols::Lang::JavaScript,
        hx_symbols::Lang::Java,
        hx_symbols::Lang::CSharp,
    ]
    .into_iter()
    .map(|l| json!({ "language": l, "server": hx_engine::lsp::server_for(l).map(|(c, _)| c) }))
    .collect();
    Ok(Json(json!({ "running": running, "available": available })))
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

/// Checkpoints published to GitHub (from the hub when it publishes them).
async fn checkpoints(State(s): State<Arc<AppState>>) -> ApiResult {
    blocking(s, move |repo| Ok(hx_remote::checkpoint::list(repo, hx_remote::checkpoint::DEFAULT)?)).await
}

/// Publish (or with dry_run, preview) the next checkpoint.
async fn checkpoint_new(State(s): State<Arc<AppState>>, Json(b): Json<Value>) -> ApiResult {
    blocking(s, move |repo| {
        let dry_run = b.get("dry_run").and_then(Value::as_bool).unwrap_or(false);
        let message = body_str(&b, "message").unwrap_or_default();
        if !dry_run && message.is_empty() {
            return Err(ApiError(StatusCode::BAD_REQUEST, "a checkpoint needs a message".into()));
        }
        let by = hx_engine::resolve_author(repo, None);
        let tag = body_str(&b, "tag");
        Ok(hx_remote::checkpoint::publish(repo, hx_remote::checkpoint::DEFAULT, &message, tag.as_deref(), &by, dry_run)?)
    })
    .await
}

async fn tagdiff(State(s): State<Arc<AppState>>, Query(q): Q) -> ApiResult {
    blocking(s, move |repo| {
        let (a, b) = (param(&q, "a")?, param(&q, "b")?);
        let (ia, ib) = (rev::resolve(repo, a)?, rev::resolve(repo, b)?);
        to_json(hx_engine::tags::diff(repo, a, ia, b, ib)?)
    })
    .await
}

/// Whether a `files_changed` change touches `path` (prefix) / `symbol`.
fn change_matches(c: &Value, path: Option<&str>, symbol: Option<&str>) -> bool {
    let p = c.get("path").and_then(Value::as_str).unwrap_or("");
    if path.is_some_and(|f| !(p == f || p.starts_with(&format!("{}/", f.trim_end_matches('/'))) || (f.ends_with('/') && p.starts_with(f)))) {
        return false;
    }
    match symbol {
        None => true,
        Some(q) => c
            .get("delta")
            .filter(|d| d.is_array())
            .or_else(|| c.pointer("/vs_head/symbols"))
            .and_then(Value::as_array)
            .is_some_and(|ss| ss.iter().any(|s| s.get("path").and_then(Value::as_str).is_some_and(|sp| hx_engine::symbol_matches(sp, q)))),
    }
}

/// Events after `since`, filtered; with path/symbol filters only file edits
/// (narrowed to matching files) and lease violations on them are returned.
fn pick_events(s: &AppState, since: u64, path: Option<&str>, symbol: Option<&str>) -> (u64, Vec<Value>) {
    let log = s.log.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::new();
    for ev in log.items.iter().filter(|e| e["seq"].as_u64().unwrap_or(0) > since) {
        if path.is_none() && symbol.is_none() {
            out.push(ev.clone());
            continue;
        }
        match ev["type"].as_str() {
            Some("files_changed") => {
                let keep: Vec<Value> =
                    ev["changes"].as_array().into_iter().flatten().filter(|c| change_matches(c, path, symbol)).cloned().collect();
                if !keep.is_empty() {
                    let mut e = ev.clone();
                    e["changes"] = Value::Array(keep);
                    out.push(e);
                }
            }
            Some("lease_violation") if change_matches(ev, path, None) => out.push(ev.clone()),
            _ => {}
        }
    }
    (log.next, out)
}

/// Long-poll: return events after `since` as soon as there are any, or an
/// empty list after `wait` seconds (default 25, max 120).
async fn changes(State(s): State<Arc<AppState>>, Query(q): Q) -> ApiResult {
    let since: u64 = q.get("since").and_then(|v| v.parse().ok()).unwrap_or(0);
    let wait = q.get("wait").and_then(|v| v.parse::<u64>().ok()).unwrap_or(25).min(120);
    let (path, symbol) = (q.get("path").map(String::as_str), q.get("symbol").map(String::as_str));
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(wait);
    loop {
        let notified = s.logged.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let (seq, events) = pick_events(&s, since, path, symbol);
        if !events.is_empty() || tokio::time::Instant::now() >= deadline {
            return Ok(Json(json!({ "seq": seq, "events": events })));
        }
        if tokio::time::timeout_at(deadline, notified).await.is_err() {
            let (seq, events) = pick_events(&s, since, path, symbol);
            return Ok(Json(json!({ "seq": seq, "events": events })));
        }
    }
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

fn body_str(b: &Value, k: &str) -> Option<String> {
    b.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// A repository-relative path that stays inside the working copy and out of
/// `.hacx` / `.git`.
fn safe_path(p: &str) -> Result<String, ApiError> {
    let p = p.replace('\\', "/");
    let bad = p.is_empty()
        || p.starts_with('/')
        || p.contains(':')
        || p.split('/').any(|c| c.is_empty() || c == "." || c == "..")
        || matches!(p.split('/').next(), Some(".hacx" | ".git"));
    if bad {
        return Err(ApiError(StatusCode::BAD_REQUEST, format!("refusing to write {p:?}")));
    }
    Ok(p)
}

async fn write_file(State(s): State<Arc<AppState>>, Json(b): Json<Value>) -> ApiResult {
    blocking(s, move |repo| {
        let path = safe_path(&body_str(&b, "path").ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "missing path".into()))?)?;
        let text = b.get("text").and_then(Value::as_str).ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "missing text".into()))?;
        let full = repo.root().join(&path);
        // Refuse to overwrite edits made since the editor loaded the file.
        if let Some(expect) = body_str(&b, "expect") {
            let cur = std::fs::read(&full).ok().map(|d| blake3::hash(&d).to_hex().to_string());
            if cur.as_deref().is_some_and(|c| c != expect) {
                return Err(ApiError(StatusCode::CONFLICT, format!("{path} changed on disk since it was opened")));
            }
        }
        if let Some(d) = full.parent() {
            std::fs::create_dir_all(d).map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        }
        std::fs::write(&full, text).map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        Ok(json!({ "ok": true, "path": path, "hash": blake3::hash(text.as_bytes()).to_hex().to_string() }))
    })
    .await
}

async fn commit(State(s): State<Arc<AppState>>, Json(b): Json<Value>) -> ApiResult {
    blocking(s, move |repo| {
        let message = body_str(&b, "message").ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "a commit needs a message".into()))?;
        let mut repo = Repo::discover(repo.root())?;
        let out = hx_engine::commit(&mut repo, message, body_str(&b, "intent"), None, false)?;
        to_json(out)
    })
    .await
}

async fn claim(State(s): State<Arc<AppState>>, Json(b): Json<Value>) -> ApiResult {
    blocking(s, move |repo| {
        use hx_engine::coord;
        let raw = body_str(&b, "target").ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "missing target".into()))?;
        let (p, sym) = coord::split_target(&raw);
        let target = match sym {
            Some(sym) => format!("{}::{sym}", safe_path(p)?),
            None => safe_path(p)?,
        };
        let ttl = coord::parse_duration(&body_str(&b, "ttl").unwrap_or_else(|| "30m".into()))?;
        let force = b.get("force").and_then(Value::as_bool).unwrap_or(false);
        to_json(coord::claim(repo, &target, &coord::agent(repo), ttl, body_str(&b, "note"), force)?)
    })
    .await
}

async fn release(State(s): State<Arc<AppState>>, Json(b): Json<Value>) -> ApiResult {
    blocking(s, move |repo| {
        use hx_engine::coord;
        let force = b.get("force").and_then(Value::as_bool).unwrap_or(false);
        let target = body_str(&b, "target");
        Ok(json!({ "released": coord::release(repo, target.as_deref(), &coord::agent(repo), force)? }))
    })
    .await
}

async fn tag_new(State(s): State<Arc<AppState>>, Json(b): Json<Value>) -> ApiResult {
    blocking(s, move |repo| {
        let name = body_str(&b, "name").ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "missing name".into()))?;
        let at = rev::resolve(repo, &body_str(&b, "at").unwrap_or_else(|| "@".into()))?;
        let opts = hx_engine::tags::CreateOpts {
            message: body_str(&b, "message"),
            profile: body_str(&b, "profile"),
            base: body_str(&b, "base"),
            force: b.get("force").and_then(Value::as_bool).unwrap_or(false),
        };
        to_json(hx_engine::tags::create(repo, &name, at, opts)?)
    })
    .await
}

async fn merge_state(State(s): State<Arc<AppState>>) -> ApiResult {
    blocking(s, move |repo| {
        use hx_engine::integrate;
        Ok(match integrate::state(repo)? {
            Some(st) => json!({ "merging": true, "label": st.label, "other": st.other, "conflicted": st.conflicted, "unresolved": integrate::unresolved(repo, &st) }),
            None => json!({ "merging": false }),
        })
    })
    .await
}

async fn merge_abort(State(s): State<Arc<AppState>>) -> ApiResult {
    blocking(s, move |repo| Ok(json!({ "restored": hx_engine::integrate::abort(repo)? }))).await
}

async fn shutdown(State(s): State<Arc<AppState>>) -> Json<Value> {
    s.shutdown.notify_one();
    Json(json!({ "ok": true }))
}

async fn org(State(state): State<Arc<AppState>>) -> ApiResult {
    let v = state.org.lock().unwrap_or_else(|e| e.into_inner()).to_json();
    Ok(Json(v))
}

async fn org_file(State(state): State<Arc<AppState>>, Query(q): Q) -> ApiResult {
    let session = param(&q, "session")?.to_string();
    let path = param(&q, "path")?.to_string();
    blocking(state, move |repo| {
        let r = hx_remote::default(repo)?.ok_or_else(|| anyhow::anyhow!("no hub remote configured"))?;
        Ok(hx_remote::Hub::new(r)?.live_file(&session, &path)?)
    })
    .await
}
