//! hacx engine: operations shared by the `hx` CLI and the `hxd` daemon.

pub mod blame;
pub mod builds;
pub mod checkout;
pub mod gitsync;
pub mod nav;
pub mod explore;
pub mod brief;
pub mod precedent;
pub mod edit;
pub mod memory;
pub mod coord;
pub mod graph;
pub mod heat;
pub mod history;
pub mod integrate;
pub mod lane;
pub mod lsp;
pub mod merge;
pub mod patch;
pub mod tags;

use std::collections::{HashMap, HashSet};
use std::path::{Component, PathBuf};

use anyhow::{Context, Result, bail};
use hx_core::change::{self, Change};
use hx_core::worktree::{self, FileStatus};
use hx_core::{FlatTree, ObjectId, ObjectKind, Repo, tree};
use hx_symbols::SymbolChange;
use serde::Serialize;


/// One side of a comparison: a stored snapshot or the working copy.
pub enum Side<'a> {
    Tree(&'a FlatTree),
    Work(&'a FlatTree),
}

impl Side<'_> {
    pub fn flat(&self) -> &FlatTree {
        match self {
            Side::Tree(f) | Side::Work(f) => f,
        }
    }

    pub fn read(&self, repo: &Repo, path: &str) -> Result<Option<Vec<u8>>> {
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
    /// For renames: the old path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// For renames: content similarity, 0..=100.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub similarity: Option<u8>,
    pub added: usize,
    pub removed: usize,
    pub binary: bool,
    /// None when the language has no symbol support.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbols: Option<Vec<SymbolChange>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub patch: Option<String>,
    /// Translation catalogs: source-reference (`#:`) lines that changed.
    /// They are left out of `added`/`removed` and of patches.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refs: Option<usize>,
}

/// gettext catalogs, whose `#:` reference lines churn on every regeneration.
pub fn is_catalog(path: &str) -> bool {
    path.ends_with(".po") || path.ends_with(".pot")
}

/// A catalog without its `#:` reference lines.
pub fn strip_refs(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len());
    for line in b.split_inclusive(|&c| c == b'\n') {
        if !line.starts_with(b"#:") {
            out.extend_from_slice(line);
        }
    }
    out
}

pub fn flat_at(repo: &Repo, id: Option<ObjectId>) -> Result<FlatTree> {
    match id {
        Some(id) => Ok(tree::read_flat(repo, Change::load(repo, id)?.tree)?),
        None => Ok(FlatTree::new()),
    }
}

pub fn report(repo: &Repo, old: &Side, new: &Side, symbols: bool) -> Result<Vec<FileReport>> {
    let changes = worktree::compare(old.flat(), new.flat());
    let renames = find_renames(&changes, |c| match c.status {
        FileStatus::Deleted => old.read(repo, &c.path).ok().flatten(),
        _ => new.read(repo, &c.path).ok().flatten(),
    });
    let renamed_from: HashMap<&str, &Rename> = renames.iter().map(|r| (r.to.as_str(), r)).collect();
    let gone: HashSet<&str> = renames.iter().map(|r| r.from.as_str()).collect();
    let mut out = Vec::new();
    for fc in &changes {
        if gone.contains(fc.path.as_str()) {
            continue;
        }
        let rename = renamed_from.get(fc.path.as_str());
        let o = match rename {
            Some(r) => old.read(repo, &r.from)?,
            None => old.read(repo, &fc.path)?,
        };
        let n = new.read(repo, &fc.path)?;
        let (ob, nb) = (o.as_deref().unwrap_or(b""), n.as_deref().unwrap_or(b""));
        let binary = ob.contains(&0) || nb.contains(&0);
        let (mut added, mut removed) = if binary { (0, 0) } else { worktree::line_stats(ob, nb) };
        let mut refs = None;
        if !binary && is_catalog(&fc.path) {
            let (a, r) = worktree::line_stats(&strip_refs(ob), &strip_refs(nb));
            refs = Some((added + removed).saturating_sub(a + r));
            (added, removed) = (a, r);
        }
        let syms = if symbols && !binary { hx_symbols::diff(&fc.path, o.as_deref(), n.as_deref()) } else { None };
        out.push(FileReport {
            path: fc.path.clone(),
            status: if rename.is_some() { FileStatus::Renamed } else { fc.status },
            from: rename.map(|r| r.from.clone()),
            similarity: rename.map(|r| r.similarity),
            added,
            removed,
            binary,
            symbols: syms,
            patch: None,
            refs,
        });
    }
    Ok(out)
}

impl FileReport {
    /// `path`, or `old → new` for a rename.
    pub fn label(&self) -> String {
        match &self.from {
            Some(f) => format!("{f} → {}", self.path),
            None => self.path.clone(),
        }
    }
}

/// `name`, or `new ← old` for a renamed symbol.
pub fn symbol_label(s: &SymbolChange) -> String {
    match &s.from {
        Some(f) => format!("{} ← {f}", s.path),
        None => s.path.clone(),
    }
}

/// A file moved from `from` to `to`.
#[derive(Debug, Clone, Serialize)]
pub struct Rename {
    pub from: String,
    pub to: String,
    pub similarity: u8,
}

/// Minimum content similarity (percent) for a delete + add to count as a rename.
pub const RENAME_THRESHOLD: u8 = 50;

/// Pair deleted and added files into renames: identical content first, then
/// the most similar text pairs above [`RENAME_THRESHOLD`]. `read` returns the
/// old content of a deleted file and the new content of an added one.
pub fn find_renames(changes: &[worktree::FileChange], read: impl Fn(&worktree::FileChange) -> Option<Vec<u8>>) -> Vec<Rename> {
    let deleted: Vec<&worktree::FileChange> = changes.iter().filter(|c| c.status == FileStatus::Deleted).collect();
    let added: Vec<&worktree::FileChange> = changes.iter().filter(|c| c.status == FileStatus::Added).collect();
    let mut out = Vec::new();
    if deleted.is_empty() || added.is_empty() {
        return out;
    }
    let mut used_d = HashSet::new();
    let mut used_a = HashSet::new();
    // Exact moves: same blob id. Prefer the same file name when ids repeat.
    for (i, d) in deleted.iter().enumerate() {
        let name = d.path.rsplit('/').next();
        let mut best: Option<usize> = None;
        for (j, a) in added.iter().enumerate() {
            if used_a.contains(&j) || a.new != d.old {
                continue;
            }
            if best.is_none() || a.path.rsplit('/').next() == name {
                best = Some(j);
            }
        }
        if let Some(j) = best {
            used_d.insert(i);
            used_a.insert(j);
            out.push(Rename { from: d.path.clone(), to: added[j].path.clone(), similarity: 100 });
        }
    }
    let rest_d: Vec<usize> = (0..deleted.len()).filter(|i| !used_d.contains(i)).collect();
    let rest_a: Vec<usize> = (0..added.len()).filter(|j| !used_a.contains(j)).collect();
    if rest_d.is_empty() || rest_a.is_empty() || rest_d.len() * rest_a.len() > 2500 {
        return out;
    }
    let text = |c: &worktree::FileChange| read(c).filter(|b| !b.contains(&0) && b.len() < 4 << 20);
    let dt: Vec<Option<Vec<u8>>> = rest_d.iter().map(|&i| text(deleted[i])).collect();
    let at: Vec<Option<Vec<u8>>> = rest_a.iter().map(|&j| text(added[j])).collect();
    let mut cands = Vec::new();
    for (x, d) in dt.iter().enumerate() {
        let Some(d) = d else { continue };
        for (y, a) in at.iter().enumerate() {
            let Some(a) = a else { continue };
            let (ld, la) = (d.len().max(1), a.len().max(1));
            if ld.max(la) > 3 * ld.min(la) {
                continue;
            }
            let s = hx_symbols::similarity(d, a);
            if s >= RENAME_THRESHOLD {
                cands.push((s, x, y));
            }
        }
    }
    cands.sort_by_key(|c| std::cmp::Reverse(c.0));
    let (mut ud, mut ua) = (HashSet::new(), HashSet::new());
    for (s, x, y) in cands {
        if !ud.contains(&x) && !ua.contains(&y) {
            ud.insert(x);
            ua.insert(y);
            out.push(Rename { from: deleted[rest_d[x]].path.clone(), to: added[rest_a[y]].path.clone(), similarity: s });
        }
    }
    out
}

pub fn symbol_matches(path: &str, q: &str) -> bool {
    path == q || path.ends_with(&format!("::{q}")) || path.ends_with(&format!(".{q}"))
}

/// Diff of just one symbol's source between two versions of a file.
pub fn symbol_patch(path: &str, old: &[u8], new: &[u8], q: &str, context: usize) -> Option<String> {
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

#[derive(Debug, Serialize)]
pub struct CommitOut {
    pub id: ObjectId,
    pub change_id: String,
    pub parents: Vec<ObjectId>,
    pub files: usize,
    pub symbols: usize,
    /// Other holders' leases this commit overlapped (policy `warn`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lease_warnings: Vec<String>,
}

pub fn commit(repo: &mut Repo, message: String, intent: Option<String>, author: Option<String>, amend: bool) -> Result<CommitOut> {
    let head = repo.head()?;
    let merging = integrate::state(repo)?;
    if let Some(st) = &merging {
        if amend {
            bail!("cannot amend during a merge; commit the merge first");
        }
        let left = integrate::unresolved(repo, st);
        if !left.is_empty() {
            bail!("unresolved conflict markers in {}", left.join(", "));
        }
    }
    let prev = match head.id {
        Some(id) => Some(Change::load(repo, id)?),
        None => None,
    };
    let (parents, change_id, base) = if amend {
        let p = prev.as_ref().context("nothing to amend")?;
        let base = flat_at(repo, p.parents.first().copied())?;
        (p.parents.clone(), p.change_id.clone(), base)
    } else {
        let mut parents: Vec<ObjectId> = head.id.into_iter().collect();
        parents.extend(merging.as_ref().map(|m| m.other));
        (parents, change::new_change_id(), flat_at(repo, head.id)?)
    };

    let work = worktree::scan(repo, true)?;
    let tree_id = tree::write_flat(repo, &work)?;
    if !amend && merging.is_none() && prev.as_ref().is_some_and(|p| p.tree == tree_id) {
        bail!("nothing to commit (working copy matches {})", head.id.unwrap().short());
    }
    let files = report(repo, &Side::Tree(&base), &Side::Tree(&work), true)?;
    let symbols = files.iter().map(|f| f.symbols.as_ref().map_or(0, Vec::len)).sum();
    let me = coord::agent(repo);
    let contested: Vec<String> = coord::lease_conflicts(repo, &me, &coord::touched(&files))?
        .into_iter()
        .map(|(t, l)| format!("{t} is leased by {} ({} left)", l.holder, format_age(l.remaining())))
        .collect();
    if !contested.is_empty() && repo.config().leases == hx_core::LeasePolicy::Block {
        bail!("commit touches leased code (policy: block):\n  {}", contested.join("\n  "));
    }

    let (timestamp, tz_offset) = change::now();
    // Marks left on top of the parent since it was recorded belong to this change.
    let marks = coord::marks(repo, None, None)?
        .into_iter()
        .filter(|m| m.head == parents.first().copied() && m.created <= timestamp)
        .map(|m| m.id)
        .rev()
        .collect();
    let c = Change {
        change_id,
        parents: parents.clone(),
        tree: tree_id,
        author: resolve_author(repo, author),
        timestamp,
        tz_offset,
        message: if message.ends_with('\n') { message } else { message + "\n" },
        intent,
        marks,
    };
    let id = c.store(repo)?;
    repo.update_head(id)?;
    worktree::clear_exec_overrides(repo);
    if merging.is_some() {
        integrate::clear_state(repo)?;
    }
    Ok(CommitOut { id, change_id: c.change_id, parents, files: files.len(), symbols, lease_warnings: contested })
}

pub fn resolve_author(repo: &Repo, explicit: Option<String>) -> String {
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

pub fn change_report(repo: &Repo, c: &Change) -> Result<Vec<FileReport>> {
    let old = flat_at(repo, c.parents.first().copied())?;
    let new = tree::read_flat(repo, c.tree)?;
    report(repo, &Side::Tree(&old), &Side::Tree(&new), true)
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

/// Unix seconds → "YYYY-MM-DD HH:MM" (civil calendar, no tz database).
/// `45s`, `12m`, `3h`, `2d`.
pub fn format_age(secs: i64) -> String {
    let s = secs.max(0);
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        3600..86400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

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

/// Value of a `Key: value` trailer in the last paragraph of a message.
pub fn trailer(message: &str, key: &str) -> Option<String> {
    let last = message.trim_end().rsplit("\n\n").next()?;
    last.lines().rev().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case(key).then(|| v.trim().to_string())
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn dates() {
        assert_eq!(super::format_date(0), "1970-01-01 00:00");
        assert_eq!(super::format_date(1_765_065_600), "2025-12-07 00:00");
    }

    #[test]
    fn renames_in_reports() {
        use super::*;
        let dir = tempfile::tempdir().unwrap();
        let mut repo = Repo::init(dir.path()).unwrap();
        let w = |p: &str, s: &str| {
            let f = dir.path().join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, s).unwrap();
        };
        let body: String = (0..20).map(|i| format!("fn f{i}() -> u32 {{ {i} }}\n")).collect();
        w("src/old.rs", &body);
        w("same.txt", "x\n");
        commit(&mut repo, "init".into(), None, None, false).unwrap();
        std::fs::remove_file(dir.path().join("src/old.rs")).unwrap();
        std::fs::remove_file(dir.path().join("same.txt")).unwrap();
        // Moved and edited (one function renamed, one changed).
        w("lib/new.rs", &body.replace("fn f3()", "fn three()").replace("{ 5 }", "{ 55 }"));
        w("moved/same.txt", "x\n");
        w("fresh.rs", "fn unrelated() {}\n");
        let head = flat_at(&repo, repo.head().unwrap().id).unwrap();
        let work = worktree::scan(&repo, false).unwrap();
        let r = report(&repo, &Side::Tree(&head), &Side::Work(&work), true).unwrap();
        let by = |p: &str| r.iter().find(|f| f.path == p).unwrap();
        let n = by("lib/new.rs");
        assert_eq!((n.status, n.from.as_deref()), (FileStatus::Renamed, Some("src/old.rs")));
        assert!(n.similarity.unwrap() >= 85);
        assert_eq!(n.label(), "src/old.rs → lib/new.rs");
        let syms: Vec<String> = n.symbols.as_ref().unwrap().iter().map(|s| format!("{}{}", s.status.sigil(), symbol_label(s))).collect();
        assert!(syms.contains(&"~f5".to_string()), "{syms:?}");
        assert_eq!(by("moved/same.txt").similarity, Some(100));
        assert_eq!(by("fresh.rs").status, FileStatus::Added);
        assert_eq!(r.len(), 3, "deleted halves of renames are folded in");
    }
}
