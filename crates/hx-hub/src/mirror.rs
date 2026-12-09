//! Publishing checkpoints from the hub to GitHub (docs/CHECKPOINTS.md).
//!
//! A *mirror* connects a hub repository to a git remote:
//! `<data>/mirrors/<repo>/mirror.json` (url, auto) with the credential beside
//! it (`token`, or the path of an SSH deploy key), and a bare git repository
//! in `<data>/mirrors/<repo>/git` that checkpoints are built in. The record of
//! checkpoints is the hub repository's own book (`.hacx/checkpoints/github.json`).
//! The hub is the only writer: clients ask it to publish (`POST
//! /api/checkpoint`), and it watches the remote for work that reached it
//! another way.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::{Extension, Json};
use hx_core::Repo;
use hx_git::checkpoint::{self, Auth, Forge, History, Outcome, Publish, Remote, Target};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{ApiError, ApiResult, Caller, Hub, blocking, load_users, now_ms, repo_param};

/// The target name used on hubs.
pub const NAME: &str = "github";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Auto {
    #[default]
    Off,
    Hourly,
    Daily,
}

impl Auto {
    fn every(self) -> Option<i64> {
        match self {
            Auto::Off => None,
            Auto::Hourly => Some(3600),
            Auto::Daily => Some(86400),
        }
    }
}

/// Hub-only settings of a mirror (the target itself is in the repository's book).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub auto: Auto,
    /// SSH deploy key to push with (else `token` beside this file, else none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_key: Option<PathBuf>,
    /// User name for the token (GitLab deploy tokens have their own).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_user: Option<String>,
}

pub fn dir(data: &Path, repo: &str) -> PathBuf {
    data.join("mirrors").join(repo)
}

fn settings_path(data: &Path, repo: &str) -> PathBuf {
    dir(data, repo).join("mirror.json")
}

pub fn load_settings(data: &Path, repo: &str) -> Result<Option<Settings>> {
    match std::fs::read(settings_path(data, repo)) {
        Ok(b) => Ok(Some(serde_json::from_slice(&b).context("reading mirror.json")?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn save_settings(data: &Path, repo: &str, s: &Settings) -> Result<()> {
    std::fs::create_dir_all(dir(data, repo))?;
    hx_core::repo::write_atomic(&settings_path(data, repo), &serde_json::to_vec_pretty(s)?)?;
    Ok(())
}

/// The mirror's credentials. SSH host keys are pinned per mirror in
/// `known_hosts` beside it: recorded on first contact (or given with
/// `--known-hosts`), and a changed host key stops publishing.
fn auth(data: &Path, repo: &str, s: &Settings) -> Auth {
    let token = std::fs::read_to_string(dir(data, repo).join("token")).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
    let known_hosts = std::path::absolute(dir(data, repo).join("known_hosts")).ok();
    Auth { token, token_user: s.token_user.clone(), ssh_key: s.ssh_key.clone(), known_hosts, forge: None }
}

fn is_ssh_url(url: &str) -> bool {
    url.starts_with("ssh://") || (!url.contains("://") && url.contains('@') && url.contains(':'))
}

fn git_dir(data: &Path, repo: &str) -> PathBuf {
    dir(data, repo).join("git")
}

fn open_repo(data: &Path, name: &str) -> Result<Repo> {
    let d = data.join("repos").join(name);
    if !d.join(hx_core::HACX_DIR).is_dir() {
        std::fs::create_dir_all(&d)?;
        return Ok(Repo::init(&d)?);
    }
    Ok(Repo::discover(&d)?)
}

/// Every hub repository with a mirror.
pub fn mirrored(data: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let base = data.join("mirrors");
    let Ok(rd) = std::fs::read_dir(&base) else { return out };
    for e in rd.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if e.path().join("mirror.json").is_file() {
            out.push(n);
        } else if let Ok(rd2) = std::fs::read_dir(e.path()) {
            for e2 in rd2.flatten() {
                if e2.path().join("mirror.json").is_file() {
                    out.push(format!("{n}/{}", e2.file_name().to_string_lossy()));
                }
            }
        }
    }
    out.sort();
    out
}

// ---- admin (hxhub mirror …) ------------------------------------------------

pub struct AddArgs {
    pub url: String,
    pub branch: String,
    pub source: String,
    pub full: bool,
    pub forge: Option<Forge>,
    pub token_file: Option<PathBuf>,
    pub token_user: Option<String>,
    pub ssh_key: Option<PathBuf>,
    pub known_hosts: Option<PathBuf>,
    pub auto: Auto,
}

pub fn add(data: &Path, repo: &str, a: AddArgs) -> Result<()> {
    if !hx_remote::valid_repo_name(repo) {
        bail!("invalid repository name {repo:?}");
    }
    checkpoint::check_url(&a.url)?;
    let ssh_key = match a.ssh_key {
        Some(k) => {
            checkpoint::check_key(&k)?;
            if !is_ssh_url(&a.url) {
                bail!("--ssh-key needs an ssh URL (git@host:group/repo.git or ssh://…), not {}", a.url);
            }
            Some(k.canonicalize().with_context(|| format!("SSH key {}", k.display()))?)
        }
        None => None,
    };
    let r = open_repo(data, repo)?;
    let history = if a.full { History::Full } else { History::Squash };
    checkpoint::configure(&r, NAME, Target { url: a.url, branch: a.branch, source: a.source, history, forge: a.forge, ssh_key: None })?;
    // Keep an existing generated key unless another one is given.
    let old = load_settings(data, repo)?.unwrap_or_default();
    save_settings(data, repo, &Settings { auto: a.auto, ssh_key: ssh_key.or(old.ssh_key), token_user: a.token_user.or(old.token_user) })?;
    if let Some(f) = a.token_file {
        let t = std::fs::read_to_string(&f).with_context(|| format!("reading {}", f.display()))?;
        write_secret(&dir(data, repo).join("token"), t.trim().as_bytes())?;
    }
    if let Some(f) = a.known_hosts {
        let k = std::fs::read(&f).with_context(|| format!("reading {}", f.display()))?;
        hx_core::repo::write_atomic(&dir(data, repo).join("known_hosts"), &k)?;
    }
    Ok(())
}

pub fn set_api_token(data: &Path, repo: &str, file: &Path) -> Result<()> {
    load_settings(data, repo)?.ok_or_else(|| anyhow!("{repo} has no mirror"))?;
    let t = std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    write_secret(&dir(data, repo).join("api_token"), t.trim().as_bytes())
}

/// Write a credential readable by the hub's user only.
fn write_secret(path: &Path, bytes: &[u8]) -> Result<()> {
    std::fs::create_dir_all(path.parent().unwrap())?;
    hx_core::repo::write_atomic(path, bytes)?;
    restrict(path);
    Ok(())
}

/// Generate an ed25519 deploy key for a mirror (`ssh-keygen`); returns the
/// public key to register on GitHub or GitLab with write access.
pub fn keygen(data: &Path, repo: &str) -> Result<String> {
    let mut s = load_settings(data, repo)?.ok_or_else(|| anyhow!("{repo} has no mirror: hxhub mirror add {repo} --url git@…"))?;
    let key = std::path::absolute(dir(data, repo).join("deploy_key"))?;
    if key.exists() {
        bail!("{} exists already; remove it first to make a new one (and delete the old deploy key on the server)", key.display());
    }
    let out = std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", &format!("hxhub {repo}"), "-f"])
        .arg(&key)
        .output()
        .context("running ssh-keygen (is OpenSSH installed?)")?;
    if !out.status.success() {
        bail!("ssh-keygen: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    restrict(&key);
    s.ssh_key = Some(key.clone());
    save_settings(data, repo, &s)?;
    Ok(std::fs::read_to_string(key.with_extension("pub"))?.trim().to_string())
}

/// Check the mirror's credentials: read the remote branch, pinning the SSH
/// host key on first contact.
pub fn test(data: &Path, repo: &str) -> Result<String> {
    let s = load_settings(data, repo)?.ok_or_else(|| anyhow!("{repo} has no mirror"))?;
    let r = open_repo(data, repo)?;
    match checkpoint::check(&r, &git_dir(data, repo), NAME, &auth(data, repo, &s))? {
        Remote::Empty => Ok("reachable; the branch doesn't exist yet (the first checkpoint creates it)".into()),
        Remote::Known { sha, .. } => Ok(format!("reachable; branch at {} (known to the hub)", &sha[..sha.len().min(12)])),
        Remote::Drift { branch, imported, .. } => Ok(format!("reachable; it has work the hub didn't publish ({imported} commit(s) imported as {branch}): merge it before the next checkpoint")),
    }
}

/// Only the hub's user may read a credential file.
fn restrict(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(windows)]
    {
        // Owner only: drop inherited permissions, grant the current user.
        if let Ok(user) = std::env::var("USERNAME") {
            let _ = std::process::Command::new("icacls")
                .arg(path)
                .args(["/inheritance:r", "/grant:r", &format!("{user}:F")])
                .output();
        }
    }
    #[cfg(not(any(unix, windows)))]
    let _ = path;
}

pub fn set_auto(data: &Path, repo: &str, auto: Auto) -> Result<()> {
    let mut s = load_settings(data, repo)?.ok_or_else(|| anyhow!("{repo} has no mirror"))?;
    s.auto = auto;
    save_settings(data, repo, &s)
}

pub fn remove(data: &Path, repo: &str) -> Result<()> {
    let d = dir(data, repo);
    if !d.join("mirror.json").is_file() {
        bail!("{repo} has no mirror");
    }
    // The book stays in the repository: re-adding continues the numbering.
    std::fs::remove_dir_all(&d)?;
    Ok(())
}

pub fn describe(data: &Path, repo: &str) -> Result<Value> {
    let s = load_settings(data, repo)?.unwrap_or_default();
    let r = open_repo(data, repo)?;
    let book = checkpoint::load(&r, NAME)?;
    let token = dir(data, repo).join("token").is_file();
    let pinned = dir(data, repo).join("known_hosts").is_file();
    Ok(json!({
        "repo": repo,
        "mirror": book.as_ref().map(|b| &b.target),
        "forge": book.as_ref().map(|b| format!("{:?}", b.target.forge()).to_lowercase()),
        "auto": s.auto,
        "credential": if s.ssh_key.is_some() { if pinned { "ssh key, host key pinned" } else { "ssh key (host key pinned on first use)" } } else if token { "token" } else { "none (the hub's own git credentials)" },
        "checkpoints": book.map(|b| b.records.len()).unwrap_or(0),
    }))
}

// ---- publishing ------------------------------------------------------------

/// Drift seen by the watcher, per repository.
#[derive(Default)]
pub struct Watch {
    pub drift: std::sync::Mutex<HashMap<String, Value>>,
    /// One publish at a time on this hub (the book's lock guards across processes).
    pub publishing: std::sync::Mutex<()>,
    /// Repositories a webhook asked to look at, not looked at yet.
    pub queued: std::sync::Mutex<HashSet<String>>,
}

// ---- pull / merge requests ---------------------------------------------------

/// A pull (merge) request the hub follows: its head is on hub branch `branch`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tracked {
    #[serde(flatten)]
    pub request: crate::forge::Request,
    pub change: hx_core::ObjectId,
    pub branch: String,
    /// The checkpoint that published it, while it couldn't be closed (no API token).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merged_in: Option<u64>,
}

/// `<mirror>/requests.json`.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Requests {
    #[serde(default)]
    pub open: BTreeMap<u64, Tracked>,
    /// Requests closed after a checkpoint published them, newest last (at most 50).
    #[serde(default)]
    pub closed: Vec<Value>,
}

fn requests_path(data: &Path, repo: &str) -> PathBuf {
    dir(data, repo).join("requests.json")
}

pub fn load_requests(data: &Path, repo: &str) -> Requests {
    std::fs::read(requests_path(data, repo)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save_requests(data: &Path, repo: &str, r: &Requests) -> Result<()> {
    hx_core::repo::write_atomic(&requests_path(data, repo), &serde_json::to_vec_pretty(r)?)?;
    Ok(())
}

/// Token for the GitHub/GitLab API: `api_token` beside the mirror, else the
/// push token. Public repositories can be read without one.
fn api_token(data: &Path, repo: &str) -> Option<String> {
    ["api_token", "token"]
        .iter()
        .find_map(|f| std::fs::read_to_string(dir(data, repo).join(f)).ok())
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
}

fn api_for(data: &Path, repo: &str, target: &Target, git_dir: &Path) -> Option<crate::forge::Api> {
    let url = resolve(git_dir, &target.url);
    crate::forge::Api::new(&url, target.forge.unwrap_or_else(|| Forge::detect(&url)), api_token(data, repo))
}

fn resolve(git_dir: &Path, url: &str) -> String {
    if url.contains(['/', ':', '\\']) {
        return url.to_string();
    }
    std::process::Command::new("git")
        .arg("-C")
        .arg(git_dir)
        .args(["remote", "get-url", url])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| url.to_string())
}

/// Bring open pull/merge requests onto the hub as branches
/// (`github/pr/<n>`, `gitlab/mr/<n>`), and drop the ones closed elsewhere.
/// Returns whether anything changed.
fn sync_requests(hub: &Hub, repo: &str) -> Result<bool> {
    let s = load_settings(&hub.data, repo)?.unwrap_or_default();
    let r = open_repo(&hub.data, repo)?;
    let Some(book) = checkpoint::load(&r, NAME)? else { return Ok(false) };
    let gd = git_dir(&hub.data, repo);
    let Some(api) = api_for(&hub.data, repo, &book.target, &gd) else { return Ok(false) };
    let open = api.open_requests()?;
    let url = resolve(&gd, &book.target.url);
    let forge = book.target.forge.unwrap_or_else(|| Forge::detect(&url));
    let (_, short) = api.kind();
    let prefix = format!("{}/{short}", forge.label(NAME));
    let mut reqs = load_requests(&hub.data, repo);
    let mut changed = false;
    let ids: HashSet<u64> = open.iter().map(|o| o.n).collect();
    for gone in reqs.open.keys().copied().filter(|n| !ids.contains(n)).collect::<Vec<_>>() {
        if let Some(t) = reqs.open.remove(&gone) {
            let _ = r.delete_branch(&t.branch);
            changed = true;
        }
    }
    let auth = auth(&hub.data, repo, &s);
    for o in open {
        if reqs.open.get(&o.n).is_some_and(|t| t.request.sha == o.sha) {
            continue;
        }
        let branch = format!("{prefix}/{}", o.n);
        let _g = hub.mirrors.publishing.lock().unwrap_or_else(|e| e.into_inner());
        match checkpoint::import_remote_ref(&r, &gd, &url, &api.head_ref(o.n), &branch, &auth) {
            Ok(change) => {
                hub.live.emit(json!({ "type": "checkpoint_request", "repo": repo, "n": o.n, "title": o.title, "branch": branch, "at": now_ms() }));
                reqs.open.insert(o.n, Tracked { request: o, change, branch, merged_in: None });
                changed = true;
            }
            Err(e) => eprintln!("hxhub: mirror {repo}: {} {}: {e:#}", api.kind().0, o.n),
        }
    }
    if changed {
        save_requests(&hub.data, repo, &reqs)?;
    }
    Ok(changed)
}

/// After a checkpoint: requests whose head it contains were merged on the
/// hub. GitHub/GitLab can't see that through a squashed commit, so comment
/// with the checkpoint and close them (with an API token), else mark them.
fn close_merged(hub: &Hub, repo: &str, record: &checkpoint::Record) -> Result<()> {
    let r = open_repo(&hub.data, repo)?;
    let Some(book) = checkpoint::load(&r, NAME)? else { return Ok(()) };
    let gd = git_dir(&hub.data, repo);
    let mut reqs = load_requests(&hub.data, repo);
    let merged: Vec<u64> = reqs
        .open
        .iter()
        .filter(|(_, t)| t.merged_in.is_none() && checkpoint::contains(&r, record.change, t.change).unwrap_or(false))
        .map(|(n, _)| *n)
        .collect();
    if merged.is_empty() {
        return Ok(());
    }
    let api = api_for(&hub.data, repo, &book.target, &gd);
    for n in merged {
        let closed = match &api {
            Some(a) if a.can_write() => {
                let link = record.web.as_deref().map(|w| format!(" ({w})")).unwrap_or_default();
                let note = format!(
                    "Merged and published in checkpoint {}{link}.\n\nThis repository is published from a hacx hub as one commit per checkpoint, so this {} doesn't show as merged; closing it.",
                    record.n,
                    a.kind().0
                );
                match a.comment_and_close(n, &note) {
                    Ok(()) => true,
                    Err(e) => {
                        eprintln!("hxhub: mirror {repo}: closing {n}: {e:#}");
                        false
                    }
                }
            }
            _ => false,
        };
        if closed {
            if let Some(t) = reqs.open.remove(&n) {
                let _ = r.delete_branch(&t.branch);
                reqs.closed.push(json!({ "n": n, "title": t.request.title, "url": t.request.url, "checkpoint": record.n, "at": now_ms() }));
            }
        } else if let Some(t) = reqs.open.get_mut(&n) {
            t.merged_in = Some(record.n);
        }
    }
    let excess = reqs.closed.len().saturating_sub(50);
    reqs.closed.drain(..excess);
    save_requests(&hub.data, repo, &reqs)
}

// ---- webhooks ----------------------------------------------------------------

fn secret_path(data: &Path, repo: &str) -> PathBuf {
    dir(data, repo).join("webhook_secret")
}

/// Create (or replace) a mirror's webhook secret; returns it.
pub fn webhook_secret(data: &Path, repo: &str, rotate: bool) -> Result<String> {
    load_settings(data, repo)?.ok_or_else(|| anyhow!("{repo} has no mirror"))?;
    let path = secret_path(data, repo);
    if !rotate && let Ok(s) = std::fs::read_to_string(&path) {
        return Ok(s.trim().to_string());
    }
    let mut b = [0u8; 24];
    getrandom::fill(&mut b).map_err(|e| anyhow!("no OS randomness: {e}"))?;
    let secret = b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    write_secret(&path, secret.as_bytes())?;
    Ok(secret)
}

/// POST /hooks/{org}/{name}: a push or pull/merge request event from GitHub
/// or GitLab. Authenticated by the mirror's webhook secret, not a hub token;
/// it only makes the hub look at the remote now instead of at the next poll.
pub async fn webhook(
    State(hub): State<Arc<Hub>>,
    axum::extract::Path((org, name)): axum::extract::Path<(String, String)>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> ApiResult {
    let repo = format!("{org}/{name}");
    let not_found = || ApiError(StatusCode::NOT_FOUND, "no webhook here".into());
    if !hx_remote::valid_repo_name(&repo) {
        return Err(not_found());
    }
    let secret = std::fs::read_to_string(secret_path(&hub.data, &repo)).map_err(|_| not_found())?;
    let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok());
    if !crate::forge::verify(secret.trim(), h("x-hub-signature-256"), h("x-gitlab-token"), &body) {
        return Err(ApiError(StatusCode::UNAUTHORIZED, "bad webhook signature".into()));
    }
    if !hub.mirrors.queued.lock().unwrap_or_else(|e| e.into_inner()).insert(repo.clone()) {
        return Ok(Json(json!({ "queued": true, "already": true })));
    }
    let h = hub.clone();
    let r = repo.clone();
    tokio::task::spawn_blocking(move || {
        h.mirrors.queued.lock().unwrap_or_else(|e| e.into_inner()).remove(&r);
        if let Err(e) = watch_one(&h, &r) {
            eprintln!("hxhub: mirror {r} (webhook): {e:#}");
        }
    });
    Ok(Json(json!({ "queued": true })))
}

// ---- restore -----------------------------------------------------------------

/// Rebuild a hub repository from its remote: import the published branch as
/// the hub's source branch, and the checkpoint record from the commits'
/// `Hacx-Checkpoint` trailers. Refuses if the hub branch already exists.
pub fn restore(data: &Path, repo: &str) -> Result<String> {
    let s = load_settings(data, repo)?.ok_or_else(|| anyhow!("{repo} has no mirror: hxhub mirror add {repo} --url … first"))?;
    let r = open_repo(data, repo)?;
    let mut book = checkpoint::load(&r, NAME)?.ok_or_else(|| anyhow!("{repo} has no checkpoint target"))?;
    let t = book.target.clone();
    if r.read_branch(&t.source)?.is_some() {
        bail!("the hub already has branch {} for {repo}; restore only fills an empty repository", t.source);
    }
    let gd = git_dir(data, repo);
    checkpoint::ensure_git_dir(&gd)?;
    let url = resolve(&gd, &t.url);
    let remote = format!("refs/heads/{}", t.branch);
    let tip = checkpoint::import_remote_ref(&r, &gd, &url, &remote, &t.source, &auth(data, repo, &s))?;
    let forge = t.forge.unwrap_or_else(|| Forge::detect(&url));
    let records = checkpoint::recover_records(&r, &gd, &remote, forge, &url)?;
    let n = records.len();
    if book.records.is_empty() {
        book.records = records;
        checkpoint::save(&r, NAME, &book)?;
    }
    Ok(format!(
        "{repo}: {} is now {} from {url} {}; {n} checkpoint(s) recovered{}",
        t.source,
        &tip.to_string()[..12],
        t.branch,
        if t.history == History::Squash { " (squashed history: one change per checkpoint)" } else { "" }
    ))
}

fn publish_now(hub: &Hub, repo: &str, message: &str, tag: Option<&str>, by: &str, dry_run: bool) -> Result<Outcome> {
    let s = load_settings(&hub.data, repo)?.ok_or_else(|| anyhow!("{repo} has no mirror: hxhub mirror add {repo} --url …"))?;
    let r = open_repo(&hub.data, repo)?;
    let _g = hub.mirrors.publishing.lock().unwrap_or_else(|e| e.into_inner());
    let opts = Publish { name: NAME, message, tag, by, dry_run };
    let out = checkpoint::publish(&r, &git_dir(&hub.data, repo), &opts, &auth(&hub.data, repo, &s))?;
    let mut drift = hub.mirrors.drift.lock().unwrap_or_else(|e| e.into_inner());
    match &out {
        Outcome::Drift { branch, tip, imported } => {
            drift.insert(repo.to_string(), json!({ "branch": branch, "tip": tip, "imported": imported, "at": now_ms() }));
        }
        Outcome::Published { .. } => {
            drift.remove(repo);
        }
        _ => {}
    }
    drop(drift);
    drop(_g);
    if let Outcome::Published { record, .. } = &out
        && let Err(e) = close_merged(hub, repo, record)
    {
        eprintln!("hxhub: mirror {repo}: {e:#}");
    }
    Ok(out)
}

#[derive(Deserialize)]
pub struct CheckpointReq {
    #[serde(default)]
    message: String,
    #[serde(default)]
    tag: Option<String>,
    #[serde(default)]
    dry_run: bool,
}

/// POST /api/checkpoint?repo=: publish (publishers only) or preview.
pub async fn post(State(hub): State<Arc<Hub>>, Extension(c): Extension<Caller>, Query(q): Query<HashMap<String, String>>, Json(req): Json<CheckpointReq>) -> ApiResult {
    let repo = repo_param(&q)?;
    let user = load_users(&hub.data)?.into_iter().find(|u| u.name == c.0);
    if !req.dry_run && !user.as_ref().is_some_and(|u| u.publisher) {
        return Err(ApiError(StatusCode::FORBIDDEN, format!("{} may not publish checkpoints (hxhub user publisher {} on)", c.0, c.0)));
    }
    if !req.dry_run && req.message.trim().is_empty() {
        return Err(ApiError(StatusCode::BAD_REQUEST, "a checkpoint needs a message".into()));
    }
    let h = hub.clone();
    let (name, by) = (repo.clone(), format!("{} <{}@hxhub>", c.0, c.0));
    let out = blocking(move || Ok(publish_now(&h, &name, &req.message, req.tag.as_deref(), &by, req.dry_run)?)).await?;
    let v = serde_json::to_value(&out).map_err(anyhow::Error::from)?;
    match &out {
        Outcome::Published { record, web, .. } => hub.live.emit(json!({ "type": "checkpoint", "repo": repo, "n": record.n, "sha": record.sha, "web": web, "user": c.0, "at": now_ms() })),
        Outcome::Drift { branch, .. } => hub.live.emit(json!({ "type": "checkpoint_drift", "repo": repo, "branch": branch, "at": now_ms() })),
        _ => {}
    }
    Ok(Json(v))
}

/// The checkpoint timeline as text (for the MCP connector).
pub fn describe_text(hub: &Hub, repo: &str) -> Result<String> {
    let Some(_) = load_settings(&hub.data, repo)? else {
        return Ok(format!("{repo} is not published anywhere yet (a hub admin runs: hxhub mirror add {repo} --url …)"));
    };
    let r = open_repo(&hub.data, repo)?;
    let book = checkpoint::load(&r, NAME)?;
    let mut out = String::new();
    if let Some(b) = &book {
        out.push_str(&format!("{repo} → {} ({})\n", b.target.url, b.target.branch));
        for rec in b.records.iter().rev().take(20) {
            out.push_str(&format!("#{} {} {}  {}{}\n", rec.n, &rec.sha[..rec.sha.len().min(10)], rec.by, rec.message.lines().next().unwrap_or(""), rec.tag.as_deref().map(|t| format!(" [{t}]")).unwrap_or_default()));
        }
        if b.records.is_empty() {
            out.push_str("no checkpoints yet\n");
        }
    }
    if let Some(d) = hub.mirrors.drift.lock().unwrap_or_else(|e| e.into_inner()).get(repo) {
        out.push_str(&format!("work arrived on the remote another way: merge branch {} first\n", d["branch"].as_str().unwrap_or("?")));
    }
    for t in load_requests(&hub.data, repo).open.values() {
        let note = t.merged_in.map(|n| format!(" (published in #{n}; close it by hand)")).unwrap_or_default();
        out.push_str(&format!("open request #{} {} by {}: merge with hx_merge {{branch: \"{}\"}}{note}\n", t.request.n, t.request.title, t.request.author, t.branch));
    }
    Ok(out)
}

/// Publish (or preview) for the MCP connector, as text.
pub fn publish_for(hub: &Hub, repo: &str, message: &str, tag: Option<&str>, by: &str, dry_run: bool) -> Result<String> {
    let out = publish_now(hub, repo, message, tag, by, dry_run)?;
    Ok(match &out {
        Outcome::Published { record, web, .. } => {
            hub.live.emit(json!({ "type": "checkpoint", "repo": repo, "n": record.n, "sha": record.sha, "web": web, "user": by, "at": now_ms() }));
            format!("published checkpoint #{} ({} change(s)) {}", record.n, record.changes, web.clone().unwrap_or_else(|| record.sha.clone()))
        }
        Outcome::NothingNew { .. } => "nothing new to publish: the remote already has this branch".into(),
        Outcome::Drift { branch, imported, .. } => {
            let what = if *imported == 0 { "the remote has commits this hub has not merged".to_string() } else { format!("{imported} change(s) reached the remote another way") };
            format!("not published: {what}; they are on branch {branch}. hx_merge {{rev: \"{branch}\"}}, hx_land, then publish again.")
        }
        Outcome::DryRun { n, changes, url, .. } => format!("would publish checkpoint #{n} to {url} with {} change(s):\n{}", changes.len(), changes.join("\n")),
    })
}

/// GET /api/checkpoints?repo=: the mirror, its checkpoints and any drift.
pub async fn list(State(hub): State<Arc<Hub>>, Extension(c): Extension<Caller>, Query(q): Query<HashMap<String, String>>) -> ApiResult {
    let repo = repo_param(&q)?;
    let publisher = load_users(&hub.data)?.iter().any(|u| u.name == c.0 && u.publisher);
    let h = hub.clone();
    blocking(move || {
        let s = load_settings(&h.data, &repo)?;
        let book = match (&s, h.repo(&repo, false)?) {
            (Some(_), Some(r)) => checkpoint::load(&r, NAME)?,
            _ => None,
        };
        let drift = h.mirrors.drift.lock().unwrap_or_else(|e| e.into_inner()).get(&repo).cloned();
        let reqs = load_requests(&h.data, &repo);
        Ok(Json(json!({
            "repo": repo,
            "mirror": book.as_ref().map(|b| &b.target),
            "auto": s.map(|s| s.auto),
            "records": book.map(|b| b.records).unwrap_or_default(),
            "drift": drift,
            "publisher": publisher,
            "requests": reqs.open.values().collect::<Vec<_>>(),
            "webhook": secret_path(&h.data, &repo).is_file(),
            "closes_requests": api_token(&h.data, &repo).is_some(),
        })))
    })
    .await
}

/// Look at every mirror now and then: notice work that reached GitHub
/// another way, and publish automatic checkpoints when they are due.
pub async fn watcher(hub: Arc<Hub>) {
    let every = std::env::var("HXHUB_MIRROR_POLL").ok().and_then(|s| s.parse().ok()).unwrap_or(300u64);
    loop {
        tokio::time::sleep(Duration::from_secs(every)).await;
        let h = hub.clone();
        let _ = tokio::task::spawn_blocking(move || {
            for repo in mirrored(&h.data) {
                if let Err(e) = watch_one(&h, &repo) {
                    eprintln!("hxhub: mirror {repo}: {e:#}");
                }
            }
        })
        .await;
    }
}

/// Whether an automatic checkpoint is due: the source branch moved since the
/// last checkpoint, and that one is at least `every` seconds old.
pub fn auto_due(every: i64, last: Option<&checkpoint::Record>, tip: Option<hx_core::ObjectId>, now: i64) -> bool {
    let moved = tip.is_some_and(|t| last.map(|l| l.change) != Some(t));
    moved && now - last.map(|l| l.at).unwrap_or(0) >= every
}

fn watch_one(hub: &Hub, repo: &str) -> Result<()> {
    if let Err(e) = sync_requests(hub, repo) {
        eprintln!("hxhub: mirror {repo}: requests: {e:#}");
    }
    let s = load_settings(&hub.data, repo)?.unwrap_or_default();
    let r = open_repo(&hub.data, repo)?;
    let Some(book) = checkpoint::load(&r, NAME)? else { return Ok(()) };
    let state = {
        let _g = hub.mirrors.publishing.lock().unwrap_or_else(|e| e.into_inner());
        checkpoint::check(&r, &git_dir(&hub.data, repo), NAME, &auth(&hub.data, repo, &s))?
    };
    let was = hub.mirrors.drift.lock().unwrap_or_else(|e| e.into_inner()).contains_key(repo);
    match state {
        Remote::Drift { branch, tip, imported } => {
            hub.mirrors.drift.lock().unwrap_or_else(|e| e.into_inner()).insert(repo.to_string(), json!({ "branch": branch, "tip": tip, "imported": imported, "at": now_ms() }));
            if !was {
                hub.live.emit(json!({ "type": "checkpoint_drift", "repo": repo, "branch": branch, "at": now_ms() }));
            }
            return Ok(());
        }
        _ => {
            hub.mirrors.drift.lock().unwrap_or_else(|e| e.into_inner()).remove(repo);
        }
    }
    // Automatic checkpoints: when due and the branch moved since the last one.
    // HXHUB_AUTO_EVERY (seconds) overrides hourly/daily, for trying it out.
    let every = s.auto.every().map(|e| std::env::var("HXHUB_AUTO_EVERY").ok().and_then(|v| v.parse().ok()).unwrap_or(e));
    if let Some(every) = every
        && auto_due(every, book.last(), r.read_branch(&book.target.source)?, hx_core::change::now().0)
    {
        let out = publish_now(hub, repo, "Automatic checkpoint", None, "hxhub <hxhub@localhost>", false)?;
        if let Outcome::Published { record, web, .. } = out {
            hub.live.emit(json!({ "type": "checkpoint", "repo": repo, "n": record.n, "sha": record.sha, "web": web, "user": "hxhub", "at": now_ms() }));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(change: hx_core::ObjectId, at: i64) -> checkpoint::Record {
        checkpoint::Record { n: 1, change, change_id: "x".into(), sha: "s".into(), parent: None, by: "b".into(), at, message: "m".into(), changes: 1, tag: None, web: None }
    }

    #[test]
    fn automatic_checkpoints_wait_for_change_and_time() {
        let a = hx_core::ObjectId::from_bytes([1; 32]);
        let b = hx_core::ObjectId::from_bytes([2; 32]);
        // Nothing published yet: due as soon as there is a branch.
        assert!(auto_due(3600, None, Some(a), 1_000_000));
        assert!(!auto_due(3600, None, None, 1_000_000));
        // Unchanged since the last checkpoint: never due.
        assert!(!auto_due(3600, Some(&rec(a, 0)), Some(a), 1_000_000));
        // Changed, but too soon; then due.
        assert!(!auto_due(3600, Some(&rec(a, 1000)), Some(b), 1000 + 3599));
        assert!(auto_due(3600, Some(&rec(a, 1000)), Some(b), 1000 + 3600));
    }
}
