//! Project memory: what agents learned, anchored to symbols and kept honest
//! by the code itself.
//!
//! Two kinds of entries, in `.hacx/memory/`:
//! - **facts** (`hx remember "text" --about FILE::NAME`): things that are not
//!   obvious from the code (conventions, pitfalls, where things live). Each
//!   anchor keeps a fingerprint of the symbol's source; when the symbol
//!   changes the fact is shown as "changed since", when it is gone the anchor
//!   is dropped, and a fact with no anchor left is no longer shown.
//! - **trails**, recorded without asking: the words of an `hx explore`, the
//!   definitions read with `hx code` afterwards and the symbols the next
//!   `hx commit` changed. A later task with overlapping words is told which
//!   change did similar work and what it touched.
//!
//! `hx explore` shows the matching entries first (MEMORY).

use std::collections::HashSet;
use std::path::PathBuf;

use anyhow::{Result, bail};
use hx_core::Repo;
use serde::{Deserialize, Serialize};

/// A session (explore → code → commit) older than this is not a trail.
const SESSION_SECS: i64 = 6 * 3600;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Anchor {
    pub file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// Fingerprint of the symbol's source when the fact was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Fact {
    pub id: String,
    pub text: String,
    pub anchors: Vec<Anchor>,
    pub at: i64,
    #[serde(default)]
    pub by: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Trail {
    pub terms: Vec<String>,
    pub read: Vec<String>,
    pub changed: Vec<String>,
    pub change: String,
    pub summary: String,
    pub at: i64,
}

#[derive(Serialize, Deserialize, Default)]
struct Session {
    terms: Vec<String>,
    read: Vec<String>,
    at: i64,
}

fn dir(repo: &Repo) -> PathBuf {
    repo.hacx_dir().join("memory")
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn fnv(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn read_jsonl<T: for<'de> Deserialize<'de>>(path: &PathBuf) -> Vec<T> {
    std::fs::read_to_string(path).map(|s| s.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()).unwrap_or_default()
}

fn write_jsonl<T: Serialize>(path: &PathBuf, items: &[T]) -> Result<()> {
    std::fs::create_dir_all(path.parent().unwrap())?;
    let mut s = String::new();
    for i in items {
        s.push_str(&serde_json::to_string(i)?);
        s.push('\n');
    }
    std::fs::write(path, s)?;
    Ok(())
}

fn append_jsonl<T: Serialize>(path: &PathBuf, item: &T) -> Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(path.parent().unwrap())?;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(f, "{}", serde_json::to_string(item)?)?;
    Ok(())
}

/// Definitions emitted to a single agent session. Checking a request must
/// not mark it seen before the renderer decides which definitions fit.
#[derive(Default)]
pub struct Shown {
    path: Option<PathBuf>,
    entries: std::collections::BTreeMap<String, String>,
}

impl Shown {
    pub fn load(repo: &Repo, session: &str) -> Self {
        if session.trim().is_empty() {
            return Self::default();
        }
        let path = dir(repo).join("shown").join(format!("{:016x}.json", fnv(session.as_bytes())));
        let fresh = std::fs::metadata(&path).ok().and_then(|m| m.modified().ok())
            .and_then(|t| t.elapsed().ok()).is_some_and(|e| e.as_secs() < SESSION_SECS as u64);
        let entries = fresh.then(|| std::fs::read_to_string(&path).ok())
            .flatten().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        Self { path: Some(path), entries }
    }

    pub fn contains(&self, key: &str, text: &str) -> bool {
        self.entries.get(key).is_some_and(|h| *h == format!("{:016x}", fnv(text.as_bytes())))
    }

    pub fn record(mut self, delivered: Vec<(String, String)>) {
        let Some(path) = self.path else { return };
        if delivered.is_empty() {
            return;
        }
        for (key, text) in delivered {
            self.entries.insert(key, format!("{:016x}", fnv(text.as_bytes())));
        }
        if let Some(d) = path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Ok(data) = serde_json::to_vec(&self.entries) {
            let _ = std::fs::write(path, data);
        }
    }
}

/// Fingerprint of `file::symbol` in the working copy (whitespace at line
/// ends ignored); None when the file or the symbol is gone.
pub fn symbol_hash(repo: &Repo, file: &str, symbol: &str) -> Option<String> {
    let src = std::fs::read(repo.root().join(file)).ok()?;
    let syms = hx_symbols::extract(file, &src)?;
    let s = syms.iter().find(|s| s.path == symbol).or_else(|| syms.iter().find(|s| crate::symbol_matches(&s.path, symbol)))?;
    let text = String::from_utf8_lossy(&src);
    let body: Vec<&str> = text.lines().skip(s.start_line - 1).take(s.end_line + 1 - s.start_line).map(str::trim_end).collect();
    Some(format!("{:016x}", fnv(body.join("\n").as_bytes())))
}

/// Record a fact; `about` holds `FILE` or `FILE::NAME` (repo-relative).
pub fn remember(repo: &Repo, text: &str, about: &[String], by: &str) -> Result<Fact> {
    let text = text.trim();
    if text.is_empty() {
        bail!("nothing to remember: give the fact as text");
    }
    let mut anchors = Vec::new();
    for a in about {
        let (file, symbol) = match a.split_once("::") {
            Some((f, s)) if !s.trim().is_empty() => (f.to_string(), Some(s.trim().to_string())),
            Some((f, _)) => (f.to_string(), None),
            None => (a.clone(), None),
        };
        if !repo.root().join(&file).exists() {
            bail!("{file}: no such file");
        }
        let hash = match &symbol {
            Some(s) => match symbol_hash(repo, &file, s) {
                Some(h) => Some(h),
                None => bail!("no {s} in {file}"),
            },
            None => None,
        };
        anchors.push(Anchor { file, symbol, hash });
    }
    let at = now();
    let fact = Fact { id: format!("{:08x}", fnv(format!("{text}{at}").as_bytes()) as u32), text: text.to_string(), anchors, at, by: by.to_string() };
    append_jsonl(&dir(repo).join("facts.jsonl"), &fact)?;
    Ok(fact)
}

pub fn facts(repo: &Repo) -> Vec<Fact> {
    read_jsonl(&dir(repo).join("facts.jsonl"))
}

pub fn trails(repo: &Repo) -> Vec<Trail> {
    read_jsonl(&dir(repo).join("trails.jsonl"))
}

pub fn forget(repo: &Repo, id: &str) -> Result<usize> {
    let all = facts(repo);
    let keep: Vec<Fact> = all.iter().filter(|f| !f.id.starts_with(id)).cloned().collect();
    let gone = all.len() - keep.len();
    if gone == 0 {
        bail!("no fact {id}");
    }
    write_jsonl(&dir(repo).join("facts.jsonl"), &keep)?;
    Ok(gone)
}

fn session_path(repo: &Repo) -> PathBuf {
    dir(repo).join("session.json")
}

fn load_session(repo: &Repo) -> Option<Session> {
    let s: Session = serde_json::from_str(&std::fs::read_to_string(session_path(repo)).ok()?).ok()?;
    (now() - s.at < SESSION_SECS).then_some(s)
}

/// `hx explore` starts a session.
pub fn note_explore(repo: &Repo, terms: &[String]) {
    let s = Session { terms: terms.to_vec(), read: Vec::new(), at: now() };
    let _ = std::fs::create_dir_all(dir(repo));
    let _ = std::fs::write(session_path(repo), serde_json::to_string(&s).unwrap_or_default());
}

/// `hx code` adds what was read to the session.
pub fn note_read(repo: &Repo, targets: &[String]) {
    let Some(mut s) = load_session(repo) else { return };
    for t in targets {
        if !s.read.contains(t) {
            s.read.push(t.clone());
        }
    }
    let _ = std::fs::write(session_path(repo), serde_json::to_string(&s).unwrap_or_default());
}

/// `hx commit` closes the session into a trail.
pub fn on_commit(repo: &Repo, change: &str, summary: &str, changed: Vec<String>) -> Result<()> {
    let Some(s) = load_session(repo) else { return Ok(()) };
    let t = Trail { terms: s.terms, read: s.read, changed, change: change.to_string(), summary: summary.to_string(), at: now() };
    append_jsonl(&dir(repo).join("trails.jsonl"), &t)?;
    let _ = std::fs::remove_file(session_path(repo));
    Ok(())
}

enum State {
    Fresh,
    Changed(Vec<String>),
}

/// The fact's anchors as they stand now; None when none is left.
fn check(repo: &Repo, f: &Fact) -> Option<(State, Vec<String>)> {
    if f.anchors.is_empty() {
        return Some((State::Fresh, Vec::new()));
    }
    let mut live = Vec::new();
    let mut changed = Vec::new();
    for a in &f.anchors {
        let label = match &a.symbol {
            Some(s) => format!("{}::{s}", a.file),
            None => a.file.clone(),
        };
        match (&a.symbol, &a.hash) {
            (Some(s), Some(h)) => match symbol_hash(repo, &a.file, s) {
                Some(now) if &now == h => live.push(label),
                Some(_) => {
                    changed.push(label.clone());
                    live.push(label);
                }
                None => {}
            },
            _ => {
                if repo.root().join(&a.file).exists() {
                    live.push(label);
                }
            }
        }
    }
    if live.is_empty() {
        return None;
    }
    Some((if changed.is_empty() { State::Fresh } else { State::Changed(changed) }, live))
}

/// The MEMORY section for an exploration: facts about the relevant code or
/// the task's words, and earlier tasks with overlapping words. Empty if none.
pub fn recall(repo: &Repo, terms: &[String], relevant: &[(String, String)]) -> String {
    let files: HashSet<&str> = relevant.iter().map(|(f, _)| f.as_str()).collect();
    let syms: HashSet<(&str, &str)> = relevant.iter().map(|(f, s)| (f.as_str(), s.as_str())).collect();
    let mut scored: Vec<(usize, i64, String)> = Vec::new();
    for f in facts(repo) {
        let Some((state, live)) = check(repo, &f) else { continue };
        let low = f.text.to_lowercase();
        let mut score = terms.iter().filter(|t| low.contains(t.as_str())).count();
        for a in &f.anchors {
            match &a.symbol {
                Some(s) if syms.contains(&(a.file.as_str(), s.as_str())) => score += 3,
                _ if files.contains(a.file.as_str()) => score += 1,
                _ => {}
            }
        }
        if score == 0 {
            continue;
        }
        let mark = match &state {
            State::Fresh => "✓".to_string(),
            State::Changed(c) => format!("! {} changed since; check", c.join(", ")),
        };
        let about = if live.is_empty() { String::new() } else { format!(" [{}]", live.join(", ")) };
        scored.push((score, f.at, format!("- {}{about} {mark} ({})", f.text, f.id)));
    }
    scored.sort_by_key(|x| (std::cmp::Reverse(x.0), std::cmp::Reverse(x.1)));
    let mut out = String::new();
    if !scored.is_empty() {
        for (_, _, l) in scored.iter().take(14) {
            out.push_str(l);
            out.push('\n');
        }
    }
    let mut ts: Vec<(usize, Trail)> = trails(repo)
        .into_iter()
        .map(|t| {
            let n = terms.iter().filter(|w| t.terms.iter().any(|x| x == *w || x.starts_with(w.as_str()) || w.starts_with(x.as_str()))).count();
            (n, t)
        })
        .filter(|(n, _)| *n >= 2.min(terms.len()))
        .collect();
    ts.sort_by_key(|(n, t)| (std::cmp::Reverse(*n), std::cmp::Reverse(t.at)));
    for (_, t) in ts.iter().take(3) {
        let changed: Vec<&str> = t.changed.iter().take(14).map(String::as_str).collect();
        let read: Vec<&str> = t.read.iter().filter(|r| !t.changed.contains(r)).take(8).map(String::as_str).collect();
        out.push_str(&format!(
            "- an earlier task (\"{}\") became change {}: {}\n    it changed: {}{}\n",
            t.terms.join(" "),
            t.change,
            t.summary,
            changed.join(", "),
            if read.is_empty() { String::new() } else { format!("\n    it also read: {}", read.join(", ")) }
        ));
    }
    if out.is_empty() {
        return out;
    }
    format!("\nMEMORY (what earlier agents learned here; ✓ = that code is unchanged since)\n{out}")
}

pub fn list_text(repo: &Repo) -> String {
    let mut s = String::new();
    for f in facts(repo) {
        let st = match check(repo, &f) {
            None => "gone".to_string(),
            Some((State::Fresh, _)) => "✓".to_string(),
            Some((State::Changed(c), _)) => format!("! {} changed", c.join(", ")),
        };
        let about: Vec<String> = f.anchors.iter().map(|a| a.symbol.as_ref().map_or(a.file.clone(), |s| format!("{}::{s}", a.file))).collect();
        s.push_str(&format!("{} {} [{}] {}\n", f.id, f.text, about.join(", "), st));
    }
    let t = trails(repo);
    if !t.is_empty() {
        s.push_str(&format!("{} trail(s): {}\n", t.len(), t.iter().map(|t| format!("{} ({})", t.change, t.terms.join(" "))).collect::<Vec<_>>().join("; ")));
    }
    if s.is_empty() {
        s.push_str("no memory yet: hx remember \"fact\" --about FILE::NAME\n");
    }
    s.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn facts_follow_their_code_and_trails_link_tasks() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repo::init(dir.path()).unwrap();
        let d = dir.path();
        fs::write(d.join("notes.gd"), "extends Node\n\nfunc keep(s):\n\treturn s\n").unwrap();
        fs::write(d.join("old.gd"), "extends Node\n\nfunc drop(s):\n\tpass\n").unwrap();
        remember(&repo, "notes are saved by the caller, keep() only trims", &["notes.gd::keep".into()], "a").unwrap();
        remember(&repo, "drop is unused", &["old.gd::drop".into()], "a").unwrap();
        assert!(remember(&repo, "x", &["notes.gd::nope".into()], "a").is_err());
        let rel = vec![("notes.gd".to_string(), "keep".to_string())];
        let m = recall(&repo, &["notes".into()], &rel);
        assert!(m.contains("keep() only trims [notes.gd::keep] ✓"), "{m}");
        assert!(!m.contains("drop is unused"), "unrelated and no shared word: {m}");

        // The code changes: the fact says so. The symbol goes: the fact goes.
        fs::write(d.join("notes.gd"), "extends Node\n\nfunc keep(s):\n\treturn s.strip_edges()\n").unwrap();
        fs::write(d.join("old.gd"), "extends Node\n").unwrap();
        let m = recall(&repo, &["notes".into()], &rel);
        assert!(m.contains("! notes.gd::keep changed since"), "{m}");
        assert!(list_text(&repo).contains("drop is unused [old.gd::drop] gone"));

        // explore → code → commit becomes a trail found by a later task.
        note_explore(&repo, &["click".into(), "notes".into()]);
        note_read(&repo, &["notes.gd::keep".into()]);
        on_commit(&repo, "abc123", "Click notes", vec!["notes.gd::keep".into(), "notes.gd::clickd".into()]).unwrap();
        let m = recall(&repo, &["click".into(), "notes".into(), "delete".into()], &[]);
        assert!(m.contains("change abc123: Click notes") && m.contains("it changed: notes.gd::keep, notes.gd::clickd"), "{m}");
        assert!(recall(&repo, &["songs".into(), "volume".into()], &[]).is_empty());
    }
}
