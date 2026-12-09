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
//! | GET  /api/checkpoints?repo=            | the GitHub mirror, its checkpoints, drift   |
//! | POST /api/checkpoint?repo= {message,tag?,dry_run?} | publish a checkpoint (publishers) |
//! | POST /mcp, /oauth/*, /.well-known/oauth-* | MCP connector for Claude/ChatGPT with its own OAuth sign-in (`--public-url`; see docs/CONNECTOR.md) |

mod connector;
mod forge;
mod live;
mod mirror;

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
        /// The HTTPS address people and Claude/ChatGPT reach this hub at,
        /// e.g. https://hub.example.com (or HXHUB_PUBLIC_URL). Turns on the MCP connector (/mcp).
        #[arg(long)]
        public_url: Option<String>,
    },
    /// Manage users and their tokens.
    User {
        #[command(subcommand)]
        cmd: UserCmd,
    },
    /// Publish a repository's checkpoints to GitHub (or any git remote).
    Mirror {
        #[command(subcommand)]
        cmd: MirrorCmd,
    },
}

// Parsed once at startup: the size difference doesn't matter.
#[allow(clippy::large_enum_variant)]
#[derive(Subcommand)]
enum MirrorCmd {
    /// Connect a hub repository to a git remote; the hub becomes its only writer.
    Add {
        /// Hub repository, `org/name`.
        repo: String,
        /// Git URL, e.g. https://github.com/acme/app.git or git@github.com:acme/app.git.
        #[arg(long)]
        url: String,
        /// Branch on the remote.
        #[arg(long, default_value = "main")]
        branch: String,
        /// Hub branch to publish.
        #[arg(long, default_value = "main")]
        source: String,
        /// Export every change one to one instead of one commit per checkpoint.
        #[arg(long)]
        full: bool,
        /// github, gitlab or other (default: from the URL; set it for self-hosted GitLab).
        #[arg(long, value_parser = ["github", "gitlab", "other"])]
        forge: Option<String>,
        /// File holding a token for HTTPS: GitHub fine-grained (contents: write on that repository only),
        /// GitLab project access token (write_repository) or deploy token.
        #[arg(long, conflicts_with = "ssh_key")]
        token_file: Option<PathBuf>,
        /// User name for the token (GitLab deploy tokens; others need none).
        #[arg(long, requires = "token_file")]
        token_user: Option<String>,
        /// SSH deploy key (with write access) to push with; or generate one with `hxhub mirror keygen`.
        #[arg(long)]
        ssh_key: Option<PathBuf>,
        /// known_hosts file with the server's host key, to pin it up front (else pinned on first contact).
        #[arg(long)]
        known_hosts: Option<PathBuf>,
        /// Publish automatically when the branch moved.
        #[arg(long, value_enum, default_value = "off")]
        auto: mirror::Auto,
    },
    /// Make an SSH deploy key for a mirror and print the public half to register
    /// (GitHub: Settings › Deploy keys, allow write; GitLab: Settings › Repository › Deploy keys, grant write).
    Keygen { repo: String },
    /// Check that the hub can reach the remote with its credentials.
    Test { repo: String },
    /// Set up a push webhook (GitHub or GitLab) so the hub reacts at once instead of polling:
    /// prints the URL path and the secret to enter there.
    Webhook {
        repo: String,
        /// Make a new secret (the old one stops working).
        #[arg(long)]
        rotate: bool,
    },
    /// Give the hub a token for the GitHub/GitLab API, so it can close pull/merge requests
    /// it published (when the mirror pushes with an SSH key or the push token can't).
    ApiToken {
        repo: String,
        /// File holding the token (GitHub: pull requests write; GitLab: api scope).
        token_file: PathBuf,
    },
    /// Rebuild an empty hub repository from the remote: its branch and its checkpoint record.
    Restore { repo: String },
    /// Mirrors and their checkpoint counts.
    List,
    /// Change when automatic checkpoints happen.
    Set {
        repo: String,
        #[arg(long, value_enum)]
        auto: mirror::Auto,
    },
    /// Disconnect (the checkpoint record stays in the repository).
    Rm { repo: String },
}

#[derive(Subcommand)]
enum UserCmd {
    /// Create a user (or issue a new token for one) and print the token.
    Add {
        name: String,
        /// May publish checkpoints to GitHub.
        #[arg(long)]
        publisher: bool,
    },
    /// Allow or stop a user publishing checkpoints.
    Publisher {
        name: String,
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },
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
    /// May publish checkpoints (`POST /api/checkpoint`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    publisher: bool,
}

pub(crate) fn users_path(data: &Path) -> PathBuf {
    data.join("users.json")
}

pub(crate) fn load_users(data: &Path) -> Result<Vec<User>> {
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
    pub mirrors: mirror::Watch,
    pub connector: connector::Connector,
    /// Set by --public-url: the connector is on.
    pub public_url: Option<String>,
}

#[derive(Clone)]
pub struct Caller(pub String);

impl Hub {
    fn repo_dir(&self, name: &str) -> PathBuf {
        self.data.join("repos").join(name)
    }

    /// Open a hub repository; `create` makes it on first use.
    pub(crate) fn repo(&self, name: &str, create: bool) -> Result<Option<Repo>, ApiError> {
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
pub(crate) type ApiResult = Result<Json<Value>, ApiError>;

pub(crate) fn repo_param(q: &HashMap<String, String>) -> Result<String, ApiError> {
    q.get("repo").cloned().ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "missing parameter: repo".into()))
}

pub(crate) async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, ApiError> + Send + 'static) -> Result<T, ApiError> {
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
    // Webhooks carry their own signature instead of a hub token.
    let hooks = Router::new().route("/hooks/{org}/{name}", post(mirror::webhook)).layer(DefaultBodyLimit::max(25 << 20)).with_state(hub.clone());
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
        .route("/api/checkpoints", get(mirror::list))
        .route("/api/checkpoint", post(mirror::post))
        .layer(DefaultBodyLimit::max(1 << 30))
        .layer(middleware::from_fn_with_state(hub.clone(), auth))
        .with_state(hub.clone())
        .merge(hooks)
        .merge(connector_routes(hub))
}

/// The MCP connector and its OAuth endpoints carry their own auth.
fn connector_routes(hub: Arc<Hub>) -> Router {
    Router::new()
        .route("/.well-known/oauth-protected-resource", get(connector::protected_resource))
        .route("/.well-known/oauth-protected-resource/mcp", get(connector::protected_resource))
        .route("/.well-known/oauth-authorization-server", get(connector::auth_server))
        .route("/.well-known/oauth-authorization-server/mcp", get(connector::auth_server))
        .route("/oauth/register", post(connector::register))
        .route("/oauth/authorize", get(connector::authorize_get).post(connector::authorize_post))
        .route("/oauth/token", post(connector::token))
        .route("/mcp", post(connector::mcp_post).get(connector::mcp_get).delete(connector::mcp_delete))
        .layer(DefaultBodyLimit::max(8 << 20))
        .with_state(hub)
}

async fn serve(data: PathBuf, listen: SocketAddr, tls: Option<(PathBuf, PathBuf)>, public_url: Option<String>) -> Result<()> {
    let public_url = match public_url.or_else(|| std::env::var("HXHUB_PUBLIC_URL").ok()).map(|u| u.trim().trim_end_matches('/').to_string()).filter(|u| !u.is_empty()) {
        Some(u) if u.starts_with("https://") || u.starts_with("http://localhost") || u.starts_with("http://127.0.0.1") => Some(u),
        Some(u) => bail!("--public-url must be https:// (got {u}); Claude and ChatGPT only connect over HTTPS"),
        None => None,
    };
    std::fs::create_dir_all(data.join("repos"))?;
    if load_users(&data)?.is_empty() {
        eprintln!("hxhub: no users yet — add one with `hxhub --data {} user add <name>`", data.display());
    }
    if let Some(u) = &public_url {
        println!("hxhub: MCP connector at {u}/mcp (add it in Claude or ChatGPT as a custom connector)");
    }
    let hub = Arc::new(Hub { data: data.clone(), refs: Default::default(), live: live::Live::default(), mirrors: Default::default(), connector: Default::default(), public_url });
    tokio::spawn(live::reaper(hub.clone()));
    tokio::spawn(connector::reaper(hub.clone()));
    tokio::spawn(mirror::watcher(hub.clone()));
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
        Cmd::Serve { listen, tls_cert, tls_key, public_url } => {
            let rt = tokio::runtime::Runtime::new()?;
            rt.block_on(serve(args.data, listen, tls_cert.zip(tls_key), public_url))?;
        }
        Cmd::User { cmd } => match cmd {
            UserCmd::Add { name, publisher } => {
                if !valid_user(&name) {
                    bail!("invalid user name {name:?} (letters, digits, . _ -; at most 40)");
                }
                let mut users = load_users(&args.data)?;
                let token = new_token()?;
                // A new token keeps the publisher right; --publisher grants it.
                let publisher = publisher || users.iter().any(|u| u.name == name && u.publisher);
                users.retain(|u| u.name != name);
                users.push(User { name: name.clone(), hash: token_hash(&token), created: now_ms() / 1000, publisher });
                save_users(&args.data, &users)?;
                println!("{token}");
                eprintln!("hxhub: token for {name} (shown once; a new `user add` replaces it)");
            }
            UserCmd::Publisher { name, state } => {
                let mut users = load_users(&args.data)?;
                let u = users.iter_mut().find(|u| u.name == name).ok_or_else(|| anyhow::anyhow!("no user {name}"))?;
                u.publisher = state == "on";
                save_users(&args.data, &users)?;
                println!("{name} {} publish checkpoints", if state == "on" { "may" } else { "may not" });
            }
            UserCmd::List => {
                for u in load_users(&args.data)? {
                    println!("{}{}", u.name, if u.publisher { "  (publisher)" } else { "" });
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
        Cmd::Mirror { cmd } => match cmd {
            MirrorCmd::Add { repo, url, branch, source, full, forge, token_file, token_user, ssh_key, known_hosts, auto } => {
                let shown = url.clone();
                let forge = forge.map(|f| match f.as_str() {
                    "github" => hx_git::checkpoint::Forge::Github,
                    "gitlab" => hx_git::checkpoint::Forge::Gitlab,
                    _ => hx_git::checkpoint::Forge::Other,
                });
                let a = mirror::AddArgs { url, branch: branch.clone(), source: source.clone(), full, forge, token_file, token_user, ssh_key, known_hosts, auto };
                mirror::add(&args.data, &repo, a)?;
                println!("{repo}: hub {source} → {shown} {branch} ({}); publish with `hx checkpoint -m …`", if full { "full history" } else { "one commit per checkpoint" });
                if !load_users(&args.data)?.iter().any(|u| u.publisher) {
                    eprintln!("hxhub: nobody may publish yet: hxhub user publisher <name> on");
                }
            }
            MirrorCmd::Keygen { repo } => {
                let public = mirror::keygen(&args.data, &repo)?;
                println!("{public}");
                eprintln!("hxhub: register this as a deploy key WITH WRITE ACCESS on that repository only:");
                eprintln!("  GitHub: Settings › Deploy keys › Add deploy key (tick \"Allow write access\")");
                eprintln!("  GitLab: Settings › Repository › Deploy keys (tick \"Grant write permissions\")");
                eprintln!("then: hxhub mirror test {repo}");
            }
            MirrorCmd::Test { repo } => println!("{repo}: {}", mirror::test(&args.data, &repo)?),
            MirrorCmd::Webhook { repo, rotate } => {
                let secret = mirror::webhook_secret(&args.data, &repo, rotate)?;
                println!("URL:    https://<this hub's address>/hooks/{repo}");
                println!("Secret: {secret}");
                eprintln!("hxhub: GitHub: Settings › Webhooks › Add webhook: that URL, content type application/json, the secret, events \"Pushes\" and \"Pull requests\".");
                eprintln!("hxhub: GitLab: Settings › Webhooks: that URL, the secret as \"Secret token\", triggers \"Push events\" and \"Merge request events\".");
                eprintln!("hxhub: the hub must be reachable from the service over HTTPS (serve with --tls-cert/--tls-key, or behind a proxy).");
            }
            MirrorCmd::ApiToken { repo, token_file } => {
                mirror::set_api_token(&args.data, &repo, &token_file)?;
                println!("{repo}: API token saved; published pull/merge requests will be commented on and closed");
            }
            MirrorCmd::Restore { repo } => println!("{}", mirror::restore(&args.data, &repo)?),
            MirrorCmd::List => {
                for repo in mirror::mirrored(&args.data) {
                    let d = mirror::describe(&args.data, &repo)?;
                    println!(
                        "{repo}  →  {} {} ({})  auto={}  credential={}  checkpoints={}",
                        d["mirror"]["url"].as_str().unwrap_or("?"),
                        d["mirror"]["branch"].as_str().unwrap_or("?"),
                        d["forge"].as_str().unwrap_or("?"),
                        d["auto"].as_str().unwrap_or("off"),
                        d["credential"].as_str().unwrap_or("?"),
                        d["checkpoints"]
                    );
                }
            }
            MirrorCmd::Set { repo, auto } => {
                mirror::set_auto(&args.data, &repo, auto)?;
                println!("{repo}: automatic checkpoints {auto:?}");
            }
            MirrorCmd::Rm { repo } => {
                mirror::remove(&args.data, &repo)?;
                println!("{repo}: mirror removed (its checkpoint record stays in the repository)");
            }
        },
    }
    Ok(())
}
