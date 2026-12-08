//! `hx precedent FILE::NAME`: how a past change extended this symbol, and
//! everything else that change had to touch for it — a recipe to follow.
//!
//! The change picked is the newest one that added or modified the symbol
//! and also touched other files (the wiring is the interesting part); if no
//! such change exists, the newest one that touched it. From that change only
//! the related parts are shown: symbols whose own diff shares new
//! identifiers with the target's diff, or that call it or are called by it.
//! Big feature commits that did several things at once stay readable that
//! way. Translation catalogs are summarized, not shown.

use std::collections::HashSet;

use anyhow::{Result, bail};
use hx_core::change::{self, Change};
use hx_core::tree::{self, FlatTree};
use hx_core::{ObjectId, ObjectKind, Repo};
use hx_symbols::SymbolStatus;
use regex::Regex;

use crate::heat::touches;
use crate::{format_date, symbol_matches, symbol_patch};

/// Changes looked at, newest first, before giving up.
const SCAN: usize = 600;

const COMMON: &[&str] = &[
    "func", "var", "const", "return", "self", "true", "false", "null", "void", "string", "int", "float", "bool", "array",
    "dictionary", "for", "while", "elif", "else", "and", "not", "pass", "let", "pub", "mut", "new", "def", "class", "this",
    "function", "static", "str", "none", "len", "size", "append", "push", "get", "set", "has", "the", "print", "await", "match",
    "break", "continue", "fn", "impl", "use", "mod", "struct", "enum", "Some", "None", "Ok", "Err", "Self", "vec", "format",
];

/// What is new in a diff: identifiers on `+` lines not present on `-` lines.
fn new_idents(patch: &str, re: &Regex) -> HashSet<String> {
    let (mut plus, mut minus) = (HashSet::new(), HashSet::new());
    for l in patch.lines() {
        let (set, body) = match l.as_bytes().first() {
            Some(b'+') if !l.starts_with("+++") => (&mut plus, &l[1..]),
            Some(b'-') if !l.starts_with("---") => (&mut minus, &l[1..]),
            _ => continue,
        };
        for m in re.find_iter(body) {
            set.insert(m.as_str().to_string());
        }
    }
    plus.retain(|w: &String| !minus.contains(w) && !COMMON.iter().any(|c| c.eq_ignore_ascii_case(w)));
    plus
}

fn changed_lines(patch: &str) -> impl Iterator<Item = &str> {
    patch.lines().filter(|l| (l.starts_with('+') && !l.starts_with("+++")) || (l.starts_with('-') && !l.starts_with("---")))
}

/// A unified diff's file header and its hunks.
fn split_hunks(p: &str) -> (String, Vec<&str>) {
    let mut head = String::new();
    let mut starts = Vec::new();
    let mut pos = 0;
    for line in p.split_inclusive('\n') {
        if line.starts_with("@@") {
            starts.push(pos);
        } else if starts.is_empty() {
            head.push_str(line);
        }
        pos += line.len();
    }
    let hunks = starts.iter().enumerate().map(|(i, &a)| &p[a..starts.get(i + 1).copied().unwrap_or(p.len())]).collect();
    (head, hunks)
}

/// At most PATCH_LINES lines of a patch.
fn clip_patch(p: String) -> String {
    let n = p.lines().count();
    if n <= PATCH_LINES {
        return p;
    }
    let mut out: String = p.split_inclusive('\n').take(PATCH_LINES).collect();
    out.push_str(&format!("… {} more line(s) of this patch\n", n - PATCH_LINES));
    out
}

const PATCH_LINES: usize = 60;

/// Paths in `paths` that did not exist before the change.
fn t_files_new(paths: &[String], old: &FlatTree) -> Vec<String> {
    paths.iter().filter(|p| old.get(p.as_str()).is_none() && !is_catalog(p)).cloned().collect()
}

fn clip_line(s: &str, n: usize) -> String {
    let l = s.lines().next().unwrap_or("");
    if l.chars().count() <= n { l.to_string() } else { format!("{}…", l.chars().take(n).collect::<String>()) }
}

fn status_word(s: SymbolStatus) -> &'static str {
    match s {
        SymbolStatus::Added => "added",
        SymbolStatus::Removed => "removed",
        SymbolStatus::Modified => "modified",
        SymbolStatus::Renamed => "renamed",
    }
}

fn is_catalog(path: &str) -> bool {
    path.ends_with(".po") || path.ends_with(".pot")
}

fn blob(repo: &Repo, flat: &FlatTree, path: &str) -> Vec<u8> {
    flat.get(path).and_then(|e| repo.get_kind(e.id, ObjectKind::Blob).ok()).unwrap_or_default()
}

fn file_id(repo: &Repo, c: Option<&Change>, path: &str) -> Option<ObjectId> {
    let c = c?;
    tree::lookup(repo, c.tree, path).ok().flatten().map(|e| e.id)
}

/// The change `precedent` would show for `file::name`: (id, change, files touched).
pub fn find(repo: &Repo, tip: ObjectId, file: &str, name: &str) -> Result<Option<(ObjectId, Change, usize)>> {
    let mut pick: Option<(ObjectId, Change, usize)> = None;
    for (n, (id, c)) in change::walk(repo, &[tip])?.into_iter().enumerate() {
        if n >= SCAN {
            break;
        }
        if c.parents.len() > 1 {
            continue;
        }
        let parent = c.parents.first().map(|p| Change::load(repo, *p)).transpose()?;
        if file_id(repo, Some(&c), file) == file_id(repo, parent.as_ref(), file) {
            continue; // file untouched: skip without computing the change's report
        }
        let t = touches(repo, id, &c)?;
        let hit = t.iter().any(|f| {
            f.path == file
                && f.symbols.iter().any(|s| symbol_matches(&s.path, name) && matches!(s.status, SymbolStatus::Added | SymbolStatus::Modified | SymbolStatus::Renamed))
        });
        if !hit {
            continue;
        }
        let wide = t.len();
        let better = pick.as_ref().is_none_or(|p| p.2 < 2 && wide >= 2);
        if better {
            pick = Some((id, c, wide));
        }
        if wide >= 2 {
            break;
        }
    }
    Ok(pick)
}

/// The recipe text for `file::name`, within about `budget` tokens.
pub fn precedent(repo: &Repo, tip: ObjectId, file: &str, name: &str, budget: usize) -> Result<String> {
    // 1. Find the change.
    let Some((id, c, _)) = find(repo, tip, file, name)? else { bail!("no change in the last {SCAN} added or modified {name} in {file}") };

    // 2. The target's own diff and what it introduced.
    let old_flat = match c.parents.first() {
        Some(p) => crate::flat_at(repo, Some(*p))?,
        None => FlatTree::new(),
    };
    let new_flat = tree::read_flat(repo, c.tree)?;
    let ident = Regex::new(r"[A-Za-z_][A-Za-z0-9_]{2,}")?;
    let target = symbol_patch(file, &blob(repo, &old_flat, file), &blob(repo, &new_flat, file), name, 2).unwrap_or_default();
    let mut keys = new_idents(&target, &ident);
    let bare = name.rsplit(['.', ':']).next().unwrap_or(name).to_string();
    keys.insert(bare.clone());

    // 3. Related symbols elsewhere in the change.
    let t = touches(repo, id, &c)?;
    let tt: Vec<String> = t.iter().map(|f| f.path.clone()).collect();
    let nsyms: usize = t.iter().map(|f| f.symbols.len()).sum();
    struct Part {
        score: usize,
        label: String,
        patch: String,
    }
    let mut parts: Vec<Part> = Vec::new();
    let mut rest: Vec<String> = Vec::new();
    let mut catalogs = 0;
    for f in &t {
        if is_catalog(&f.path) {
            catalogs += 1;
            continue;
        }
        let (o, n) = (blob(repo, &old_flat, &f.path), blob(repo, &new_flat, &f.path));
        let mut unrelated = Vec::new();
        let syms: Vec<_> = f.symbols.iter().filter(|s| !(f.path == file && symbol_matches(&s.path, name))).collect();
        if syms.is_empty() && f.path != file {
            // A file without symbol support (docs, config): whole-file diff if related.
            if let Some(p) = hx_core::worktree::unified_diff(&f.path, &o, &n, 2) {
                let hits = |h: &str| changed_lines(h).filter(|l| keys.iter().any(|k| l.contains(k.as_str()))).count();
                let score = hits(&p);
                if score > 0 {
                    // Only the hunks that mention the new names; prose ranks below code.
                    let (head, hunks) = split_hunks(&p);
                    let kept: Vec<&str> = hunks.iter().copied().filter(|h| hits(h) > 0).collect();
                    let p = format!("{head}{}{}", kept.concat(), if kept.len() < hunks.len() { format!("(+{} unrelated hunk(s))\n", hunks.len() - kept.len()) } else { String::new() });
                    parts.push(Part { score: 0, label: format!("{} (+{} -{})", f.path, f.added, f.removed), patch: clip_patch(p) });
                } else {
                    rest.push(format!("{} +{} -{}", f.path, f.added, f.removed));
                }
            }
            continue;
        }
        for s in syms {
            let Some(p) = symbol_patch(&f.path, &o, &n, &s.path, 2) else { continue };
            let words: HashSet<&str> = changed_lines(&p).flat_map(|l| ident.find_iter(l).map(|m| m.as_str())).collect();
            let mut score = keys.iter().filter(|k| words.contains(k.as_str())).count();
            if words.contains(bare.as_str()) {
                score += 3; // calls or names the target
            }
            let short = s.path.rsplit(['.', ':']).next().unwrap_or(&s.path);
            if short.len() > 3 && target.contains(short) {
                score += 2; // the target calls it
            }
            if short.starts_with("_debug") || short.starts_with("debug_") {
                score = 0; // throwaway debug hooks are not part of the recipe
            } else if score > 0 && crate::explore::is_test(&f.path) {
                score += 2; // the test is the part agents most often get wrong
            }
            if score > 0 {
                parts.push(Part { score, label: format!("{}::{} {}", f.path, s.path, status_word(s.status)), patch: clip_patch(p) });
            } else {
                unrelated.push(s.path.clone());
            }
        }
        if !unrelated.is_empty() {
            let shown: Vec<&str> = unrelated.iter().take(6).map(String::as_str).collect();
            rest.push(format!("{}: {}{}", f.path, shown.join(", "), if unrelated.len() > 6 { format!(" +{}", unrelated.len() - 6) } else { String::new() }));
        }
    }
    parts.sort_by_key(|p| std::cmp::Reverse(p.score));

    // 4. Print within the budget.
    let cap = budget.max(500) * 4;
    let mut out = format!(
        "precedent for {file}::{name}\nchange {} ({}) {} by {}: {}\n{} file(s), {} symbol(s) changed; showing the target and what shares its new names ({})\n",
        id.short(),
        &c.change_id[..c.change_id.len().min(12)],
        format_date(c.timestamp),
        c.author.split('<').next().unwrap_or(&c.author).trim(),
        c.summary(),
        t.len(),
        nsyms,
        { let mut k: Vec<&String> = keys.iter().collect(); k.sort(); k.truncate(12); k.into_iter().cloned().collect::<Vec<_>>().join(", ") },
    );
    out.push_str("\n== target\n");
    out.push_str(if target.is_empty() { "(no textual diff)\n" } else { &target });
    // Files the change created: their outline is the template for a new one.
    let mut created = t_files_new(&tt, &old_flat);
    created.retain(|f| {
        let base = f.rsplit('/').next().unwrap_or(f);
        !f.split('/').any(|c| c.starts_with('.') || matches!(c, "qa" | "tools" | "docs"))
            && !base.starts_with("qa_")
            && !base.starts_with("debug")
            // only files the recipe is about: some part of them shares the new names
            && parts.iter().any(|p| p.label.starts_with(&format!("{f}::")))
    });
    created.sort_by_key(|f| crate::explore::is_test(f)); // source first, then tests
    for f in created.into_iter().take(2) {
        let src = blob(repo, &new_flat, &f);
        let Some(syms) = hx_symbols::extract(&f, &src) else { continue };
        let lines = src.split(|&c| c == b'\n').count();
        let mut o = format!("\n== new file {f} ({lines} lines): outline, a template for a new one\n");
        let funcs: Vec<(usize, usize)> =
            syms.iter().filter(|s| matches!(s.kind.as_str(), "function" | "method")).map(|s| (s.start_line, s.end_line)).collect();
        let top = syms.iter().filter(|s| {
            !s.path.contains('.')
                && !s.path.contains("::")
                && !funcs.iter().any(|&(a, b)| a < s.start_line && s.end_line <= b)
        });
        for s in top.take(22) {
            o.push_str(&format!("{:>5} {}\n", s.start_line, clip_line(&s.signature, 110)));
        }
        if out.len() + o.len() < cap {
            out.push_str(&o);
        }
    }
    let mut left = Vec::new();
    for p in &parts {
        let block = format!("\n== {}\n{}", p.label, p.patch);
        if out.len() + block.len() > cap {
            left.push(p.label.clone());
            continue;
        }
        out.push_str(&block);
    }
    if !left.is_empty() {
        out.push_str(&format!("\nrelated, not shown (budget): {}\n", left.join(", ")));
    }
    if catalogs > 0 {
        out.push_str(&format!("\ntranslation catalogs: {catalogs} file(s) regenerated in this change\n"));
    }
    if !rest.is_empty() {
        out.push_str(&format!("\nalso in this change, unrelated: {}\n", rest.iter().take(12).cloned().collect::<Vec<_>>().join("; ")));
    }
    Ok(out)
}
