//! Symbol extraction and symbol-level diffs, for every supported language.
//!
//! Definitions come from each grammar's tree-sitter *tags* query (the same
//! queries GitHub code navigation uses), plus small hacx-written queries for
//! grammars that ship none. Names are qualified by enclosing definitions and
//! by language-specific containers (e.g. Rust `impl` blocks, C++ namespaces).

mod lang;

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use tree_sitter::{Node, Parser, QueryCursor, StreamingIterator};

pub use lang::{Lang, language_for_path};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Symbol {
    /// function, method, class, struct, interface, module, macro, type, …
    pub kind: String,
    /// Bare name, e.g. `parse`.
    pub name: String,
    /// Qualified name, e.g. `Parser::parse`.
    pub path: String,
    pub start_byte: usize,
    pub end_byte: usize,
    /// 1-based, inclusive.
    pub start_line: usize,
    pub end_line: usize,
}

/// Extract symbol definitions; None when the language is unsupported.
pub fn extract(path: &str, src: &[u8]) -> Option<Vec<Symbol>> {
    let lang = language_for_path(path)?;
    extract_lang(lang, src)
}

pub fn extract_lang(lang: Lang, src: &[u8]) -> Option<Vec<Symbol>> {
    let spec = lang::spec(lang)?;
    let mut parser = Parser::new();
    parser.set_language(&spec.language).ok()?;
    let tree = parser.parse(src, None)?;
    let query = &spec.query;

    struct Def<'t> {
        node: Node<'t>,
        kind: String,
        name: String,
    }
    let mut defs: Vec<Def> = Vec::new();
    let mut seen: HashSet<(usize, usize)> = HashSet::new();
    let names = query.capture_names();
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.matches(query, tree.root_node(), src);
    while let Some(m) = matches.next() {
        let mut def = None;
        let mut name = None;
        for cap in m.captures() {
            let cname = names[cap.index as usize];
            if let Some(kind) = cname.strip_prefix("definition.") {
                def = Some((cap.node, kind));
            } else if cname == "name" {
                name = Some(cap.node);
            }
        }
        let (Some((node, kind)), Some(name_node)) = (def, name) else { continue };
        // Multiple patterns can tag the same node; keep the first.
        if !seen.insert((node.start_byte(), node.end_byte())) {
            continue;
        }
        let name = name_node.utf8_text(src).ok()?.trim().to_string();
        if name.is_empty() {
            continue;
        }
        defs.push(Def { node, kind: normalize_kind(kind).to_string(), name });
    }

    let by_node: HashMap<usize, usize> = defs.iter().enumerate().map(|(i, d)| (d.node.id(), i)).collect();
    let mut out = Vec::with_capacity(defs.len());
    for d in &defs {
        let mut chain = vec![d.name.clone()];
        let mut cur = d.node.parent();
        while let Some(n) = cur {
            if let Some(&i) = by_node.get(&n.id()) {
                chain.push(defs[i].name.clone());
            } else if let Some(field) = spec.containers.iter().find(|c| c.0 == n.kind()).map(|c| c.1) {
                if let Some(t) = n.child_by_field_name(field).and_then(|f| f.utf8_text(src).ok()) {
                    chain.push(t.split_whitespace().collect::<Vec<_>>().join(" "));
                }
            }
            cur = n.parent();
        }
        chain.reverse();
        out.push(Symbol {
            kind: d.kind.clone(),
            name: d.name.clone(),
            path: chain.join(spec.separator),
            start_byte: d.node.start_byte(),
            end_byte: d.node.end_byte(),
            start_line: d.node.start_position().row + 1,
            end_line: d.node.end_position().row + 1,
        });
    }
    out.sort_by_key(|s| (s.start_byte, std::cmp::Reverse(s.end_byte)));
    Some(out)
}

fn normalize_kind(k: &str) -> &str {
    match k {
        "constructor" => "method",
        "function.macro" | "macro" => "macro",
        other => other,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SymbolStatus {
    Added,
    Removed,
    Modified,
}

impl SymbolStatus {
    pub fn sigil(self) -> char {
        match self {
            SymbolStatus::Added => '+',
            SymbolStatus::Removed => '-',
            SymbolStatus::Modified => '~',
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SymbolChange {
    pub kind: String,
    pub path: String,
    pub status: SymbolStatus,
    /// Line range in the new version (old version for removals).
    pub start_line: usize,
    pub end_line: usize,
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
    let lang = language_for_path(path)?;
    let old_src = old.unwrap_or(b"");
    let new_src = new.unwrap_or(b"");
    let old_syms = if old.is_some() { extract_lang(lang, old_src)? } else { vec![] };
    let new_syms = if new.is_some() { extract_lang(lang, new_src)? } else { vec![] };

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
            out.push(SymbolChange { kind: s.kind.clone(), path: s.path.clone(), status, start_line: s.start_line, end_line: s.end_line });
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
            });
        }
    }
    Some(out)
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
