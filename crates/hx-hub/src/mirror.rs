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

use std::collections::HashMap;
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
        Ok(Json(json!({
            "repo": repo,
            "mirror": book.as_ref().map(|b| &b.target),
            "auto": s.map(|s| s.auto),
            "records": book.map(|b| b.records).unwrap_or_default(),
            "drift": drift,
            "publisher": publisher,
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

fn watch_one(hub: &Hub, repo: &str) -> Result<()> {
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
    if let Some(every) = s.auto.every() {
        let last_at = book.last().map(|l| l.at).unwrap_or(0);
        let moved = r.read_branch(&book.target.source)?.is_some_and(|t| book.last().map(|l| l.change) != Some(t));
        if moved && hx_core::change::now().0 - last_at >= every {
            let out = publish_now(hub, repo, "Automatic checkpoint", None, "hxhub <hxhub@localhost>", false)?;
            if let Outcome::Published { record, web, .. } = out {
                hub.live.emit(json!({ "type": "checkpoint", "repo": repo, "n": record.n, "sha": record.sha, "web": web, "user": "hxhub", "at": now_ms() }));
            }
        }
    }
    Ok(())
}
