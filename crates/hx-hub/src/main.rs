//! `hxhub` — the hacx hub: an organization's shared repositories plus a live
//! presence channel (who is working on which tree, editing what, right now).
//!
//! ```text
//! hxhub --data ./hub user add alice        # prints alice's token once
//! hxhub --data ./hub serve --listen 0.0.0.0:7420 --tls-cert c.pem --tls-key k.pem
//! ```
//!
//! Every request needs `Authorization: Bearer <token>`. Only BLAKE3 hashes
//! of tokens are stored (`users.json`). Repositories are ordinary hacx stores
//! under `repos/<org>/<name>`, created on first push; every hub user can read
//! and push every repository — the hub is the organization.
//!
//! | route                                  | does                                        |
//! |----------------------------------------|---------------------------------------------|
//! | GET  /api/whoami                       | the token's user                            |
//! | GET  /api/repos                        | repositories with their branches            |
//! | GET  /api/refs?repo=                   | branches of one repository                  |
//! | GET  /api/changes?repo=                | ids of every change it has (push planning)  |
//! | POST /api/objects?repo= (pack)         | store a pack (objects verified)             |
//! | POST /api/pack?repo= {want,have}       | a pack of what the caller lacks             |
//! | POST /api/ref?repo= {branch,old,new,force} | compare-and-swap a branch (ff only)     |
//! | POST /api/live/state {session,…}       | publish a session's presence and edits      |
//! | POST /api/live/leave {session}         | end a session                               |
//! | GET  /api/live?since=&wait=            | all sessions + edit events (long-poll)      |
//! | GET  /api/live/file?session=&path=     | a session's current text of a file          |

mod live;

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Query, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use clap::{Parser, Subcommand};
use hx_core::{ObjectId, Repo, sync};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Parser)]
#[command(name = "hxhub", version, about = "hacx hub: shared repositories and live presence")]
struct Args {
    /// Hub data directory (users, repositories).
    #[arg(long, global = true, default_value = "hxhub-data")]
    data: PathBuf,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the hub.
    Serve {
        /// Address to listen on. Use 0.0.0.0:7420 to accept other machines.
        #[arg(long, default_value = "127.0.0.1:7420")]
        listen: SocketAddr,
        /// PEM certificate chain for HTTPS (with --tls-key).
        #[arg(long, requires = "tls_key")]
        tls_cert: Option<PathBuf>,
        #[arg(long, requires = "tls_cert")]
        tls_key: Option<PathBuf>,
    },
    /// Manage users and their tokens.
    User {
        #[command(subcommand)]
        cmd: UserCmd,
    },
}

#[derive(Subcommand)]
enum UserCmd {
    /// Create a user (or issue a new token for one) and print the token.
    Add { name: String },
    List,
    Rm { name: String },
}

// ---- users --------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone)]
struct User {
    name: String,
    /// BLAKE3 of the token, hex.
    hash: String,
    created: i64,
}

fn users_path(data: &Path) -> PathBuf {
    data.join("users.json")
}

fn load_users(data: &Path) -> Result<Vec<User>> {
    match std::fs::read(users_path(data)) {
        Ok(b) => Ok(serde_json::from_slice(&b).context("reading users.json")?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

fn save_users(data: &Path, users: &[User]) -> Result<()> {
    std::fs::create_dir_all(data)?;
    hx_core::repo::write_atomic(&users_path(data), &serde_json::to_vec_pretty(users)?)?;
    Ok(())
}

fn token_hash(token: &str) -> String {
    blake3::hash(token.as_bytes()).to_hex().to_string()
}

fn new_token() -> Result<String> {
    let mut b = [0u8; 24];
    getrandom::fill(&mut b).map_err(|e| anyhow::anyhow!("no OS randomness: {e}"))?;
    Ok(format!("hxt_{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>()))
}

fn valid_user(name: &str) -> bool {
    !name.is_empty() && name.len() <= 40 && name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

// ---- state --------------------------------------------------------------

pub struct Hub {
    data: PathBuf,
    /// Serializes branch updates.
    refs: std::sync::Mutex<()>,
    pub live: live::Live,
}

#[derive(Clone)]
pub struct Caller(pub String);

impl Hub {
    fn repo_dir(&self, name: &str) -> PathBuf {
        self.data.join("repos").join(name)
    }

    /// Open a hub repository; `create` makes it on first use.
    fn repo(&self, name: &str, create: bool) -> Result<Option<Repo>, ApiError> {
        if !hx_remote::valid_repo_name(name) {
            return Err(ApiError(StatusCode::BAD_REQUEST, format!("invalid repository name {name:?}")));
        }
        let dir = self.repo_dir(name);
        if dir.join(hx_core::HACX_DIR).is_dir() {
            return Ok(Some(Repo::discover(&dir)?));
        }
        if !create {
            return Ok(None);
        }
        std::fs::create_dir_all(&dir).map_err(anyhow::Error::from)?;
        Ok(Some(Repo::init(&dir)?))
    }

    fn repo_names(&self) -> Vec<String> {
        let mut out = Vec::new();
        let base = self.data.join("repos");
        let Ok(rd) = std::fs::read_dir(&base) else { return out };
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if e.path().join(hx_core::HACX_DIR).is_dir() {
                out.push(n);
            } else if let Ok(rd2) = std::fs::read_dir(e.path()) {
                for e2 in rd2.flatten() {
                    if e2.path().join(hx_core::HACX_DIR).is_dir() {
                        out.push(format!("{n}/{}", e2.file_name().to_string_lossy()));
                    }
                }
            }
        }
        out.sort();
        out
    }
}

// ---- errors -------------------------------------------------------------

pub struct ApiError(pub StatusCode, pub String);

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

type Q = Query<HashMap<String, String>>;
type ApiResult = Result<Json<Value>, ApiError>;

fn repo_param(q: &HashMap<String, String>) -> Result<String, ApiError> {
    q.get("repo").cloned().ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "missing parameter: repo".into()))
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, ApiError> + Send + 'static) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(f).await.map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
}

// ---- auth ---------------------------------------------------------------

async fn auth(State(hub): State<Arc<Hub>>, mut req: Request, next: Next) -> Response {
    let token = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .unwrap_or("");
    let user = if token.is_empty() {
        None
    } else {
        let h = token_hash(token);
        // Re-read so `hxhub user add/rm` takes effect without a restart.
        load_users(&hub.data).ok().and_then(|us| us.into_iter().find(|u| u.hash == h)).map(|u| u.name)
    };
    match user {
        Some(name) => {
            req.extensions_mut().insert(Caller(name));
            next.run(req).await
        }
        None => ApiError(StatusCode::UNAUTHORIZED, "missing or unknown token".into()).into_response(),
    }
}

// ---- repository routes -------------------------------------------------

async fn whoami(Extension(c): Extension<Caller>) -> ApiResult {
    Ok(Json(json!({ "user": c.0 })))
}

async fn repos(State(hub): State<Arc<Hub>>) -> ApiResult {
    let h = hub.clone();
    blocking(move || {
        let mut out = Vec::new();
        for name in h.repo_names() {
            if let Some(r) = h.repo(&name, false)? {
                let branches: HashMap<String, ObjectId> = r.branches()?.into_iter().collect();
                out.push(json!({ "name": name, "branches": branches }));
            }
        }
        Ok(Json(json!({ "repos": out })))
    })
    .await
}

async fn refs(State(hub): State<Arc<Hub>>, Query(q): Q) -> ApiResult {
    let name = repo_param(&q)?;
    blocking(move || {
        let branches: HashMap<String, ObjectId> = match hub.repo(&name, false)? {
            Some(r) => r.branches()?.into_iter().collect(),
            None => HashMap::new(),
        };
        Ok(Json(json!({ "repo": name, "branches": branches })))
    })
    .await
}

async fn changes(State(hub): State<Arc<Hub>>, Query(q): Q) -> ApiResult {
    let name = repo_param(&q)?;
    blocking(move || {
        let ids = match hub.repo(&name, false)? {
            Some(r) => {
                let heads: Vec<ObjectId> = r.branches()?.into_iter().map(|(_, id)| id).collect();
                sync::reachable_changes(&r, &heads)?
            }
            None => HashSet::new(),
        };
        Ok(Json(json!({ "changes": ids })))
    })
    .await
}

async fn objects(State(hub): State<Arc<Hub>>, Query(q): Q, body: Bytes) -> ApiResult {
    let name = repo_param(&q)?;
    blocking(move || {
        let r = hub.repo(&name, true)?.expect("created");
        let (stored, _) = sync::read_pack(&r, &body)?;
        Ok(Json(json!({ "stored": stored })))
    })
    .await
}

#[derive(Deserialize)]
struct PackReq {
    want: Vec<ObjectId>,
    #[serde(default)]
    have: HashSet<ObjectId>,
}

async fn pack(State(hub): State<Arc<Hub>>, Query(q): Q, Json(req): Json<PackReq>) -> Result<Response, ApiError> {
    let name = repo_param(&q)?;
    let bytes = blocking(move || {
        let r = hub.repo(&name, false)?.ok_or_else(|| ApiError(StatusCode::NOT_FOUND, format!("no repository {name}")))?;
        let ids = sync::pack_ids(&r, &req.want, &req.have)?;
        Ok(sync::write_pack(&r, &ids)?)
    })
    .await?;
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], bytes).into_response())
}

#[derive(Deserialize)]
struct RefReq {
    branch: String,
    old: Option<ObjectId>,
    new: ObjectId,
    #[serde(default)]
    force: bool,
}

async fn set_ref(State(hub): State<Arc<Hub>>, Extension(c): Extension<Caller>, Query(q): Q, Json(req): Json<RefReq>) -> ApiResult {
    let name = repo_param(&q)?;
    let h = hub.clone();
    let (repo_name, branch, new) = (name.clone(), req.branch.clone(), req.new);
    let out = blocking(move || {
        let r = h.repo(&name, true)?.expect("created");
        let _g = h.refs.lock().unwrap_or_else(|e| e.into_inner());
        let cur = r.read_branch(&req.branch)?;
        if cur != req.old {
            return Err(ApiError(StatusCode::CONFLICT, format!("{} moved on the hub (now {}): fetch and merge first", req.branch, cur.map(|c| c.short()).unwrap_or("absent".into()))));
        }
        if !r.has(req.new) {
            return Err(ApiError(StatusCode::BAD_REQUEST, format!("change {} was not uploaded", req.new.short())));
        }
        let stop = match cur {
            Some(c) => sync::reachable_changes(&r, &[c])?,
            None => HashSet::new(),
        };
        sync::check_connected(&r, req.new, &stop).map_err(|e| ApiError(StatusCode::BAD_REQUEST, format!("incomplete history: {e}")))?;
        if let Some(c) = cur
            && !req.force
            && !sync::reachable_changes(&r, &[req.new])?.contains(&c)
        {
            return Err(ApiError(StatusCode::CONFLICT, format!("{} on the hub is not an ancestor of {}: fetch and merge first (or --force)", c.short(), req.new.short())));
        }
        r.write_branch(&req.branch, req.new)?;
        Ok(Json(json!({ "ok": true, "branch": req.branch, "from": cur, "to": req.new })))
    })
    .await?;
    hub.live.emit(json!({ "type": "ref", "repo": repo_name, "branch": branch, "id": new, "user": c.0, "at": now_ms() }));
    Ok(out)
}

// ---- serve --------------------------------------------------------------

fn router(hub: Arc<Hub>) -> Router {
    Router::new()
        .route("/api/whoami", get(whoami))
        .route("/api/repos", get(repos))
        .route("/api/refs", get(refs))
        .route("/api/changes", get(changes))
        .route("/api/objects", post(objects))
        .route("/api/pack", post(pack))
        .route("/api/ref", post(set_ref))
        .route("/api/live", get(live::poll))
        .route("/api/live/state", post(live::state))
        .route("/api/live/leave", post(live::leave))
        .route("/api/live/file", get(live::file))
        .layer(DefaultBodyLimit::max(1 << 30))
        .layer(middleware::from_fn_with_state(hub.clone(), auth))
        .with_state(hub)
}

async fn serve(data: PathBuf, listen: SocketAddr, tls: Option<(PathBuf, PathBuf)>) -> Result<()> {
    std::fs::create_dir_all(data.join("repos"))?;
    if load_users(&data)?.is_empty() {
        eprintln!("hxhub: no users yet — add one with `hxhub --data {} user add <name>`", data.display());
    }
    let hub = Arc::new(Hub { data: data.clone(), refs: Default::default(), live: live::Live::default() });
    tokio::spawn(live::reaper(hub.clone()));
    let app = router(hub);
    match tls {
        Some((cert, key)) => {
            // ring builds everywhere without extra toolchains (aws-lc needs cmake/nasm).
            #[allow(deprecated)]
            let _ = rustls::crypto::ring::default_provider().install_default();
            let cfg = axum_server::tls_rustls::RustlsConfig::from_pem_file(&cert, &key).await.context("loading TLS certificate/key")?;
            println!("hxhub: serving {} on https://{listen}", data.display());
            axum_server::bind_rustls(listen, cfg).serve(app.into_make_service()).await?;
        }
        None => {
            if !listen.ip().is_loopback() {
                eprintln!("hxhub: warning: plain HTTP on {listen} sends tokens unencrypted; use --tls-cert/--tls-key or a TLS reverse proxy");
            }
            let l = tokio::net::TcpListener::bind(listen).await.with_context(|| format!("binding {listen}"))?;
            println!("hxhub: serving {} on http://{}", data.display(), l.local_addr()?);
            axum::serve(l, app).with_graceful_shutdown(async { let _ = tokio::signal::ctrl_c().await; }).await?;
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let args = Args::parse();
    match args.cmd {
        Cmd::Serve { listen, tls_cert, tls_key } => {
            let rt = tokio::runtime::Runtime::new()?;
            rt.block_on(serve(args.data, listen, tls_cert.zip(tls_key)))?;
        }
        Cmd::User { cmd } => match cmd {
            UserCmd::Add { name } => {
                if !valid_user(&name) {
                    bail!("invalid user name {name:?} (letters, digits, . _ -; at most 40)");
                }
                let mut users = load_users(&args.data)?;
                let token = new_token()?;
                users.retain(|u| u.name != name);
                users.push(User { name: name.clone(), hash: token_hash(&token), created: now_ms() / 1000 });
                save_users(&args.data, &users)?;
                println!("{token}");
                eprintln!("hxhub: token for {name} (shown once; a new `user add` replaces it)");
            }
            UserCmd::List => {
                for u in load_users(&args.data)? {
                    println!("{}", u.name);
                }
            }
            UserCmd::Rm { name } => {
                let mut users = load_users(&args.data)?;
                let n = users.len();
                users.retain(|u| u.name != name);
                if users.len() == n {
                    bail!("no user {name}");
                }
                save_users(&args.data, &users)?;
                println!("removed {name}");
            }
        },
    }
    Ok(())
}
