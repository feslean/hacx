//! `hx checkpoint` on the client: publish through the hub when the hub has a
//! mirror for this repository (the hub is then the only writer to GitHub),
//! otherwise publish from this machine with the same rules.

use std::path::PathBuf;

use anyhow::{Result, anyhow, bail};
use hx_core::Repo;
use hx_git::checkpoint::{self, Auth, Book, Forge, History, Publish, Target};
use serde_json::{Value, json};

use crate::{Hub, Remote};

/// The default target name.
pub const DEFAULT: &str = "github";

/// Where checkpoints of this repository are published from.
pub enum Via {
    /// This machine publishes (no hub, or the hub has no mirror).
    Local,
    /// The hub publishes; its book is the record.
    Hub(Box<Hub>),
}

/// The hub when it publishes this repository's checkpoints.
pub fn via(repo: &Repo) -> Result<Via> {
    let Some(remote) = crate::default(repo)? else { return Ok(Via::Local) };
    if remote.token.is_empty() {
        return Ok(Via::Local);
    }
    let hub = Hub::new(remote)?;
    match hub.checkpoints() {
        Ok(v) if v.get("mirror").is_some_and(|m| !m.is_null()) => Ok(Via::Hub(Box::new(hub))),
        Ok(_) => Ok(Via::Local),
        // An older hub, or one that is down: say so rather than publishing
        // behind its back.
        Err(e) => bail!("hub {} did not answer about checkpoints ({e:#}); publish there, or remove the remote to publish from this machine", hub.remote.display_url()),
    }
}

/// The git repository local checkpoints are built in: the project's own git
/// repository when hacx follows one, else a private bare mirror.
pub fn local_git_dir(repo: &Repo) -> PathBuf {
    match hx_git::git_root(repo.root()) {
        Some(g) if g == repo.root() => g,
        _ => repo.hacx_dir().join("checkpoints").join("mirror.git"),
    }
}

/// The local target, set up on first use from the git remote `origin` when
/// there is one.
pub fn local_book(repo: &Repo, name: &str) -> Result<Book> {
    if let Some(b) = checkpoint::load(repo, name)? {
        return Ok(b);
    }
    let git_dir = local_git_dir(repo);
    let has_origin = std::process::Command::new("git")
        .arg("-C")
        .arg(&git_dir)
        .args(["remote", "get-url", "origin"])
        .output()
        .is_ok_and(|o| o.status.success());
    if name != DEFAULT || !has_origin {
        bail!("no checkpoint target {name:?} yet: hx checkpoint config --url <git url> [--branch main]");
    }
    let source = repo.head()?.branch.unwrap_or_else(|| "main".into());
    checkpoint::configure(repo, name, Target { url: "origin".into(), branch: source.clone(), source, history: History::Squash, ..Default::default() })
}

/// Publish (or, with `dry_run`, preview) the next checkpoint.
pub fn publish(repo: &Repo, name: &str, message: &str, tag: Option<&str>, by: &str, dry_run: bool) -> Result<Value> {
    match via(repo)? {
        Via::Hub(hub) => {
            // The hub publishes what it has: send our branch first.
            let state = hub.checkpoints()?;
            if !dry_run && state["publisher"] == json!(false) {
                bail!("{} may not publish checkpoints on {}; ask a hub admin (hxhub user publisher <name> on), or preview with --dry-run", hub.whoami().unwrap_or_else(|_| "you".into()), hub.remote.display_url());
            }
            let mirror = state["mirror"].clone();
            let source = mirror["source"].as_str().unwrap_or("main").to_string();
            if dry_run && let Some(v) = local_preview(repo, &hub, &state, &source)? {
                return Ok(v);
            }
            let mut pushed = None;
            if !dry_run && repo.read_branch(&source)?.is_some() {
                let out = crate::push(repo, hub.remote.clone(), &source, false)
                    .map_err(|e| anyhow!("{e:#}\n(the hub's {source} has work you don't: hx pull, then checkpoint again)"))?;
                pushed = Some(json!({ "branch": source, "up_to_date": out.up_to_date, "objects": out.objects }));
            }
            let mut v = hub.checkpoint(&json!({ "message": message, "tag": tag, "dry_run": dry_run }))?;
            v["via"] = json!(hub.remote.display_url());
            if v["status"] == "drift" {
                local_drift(repo, &hub, &mut v);
            }
            v["pushed"] = pushed.unwrap_or(Value::Null);
            Ok(v)
        }
        Via::Local => {
            let book = local_book(repo, name)?;
            let opts = Publish { name, message, tag, by, dry_run };
            let out = checkpoint::publish(repo, &local_git_dir(repo), &opts, &local_auth(&book.target))?;
            let mut v = serde_json::to_value(&out)?;
            v["via"] = json!("this machine");
            Ok(v)
        }
    }
}

/// The checkpoint timeline (and the target) wherever it is kept.
pub fn list(repo: &Repo, name: &str) -> Result<Value> {
    match via(repo)? {
        Via::Hub(hub) => {
            let mut v = hub.checkpoints()?;
            v["via"] = json!(hub.remote.display_url());
            let has_requests = v["requests"].as_array().is_some_and(|a| !a.is_empty());
            if v["drift"].is_object() {
                local_drift(repo, &hub, &mut v["drift"]);
            } else if has_requests {
                // So the suggested `hx merge <remote>/…` works right away.
                let _ = crate::fetch(repo, hub.remote.clone());
            }
            // Pull/merge requests live on hub branches: here `<remote>/<branch>`.
            let name = hub.remote.name.clone();
            if let Some(reqs) = v["requests"].as_array_mut() {
                for r in reqs {
                    if let Some(b) = r["branch"].as_str() {
                        r["branch"] = json!(format!("{name}/{b}"));
                    }
                }
            }
            Ok(v)
        }
        Via::Local => {
            let book = checkpoint::load(repo, name)?;
            Ok(json!({ "via": "this machine", "mirror": book.as_ref().map(|b| &b.target), "records": book.map(|b| b.records).unwrap_or_default() }))
        }
    }
}

/// Set the local target (a hub's is set on the hub with `hxhub mirror add`).
/// Settings of a local target; None keeps the current value.
#[derive(Default)]
pub struct Config {
    pub url: Option<String>,
    pub branch: Option<String>,
    pub source: Option<String>,
    pub history: Option<History>,
    pub forge: Option<Forge>,
    /// Some(None) goes back to the user's own ssh setup.
    pub ssh_key: Option<Option<PathBuf>>,
}

/// Credentials when this machine publishes: the target's SSH key (else the
/// user's ssh setup), and a token from HX_CHECKPOINT_TOKEN for HTTPS (else
/// git's own credential helper).
fn local_auth(t: &Target) -> Auth {
    Auth {
        token: std::env::var("HX_CHECKPOINT_TOKEN").ok().filter(|t| !t.is_empty()),
        token_user: std::env::var("HX_CHECKPOINT_TOKEN_USER").ok().filter(|t| !t.is_empty()),
        ssh_key: t.ssh_key.clone(),
        known_hosts: None,
        forge: t.forge,
    }
}

pub fn config(repo: &Repo, name: &str, c: Config) -> Result<Book> {
    let Config { url, branch, source, history, forge, ssh_key } = c;
    let current = checkpoint::load(repo, name)?;
    let source = source.or_else(|| current.as_ref().map(|b| b.target.source.clone())).or(repo.head()?.branch).unwrap_or_else(|| "main".into());
    let target = Target {
        url: url.or_else(|| current.as_ref().map(|b| b.target.url.clone())).ok_or_else(|| anyhow!("--url is needed the first time"))?,
        branch: branch.or_else(|| current.as_ref().map(|b| b.target.branch.clone())).unwrap_or_else(|| source.clone()),
        history: history.or_else(|| current.as_ref().map(|b| b.target.history)).unwrap_or_default(),
        forge: forge.or_else(|| current.as_ref().and_then(|b| b.target.forge)),
        ssh_key: match ssh_key {
            Some(k) => k.map(|k| std::path::absolute(&k)).transpose()?,
            None => current.as_ref().and_then(|b| b.target.ssh_key.clone()),
        },
        source,
    };
    checkpoint::configure(repo, name, target)
}

/// A preview of what a checkpoint from this machine's branch would carry
/// (the hub's own dry run only sees what was pushed already). None when the
/// last checkpoint's change isn't here: then the hub answers.
fn local_preview(repo: &Repo, hub: &Hub, state: &Value, source: &str) -> Result<Option<Value>> {
    let Some(tip) = repo.read_branch(source)? else { return Ok(None) };
    let records = state["records"].as_array().cloned().unwrap_or_default();
    let last = records.last();
    let base = match last.and_then(|r| r["change"].as_str()) {
        Some(c) => match c.parse::<hx_core::ObjectId>() {
            Ok(id) if repo.has(id) => Some(id),
            _ => return Ok(None),
        },
        None => None,
    };
    let via = hub.remote.display_url();
    if base == Some(tip) {
        return Ok(Some(json!({ "status": "nothing_new", "last": last, "via": via })));
    }
    let changes = checkpoint::preview(repo, tip, base)?;
    Ok(Some(json!({
        "status": "dry_run",
        "n": last.and_then(|r| r["n"].as_u64()).unwrap_or(0) + 1,
        "changes": changes,
        "parent": last.and_then(|r| r["sha"].as_str()),
        "url": state["mirror"]["url"],
        "via": via,
        "local": true,
    })))
}

/// The hub keeps outside work on its branch `github/<b>`; here that is
/// `<remote>/github/<b>`, fetched so it can be merged right away.
fn local_drift(repo: &Repo, hub: &Hub, v: &mut Value) {
    let _ = crate::fetch(repo, hub.remote.clone());
    if let Some(b) = v["branch"].as_str() {
        v["branch"] = json!(format!("{}/{b}", hub.remote.name));
    }
}

impl Hub {
    /// The hub's mirror of this repository and its checkpoints.
    pub fn checkpoints(&self) -> Result<Value> {
        self.get_json("/api/checkpoints")
    }

    /// Ask the hub to publish (or preview) a checkpoint.
    pub fn checkpoint(&self, body: &Value) -> Result<Value> {
        self.post_json("/api/checkpoint", body)
    }
}

/// For callers that only have a [`Remote`].
pub fn hub(remote: Remote) -> Result<Hub> {
    Hub::new(remote)
}
