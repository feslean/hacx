//! The remote MCP connector: Claude (claude.ai, desktop, mobile) and
//! ChatGPT reach the hub's repositories through `POST /mcp`.
//!
//! - Transport: MCP Streamable HTTP, answering every request with plain
//!   `application/json` (no server-sent stream; `GET /mcp` is 405).
//! - Sign-in: OAuth 2.1 with PKCE (S256) and dynamic client registration,
//!   the hub being its own authorization server. On the consent page the
//!   person pastes their hub token once; the client then holds a short-lived
//!   access token (1 hour) and a rotating refresh token (30 days). Issuing a
//!   person a new hub token (`hxhub user add`) or removing them revokes
//!   every connector sign-in of theirs.
//! - Work: each conversation (MCP session) gets its own lane per repository,
//!   branch `lane/mcp-<user>-<id>`, created at the first tool call. Tools run
//!   the hx binary in that lane. `hx_land` fast-forwards the lane's branch
//!   onto its base branch under the hub's ref lock; `hx_checkpoint`
//!   publishes to GitHub/GitLab (publishers only). Lanes nobody committed to
//!   are removed after a day.
//! - Tools that could leave the repository (a `workspace` directory, writing
//!   patch files, switching or managing lanes, watching the daemon) are not
//!   offered, and path arguments must be relative and stay inside.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow};
use axum::Form;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{Hub, load_users, now_ms, token_hash};

const PROTOCOL: &str = "2025-06-18";
const SUPPORTED: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];
const ACCESS_SECS: i64 = 3600;
const REFRESH_SECS: i64 = 30 * 86400;
const CODE_SECS: i64 = 600;
const SESSION_IDLE_SECS: i64 = 86400;
/// hx tools not offered remotely: they take directories or write files
/// outside the repository, or manage workspaces the connector manages.
const HIDDEN: &[&str] = &["hx_lane", "hx_switch", "hx_watch", "hx_patch"];
/// Free-text arguments, not checked as paths.
const TEXT_ARGS: &[&str] = &["terms", "message", "text", "script", "pattern", "summary", "next", "query", "intent", "reason", "note"];

// ---- state ------------------------------------------------------------------

#[derive(Default)]
pub struct Connector {
    codes: Mutex<HashMap<String, Code>>,
    sessions: Mutex<HashMap<String, Session>>,
    /// Serializes changes to clients.json and tokens.json.
    files: Mutex<()>,
    tools: Mutex<Option<Vec<Value>>>,
}

struct Code {
    client: String,
    redirect: String,
    challenge: String,
    user: String,
    resource: Option<String>,
    expires: i64,
}

struct Session {
    user: String,
    id6: String,
    last: i64,
    /// repository → lane workspace
    lanes: HashMap<String, PathBuf>,
}

#[derive(Serialize, Deserialize, Clone)]
struct Client {
    id: String,
    name: String,
    redirect_uris: Vec<String>,
    created: i64,
}

#[derive(Serialize, Deserialize, Clone)]
struct Grant {
    /// BLAKE3 of the access and refresh tokens.
    access: String,
    refresh: String,
    user: String,
    /// The person's hub token hash when signing in: a new hub token revokes.
    user_hash: String,
    client: String,
    access_expires: i64,
    refresh_expires: i64,
}

fn now() -> i64 {
    now_ms() / 1000
}

fn dir(data: &Path) -> PathBuf {
    data.join("connector")
}

fn read_json<T: serde::de::DeserializeOwned + Default>(p: &Path) -> Result<T> {
    match std::fs::read(p) {
        Ok(b) => Ok(serde_json::from_slice(&b).with_context(|| format!("reading {}", p.display()))?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e.into()),
    }
}

fn write_json<T: Serialize>(p: &Path, v: &T) -> Result<()> {
    std::fs::create_dir_all(p.parent().unwrap_or(Path::new(".")))?;
    let tmp = p.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(v)?)?;
    std::fs::rename(&tmp, p)?;
    Ok(())
}

fn random(prefix: &str) -> Result<String> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|e| anyhow!("no OS randomness: {e}"))?;
    Ok(format!("{prefix}{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>()))
}

fn b64url(bytes: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..=c.len() {
            out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

/// PKCE S256: BASE64URL(SHA256(verifier)) == challenge.
fn pkce_ok(verifier: &str, challenge: &str) -> bool {
    let d = ring::digest::digest(&ring::digest::SHA256, verifier.as_bytes());
    let got = b64url(d.as_ref());
    crate::forge::same(got.as_bytes(), challenge.as_bytes())
}

fn pct(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

/// Redirect URIs: https anywhere, or http on this machine (for local clients).
fn redirect_ok(u: &str) -> bool {
    if u.starts_with("https://") {
        return !u.contains('#');
    }
    let Some(rest) = u.strip_prefix("http://") else { return false };
    let host = rest.split(['/', '?']).next().unwrap_or("");
    let host = host.rsplit_once(':').map(|(h, _)| h).unwrap_or(host);
    matches!(host, "localhost" | "127.0.0.1" | "[::1]")
}

fn host_of(u: &str) -> &str {
    let rest = u.split("://").nth(1).unwrap_or(u);
    rest.split(['/', '?']).next().unwrap_or(rest)
}

// ---- public URL and metadata ---------------------------------------------------

fn public(hub: &Hub) -> Result<&str, Response> {
    hub.public_url.as_deref().ok_or_else(|| {
        (StatusCode::NOT_FOUND, "the connector is off: start the hub with --public-url https://… (the address Claude/ChatGPT reach it at)").into_response()
    })
}

fn resource(base: &str) -> String {
    format!("{base}/mcp")
}

pub async fn protected_resource(State(hub): State<Arc<Hub>>) -> Response {
    let base = match public(&hub) {
        Ok(b) => b,
        Err(r) => return r,
    };
    axum::Json(json!({
        "resource": resource(base),
        "authorization_servers": [base],
        "bearer_methods_supported": ["header"],
        "scopes_supported": ["hacx"],
        "resource_name": "hacx hub",
    }))
    .into_response()
}

pub async fn auth_server(State(hub): State<Arc<Hub>>) -> Response {
    let base = match public(&hub) {
        Ok(b) => b,
        Err(r) => return r,
    };
    axum::Json(json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/oauth/authorize"),
        "token_endpoint": format!("{base}/oauth/token"),
        "registration_endpoint": format!("{base}/oauth/register"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": ["hacx"],
        "authorization_response_iss_parameter_supported": true,
    }))
    .into_response()
}

fn oauth_err(status: StatusCode, error: &str, desc: &str) -> Response {
    (status, axum::Json(json!({ "error": error, "error_description": desc }))).into_response()
}

// ---- registration ---------------------------------------------------------------

pub async fn register(State(hub): State<Arc<Hub>>, body: Bytes) -> Response {
    if let Err(r) = public(&hub) {
        return r;
    }
    let req: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let uris: Vec<String> = req.get("redirect_uris").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
    if uris.is_empty() || uris.len() > 10 || !uris.iter().all(|u| u.len() < 2048 && redirect_ok(u)) {
        return oauth_err(StatusCode::BAD_REQUEST, "invalid_redirect_uri", "redirect_uris must be https (or http on localhost)");
    }
    let name: String = req.get("client_name").and_then(Value::as_str).unwrap_or("MCP client").chars().take(80).collect();
    let Ok(id) = random("hxc_") else { return oauth_err(StatusCode::INTERNAL_SERVER_ERROR, "server_error", "no randomness") };
    let client = Client { id: id.clone(), name: name.clone(), redirect_uris: uris.clone(), created: now() };
    let p = dir(&hub.data).join("clients.json");
    let saved = {
        let _g = hub.connector.files.lock().unwrap_or_else(|e| e.into_inner());
        read_json::<Vec<Client>>(&p).and_then(|mut all| {
            // Keep the list bounded: drop the oldest beyond 500.
            if all.len() >= 500 {
                all.sort_by_key(|c| c.created);
                all.drain(..all.len() - 499);
            }
            all.push(client);
            write_json(&p, &all)
        })
    };
    if let Err(e) = saved {
        return oauth_err(StatusCode::INTERNAL_SERVER_ERROR, "server_error", &e.to_string());
    }
    (
        StatusCode::CREATED,
        axum::Json(json!({
            "client_id": id,
            "client_name": name,
            "redirect_uris": uris,
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
            "client_id_issued_at": now(),
        })),
    )
        .into_response()
}

fn client(hub: &Hub, id: &str) -> Option<Client> {
    read_json::<Vec<Client>>(&dir(&hub.data).join("clients.json")).ok()?.into_iter().find(|c| c.id == id)
}

// ---- authorize ------------------------------------------------------------------

#[derive(Deserialize, Default)]
pub struct AuthorizeQ {
    #[serde(default)]
    response_type: String,
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    redirect_uri: String,
    #[serde(default)]
    code_challenge: String,
    #[serde(default)]
    code_challenge_method: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    resource: String,
    #[serde(default)]
    scope: String,
    /// Only on the consent form's POST.
    #[serde(default)]
    token: String,
    #[serde(default)]
    decision: String,
}

/// Checks that hold before the person is asked anything. Errors before the
/// redirect URI is known to be the client's are shown, never redirected.
fn check_authorize(hub: &Hub, q: &AuthorizeQ) -> Result<Client, String> {
    let c = client(hub, &q.client_id).ok_or("unknown client_id: register the client first")?;
    if !c.redirect_uris.contains(&q.redirect_uri) {
        return Err("redirect_uri is not one this client registered".into());
    }
    if q.response_type != "code" {
        return Err("response_type must be code".into());
    }
    if q.code_challenge_method != "S256" || q.code_challenge.len() < 43 || q.code_challenge.len() > 128 {
        return Err("PKCE with code_challenge_method=S256 is required".into());
    }
    if let Some(base) = hub.public_url.as_deref()
        && !q.resource.is_empty()
        && q.resource.trim_end_matches('/') != resource(base)
        && q.resource.trim_end_matches('/') != base
    {
        return Err(format!("resource must be {}", resource(base)));
    }
    Ok(c)
}

fn page(title: &str, body: &str) -> Response {
    let html = format!(
        "<!DOCTYPE html><html><head><meta charset=utf-8><meta name=viewport content=\"width=device-width,initial-scale=1\"><title>{t}</title>\
<style>body{{font:15px/1.5 system-ui,sans-serif;max-width:30rem;margin:3rem auto;padding:0 1rem;color:#1d1d1f}}h1{{font-size:1.3rem}}\
input[type=password]{{width:100%;padding:.5rem;font:inherit;box-sizing:border-box}}button{{font:inherit;padding:.45rem 1rem;margin:.8rem .5rem 0 0}}\
.muted{{color:#666;font-size:.9rem}}code{{background:#f2f2f2;padding:0 .25rem}}</style></head><body>{body}</body></html>",
        t = esc(title)
    );
    let mut r = Html(html).into_response();
    let h = r.headers_mut();
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    r
}

fn consent(c: &Client, q: &AuthorizeQ, error: Option<&str>) -> Response {
    let hidden: String = [
        ("response_type", &q.response_type),
        ("client_id", &q.client_id),
        ("redirect_uri", &q.redirect_uri),
        ("code_challenge", &q.code_challenge),
        ("code_challenge_method", &q.code_challenge_method),
        ("state", &q.state),
        ("resource", &q.resource),
        ("scope", &q.scope),
    ]
    .iter()
    .map(|(k, v)| format!("<input type=hidden name={k} value=\"{}\">", esc(v)))
    .collect();
    let err = error.map(|e| format!("<p style=\"color:#b00020\">{}</p>", esc(e))).unwrap_or_default();
    page(
        "Connect to the hacx hub",
        &format!(
            "<h1>Connect {name} to this hacx hub</h1>\
<p><b>{name}</b> (returning to <code>{host}</code>) asks to work on this hub's repositories as you: read code and history, edit and commit on its own branches, land them, and publish checkpoints if you are a publisher.</p>\
{err}<form method=post action=\"authorize\">{hidden}\
<label>Your hub token (from <code>hxhub user add</code>)<br><input type=password name=token autocomplete=off autofocus></label><br>\
<button name=decision value=allow>Allow</button><button name=decision value=deny>Deny</button></form>\
<p class=muted>The token is checked here and not given to {name}; it gets its own sign-in, which you can revoke by issuing yourself a new hub token.</p>",
            name = esc(&c.name),
            host = esc(host_of(&q.redirect_uri)),
        ),
    )
}

fn back(q: &AuthorizeQ, hub: &Hub, params: &[(&str, &str)]) -> Response {
    let mut url = q.redirect_uri.clone();
    url.push(if url.contains('?') { '&' } else { '?' });
    let mut parts: Vec<String> = params.iter().map(|(k, v)| format!("{k}={}", pct(v))).collect();
    if !q.state.is_empty() {
        parts.push(format!("state={}", pct(&q.state)));
    }
    if let Some(base) = hub.public_url.as_deref() {
        parts.push(format!("iss={}", pct(base)));
    }
    url.push_str(&parts.join("&"));
    Redirect::to(&url).into_response()
}

pub async fn authorize_get(State(hub): State<Arc<Hub>>, Query(q): Query<AuthorizeQ>) -> Response {
    if let Err(r) = public(&hub) {
        return r;
    }
    match check_authorize(&hub, &q) {
        Ok(c) => consent(&c, &q, None),
        Err(e) => page("Cannot connect", &format!("<h1>Cannot connect</h1><p>{}</p>", esc(&e))),
    }
}

pub async fn authorize_post(State(hub): State<Arc<Hub>>, Form(q): Form<AuthorizeQ>) -> Response {
    if let Err(r) = public(&hub) {
        return r;
    }
    let c = match check_authorize(&hub, &q) {
        Ok(c) => c,
        Err(e) => return page("Cannot connect", &format!("<h1>Cannot connect</h1><p>{}</p>", esc(&e))),
    };
    if q.decision != "allow" {
        return back(&q, &hub, &[("error", "access_denied")]);
    }
    let h = token_hash(q.token.trim());
    let Some(user) = load_users(&hub.data).ok().and_then(|us| us.into_iter().find(|u| u.hash == h)) else {
        return consent(&c, &q, Some("That is not a valid hub token."));
    };
    let Ok(code) = random("hxa_") else { return page("Error", "<p>no randomness</p>") };
    let mut codes = hub.connector.codes.lock().unwrap_or_else(|e| e.into_inner());
    codes.retain(|_, c| c.expires > now());
    codes.insert(
        code.clone(),
        Code { client: c.id, redirect: q.redirect_uri.clone(), challenge: q.code_challenge.clone(), user: user.name, resource: Some(q.resource.clone()).filter(|r| !r.is_empty()), expires: now() + CODE_SECS },
    );
    drop(codes);
    back(&q, &hub, &[("code", &code)])
}

// ---- token ----------------------------------------------------------------------

#[derive(Deserialize, Default)]
pub struct TokenReq {
    #[serde(default)]
    grant_type: String,
    #[serde(default)]
    code: String,
    #[serde(default)]
    redirect_uri: String,
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    code_verifier: String,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    resource: String,
}

fn issue(hub: &Hub, user: &str, client: &str, replacing: Option<&str>) -> Result<Value> {
    let users = load_users(&hub.data)?;
    let u = users.iter().find(|u| u.name == user).ok_or_else(|| anyhow!("unknown user"))?;
    let (access, refresh) = (random("hxo_")?, random("hxr_")?);
    let g = Grant {
        access: token_hash(&access),
        refresh: token_hash(&refresh),
        user: user.into(),
        user_hash: u.hash.clone(),
        client: client.into(),
        access_expires: now() + ACCESS_SECS,
        refresh_expires: now() + REFRESH_SECS,
    };
    let p = dir(&hub.data).join("tokens.json");
    let _l = hub.connector.files.lock().unwrap_or_else(|e| e.into_inner());
    let mut all: Vec<Grant> = read_json(&p)?;
    let t = now();
    all.retain(|x| x.refresh_expires > t && Some(x.refresh.as_str()) != replacing);
    all.push(g);
    write_json(&p, &all)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
    }
    Ok(json!({ "access_token": access, "token_type": "Bearer", "expires_in": ACCESS_SECS, "refresh_token": refresh, "scope": "hacx" }))
}

pub async fn token(State(hub): State<Arc<Hub>>, Form(r): Form<TokenReq>) -> Response {
    if let Err(resp) = public(&hub) {
        return resp;
    }
    let out = match r.grant_type.as_str() {
        "authorization_code" => {
            let code = hub.connector.codes.lock().unwrap_or_else(|e| e.into_inner()).remove(&r.code);
            let Some(c) = code.filter(|c| c.expires > now()) else {
                return oauth_err(StatusCode::BAD_REQUEST, "invalid_grant", "unknown or expired code");
            };
            if c.client != r.client_id || c.redirect != r.redirect_uri {
                return oauth_err(StatusCode::BAD_REQUEST, "invalid_grant", "client_id or redirect_uri does not match the authorization");
            }
            if !pkce_ok(&r.code_verifier, &c.challenge) {
                return oauth_err(StatusCode::BAD_REQUEST, "invalid_grant", "PKCE verification failed");
            }
            if let Some(res) = &c.resource
                && !r.resource.is_empty()
                && r.resource != *res
            {
                return oauth_err(StatusCode::BAD_REQUEST, "invalid_target", "resource differs from the authorization request");
            }
            let h = hub.clone();
            tokio::task::spawn_blocking(move || issue(&h, &c.user, &c.client, None)).await.map_err(|e| anyhow!("{e}")).and_then(|x| x)
        }
        "refresh_token" => {
            let h = hub.clone();
            let rt = r.refresh_token.clone();
            let found = tokio::task::spawn_blocking(move || -> Result<Option<Grant>> {
                let all: Vec<Grant> = read_json(&dir(&h.data).join("tokens.json"))?;
                let rh = token_hash(&rt);
                Ok(all.into_iter().find(|g| g.refresh == rh && g.refresh_expires > now()))
            })
            .await
            .map_err(|e| anyhow!("{e}"))
            .and_then(|x| x);
            match found {
                Ok(Some(g)) if valid_user(&hub, &g) && (r.client_id.is_empty() || r.client_id == g.client) => {
                    let h = hub.clone();
                    tokio::task::spawn_blocking(move || issue(&h, &g.user, &g.client, Some(&g.refresh))).await.map_err(|e| anyhow!("{e}")).and_then(|x| x)
                }
                Ok(_) => return oauth_err(StatusCode::BAD_REQUEST, "invalid_grant", "unknown, expired or revoked refresh token"),
                Err(e) => Err(e),
            }
        }
        _ => return oauth_err(StatusCode::BAD_REQUEST, "unsupported_grant_type", "use authorization_code or refresh_token"),
    };
    match out {
        Ok(v) => {
            let mut resp = axum::Json(v).into_response();
            resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            resp
        }
        Err(e) => oauth_err(StatusCode::INTERNAL_SERVER_ERROR, "server_error", &e.to_string()),
    }
}

/// Still a hub user, with the same hub token as when they signed in.
fn valid_user(hub: &Hub, g: &Grant) -> bool {
    load_users(&hub.data).ok().is_some_and(|us| us.iter().any(|u| u.name == g.user && u.hash == g.user_hash))
}

fn bearer_user(hub: &Hub, headers: &HeaderMap) -> Option<String> {
    let t = headers.get(header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ")?.trim();
    let h = token_hash(t);
    let all: Vec<Grant> = read_json(&dir(&hub.data).join("tokens.json")).ok()?;
    let g = all.into_iter().find(|g| g.access == h && g.access_expires > now())?;
    valid_user(hub, &g).then_some(g.user)
}

// ---- MCP ------------------------------------------------------------------------

fn unauthorized(base: &str) -> Response {
    let mut r = (StatusCode::UNAUTHORIZED, axum::Json(json!({ "error": "invalid_token", "error_description": "sign in to the hub" }))).into_response();
    let v = format!("Bearer resource_metadata=\"{base}/.well-known/oauth-protected-resource/mcp\"");
    if let Ok(v) = HeaderValue::from_str(&v) {
        r.headers_mut().insert(header::WWW_AUTHENTICATE, v);
    }
    r
}

pub async fn mcp_get() -> Response {
    (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "POST, DELETE")], "this server answers POST with JSON and offers no event stream").into_response()
}

pub async fn mcp_delete(State(hub): State<Arc<Hub>>, headers: HeaderMap) -> Response {
    let Some(user) = bearer_user(&hub, &headers) else { return StatusCode::UNAUTHORIZED.into_response() };
    if let Some(id) = headers.get("mcp-session-id").and_then(|v| v.to_str().ok()) {
        let mut s = hub.connector.sessions.lock().unwrap_or_else(|e| e.into_inner());
        if s.get(id).is_some_and(|x| x.user == user) {
            s.remove(id);
        }
    }
    StatusCode::NO_CONTENT.into_response()
}

/// DNS-rebinding guard: a browser page on this machine must not reach a hub
/// that is published under another name.
fn origin_ok(base: &str, headers: &HeaderMap) -> bool {
    let Some(o) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else { return true };
    if o == "null" {
        return false;
    }
    let host = host_of(o);
    let host = host.rsplit_once(':').map(|(h, _)| h).unwrap_or(host);
    let local = matches!(host, "localhost" | "127.0.0.1" | "[::1]");
    !local || {
        let bh = host_of(base);
        let bh = bh.rsplit_once(':').map(|(h, _)| h).unwrap_or(bh);
        matches!(bh, "localhost" | "127.0.0.1" | "[::1]")
    }
}

fn rpc(id: &Value, result: Result<Value, (i64, String)>) -> Value {
    match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err((code, m)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": m } }),
    }
}

pub async fn mcp_post(State(hub): State<Arc<Hub>>, headers: HeaderMap, body: Bytes) -> Response {
    let base = match public(&hub) {
        Ok(b) => b.to_string(),
        Err(r) => return r,
    };
    if !origin_ok(&base, &headers) {
        return (StatusCode::FORBIDDEN, "origin not allowed").into_response();
    }
    let h2 = hub.clone();
    let hd = headers.clone();
    let user = tokio::task::spawn_blocking(move || bearer_user(&h2, &hd)).await.ok().flatten();
    let Some(user) = user else { return unauthorized(&base) };
    if let Some(v) = headers.get("mcp-protocol-version").and_then(|v| v.to_str().ok())
        && !SUPPORTED.contains(&v)
    {
        return (StatusCode::BAD_REQUEST, format!("unsupported MCP-Protocol-Version {v}")).into_response();
    }
    let msg: Value = match serde_json::from_slice(&body) {
        Ok(m) => m,
        Err(e) => return axum::Json(rpc(&Value::Null, Err((-32700, format!("parse error: {e}"))))).into_response(),
    };
    if msg.is_array() {
        return axum::Json(rpc(&Value::Null, Err((-32600, "batches are not supported".into())))).into_response();
    }
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("").to_string();
    let Some(id) = msg.get("id").cloned() else {
        // A notification or a response: nothing to answer.
        return StatusCode::ACCEPTED.into_response();
    };
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let session = headers.get("mcp-session-id").and_then(|v| v.to_str().ok()).map(String::from);

    if method == "initialize" {
        let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL);
        let version = if SUPPORTED.contains(&asked) { asked } else { PROTOCOL };
        let Ok(sid) = random("") else { return StatusCode::INTERNAL_SERVER_ERROR.into_response() };
        {
            let mut s = hub.connector.sessions.lock().unwrap_or_else(|e| e.into_inner());
            s.retain(|_, x| x.last > now() - SESSION_IDLE_SECS);
            s.insert(sid.clone(), Session { user: user.clone(), id6: sid[..6].to_string(), last: now(), lanes: HashMap::new() });
        }
        let h = hub.clone();
        let text = tokio::task::spawn_blocking(move || instructions(&h)).await.unwrap_or_default();
        let mut r = axum::Json(rpc(
            &id,
            Ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "hacx-hub", "title": "hacx", "version": env!("CARGO_PKG_VERSION") },
                "instructions": text,
            })),
        ))
        .into_response();
        r.headers_mut().insert("mcp-session-id", HeaderValue::from_str(&sid).expect("hex"));
        return r;
    }

    // Everything else belongs to a session of this user.
    let Some(sid) = session else {
        return (StatusCode::BAD_REQUEST, "missing Mcp-Session-Id: initialize first").into_response();
    };
    {
        let mut s = hub.connector.sessions.lock().unwrap_or_else(|e| e.into_inner());
        match s.get_mut(&sid) {
            Some(x) if x.user == user => x.last = now(),
            _ => return (StatusCode::NOT_FOUND, "unknown session: initialize again").into_response(),
        }
    }
    let h = hub.clone();
    let result = tokio::task::spawn_blocking(move || match method.as_str() {
        "ping" => Ok(json!({})),
        "tools/list" => tool_list(&h).map(|t| json!({ "tools": t })).map_err(|e| (-32603, format!("{e:#}"))),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("").to_string();
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let (text, is_error) = match call(&h, &sid, &user, &name, args) {
                Ok(t) => (t, false),
                Err(e) => (format!("{e:#}"), true),
            };
            Ok(json!({ "content": [{ "type": "text", "text": text }], "isError": is_error }))
        }
        m => Err((-32601, format!("method not found: {m}"))),
    })
    .await
    .unwrap_or_else(|e| Err((-32603, e.to_string())));
    axum::Json(rpc(&id, result)).into_response()
}

// ---- tools ------------------------------------------------------------------------

/// The hx binary: HXHUB_HX, else next to hxhub, else on PATH.
fn hx_exe() -> PathBuf {
    if let Ok(p) = std::env::var("HXHUB_HX") {
        return p.into();
    }
    if let Ok(me) = std::env::current_exe()
        && let Some(d) = me.parent()
    {
        let p = d.join(if cfg!(windows) { "hx.exe" } else { "hx" });
        if p.exists() {
            return p;
        }
    }
    "hx".into()
}

fn hx(dir: &Path, args: &[&str], stdin: Option<&str>, agent: &str) -> Result<(String, bool)> {
    let mut c = Command::new(hx_exe());
    c.args(args).current_dir(dir).env("HX_AGENT", agent).env("HX_SESSION", agent);
    // Commits made for a hub user carry their name, not the hub machine's.
    if let Some(user) = agent.strip_suffix("@mcp") {
        c.env("HX_AUTHOR", format!("{user} <{user}@hxhub>"));
    }
    c.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().with_context(|| format!("running {} (set HXHUB_HX to the hx binary)", hx_exe().display()))?;
    if let (Some(text), Some(mut w)) = (stdin, child.stdin.take()) {
        use std::io::Write;
        w.write_all(text.as_bytes())?;
    }
    let o = child.wait_with_output()?;
    let mut text = String::from_utf8_lossy(&o.stdout).into_owned();
    let err = String::from_utf8_lossy(&o.stderr);
    if !err.trim().is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(err.trim_end());
    }
    Ok((text, o.status.success()))
}

fn instructions(hub: &Hub) -> String {
    let base = hub.data.join("repos");
    let text = hx(&base, &["mcp", "instructions"], None, "hub").map(|(t, _)| t).unwrap_or_default();
    // The guidance is the same as local, minus the brief of one repository
    // and the lane advice (the connector manages lanes).
    let general = text.split("\n\n").take(2).collect::<Vec<_>>().join("\n\n");
    let repos = hub.repo_names();
    format!(
        "{general}\n\nThis is a hacx hub. Repositories (pass one as `project` to every tool): {}.\n\
Each conversation works in its own lane per repository (branch lane/mcp-…), made at the first call: commits go there, never straight to a shared branch. \
When the work is done and committed, hx_land puts it on the branch it started from (fast-forward; if that branch moved, hx_land merges it in first and reports conflicts). \
hx_checkpoint publishes the repository's branch to GitHub/GitLab (publishers only). Start with hx_explore.",
        if repos.is_empty() { "none yet".into() } else { repos.join(", ") }
    )
}

fn tool_list(hub: &Hub) -> Result<Vec<Value>> {
    let mut cache = hub.connector.tools.lock().unwrap_or_else(|e| e.into_inner());
    if cache.is_none() {
        let (text, ok) = hx(&hub.data, &["mcp", "tools"], None, "hub")?;
        if !ok {
            return Err(anyhow!("hx mcp tools failed: {text}"));
        }
        let start = text.find('[').ok_or_else(|| anyhow!("hx mcp tools: no JSON"))?;
        *cache = Some(serde_json::from_str(&text[start..])?);
    }
    let repos = hub.repo_names();
    let project = json!({ "type": "string", "enum": repos, "description": "Hub repository, e.g. acme/app" });
    let mut out: Vec<Value> = Vec::new();
    for t in cache.clone().unwrap_or_default() {
        let name = t["name"].as_str().unwrap_or("");
        if HIDDEN.contains(&name) {
            continue;
        }
        let mut t = t.clone();
        if let Some(p) = t.pointer_mut("/inputSchema/properties").and_then(Value::as_object_mut) {
            p.remove("workspace");
            p.insert("project".into(), project.clone());
        }
        if let Some(r) = t.pointer_mut("/inputSchema/required").and_then(Value::as_array_mut) {
            r.push(json!("project"));
        }
        out.push(t);
    }
    out.insert(0, json!({ "name": "hx_projects", "description": "The hub's repositories, with their branches.", "inputSchema": { "type": "object", "properties": {} }, "annotations": { "readOnlyHint": true } }));
    out.push(json!({
        "name": "hx_land",
        "description": "Put this conversation's committed work in `project` on the branch its lane started from (merging that branch in first if it moved). Commit first.",
        "inputSchema": { "type": "object", "properties": { "project": project.clone() }, "required": ["project"] }
    }));
    out.push(json!({
        "name": "hx_checkpoint",
        "description": "Publish the repository's branch to GitHub/GitLab as one checkpoint commit (needs the publisher role). Land your lane first. `dry_run` previews; `list` shows the timeline and open pull/merge requests.",
        "inputSchema": { "type": "object", "properties": {
            "project": project,
            "message": { "type": "string", "description": "Checkpoint message (what this publish brings)" },
            "tag": { "type": "string", "description": "Also tag it, e.g. v1.2" },
            "dry_run": { "type": "boolean" },
            "list": { "type": "boolean" }
        }, "required": ["project"] }
    }));
    Ok(out)
}

/// Path arguments stay relative and inside the repository.
fn check_args(v: &Value, key: &str) -> Result<()> {
    match v {
        Value::Object(m) => m.iter().try_for_each(|(k, x)| check_args(x, k)),
        Value::Array(a) => a.iter().try_for_each(|x| check_args(x, key)),
        Value::String(s) if !TEXT_ARGS.contains(&key) => {
            let p = s.split("::").next().unwrap_or(s).replace('\\', "/");
            let abs = p.starts_with('/') || p.as_bytes().get(1) == Some(&b':') || p.starts_with("~");
            if abs || p.split('/').any(|c| c == "..") {
                return Err(anyhow!("{key}: paths must be relative to the repository and stay inside it ({s:?})"));
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn call(hub: &Hub, sid: &str, user: &str, name: &str, mut args: Value) -> Result<String> {
    if name == "hx_projects" {
        let mut out = String::new();
        for n in hub.repo_names() {
            let branches = hub.repo(&n, false).ok().flatten().and_then(|r| r.branches().ok()).unwrap_or_default();
            let b: Vec<String> = branches.iter().filter(|(b, _)| !b.starts_with("lane/")).map(|(b, id)| format!("{b} {}", id.short())).collect();
            out.push_str(&format!("{n}: {}\n", b.join(", ")));
        }
        return Ok(if out.is_empty() { "no repositories on this hub yet".into() } else { out });
    }
    let project = args.get("project").and_then(Value::as_str).map(String::from).ok_or_else(|| anyhow!("pass `project` (see hx_projects)"))?;
    if !hub.repo_names().contains(&project) {
        return Err(anyhow!("no repository {project:?} on this hub (see hx_projects)"));
    }
    if let Some(m) = args.as_object_mut() {
        m.remove("project");
        m.remove("workspace");
    }
    if name == "hx_checkpoint" {
        return checkpoint(hub, &project, user, &args);
    }
    if !name.starts_with("hx_") || HIDDEN.contains(&name) {
        return Err(anyhow!("unknown tool {name}"));
    }
    check_args(&args, "")?;
    let agent = format!("{user}@mcp");
    let ws = lane(hub, sid, user, &project)?;
    if name == "hx_land" {
        return land(hub, &project, &ws, user, &agent);
    }
    let (text, ok) = hx(&ws, &["mcp", "call", name], Some(&args.to_string()), &agent)?;
    let v: Value = serde_json::from_str(text.lines().last().unwrap_or("")).map_err(|_| anyhow!("{text}"))?;
    let out = v["text"].as_str().unwrap_or("").to_string();
    if ok && !v["isError"].as_bool().unwrap_or(false) { Ok(out) } else { Err(anyhow!("{out}")) }
}

/// This session's lane in `project`, made on first use from the default branch.
fn lane(hub: &Hub, sid: &str, user: &str, project: &str) -> Result<PathBuf> {
    let id6 = {
        let s = hub.connector.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let x = s.get(sid).ok_or_else(|| anyhow!("session ended"))?;
        if let Some(p) = x.lanes.get(project) {
            return Ok(p.clone());
        }
        x.id6.clone()
    };
    let repo = hub.repo(project, false).map_err(|e| anyhow!(e.1))?.ok_or_else(|| anyhow!("no repository {project}"))?;
    let branches = repo.branches()?;
    let onto = ["main", "master", "trunk"]
        .iter()
        .find(|b| branches.iter().any(|(n, _)| n == *b))
        .map(|b| b.to_string())
        .or_else(|| branches.iter().map(|(n, _)| n.clone()).find(|n| !n.starts_with("lane/")))
        .ok_or_else(|| anyhow!("{project} has no branches yet: push to it first"))?;
    let safe: String = user.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' }).collect();
    let name = format!("mcp-{safe}-{id6}");
    let path = std::path::absolute(dir(&hub.data).join("lanes").join(project).join(&name))?;
    let root = hub.data.join("repos").join(project);
    if !path.join(hx_core::HACX_DIR).is_dir() {
        let _g = hub.refs.lock().unwrap_or_else(|e| e.into_inner());
        std::fs::create_dir_all(path.parent().unwrap_or(&path))?;
        let p = path.to_string_lossy().into_owned();
        let (text, ok) = hx(&root, &["lane", "new", &name, "--onto", &onto, "--path", &p, "--agent", &format!("{user}@mcp")], None, "hub")?;
        if !ok {
            return Err(anyhow!("making a lane in {project}: {text}"));
        }
    }
    let mut s = hub.connector.sessions.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(x) = s.get_mut(sid) {
        x.lanes.insert(project.into(), path.clone());
    }
    Ok(path)
}

/// Sync the lane with its branch, then fast-forward the branch to the lane.
fn land(hub: &Hub, project: &str, ws: &Path, user: &str, agent: &str) -> Result<String> {
    let (text, ok) = hx(ws, &["lane", "sync", "--json"], None, agent)?;
    if !ok {
        return Err(anyhow!("{text}"));
    }
    let start = text.find('{').unwrap_or(0);
    let sync: Value = serde_json::from_str(&text[start..]).unwrap_or(Value::Null);
    if text.contains("\"conflict\"") || sync.get("conflicts").is_some_and(|c| c.as_array().is_some_and(|a| !a.is_empty())) {
        let (human, _) = hx(ws, &["status"], None, agent)?;
        return Err(anyhow!("the branch moved and merging it into your lane conflicts; resolve the markers, hx_commit, then hx_land again.\n{human}"));
    }
    let lane_repo = hx_core::Repo::discover(ws)?;
    let lane_branch = lane_repo.head()?.branch.ok_or_else(|| anyhow!("lane HEAD is detached"))?;
    let (list, _) = hx(ws, &["lane", "list", "--json"], None, agent)?;
    let list: Value = serde_json::from_str(&list[list.find('[').unwrap_or(0)..]).unwrap_or(Value::Null);
    let onto = list
        .as_array()
        .and_then(|a| a.iter().find(|l| l["branch"] == lane_branch.as_str()))
        .and_then(|l| l["onto"].as_str())
        .ok_or_else(|| anyhow!("cannot find this lane's base branch"))?
        .to_string();
    let repo = hub.repo(project, false).map_err(|e| anyhow!(e.1))?.ok_or_else(|| anyhow!("no repository"))?;
    let _g = hub.refs.lock().unwrap_or_else(|e| e.into_inner());
    let tip = repo.read_branch(&lane_branch)?.ok_or_else(|| anyhow!("{lane_branch} is gone"))?;
    let cur = repo.read_branch(&onto)?;
    if cur == Some(tip) {
        return Ok(format!("nothing to land: {onto} already has this lane's work"));
    }
    if let Some(c) = cur
        && !hx_core::sync::reachable_changes(&repo, &[tip])?.contains(&c)
    {
        return Err(anyhow!("{onto} moved while landing; run hx_land again"));
    }
    repo.write_branch(&onto, tip)?;
    drop(_g);
    hub.live.emit(json!({ "type": "ref", "repo": project, "branch": onto, "id": tip, "user": user, "at": now_ms() }));
    Ok(format!("landed on {onto} at {} (clients get it with hx fetch)", tip.short()))
}

fn checkpoint(hub: &Hub, project: &str, user: &str, args: &Value) -> Result<String> {
    if args["list"].as_bool().unwrap_or(false) {
        let s = crate::mirror::describe_text(hub, project)?;
        return Ok(s);
    }
    let dry = args["dry_run"].as_bool().unwrap_or(false);
    let message = args["message"].as_str().unwrap_or("").trim().to_string();
    if !dry {
        let publisher = load_users(&hub.data)?.iter().any(|u| u.name == user && u.publisher);
        if !publisher {
            return Err(anyhow!("{user} may not publish checkpoints (a hub admin runs: hxhub user publisher {user} on)"));
        }
        if message.is_empty() {
            return Err(anyhow!("a checkpoint needs a message"));
        }
    }
    let by = format!("{user} <{user}@hxhub>");
    let out = crate::mirror::publish_for(hub, project, &message, args["tag"].as_str(), &by, dry)?;
    Ok(out)
}

/// Remove connector lanes nobody committed to, idle for a day.
pub async fn reaper(hub: Arc<Hub>) {
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
        let h = hub.clone();
        let _ = tokio::task::spawn_blocking(move || reap(&h)).await;
    }
}

fn reap(hub: &Hub) {
    let live: Vec<PathBuf> = hub.connector.sessions.lock().unwrap_or_else(|e| e.into_inner()).values().filter(|s| s.last > now() - SESSION_IDLE_SECS).flat_map(|s| s.lanes.values().cloned()).collect();
    let base = dir(&hub.data).join("lanes");
    for project in hub.repo_names() {
        let Ok(rd) = std::fs::read_dir(base.join(&project)) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d.as_secs() as i64 > SESSION_IDLE_SECS);
            if !name.starts_with("mcp-") || live.contains(&p) || !old {
                continue;
            }
            // Without --force, hx refuses lanes with unlanded work.
            let _ = hx(&hub.data.join("repos").join(&project), &["lane", "rm", &name], None, "hub");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_s256() {
        // RFC 7636 appendix B.
        assert!(pkce_ok("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk", "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"));
        assert!(!pkce_ok("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXK", "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"));
    }

    #[test]
    fn redirect_uris() {
        assert!(redirect_ok("https://claude.ai/api/mcp/auth_callback"));
        assert!(redirect_ok("https://chatgpt.com/connector_platform_oauth_redirect"));
        assert!(redirect_ok("http://localhost:6274/oauth/callback"));
        assert!(redirect_ok("http://127.0.0.1/cb"));
        assert!(!redirect_ok("http://evil.example/cb"));
        assert!(!redirect_ok("http://localhost.evil.example/cb"));
        assert!(!redirect_ok("https://x.example/cb#frag"));
        assert!(!redirect_ok("javascript:alert(1)"));
    }

    #[test]
    fn path_arguments_stay_inside() {
        assert!(check_args(&json!({ "targets": ["src/a.rs::Foo::bar", "README.md"] }), "").is_ok());
        assert!(check_args(&json!({ "message": "fix ../ handling", "script": "@@ create ../x" }), "").is_ok());
        assert!(check_args(&json!({ "targets": ["../../users.json"] }), "").is_err());
        assert!(check_args(&json!({ "path": "a/../../b" }), "").is_err());
        assert!(check_args(&json!({ "path": "/etc/passwd" }), "").is_err());
        assert!(check_args(&json!({ "path": r"C:\Windows\win.ini" }), "").is_err());
        assert!(check_args(&json!({ "file": "~/.ssh/id_ed25519" }), "").is_err());
    }

    #[test]
    fn origins() {
        let h = |o: &str| {
            let mut m = HeaderMap::new();
            m.insert(header::ORIGIN, HeaderValue::from_str(o).unwrap());
            m
        };
        assert!(origin_ok("https://hub.example.com", &HeaderMap::new()));
        assert!(origin_ok("https://hub.example.com", &h("https://claude.ai")));
        assert!(!origin_ok("https://hub.example.com", &h("http://localhost:3000")));
        assert!(!origin_ok("https://hub.example.com", &h("null")));
        assert!(origin_ok("http://127.0.0.1:7420", &h("http://localhost:6274")));
    }

    #[test]
    fn escaping() {
        assert_eq!(esc("<a href=\"x\">&'"), "&lt;a href=&quot;x&quot;&gt;&amp;&#39;");
        assert_eq!(pct("a b&c=d/é"), "a%20b%26c%3Dd%2F%C3%A9");
    }
}
