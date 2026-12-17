//! `hx explore`: the reading an agent does before a change, in one call.
//!
//! Given a few words about the task, rank every definition in the working
//! copy by how well it matches (names count more than bodies, rare words
//! more than common ones, definitions matching several words more than
//! one), then print, within a token budget:
//! 1. a map: for each file, the matching definitions with line ranges;
//! 2. the best definitions' code (whole when short; otherwise the
//!    signature and the matching lines), each with its callers;
//! 3. tests that refer to those files or definitions;
//! 4. docs that mention the words.
//!
//! Everything printed is meant to stay useful for the rest of the task, so
//! nothing is repeated and long things are cut with a pointer to `hx code`.

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::Result;
use hx_core::{Repo, worktree};
use hx_symbols::Symbol;

const MAX_FILE: usize = 4 << 20;
/// Definitions longer than this are shown as signature + matching lines.
const WHOLE_LINES: usize = 60;
// Code paths and identifiers are denser than prose. This is a byte limit,
// not a tokenizer dependency or a guarantee for every model's vocabulary.
const BYTES_PER_TOKEN: usize = 3;
const COMPACT_TOKENS: usize = 1500;

#[derive(Debug, Clone)]
pub struct ExploreOpts {
    pub terms: Vec<String>,
    /// Repo-relative path prefixes; empty = everything.
    pub paths: Vec<String>,
    /// Output size, in tokens (estimated at 3 bytes each).
    pub budget: usize,
}

struct File {
    path: String,
    lines: Vec<String>,
    syms: Vec<Symbol>,
    calls: Vec<hx_symbols::Call>,
}

struct Def {
    file: usize,
    sym: usize,
    score: f64,
    /// Own lines (children excluded) that contain a term, 1-based.
    hits: Vec<usize>,
}

fn is_doc(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.ends_with(".md") || p.ends_with(".txt") || p.ends_with(".rst")
}

pub(crate) fn is_test(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    p.split('/').any(|s| s == "test" || s == "tests" || s.starts_with("test_") || s.ends_with("_test") || s.contains(".test.") || s.contains("_test."))
        || p.contains("/test")
}

fn stem(path: &str) -> &str {
    let f = path.rsplit('/').next().unwrap_or(path);
    f.split('.').next().unwrap_or(f)
}

fn in_scope(path: &str, scope: &[String]) -> bool {
    scope.is_empty()
        || scope.iter().any(|s| {
            let s = s.trim_end_matches('/');
            s.is_empty() || s == "." || path == s || path.strip_prefix(s).is_some_and(|r| r.starts_with('/'))
        })
}

fn clip(s: &str, n: usize) -> String {
    let t = s.trim();
    if t.chars().count() > n { t.chars().take(n).collect::<String>() + "…" } else { t.to_string() }
}

/// File stems too common to tie a test to a file.
const COMMON_STEMS: &[&str] = &["main", "util", "utils", "index", "mod", "lib", "init", "core", "common", "app", "types", "test", "tests", "helpers", "config"];
/// Folders of one-off tooling, weighed down.
const TOOLING: &[&str] = &["qa", "tools", "bench", "benches", "examples", "scripts_dev"];

/// `notes_panel` -> `NotesPanel` (how many languages name the class of a file).
fn camel(stem: &str) -> String {
    stem.split(['_', '-']).filter(|p| !p.is_empty()).map(|p| {
        let mut c = p.chars();
        c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
    }).collect()
}

/// `k` occurs in `l` as a whole identifier.
fn has_word(l: &str, k: &str) -> bool {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut from = 0;
    while let Some(i) = l[from..].find(k) {
        let a = from + i;
        let b = a + k.len();
        if !l[..a].chars().next_back().is_some_and(ident) && !l[b..].chars().next().is_some_and(ident) {
            return true;
        }
        from = b;
    }
    false
}

/// Instruction files for agents, read for RULES.
const RULE_FILES: &[&str] = &["CLAUDE.md", "AGENTS.md", ".github/copilot-instructions.md", "CONTRIBUTING.md"];
/// Topics an agent always needs to get right, whatever the task.
const RULE_WORDS: &[&str] = &["test", "translat", "i18n", "l10n", "lint", "format", "commit", "changelog", "string"];

/// Run the exploration; the result is text for the agent.
pub fn explore(repo: &Repo, opts: &ExploreOpts) -> Result<String> {
    explore_with_detail(repo, opts, Detail::Auto)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detail {
    Auto,
    Compact,
    Full,
}

pub fn explore_with_detail(repo: &Repo, opts: &ExploreOpts, detail: Detail) -> Result<String> {
    let terms: Vec<String> = opts.terms.iter().map(|t| t.trim().to_lowercase()).filter(|t| t.len() >= 2).collect();
    if terms.is_empty() {
        anyhow::bail!("give a few words about the task, e.g. hx explore login rate limit");
    }
    let work = worktree::scan(repo, false)?;
    let mut files: Vec<File> = Vec::new();
    let mut docs: Vec<(String, Vec<String>)> = Vec::new();
    let mut tests: Vec<(String, Vec<String>)> = Vec::new();
    for path in work.keys() {
        if !in_scope(path, &opts.paths) {
            continue;
        }
        let code = hx_symbols::language_for_path(path).is_some();
        let doc = is_doc(path);
        let test = is_test(path);
        if !code && !doc && !test {
            continue;
        }
        let Ok(data) = worktree::read_file(repo, path) else { continue };
        if data.len() > MAX_FILE || data[..data.len().min(8000)].contains(&0) {
            continue;
        }
        let text = String::from_utf8_lossy(&data);
        let lines: Vec<String> = text.lines().map(str::to_string).collect();
        if test {
            tests.push((path.clone(), lines.clone()));
        }
        let lower = text.to_lowercase();
        if !terms.iter().any(|t| lower.contains(t.as_str())) {
            continue;
        }
        if doc {
            docs.push((path.clone(), lines));
            continue;
        }
        if test {
            continue;
        }
        if let Some(a) = hx_symbols::analyze(path, &data) {
            files.push(File { path: path.clone(), lines, syms: a.symbols, calls: a.calls });
        }
    }

    // Score definitions on their own lines (a class doesn't win by its methods).
    let mut defs: Vec<Def> = Vec::new();
    let mut df: HashMap<&str, usize> = HashMap::new();
    type Raw = (usize, usize, Vec<bool>, Vec<usize>, Vec<usize>); // file, sym, in_name, counts, hit lines
    let mut raw: Vec<Raw> = Vec::new();
    for (fi, f) in files.iter().enumerate() {
        for (si, s) in f.syms.iter().enumerate() {
            let children: Vec<(usize, usize)> = f
                .syms
                .iter()
                .filter(|c| c.start_line >= s.start_line && c.end_line <= s.end_line && (c.start_line, c.end_line) != (s.start_line, s.end_line))
                .map(|c| (c.start_line, c.end_line))
                .collect();
            let name = s.path.to_lowercase();
            let in_name: Vec<bool> = terms.iter().map(|t| name.contains(t.as_str())).collect();
            let mut counts = vec![0usize; terms.len()];
            let mut hits = Vec::new();
            for n in s.start_line..=s.end_line.min(f.lines.len()) {
                if children.iter().any(|&(a, b)| a <= n && n <= b) {
                    continue;
                }
                let l = f.lines[n - 1].to_lowercase();
                let mut any = false;
                for (ti, t) in terms.iter().enumerate() {
                    if l.contains(t.as_str()) {
                        counts[ti] += 1;
                        any = true;
                    }
                }
                if any {
                    hits.push(n);
                }
            }
            if in_name.iter().any(|&b| b) || counts.iter().any(|&c| c > 0) {
                for (ti, t) in terms.iter().enumerate() {
                    if in_name[ti] || counts[ti] > 0 {
                        *df.entry(t.as_str()).or_default() += 1;
                    }
                }
                raw.push((fi, si, in_name, counts, hits));
            }
        }
    }
    let total = raw.len().max(1) as f64;
    for (fi, si, in_name, counts, hits) in raw {
        let s = &files[fi].syms[si];
        let mut score = 0.0;
        let mut distinct = 0;
        for (ti, t) in terms.iter().enumerate() {
            if !in_name[ti] && counts[ti] == 0 {
                continue;
            }
            distinct += 1;
            let idf = (1.0 + total / (*df.get(t.as_str()).unwrap_or(&1) as f64)).ln();
            score += idf * (if in_name[ti] { 4.0 } else { 0.0 } + (1.0 + counts[ti] as f64).ln());
        }
        score *= 1.0 + 0.6 * (distinct as f64 - 1.0);
        let len = (s.end_line + 1 - s.start_line) as f64;
        score /= 1.0 + 0.8 * (len / 40.0).sqrt();
        let path = files[fi].path.as_str();
        // A file stem plus an exact symbol is a stronger signal than a
        // consumer which happens to mention many of the same fields.
        let file_name = stem(path);
        if !COMMON_STEMS.contains(&file_name)
            && terms.iter().any(|t| file_name.eq_ignore_ascii_case(t))
            && terms.iter().any(|t| !file_name.eq_ignore_ascii_case(t) && s.name.eq_ignore_ascii_case(t))
        {
            score *= 2.0;
        }
        if path.split('/').any(|c| c.starts_with('.') || matches!(c, "qa" | "tools" | "scripts_dev" | "bench" | "benches" | "examples" | "vendor" | "third_party")) {
            score *= 0.4;
        }
        if s.name.starts_with("_debug") || s.name.starts_with("debug_") {
            score *= 0.3;
        }
        // Hit lines, rarest words first, so a long body shows what is special in it.
        let mut hits = hits;
        if hits.len() > 14 {
            let lines = &files[fi].lines;
            let weight = |n: &usize| -> usize {
                let l = lines[*n - 1].to_lowercase();
                terms.iter().filter(|t| l.contains(t.as_str())).map(|t| total as usize / df.get(t.as_str()).copied().unwrap_or(1).max(1)).sum()
            };
            hits.sort_by_key(|n| std::cmp::Reverse(weight(n)));
            hits.truncate(14);
            hits.sort();
        }
        defs.push(Def { file: fi, sym: si, score, hits });
    }
    defs.sort_by(|a, b| b.score.total_cmp(&a.score));
    // Coverage: the best definition for each word (rarest word first) goes
    // right after the top three, so a rare but decisive word isn't drowned.
    {
        let mut idx: Vec<usize> = (0..terms.len()).collect();
        idx.sort_by_key(|&ti| df.get(terms[ti].as_str()).copied().unwrap_or(usize::MAX));
        let mut lift: Vec<usize> = Vec::new();
        for ti in idx {
            let t = terms[ti].as_str();
            if let Some(k) = defs.iter().position(|d| {
                let f = &files[d.file];
                let s = &f.syms[d.sym];
                s.path.to_lowercase().contains(t) || d.hits.iter().any(|&n| f.lines[n - 1].to_lowercase().contains(t))
            }) && k > 3
                && !lift.contains(&k)
            {
                lift.push(k);
            }
        }
        lift.sort_unstable_by(|a, b| b.cmp(a));
        let moved: Vec<Def> = lift.iter().map(|&k| defs.remove(k)).collect();
        let at = defs.len().min(3);
        for d in moved.into_iter().rev() {
            defs.insert(at, d);
        }
    }

    // C++ direct initialization can be parsed as a nested prototype. Its
    // qualified name inherits every match on the enclosing function.
    // Keep such locals discoverable without letting them displace the body.
    defs.sort_by_key(|d| {
        let f = &files[d.file];
        let sym = &f.syms[d.sym];
        let named = terms.iter().any(|t| sym.name.eq_ignore_ascii_case(t) || sym.path.eq_ignore_ascii_case(t));
        let nested = sym.path.contains("::") && f.syms.iter().any(|parent| {
            matches!(parent.kind.as_str(), "function" | "method")
                && parent.start_line < sym.start_line && parent.end_line >= sym.end_line
        });
        // Preserve the existing relevance score within tiers. An exact
        // match on one generic word must not put a module declaration
        // ahead of a body matching several independent terms.
        if nested && !named {
            2
        } else if !nested && (sym.kind == "prototype" || (sym.kind == "module" && sym.start_line == sym.end_line)) {
            1
        } else {
            0
        }
    });

    let budget = opts.budget.saturating_mul(BYTES_PER_TOKEN);
    // The short form is mostly paths, underscores and line numbers.
    let compact_budget = budget.saturating_sub(opts.budget / 2);
    let mut out = String::new();
    let nfiles = defs.iter().map(|d| d.file).collect::<HashSet<_>>().len();
    out.push_str(&format!("explore {}: {} definitions in {} files match\n", terms.join(" "), defs.len(), nfiles));
    if defs.is_empty() && docs.is_empty() {
        out.push_str("nothing matches; try other words, or hx grep <regex>\n");
        return Ok(bounded(out, budget));
    }

    // 0. Memory: what earlier agents learned about this code or these words.
    let relevant: Vec<(String, String)> =
        defs.iter().take(24).map(|d| (files[d.file].path.clone(), files[d.file].syms[d.sym].path.clone())).collect();
    crate::memory::note_explore(repo, &terms);
    // Avoid building the repository-wide graph and precedent when they
    // cannot fit. Each location stands alone even for very large files.
    if detail == Detail::Compact || (detail == Detail::Auto && opts.budget <= COMPACT_TOKENS) {
        let budget = compact_budget;
        let mut compact = format!("MAP {} definitions in {nfiles} files\n", defs.len());
        let mut add = |line: String, cap: usize| {
            if compact.len() + line.len() <= cap {
                compact.push_str(&line);
            }
        };
        for (i, d) in defs.iter().take(24).enumerate() {
            let file = &files[d.file];
            let sym = &file.syms[d.sym];
            let line = format!("{}::{} {}-{}\n", file.path, sym.path, sym.start_line, sym.end_line);
            add(line, if i < 3 { budget } else { budget / 2 });
        }
        for rule in rules(repo, &terms, 1) {
            add(format!("RULE {rule}\n"), budget);
        }
        for (kind, group) in [("TEST", &tests), ("DOC", &docs)] {
            for (path, lines) in group {
                if let Some(i) = lines.iter().position(|l| {
                    let lower = l.to_lowercase();
                    terms.iter().any(|t| lower.contains(t))
                }) {
                    add(format!("{kind} {path}:{} {}\n", i + 1, clip(&lines[i], 90)), budget);
                    break;
                }
            }
        }
        let memory = crate::memory::recall(repo, &terms, &relevant);
        if let Some(fact) = memory.lines().find(|l| l.starts_with("- ")) {
            add(format!("MEMORY {}\n", clip(fact, 200)), budget);
        }
        for d in defs.iter().take(3) {
            let file = &files[d.file];
            for &n in d.hits.iter().take(3) {
                add(format!("{}:{n} {}\n", file.path, clip(&file.lines[n - 1], 120)), budget);
            }
        }
        return Ok(bounded(compact, budget));
    }
    out.push_str(&crate::memory::recall(repo, &terms, &relevant));

    // 1. Map, best files first, capped to an eighth of the budget.
    let mut by_file: BTreeMap<usize, (f64, Vec<&Def>)> = BTreeMap::new();
    for d in &defs {
        let e = by_file.entry(d.file).or_insert((0.0, Vec::new()));
        e.0 += d.score;
        e.1.push(d);
    }
    let mut order: Vec<(usize, f64)> = by_file.iter().map(|(&f, (s, _))| (f, *s)).collect();
    order.sort_by(|a, b| b.1.total_cmp(&a.1));
    out.push_str("\nMAP (file: matching definitions, best first)\n");
    let map_cap = budget / 8;
    let map_start = out.len();
    let top = order.first().map(|o| o.1).unwrap_or(0.0);
    for (n, &(fi, fs)) in order.iter().enumerate() {
        if n >= 25 || fs < top * 0.04 {
            out.push_str(&format!("… {} more file(s) with weaker matches\n", order.len() - n));
            break;
        }
        let f = &files[fi];
        let ds = &by_file[&fi].1;
        let names: Vec<String> =
            ds.iter().take(10).map(|d| { let s = &f.syms[d.sym]; format!("{} {}-{}", s.path, s.start_line, s.end_line) }).collect();
        let remaining = map_cap.saturating_sub(out.len() - map_start);
        let mut shown = names.len();
        let line = loop {
            let more = if ds.len() > shown { format!(", +{} more", ds.len() - shown) } else { String::new() };
            let line = format!("{} ({} lines): {}{more}\n", f.path, f.lines.len(), names[..shown].join(", "));
            if line.len() <= remaining || shown <= 1 {
                break line;
            }
            shown -= 1;
        };
        if out.len() - map_start + line.len() > map_cap {
            out.push_str(&format!("… {} more file(s)\n", order.len() - n));
            break;
        }
        out.push_str(&line);
    }

    // 1a. WIRING, from the relation graph (the map Studio draws): every
    // other file that imports or calls the best files, with the function and
    // line, so the places a change must be hooked into are known up front
    // instead of found with greps and reads.
    {
        let mut cache = crate::graph::AnalysisCache::new();
        if let Ok(g) = crate::graph::build(repo, &work, &mut cache) {
            let tops: Vec<&str> = order.iter().take(5).map(|&(fi, _)| files[fi].path.as_str()).collect();
            let cap = budget / 6;
            let mut sec = String::new();
            for top in &tops {
                // from file -> [(symbol in from, line, symbol in top)]
                let mut users: BTreeMap<&str, Vec<String>> = BTreeMap::new();
                const COMMON: &[&str] = &["add", "get", "set", "keys", "has", "size", "parse", "count", "rows", "load", "save", "open", "close", "new", "init", "_init", "ready", "_ready", "update", "name", "text", "value", "remove", "clear", "find", "run"];
                let noise = |f: &str| f.split('/').any(|seg| seg.starts_with('.') || seg.starts_with("qa") || seg == "tools" || seg == "bench");
                let edges: Vec<&crate::graph::Edge> = g
                    .edges
                    .iter()
                    .filter(|e| e.to == *top && e.from != *top && !noise(&e.from))
                    .filter(|e| !e.from_symbol.as_deref().is_some_and(|f| f.contains("_debug") || f.contains("debug_")))
                    .filter(|e| !e.to_symbol.as_deref().is_some_and(|t| COMMON.contains(&t.rsplit(['.', ':']).next().unwrap_or(t))))
                    .collect();
                // A hub every script imports says nothing about where to hook in.
                let user_files: std::collections::BTreeSet<&str> = edges.iter().map(|e| e.from.as_str()).collect();
                if user_files.len() > 15 {
                    sec.push_str(&format!("{top}: used by {} files (a hub; its users are not listed)
", user_files.len()));
                    continue;
                }
                for e in edges {
                    let v = users.entry(e.from.as_str()).or_default();
                    let at = match (&e.from_symbol, e.line) {
                        (Some(f), Some(l)) => format!("{f}:{l}"),
                        (Some(f), None) => f.clone(),
                        (None, Some(l)) => format!("L{l}"),
                        (None, None) => "import".into(),
                    };
                    let item = match &e.to_symbol {
                        Some(t) => format!("{at} → {}", t.rsplit(['.', ':']).next().unwrap_or(t)),
                        None => at,
                    };
                    if !v.contains(&item) {
                        v.push(item);
                    }
                }
                if users.is_empty() {
                    continue;
                }
                // Code users first, tests after; most uses first.
                let mut us: Vec<(&str, Vec<String>)> = users.into_iter().collect();
                us.sort_by_key(|(f, v)| (is_test(f), std::cmp::Reverse(v.len())));
                let mut block = format!("{top} is used by:\n");
                let mut tests_shown = 0;
                for (f, v) in us.iter().take(8) {
                    // Each file gets its share, so one busy file can't crowd out the rest.
                    if block.len() > cap / 4 {
                        block.push_str("  …\n");
                        break;
                    }
                    let more = if v.len() > 6 { format!(" +{}", v.len() - 6) } else { String::new() };
                    block.push_str(&format!("  {f}{}: {}{more}\n", if is_test(f) { " (test)" } else { "" }, v[..v.len().min(6)].join(", ")));
                    // What that test asserts about it: the lines a change to it may break.
                    if is_test(f)
                        && tests_shown < 3
                        && let Some((_, tl)) = tests.iter().find(|(p, _)| p == f)
                    {
                        let a = test_asserts(tl, top);
                        if !a.is_empty() {
                            tests_shown += 1;
                        }
                        for l in a.iter().take(3) {
                            block.push_str(&format!("      {}\n", clip(l, 120)));
                        }
                        if a.len() > 3 {
                            block.push_str(&format!("      … {} more assert(s)\n", a.len() - 3));
                        }
                    }
                }
                if us.len() > 8 {
                    block.push_str(&format!("  … {} more file(s)\n", us.len() - 8));
                }
                if sec.len() + block.len() > cap {
                    continue;
                }
                sec.push_str(&block);
            }
            if !sec.is_empty() {
                out.push_str("\nWIRING (from the relation graph: who imports or calls the best files, and what their tests assert about them; hook your change in the same places, and update those asserts in the same hx edit when it changes what they see)\n");
                out.push_str(&sec);
            }
        }
    }

    // 1b. Every use of the rarest word in the relevant files: where the
    // task's event or concept flows through the code (agents grep for it next).
    {
        let rare = terms
            .iter()
            .filter(|t| df.get(t.as_str()).copied().unwrap_or(0) > 0)
            .min_by_key(|t| df.get(t.as_str()).copied().unwrap_or(usize::MAX));
        if let Some(rare) = rare {
            let mut lines_out: Vec<String> = Vec::new();
            let mut total = 0usize;
            for &(fi, _) in order.iter() {
                let f = &files[fi];
                if f.path.split('/').any(|c| c.starts_with('.') || matches!(c, "qa" | "tools" | "ops" | "scripts_dev" | "bench" | "benches" | "examples" | "vendor" | "third_party" | "docs")) {
                    continue;
                }
                let mut last_def = String::new();
                for (i, l) in f.lines.iter().enumerate() {
                    let low = l.to_lowercase();
                    if !low.contains(rare.as_str()) {
                        continue;
                    }
                    let t = l.trim_start();
                    if t.starts_with('#') || t.starts_with("//") || t.starts_with("--") {
                        continue;
                    }
                    total += 1;
                    if lines_out.len() >= 40 {
                        continue;
                    }
                    let n = i + 1;
                    let inner = f.syms.iter().filter(|s| s.start_line <= n && n <= s.end_line).min_by_key(|s| s.end_line - s.start_line);
                    if inner.is_some_and(|s| s.name.starts_with("_debug") || s.name.starts_with("debug_")) {
                        continue;
                    }
                    let def = inner
                        .map(|s| format!("{} {}-{}", s.path, s.start_line, s.end_line))
                        .unwrap_or_else(|| "(top level)".into());
                    let here = format!("{}::{def}", f.path);
                    if here != last_def {
                        lines_out.push(format!("  {here}"));
                        last_def = here;
                    }
                    lines_out.push(format!("    {n}: {}", clip(t, 150)));
                }
            }
            if !lines_out.is_empty() {
                out.push_str(&format!("\nWHERE \"{rare}\" IS USED (code, comments left out; {total} line(s){})\n", if total > 40 { ", first 40" } else { "" }));
                for l in &lines_out {
                    out.push_str(l);
                    out.push('\n');
                }
            }
        }
    }

    // 2b. The recipe: the newest past change that extended one of the best
    // definitions, trimmed to its related parts. Copying it is usually the
    // shortest way to do the task the way the project does things.
    let mut recipe = String::new();
    if let Ok(head) = repo.head()
        && let Some(tip) = head.id
    {
        let top: Vec<(&str, &str)> = defs
            .iter()
            .take(16)
            .map(|d| (files[d.file].path.as_str(), files[d.file].syms[d.sym].path.as_str()))
            .collect();
        let mut seen_changes = HashSet::new();
        let mut best: Option<((usize, i64), usize)> = None;
        for (k, d) in defs.iter().enumerate().take(14) {
            let f = &files[d.file];
            let s = &f.syms[d.sym];
            if !matches!(s.kind.as_str(), "function" | "method") || s.name.starts_with("_debug") {
                continue;
            }
            let Ok(Some((id, c, wide))) = crate::precedent::find(repo, tip, &f.path, &s.path) else { continue };
            if wide < 3 || !seen_changes.insert(id) {
                continue;
            }
            let Ok(t) = crate::heat::touches(repo, id, &c) else { continue };
            let covered = top
                .iter()
                .map(|(fp, sp)| {
                    // Extending existing code is the closer analogy than creating it.
                    let st = t.iter().filter(|tf| tf.path == *fp).flat_map(|tf| tf.symbols.iter()).find(|x| x.path == *sp).map(|x| x.status);
                    match st {
                        Some(hx_symbols::SymbolStatus::Modified) => 3,
                        Some(_) => 1,
                        None => 0,
                    }
                })
                .sum::<usize>();
            let key = (covered, c.timestamp);
            if std::env::var_os("HX_DEBUG").is_some() {
                eprintln!("recipe candidate {}::{} -> {} covered {covered}", f.path, s.path, id.short());
            }
            if best.is_none_or(|b| key > b.0) {
                best = Some((key, k));
            }
        }
        if let Some((_, k)) = best {
            let d = &defs[k];
            let (f, s) = (&files[d.file], &files[d.file].syms[d.sym]);
            if let Ok(text) = crate::precedent::precedent(repo, tip, &f.path, &s.path, opts.budget / 2) {
                recipe = format!("\nPRECEDENT (how the project last extended this code; follow the same steps)\n{text}");
            }
        }
    }

    // 2. Code, best definitions first, until the budget (minus the recipe and
    // room for tests, docs and rules) is used.
    let code_cap = budget.saturating_sub(6000).saturating_sub(recipe.len()).saturating_sub(out.len() / 3);
    out.push_str("\nCODE (best matches; longer ones show only matching lines)\n");
    let mut shown: Vec<&Def> = Vec::new();
    let mut skipped: Vec<&Def> = Vec::new();
    for d in &defs {
        let f = &files[d.file];
        let s = &f.syms[d.sym];
        let len = s.end_line + 1 - s.start_line;
        let mut block = format!("{}:{}-{} {} {}\n", f.path, s.start_line, s.end_line, s.kind, s.path);
        if len <= WHOLE_LINES {
            for n in s.start_line..=s.end_line.min(f.lines.len()) {
                block.push_str(&format!("{n} {}\n", f.lines[n - 1]));
            }
        } else {
            block.push_str(&format!("{} {}\n", s.start_line, f.lines[s.start_line - 1]));
            let mut last = s.start_line;
            for &n in d.hits.iter().filter(|&&n| n != s.start_line).take(14) {
                if n > last + 1 {
                    block.push_str("   …\n");
                }
                block.push_str(&format!("{n} {}\n", clip(&f.lines[n - 1], 200)));
                last = n;
            }
            block.push_str(&format!("   … {len} lines in all: hx code {}::{}\n", f.path, s.path));
        }
        // Callers within the files that matched.
        let mut callers: Vec<String> = Vec::new();
        for g in &files {
            for c in g.calls.iter().filter(|c| c.name == s.name) {
                if let Some(from) = &c.from
                    && from != &s.path
                {
                    let tag = if g.path == f.path { format!("{from}:{}", c.line) } else { format!("{}::{from}:{}", g.path, c.line) };
                    if !callers.contains(&tag) {
                        callers.push(tag);
                    }
                }
            }
        }
        if !callers.is_empty() {
            let more = if callers.len() > 6 { format!(" +{}", callers.len() - 6) } else { String::new() };
            block.push_str(&format!("   called from: {}{more}\n", callers[..callers.len().min(6)].join(", ")));
        }
        if out.len() + block.len() > code_cap {
            skipped.push(d);
            continue;
        }
        out.push_str(&block);
        shown.push(d);
    }
    if !skipped.is_empty() {
        let names: Vec<String> = skipped.iter().take(15).map(|d| format!("{}::{}", files[d.file].path, files[d.file].syms[d.sym].path)).collect();
        out.push_str(&format!(
            "not shown ({}): {}{}\n",
            skipped.len(),
            names.join(", "),
            if skipped.len() > 15 { ", …" } else { "" }
        ));
    }

    // 3. Tests that name the files or definitions shown, as whole words
    // (a file stem `main` must not match `remaining`), ranked by how rare
    // the names they use are; lines that assert on them first.
    let mut keys: Vec<String> = Vec::new();
    let add_key = |k: String, keys: &mut Vec<String>| {
        if k.len() >= 4 && !COMMON_STEMS.contains(&k.to_lowercase().as_str()) && !keys.contains(&k) {
            keys.push(k);
        }
    };
    for d in &shown {
        let f = &files[d.file];
        let st = stem(&f.path).to_string();
        add_key(camel(&st), &mut keys);
        add_key(st, &mut keys);
        let n = f.syms[d.sym].name.clone();
        if n.len() >= 6 {
            add_key(n, &mut keys);
        }
    }
    let tests_in_scope: Vec<&(String, Vec<String>)> = tests.iter().filter(|(p, _)| !p.split('/').any(|c| c.starts_with('.'))).collect();
    // Document frequency of each key over the test files: a name most tests
    // use says little about any one of them.
    let mut kdf: HashMap<&str, usize> = HashMap::new();
    let mut hits_of: Vec<Vec<(usize, Vec<usize>)>> = Vec::new(); // per test: (line, keys on it)
    for (_, lines) in &tests_in_scope {
        let mut per: Vec<(usize, Vec<usize>)> = Vec::new();
        let mut found: HashSet<usize> = HashSet::new();
        for (li, l) in lines.iter().enumerate() {
            let ks: Vec<usize> = keys.iter().enumerate().filter(|(_, k)| has_word(l, k)).map(|(ki, _)| ki).collect();
            if !ks.is_empty() {
                found.extend(ks.iter().copied());
                per.push((li, ks));
            }
        }
        for k in found {
            *kdf.entry(keys[k].as_str()).or_default() += 1;
        }
        hits_of.push(per);
    }
    let nt = tests_in_scope.len().max(1) as f64;
    let idf = |k: &str| (nt / (1.0 + *kdf.get(k).unwrap_or(&0) as f64)).ln().max(0.05);
    let mut ranked: Vec<(f64, usize)> = Vec::new();
    for (ti, (path, _)) in tests_in_scope.iter().enumerate() {
        let per = &hits_of[ti];
        if per.is_empty() {
            continue;
        }
        let distinct: HashSet<usize> = per.iter().flat_map(|(_, ks)| ks.iter().copied()).collect();
        let mut score: f64 = distinct.iter().map(|&k| idf(&keys[k])).sum::<f64>() + (per.len() as f64).ln_1p() * 0.3;
        let name = stem(path).to_lowercase();
        if terms.iter().any(|t| name.contains(t.as_str())) {
            score += 1.5;
        }
        if TOOLING.iter().any(|t| path.split('/').any(|c| c == *t)) {
            score *= 0.4;
        }
        ranked.push((score, ti));
    }
    ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then(a.1.cmp(&b.1)));
    let tcount = ranked.len();
    let mut tblock = String::new();
    for &(_, ti) in ranked.iter().take(8) {
        let (path, lines) = tests_in_scope[ti];
        let per = &hits_of[ti];
        let asserting = |l: &str| ["require(", "assert", "expect(", "check(", "==", "is_equal"].iter().any(|w| l.contains(w));
        let mut pick: Vec<&(usize, Vec<usize>)> = per.iter().filter(|(li, _)| asserting(&lines[*li])).collect();
        pick.extend(per.iter().filter(|(li, _)| !asserting(&lines[*li])));
        let mut pick: Vec<usize> = pick.iter().take(4).map(|(li, _)| *li).collect();
        pick.sort_unstable();
        let sample: Vec<String> = pick.iter().map(|li| format!("{}: {}", li + 1, clip(lines[*li].trim(), 130))).collect();
        tblock.push_str(&format!("{path} ({} lines, {} refs): {}\n", lines.len(), per.len(), sample.join(" | ")));
    }
    if tcount > 0 {
        out.push_str(&format!("\nTESTS that use these ({tcount}, best first){}\n", if tcount > 8 { ", first 8" } else { "" }));
        out.push_str(&tblock);
    }

    // 4. Docs that mention the words, best line each.
    let mut dl: Vec<(usize, String)> = Vec::new();
    for (path, lines) in &docs {
        let mut best = (0usize, 0usize);
        let mut count = 0;
        for (i, l) in lines.iter().enumerate() {
            let low = l.to_lowercase();
            let k = terms.iter().filter(|t| low.contains(t.as_str())).count();
            if k > 0 {
                count += 1;
                if k > best.0 {
                    best = (k, i);
                }
            }
        }
        if count > 0 {
            dl.push((count, format!("{path}: {count} line(s); {}: {}", best.1 + 1, clip(&lines[best.1], 120))));
        }
    }
    if !dl.is_empty() {
        dl.sort_by_key(|x| std::cmp::Reverse(x.0));
        out.push_str("\nDOCS\n");
        for (_, l) in dl.iter().take(6) {
            out.push_str(l);
            out.push('\n');
        }
    }
    // 5. The project's own rules for agents: lines about the task's words
    // or about tests, translation, formatting and commits.
    let rules = rules(repo, &terms, 8);
    if !rules.is_empty() {
        out.push_str("\nRULES (the project's instructions for agents, lines that bear on this)\n");
        for r in &rules {
            out.push_str(r);
            out.push('\n');
        }
    }
    out.push_str(&recipe);

    out.push_str("\nnext: ONE hx code call with every other definition you need (several FILE::NAME targets), then ONE hx edit with all the changes and new files (no Read or editor calls needed; see hx --help)\n");
    Ok(bounded(reorder(&out, budget), budget))
}

fn bounded(mut text: String, limit: usize) -> String {
    if text.len() > limit {
        const MORE: &str = "…\n";
        let stop = limit.saturating_sub(MORE.len());
        text.truncate(text[..text.floor_char_boundary(stop)].rfind('\n').map_or(0, |i| i + 1));
        if limit >= MORE.len() {
            text.push_str(MORE);
        }
    }
    text
}


/// The firm, bulleted lines of the project's instruction files for agents
/// (CLAUDE.md, AGENTS.md, ...) that bear on `terms` or on tests,
/// translation, formatting and commits: `file:line text`, at most `per_file`
/// from each file.
pub(crate) fn rules(repo: &Repo, terms: &[String], per_file: usize) -> Vec<String> {
    let mut seen_rules: HashSet<String> = HashSet::new();
    RULE_FILES
        .iter()
        .filter_map(|p| std::fs::read_to_string(repo.root().join(p)).ok().map(|t| (p, t)))
        .flat_map(|(p, t)| {
            let lines: Vec<&str> = t.lines().collect();
            let mut scored: Vec<(usize, usize)> = lines
                .iter()
                .enumerate()
                .map(|(i, l)| {
                    let low = l.to_lowercase();
                    let task = terms.iter().filter(|w| low.contains(w.as_str())).count();
                    let generic = RULE_WORDS.iter().filter(|w| low.contains(*w)).count();
                    let firm = ["must", "never", "always", "every ", "run `", "don't", "do not", "keep "].iter().any(|w| low.contains(w));
                    let bullet = { let x = l.trim_start(); x.starts_with("- ") || x.starts_with("* ") || x.starts_with("> ") };
                    (i, if firm && bullet && l.len() < 900 { task * 2 + generic * 2 } else { 0 })
                })
                .filter(|&(_, sc)| sc >= 2)
                .collect();
            scored.sort_by_key(|&(i, sc)| (std::cmp::Reverse(sc), i));
            let mut keep: Vec<usize> = scored.iter().take(per_file).map(|&(i, _)| i).collect();
            keep.sort_unstable();
            keep.into_iter()
                .filter_map(|i| {
                    // The whole bullet: its continuation lines are indented.
                    let mut l = lines[i].trim().to_string();
                    for next in lines[i + 1..].iter().take(6) {
                        if !next.starts_with("  ") || next.trim().is_empty() || next.trim_start().starts_with("- ") {
                            break;
                        }
                        l.push(' ');
                        l.push_str(next.trim());
                    }
                    seen_rules.insert(l.clone()).then(|| format!("{p}:{} {}", i + 1, clip(&l, 500)))
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// `x = ...` / `var x: T = ...` / `const X = ...`: the name and the value.
fn assigned(line: &str) -> Option<(&str, &str)> {
    let t = line.trim_start();
    let t = ["var ", "let ", "const ", "local ", "static var "].iter().find_map(|k| t.strip_prefix(k)).unwrap_or(t);
    let eq = t.find('=')?;
    if t[eq..].starts_with("==") || (eq > 0 && matches!(t.as_bytes()[eq - 1], b'!' | b'<' | b'>' | b'=' | b':')) {
        return None;
    }
    let lhs = t[..eq].split(':').next()?.trim();
    (!lhs.is_empty() && lhs.chars().all(|c| c.is_alphanumeric() || c == '_')).then_some((lhs, &t[eq + 1..]))
}

fn words(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty())
}

/// The assertions a test makes on what it builds from `file`: names bound
/// to it (`const P = preload("…/file")`), objects made from those, values
/// read from those objects, then the assert lines that use any of them.
/// What an agent otherwise greps for when its change alters what the test sees.
fn test_asserts(lines: &[String], file: &str) -> Vec<String> {
    let base = file.rsplit('/').next().unwrap_or(file);
    let mut names: Vec<&str> = lines.iter().filter(|l| l.contains(base)).filter_map(|l| assigned(l)).map(|(n, _)| n).collect();
    if names.is_empty() {
        return Vec::new();
    }
    for _ in 0..2 {
        for l in lines {
            if let Some((n, rhs)) = assigned(l)
                && !names.contains(&n)
                && words(rhs).any(|w| names.contains(&w))
            {
                names.push(n);
            }
        }
    }
    let is_check = |t: &str| ["require(", "assert", "expect(", "check(", "_check(", "ok("].iter().any(|k| t.starts_with(k)) || t.contains(".assert");
    let mut out = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim();
        if is_check(t) && words(t).any(|w| names.contains(&w)) {
            out.push(format!("L{} {}", i + 1, clip(t, 150)));
        }
    }
    out
}

/// Most useful sections first, for agents that read only the top of the
/// output: rules, the recipe, code, tests, docs, then the map.
fn reorder(out: &str, budget: usize) -> String {
    const ORDER: &[&str] = &["\nMEMORY", "\nRULES", "\nWHERE", "\nPRECEDENT", "\nWIRING", "\nCODE", "\nTESTS", "\nDOCS", "\nMAP", "\nnext:"];
    let mut starts: Vec<(usize, usize)> = ORDER.iter().enumerate().filter_map(|(k, h)| out.find(h).map(|i| (i, k))).collect();
    starts.sort_unstable();
    let Some(&(first, _)) = starts.first() else { return out.to_string() };
    let mut parts: Vec<(usize, &str)> =
        starts.iter().enumerate().map(|(n, &(i, k))| (k, &out[i..starts.get(n + 1).map_or(out.len(), |s| s.0)])).collect();
    // Move the map ahead of history before clipping an overflowing report.
    let overflow = out.len().saturating_add(90) > budget;
    parts.sort_by_key(|p| (overflow && ORDER[p.0] != "\nMAP", p.0));
    let body: String = parts.iter().map(|p| p.1).collect();
    if overflow {
        return format!("{}{body}", &out[..first]);
    }
    let lines = out.lines().count();
    format!("{}({lines} lines, sized to be read whole: don't cut it with head)\n{body}", &out[..first])
}

#[cfg(test)]
mod wiring_tests {
    use super::*;

    #[test]
    fn asserts_on_objects_built_from_a_file_are_found() {
        let t: Vec<String> = [
            "const NotesPanel = preload(\"res://scripts/notes_panel.gd\")",
            "func run():",
            "\tvar panel: CanvasLayer = NotesPanel.new()",
            "\tvar texts: Array = labels.call(panel._body)",
            "\trequire(texts.size() == 8, \"eight labels\")",
            "\trequire(other == 1, \"unrelated\")",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let a = test_asserts(&t, "prototype/scripts/notes_panel.gd");
        assert_eq!(a.len(), 1, "{a:?}");
        assert!(a[0].starts_with("L5 require(texts.size() == 8"), "{a:?}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn small_budget_keeps_ranked_locations_and_bounds_memory() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repo::init(dir.path()).unwrap();
        let code = (0..20).map(|i| format!("def parallax_weapon_with_long_symbol_{i}():\n    return {i}\n")).collect::<String>();
        fs::write(dir.path().join("weapons.py"), code).unwrap();
        fs::write(dir.path().join("README.md"), "parallax 射撃".repeat(200)).unwrap();
        crate::memory::remember(&repo, &format!("parallax {}", "🛰".repeat(300)), &[], "tester").unwrap();
        for tokens in [0, 1, 8, 128, 580, 1500, 1501, 7000] {
            let opts = ExploreOpts { terms: vec!["parallax".into()], paths: vec![], budget: tokens };
            let out = explore(&repo, &opts).unwrap();
            assert!(out.len() <= tokens * BYTES_PER_TOKEN, "{tokens}: {out}");
            if tokens > COMPACT_TOKENS {
                assert!(out.contains("parallax_weapon_with_long_symbol"), "{out}");
            }
            if (128..=1500).contains(&tokens) {
                assert!(out.matches("weapons.py::parallax").count() >= 3, "{out}");
            }
        }
    }

    #[test]
    fn named_file_and_symbol_beat_a_consumer() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repo::init(dir.path()).unwrap();
        fs::write(dir.path().join("metrics.py"), "def sample():\n    return cpu, ram, gpu\n").unwrap();
        fs::write(dir.path().join("report.py"), "def report():\n    return sample(cpu, ram, gpu, status)\n").unwrap();
        let terms = ["metrics", "sample", "cpu", "ram", "gpu", "status"].map(String::from).to_vec();
        let out = explore(&repo, &ExploreOpts { terms, paths: vec![], budget: 580 }).unwrap();
        assert!(out.lines().nth(1).unwrap().starts_with("metrics.py::sample "), "{out}");
    }

    #[test]
    fn explicit_detail_and_nested_cpp_names() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repo::init(dir.path()).unwrap();
        fs::write(dir.path().join("weapon.cpp"), "void ServerPrecision() {\n  Params Query(Seed);\n  fire(Query);\n}\n").unwrap();
        let mut opts = ExploreOpts { terms: vec!["serverprecision".into()], paths: vec![], budget: 4000 };
        let compact = explore_with_detail(&repo, &opts, Detail::Compact).unwrap();
        assert!(compact.starts_with("MAP "), "{compact}");
        assert!(compact.lines().nth(1).unwrap().starts_with("weapon.cpp::ServerPrecision "), "{compact}");
        opts.budget = 580;
        let full = explore_with_detail(&repo, &opts, Detail::Full).unwrap();
        assert!(full.starts_with("explore ") && full.contains("weapon.cpp"), "{full}");
        assert!(full.len() <= 580 * BYTES_PER_TOKEN);
        opts.terms.push("Query".into());
        let named = explore(&repo, &opts).unwrap();
        assert!(named.contains("Query"), "{named}");
    }

    #[test]
    fn explore_maps_code_tests_and_docs() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repo::init(dir.path()).unwrap();
        let d = dir.path();
        fs::create_dir_all(d.join("game")).unwrap();
        fs::create_dir_all(d.join("tests")).unwrap();
        fs::write(
            d.join("game/main.gd"),
            "extends Node\n\nfunc _on_click(ev):\n\t_save_notes(ev)\n\nfunc _save_notes(ev):\n\tprint(ev)\n\nfunc _unrelated():\n\tpass\n",
        )
        .unwrap();
        fs::write(d.join("tests/test_main.gd"), "func run():\n\tassert(_save_notes != null)\n").unwrap();
        fs::write(d.join("README.md"), "# Game\nClick it and it keeps notes.\n").unwrap();
        let out = explore(&repo, &ExploreOpts { terms: vec!["click".into(), "notes".into()], paths: vec![], budget: 4000 }).unwrap();
        assert!(out.contains("game/main.gd:3-4 function _on_click"), "{out}");
        assert!(out.contains("_save_notes") && out.contains("called from: _on_click:4"), "{out}");
        assert!(!out.contains("_unrelated"), "{out}");
        assert!(out.contains("TESTS") && out.contains("tests/test_main.gd"), "{out}");
        assert!(out.contains("DOCS") && out.contains("README.md"), "{out}");
    }
}
