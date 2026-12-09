//! Checkpoints: publishing a hacx branch to a git remote (GitHub) as one
//! append-only commit per checkpoint (docs/CHECKPOINTS.md).
//!
//! The same code runs on a hub (the hub is the only writer) and on a single
//! machine without a hub. The rules that keep pushes from conflicting:
//!
//! - one publish at a time per target (a lock file next to the record book);
//! - each checkpoint's parent is the remote branch's current tip, and that
//!   tip must already be part of the published hacx history;
//! - the push is a plain fast-forward, never forced;
//! - a remote tip hacx doesn't know (someone wrote to GitHub directly) is
//!   imported as branch `<target>/<branch>` and publishing stops until it is
//!   merged.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow, bail};
use hx_core::change::{self, Change};
use hx_core::{ObjectId, Repo, sync};
use serde::{Deserialize, Serialize};

use super::{add_checkpoint_map, export_ref, git, git_out, hx_for, import_rev};

/// What the remote branch receives.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum History {
    /// One commit per checkpoint; work in progress stays private.
    #[default]
    Squash,
    /// Every hacx change, one to one (the SHA-preserving export).
    Full,
}

/// The hosting service behind a remote: how to link to a commit and which
/// user name goes with a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Forge {
    Github,
    Gitlab,
    /// Any other git server: no web links, tokens sent as `git:<token>`.
    Other,
}

impl Forge {
    /// The service behind `url`: by host name (github.com, gitlab.com, and
    /// hosts named like `gitlab.example.com`); self-hosted servers with other
    /// names are set explicitly.
    pub fn detect(url: &str) -> Forge {
        let host = split_url(url).map(|(h, _)| h.to_ascii_lowercase()).unwrap_or_default();
        if host == "github.com" || host.ends_with(".github.com") || host.starts_with("github.") {
            Forge::Github
        } else if host == "gitlab.com" || host.starts_with("gitlab.") || host.contains(".gitlab.") {
            Forge::Gitlab
        } else {
            Forge::Other
        }
    }

    /// Prefix of the hub branches holding the remote's work (`github/main`,
    /// `gitlab/mr/3`); other servers use the target's name.
    pub fn label(self, target: &str) -> String {
        match self {
            Forge::Github => "github".into(),
            Forge::Gitlab => "gitlab".into(),
            Forge::Other => target.to_string(),
        }
    }

    /// The HTTP user name a token is sent with.
    fn token_user(self) -> &'static str {
        match self {
            Forge::Github => "x-access-token",
            // Personal, project and group access tokens.
            Forge::Gitlab => "oauth2",
            Forge::Other => "git",
        }
    }
}

/// Where checkpoints go.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Target {
    /// A git URL, or the name of a remote of the git repository used.
    pub url: String,
    /// Branch on the remote.
    pub branch: String,
    /// The hacx branch that is published.
    pub source: String,
    #[serde(default)]
    pub history: History,
    /// GitHub, GitLab or another server (default: from the URL's host).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forge: Option<Forge>,
    /// SSH key this machine publishes with (without a hub; a hub keeps its
    /// key in its own mirror settings). Default: the user's ssh setup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_key: Option<PathBuf>,
}

impl Target {
    pub fn forge(&self) -> Forge {
        self.forge.unwrap_or_else(|| Forge::detect(&self.url))
    }
}

/// Refuse remote URLs that could run commands or leak secrets: git's `ext::`
/// and other `transport::` helpers, option-looking values, and credentials
/// written into the URL (use a token file or an SSH key instead).
pub fn check_url(url: &str) -> Result<()> {
    let u = url.trim();
    if u.is_empty() || u.starts_with('-') || u.chars().any(char::is_control) {
        bail!("invalid remote URL {u:?}");
    }
    if let Some((scheme, _)) = u.split_once("::")
        && !scheme.contains('/')
        && !scheme.contains(':')
    {
        bail!("remote helpers ({scheme}::…) are not allowed for checkpoints; use an https:// or ssh URL");
    }
    if let Some(rest) = u.strip_prefix("https://").or_else(|| u.strip_prefix("http://")) {
        let authority = rest.split('/').next().unwrap_or("");
        if authority.contains('@') {
            bail!("the URL has a user name or token in it; give the token with --token-file (or HX_CHECKPOINT_TOKEN) instead, so it is never stored in plain sight");
        }
    }
    if u.starts_with("http://") && !u.starts_with("http://127.0.0.1") && !u.starts_with("http://localhost") {
        bail!("plain http:// would send credentials unencrypted; use https:// or ssh");
    }
    Ok(())
}

/// Host and path of an https, ssh:// or scp-style (`git@host:path`) URL.
pub fn split_url(url: &str) -> Option<(String, String)> {
    let u = url.trim();
    if let Some(rest) = u.strip_prefix("https://").or_else(|| u.strip_prefix("http://")).or_else(|| u.strip_prefix("ssh://")) {
        let (auth, path) = rest.split_once('/')?;
        let host = auth.rsplit('@').next()?.split(':').next()?;
        return Some((host.to_string(), path.to_string()));
    }
    // scp-like: [user@]host:path, not a Windows drive letter.
    let (left, path) = u.split_once(':')?;
    if left.len() <= 1 || left.contains('/') || left.contains('\\') {
        return None;
    }
    let host = left.rsplit('@').next()?;
    Some((host.to_string(), path.to_string()))
}

/// One published checkpoint.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    pub n: u64,
    /// The hacx change published.
    pub change: ObjectId,
    pub change_id: String,
    /// The commit on the remote.
    pub sha: String,
    /// The remote tip it was published on top of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub by: String,
    /// Unix seconds.
    pub at: i64,
    pub message: String,
    /// How many hacx changes it carried.
    pub changes: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    /// The commit's page on GitHub/GitLab.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web: Option<String>,
}

/// A target and its checkpoints, `.hacx/checkpoints/<name>.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Book {
    pub target: Target,
    #[serde(default)]
    pub records: Vec<Record>,
}

impl Book {
    pub fn last(&self) -> Option<&Record> {
        self.records.last()
    }
}

fn dir(repo: &Repo) -> PathBuf {
    repo.hacx_dir().join("checkpoints")
}

pub fn book_path(repo: &Repo, name: &str) -> PathBuf {
    dir(repo).join(format!("{name}.json"))
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 40 && name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)) && !name.starts_with('.')
}

pub fn load(repo: &Repo, name: &str) -> Result<Option<Book>> {
    match fs::read(book_path(repo, name)) {
        Ok(b) => Ok(Some(serde_json::from_slice(&b).with_context(|| format!("reading checkpoints/{name}.json"))?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn save(repo: &Repo, name: &str, book: &Book) -> Result<()> {
    fs::create_dir_all(dir(repo))?;
    hx_core::repo::write_atomic(&book_path(repo, name), &serde_json::to_vec_pretty(book)?)?;
    Ok(())
}

/// Every configured target.
pub fn names(repo: &Repo) -> Vec<String> {
    let mut out: Vec<String> = fs::read_dir(dir(repo))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_suffix(".json").map(str::to_string))
        .collect();
    out.sort();
    out
}

/// Set (or change) a target; its checkpoints are kept.
pub fn configure(repo: &Repo, name: &str, target: Target) -> Result<Book> {
    if !valid_name(name) {
        bail!("invalid checkpoint target name {name:?}");
    }
    if target.url.contains(['/', ':', '\\']) {
        check_url(&target.url)?;
    }
    if let Some(k) = &target.ssh_key {
        check_key(k)?;
    }
    let mut book = load(repo, name)?.unwrap_or(Book { target: target.clone(), records: Vec::new() });
    book.target = target;
    save(repo, name, &book)?;
    Ok(book)
}

// ---- credentials ---------------------------------------------------------

/// Credentials for the remote. They reach git through the environment, so
/// they never show up in command lines or error messages.
#[derive(Debug, Clone, Default)]
pub struct Auth {
    /// A token for HTTPS: a GitHub fine-grained or app token, a GitLab
    /// project/group/personal access token or deploy token.
    pub token: Option<String>,
    /// User name to send the token with (default: per forge; GitLab deploy
    /// tokens need their own user name).
    pub token_user: Option<String>,
    /// A private key for SSH (a deploy key).
    pub ssh_key: Option<PathBuf>,
    /// Known-hosts file for SSH. Hosts are pinned in it: the first
    /// connection records the server's key, and a changed key is refused.
    /// Without one, the user's own ssh configuration decides.
    pub known_hosts: Option<PathBuf>,
    /// Which service the remote is (token user name).
    pub forge: Option<Forge>,
}

fn ssh_path(p: &Path) -> String {
    p.display().to_string().replace('\\', "/")
}

/// A private key must exist and, on Unix, be readable by its owner only
/// (ssh refuses it otherwise, with a less helpful message).
pub fn check_key(key: &Path) -> Result<()> {
    let meta = std::fs::metadata(key).with_context(|| format!("SSH key {}", key.display()))?;
    if !meta.is_file() {
        bail!("SSH key {} is not a file", key.display());
    }
    if ssh_path(key).contains('"') {
        bail!("SSH key path {} contains a quote", key.display());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            bail!("SSH key {} can be read by other users; chmod 600 it", key.display());
        }
    }
    Ok(())
}

impl Auth {
    fn apply(&self, c: &mut Command) {
        if let Some(t) = &self.token {
            let user = self.token_user.as_deref().unwrap_or_else(|| self.forge.unwrap_or(Forge::Github).token_user());
            let basic = base64(format!("{user}:{t}").as_bytes());
            c.env("GIT_CONFIG_COUNT", "1")
                .env("GIT_CONFIG_KEY_0", "http.extraHeader")
                .env("GIT_CONFIG_VALUE_0", format!("Authorization: Basic {basic}"));
        }
        if self.ssh_key.is_some() || self.known_hosts.is_some() {
            // BatchMode: never prompt (passphrases, unknown hosts).
            let mut ssh = String::from("ssh -o BatchMode=yes");
            if let Some(k) = &self.ssh_key {
                ssh.push_str(&format!(" -i \"{}\" -o IdentitiesOnly=yes", ssh_path(k)));
            }
            match &self.known_hosts {
                Some(f) => ssh.push_str(&format!(" -o UserKnownHostsFile=\"{}\" -o StrictHostKeyChecking=accept-new", ssh_path(f))),
                None => ssh.push_str(" -o StrictHostKeyChecking=accept-new"),
            }
            c.env("GIT_SSH_COMMAND", ssh);
        }
        if self.token.is_some() || self.ssh_key.is_some() {
            // Unattended: fail instead of waiting for a password.
            c.env("GIT_TERMINAL_PROMPT", "0");
        }
    }
}

/// Hide anything credential-like git may echo back (user info in URLs).
fn redact(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("://") {
        out.push_str(&rest[..i + 3]);
        rest = &rest[i + 3..];
        let end = rest.find(|c: char| c == '/' || c.is_whitespace()).unwrap_or(rest.len());
        if let Some(at) = rest[..end].rfind('@') {
            out.push_str("***@");
            rest = &rest[at + 1..];
        }
    }
    out.push_str(rest);
    out
}

fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Run git with credentials; errors quote git's own message only.
pub fn git_auth(dir: &Path, auth: &Auth, args: &[&str]) -> Result<String> {
    let mut c = git(dir);
    c.args(args);
    auth.apply(&mut c);
    let out = c.output().context("running git (is it installed?)")?;
    if !out.status.success() {
        bail!("git {}: {}", args.first().unwrap_or(&""), redact(String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

// ---- lock ----------------------------------------------------------------

/// One publish per target at a time, also across processes.
struct Lock(PathBuf);

impl Lock {
    fn take(repo: &Repo, name: &str) -> Result<Lock> {
        let path = dir(repo).join(format!("{name}.lock"));
        fs::create_dir_all(dir(repo))?;
        for _ in 0..2 {
            match fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut f) => {
                    let _ = write!(f, "{}", std::process::id());
                    return Ok(Lock(path));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    // A crashed publish leaves its lock behind: stale after 15 minutes.
                    let age = fs::metadata(&path).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
                    if age.is_some_and(|a| a.as_secs() > 15 * 60) {
                        let _ = fs::remove_file(&path);
                        continue;
                    }
                    bail!("another checkpoint of {name} is being published right now; try again in a moment");
                }
                Err(e) => return Err(e.into()),
            }
        }
        bail!("could not take the checkpoint lock {}", path.display())
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

// ---- the remote ----------------------------------------------------------

/// A bare repository at `git_dir` unless a git repository is already there.
pub fn ensure_git_dir(git_dir: &Path) -> Result<()> {
    if git_out(git_dir, &["rev-parse", "--git-dir"]).is_err() {
        fs::create_dir_all(git_dir)?;
        git_out(git_dir, &["init", "-q", "--bare"])?;
    }
    Ok(())
}

/// The URL behind a remote name of the git repository, or the URL itself.
fn resolve_url(git_dir: &Path, url: &str) -> String {
    if url.contains(':') || url.contains('/') || url.contains('\\') {
        return url.to_string();
    }
    git_out(git_dir, &["remote", "get-url", url]).map(|s| s.trim().to_string()).unwrap_or_else(|_| url.to_string())
}

/// The commit's page: `https://github.com/o/r/commit/<sha>`, or
/// `https://gitlab.com/group/sub/r/-/commit/<sha>` (self-hosted servers too).
pub fn web_url(url: &str, forge: Forge, sha: &str) -> Option<String> {
    let (host, path) = split_url(url)?;
    let repo = path.trim_matches('/').trim_end_matches(".git");
    if repo.is_empty() || repo.contains("..") {
        return None;
    }
    match forge {
        Forge::Github if repo.split('/').count() == 2 => Some(format!("https://{host}/{repo}/commit/{sha}")),
        Forge::Gitlab => Some(format!("https://{host}/{repo}/-/commit/{sha}")),
        _ => None,
    }
}

fn remote_ref(name: &str, branch: &str) -> String {
    format!("refs/hacx/remote/{name}/{branch}")
}

/// The remote branch's tip, fetched into a hidden ref; None when it has none.
fn fetch_remote(git_dir: &Path, url: &str, branch: &str, into: &str, auth: &Auth) -> Result<Option<String>> {
    let head = format!("refs/heads/{branch}");
    let ls = git_auth(git_dir, auth, &["ls-remote", url, &head]).with_context(|| format!("reading {url}"))?;
    let Some(sha) = ls.lines().find_map(|l| l.split_once('\t').filter(|(_, r)| *r == head).map(|(s, _)| s.to_string())) else {
        return Ok(None);
    };
    git_auth(git_dir, auth, &["fetch", "-q", "--no-tags", url, &format!("+{head}:{into}")]).with_context(|| format!("fetching {url} {branch}"))?;
    Ok(Some(sha))
}

/// Where the remote stands relative to the hacx branch.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Remote {
    /// The remote branch doesn't exist yet.
    Empty,
    /// Its tip is published hacx history (`change`).
    Known { sha: String, change: ObjectId },
    /// It has commits hacx doesn't know, now on hacx branch `branch`; or it
    /// moved somewhere the source branch doesn't contain.
    Drift { branch: String, tip: ObjectId, imported: usize },
}

fn read_remote(repo: &Repo, git_dir: &Path, name: &str, book: &Book, source_tip: Option<ObjectId>, auth: &Auth) -> Result<Remote> {
    let t = &book.target;
    let url = resolve_url(git_dir, &t.url);
    let into = remote_ref(name, &t.branch);
    let Some(sha) = fetch_remote(git_dir, &url, &t.branch, &into, auth)? else {
        if let Some(last) = book.last() {
            bail!("{url} has no branch {} any more, but checkpoint {} was published there; restore it (its commit is {}) before publishing again", t.branch, last.n, last.sha);
        }
        return Ok(Remote::Empty);
    };
    let drift_branch = format!("{}/{}", t.forge.unwrap_or_else(|| Forge::detect(&url)).label(name), t.branch);
    let change = match hx_for(repo, &sha)? {
        Some(c) => c,
        None => {
            let imp = import_rev(repo, git_dir, &into, &mut |_, _| {})?;
            let tip = imp.tip.ok_or_else(|| anyhow!("importing {url} {} gave no commit", t.branch))?;
            repo.write_branch(&drift_branch, tip)?;
            return Ok(Remote::Drift { branch: drift_branch, tip, imported: imp.imported });
        }
    };
    if let Some(src) = source_tip
        && change != src
        && !sync::reachable_changes(repo, &[src])?.contains(&change)
    {
        repo.write_branch(&drift_branch, change)?;
        return Ok(Remote::Drift { branch: drift_branch, tip: change, imported: 0 });
    }
    Ok(Remote::Known { sha, change })
}

/// Refs on the remote matching `pattern` (e.g. `refs/pull/*/head`): (sha, ref).
pub fn ls_remote(git_dir: &Path, url: &str, pattern: &str, auth: &Auth) -> Result<Vec<(String, String)>> {
    ensure_git_dir(git_dir)?;
    let out = git_auth(git_dir, auth, &["ls-remote", url, pattern])?;
    Ok(out.lines().filter_map(|l| l.split_once('\t')).map(|(s, r)| (s.to_string(), r.to_string())).collect())
}

/// Fetch one remote ref and import it as hacx branch `branch`; returns its
/// change. Used for pull/merge requests and for rebuilding a hub.
pub fn import_remote_ref(repo: &Repo, git_dir: &Path, url: &str, remote: &str, branch: &str, auth: &Auth) -> Result<ObjectId> {
    ensure_git_dir(git_dir)?;
    check_url(url)?;
    let hidden = format!("refs/hacx/import/{}", remote.trim_start_matches("refs/"));
    git_auth(git_dir, auth, &["fetch", "-q", "--no-tags", url, &format!("+{remote}:{hidden}")]).with_context(|| format!("fetching {remote}"))?;
    let imp = import_rev(repo, git_dir, &hidden, &mut |_, _| {})?;
    let tip = imp.tip.ok_or_else(|| anyhow!("{remote} gave no commit"))?;
    repo.write_branch(branch, tip)?;
    Ok(tip)
}

/// Whether `change` is part of `tip`'s history.
pub fn contains(repo: &Repo, tip: ObjectId, change: ObjectId) -> Result<bool> {
    Ok(tip == change || sync::reachable_changes(repo, &[tip])?.contains(&change))
}

/// Rebuild a target's checkpoint record from the remote branch: every
/// first-parent commit with a `Hacx-Checkpoint: N` trailer. The branch must
/// have been imported already (`import_remote_ref`).
pub fn recover_records(repo: &Repo, git_dir: &Path, remote: &str, forge: Forge, url: &str) -> Result<Vec<Record>> {
    let hidden = format!("refs/hacx/import/{}", remote.trim_start_matches("refs/"));
    let log = git_out(git_dir, &["log", "--first-parent", "--reverse", "--format=%H%x00%P%x00%an <%ae>%x00%at%x00%B%x1e", &hidden])?;
    let mut out = Vec::new();
    for entry in log.split('\x1e') {
        let f: Vec<&str> = entry.trim_start_matches('\n').splitn(5, '\0').collect();
        if f.len() < 5 {
            continue;
        }
        let (sha, parents, by, at, body) = (f[0], f[1], f[2], f[3], f[4]);
        let Some(n) = body.lines().find_map(|l| l.strip_prefix("Hacx-Checkpoint:")).and_then(|v| v.trim().parse::<u64>().ok()) else { continue };
        let Some(change) = hx_for(repo, sha)? else { continue };
        let c = Change::load(repo, change)?;
        let subject = body.lines().next().unwrap_or("");
        let message = subject.split_once(": ").filter(|(h, _)| h.starts_with("Checkpoint ")).map(|(_, m)| m).unwrap_or(subject);
        out.push(Record {
            n,
            change,
            change_id: c.change_id,
            sha: sha.to_string(),
            parent: parents.split(' ').next().filter(|p| !p.is_empty()).map(str::to_string),
            by: by.to_string(),
            at: at.trim().parse().unwrap_or(0),
            message: message.trim().to_string(),
            changes: body.lines().filter(|l| l.starts_with("- ")).count().max(1),
            tag: None,
            web: web_url(url, forge, sha),
        });
    }
    Ok(out)
}

/// Look at the remote without publishing: a hub runs this now and then to
/// notice work that reached GitHub another way.
pub fn check(repo: &Repo, git_dir: &Path, name: &str, auth: &Auth) -> Result<Remote> {
    let book = load(repo, name)?.ok_or_else(|| anyhow!("no checkpoint target {name:?}"))?;
    ensure_git_dir(git_dir)?;
    let tip = repo.read_branch(&book.target.source)?;
    read_remote(repo, git_dir, name, &book, tip, auth)
}

// ---- publishing ----------------------------------------------------------

pub struct Publish<'a> {
    pub name: &'a str,
    pub message: &'a str,
    pub tag: Option<&'a str>,
    /// The publisher, `Name <email>`.
    pub by: &'a str,
    pub dry_run: bool,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome {
    Published {
        record: Record,
        url: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        web: Option<String>,
    },
    /// The remote already has the source branch's tip.
    NothingNew {
        #[serde(skip_serializing_if = "Option::is_none")]
        last: Option<Record>,
    },
    /// Not published: the remote has work to merge first.
    Drift { branch: String, tip: ObjectId, imported: usize },
    /// What would be published.
    DryRun { n: u64, changes: Vec<String>, parent: Option<String>, url: String },
}

/// The hacx changes in `tip`'s history but not in `base`'s, oldest first.
fn changes_between(repo: &Repo, tip: ObjectId, base: Option<ObjectId>) -> Result<Vec<Change>> {
    let mut ids = sync::reachable_changes(repo, &[tip])?;
    if let Some(b) = base {
        for id in sync::reachable_changes(repo, &[b])? {
            ids.remove(&id);
        }
    }
    let mut out = ids.into_iter().map(|id| Change::load(repo, id).map_err(anyhow::Error::from)).collect::<Result<Vec<_>>>()?;
    out.sort_by_key(|c| c.timestamp);
    Ok(out)
}

/// One line per hacx change in `tip` and not in `base`, oldest first: what
/// a checkpoint from `tip` would carry after one made from `base`.
pub fn preview(repo: &Repo, tip: ObjectId, base: Option<ObjectId>) -> Result<Vec<String>> {
    Ok(change_lines(&changes_between(repo, tip, base)?))
}

fn author_name(a: &str) -> &str {
    a.split('<').next().unwrap_or(a).trim()
}

fn change_lines(changes: &[Change]) -> Vec<String> {
    changes.iter().map(|c| format!("{} ({})", c.summary(), author_name(&c.author))).collect()
}

fn compose(n: u64, message: &str, changes: &[Change], tip: &Change) -> String {
    let mut m = format!("Checkpoint {n}: {}\n", message.trim());
    let lines = change_lines(changes);
    if !lines.is_empty() {
        m.push('\n');
        for l in lines.iter().rev().take(40) {
            m.push_str(&format!("- {l}\n"));
        }
        if lines.len() > 40 {
            m.push_str(&format!("- … and {} earlier change(s)\n", lines.len() - 40));
        }
    }
    m.push_str(&format!("\nHacx-Checkpoint: {n}\nHacx-Source: {}\n", tip.change_id));
    m
}

fn split_person(p: &str) -> (String, String) {
    match p.split_once('<') {
        Some((n, e)) => (n.trim().to_string(), e.trim_end_matches('>').trim().to_string()),
        None => (p.trim().to_string(), String::new()),
    }
}

fn commit_tree(git_dir: &Path, tree: &str, parent: Option<&str>, message: &str, by: &str) -> Result<String> {
    let (name, email) = split_person(by);
    let mut c = git(git_dir);
    c.args(["commit-tree", tree]);
    if let Some(p) = parent {
        c.args(["-p", p]);
    }
    c.args(["-F", "-"])
        .env("GIT_AUTHOR_NAME", &name)
        .env("GIT_AUTHOR_EMAIL", &email)
        .env("GIT_COMMITTER_NAME", &name)
        .env("GIT_COMMITTER_EMAIL", &email)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = c.spawn().context("running git commit-tree")?;
    child.stdin.take().unwrap().write_all(message.as_bytes())?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!("git commit-tree: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Publish the target's source branch as the next checkpoint.
pub fn publish(repo: &Repo, git_dir: &Path, opts: &Publish, auth: &Auth) -> Result<Outcome> {
    let name = opts.name;
    let _lock = Lock::take(repo, name)?;
    let mut book = load(repo, name)?.ok_or_else(|| anyhow!("no checkpoint target {name:?}: configure one first"))?;
    let t = book.target.clone();
    let tip = repo.read_branch(&t.source)?.ok_or_else(|| anyhow!("no hacx branch {:?} to publish", t.source))?;
    if let Some(tag) = opts.tag
        && (tag.is_empty() || tag.contains(char::is_whitespace) || tag.starts_with('-'))
    {
        bail!("invalid tag name {tag:?}");
    }
    ensure_git_dir(git_dir)?;
    let url = resolve_url(git_dir, &t.url);
    check_url(&url)?;
    let forge = t.forge.unwrap_or_else(|| Forge::detect(&url));
    let auth = &Auth { forge: auth.forge.or(Some(forge)), ..auth.clone() };

    let (parent_sha, base) = match read_remote(repo, git_dir, name, &book, Some(tip), auth)? {
        Remote::Drift { branch, tip, imported } => return Ok(Outcome::Drift { branch, tip, imported }),
        Remote::Empty => (None, None),
        Remote::Known { sha, change } => (Some(sha), Some(change)),
    };
    let n = book.last().map(|r| r.n + 1).unwrap_or(1);
    let tip_change = Change::load(repo, tip)?;

    if base == Some(tip) {
        // Nothing new; a tag can still go on what is already published.
        if let (Some(tag), Some(sha)) = (opts.tag, &parent_sha)
            && !opts.dry_run
        {
            git_out(git_dir, &["tag", "-f", "-a", tag, sha, "-m", opts.message])?;
            git_auth(git_dir, auth, &["push", "-q", &url, &format!("refs/tags/{tag}:refs/tags/{tag}")])?;
            if let Some(last) = book.records.last_mut()
                && last.sha == *sha
            {
                last.tag = Some(tag.to_string());
                save(repo, name, &book)?;
            }
        }
        return Ok(Outcome::NothingNew { last: book.last().cloned() });
    }

    let changes = changes_between(repo, tip, base)?;
    if opts.dry_run {
        return Ok(Outcome::DryRun { n, changes: change_lines(&changes), parent: parent_sha, url });
    }
    let message = compose(n, opts.message, &changes, &tip_change);
    let exported = export_ref(repo, git_dir, tip, &format!("refs/hacx/export/{}", t.source), &t.source)?.tip;
    let sha = match t.history {
        History::Squash => {
            let tree = git_out(git_dir, &["rev-parse", &format!("{exported}^{{tree}}")])?;
            commit_tree(git_dir, tree.trim(), parent_sha.as_deref(), &message, opts.by)?
        }
        History::Full => {
            if let Some(p) = &parent_sha
                && git_out(git_dir, &["merge-base", "--is-ancestor", p, &exported]).is_err()
            {
                let branch = format!("{}/{}", forge.label(name), t.branch);
                return Ok(Outcome::Drift { branch, tip: base.unwrap_or(tip), imported: 0 });
            }
            exported
        }
    };

    let mut refspecs = vec![format!("{sha}:refs/heads/{}", t.branch)];
    if let Some(tag) = opts.tag {
        git_out(git_dir, &["tag", "-f", "-a", tag, &sha, "-m", opts.message])?;
        refspecs.push(format!("refs/tags/{tag}:refs/tags/{tag}"));
    }
    let mut args = vec!["push", "-q", "--atomic", url.as_str()];
    args.extend(refspecs.iter().map(String::as_str));
    if let Err(e) = git_auth(git_dir, auth, &args) {
        let msg = format!("{e:#}");
        if msg.contains("non-fast-forward") || msg.contains("fetch first") || msg.contains("rejected") {
            bail!("{} {} moved while checkpoint {n} was being published; run it again (nothing was overwritten)", url, t.branch);
        }
        return Err(e.context(format!("pushing checkpoint {n} to {url}")));
    }
    if t.history == History::Squash {
        add_checkpoint_map(repo, tip, &sha)?;
    }
    let (at, _) = change::now();
    let record = Record {
        n,
        change: tip,
        change_id: tip_change.change_id.clone(),
        sha: sha.clone(),
        parent: parent_sha,
        by: opts.by.to_string(),
        at,
        message: opts.message.trim().to_string(),
        changes: changes.len(),
        tag: opts.tag.map(str::to_string),
        web: web_url(&url, forge, &sha),
    };
    book.records.push(record.clone());
    save(repo, name, &book)?;
    let web = record.web.clone();
    Ok(Outcome::Published { record, url, web })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_known_values() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"x-access-token:abc"), "eC1hY2Nlc3MtdG9rZW46YWJj");
    }

    fn web(url: &str) -> Option<String> {
        web_url(url, Forge::detect(url), "abc")
    }

    #[test]
    fn web_urls() {
        assert_eq!(web("https://github.com/o/r.git").as_deref(), Some("https://github.com/o/r/commit/abc"));
        assert_eq!(web("git@github.com:o/r.git").as_deref(), Some("https://github.com/o/r/commit/abc"));
        assert_eq!(web("ssh://git@github.com/o/r").as_deref(), Some("https://github.com/o/r/commit/abc"));
        assert_eq!(web("https://gitlab.com/g/sub/r.git").as_deref(), Some("https://gitlab.com/g/sub/r/-/commit/abc"));
        assert_eq!(web("git@gitlab.acme.io:team/app.git").as_deref(), Some("https://gitlab.acme.io/team/app/-/commit/abc"));
        assert_eq!(web_url("ssh://git@code.acme.io:2222/team/app.git", Forge::Gitlab, "abc").as_deref(), Some("https://code.acme.io/team/app/-/commit/abc"));
        assert_eq!(web("https://example.com/o/r.git"), None);
        assert_eq!(web("C:/repos/r.git"), None);
    }

    #[test]
    fn forges_and_token_users() {
        assert_eq!(Forge::detect("https://github.com/o/r"), Forge::Github);
        assert_eq!(Forge::detect("git@gitlab.com:g/r.git"), Forge::Gitlab);
        assert_eq!(Forge::detect("https://gitlab.acme.io/g/r"), Forge::Gitlab);
        assert_eq!(Forge::detect("https://git.acme.io/g/r"), Forge::Other);
        assert_eq!(Forge::Gitlab.token_user(), "oauth2");
    }

    #[test]
    fn unsafe_urls_are_refused() {
        assert!(check_url("https://github.com/o/r.git").is_ok());
        assert!(check_url("git@gitlab.com:g/r.git").is_ok());
        assert!(check_url("ssh://git@host:2222/g/r.git").is_ok());
        assert!(check_url("C:/repos/r.git").is_ok());
        assert!(check_url("ext::sh -c touch% /tmp/pwned").is_err());
        assert!(check_url("--upload-pack=evil").is_err());
        assert!(check_url("https://user:ghp_secret@github.com/o/r.git").is_err());
        assert!(check_url("http://github.com/o/r.git").is_err());
    }

    #[test]
    fn credentials_are_redacted_from_git_output() {
        assert_eq!(redact("fatal: unable to access 'https://x:tok@github.com/o/r/'"), "fatal: unable to access 'https://***@github.com/o/r/'");
        assert_eq!(redact("https://github.com/o/r"), "https://github.com/o/r");
    }
}
