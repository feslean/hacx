//! The hx patch format (`hxpatch/1`).
//!
//! A patch is one change made portable: message, intent, author, and per
//! file either the whole content (added), the blob it removes (deleted), or
//! **symbol-anchored edits** (modified) — the same [`Edits`] the merge engine
//! uses: "replace the body of `Parser::parse`", "add `lex` after `new`".
//! Hunks find their place by symbol key and check the old text, never by
//! line number, so a patch still applies after unrelated edits elsewhere in
//! the file; when the target symbol itself changed, the patch is merged into
//! it (diff3 inside the symbol) and only a real overlap is a conflict.
//! Files without symbol support carry line hunks with context instead.
//!
//! Interop: `hx diff`/`hx show` print plain unified diffs.

use anyhow::{Context, Result, bail};
use hx_core::change::Change;
use hx_core::object::encode;
use hx_core::{ObjectId, ObjectKind, Repo, tree, worktree};
use serde::{Deserialize, Serialize};
use similar::{Algorithm, DiffTag, capture_diff_slices, group_diff_ops};

use crate::flat_at;
use crate::merge::{self, Conflict, ConflictKind, Edits};

pub const FORMAT: &str = "hxpatch/1";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Patch {
    pub format: String,
    pub change_id: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<String>,
    pub author: String,
    pub timestamp: i64,
    /// Change the patch was made against (informational: applying never needs it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<ObjectId>,
    /// Build profiles the change was verified on (`Verified-On:` trailer, or
    /// given when the patch is made).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub verified_on: Vec<String>,
    /// Symbols outside the patch that its changed code calls: applying onto a
    /// tree without them compiles but breaks, so `apply` reports them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<Require>,
    pub files: Vec<FilePatch>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Require {
    pub symbol: String,
    pub file: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Added,
    Deleted,
    Modified,
    /// Moved from `from`, possibly edited on the way.
    Renamed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilePatch {
    pub path: String,
    pub status: Status,
    /// Old path of a renamed file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// Blob the change was made against / produces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old: Option<ObjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new: Option<ObjectId>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exec: bool,
    /// Human/agent summary: `~ Parser::parse`, `+ lex`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbols: Vec<String>,
    /// Full text of an added file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// Symbol-anchored edits of a modified file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edits: Option<Edits>,
    /// Line hunks for files without symbol support.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hunks: Vec<LineHunk>,
}

/// A line-level hunk located by its context, not its line number.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineHunk {
    /// 1-based line in the old file where `before` starts (a search hint).
    pub line: usize,
    pub before: Vec<String>,
    pub remove: Vec<String>,
    pub add: Vec<String>,
    pub after: Vec<String>,
}

fn utf8(path: &str, b: Vec<u8>) -> Result<String> {
    if b.contains(&0) {
        bail!("{path} is binary; hxpatch carries text only");
    }
    String::from_utf8(b).with_context(|| format!("{path} is not UTF-8"))
}

fn lines(t: &str) -> Vec<&str> {
    t.split_inclusive('\n').collect()
}

pub fn line_hunks(old: &str, new: &str, context: usize) -> Vec<LineHunk> {
    let (a, b) = (lines(old), lines(new));
    let own = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let mut out = Vec::new();
    for group in group_diff_ops(capture_diff_slices(Algorithm::Myers, &a, &b), context) {
        let (first, last) = (group.first().unwrap(), group.last().unwrap());
        let lead = match first.as_tag_tuple() {
            (DiffTag::Equal, o, _) => o.len(),
            _ => 0,
        };
        let trail = match last.as_tag_tuple() {
            (DiffTag::Equal, o, _) if group.len() > 1 => o.len(),
            _ => 0,
        };
        let os = first.old_range().start;
        let oe = last.old_range().end;
        let ns = first.new_range().start;
        let ne = last.new_range().end;
        out.push(LineHunk {
            line: os + 1,
            before: own(&a[os..os + lead]),
            remove: own(&a[os + lead..oe - trail]),
            add: own(&b[ns + lead..ne - trail]),
            after: own(&a[oe - trail..oe]),
        });
    }
    out
}

/// Apply line hunks by searching for their context nearest to the hinted
/// line (then without context). Returns the text and indexes of hunks that
/// found no place.
pub fn apply_hunks(cur: &str, hunks: &[LineHunk]) -> (String, Vec<usize>) {
    let mut v: Vec<String> = lines(cur).into_iter().map(str::to_string).collect();
    let mut shift: isize = 0;
    let mut failed = Vec::new();
    for (i, h) in hunks.iter().enumerate() {
        let find = |needle: &[String], hint: isize| -> Option<usize> {
            if needle.is_empty() {
                return Some(hint.clamp(0, v.len() as isize) as usize);
            }
            if needle.len() > v.len() {
                return None;
            }
            (0..=v.len().saturating_sub(needle.len()))
                .filter(|&p| v[p..p + needle.len()] == *needle)
                .min_by_key(|&p| (p as isize - hint).unsigned_abs())
        };
        let hint = h.line as isize - 1 + shift;
        let full: Vec<String> = h.before.iter().chain(&h.remove).chain(&h.after).cloned().collect();
        let at = match find(&full, hint) {
            Some(p) => Some(p + h.before.len()),
            None if !h.remove.is_empty() => find(&h.remove, hint + h.before.len() as isize),
            None => None,
        };
        match at {
            Some(p) => {
                v.splice(p..p + h.remove.len(), h.add.iter().cloned());
                shift = p as isize - (h.line as isize - 1 + h.before.len() as isize) + h.add.len() as isize - h.remove.len() as isize;
            }
            None => failed.push(i),
        }
    }
    (v.concat(), failed)
}

/// Make a patch from one change (against its first parent).
pub fn create(repo: &Repo, id: ObjectId) -> Result<Patch> {
    let c = Change::load(repo, id)?;
    let old = flat_at(repo, c.parents.first().copied())?;
    let new = tree::read_flat(repo, c.tree)?;
    let mut files = Vec::new();
    let mut texts: Vec<(String, String)> = Vec::new();
    let changes = worktree::compare(&old, &new);
    let renames = crate::find_renames(&changes, |c| c.new.or(c.old).and_then(|id| repo.get_kind(id, ObjectKind::Blob).ok()));
    for mut fc in changes {
        if renames.iter().any(|r| r.from == fc.path) {
            continue;
        }
        let from = renames.iter().find(|r| r.to == fc.path).map(|r| r.from.clone());
        if let Some(f) = &from {
            fc.old = old.get(f).map(|e| e.id);
        }
        let read = |e: Option<&hx_core::FileEntry>| -> Result<Option<String>> {
            e.map(|e| repo.get_kind(e.id, ObjectKind::Blob).map_err(anyhow::Error::from).and_then(|b| utf8(&fc.path, b))).transpose()
        };
        let (o, n) = (read(old.get(from.as_ref().unwrap_or(&fc.path)))?, read(new.get(&fc.path))?);
        let symbols = hx_symbols::diff(&fc.path, o.as_deref().map(str::as_bytes), n.as_deref().map(str::as_bytes))
            .unwrap_or_default()
            .into_iter()
            .map(|s| format!("{} {}", s.status.sigil(), s.path))
            .collect();
        let exec = new.get(&fc.path).is_some_and(|e| e.exec);
        if let Some(n) = &n {
            texts.push((fc.path.clone(), n.clone()));
        }
        let mut fp = FilePatch {
            path: fc.path.clone(),
            status: if from.is_some() { Status::Renamed } else { Status::Modified },
            from,
            old: fc.old,
            new: fc.new,
            exec,
            symbols,
            content: None,
            edits: None,
            hunks: Vec::new(),
        };
        match (o, n) {
            (None, Some(n)) => {
                fp.status = Status::Added;
                fp.content = Some(n);
            }
            (Some(_), None) => fp.status = Status::Deleted,
            (Some(o), Some(n)) => match merge::diff_text(&fc.path, &o, &n) {
                Some(e) => fp.edits = Some(e),
                None => fp.hunks = line_hunks(&o, &n, 3),
            },
            (None, None) => continue,
        }
        files.push(fp);
    }
    Ok(Patch {
        format: FORMAT.into(),
        change_id: c.change_id.clone(),
        message: c.message.clone(),
        intent: c.intent.clone(),
        author: c.author.clone(),
        timestamp: c.timestamp,
        base: c.parents.first().copied(),
        verified_on: crate::trailer(&c.message, "Verified-On")
            .map(|v| v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
            .unwrap_or_default(),
        requires: requires(repo, &new, &files, &texts),
        files,
    })
}

/// Unambiguous definitions outside the patch called from symbols it adds or
/// modifies.
fn requires(repo: &Repo, tree: &hx_core::FlatTree, files: &[FilePatch], texts: &[(String, String)]) -> Vec<Require> {
    use std::collections::{BTreeMap, BTreeSet};
    let patched: BTreeSet<&str> = files.iter().flat_map(|f| std::iter::once(f.path.as_str()).chain(f.from.as_deref())).collect();
    // name -> files calling it (for import-based disambiguation)
    let mut needed: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut imported: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let all_files: BTreeSet<String> = tree.keys().cloned().collect();
    let mut langs = std::collections::HashSet::new();
    for (path, text) in texts {
        let Some(f) = files.iter().find(|f| &f.path == path) else { continue };
        let changed: BTreeSet<&str> = f
            .symbols
            .iter()
            .filter(|s| !s.starts_with('-'))
            .filter_map(|s| s.split_once(' ').map(|(_, p)| p))
            .collect();
        if changed.is_empty() {
            continue;
        }
        let Some(a) = hx_symbols::analyze(path, text.as_bytes()) else { continue };
        langs.insert(a.language);
        // A header may be either: C and C++ files call into each other.
        if matches!(a.language, hx_symbols::Lang::C | hx_symbols::Lang::Cpp) {
            langs.extend([hx_symbols::Lang::C, hx_symbols::Lang::Cpp]);
        }
        let local: BTreeSet<&str> = a.symbols.iter().map(|s| s.name.as_str()).collect();
        for call in &a.calls {
            if call.from.as_deref().is_some_and(|f| changed.contains(f)) && !local.contains(call.name.as_str()) {
                needed.entry(call.name.clone()).or_default().insert(path.clone());
            }
        }
        imported.insert(path.clone(), crate::graph::resolve_imports(&all_files, a.language, path, &a.imports));
    }
    if needed.is_empty() {
        return Vec::new();
    }
    let mut defs: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    let mut scanned = 0;
    for (path, entry) in tree {
        if patched.contains(path.as_str()) || !hx_symbols::language_for_path(path).is_some_and(|l| langs.contains(&l)) {
            continue;
        }
        scanned += 1;
        if scanned > 3000 {
            break;
        }
        let Ok(bytes) = repo.get_kind(entry.id, ObjectKind::Blob) else { continue };
        for s in hx_symbols::extract(path, &bytes).unwrap_or_default() {
            if needed.contains_key(&s.name) {
                defs.entry(s.name.clone()).or_default().push((s.path, path.clone()));
            }
        }
    }
    let mut out: Vec<Require> = Vec::new();
    for (name, mut d) in defs {
        if d.len() > 1 {
            // Ambiguous by name: keep the definitions the calling files import
            // (or that sit next to them).
            let callers = &needed[&name];
            let near = |file: &str| {
                callers.iter().any(|c| {
                    imported.get(c).is_some_and(|i| i.contains(file)) || c.rsplit_once('/').map(|x| x.0) == file.rsplit_once('/').map(|x| x.0)
                })
            };
            d.retain(|(_, f)| near(f));
        }
        if let [(symbol, file)] = d.as_slice() {
            out.push(Require { symbol: symbol.clone(), file: file.clone() });
        }
    }
    out.sort_by(|a, b| (&a.file, &a.symbol).cmp(&(&b.file, &b.symbol)));
    out
}

/// Required symbols missing from the working copy.
pub fn missing_requires(repo: &Repo, p: &Patch) -> Vec<Require> {
    p.requires
        .iter()
        .filter(|r| {
            let Ok(bytes) = worktree::read_file(repo, &r.file) else { return true };
            hx_symbols::extract(&r.file, &bytes).is_some_and(|syms| hx_symbols::find(&syms, &r.symbol).is_empty())
        })
        .cloned()
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Applied onto exactly the version it was made against.
    Applied,
    /// Applied onto a different version, merged by symbol.
    Merged,
    AlreadyApplied,
    Conflict,
}

#[derive(Debug, Serialize)]
pub struct FileApplied {
    pub path: String,
    pub outcome: Outcome,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<Conflict>,
}

#[derive(Debug, Serialize)]
pub struct ApplyOut {
    pub files: Vec<FileApplied>,
    /// Whether files were written (false with `check`).
    pub written: bool,
    /// Symbols the patch calls that the working copy lacks.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<Require>,
}

impl ApplyOut {
    pub fn clean(&self) -> bool {
        self.files.iter().all(|f| f.outcome != Outcome::Conflict)
    }
}

fn blob_id(b: &[u8]) -> ObjectId {
    encode(ObjectKind::Blob, b).0
}

/// Apply a patch to the working copy. Conflicted files get markers (unless
/// `check`, which only reports).
pub fn apply(repo: &Repo, p: &Patch, check: bool) -> Result<ApplyOut> {
    apply_opts(repo, p, check, false)
}

/// Like [`apply`]; with `strict`, refuse (writing nothing) when the working
/// copy lacks a symbol the patch requires.
pub fn apply_opts(repo: &Repo, p: &Patch, check: bool, strict: bool) -> Result<ApplyOut> {
    if p.format != FORMAT {
        bail!("unsupported patch format {:?} (expected {FORMAT})", p.format);
    }
    if strict && !check {
        let missing = missing_requires(repo, p);
        if !missing.is_empty() {
            bail!(
                "patch requires symbols this working copy lacks (apply their changes first, or drop --strict):\n  {}",
                missing.iter().map(|m| format!("{} in {}", m.symbol, m.file)).collect::<Vec<_>>().join("\n  ")
            );
        }
    }
    enum Write {
        Keep,
        Put(String),
        Remove,
        /// Write the new path and remove the old one.
        Move(String, String),
    }
    // Edits of a modified (or renamed) file onto the current text `c`.
    let modify = |f: &FilePatch, c: &str| -> (Outcome, Vec<Conflict>, Option<String>) {
        let id = blob_id(c.as_bytes());
        let exact = Some(id) == f.old;
        if Some(id) == f.new {
            (Outcome::AlreadyApplied, Vec::new(), None)
        } else if let Some(e) = &f.edits {
            match merge::apply_text(&f.path, c, e) {
                Some(m) if m.conflicts.is_empty() => (if exact { Outcome::Applied } else { Outcome::Merged }, Vec::new(), Some(m.text)),
                Some(m) => (Outcome::Conflict, m.conflicts, Some(m.text)),
                None => (Outcome::Conflict, vec![Conflict { at: "file".into(), kind: ConflictKind::BothModified }], None),
            }
        } else {
            let (t, failed) = apply_hunks(c, &f.hunks);
            if failed.is_empty() {
                (if exact { Outcome::Applied } else { Outcome::Merged }, Vec::new(), Some(t))
            } else {
                let cs = failed.iter().map(|i| Conflict { at: format!("hunk {} (line {})", i + 1, f.hunks[*i].line), kind: ConflictKind::BothModified }).collect();
                (Outcome::Conflict, cs, None)
            }
        }
    };
    let mut plan = Vec::new();
    let mut out = Vec::new();
    for f in &p.files {
        let cur = match worktree::read_file(repo, &f.path) {
            Ok(b) => Some(utf8(&f.path, b)?),
            Err(_) => None,
        };
        let conflict = |kind| vec![Conflict { at: "file".into(), kind }];
        let (outcome, conflicts, write) = match (f.status, cur) {
            (Status::Added, None) => (Outcome::Applied, Vec::new(), Write::Put(f.content.clone().unwrap_or_default())),
            (Status::Added, Some(c)) => {
                let want = f.content.clone().unwrap_or_default();
                if c == want {
                    (Outcome::AlreadyApplied, Vec::new(), Write::Keep)
                } else {
                    let m = merge::merge_text(&f.path, "", &c, &want);
                    let o = if m.conflicts.is_empty() { Outcome::Merged } else { Outcome::Conflict };
                    (o, m.conflicts, Write::Put(m.text))
                }
            }
            (Status::Deleted, None) => (Outcome::AlreadyApplied, Vec::new(), Write::Keep),
            (Status::Deleted, Some(c)) => {
                if Some(blob_id(c.as_bytes())) == f.old {
                    (Outcome::Applied, Vec::new(), Write::Remove)
                } else {
                    (Outcome::Conflict, conflict(ConflictKind::DeletedModified), Write::Keep)
                }
            }
            (Status::Modified, None) => (Outcome::Conflict, conflict(ConflictKind::ModifiedDeleted), Write::Keep),
            (Status::Modified, Some(c)) => {
                let (o, cs, t) = modify(f, &c);
                (o, cs, t.map_or(Write::Keep, Write::Put))
            }
            // Renamed: edit the old file and move it; a file already at the
            // new path means the move happened here before.
            (Status::Renamed, cur) => {
                let old_path = f.from.as_deref().unwrap_or(&f.path);
                let src = match worktree::read_file(repo, old_path) {
                    Ok(b) => Some(utf8(old_path, b)?),
                    Err(_) => None,
                };
                match (src, cur) {
                    (Some(c), None) => {
                        let (o, cs, t) = modify(f, &c);
                        let o = if o == Outcome::AlreadyApplied { Outcome::Applied } else { o };
                        (o, cs, Write::Move(t.unwrap_or(c), old_path.to_string()))
                    }
                    (_, Some(c)) => {
                        let (o, cs, t) = modify(f, &c);
                        (o, cs, t.map_or(Write::Keep, Write::Put))
                    }
                    (None, None) => (Outcome::Conflict, conflict(ConflictKind::ModifiedDeleted), Write::Keep),
                }
            }
        };
        plan.push((f.path.clone(), write));
        out.push(FileApplied { path: f.path.clone(), outcome, conflicts });
    }
    if !check {
        let root = repo.root();
        for (path, w) in plan {
            let dest = root.join(&path);
            match w {
                Write::Keep => {}
                Write::Put(t) => {
                    if let Some(d) = dest.parent() {
                        std::fs::create_dir_all(d)?;
                    }
                    std::fs::write(&dest, t)?;
                }
                Write::Remove => std::fs::remove_file(&dest)?,
                Write::Move(t, from) => {
                    if let Some(d) = dest.parent() {
                        std::fs::create_dir_all(d)?;
                    }
                    std::fs::write(&dest, t)?;
                    std::fs::remove_file(root.join(from))?;
                }
            }
        }
    }
    Ok(ApplyOut { files: out, written: !check, missing: missing_requires(repo, p) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_hunks_apply_after_shift() {
        let old = "a\nb\nc\nd\ne\nf\ng\n";
        let new = "a\nb\nC\nd\ne\nf\ng\nh\n";
        let hs = line_hunks(old, new, 1);
        assert_eq!(hs.len(), 2);
        let shifted = format!("x\ny\n{old}");
        let (t, failed) = apply_hunks(&shifted, &hs);
        assert!(failed.is_empty());
        assert_eq!(t, format!("x\ny\n{new}"));
        let (_, failed) = apply_hunks("nothing\nhere\n", &hs);
        assert_eq!(failed.len(), 2);
    }

    #[test]
    fn requires_follow_imports_and_strict_refuses() {
        let tmp = tempfile::tempdir().unwrap();
        let mut repo = Repo::init(tmp.path()).unwrap();
        let w = |p: &str, s: &str| {
            let f = tmp.path().join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, s).unwrap()
        };
        w("pkg/a.py", "def helper():\n    return 1\n");
        w("other/b.py", "def helper():\n    return 2\n");
        w("main.py", "from pkg.a import helper\n\ndef run():\n    return 0\n");
        crate::commit(&mut repo, "base".into(), None, Some("t".into()), false).unwrap();
        w("main.py", "from pkg.a import helper\n\ndef run():\n    return helper()\n");
        let id = crate::commit(&mut repo, "use helper".into(), None, Some("t".into()), false).unwrap().id;
        let p = create(&repo, id).unwrap();
        assert_eq!(p.requires, vec![Require { symbol: "helper".into(), file: "pkg/a.py".into() }]);

        // Without pkg/a.py's helper, --strict refuses and writes nothing.
        w("main.py", "from pkg.a import helper\n\ndef run():\n    return 0\n");
        w("pkg/a.py", "def other():\n    return 1\n");
        let err = apply_opts(&repo, &p, false, true).unwrap_err();
        assert!(err.to_string().contains("helper in pkg/a.py"), "{err}");
        assert!(std::fs::read_to_string(tmp.path().join("main.py")).unwrap().contains("return 0"));
        let r = apply_opts(&repo, &p, false, false).unwrap();
        assert_eq!(r.missing.len(), 1);
    }

    #[test]
    fn renamed_files_carry_their_edits() {
        let tmp = tempfile::tempdir().unwrap();
        let mut repo = Repo::init(tmp.path()).unwrap();
        let w = |p: &str, s: &str| std::fs::write(tmp.path().join(p), s).unwrap();
        let body = "fn a() {\n    1\n}\n\nfn b() {\n    2\n}\n\nfn c() {\n    3\n}\n";
        w("old.rs", body);
        crate::commit(&mut repo, "base".into(), None, Some("t".into()), false).unwrap();
        std::fs::remove_file(tmp.path().join("old.rs")).unwrap();
        w("new.rs", &body.replace("3", "33"));
        let id = crate::commit(&mut repo, "move".into(), None, Some("t".into()), false).unwrap().id;
        let p = create(&repo, id).unwrap();
        assert_eq!(p.files.len(), 1, "{:?}", p.files);
        assert_eq!((p.files[0].status, p.files[0].from.as_deref()), (Status::Renamed, Some("old.rs")));

        // Apply onto the old file with an unrelated edit.
        std::fs::remove_file(tmp.path().join("new.rs")).unwrap();
        w("old.rs", &body.replace("1", "11"));
        let r = apply(&repo, &p, false).unwrap();
        assert!(r.clean(), "{r:?}");
        assert!(!tmp.path().join("old.rs").exists());
        assert_eq!(std::fs::read_to_string(tmp.path().join("new.rs")).unwrap(), body.replace("1", "11").replace("3", "33"));
    }

    #[test]
    fn create_and_apply_elsewhere() {
        let tmp = tempfile::tempdir().unwrap();
        let mut repo = Repo::init(tmp.path()).unwrap();
        let w = |p: &str, s: &str| std::fs::write(tmp.path().join(p), s).unwrap();
        w("a.rs", "fn a() {\n    1\n}\n\nfn b() {\n    2\n}\n");
        w("notes.txt", "one\ntwo\nthree\n");
        w("gone.txt", "bye\n");
        crate::commit(&mut repo, "base".into(), None, Some("t".into()), false).unwrap();
        w("a.rs", "fn a() {\n    1\n}\n\nfn b() {\n    2 + 2\n}\n\nfn c() {}\n");
        w("notes.txt", "one\nTWO\nthree\n");
        w("new.rs", "pub fn n() {}\n");
        std::fs::remove_file(tmp.path().join("gone.txt")).unwrap();
        let id = crate::commit(&mut repo, "edit".into(), Some("why".into()), Some("t".into()), false).unwrap().id;
        let p = create(&repo, id).unwrap();
        let json = serde_json::to_string_pretty(&p).unwrap();
        let p: Patch = serde_json::from_str(&json).unwrap();
        assert_eq!(p.intent.as_deref(), Some("why"));
        assert!(p.files.iter().any(|f| f.path == "a.rs" && f.edits.is_some() && f.symbols.contains(&"~ b".to_string())));

        // Already applied here.
        let r = apply(&repo, &p, true).unwrap();
        assert!(r.files.iter().all(|f| f.outcome == Outcome::AlreadyApplied), "{r:?}");

        // Back to the base, with unrelated edits above, then apply.
        w("a.rs", "use x;\n\nfn z() {}\n\nfn a() {\n    100\n}\n\nfn b() {\n    2\n}\n");
        w("notes.txt", "zero\none\ntwo\nthree\n");
        w("gone.txt", "bye\n");
        std::fs::remove_file(tmp.path().join("new.rs")).unwrap();
        let r = apply(&repo, &p, false).unwrap();
        assert!(r.clean(), "{r:?}");
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("a.rs")).unwrap(),
            "use x;\n\nfn z() {}\n\nfn a() {\n    100\n}\n\nfn b() {\n    2 + 2\n}\n\nfn c() {}\n"
        );
        assert_eq!(std::fs::read_to_string(tmp.path().join("notes.txt")).unwrap(), "zero\none\nTWO\nthree\n");
        assert!(!tmp.path().join("gone.txt").exists());
        assert!(tmp.path().join("new.rs").exists());

        // The same function changed differently here: a named conflict.
        w("a.rs", "fn a() {\n    1\n}\n\nfn b() {\n    3\n}\n");
        let r = apply(&repo, &p, true).unwrap();
        let a = r.files.iter().find(|f| f.path == "a.rs").unwrap();
        assert_eq!((a.outcome, a.conflicts[0].at.as_str()), (Outcome::Conflict, "b"));
    }
}
