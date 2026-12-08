//! Relation graph of the working copy: files, their symbols, and edges for
//! imports/includes and calls.
//!
//! Resolution is "tier A" (syntax only, see DESIGN §5): imports are mapped
//! to repository files with per-language path rules; a call is linked to a
//! definition with the same name, preferring files the caller imports. Edges
//! carry a confidence: `resolved` (through an import, or the same file) or
//! `name` (a unique name match anywhere in the repo).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use anyhow::Result;
use hx_core::{FlatTree, ObjectId, Repo, worktree};
use hx_symbols::{Analysis, CallStyle, Lang, Symbol, Visibility};
use serde::Serialize;

/// Analyses keyed by blob id, so unchanged files are never re-parsed.
pub type AnalysisCache = HashMap<ObjectId, Arc<Analysis>>;

#[derive(Debug, Serialize)]
pub struct FileNode {
    pub path: String,
    pub language: Lang,
    pub symbols: Vec<Symbol>,
    /// Repository files this file imports/includes.
    pub imports: Vec<String>,
    /// Imports that point outside the repository (system headers, packages).
    pub external: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EdgeKind {
    Import,
    Call,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Confidence {
    Resolved,
    Name,
}

#[derive(Debug, Serialize)]
pub struct Edge {
    pub kind: EdgeKind,
    pub from: String,
    pub to: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_symbol: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to_symbol: Option<String>,
    pub confidence: Confidence,
    /// Number of call sites folded into this edge.
    pub count: usize,
    /// First call site line in `from`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct Graph {
    pub files: Vec<FileNode>,
    pub edges: Vec<Edge>,
}

fn is_header(p: &str) -> bool {
    matches!(ext(p).as_str(), "h" | "hh" | "hpp" | "hxx" | "h++")
}

fn ext(p: &str) -> String {
    p.rsplit('/').next().and_then(|f| f.rsplit_once('.')).map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default()
}

fn stem(p: &str) -> &str {
    let f = p.rsplit('/').next().unwrap_or(p);
    f.rsplit_once('.').map_or(f, |(s, _)| s)
}

fn dir(p: &str) -> &str {
    p.rsplit_once('/').map_or("", |(d, _)| d)
}

fn join(base: &str, rel: &str) -> String {
    let mut parts: Vec<&str> = if base.is_empty() { vec![] } else { base.split('/').collect() };
    for seg in rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

struct Resolver<'a> {
    files: &'a BTreeSet<String>,
    /// Rust crate name (underscored) → its `src` dir.
    crates: HashMap<String, String>,
}

impl<'a> Resolver<'a> {
    fn new(files: &'a BTreeSet<String>) -> Self {
        let mut crates = HashMap::new();
        for f in files {
            if let Some(src) = f.strip_suffix("/src/lib.rs").or_else(|| f.strip_suffix("/src/main.rs")) {
                let name = src.rsplit('/').next().unwrap_or(src).replace('-', "_");
                crates.entry(name).or_insert_with(|| format!("{src}/src"));
            }
        }
        Resolver { files, crates }
    }

    fn has(&self, p: &str) -> bool {
        self.files.contains(p)
    }

    fn suffix(&self, tail: &str) -> Vec<String> {
        let needle = format!("/{tail}");
        self.files.iter().filter(|f| *f == tail || f.ends_with(&needle)).cloned().collect()
    }

    fn first(&self, cands: impl IntoIterator<Item = String>) -> Vec<String> {
        cands.into_iter().find(|c| self.has(c)).into_iter().collect()
    }

    fn rust_module(&self, src_dir: &str, segs: &[&str]) -> Vec<String> {
        for n in (1..=segs.len()).rev() {
            let p = format!("{src_dir}/{}", segs[..n].join("/"));
            let hit = self.first([format!("{p}.rs"), format!("{p}/mod.rs")]);
            if !hit.is_empty() {
                return hit;
            }
        }
        self.first([format!("{src_dir}/lib.rs"), format!("{src_dir}/main.rs")])
    }

    fn resolve(&self, lang: Lang, from: &str, imp: &str) -> Vec<String> {
        let d = dir(from);
        match lang {
            Lang::C | Lang::Cpp => {
                let local = join(d, imp);
                if self.has(&local) {
                    return vec![local];
                }
                let mut s = self.suffix(imp);
                s.truncate(3);
                s
            }
            Lang::Python => {
                if let Some(rest) = imp.strip_prefix('.') {
                    let ups = rest.chars().take_while(|c| *c == '.').count();
                    let rest = &rest[ups..];
                    let mut base = d.to_string();
                    for _ in 0..ups {
                        base = dir(&base).to_string();
                    }
                    let p = join(&base, &rest.replace('.', "/"));
                    self.first([format!("{p}.py"), format!("{p}/__init__.py")])
                } else {
                    let p = imp.replace('.', "/");
                    let mut s = self.suffix(&format!("{p}.py"));
                    s.extend(self.suffix(&format!("{p}/__init__.py")));
                    s.truncate(3);
                    s
                }
            }
            Lang::JavaScript | Lang::TypeScript | Lang::Tsx => {
                if !imp.starts_with('.') {
                    return vec![];
                }
                let p = join(d, imp);
                let exts = ["", ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", "/index.ts", "/index.tsx", "/index.js"];
                self.first(exts.iter().map(|e| format!("{p}{e}")))
            }
            Lang::Rust => {
                let clean: String = imp.split_whitespace().collect();
                let clean = clean.split("::{").next().unwrap_or(&clean).split(" as ").next().unwrap_or("");
                let segs: Vec<&str> = clean.split("::").filter(|s| !s.is_empty() && *s != "*").collect();
                if segs.len() == 1 && !imp.contains("::") {
                    // `mod x;` — sibling file, or a subdirectory for non-root files.
                    let name = segs[0];
                    let f = from.rsplit('/').next().unwrap_or(from);
                    let base = if matches!(f, "mod.rs" | "lib.rs" | "main.rs") { d.to_string() } else { join(d, stem(from)) };
                    return self.first([join(&base, &format!("{name}.rs")), join(&base, &format!("{name}/mod.rs"))]);
                }
                match segs.first().copied() {
                    Some("crate") => {
                        let src = match from.find("/src/") {
                            Some(i) => &from[..i + 4],
                            None if from.starts_with("src/") => "src",
                            None => return vec![],
                        };
                        self.rust_module(src, &segs[1..])
                    }
                    Some("super") | Some("self") => vec![],
                    Some(krate) => match self.crates.get(krate) {
                        Some(src) => self.rust_module(src, &segs[1..]),
                        None => vec![],
                    },
                    None => vec![],
                }
            }
            Lang::Go => {
                let p = imp.trim_matches('"');
                let segs: Vec<&str> = p.split('/').collect();
                // Longest suffix of the import path that names a repo directory.
                for n in (1..=segs.len()).rev() {
                    let tail = segs[segs.len() - n..].join("/");
                    let mut hits: Vec<String> = self
                        .files
                        .iter()
                        .filter(|f| f.ends_with(".go") && !f.ends_with("_test.go") && (dir(f) == tail || dir(f).ends_with(&format!("/{tail}"))))
                        .cloned()
                        .collect();
                    if !hits.is_empty() {
                        hits.truncate(20);
                        return hits;
                    }
                }
                vec![]
            }
            Lang::Java | Lang::Kotlin => {
                if imp.ends_with('*') {
                    return vec![];
                }
                let p = imp.replace('.', "/");
                let mut s = self.suffix(&format!("{p}.java"));
                s.extend(self.suffix(&format!("{p}.kt")));
                s
            }
            Lang::GdScript => {
                // `res://` is the folder holding project.godot (the nearest above `from`).
                if let Some(rest) = imp.strip_prefix("res://") {
                    let mut base = d.to_string();
                    loop {
                        let proj = if base.is_empty() { "project.godot".to_string() } else { format!("{base}/project.godot") };
                        if self.has(&proj) {
                            return self.first([join(&base, rest)]);
                        }
                        if base.is_empty() {
                            break;
                        }
                        base = dir(&base).to_string();
                    }
                    let mut s = self.suffix(rest);
                    s.truncate(1);
                    s
                } else {
                    self.first([join(d, imp)])
                }
            }
            _ => vec![],
        }
    }
}

/// Build the graph for a working-copy snapshot.
/// Files that `from`'s imports resolve to, among `files`.
pub fn resolve_imports(files: &BTreeSet<String>, lang: Lang, from: &str, imports: &[String]) -> BTreeSet<String> {
    let r = Resolver::new(files);
    imports.iter().flat_map(|i| r.resolve(lang, from, i)).collect()
}

/// Tier A callers/callees of `path::symbol` from the name-matched graph
/// (the fallback when no language server is available).
pub fn name_calls(repo: &Repo, path: &str, symbol: &str, cache: &mut AnalysisCache) -> Result<crate::lsp::Calls> {
    use crate::lsp::{CallSite, Calls};
    let work = hx_core::worktree::scan(repo, false)?;
    let g = build(repo, &work, cache)?;
    let sym_of = |f: &str, s: &str| -> Option<usize> {
        g.files.iter().find(|n| n.path == f).and_then(|n| n.symbols.iter().find(|x| x.path == s)).map(|x| x.start_line)
    };
    let full = g
        .files
        .iter()
        .find(|n| n.path == path)
        .and_then(|n| n.symbols.iter().find(|x| x.path == symbol).or_else(|| n.symbols.iter().find(|x| crate::symbol_matches(&x.path, symbol))))
        .map(|x| x.path.clone())
        .ok_or_else(|| anyhow::anyhow!("no symbol {symbol} in {path}"))?;
    let mut callers = Vec::new();
    let mut callees = Vec::new();
    for e in g.edges.iter().filter(|e| e.kind == EdgeKind::Call) {
        if e.to == path && e.to_symbol.as_deref() == Some(&full) {
            callers.push(CallSite {
                name: e.from_symbol.clone().unwrap_or_else(|| "(top level)".into()),
                path: e.from.clone(),
                line: e.line.unwrap_or(0),
                detail: (e.confidence == Confidence::Name).then(|| "name match".into()),
            });
        }
        if e.from == path && e.from_symbol.as_deref() == Some(&full) {
            let ts = e.to_symbol.clone().unwrap_or_default();
            callees.push(CallSite {
                line: sym_of(&e.to, &ts).unwrap_or(0),
                name: ts,
                path: e.to.clone(),
                detail: (e.confidence == Confidence::Name).then(|| "name match".into()),
            });
        }
    }
    Ok(Calls { path: path.to_string(), symbol: full, server: "names".into(), callers, callees })
}

/// (caller path, caller symbol, callee path, callee symbol).
type CallKey = (String, Option<String>, String, String);

pub fn build(repo: &Repo, work: &FlatTree, cache: &mut AnalysisCache) -> Result<Graph> {
    // 1. Analyze (cached by content).
    let mut analyses: BTreeMap<String, Arc<Analysis>> = BTreeMap::new();
    let mut live: HashSet<ObjectId> = HashSet::new();
    for (path, e) in work {
        if hx_symbols::language_for_path(path).is_none() {
            continue;
        }
        live.insert(e.id);
        let a = match cache.get(&e.id) {
            Some(a) => a.clone(),
            None => {
                let Ok(src) = worktree::read_file(repo, path) else { continue };
                if src.len() > 2_000_000 || src.contains(&0) {
                    continue; // generated/binary: skip
                }
                let Some(a) = hx_symbols::analyze(path, &src) else { continue };
                let a = Arc::new(a);
                cache.insert(e.id, a.clone());
                a
            }
        };
        analyses.insert(path.clone(), a);
    }
    cache.retain(|id, _| live.contains(id));

    // 2. Resolve imports.
    let all: BTreeSet<String> = work.keys().cloned().collect();
    let resolver = Resolver::new(&all);
    let mut imports: BTreeMap<&str, (Vec<String>, Vec<String>)> = BTreeMap::new();
    for (path, a) in &analyses {
        let (mut int, mut ext_) = (Vec::new(), Vec::new());
        for imp in &a.imports {
            let r = resolver.resolve(a.language, path, imp);
            if r.is_empty() {
                ext_.push(imp.clone());
            }
            for t in r {
                if t != *path && !int.contains(&t) {
                    int.push(t);
                }
            }
        }
        imports.insert(path, (int, ext_));
    }

    // Files reachable for call resolution: imports, plus the source file
    // beside each included header (net.h → net.c).
    let mut sources_by_stem: HashMap<(String, String), Vec<String>> = HashMap::new();
    for p in analyses.keys() {
        if !is_header(p) {
            sources_by_stem.entry((dir(p).to_string(), stem(p).to_string())).or_default().push(p.clone());
        }
    }
    let visible = |path: &str| -> HashSet<String> {
        let mut v: HashSet<String> = HashSet::new();
        if let Some((int, _)) = imports.get(path) {
            for t in int {
                v.insert(t.clone());
                if is_header(t)
                    && let Some(srcs) = sources_by_stem.get(&(dir(t).to_string(), stem(t).to_string())) {
                        v.extend(srcs.iter().cloned());
                    }
            }
        }
        v
    };

    // 3. C/C++: a function declared in a header is application-callable.
    let header_api: HashSet<String> = analyses
        .iter()
        .filter(|(p, _)| is_header(p))
        .flat_map(|(_, a)| a.symbols.iter().map(|s| s.name.clone()))
        .collect();

    // 4. Definition index (prototypes only as a fallback target).
    let mut defs: HashMap<&str, Vec<(&str, &Symbol)>> = HashMap::new();
    for (path, a) in &analyses {
        for s in &a.symbols {
            if s.kind != "prototype" {
                defs.entry(s.name.as_str()).or_default().push((path.as_str(), s));
            }
        }
    }
    let mut protos: HashMap<&str, Vec<(&str, &Symbol)>> = HashMap::new();
    for (path, a) in &analyses {
        for s in a.symbols.iter().filter(|s| s.kind == "prototype") {
            protos.entry(s.name.as_str()).or_default().push((path.as_str(), s));
        }
    }

    // 5. Edges.
    let mut edges: Vec<Edge> = Vec::new();
    for (path, (int, _)) in &imports {
        for t in int {
            edges.push(Edge {
                kind: EdgeKind::Import,
                from: path.to_string(),
                to: t.clone(),
                from_symbol: None,
                to_symbol: None,
                confidence: Confidence::Resolved,
                count: 1,
                line: None,
            });
        }
    }
    let mut calls: BTreeMap<CallKey, (Confidence, usize, usize)> = BTreeMap::new();
    let lang_of: HashMap<&str, Lang> = analyses.iter().map(|(p, a)| (p.as_str(), a.language)).collect();
    for (path, a) in &analyses {
        let vis = visible(path);
        let family = lang_family(a.language);
        for c in &a.calls {
            let cands = defs.get(c.name.as_str()).or_else(|| protos.get(c.name.as_str()));
            let Some(cands) = cands else { continue };
            // `obj.f()` can only reach members; `f()` only free functions.
            // Skip recursion onto the calling symbol itself.
            let member = |s: &Symbol| s.path != s.name;
            let cands: Vec<_> = cands
                .iter()
                .filter(|(_, s)| match c.style {
                    CallStyle::Method => member(s),
                    CallStyle::Plain => !member(s) || s.kind == "macro",
                    CallStyle::Scoped => true,
                })
                .filter(|(p, s)| !(*p == path.as_str() && Some(&s.path) == c.from.as_ref()))
                .collect();
            let same: Vec<_> = cands.iter().filter(|(p, _)| *p == path.as_str()).collect();
            let imported: Vec<_> = cands.iter().filter(|(p, _)| vis.contains(*p)).collect();
            let (targets, conf): (Vec<&&(&str, &Symbol)>, Confidence) = if !same.is_empty() {
                (same, Confidence::Resolved)
            } else if !imported.is_empty() {
                (imported.into_iter().take(3).collect(), Confidence::Resolved)
            } else if cands.len() == 1
                && c.style != CallStyle::Method
                && lang_of.get(cands[0].0).is_some_and(|l| lang_family(*l) == family)
            {
                // Method names are too generic to link by name alone, and a
                // name alone never crosses languages (a TS `expect` is not a
                // GDScript `expect`).
                (cands.iter().collect(), Confidence::Name)
            } else {
                continue;
            };
            for (tp, ts) in targets {
                let key = (path.clone(), c.from.clone(), tp.to_string(), ts.path.clone());
                let e = calls.entry(key).or_insert((conf, 0, c.line));
                e.1 += 1;
            }
        }
    }
    for ((from, from_symbol, to, to_symbol), (confidence, count, line)) in calls {
        edges.push(Edge { kind: EdgeKind::Call, from, to, from_symbol, to_symbol: Some(to_symbol), confidence, count, line: Some(line) });
    }

    let files = analyses
        .iter()
        .map(|(path, a)| {
            let mut symbols = a.symbols.clone();
            if !is_header(path) && matches!(a.language, Lang::C | Lang::Cpp) {
                for s in &mut symbols {
                    if s.visibility == Visibility::Module && header_api.contains(&s.name) {
                        s.visibility = Visibility::Public;
                    }
                }
            }
            let (int, ext_) = imports.remove(path.as_str()).unwrap_or_default();
            FileNode { path: path.clone(), language: a.language, symbols, imports: int, external: ext_ }
        })
        .collect();
    Ok(Graph { files, edges })
}

/// Languages that call each other directly.
fn lang_family(l: Lang) -> u8 {
    match l {
        Lang::C | Lang::Cpp => 0,
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx => 1,
        Lang::Java | Lang::Kotlin | Lang::Scala => 2,
        other => 10 + other as u8,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph(files: &[(&str, &str)]) -> Graph {
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repo::init(tmp.path()).unwrap();
        for (p, src) in files {
            let full = tmp.path().join(p);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, src).unwrap();
        }
        let work = worktree::scan(&repo, false).unwrap();
        build(&repo, &work, &mut AnalysisCache::new()).unwrap()
    }

    #[test]
    fn c_include_and_calls() {
        let g = graph(&[
            ("src/net.h", "int net_open(int port);\n"),
            ("src/net.c", "#include \"net.h\"\nstatic int helper(void) { return 1; }\nint net_open(int port) { return helper() + port; }\n"),
            ("src/main.c", "#include \"net.h\"\n#include <stdio.h>\nint main(void) { return net_open(80); }\n"),
        ]);
        let main = g.files.iter().find(|f| f.path == "src/main.c").unwrap();
        assert_eq!(main.imports, vec!["src/net.h"]);
        assert_eq!(main.external, vec!["stdio.h"]);
        let call = g.edges.iter().find(|e| e.kind == EdgeKind::Call && e.from == "src/main.c").unwrap();
        assert_eq!((call.to.as_str(), call.to_symbol.as_deref(), call.confidence), ("src/net.c", Some("net_open"), Confidence::Resolved));
        let net = g.files.iter().find(|f| f.path == "src/net.c").unwrap();
        let vis: HashMap<_, _> = net.symbols.iter().map(|s| (s.name.as_str(), s.visibility)).collect();
        assert_eq!(vis["net_open"], Visibility::Public, "declared in net.h");
        assert_eq!(vis["helper"], Visibility::Private);
        assert!(g.edges.iter().any(|e| e.from == "src/net.c" && e.to == "src/net.c" && e.to_symbol.as_deref() == Some("helper")));
    }

    #[test]
    fn name_matches_stay_within_a_language() {
        let g = graph(&[
            ("game/hint.gd", "func expect(x):
	return x
"),
            ("web/a.test.ts", "export function t() { expect(1); helper(); }
"),
            ("web/util.js", "export function helper() { return 1; }
"),
        ]);
        assert!(!g.edges.iter().any(|e| e.to == "game/hint.gd"), "a TS call never reaches GDScript by name");
        assert!(g.edges.iter().any(|e| e.from == "web/a.test.ts" && e.to == "web/util.js" && e.confidence == Confidence::Name), "TS and JS do");
    }

    #[test]
    fn rust_crate_paths() {
        let g = graph(&[
            ("crates/a-core/src/lib.rs", "pub mod repo;\n"),
            ("crates/a-core/src/repo.rs", "pub fn open() {}\n"),
            ("crates/cli/src/main.rs", "use a_core::repo::open;\nuse a_core::{self as core};\nfn main() { open(); }\n"),
        ]);
        let main = g.files.iter().find(|f| f.path == "crates/cli/src/main.rs").unwrap();
        assert_eq!(main.imports, vec!["crates/a-core/src/repo.rs", "crates/a-core/src/lib.rs"]);
        let lib = g.files.iter().find(|f| f.path == "crates/a-core/src/lib.rs").unwrap();
        assert_eq!(lib.imports, vec!["crates/a-core/src/repo.rs"]);
        assert!(g.edges.iter().any(|e| e.kind == EdgeKind::Call && e.to_symbol.as_deref() == Some("open") && e.confidence == Confidence::Resolved));
    }

    #[test]
    fn python_and_ts_relative() {
        let g = graph(&[
            ("pkg/__init__.py", ""),
            ("pkg/util.py", "def helper():\n    pass\n"),
            ("pkg/main.py", "from .util import helper\nhelper()\n"),
            ("web/app.ts", "import { f } from './lib/f';\nf();\n"),
            ("web/lib/f.ts", "export function f() {}\n"),
        ]);
        let py = g.files.iter().find(|f| f.path == "pkg/main.py").unwrap();
        assert_eq!(py.imports, vec!["pkg/util.py"]);
        let ts = g.files.iter().find(|f| f.path == "web/app.ts").unwrap();
        assert_eq!(ts.imports, vec!["web/lib/f.ts"]);
    }
}
