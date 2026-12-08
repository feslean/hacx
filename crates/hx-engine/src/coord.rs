//! Agent coordination: identity, leases and context marks.
//!
//! **Leases** are soft locks on `path` or `path::Symbol`, stored one file per
//! target in `.hacx/leases/`. A lease on a file or a type covers everything
//! inside it. They expire on their own (TTL), so a crashed agent never holds
//! a lock forever. Committing over someone else's lease warns or blocks,
//! depending on `config.leases`. Claims and releases run under a lock file
//! (`.hacx/leases/.lock`), so two overlapping claims can't both succeed.
//!
//! **Presence**: every hx command run with an agent identity (`HX_AGENT`,
//! `--agent`, MCP) refreshes `.hacx/presence/<agent>.json`, so the daemon can
//! attribute live edits in a workspace to the agent working there.
//!
//! **Marks** are checkpoints an agent leaves for its future self (or the next
//! agent): a summary, the next step, open questions, plus the files and
//! symbols in flight, captured automatically. `resume` renders the latest
//! ones as a compact context block.

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use hx_core::change::{self, Change};
use hx_core::repo::write_atomic;
use hx_core::{ObjectId, Repo, worktree};
use serde::{Deserialize, Serialize};

use crate::{FileReport, Side, flat_at, report};

/// Who is acting: `HX_AGENT`, else the lane's agent, else the author.
pub fn agent(repo: &Repo) -> String {
    if let Ok(a) = std::env::var("HX_AGENT")
        && !a.trim().is_empty() {
            return a.trim().to_string();
        }
    if let Some(l) = repo.lane().and_then(|n| crate::lane::load(repo, n).ok())
        && let Some(a) = l.agent {
            return a;
        }
    crate::resolve_author(repo, None)
}

fn now() -> i64 {
    change::now().0
}

// ---- targets -------------------------------------------------------------

/// Split `path::Sym::nested` into (`path`, Some(`Sym::nested`)).
pub fn split_target(t: &str) -> (&str, Option<&str>) {
    match t.split_once("::") {
        Some((p, s)) if !s.is_empty() => (p, Some(s)),
        _ => (t.trim_end_matches("::"), None),
    }
}

/// Whether target `a` covers `b` (same, or `b` nested inside `a`: a symbol in
/// a file, a member of a symbol, or anything under a folder).
pub fn covers(a: &str, b: &str) -> bool {
    let a = a.trim_end_matches('/');
    a == b || (b.len() > a.len() && b.starts_with(a) && (b[a.len()..].starts_with("::") || (!a.contains("::") && b[a.len()..].starts_with('/'))))
}

pub fn overlaps(a: &str, b: &str) -> bool {
    covers(a, b) || covers(b, a)
}

/// Normalize a user-supplied target: repo-relative path, and a symbol name
/// resolved to its qualified form (a bare `parse` becomes `Parser::parse`
/// when that is the only match).
pub fn resolve_target(repo: &Repo, raw: &str) -> Result<String> {
    let (p, sym) = split_target(raw);
    let path = crate::repo_rel(repo, p)?;
    let exists = repo.root().join(&path).exists()
        || match repo.head()?.id {
            Some(id) => hx_core::tree::lookup(repo, Change::load(repo, id)?.tree, &path)?.is_some(),
            None => false,
        };
    if !exists {
        bail!("no file {path} (targets are `path` or `path::Symbol`)");
    }
    let Some(sym) = sym else { return Ok(path) };
    let data = match worktree::read_file(repo, &path) {
        Ok(d) => d,
        Err(_) => return Ok(format!("{path}::{sym}")), // file not written yet: take it as given
    };
    let Some(syms) = hx_symbols::extract(&path, &data) else { return Ok(format!("{path}::{sym}")) };
    if syms.iter().any(|s| s.path == sym) {
        return Ok(format!("{path}::{sym}"));
    }
    let hits: Vec<_> = syms.iter().filter(|s| crate::symbol_matches(&s.path, sym)).map(|s| s.path.clone()).collect();
    match hits.as_slice() {
        [one] => Ok(format!("{path}::{one}")),
        [] => bail!("no symbol {sym} in {path}"),
        many => bail!("{sym} is ambiguous in {path}: {}", many.join(", ")),
    }
}

/// Targets touched by a set of file reports: `path::Sym` per changed
/// symbol, or the bare path when symbols are unknown.
pub fn touched(files: &[FileReport]) -> Vec<String> {
    let mut out = Vec::new();
    for f in files {
        match &f.symbols {
            Some(s) if !s.is_empty() => out.extend(s.iter().map(|s| format!("{}::{}", f.path, s.path))),
            _ => out.push(f.path.clone()),
        }
    }
    out
}

// ---- leases ----------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lease {
    pub target: String,
    pub holder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Unix seconds.
    pub created: i64,
    pub expires: i64,
}

impl Lease {
    pub fn remaining(&self) -> i64 {
        (self.expires - now()).max(0)
    }
}

fn lease_dir(repo: &Repo) -> PathBuf {
    repo.hacx_dir().join("leases")
}

/// Exclusive lock over the lease directory, released on drop. A lock older
/// than 10 s is stale (its holder died) and is taken over.
struct LeaseLock(PathBuf);

impl LeaseLock {
    fn take(repo: &Repo) -> Result<LeaseLock> {
        let dir = lease_dir(repo);
        fs::create_dir_all(&dir)?;
        let path = dir.join(".lock");
        for _ in 0..500 {
            match fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(_) => return Ok(LeaseLock(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let stale = fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age.as_secs() >= 10);
                    if stale {
                        let _ = fs::remove_file(&path);
                        continue;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(e) => return Err(e.into()),
            }
        }
        bail!("lease lock {} is busy", path.display())
    }
}

impl Drop for LeaseLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn lease_file(repo: &Repo, target: &str) -> PathBuf {
    lease_dir(repo).join(format!("{}.json", &blake3::hash(target.as_bytes()).to_hex()[..24]))
}

/// Live leases, oldest first. Expired lease files are removed.
pub fn leases(repo: &Repo) -> Result<Vec<Lease>> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(lease_dir(repo)) else { return Ok(out) };
    let t = now();
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().is_none_or(|x| x != "json") {
            continue;
        }
        match fs::read(&p).ok().and_then(|b| serde_json::from_slice::<Lease>(&b).ok()) {
            Some(l) if l.expires > t => out.push(l),
            Some(_) => {
                let _ = fs::remove_file(&p);
            }
            None => {} // being written, or foreign file
        }
    }
    out.sort_by(|a, b| a.created.cmp(&b.created).then(a.target.cmp(&b.target)));
    Ok(out)
}

#[derive(Debug, Serialize)]
pub struct ClaimOut {
    pub lease: Lease,
    /// Leases of others overlapping this one (only non-empty with `force`).
    pub overridden: Vec<Lease>,
    pub renewed: bool,
}

#[derive(Debug, thiserror::Error)]
#[error("{target} overlaps lease(s) held by others: {}", .held.iter().map(|l| format!("{} ({}, {} left)", l.target, l.holder, crate::format_age(l.remaining()))).collect::<Vec<_>>().join(", "))]
pub struct LeaseConflict {
    pub target: String,
    pub held: Vec<Lease>,
}

/// Claim `target` for `holder` for `ttl` seconds. Renews an existing lease
/// of the same holder. Fails on overlap with other holders unless `force`.
pub fn claim(repo: &Repo, target: &str, holder: &str, ttl: i64, note: Option<String>, force: bool) -> Result<ClaimOut> {
    let _lock = LeaseLock::take(repo)?;
    let ls = leases(repo)?;
    let others: Vec<Lease> = ls.iter().filter(|l| l.holder != holder && overlaps(&l.target, target)).cloned().collect();
    if !others.is_empty() && !force {
        return Err(LeaseConflict { target: target.to_string(), held: others }.into());
    }
    let mine = ls.iter().find(|l| l.holder == holder && l.target == target);
    let t = now();
    let lease = Lease {
        target: target.to_string(),
        holder: holder.to_string(),
        lane: repo.lane().map(str::to_string),
        note: note.or_else(|| mine.and_then(|m| m.note.clone())),
        created: mine.map_or(t, |m| m.created),
        expires: t + ttl.max(1),
    };
    let path = lease_file(repo, target);
    let bytes = serde_json::to_vec_pretty(&lease)?;
    // Exclusive create closes the race between two claims of the same target;
    // an existing file is ours, expired, or overridden by `force`.
    fs::create_dir_all(lease_dir(repo))?;
    match fs::OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(mut f) => {
            use std::io::Write;
            f.write_all(&bytes)?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let cur: Option<Lease> = fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok());
            if let Some(c) = cur.filter(|c| c.holder != holder && c.expires > t && !force) {
                return Err(LeaseConflict { target: target.to_string(), held: vec![c] }.into());
            }
            write_atomic(&path, &bytes)?;
        }
        Err(e) => return Err(e.into()),
    }
    if force {
        for o in &others {
            let _ = fs::remove_file(lease_file(repo, &o.target));
        }
    }
    Ok(ClaimOut { lease, overridden: if force { others } else { Vec::new() }, renewed: mine.is_some() })
}

/// Release one target (or, with `None`, all of `holder`'s leases). Returns
/// the released leases. Releasing another holder's lease needs `force`.
pub fn release(repo: &Repo, target: Option<&str>, holder: &str, force: bool) -> Result<Vec<Lease>> {
    let _lock = LeaseLock::take(repo)?;
    let mut out = Vec::new();
    for l in leases(repo)? {
        let hit = match target {
            Some(t) => l.target == t,
            None => l.holder == holder,
        };
        if !hit {
            continue;
        }
        if l.holder != holder && !force {
            bail!("{} is held by {} (use --force to break it)", l.target, l.holder);
        }
        fs::remove_file(lease_file(repo, &l.target)).with_context(|| format!("releasing {}", l.target))?;
        out.push(l);
    }
    Ok(out)
}

/// Other holders' leases overlapping any of `targets`: (touched target, lease).
pub fn lease_conflicts(repo: &Repo, holder: &str, targets: &[String]) -> Result<Vec<(String, Lease)>> {
    let ls = leases(repo)?;
    let mut out = Vec::new();
    for t in targets {
        for l in ls.iter().filter(|l| l.holder != holder && overlaps(&l.target, t)) {
            out.push((t.clone(), l.clone()));
        }
    }
    Ok(out)
}

// ---- presence --------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Presence {
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane: Option<String>,
    /// Workspace root the agent works in.
    pub workspace: String,
    /// Last hx command it ran.
    pub command: String,
    pub seen: i64,
}

fn presence_dir(repo: &Repo) -> PathBuf {
    repo.hacx_dir().join("presence")
}

fn workspace_key(repo: &Repo) -> String {
    crate::display_path(repo.root().to_path_buf()).to_string_lossy().replace('\\', "/")
}

/// Record that `agent` is active in this workspace (best effort).
pub fn touch_presence(repo: &Repo, agent: &str, command: &str) -> Result<()> {
    let p = Presence {
        agent: agent.to_string(),
        lane: repo.lane().map(str::to_string),
        workspace: workspace_key(repo),
        command: command.to_string(),
        seen: now(),
    };
    let name = format!("{}.json", &blake3::hash(format!("{}\0{}", p.agent, p.workspace).as_bytes()).to_hex()[..24]);
    write_atomic(&presence_dir(repo).join(name), &serde_json::to_vec_pretty(&p)?)?;
    Ok(())
}

/// Agents seen within `within` seconds, newest first.
pub fn presences(repo: &Repo, within: i64) -> Vec<Presence> {
    let t = now();
    let mut out: Vec<Presence> = fs::read_dir(presence_dir(repo))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| fs::read(e.path()).ok().and_then(|b| serde_json::from_slice::<Presence>(&b).ok()))
        .filter(|p| t - p.seen <= within)
        .collect();
    out.sort_by_key(|p| std::cmp::Reverse(p.seen));
    out
}

/// Who most likely made a live edit touching `targets` in this workspace:
/// an agent present here holding a lease over it, else the one agent active
/// here in the last two minutes. None: unknown (often a human).
pub fn attribute(repo: &Repo, targets: &[String]) -> Option<String> {
    let ws = workspace_key(repo);
    let here: Vec<Presence> = presences(repo, 600).into_iter().filter(|p| p.workspace == ws).collect();
    if let Ok(ls) = leases(repo) {
        for l in &ls {
            if here.iter().any(|p| p.agent == l.holder) && targets.iter().any(|t| overlaps(&l.target, t)) {
                return Some(l.holder.clone());
            }
        }
    }
    let t = now();
    let recent: Vec<&Presence> = here.iter().filter(|p| t - p.seen <= 120).collect();
    match recent.as_slice() {
        [one] => Some(one.agent.clone()),
        _ => None,
    }
}

/// Parse `90s`, `10m`, `2h`, `1d` or plain seconds.
pub fn parse_duration(s: &str) -> Result<i64> {
    let s = s.trim();
    let (num, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    let n: i64 = num.parse().with_context(|| format!("bad duration {s:?}"))?;
    let mul = match unit {
        "" | "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        _ => bail!("bad duration unit in {s:?} (use s, m, h or d)"),
    };
    Ok(n * mul)
}

// ---- marks -----------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Mark {
    pub id: String,
    pub agent: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Change the working copy was based on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<ObjectId>,
    pub created: i64,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<String>,
    /// Uncommitted files at mark time (`M path`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Uncommitted symbol changes at mark time (`~ path::Sym`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbols: Vec<String>,
}

fn mark_dir(repo: &Repo) -> PathBuf {
    repo.hacx_dir().join("marks")
}

/// Working-copy changes vs HEAD as (files, symbols) lines.
fn in_flight(repo: &Repo) -> Result<(Vec<String>, Vec<String>, Vec<FileReport>)> {
    let base = flat_at(repo, repo.head()?.id)?;
    let work = worktree::scan(repo, false)?;
    let reports = report(repo, &Side::Tree(&base), &Side::Work(&work), true)?;
    let files = reports.iter().map(|f| format!("{} {}", f.status.letter(), f.path)).collect();
    let mut syms = Vec::new();
    for f in &reports {
        for s in f.symbols.iter().flatten() {
            syms.push(format!("{} {}::{}", s.status.sigil(), f.path, s.path));
        }
    }
    Ok((files, syms, reports))
}

pub fn mark(repo: &Repo, summary: String, next: Option<String>, questions: Vec<String>) -> Result<Mark> {
    if summary.trim().is_empty() {
        bail!("a mark needs a summary");
    }
    let head = repo.head()?;
    let (files, symbols, _) = in_flight(repo)?;
    let created = now();
    let m = Mark {
        id: change::new_change_id()[..12].to_string(),
        agent: agent(repo),
        lane: repo.lane().map(str::to_string),
        branch: head.branch,
        head: head.id,
        created,
        summary,
        next,
        questions,
        files,
        symbols,
    };
    write_atomic(&mark_dir(repo).join(format!("{created:012}-{}.json", m.id)), &serde_json::to_vec_pretty(&m)?)?;
    Ok(m)
}

/// Marks newest first, optionally filtered by agent and/or lane.
pub fn marks(repo: &Repo, agent: Option<&str>, lane: Option<Option<&str>>) -> Result<Vec<Mark>> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(mark_dir(repo)) else { return Ok(out) };
    for e in rd.flatten() {
        if let Some(m) = fs::read(e.path()).ok().and_then(|b| serde_json::from_slice::<Mark>(&b).ok()) {
            if agent.is_some_and(|a| a != m.agent) || lane.is_some_and(|l| l != m.lane.as_deref()) {
                continue;
            }
            out.push(m);
        }
    }
    out.sort_by(|a, b| b.created.cmp(&a.created).then(b.id.cmp(&a.id)));
    Ok(out)
}

pub fn drop_mark(repo: &Repo, id: &str) -> Result<Mark> {
    let rd = fs::read_dir(mark_dir(repo)).context("no marks")?;
    let hits: Vec<_> = rd.flatten().filter(|e| e.file_name().to_string_lossy().split_once('-').is_some_and(|(_, r)| r.starts_with(id))).collect();
    match hits.as_slice() {
        [one] => {
            let m: Mark = serde_json::from_slice(&fs::read(one.path())?)?;
            fs::remove_file(one.path())?;
            Ok(m)
        }
        [] => bail!("no mark {id}"),
        _ => bail!("mark prefix {id} is ambiguous"),
    }
}

/// The context behind a change: the marks it recorded, or (for changes made
/// before marks were stored) marks written on top of its parent before it.
pub fn marks_for_change(repo: &Repo, c: &Change) -> Result<Vec<Mark>> {
    let all = marks(repo, None, None)?;
    if !c.marks.is_empty() {
        return Ok(all.into_iter().filter(|m| c.marks.contains(&m.id)).collect());
    }
    let parent = c.parents.first().copied();
    Ok(all.into_iter().filter(|m| m.head == parent && m.created <= c.timestamp + 5).collect())
}

// ---- resume ----------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct Resume {
    pub agent: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lane: Option<crate::lane::LaneStatus>,
    pub branch: Option<String>,
    pub head: Option<ObjectId>,
    pub head_summary: Option<String>,
    pub marks: Vec<Mark>,
    /// Uncommitted changes now.
    pub files: Vec<String>,
    pub symbols: Vec<String>,
    pub my_leases: Vec<Lease>,
    /// Other holders' leases overlapping what is in flight here.
    pub contested: Vec<(String, Lease)>,
}

/// Everything a fresh session needs to pick up where `agent` left off.
pub fn resume(repo: &Repo, who: Option<&str>, limit: usize) -> Result<Resume> {
    let me = who.map(str::to_string).unwrap_or_else(|| agent(repo));
    let head = repo.head()?;
    let head_summary = match head.id {
        Some(id) => Some(Change::load(repo, id)?.summary().to_string()),
        None => None,
    };
    // Marks of this agent; in a lane, the lane's marks whoever wrote them.
    let ms = match repo.lane() {
        Some(l) => marks(repo, None, Some(Some(l)))?,
        None => marks(repo, Some(&me), None)?,
    };
    let (files, symbols, reports) = in_flight(repo)?;
    let my_leases = leases(repo)?.into_iter().filter(|l| l.holder == me).collect();
    let contested = lease_conflicts(repo, &me, &touched(&reports))?;
    let lane = match repo.lane() {
        Some(n) => Some(crate::lane::status(repo, n)?),
        None => None,
    };
    Ok(Resume {
        agent: me,
        lane,
        branch: head.branch,
        head: head.id,
        head_summary,
        marks: ms.into_iter().take(limit).collect(),
        files,
        symbols,
        my_leases,
        contested,
    })
}

/// Compact text form of [`Resume`], meant to be pasted into a new session.
pub fn render_resume(r: &Resume) -> String {
    use std::fmt::Write;
    let mut s = String::new();
    let _ = write!(s, "agent {}", r.agent);
    if let Some(l) = &r.lane {
        let _ = write!(s, " · lane {} ({} ahead, {} behind {})", l.name, l.ahead, l.behind, l.onto);
    }
    let _ = writeln!(s);
    match (&r.branch, r.head, &r.head_summary) {
        (b, Some(id), Some(sum)) => {
            let _ = writeln!(s, "on {} @ {} {}", b.as_deref().unwrap_or("(detached)"), id.short(), sum);
        }
        (b, _, _) => {
            let _ = writeln!(s, "on {} (no changes yet)", b.as_deref().unwrap_or("(detached)"));
        }
    }
    if r.marks.is_empty() {
        let _ = writeln!(s, "no marks yet");
    }
    for (i, m) in r.marks.iter().enumerate() {
        let age = crate::format_age(now() - m.created);
        let who = if m.agent == r.agent { String::new() } else { format!(" by {}", m.agent) };
        let _ = writeln!(s, "{} mark {} ({age} ago{who}): {}", if i == 0 { "▸" } else { " " }, m.id, m.summary);
        if i == 0 {
            if let Some(n) = &m.next {
                let _ = writeln!(s, "  next: {n}");
            }
            for q in &m.questions {
                let _ = writeln!(s, "  ? {q}");
            }
        }
    }
    if !r.files.is_empty() {
        let _ = writeln!(s, "in flight: {}", r.files.join(", "));
        for sym in r.symbols.iter().take(20) {
            let _ = writeln!(s, "  {sym}");
        }
        if r.symbols.len() > 20 {
            let _ = writeln!(s, "  … {} more", r.symbols.len() - 20);
        }
    }
    for l in &r.my_leases {
        let _ = writeln!(s, "holding {} ({} left)", l.target, crate::format_age(l.remaining()));
    }
    for (t, l) in &r.contested {
        let _ = writeln!(s, "! {t} is leased by {} ({} left)", l.holder, crate::format_age(l.remaining()));
    }
    s
}

#[cfg(test)]
mod tests {
    #[test]
    fn folder_leases_cover_what_is_inside() {
        assert!(super::covers("api", "api/routes.ts"));
        assert!(super::covers("api/", "api/routes.ts::checkout"));
        assert!(super::overlaps("api/routes.ts", "api"));
        assert!(!super::covers("api", "apis/routes.ts"));
        assert!(!super::covers("a.rs::X", "a.rs::X/y"));
        assert!(super::covers("a.rs", "a.rs::X"));
    }

    use super::*;

    #[test]
    fn coverage() {
        assert!(covers("a.rs", "a.rs::X::f"));
        assert!(covers("a.rs::X", "a.rs::X::f"));
        assert!(!covers("a.rs::X", "a.rs::Xy"));
        assert!(!covers("a.rs", "a.rsx"));
        assert!(overlaps("a.rs::X::f", "a.rs"));
        assert_eq!(split_target("src/a.rs::P::parse"), ("src/a.rs", Some("P::parse")));
        assert_eq!(parse_duration("10m").unwrap(), 600);
    }

    #[test]
    fn claim_conflict_renew_release() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repo::init(tmp.path()).unwrap();
        claim(&repo, "a.rs::P", "ann", 60, Some("refactor".into()), false).unwrap();
        let err = claim(&repo, "a.rs::P::parse", "bob", 60, None, false).unwrap_err();
        assert!(err.downcast_ref::<LeaseConflict>().is_some(), "{err}");
        claim(&repo, "b.rs", "bob", 60, None, false).unwrap();
        let again = claim(&repo, "a.rs::P", "ann", 120, None, false).unwrap();
        assert!(again.renewed);
        assert_eq!(again.lease.note.as_deref(), Some("refactor"));
        assert_eq!(leases(&repo).unwrap().len(), 2);
        let c = lease_conflicts(&repo, "bob", &["a.rs::P::lex".into(), "c.rs".into()]).unwrap();
        assert_eq!(c.len(), 1);
        assert!(release(&repo, Some("a.rs::P"), "bob", false).is_err());
        assert_eq!(release(&repo, None, "ann", false).unwrap().len(), 1);
        let forced = claim(&repo, "b.rs::x", "ann", 60, None, true).unwrap();
        assert_eq!(forced.overridden.len(), 1);
        assert_eq!(leases(&repo).unwrap().len(), 1);
    }
}
