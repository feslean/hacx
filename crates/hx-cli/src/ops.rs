//! Command implementations shared by several subcommands.

use std::path::{Component, PathBuf};

use anyhow::{Context, Result, bail};
use hx_core::change::{self, Change};
use hx_core::worktree::{self, FileStatus};
use hx_core::{FlatTree, ObjectId, ObjectKind, Repo, tree};
use hx_symbols::SymbolChange;
use serde::Serialize;
use serde_json::json;

/// One side of a comparison: a stored snapshot or the working copy.
pub enum Side<'a> {
    Tree(&'a FlatTree),
    Work(&'a FlatTree),
}

impl Side<'_> {
    fn flat(&self) -> &FlatTree {
        match self {
            Side::Tree(f) | Side::Work(f) => f,
        }
    }

    fn read(&self, repo: &Repo, path: &str) -> Result<Option<Vec<u8>>> {
        match self {
            Side::Tree(f) => match f.get(path) {
                Some(e) => Ok(Some(repo.get_kind(e.id, ObjectKind::Blob)?)),
                None => Ok(None),
            },
            Side::Work(f) => {
                if f.contains_key(path) {
                    Ok(Some(worktree::read_file(repo, path)?))
                } else {
                    Ok(None)
                }
            }
        }
    }
}

#[derive(Debug, Serialize)]
pub struct FileReport {
    pub path: String,
    pub status: FileStatus,
    pub added: usize,
    pub removed: usize,
    pub binary: bool,
    /// None when the language has no symbol support.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbols: Option<Vec<SymbolChange>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub patch: Option<String>,
}

pub fn flat_at(repo: &Repo, id: Option<ObjectId>) -> Result<FlatTree> {
    match id {
        Some(id) => Ok(tree::read_flat(repo, Change::load(repo, id)?.tree)?),
        None => Ok(FlatTree::new()),
    }
}

pub fn report(repo: &Repo, old: &Side, new: &Side, symbols: bool) -> Result<Vec<FileReport>> {
    let mut out = Vec::new();
    for fc in worktree::compare(old.flat(), new.flat()) {
        let o = old.read(repo, &fc.path)?;
        let n = new.read(repo, &fc.path)?;
        let (ob, nb) = (o.as_deref().unwrap_or(b""), n.as_deref().unwrap_or(b""));
        let binary = ob.contains(&0) || nb.contains(&0);
        let (added, removed) = if binary { (0, 0) } else { worktree::line_stats(ob, nb) };
        let syms = if symbols && !binary { hx_symbols::diff(&fc.path, o.as_deref(), n.as_deref()) } else { None };
        out.push(FileReport { path: fc.path, status: fc.status, added, removed, binary, symbols: syms, patch: None });
    }
    Ok(out)
}

pub fn print_reports(files: &[FileReport]) {
    let width = files.iter().map(|f| f.path.len()).max().unwrap_or(0).min(60);
    for f in files {
        let counts = if f.binary { "binary".to_string() } else { format!("+{} -{}", f.added, f.removed) };
        println!("{} {:<width$}  {counts}", f.status.letter(), f.path);
        for s in f.symbols.iter().flatten() {
            println!("    {} {:<9} {}  L{}-{}", s.status.sigil(), s.kind, s.path, s.start_line, s.end_line);
        }
    }
}

pub fn diff_cmd(repo: &Repo, old: &Side, new: &Side, symbol: Option<&str>, stat: bool, context: usize, json: bool) -> Result<()> {
    let mut files = report(repo, old, new, true)?;
    if let Some(q) = symbol {
        files.retain(|f| f.symbols.iter().flatten().any(|s| symbol_matches(&s.path, q)));
    }
    if !stat {
        for f in &mut files {
            let o = old.read(repo, &f.path)?.unwrap_or_default();
            let n = new.read(repo, &f.path)?.unwrap_or_default();
            f.patch = match symbol {
                Some(q) => symbol_patch(&f.path, &o, &n, q, context),
                None => worktree::unified_diff(&f.path, &o, &n, context),
            };
        }
    }
    if json {
        println!("{}", json!({ "files": files }));
    } else if stat {
        print_reports(&files);
    } else {
        for f in &files {
            match &f.patch {
                Some(p) => print!("{p}"),
                None => println!("Binary file {} differs", f.path),
            }
        }
    }
    Ok(())
}

pub fn symbol_matches(path: &str, q: &str) -> bool {
    path == q || path.ends_with(&format!("::{q}")) || path.ends_with(&format!(".{q}"))
}

/// Diff of just one symbol's source between two versions of a file.
fn symbol_patch(path: &str, old: &[u8], new: &[u8], q: &str, context: usize) -> Option<String> {
    let pick = |src: &[u8]| -> (Vec<u8>, Option<String>) {
        let syms = hx_symbols::extract(path, src).unwrap_or_default();
        match syms.iter().find(|s| symbol_matches(&s.path, q)) {
            Some(s) => (src[s.start_byte..s.end_byte].to_vec(), Some(s.path.clone())),
            None => (Vec::new(), None),
        }
    };
    let (o, op) = pick(old);
    let (n, np) = pick(new);
    let name = np.or(op).unwrap_or_else(|| q.to_string());
    worktree::unified_diff(&format!("{path}::{name}"), &o, &n, context)
}

#[derive(Serialize)]
pub struct CommitOut {
    pub id: ObjectId,
    pub change_id: String,
    pub parents: Vec<ObjectId>,
    pub files: usize,
    pub symbols: usize,
}

pub fn commit(repo: &mut Repo, message: String, intent: Option<String>, author: Option<String>, amend: bool) -> Result<CommitOut> {
    let head = repo.head()?;
    let prev = match head.id {
        Some(id) => Some(Change::load(repo, id)?),
        None => None,
    };
    let (parents, change_id, base) = if amend {
        let p = prev.as_ref().context("nothing to amend")?;
        let base = flat_at(repo, p.parents.first().copied())?;
        (p.parents.clone(), p.change_id.clone(), base)
    } else {
        (head.id.into_iter().collect(), change::new_change_id(), flat_at(repo, head.id)?)
    };

    let work = worktree::scan(repo, true)?;
    let tree_id = tree::write_flat(repo, &work)?;
    if !amend && prev.as_ref().is_some_and(|p| p.tree == tree_id) {
        bail!("nothing to commit (working copy matches {})", head.id.unwrap().short());
    }
    let files = report(repo, &Side::Tree(&base), &Side::Tree(&work), true)?;
    let symbols = files.iter().map(|f| f.symbols.as_ref().map_or(0, Vec::len)).sum();

    let (timestamp, tz_offset) = change::now();
    let c = Change {
        change_id,
        parents: parents.clone(),
        tree: tree_id,
        author: resolve_author(repo, author),
        timestamp,
        tz_offset,
        message: if message.ends_with('\n') { message } else { message + "\n" },
        intent,
    };
    let id = c.store(repo)?;
    repo.update_head(id)?;
    Ok(CommitOut { id, change_id: c.change_id, parents, files: files.len(), symbols })
}

fn resolve_author(repo: &Repo, explicit: Option<String>) -> String {
    if let Some(a) = explicit.or_else(|| std::env::var("HX_AUTHOR").ok()).or_else(|| repo.config().user.clone()) {
        return a;
    }
    let git = |k: &str| {
        std::process::Command::new("git")
            .args(["config", "--get", k])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
    };
    match (git("user.name"), git("user.email")) {
        (Some(n), Some(e)) => format!("{n} <{e}>"),
        (Some(n), None) => n,
        _ => std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_else(|_| "unknown".into()),
    }
}

#[derive(Serialize)]
struct LogEntry<'a> {
    id: ObjectId,
    change_id: &'a str,
    parents: &'a [ObjectId],
    author: &'a str,
    timestamp: i64,
    date: String,
    summary: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    intent: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    files: Option<Vec<FileReport>>,
}

fn change_report(repo: &Repo, c: &Change) -> Result<Vec<FileReport>> {
    let old = flat_at(repo, c.parents.first().copied())?;
    let new = tree::read_flat(repo, c.tree)?;
    report(repo, &Side::Tree(&old), &Side::Tree(&new), true)
}

pub fn log_cmd(repo: &Repo, tip: ObjectId, limit: Option<usize>, symbols: bool, symbol: Option<&str>, json: bool) -> Result<()> {
    let mut entries = Vec::new();
    let all = change::walk(repo, &[tip])?;
    for (id, c) in &all {
        if limit.is_some_and(|l| entries.len() >= l) {
            break;
        }
        let files = if symbols || symbol.is_some() { Some(change_report(repo, c)?) } else { None };
        if let (Some(q), Some(fs)) = (symbol, &files) {
            if !fs.iter().any(|f| f.symbols.iter().flatten().any(|s| symbol_matches(&s.path, q))) {
                continue;
            }
        }
        entries.push(LogEntry {
            id: *id,
            change_id: &c.change_id,
            parents: &c.parents,
            author: &c.author,
            timestamp: c.timestamp,
            date: format_date(c.timestamp + c.tz_offset as i64 * 60),
            summary: c.summary(),
            intent: c.intent.as_deref(),
            files: if symbols || symbol.is_some() { files } else { None },
        });
    }
    if json {
        println!("{}", serde_json::to_string(&entries)?);
        return Ok(());
    }
    for e in &entries {
        let who = e.author.split(" <").next().unwrap_or(e.author);
        println!("{} {} {} {:<16} {}", e.id.short(), &e.change_id[..12], &e.date[..10], truncate(who, 16), e.summary);
        if let Some(i) = e.intent {
            println!("    intent: {i}");
        }
        for f in e.files.iter().flatten() {
            let syms: Vec<_> = f
                .symbols
                .iter()
                .flatten()
                .filter(|s| symbol.is_none_or(|q| symbol_matches(&s.path, q)))
                .map(|s| format!("{}{}", s.status.sigil(), s.path))
                .collect();
            if symbol.is_some() && syms.is_empty() {
                continue;
            }
            println!("    {} {}{}", f.status.letter(), f.path, if syms.is_empty() { String::new() } else { format!("  {}", syms.join(" ")) });
        }
    }
    Ok(())
}

pub fn show_cmd(repo: &Repo, id: ObjectId, stat: bool, json: bool) -> Result<()> {
    let c = Change::load(repo, id)?;
    let old = flat_at(repo, c.parents.first().copied())?;
    let new = tree::read_flat(repo, c.tree)?;
    let git_sha = hx_git::git_sha_for(repo, id)?;
    if json {
        let mut files = report(repo, &Side::Tree(&old), &Side::Tree(&new), true)?;
        if !stat {
            for f in &mut files {
                let o = Side::Tree(&old).read(repo, &f.path)?.unwrap_or_default();
                let n = Side::Tree(&new).read(repo, &f.path)?.unwrap_or_default();
                f.patch = worktree::unified_diff(&f.path, &o, &n, 3);
            }
        }
        println!("{}", json!({ "id": id, "change": c, "git": git_sha, "files": files }));
        return Ok(());
    }
    println!("change  {} ({})", id, c.change_id);
    if let Some(g) = git_sha {
        println!("git     {g}");
    }
    for p in &c.parents {
        println!("parent  {}", p.short());
    }
    println!("author  {}", c.author);
    println!("date    {}", format_date(c.timestamp + c.tz_offset as i64 * 60));
    if let Some(i) = &c.intent {
        println!("intent  {i}");
    }
    println!();
    for l in c.message.lines() {
        println!("    {l}");
    }
    println!();
    diff_cmd(repo, &Side::Tree(&old), &Side::Tree(&new), None, true, 3, false)?;
    if !stat {
        println!();
        diff_cmd(repo, &Side::Tree(&old), &Side::Tree(&new), None, false, 3, false)?;
    }
    Ok(())
}

/// Path argument (relative to cwd) → repo-relative `/` path.
pub fn repo_rel(repo: &Repo, p: &str) -> Result<String> {
    let cwd = std::env::current_dir()?.canonicalize()?;
    let root = repo.root().canonicalize()?;
    let mut abs = PathBuf::new();
    for c in cwd.join(p).components() {
        match c {
            Component::ParentDir => {
                abs.pop();
            }
            Component::CurDir => {}
            other => abs.push(other),
        }
    }
    let rel = abs.strip_prefix(&root).with_context(|| format!("{p} is outside the repository"))?;
    Ok(rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/"))
}

/// Drop the Windows verbatim prefix (`\\?\`) that `canonicalize` adds.
pub fn display_path(p: PathBuf) -> PathBuf {
    match p.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(s) if !s.starts_with("UNC") => PathBuf::from(s),
        _ => p,
    }
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { s.chars().take(n - 1).collect::<String>() + "…" }
}

/// Unix seconds → "YYYY-MM-DD HH:MM" (civil calendar, no tz database).
pub fn format_date(t: i64) -> String {
    let days = t.div_euclid(86_400);
    let secs = t.rem_euclid(86_400);
    // Howard Hinnant's days_from_civil inverse.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}", secs / 3600, (secs % 3600) / 60)
}

#[cfg(test)]
mod tests {
    #[test]
    fn dates() {
        assert_eq!(super::format_date(0), "1970-01-01 00:00");
        assert_eq!(super::format_date(1_765_065_600), "2025-12-07 00:00");
    }
}
