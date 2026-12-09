//! Bridge between hacx and git, using the `git` executable.
//!
//! Both directions are incremental and SHA-preserving: `.hacx/git/map` records
//! `hacx-id git-sha` pairs, so a commit imported from git is exported back as
//! the *same* git commit, and only changes made in hacx produce new git
//! commits. That lets a hacx repo keep pushing to an existing git remote.
//!
//! hacx-only metadata travels in commit trailers (`Hacx-Change-Id`,
//! `Hacx-Intent`) and is restored on import.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow, bail};
use hx_core::change::{self, Change};
use hx_core::tree::{self, EntryKind, TreeEntry};
use hx_core::{Eol, ObjectId, ObjectKind, Repo, worktree};
use serde::Serialize;

pub mod checkpoint;

const TRAILER_CHANGE: &str = "Hacx-Change-Id: ";
const TRAILER_INTENT: &str = "Hacx-Intent: ";
const TRAILER_MARKS: &str = "Hacx-Marks: ";

fn git(dir: &Path) -> Command {
    let mut c = Command::new("git");
    c.arg("-C").arg(dir);
    c
}

fn git_out(dir: &Path, args: &[&str]) -> Result<String> {
    let out = git(dir).args(args).output().context("running git (is it installed?)")?;
    if !out.status.success() {
        bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8(out.stdout)?)
}

/// When the git working tree and the hacx repo share a folder, keep `.hacx/`
/// out of `git status` via `.git/info/exclude` (local, never committed).
fn exclude_hacx_dir(repo: &Repo, git_dir: &Path) -> Result<()> {
    let same = match (repo.root().canonicalize(), git_dir.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    if !same {
        return Ok(());
    }
    let rel = git_out(git_dir, &["rev-parse", "--git-path", "info/exclude"])?;
    let path = git_dir.join(rel.trim());
    let current = fs::read_to_string(&path).unwrap_or_default();
    if !current.lines().any(|l| l.trim() == "/.hacx/") {
        fs::create_dir_all(path.parent().unwrap())?;
        let sep = if current.is_empty() || current.ends_with('\n') { "" } else { "\n" };
        fs::write(&path, format!("{current}{sep}/.hacx/\n"))?;
    }
    Ok(())
}

// ---- id map -------------------------------------------------------------

struct Map {
    path: PathBuf,
    to_git: HashMap<ObjectId, String>,
    to_hx: HashMap<String, ObjectId>,
}

impl Map {
    fn load(repo: &Repo) -> Result<Map> {
        let path = repo.hacx_dir().join("git").join("map");
        let mut m = Map { path, to_git: HashMap::new(), to_hx: HashMap::new() };
        if let Ok(s) = fs::read_to_string(&m.path) {
            for line in s.lines() {
                if let Some((h, g)) = line.split_once(' ') {
                    let h: ObjectId = h.parse()?;
                    m.to_git.insert(h, g.to_string());
                    m.to_hx.insert(g.to_string(), h);
                }
            }
        }
        // Checkpoint commits (squashed, published elsewhere) stand for the
        // change they were made from: importing one maps to that change. Only
        // this direction: exports keep using each change's own commit.
        if let Ok(s) = fs::read_to_string(checkpoint_map_path(repo)) {
            for line in s.lines() {
                if let Some((h, g)) = line.split_once(' ')
                    && let Ok(h) = h.parse::<ObjectId>()
                {
                    m.to_hx.entry(g.to_string()).or_insert(h);
                }
            }
        }
        Ok(m)
    }

    fn add(&mut self, hx: ObjectId, git: String) {
        self.to_hx.insert(git.clone(), hx);
        self.to_git.insert(hx, git);
    }

    fn save(&self) -> Result<()> {
        fs::create_dir_all(self.path.parent().unwrap())?;
        let mut lines: Vec<String> = self.to_git.iter().map(|(h, g)| format!("{h} {g}")).collect();
        lines.sort();
        let tmp = self.path.with_extension("tmp");
        fs::write(&tmp, lines.join("\n") + "\n")?;
        fs::rename(tmp, &self.path)?;
        Ok(())
    }
}

fn checkpoint_map_path(repo: &Repo) -> PathBuf {
    repo.hacx_dir().join("git").join("checkpoint-map")
}

/// Record that git commit `sha` (a checkpoint) stands for hacx change `id`.
fn add_checkpoint_map(repo: &Repo, id: ObjectId, sha: &str) -> Result<()> {
    let path = checkpoint_map_path(repo);
    fs::create_dir_all(path.parent().unwrap())?;
    let mut f = fs::OpenOptions::new().create(true).append(true).open(&path)?;
    writeln!(f, "{id} {sha}")?;
    Ok(())
}

/// The git commit a hacx change was imported from / exported to.
pub fn git_sha_for(repo: &Repo, id: ObjectId) -> Result<Option<String>> {
    Ok(Map::load(repo)?.to_git.get(&id).cloned())
}

// ---- cat-file --batch ---------------------------------------------------

struct CatFile {
    child: std::process::Child,
    stdin: BufWriter<std::process::ChildStdin>,
    stdout: BufReader<std::process::ChildStdout>,
}

impl CatFile {
    fn spawn(dir: &Path) -> Result<CatFile> {
        let mut child = git(dir).args(["cat-file", "--batch"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
        let stdin = BufWriter::new(child.stdin.take().unwrap());
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Ok(CatFile { child, stdin, stdout })
    }

    fn get(&mut self, sha: &str) -> Result<(String, Vec<u8>)> {
        writeln!(self.stdin, "{sha}")?;
        self.stdin.flush()?;
        let mut header = String::new();
        self.stdout.read_line(&mut header)?;
        let parts: Vec<&str> = header.split_whitespace().collect();
        if parts.len() != 3 {
            bail!("git cat-file: unexpected reply for {sha}: {}", header.trim());
        }
        let size: usize = parts[2].parse()?;
        let mut buf = vec![0; size + 1]; // payload + trailing LF
        self.stdout.read_exact(&mut buf)?;
        buf.pop();
        Ok((parts[1].to_string(), buf))
    }
}

impl Drop for CatFile {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ---- import -------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct ImportStats {
    pub branch: String,
    pub imported: usize,
    pub skipped: usize,
    pub tip: Option<ObjectId>,
    pub eol: Eol,
}

struct GitCommit {
    tree: String,
    author: String,
    timestamp: i64,
    tz_offset: i32,
    message: String,
    change_id: Option<String>,
    intent: Option<String>,
    marks: Vec<String>,
}

fn parse_tz(s: &str) -> i32 {
    let sign = if s.starts_with('-') { -1 } else { 1 };
    let d = s.trim_start_matches(['+', '-']);
    if d.len() != 4 {
        return 0;
    }
    let h: i32 = d[..2].parse().unwrap_or(0);
    let m: i32 = d[2..].parse().unwrap_or(0);
    sign * (h * 60 + m)
}

fn format_tz(min: i32) -> String {
    let sign = if min < 0 { '-' } else { '+' };
    let m = min.abs();
    format!("{sign}{:02}{:02}", m / 60, m % 60)
}

fn parse_commit(raw: &[u8]) -> Result<GitCommit> {
    let text = String::from_utf8_lossy(raw);
    let (headers, body) = text.split_once("\n\n").unwrap_or((&text, ""));
    let mut author = String::new();
    let mut tree = String::new();
    let (mut timestamp, mut tz_offset) = (0, 0);
    for line in headers.lines() {
        if let Some(t) = line.strip_prefix("tree ") {
            tree = t.trim().to_string();
        } else if let Some(rest) = line.strip_prefix("author ") {
            // "Name <email> 1700000000 +0100"
            let mut it = rest.rsplitn(3, ' ');
            let tz = it.next().unwrap_or("+0000");
            let ts = it.next().unwrap_or("0");
            author = it.next().unwrap_or("").to_string();
            timestamp = ts.parse().unwrap_or(0);
            tz_offset = parse_tz(tz);
        }
    }
    // Strip hacx trailers (last paragraph lines) and restore them as fields.
    let mut change_id = None;
    let mut intent = None;
    let mut marks = Vec::new();
    let mut lines: Vec<&str> = body.lines().collect();
    while let Some(last) = lines.last() {
        if let Some(v) = last.strip_prefix(TRAILER_CHANGE) {
            change_id = Some(v.trim().to_string());
        } else if let Some(v) = last.strip_prefix(TRAILER_INTENT) {
            intent = Some(v.trim().to_string());
        } else if let Some(v) = last.strip_prefix(TRAILER_MARKS) {
            marks = v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        } else if !last.trim().is_empty() || (change_id.is_none() && intent.is_none()) {
            break;
        }
        lines.pop();
    }
    let message = if change_id.is_some() || intent.is_some() {
        let mut m = lines.join("\n").trim_end().to_string();
        m.push('\n');
        m
    } else {
        body.to_string()
    };
    Ok(GitCommit { tree, author, timestamp, tz_offset, message, change_id, intent, marks })
}

/// Converts git trees and blobs into hacx objects, once each: a git tree
/// seen before (an unchanged directory) maps straight to its hacx tree.
struct Converter<'r> {
    repo: &'r Repo,
    cat: CatFile,
    eol: Eol,
    hash_len: usize,
    blobs: HashMap<String, ObjectId>,
    trees: HashMap<String, Option<ObjectId>>,
}

impl Converter<'_> {
    fn blob(&mut self, sha: &str) -> Result<ObjectId> {
        if let Some(id) = self.blobs.get(sha) {
            return Ok(*id);
        }
        let (_, data) = self.cat.get(sha)?;
        let id = self.repo.put(ObjectKind::Blob, &worktree::normalize(self.eol, data))?;
        self.blobs.insert(sha.to_string(), id);
        Ok(id)
    }

    /// A git tree as a hacx tree; None when nothing trackable is inside
    /// (hacx, like git, has no empty directories).
    fn tree(&mut self, sha: &str) -> Result<Option<ObjectId>> {
        if let Some(t) = self.trees.get(sha) {
            return Ok(*t);
        }
        let (kind, raw) = self.cat.get(sha)?;
        if kind != "tree" {
            bail!("{sha} is a {kind}, expected tree");
        }
        let bad = || anyhow!("malformed git tree {sha}");
        let mut entries = Vec::new();
        let mut i = 0;
        while i < raw.len() {
            let sp = raw[i..].iter().position(|&b| b == b' ').ok_or_else(bad)? + i;
            let nul = raw[sp..].iter().position(|&b| b == 0).ok_or_else(bad)? + sp;
            let end = nul + 1 + self.hash_len;
            if end > raw.len() {
                return Err(bad());
            }
            let mode = std::str::from_utf8(&raw[i..sp])?.to_string();
            let name = String::from_utf8_lossy(&raw[sp + 1..nul]).into_owned();
            let child: String = raw[nul + 1..end].iter().map(|b| format!("{b:02x}")).collect();
            i = end;
            match mode.as_str() {
                "40000" | "040000" => {
                    if let Some(id) = self.tree(&child)? {
                        entries.push(TreeEntry { name, kind: EntryKind::Dir, id, exec: false });
                    }
                }
                "160000" => {} // submodules are not tracked
                _ => {
                    let id = self.blob(&child)?;
                    entries.push(TreeEntry { name, kind: EntryKind::File, id, exec: mode == "100755" });
                }
            }
        }
        let id = if entries.is_empty() { None } else { Some(tree::write_entries(self.repo, entries)?) };
        self.trees.insert(sha.to_string(), id);
        Ok(id)
    }
}

/// Progress callback: (commits converted, commits to convert).
pub type Progress<'a> = &'a mut dyn FnMut(usize, usize);

/// Match git's checkout line endings so a fresh import shows a clean
/// status, and keep `.hacx/` out of `git status`.
pub fn prepare(repo: &mut Repo, git_dir: &Path) -> Result<()> {
    let autocrlf = git_out(git_dir, &["config", "--get", "core.autocrlf"]).unwrap_or_default();
    if matches!(autocrlf.trim(), "true" | "input") && repo.config().eol != Eol::Lf {
        let mut cfg = repo.config().clone();
        cfg.eol = Eol::Lf;
        repo.save_config(cfg)?;
    }
    exclude_hacx_dir(repo, git_dir)
}

/// The hacx change a git commit was imported as / exported from.
pub fn hx_for(repo: &Repo, sha: &str) -> Result<Option<ObjectId>> {
    Ok(Map::load(repo)?.to_hx.get(sha).copied())
}

#[derive(Debug, Serialize)]
pub struct RevImport {
    pub tip: Option<ObjectId>,
    pub imported: usize,
    pub skipped: usize,
}

/// Import the history behind git revision `rev` (commits already in the
/// map are skipped without being listed again). Does not move any branch.
pub fn import_rev(repo: &Repo, git_dir: &Path, rev: &str, progress: Progress) -> Result<RevImport> {
    let mut map = Map::load(repo)?;
    if let Some(&id) = git_out(git_dir, &["rev-parse", "-q", "--verify", &format!("{rev}^{{commit}}")])
        .ok()
        .and_then(|s| map.to_hx.get(s.trim()))
    {
        return Ok(RevImport { tip: Some(id), imported: 0, skipped: 1 });
    }
    // List only commits not imported yet: stop at the git side of every
    // hacx branch we know about.
    let known: Vec<String> = repo
        .branches()?
        .into_iter()
        .filter_map(|(_, id)| map.to_git.get(&id).cloned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut args = vec!["rev-list", "--reverse", "--topo-order", "--parents", rev];
    if !known.is_empty() {
        args.push("--not");
        args.extend(known.iter().map(String::as_str));
    }
    let list = match git_out(git_dir, &args) {
        Ok(l) => l,
        // A known sha git no longer has: list everything instead.
        Err(_) => git_out(git_dir, &["rev-list", "--reverse", "--topo-order", "--parents", rev])?,
    };
    let lines: Vec<&str> = list.lines().filter(|l| !l.is_empty()).collect();
    let total = lines.len();
    let hash_len = match git_out(git_dir, &["rev-parse", "--show-object-format"]).unwrap_or_default().trim() {
        "sha256" => 32,
        _ => 20,
    };
    let mut conv = Converter { repo, cat: CatFile::spawn(git_dir)?, eol: repo.config().eol, hash_len, blobs: HashMap::new(), trees: HashMap::new() };
    let (mut imported, mut skipped) = (0, 0);
    let mut tip = None;
    for (n, line) in lines.iter().enumerate() {
        let mut shas = line.split_whitespace();
        let sha = shas.next().ok_or_else(|| anyhow!("empty rev-list line"))?.to_string();
        let parents: Vec<String> = shas.map(str::to_string).collect();
        if let Some(&id) = map.to_hx.get(&sha) {
            skipped += 1;
            tip = Some(id);
            continue;
        }
        let (kind, raw) = conv.cat.get(&sha)?;
        if kind != "commit" {
            bail!("{sha} is a {kind}, expected commit");
        }
        let gc = parse_commit(&raw)?;
        let tree_id = match conv.tree(&gc.tree)? {
            Some(id) => id,
            None => tree::write_entries(repo, Vec::new())?,
        };
        let parent_ids = parents
            .iter()
            .map(|p| map.to_hx.get(p).copied().ok_or_else(|| anyhow!("parent {p} of {sha} not imported (shallow clone?)")))
            .collect::<Result<Vec<_>>>()?;
        let change_id = gc.change_id.unwrap_or_else(|| {
            // Deterministic: re-importing the same git commit gives the same id.
            let bytes: Vec<u8> = (0..16).map(|i| u8::from_str_radix(&sha[i * 2..i * 2 + 2], 16).unwrap_or(0)).collect();
            change::encode_change_id(&bytes)
        });
        let c = Change {
            change_id,
            parents: parent_ids,
            tree: tree_id,
            author: gc.author,
            timestamp: gc.timestamp,
            tz_offset: gc.tz_offset,
            message: gc.message,
            intent: gc.intent,
            marks: gc.marks,
        };
        let id = c.store(repo)?;
        map.add(id, sha);
        imported += 1;
        tip = Some(id);
        progress(n + 1, total);
        // Save now and then so an interrupted import resumes where it was.
        if imported % 250 == 0 {
            map.save()?;
        }
    }
    map.save()?;
    if tip.is_none() {
        // Nothing new was listed: the tip itself is already known.
        let sha = git_out(git_dir, &["rev-parse", &format!("{rev}^{{commit}}")])?;
        tip = map.to_hx.get(sha.trim()).copied();
    }
    Ok(RevImport { tip, imported, skipped })
}

/// Import `git_branch` of the git repository at `git_dir` into hacx branch
/// `into`. Already-imported commits are skipped.
pub fn import(repo: &mut Repo, git_dir: &Path, git_branch: &str, into: &str) -> Result<ImportStats> {
    prepare(repo, git_dir)?;
    let r = import_rev(repo, git_dir, git_branch, &mut |_, _| {})?;
    if let Some(t) = r.tip {
        repo.write_branch(into, t)?;
    }
    Ok(ImportStats { branch: into.to_string(), imported: r.imported, skipped: r.skipped, tip: r.tip, eol: repo.config().eol })
}

// ---- following git ------------------------------------------------------

/// The folder holding `.git` (a directory, or a file for worktrees) at or
/// above `start`.
pub fn git_root(start: &Path) -> Option<PathBuf> {
    start.ancestors().find(|d| d.join(".git").exists()).map(Path::to_path_buf)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GitHead {
    /// Checked-out branch; None when detached.
    pub branch: Option<String>,
    /// Commit HEAD points at; None in a repository without commits.
    pub sha: Option<String>,
}

fn packed_ref(dotgit: &Path, name: &str) -> Option<String> {
    let s = fs::read_to_string(dotgit.join("packed-refs")).ok()?;
    s.lines().filter(|l| !l.starts_with('#') && !l.starts_with('^')).find_map(|l| {
        let (sha, r) = l.split_once(' ')?;
        (r.trim() == name).then(|| sha.to_string())
    })
}

/// Where git's HEAD is, read from `.git` directly when possible (this runs
/// before every hx command, so it avoids starting git).
pub fn git_head(work: &Path) -> Result<GitHead> {
    let dotgit = work.join(".git");
    if dotgit.is_dir() {
        let head = fs::read_to_string(dotgit.join("HEAD")).context("reading .git/HEAD")?;
        let head = head.trim();
        if let Some(r) = head.strip_prefix("ref: ") {
            let sha = fs::read_to_string(dotgit.join(r))
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .or_else(|| packed_ref(&dotgit, r));
            return Ok(GitHead { branch: r.strip_prefix("refs/heads/").map(str::to_string), sha });
        }
        return Ok(GitHead { branch: None, sha: Some(head.to_string()) });
    }
    let branch = git_out(work, &["symbolic-ref", "--short", "-q", "HEAD"]).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let sha = git_out(work, &["rev-parse", "-q", "--verify", "HEAD"]).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    Ok(GitHead { branch, sha })
}

// ---- export -------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct ExportStats {
    pub branch: String,
    pub exported: usize,
    pub tip: String,
    /// True when git's index was refreshed because the exported branch is
    /// checked out in the target.
    pub index_synced: bool,
}

fn git_author(a: &str) -> String {
    if a.contains('<') && a.trim_end().ends_with('>') { a.trim().to_string() } else { format!("{} <>", a.trim()) }
}

/// Export hacx change `tip` (and any ancestors git doesn't have yet) to
/// `refs/heads/<git_branch>` in the git repository at `git_dir`.
pub fn export(repo: &Repo, git_dir: &Path, tip: ObjectId, git_branch: &str) -> Result<ExportStats> {
    if !git_dir.join(".git").exists() && git_out(git_dir, &["rev-parse", "--git-dir"]).is_err() {
        fs::create_dir_all(git_dir)?;
        git_out(git_dir, &["init", "-q", "-b", git_branch])?;
    }
    export_ref(repo, git_dir, tip, &format!("refs/heads/{git_branch}"), git_branch)
}

/// Like [`export`], to any ref (e.g. a hidden `refs/hacx/...` one) of an
/// existing git repository, bare or not.
fn export_ref(repo: &Repo, git_dir: &Path, tip: ObjectId, reference: &str, git_branch: &str) -> Result<ExportStats> {
    exclude_hacx_dir(repo, git_dir)?;
    let mut map = Map::load(repo)?;
    // Mapped shas may come from a different git repo; only trust ones that exist here.
    let exists = |sha: &str| git_out(git_dir, &["cat-file", "-e", &format!("{sha}^{{commit}}")]).is_ok();

    // Collect changes git doesn't have, stopping at mapped ancestors.
    let mut todo: Vec<ObjectId> = vec![tip];
    let mut new: HashMap<ObjectId, Change> = HashMap::new();
    let mut known: HashSet<ObjectId> = HashSet::new();
    while let Some(id) = todo.pop() {
        if new.contains_key(&id) || known.contains(&id) {
            continue;
        }
        if map.to_git.get(&id).is_some_and(|s| exists(s)) {
            known.insert(id);
            continue;
        }
        let c = Change::load(repo, id)?;
        todo.extend(c.parents.iter().copied());
        new.insert(id, c);
    }

    let reference = reference.to_string();
    // Absolute: git runs in `git_dir`, which a relative path would resolve against.
    let marks_file = std::path::absolute(repo.hacx_dir().join("git").join("export-marks"))?;
    fs::create_dir_all(marks_file.parent().unwrap())?;
    let mut child = git(git_dir)
        .args(["fast-import", "--quiet", "--force", "--done"])
        .arg(format!("--export-marks={}", marks_file.display()))
        .stdin(Stdio::piped())
        .spawn()?;
    let mut w = BufWriter::new(child.stdin.take().unwrap());

    // Parents-first order.
    let order = topo_parents_first(&new);
    let mut marks: HashMap<ObjectId, usize> = HashMap::new();
    let mut blob_marks: HashMap<ObjectId, usize> = HashMap::new();
    let mut next_mark = 1usize;
    for id in &order {
        let c = &new[id];
        let flat = tree::read_flat(repo, c.tree)?;
        for f in flat.values() {
            if let std::collections::hash_map::Entry::Vacant(e) = blob_marks.entry(f.id) {
                let data = repo.get_kind(f.id, ObjectKind::Blob)?;
                write!(w, "blob\nmark :{next_mark}\ndata {}\n", data.len())?;
                w.write_all(&data)?;
                w.write_all(b"\n")?;
                e.insert(next_mark);
                next_mark += 1;
            }
        }
        let mut msg = c.message.trim_end().to_string();
        msg.push_str(&format!("\n\n{TRAILER_CHANGE}{}\n", c.change_id));
        if let Some(i) = &c.intent {
            msg.push_str(&format!("{TRAILER_INTENT}{}\n", i.replace('\n', " ")));
        }
        if !c.marks.is_empty() {
            msg.push_str(&format!("{TRAILER_MARKS}{}\n", c.marks.join(",")));
        }
        let who = format!("{} {} {}", git_author(&c.author), c.timestamp, format_tz(c.tz_offset));
        if c.parents.is_empty() {
            writeln!(w, "reset {reference}")?;
        }
        write!(w, "commit {reference}\nmark :{next_mark}\nauthor {who}\ncommitter {who}\ndata {}\n{msg}", msg.len())?;
        for (i, p) in c.parents.iter().enumerate() {
            let kw = if i == 0 { "from" } else { "merge" };
            match marks.get(p) {
                Some(m) => writeln!(w, "{kw} :{m}")?,
                None => writeln!(w, "{kw} {}", map.to_git[p])?,
            }
        }
        writeln!(w, "deleteall")?;
        for (path, f) in &flat {
            let mode = if f.exec { "100755" } else { "100644" };
            writeln!(w, "M {mode} :{} {}", blob_marks[&f.id], quote_path(path))?;
        }
        writeln!(w)?;
        marks.insert(*id, next_mark);
        next_mark += 1;
    }
    if new.is_empty() {
        // Tip already in git: just move the branch.
        write!(w, "reset {reference}\nfrom {}\n\n", map.to_git[&tip])?;
    }
    writeln!(w, "done")?;
    w.flush()?;
    drop(w);
    if !child.wait()?.success() {
        bail!("git fast-import failed");
    }

    // Record new git shas.
    if let Ok(s) = fs::read_to_string(&marks_file) {
        let by_mark: HashMap<usize, ObjectId> = marks.iter().map(|(id, m)| (*m, *id)).collect();
        for line in s.lines() {
            if let Some((m, sha)) = line.split_once(' ')
                && let Some(id) = m.trim_start_matches(':').parse().ok().and_then(|m: usize| by_mark.get(&m)) {
                    map.add(*id, sha.to_string());
                }
        }
        let _ = fs::remove_file(&marks_file);
    }
    map.save()?;

    // If that branch is checked out, move git's index to it so `git status`
    // isn't confused. Working files are not touched.
    let current = git_out(git_dir, &["symbolic-ref", "-q", "HEAD"]).unwrap_or_default();
    let index_synced = current.trim() == reference;
    if index_synced {
        git_out(git_dir, &["read-tree", "HEAD"])?;
    }

    let tip_sha = map.to_git.get(&tip).cloned().ok_or_else(|| anyhow!("export did not produce a commit for tip"))?;
    Ok(ExportStats { branch: git_branch.to_string(), exported: new.len(), tip: tip_sha, index_synced })
}

fn quote_path(p: &str) -> String {
    if p.contains(['"', '\n', '\\']) || p.starts_with(' ') {
        format!("\"{}\"", p.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n"))
    } else {
        p.to_string()
    }
}

fn topo_parents_first(new: &HashMap<ObjectId, Change>) -> Vec<ObjectId> {
    let mut pending: HashMap<ObjectId, usize> =
        new.iter().map(|(id, c)| (*id, c.parents.iter().filter(|p| new.contains_key(p)).count())).collect();
    let mut children: HashMap<ObjectId, Vec<ObjectId>> = HashMap::new();
    for (id, c) in new {
        for p in &c.parents {
            if new.contains_key(p) {
                children.entry(*p).or_default().push(*id);
            }
        }
    }
    // Deterministic: among ready changes, oldest timestamp first.
    let mut ready: BTreeSet<(i64, ObjectId)> =
        pending.iter().filter(|(_, n)| **n == 0).map(|(id, _)| (new[id].timestamp, *id)).collect();
    let mut out = Vec::with_capacity(new.len());
    while let Some((_, id)) = ready.pop_first() {
        out.push(id);
        for ch in children.get(&id).into_iter().flatten() {
            let n = pending.get_mut(ch).unwrap();
            *n -= 1;
            if *n == 0 {
                ready.insert((new[ch].timestamp, *ch));
            }
        }
    }
    out
}

/// Point git tag `name` at the commit exported for `target` (annotated when
/// `message` is given). Returns the git sha, or None when `target` has not
/// been exported yet.
pub fn export_tag(repo: &Repo, git_dir: &Path, name: &str, target: ObjectId, message: Option<&str>) -> Result<Option<String>> {
    let Some(sha) = git_sha_for(repo, target)? else { return Ok(None) };
    if git_out(git_dir, &["cat-file", "-e", &format!("{sha}^{{commit}}")]).is_err() {
        return Ok(None);
    }
    match message {
        Some(m) => git_out(git_dir, &["tag", "-f", "-a", name, &sha, "-m", m])?,
        None => git_out(git_dir, &["tag", "-f", name, &sha])?,
    };
    Ok(Some(sha))
}

/// A git tag whose commit has been imported into hacx.
#[derive(Debug, Clone, Serialize)]
pub struct GitTag {
    pub name: String,
    pub target: ObjectId,
    /// Annotated tags carry a message; lightweight ones don't.
    pub message: Option<String>,
}

/// The git repository's tags that point (after peeling) at imported commits.
/// Tags on commits hacx hasn't imported are left out.
pub fn git_tags(repo: &Repo, git_dir: &Path) -> Result<Vec<GitTag>> {
    let map = Map::load(repo)?;
    // One line per tag; ref names can't contain NUL or newlines.
    let fmt = "--format=%(refname)%00%(objecttype)%00%(objectname)%00%(*objectname)";
    let out = git_out(git_dir, &["for-each-ref", fmt, "refs/tags"])?;
    let mut tags = Vec::new();
    for line in out.lines() {
        let f: Vec<&str> = line.split('\0').collect();
        if f.len() < 4 {
            continue;
        }
        let annotated = f[1] == "tag";
        let sha = if annotated { f[3] } else { f[2] };
        let Some(&target) = map.to_hx.get(sha) else { continue };
        let message = if annotated {
            let m = git_out(git_dir, &["for-each-ref", "--format=%(contents)", f[0]])?;
            Some(m.trim().to_string()).filter(|m| !m.is_empty())
        } else {
            None
        };
        let name = f[0].strip_prefix("refs/tags/").unwrap_or(f[0]).to_string();
        tags.push(GitTag { name, target, message });
    }
    Ok(tags)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tz_roundtrip() {
        for s in ["+0000", "-0300", "+0530"] {
            assert_eq!(format_tz(parse_tz(s)), s);
        }
    }

    #[test]
    fn trailers_restored() {
        let raw = b"tree x\nauthor A <a@b> 100 +0000\ncommitter A <a@b> 100 +0000\n\nfix parser\n\nbody\n\nHacx-Change-Id: kkll\nHacx-Intent: speed\n";
        let c = parse_commit(raw).unwrap();
        assert_eq!(c.change_id.as_deref(), Some("kkll"));
        assert_eq!(c.intent.as_deref(), Some("speed"));
        assert_eq!(c.message, "fix parser\n\nbody\n");
        assert_eq!(c.author, "A <a@b>");
    }
}
