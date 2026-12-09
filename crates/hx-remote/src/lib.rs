//! Talking to an `hxhub`: remotes, push/fetch and the live presence channel.
//!
//! Remotes live in `.hacx/remotes.json` (shared by lanes, never versioned or
//! exported to git) as `name → { url, repo, token }`; `HX_HUB_TOKEN`
//! overrides the stored token. All hub calls are plain HTTP(S) with a bearer
//! token, so they pass through ordinary reverse proxies.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use hx_core::{ObjectId, Repo, sync};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub mod checkpoint;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Remote {
    #[serde(skip)]
    pub name: String,
    /// Hub base URL, e.g. `https://hub.example:7420`.
    pub url: String,
    /// Repository on the hub, `org/name`.
    pub repo: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token: String,
}

impl Remote {
    /// `https://hub:7420/org/name` as the user typed it.
    pub fn display_url(&self) -> String {
        format!("{}/{}", self.url, self.repo)
    }
}

#[derive(Default, Serialize, Deserialize)]
struct RemotesFile {
    #[serde(default)]
    remotes: BTreeMap<String, Remote>,
}

/// Valid hub repository name: `org/name` of letters, digits, `.`, `_`, `-`.
pub fn valid_repo_name(s: &str) -> bool {
    let parts: Vec<&str> = s.split('/').collect();
    (1..=2).contains(&parts.len())
        && parts.iter().all(|p| {
            !p.is_empty() && !p.starts_with('.') && p.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        })
}

/// Split `http(s)://host[:port]/org/name` into base URL and repo name.
pub fn parse_url(url: &str) -> Result<(String, String)> {
    let url = url.trim().trim_end_matches('/');
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or_else(|| anyhow!("hub URL must start with http:// or https://"))?;
    let (host, repo) = rest.split_once('/').ok_or_else(|| anyhow!("hub URL needs a repository: {url}/<org>/<name>"))?;
    if host.is_empty() || !valid_repo_name(repo) {
        bail!("bad hub URL {url:?}: expected http(s)://host[:port]/<org>/<name>");
    }
    let scheme = if url.starts_with("https://") { "https" } else { "http" };
    Ok((format!("{scheme}://{host}"), repo.to_string()))
}

fn remotes_path(repo: &Repo) -> std::path::PathBuf {
    repo.hacx_dir().join("remotes.json")
}

fn load_file(repo: &Repo) -> Result<RemotesFile> {
    match std::fs::read(remotes_path(repo)) {
        Ok(b) => Ok(serde_json::from_slice(&b).context("reading .hacx/remotes.json")?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(RemotesFile::default()),
        Err(e) => Err(e.into()),
    }
}

fn save_file(repo: &Repo, f: &RemotesFile) -> Result<()> {
    hx_core::repo::write_atomic(&remotes_path(repo), &serde_json::to_vec_pretty(f)?)?;
    Ok(())
}

pub fn list(repo: &Repo) -> Result<Vec<Remote>> {
    Ok(load_file(repo)?.remotes.into_iter().map(|(n, mut r)| {
        r.name = n;
        r
    }).collect())
}

pub fn get(repo: &Repo, name: &str) -> Result<Remote> {
    let mut r = load_file(repo)?.remotes.remove(name).ok_or_else(|| anyhow!("no remote {name:?} (hx remote add {name} <url>)"))?;
    r.name = name.to_string();
    if let Ok(t) = std::env::var("HX_HUB_TOKEN")
        && !t.is_empty()
    {
        r.token = t;
    }
    Ok(r)
}

/// The remote to use when none is named: `origin`, else the only one.
pub fn default(repo: &Repo) -> Result<Option<Remote>> {
    let all = list(repo)?;
    let name = match all.iter().find(|r| r.name == "origin") {
        Some(r) => r.name.clone(),
        None if all.len() == 1 => all[0].name.clone(),
        None => return Ok(None),
    };
    Ok(Some(get(repo, &name)?))
}

pub fn add(repo: &Repo, name: &str, url: &str, token: Option<String>) -> Result<Remote> {
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || "_-".contains(c)) {
        bail!("invalid remote name {name:?}");
    }
    let (base, hub_repo) = parse_url(url)?;
    let mut f = load_file(repo)?;
    let token = token.or_else(|| f.remotes.get(name).map(|r| r.token.clone())).unwrap_or_default();
    let r = Remote { name: name.to_string(), url: base, repo: hub_repo, token };
    f.remotes.insert(name.to_string(), r.clone());
    save_file(repo, &f)?;
    Ok(r)
}

pub fn remove(repo: &Repo, name: &str) -> Result<bool> {
    let mut f = load_file(repo)?;
    let had = f.remotes.remove(name).is_some();
    save_file(repo, &f)?;
    Ok(had)
}

// ---- hub client ---------------------------------------------------------

pub struct Hub {
    pub remote: Remote,
    agent: ureq::Agent,
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(timeout)).http_status_as_error(false).build().into()
}

/// Query-string escaping for repo names and paths.
fn q(s: &str) -> String {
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

impl Hub {
    pub fn new(remote: Remote) -> Result<Hub> {
        if remote.token.is_empty() {
            bail!("remote {} has no token (hx remote add {} <url> --token …, or set HX_HUB_TOKEN)", remote.name, remote.name);
        }
        Ok(Hub { remote, agent: agent(Duration::from_secs(600)) })
    }

    fn url(&self, path: &str) -> String {
        let sep = if path.contains('?') { '&' } else { '?' };
        format!("{}{path}{sep}repo={}", self.remote.url, q(&self.remote.repo))
    }

    fn auth(&self) -> String {
        format!("Bearer {}", self.remote.token)
    }

    fn check(&self, resp: &mut ureq::http::Response<ureq::Body>) -> Result<()> {
        let st = resp.status();
        if st.is_success() {
            return Ok(());
        }
        let body = resp.body_mut().read_to_string().unwrap_or_default();
        let msg = serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string))
            .unwrap_or(body);
        match st.as_u16() {
            401 => bail!("hub {} refused the token: {msg}", self.remote.url),
            _ => bail!("hub {} ({}): {msg}", self.remote.url, st.as_u16()),
        }
    }

    fn get_json(&self, path: &str) -> Result<Value> {
        let mut r = self.agent.get(&self.url(path)).header("Authorization", &self.auth()).call().with_context(|| format!("reaching hub {}", self.remote.url))?;
        self.check(&mut r)?;
        Ok(r.body_mut().with_config().limit(256 << 20).read_json()?)
    }

    fn post_json(&self, path: &str, body: &Value) -> Result<Value> {
        let mut r = self.agent.post(&self.url(path)).header("Authorization", &self.auth()).send_json(body).with_context(|| format!("reaching hub {}", self.remote.url))?;
        self.check(&mut r)?;
        Ok(r.body_mut().with_config().limit(256 << 20).read_json()?)
    }

    /// The hub user this token belongs to.
    pub fn whoami(&self) -> Result<String> {
        Ok(self.get_json("/api/whoami")?["user"].as_str().unwrap_or_default().to_string())
    }

    pub fn refs(&self) -> Result<BTreeMap<String, ObjectId>> {
        let v = self.get_json("/api/refs")?;
        Ok(serde_json::from_value(v["branches"].clone()).unwrap_or_default())
    }

    /// Every change the hub has for this repo.
    pub fn changes(&self) -> Result<HashSet<ObjectId>> {
        let v = self.get_json("/api/changes")?;
        Ok(serde_json::from_value(v["changes"].clone()).unwrap_or_default())
    }

    pub fn upload(&self, pack: &[u8]) -> Result<usize> {
        let mut r = self
            .agent
            .post(&self.url("/api/objects"))
            .header("Authorization", &self.auth())
            .header("Content-Type", "application/octet-stream")
            .send(pack)
            .with_context(|| format!("reaching hub {}", self.remote.url))?;
        self.check(&mut r)?;
        let v: Value = r.body_mut().read_json()?;
        Ok(v["stored"].as_u64().unwrap_or(0) as usize)
    }

    pub fn download(&self, want: &[ObjectId], have: &HashSet<ObjectId>) -> Result<Vec<u8>> {
        let mut r = self
            .agent
            .post(&self.url("/api/pack"))
            .header("Authorization", &self.auth())
            .send_json(json!({ "want": want, "have": have }))
            .with_context(|| format!("reaching hub {}", self.remote.url))?;
        self.check(&mut r)?;
        Ok(r.body_mut().with_config().limit(4 << 30).read_to_vec()?)
    }

    /// Compare-and-swap a hub branch from `old` to `new`.
    pub fn set_ref(&self, branch: &str, old: Option<ObjectId>, new: ObjectId, force: bool) -> Result<()> {
        self.post_json("/api/ref", &json!({ "branch": branch, "old": old, "new": new, "force": force }))?;
        Ok(())
    }

    /// Publish this session's presence (and any new edits).
    pub fn post_state(&self, state: &Value) -> Result<Value> {
        self.post_json("/api/live/state", state)
    }

    /// Organization-wide sessions and the edit events after `since`, waiting
    /// up to `wait` seconds for something new.
    pub fn poll(&self, since: u64, wait: u64) -> Result<Value> {
        let r = agent(Duration::from_secs(wait + 30));
        let url = format!("{}/api/live?since={since}&wait={wait}", self.remote.url);
        let mut resp = r.get(&url).header("Authorization", &self.auth()).call().with_context(|| format!("reaching hub {}", self.remote.url))?;
        self.check(&mut resp)?;
        Ok(resp.body_mut().with_config().limit(64 << 20).read_json()?)
    }

    /// End a presence session.
    pub fn leave(&self, session: &str) -> Result<()> {
        let r = agent(Duration::from_secs(5));
        let mut resp = r
            .post(&format!("{}/api/live/leave", self.remote.url))
            .header("Authorization", &self.auth())
            .send_json(json!({ "session": session }))?;
        self.check(&mut resp)
    }

    /// Another session's current text of a file it is editing.
    pub fn live_file(&self, session: &str, path: &str) -> Result<Value> {
        self.get_json(&format!("/api/live/file?session={}&path={}", q(session), q(path)))
    }
}

// ---- push / fetch -------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct PushOut {
    pub remote: String,
    pub branch: String,
    pub from: Option<ObjectId>,
    pub to: ObjectId,
    pub objects: usize,
    pub up_to_date: bool,
}

pub fn push(repo: &Repo, remote: Remote, branch: &str, force: bool) -> Result<PushOut> {
    let tip = repo.read_branch(branch)?.ok_or_else(|| anyhow!("no branch {branch:?}"))?;
    let hub = Hub::new(remote)?;
    let refs = hub.refs()?;
    let old = refs.get(branch).copied();
    let name = hub.remote.name.clone();
    if old == Some(tip) {
        return Ok(PushOut { remote: name, branch: branch.into(), from: old, to: tip, objects: 0, up_to_date: true });
    }
    let have = hub.changes()?;
    let mut objects = 0;
    if !have.contains(&tip) {
        let ids = sync::pack_ids(repo, &[tip], &have)?;
        objects = ids.len();
        hub.upload(&sync::write_pack(repo, &ids)?)?;
    }
    hub.set_ref(branch, old, tip, force)?;
    // Remember where the hub is now, like fetch would (under the fetch lock,
    // so a background fetch that read the hub earlier can't write over it).
    let _lock = FetchLock::take(repo, true)?;
    repo.write_branch(&format!("{name}/{branch}"), tip)?;
    Ok(PushOut { remote: name, branch: branch.into(), from: old, to: tip, objects, up_to_date: false })
}

#[derive(Debug, Serialize)]
pub struct FetchOut {
    pub remote: String,
    /// `remote/branch → id` for every hub branch.
    pub branches: BTreeMap<String, ObjectId>,
    /// Branches that moved (or are new) since the last fetch.
    pub updated: Vec<String>,
    /// `<remote>/<branch>` copies dropped because the hub deleted the branch.
    pub pruned: Vec<String>,
    pub objects: usize,
}

/// What a fetch may change.
#[derive(Debug, Clone, Default)]
pub struct FetchOpts {
    /// Only these hub branches (others' `<remote>/<branch>` copies stay as
    /// they are); `None` for all.
    pub only: Option<Vec<String>>,
    /// Drop `<remote>/<branch>` copies of branches the hub deleted
    /// (only with `only: None`).
    pub prune: bool,
    /// Wait for another fetch to finish; otherwise return `None` at once.
    pub wait: bool,
}

/// One fetch (or push's ref update) at a time per repository, across
/// processes: `.hacx/fetch.lock`, created exclusively, removed on drop. A
/// lock older than ten minutes is from a process that died and is taken over.
pub struct FetchLock(std::path::PathBuf);

impl FetchLock {
    const STALE: Duration = Duration::from_secs(600);

    pub fn take(repo: &Repo, wait: bool) -> Result<Option<FetchLock>> {
        let path = repo.hacx_dir().join("fetch.lock");
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut f) => {
                    use std::io::Write;
                    let _ = writeln!(f, "{}", std::process::id());
                    return Ok(Some(FetchLock(path)));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let stale = std::fs::metadata(&path).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d > Self::STALE);
                    if stale {
                        let _ = std::fs::remove_file(&path);
                        continue;
                    }
                    if !wait {
                        return Ok(None);
                    }
                    if std::time::Instant::now() > deadline {
                        bail!("another fetch is running in this repository ({} exists; remove it if no hx is running)", path.display());
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
}

impl Drop for FetchLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub fn fetch(repo: &Repo, remote: Remote) -> Result<FetchOut> {
    let opts = FetchOpts { only: None, prune: true, wait: true };
    Ok(fetch_with(repo, remote, &opts)?.expect("a waiting fetch always runs"))
}

/// Fetch as `opts` allows. Only ever writes objects (content-addressed, so
/// never overwritten) and `<remote>/<branch>` refs: never a local branch,
/// HEAD or the working copy. `None` when another fetch holds the lock and
/// `opts.wait` is false.
pub fn fetch_with(repo: &Repo, remote: Remote, opts: &FetchOpts) -> Result<Option<FetchOut>> {
    let Some(_lock) = FetchLock::take(repo, opts.wait)? else { return Ok(None) };
    let hub = Hub::new(remote)?;
    let name = hub.remote.name.clone();
    let mut refs = hub.refs()?;
    if let Some(only) = &opts.only {
        refs.retain(|b, _| only.contains(b));
    }
    let want: Vec<ObjectId> = refs.values().copied().filter(|id| !repo.has(*id)).collect();
    let mut objects = 0;
    if !want.is_empty() {
        let heads: Vec<ObjectId> = repo.branches()?.into_iter().map(|(_, id)| id).collect();
        let have = sync::reachable_changes(repo, &heads)?;
        let pack = hub.download(&want, &have)?;
        objects = sync::read_pack(repo, &pack)?.0;
        for id in &want {
            sync::check_connected(repo, *id, &have).with_context(|| format!("hub sent an incomplete history for {}", id.short()))?;
        }
    }
    let mut branches = BTreeMap::new();
    let mut updated = Vec::new();
    for (b, id) in &refs {
        let local = format!("{name}/{b}");
        if repo.read_branch(&local)? != Some(*id) {
            repo.write_branch(&local, *id)?;
            updated.push(local.clone());
        }
        branches.insert(local, *id);
    }
    let prefix = format!("{name}/");
    let mut pruned = Vec::new();
    if opts.prune && opts.only.is_none() {
        for (b, _) in repo.branches()? {
            if b.starts_with(&prefix) && !branches.contains_key(&b) && repo.delete_branch(&b)? {
                pruned.push(b);
            }
        }
    }
    Ok(Some(FetchOut { remote: name, branches, updated, pruned, objects }))
}

/// Changes on `<remote>/<branch>` that `branch` doesn't have yet.
#[derive(Debug, Clone, Serialize)]
pub struct Incoming {
    pub branch: String,
    pub remote_branch: String,
    pub tip: ObjectId,
    pub count: usize,
}

pub fn incoming(repo: &Repo, remote: &str, branch: &str) -> Result<Option<Incoming>> {
    let remote_branch = format!("{remote}/{branch}");
    let Some(theirs) = repo.read_branch(&remote_branch)? else { return Ok(None) };
    let mine = repo.read_branch(branch)?;
    if mine == Some(theirs) {
        return Ok(None);
    }
    let have = match mine {
        Some(m) => sync::reachable_changes(repo, &[m])?,
        None => HashSet::new(),
    };
    let count = sync::reachable_changes(repo, &[theirs])?.into_iter().filter(|id| !have.contains(id)).count();
    Ok((count > 0).then(|| Incoming { branch: branch.into(), remote_branch, tip: theirs, count }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(parse_url("https://hub.x:7420/acme/app/").unwrap(), ("https://hub.x:7420".into(), "acme/app".into()));
        assert_eq!(parse_url("http://127.0.0.1:9/solo").unwrap().1, "solo");
        assert!(parse_url("ftp://x/a/b").is_err());
        assert!(parse_url("https://x/a/../b").is_err());
        assert!(parse_url("https://x").is_err());
        assert_eq!(q("a b/ç"), "a%20b%2F%C3%A7");
    }

    #[test]
    fn fetch_lock_is_exclusive_and_recovers_from_crashes() {
        let d = tempfile::tempdir().unwrap();
        let repo = Repo::init(d.path()).unwrap();
        let first = FetchLock::take(&repo, false).unwrap().expect("free");
        // A background fetch doesn't wait for a busy lock.
        assert!(FetchLock::take(&repo, false).unwrap().is_none());
        drop(first);
        assert!(FetchLock::take(&repo, false).unwrap().is_some(), "released on drop");
        // A lock left by a process that died is taken over after ten minutes.
        let path = repo.hacx_dir().join("fetch.lock");
        std::fs::write(&path, "1").unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(3600);
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(old).unwrap();
        assert!(FetchLock::take(&repo, false).unwrap().is_some());
    }
}
