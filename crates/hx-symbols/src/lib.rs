//! Symbol extraction and symbol-level diffs, for every supported language.
//!
//! Definitions come from each grammar's tree-sitter *tags* query (the same
//! queries GitHub code navigation uses), plus small hacx-written queries for
//! grammars that ship none. Names are qualified by enclosing definitions and
//! by language-specific containers (e.g. Rust `impl` blocks, C++ namespaces).

mod exits;
mod gdscript;
mod lang;
mod meta;

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use tree_sitter::{Node, Parser, QueryCursor, StreamingIterator};

pub use exits::{Exit, ExitKind, Exits, ReturningMacro, exits, exits_with, returning_macros};
pub use lang::{Lang, language_for, language_for_path};
pub use meta::Visibility;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Symbol {
    /// function, method, class, struct, interface, module, macro, prototype, …
    pub kind: String,
    /// Bare name, e.g. `parse`.
    pub name: String,
    /// Qualified name, e.g. `Parser::parse`.
    pub path: String,
    /// public (application callable), module (non-API) or private (internal).
    pub visibility: Visibility,
    /// Declaration head, e.g. `pub fn parse(&self, src: &str) -> Ast`.
    pub signature: String,
    /// Doc comment / docstring, markers stripped.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
    pub start_byte: usize,
    pub end_byte: usize,
    /// 1-based, inclusive.
    pub start_line: usize,
    pub end_line: usize,
}

/// How a call names its target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CallStyle {
    /// `f(x)` — a free function.
    Plain,
    /// `obj.f(x)` — a method on some receiver.
    Method,
    /// `Type::f(x)` / `pkg.f(x)` where the qualifier is a path.
    Scoped,
}

/// A call site: `name` is called on `line`, inside symbol `from` (qualified).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Call {
    pub name: String,
    pub style: CallStyle,
    pub line: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

/// Everything hacx knows about one file's source.
#[derive(Debug, Clone, Serialize)]
pub struct Analysis {
    pub language: Lang,
    pub symbols: Vec<Symbol>,
    pub calls: Vec<Call>,
    /// Raw import/include targets as written (`"net.h"`, `crate::tree`, `./x`).
    pub imports: Vec<String>,
}

/// Extract symbol definitions; None when the language is unsupported.
pub fn extract(path: &str, src: &[u8]) -> Option<Vec<Symbol>> {
    analyze(path, src).map(|a| a.symbols)
}

pub fn extract_lang(lang: Lang, src: &[u8]) -> Option<Vec<Symbol>> {
    analyze_lang(lang, "", src).map(|a| a.symbols)
}

/// Whether the file parses without syntax errors; None when unsupported.
pub fn syntax_ok(path: &str, src: &[u8]) -> Option<bool> {
    let spec = lang::spec(language_for(path, src)?)?;
    let mut parser = Parser::new();
    parser.set_language(&spec.language).ok()?;
    Some(!parser.parse(src, None)?.root_node().has_error())
}

/// Symbols, call sites and imports of a file.
pub fn analyze(path: &str, src: &[u8]) -> Option<Analysis> {
    analyze_lang(language_for(path, src)?, path, src)
}

fn analyze_lang(lang: Lang, path: &str, src: &[u8]) -> Option<Analysis> {
    if lang == Lang::GdScript {
        return Some(gdscript::analyze(src));
    }
    let spec = lang::spec(lang)?;
    let mut parser = Parser::new();
    parser.set_language(&spec.language).ok()?;
    let tree = parser.parse(src, None)?;
    let query = &spec.query;

    struct Def<'t> {
        node: Node<'t>,
        name_node: Node<'t>,
        kind: String,
        name: String,
    }
    let mut defs: Vec<Def> = Vec::new();
    let mut refs: Vec<(Node, String, CallStyle)> = Vec::new();
    let mut seen: HashSet<(usize, usize)> = HashSet::new();
    let names = query.capture_names();
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(query, tree.root_node(), src);
    while let Some(m) = matches.next() {
        let mut def = None;
        let mut call = None;
        let mut name = None;
        for cap in m.captures() {
            let cname = names[cap.index as usize];
            if let Some(kind) = cname.strip_prefix("definition.") {
                def = Some((cap.node, kind));
            } else if cname == "reference.call" || cname == "reference.send" {
                call = Some(cap.node);
            } else if cname == "name" {
                name = Some(cap.node);
            }
        }
        let Some(name_node) = name else { continue };
        let Ok(text) = name_node.utf8_text(src) else { continue };
        let text = text.trim().to_string();
        if text.is_empty() {
            continue;
        }
        if let Some((node, kind)) = def {
            let (node, kind) = match expand_declarator(node) {
                (n, Some(k)) => (n, k),
                (n, None) => (n, kind),
            };
            // Multiple patterns can tag the same node; keep the first.
            // Rust tags call any fn in a `declaration_list` a method, including
            // free functions inside `mod x { … }`.
            let kind = if lang == Lang::Rust && kind == "method" && node.parent().and_then(|p| p.parent()).is_some_and(|g| g.kind() == "mod_item") {
                "function"
            } else {
                kind
            };
            if seen.insert((node.start_byte(), node.end_byte())) {
                defs.push(Def { node, name_node, kind: normalize_kind(kind).to_string(), name: text });
            }
        } else if let Some(node) = call {
            refs.push((node, text, call_style(name_node)));
        }
    }

    let by_node: HashMap<usize, usize> = defs.iter().enumerate().map(|(i, d)| (d.node.id(), i)).collect();
    let mut symbols = Vec::with_capacity(defs.len());
    for d in &defs {
        let mut chain = vec![d.name.clone()];
        let mut cur = d.node.parent();
        while let Some(n) = cur {
            if let Some(&i) = by_node.get(&n.id()) {
                chain.push(defs[i].name.clone());
            } else if let Some(field) = spec.containers.iter().find(|c| c.0 == n.kind()).map(|c| c.1)
                && let Some(t) = n.child_by_field_name(field).and_then(|f| f.utf8_text(src).ok()) {
                    // `Resolver<'a>` → `Resolver`
                    let t = t.split('<').next().unwrap_or(t);
                    chain.push(t.split_whitespace().collect::<Vec<_>>().join(" "));
                }
            cur = n.parent();
        }
        chain.reverse();
        symbols.push(Symbol {
            kind: d.kind.clone(),
            name: d.name.clone(),
            path: chain.join(spec.separator),
            visibility: meta::visibility(lang, path, &d.kind, d.node, d.name_node, &d.name, src),
            signature: meta::signature(d.node, src),
            doc: meta::doc(lang, d.node, src),
            start_byte: d.node.start_byte(),
            end_byte: d.node.end_byte(),
            start_line: d.node.start_position().row + 1,
            end_line: d.node.end_position().row + 1,
        });
    }
    symbols.sort_by_key(|s| (s.start_byte, std::cmp::Reverse(s.end_byte)));

    // Attribute each call to the innermost enclosing symbol.
    let calls = refs
        .into_iter()
        .map(|(node, name, style)| {
            let from = symbols
                .iter()
                .filter(|s| s.start_byte <= node.start_byte() && node.end_byte() <= s.end_byte)
                .min_by_key(|s| s.end_byte - s.start_byte)
                .map(|s| s.path.clone());
            Call { name, style, line: node.start_position().row + 1, from }
        })
        .collect();

    let mut imports = Vec::new();
    if let Some(q) = &spec.imports {
        let idx = q.capture_index_for_name("path");
        let mut cursor = QueryCursor::new();
        let mut it = cursor.matches(q, tree.root_node(), src);
        while let Some(m) = it.next() {
            for cap in m.captures() {
                if Some(cap.index) == idx
                    && let Ok(t) = cap.node.utf8_text(src) {
                        let t = t.trim().trim_matches(|c| matches!(c, '"' | '\'' | '`' | '<' | '>')).to_string();
                        if !t.is_empty() && !imports.contains(&t) {
                            imports.push(t);
                        }
                    }
            }
        }
    }

    Some(Analysis { language: lang, symbols, calls, imports })
}

/// Classify a call by the syntax around the called name.
fn call_style(name: Node) -> CallStyle {
    let Some(p) = name.parent() else { return CallStyle::Plain };
    let k = p.kind();
    if k.contains("scoped") || k.contains("qualified") || k == "selector_expression" {
        // Go `pkg.F()` uses selector_expression for both packages and
        // receivers; treat it as scoped so it can match either.
        CallStyle::Scoped
    } else if k.contains("field") || k.contains("member") || k == "attribute" || k.contains("navigation") || k == "method_invocation" || k == "call" && name.prev_sibling().is_some() {
        CallStyle::Method
    } else {
        CallStyle::Plain
    }
}

/// C/C++ tag queries mark only the `function_declarator`; widen it to the
/// whole definition so the symbol covers its body (and its `static`, docs).
/// A declarator inside a plain declaration is a prototype.
fn expand_declarator(node: Node) -> (Node, Option<&'static str>) {
    if node.kind() != "function_declarator" {
        return (node, None);
    }
    let mut n = node;
    while let Some(p) = n.parent() {
        match p.kind() {
            "pointer_declarator" | "reference_declarator" | "function_declarator" | "parenthesized_declarator" => n = p,
            "function_definition" => return (p, None),
            "declaration" | "field_declaration" => return (p, Some("prototype")),
            _ => break,
        }
    }
    (node, None)
}

fn normalize_kind(k: &str) -> &str {
    match k {
        "constructor" => "method",
        "function.macro" | "macro" => "macro",
        other => other,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SymbolStatus {
    Added,
    Removed,
    Modified,
    /// Same body (modulo its own name, or mostly) under a new name.
    Renamed,
}

impl SymbolStatus {
    pub fn sigil(self) -> char {
        match self {
            SymbolStatus::Added => '+',
            SymbolStatus::Removed => '-',
            SymbolStatus::Modified => '~',
            SymbolStatus::Renamed => '>',
        }
    }
}

/// Line-multiset similarity of two texts, 0..=100 (blank lines ignored,
/// lines compared with surrounding whitespace trimmed).
pub fn similarity(a: &[u8], b: &[u8]) -> u8 {
    let lines = |t: &[u8]| -> HashMap<Vec<u8>, usize> {
        let mut m = HashMap::new();
        for l in t.split(|&c| c == b'\n') {
            let l = l.trim_ascii();
            if !l.is_empty() {
                *m.entry(l.to_vec()).or_insert(0) += 1;
            }
        }
        m
    };
    let (la, lb) = (lines(a), lines(b));
    let (na, nb): (usize, usize) = (la.values().sum(), lb.values().sum());
    if na + nb == 0 {
        return 100;
    }
    let common: usize = la.iter().map(|(l, n)| (*n).min(lb.get(l).copied().unwrap_or(0))).sum();
    (common * 200 / (na + nb)) as u8
}

#[derive(Debug, Clone, Serialize)]
pub struct SymbolChange {
    pub kind: String,
    pub path: String,
    pub status: SymbolStatus,
    /// Line range in the new version (old version for removals).
    pub start_line: usize,
    pub end_line: usize,
    /// For renames: the old qualified name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

/// A symbol's own text: its source with nested definitions blanked out, so a
/// class is "modified" only when something other than its methods changed.
fn own_text(sym: &Symbol, all: &[Symbol], src: &[u8]) -> Vec<u8> {
    let mut text = Vec::with_capacity(sym.end_byte - sym.start_byte);
    let mut pos = sym.start_byte;
    for child in all.iter().filter(|c| {
        c.start_byte >= sym.start_byte && c.end_byte <= sym.end_byte && (c.start_byte, c.end_byte) != (sym.start_byte, sym.end_byte)
    }) {
        if child.start_byte < pos {
            continue; // nested deeper than one level; already skipped
        }
        text.extend_from_slice(&src[pos..child.start_byte]);
        text.extend_from_slice(b"\x00");
        text.extend_from_slice(child.path.as_bytes());
        pos = child.end_byte;
    }
    text.extend_from_slice(&src[pos..sym.end_byte]);
    text
}

/// Keyed symbols: duplicates (overloads, redefinitions) get `#2`, `#3`, ….
fn keyed(syms: &[Symbol]) -> Vec<(String, &Symbol)> {
    let mut count: HashMap<(&str, &str), usize> = HashMap::new();
    syms.iter()
        .map(|s| {
            let n = count.entry((&s.kind, &s.path)).or_default();
            *n += 1;
            let key = if *n == 1 { format!("{} {}", s.kind, s.path) } else { format!("{} {}#{}", s.kind, s.path, n) };
            (key, s)
        })
        .collect()
}

/// Symbol-level changes between two versions of a file. Either side may be
/// None (file added/deleted). Returns None if the language is unsupported.
pub fn diff(path: &str, old: Option<&[u8]>, new: Option<&[u8]>) -> Option<Vec<SymbolChange>> {
    let lang = language_for(path, new.or(old).unwrap_or(b""))?;
    let old_src = old.unwrap_or(b"");
    let new_src = new.unwrap_or(b"");
    let old_syms = if old.is_some() { analyze_lang(lang, path, old_src)?.symbols } else { vec![] };
    let new_syms = if new.is_some() { analyze_lang(lang, path, new_src)?.symbols } else { vec![] };

    let old_k = keyed(&old_syms);
    let old_map: HashMap<&str, &Symbol> = old_k.iter().map(|(k, s)| (k.as_str(), *s)).collect();
    let new_k = keyed(&new_syms);
    let new_keys: HashSet<&str> = new_k.iter().map(|(k, _)| k.as_str()).collect();

    let mut out = Vec::new();
    for (key, s) in &new_k {
        let status = match old_map.get(key.as_str()) {
            None => Some(SymbolStatus::Added),
            Some(o) if own_text(o, &old_syms, old_src) != own_text(s, &new_syms, new_src) => Some(SymbolStatus::Modified),
            _ => None,
        };
        if let Some(status) = status {
            out.push(SymbolChange { kind: s.kind.clone(), path: s.path.clone(), status, start_line: s.start_line, end_line: s.end_line, from: None });
        }
    }
    for (key, s) in &old_k {
        if !new_keys.contains(key.as_str()) {
            out.push(SymbolChange {
                kind: s.kind.clone(),
                path: s.path.clone(),
                status: SymbolStatus::Removed,
                start_line: s.start_line,
                end_line: s.end_line,
                from: None,
            });
        }
    }
    pair_renames(&mut out, &old_syms, old_src, &new_syms, new_src);
    Some(out)
}

/// The text of a symbol with its own name masked, for rename matching.
fn masked(sym: &Symbol, all: &[Symbol], src: &[u8]) -> Vec<u8> {
    let text = own_text(sym, all, src);
    let name = sym.name.as_bytes();
    if name.is_empty() {
        return text;
    }
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let boundary = |j: usize| j >= text.len() || !(text[j].is_ascii_alphanumeric() || text[j] == b'_');
        if text[i..].starts_with(name) && (i == 0 || boundary(i - 1)) && boundary(i + name.len()) {
            out.push(0x01);
            i += name.len();
        } else {
            out.push(text[i]);
            i += 1;
        }
    }
    out
}

/// Turn (removed, added) pairs of the same kind whose bodies match into renames.
fn pair_renames(out: &mut Vec<SymbolChange>, old_syms: &[Symbol], old_src: &[u8], new_syms: &[Symbol], new_src: &[u8]) {
    let removed: Vec<usize> = (0..out.len()).filter(|&i| out[i].status == SymbolStatus::Removed).collect();
    let added: Vec<usize> = (0..out.len()).filter(|&i| out[i].status == SymbolStatus::Added).collect();
    if removed.is_empty() || added.is_empty() || removed.len() * added.len() > 4000 {
        return;
    }
    let find = |syms: &[Symbol], c: &SymbolChange| syms.iter().position(|s| s.path == c.path && s.kind == c.kind && s.start_line == c.start_line);
    let mut cands: Vec<(u8, usize, usize)> = Vec::new();
    for &r in &removed {
        let Some(os) = find(old_syms, &out[r]) else { continue };
        let ot = masked(&old_syms[os], old_syms, old_src);
        for &a in &added {
            if out[a].kind != out[r].kind {
                continue;
            }
            let Some(ns) = find(new_syms, &out[a]) else { continue };
            let nt = masked(&new_syms[ns], new_syms, new_src);
            let score = if ot == nt {
                100
            } else {
                let lines = ot.iter().filter(|&&c| c == b'\n').count();
                if lines < 2 {
                    continue; // one-liners: too little evidence
                }
                similarity(&ot, &nt)
            };
            if score >= 70 {
                cands.push((score, r, a));
            }
        }
    }
    cands.sort_by_key(|c| std::cmp::Reverse(c.0));
    let mut used = HashSet::new();
    let mut drop = HashSet::new();
    for (_, r, a) in cands {
        if used.contains(&r) || used.contains(&a) {
            continue;
        }
        used.insert(r);
        used.insert(a);
        let from = out[r].path.clone();
        out[a].status = SymbolStatus::Renamed;
        out[a].from = Some(from);
        drop.insert(r);
    }
    let mut i = 0;
    out.retain(|_| {
        i += 1;
        !drop.contains(&(i - 1))
    });
}

/// Find a symbol by qualified path, or by bare name if unambiguous.
pub fn find<'a>(syms: &'a [Symbol], query: &str) -> Vec<&'a Symbol> {
    let exact: Vec<_> = syms.iter().filter(|s| s.path == query).collect();
    if !exact.is_empty() {
        return exact;
    }
    syms.iter().filter(|s| s.name == query || s.path.ends_with(&format!("::{query}")) || s.path.ends_with(&format!(".{query}"))).collect()
}

#[cfg(test)]
mod tests;
