//! Per-symbol metadata: visibility class, signature and doc comment.
//!
//! Visibility is a heuristic per language, mapped onto three classes that
//! Studio colors differently:
//! - `public`  — application callable / exported API
//! - `module`  — visible beyond its scope but not exported (non-API)
//! - `private` — internal helper

use serde::Serialize;
use tree_sitter::Node;

use crate::Lang;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    Public,
    Module,
    Private,
}

fn has_word(text: &str, word: &str) -> bool {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| w == word)
}

fn is_header(path: &str) -> bool {
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    matches!(ext.as_str(), "h" | "hh" | "hpp" | "hxx" | "h++" | "ipp" | "tpp")
}

/// Wrapper nodes whose text belongs to the definition's head.
fn outer(node: Node) -> Node {
    let mut n = node;
    while let Some(p) = n.parent() {
        match p.kind() {
            "export_statement" | "decorated_definition" | "template_declaration" | "attribute_item" => n = p,
            _ => break,
        }
    }
    n
}

fn ancestor_is(node: Node, kinds: &[&str], max_depth: usize) -> bool {
    let mut cur = node.parent();
    let mut depth = 0;
    while let (Some(n), true) = (cur, depth < max_depth) {
        if kinds.contains(&n.kind()) {
            return true;
        }
        cur = n.parent();
        depth += 1;
    }
    false
}

pub fn visibility(lang: Lang, path: &str, kind: &str, node: Node, name_node: Node, name: &str, src: &[u8]) -> Visibility {
    use Visibility::*;
    let start = outer(node).start_byte();
    let head = std::str::from_utf8(&src[start..name_node.start_byte().max(start)]).unwrap_or("");
    match lang {
        Lang::C | Lang::Cpp => {
            if has_word(head, "static") && !ancestor_is(node, &["class_specifier", "struct_specifier"], 3) {
                Private
            } else if is_header(path) || kind == "prototype" {
                Public
            } else if lang == Lang::Cpp && head.contains("private") {
                Private
            } else {
                // Externally linkable but not declared in a header (yet):
                // hxd upgrades it to public when a header declares it.
                Module
            }
        }
        Lang::Rust => {
            if head.contains("pub(") {
                Module
            } else if has_word(head, "pub") {
                Public
            } else if ancestor_is(node, &["impl_item"], 3)
                && node.parent().and_then(|p| p.parent()).is_some_and(|i| i.child_by_field_name("trait").is_some())
            {
                // Trait impl methods are as visible as the trait.
                Public
            } else {
                Private
            }
        }
        Lang::Python => {
            if name.starts_with("__") && name.ends_with("__") {
                Public
            } else if name.starts_with('_') {
                Private
            } else {
                Public
            }
        }
        Lang::Go => {
            if name.chars().next().is_some_and(char::is_uppercase) { Public } else { Private }
        }
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx => {
            if outer(node).kind() == "export_statement" || ancestor_is(node, &["export_statement"], 2) {
                Public
            } else if has_word(head, "private") || name.starts_with('#') {
                Private
            } else if has_word(head, "protected") {
                Module
            } else if ancestor_is(node, &["class_body"], 2) {
                // Methods follow their class's export state.
                let class_exported = ancestor_is(node, &["export_statement"], 6);
                if class_exported { Public } else { Module }
            } else {
                Module
            }
        }
        Lang::Java | Lang::CSharp | Lang::Kotlin | Lang::Swift | Lang::Scala | Lang::Php => {
            if has_word(head, "private") || has_word(head, "fileprivate") {
                Private
            } else if has_word(head, "public") || has_word(head, "open") {
                Public
            } else if has_word(head, "protected") || has_word(head, "internal") {
                Module
            } else {
                match lang {
                    // Language defaults when no modifier is written.
                    Lang::Kotlin | Lang::Scala | Lang::Php => Public,
                    Lang::Java | Lang::Swift => Module,
                    _ => Private, // C# members default to private
                }
            }
        }
        Lang::Lua => {
            if has_word(head, "local") { Private } else { Public }
        }
        Lang::Ruby | Lang::Shell | Lang::GdScript => {
            if name.starts_with('_') { Private } else { Public }
        }
    }
}

/// First lines of the definition up to its body.
pub fn signature(node: Node, src: &[u8]) -> String {
    let text = String::from_utf8_lossy(&src[node.start_byte()..node.end_byte()]);
    let mut out = String::new();
    for (i, line) in text.lines().enumerate() {
        if i >= 4 {
            break;
        }
        let cut = line.find('{').map(|p| &line[..p]).unwrap_or(line);
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(cut.trim());
        let t = line.trim_end();
        if line.contains('{') || t.ends_with(':') || t.ends_with(';') || t.ends_with("=>") || t.ends_with('=') {
            break;
        }
    }
    let out = out.trim().trim_end_matches([':', '=', ';']).trim().to_string();
    if out.chars().count() > 300 { out.chars().take(300).collect::<String>() + "…" } else { out }
}

fn clean_comment(raw: &str) -> String {
    let mut lines = Vec::new();
    for line in raw.lines() {
        let mut l = line.trim();
        for p in ["/**", "/*!", "/*", "///", "//!", "//", "#!", "##", "#", "--[[", "---", "--", "'''", "\"\"\""] {
            if let Some(r) = l.strip_prefix(p) {
                l = r;
                break;
            }
        }
        for s in ["*/", "]]", "'''", "\"\"\""] {
            if let Some(r) = l.strip_suffix(s) {
                l = r;
            }
        }
        let l = l.trim_start_matches('*').trim();
        lines.push(l.to_string());
    }
    while lines.first().is_some_and(|l| l.is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

/// Doc comment directly above the definition (or Python docstring).
pub fn doc(lang: Lang, node: Node, src: &[u8]) -> Option<String> {
    if lang == Lang::Python {
        let body = node.child_by_field_name("body")?;
        let first = body.named_child(0)?;
        if first.kind() == "expression_statement" {
            let s = first.named_child(0)?;
            if s.kind() == "string" {
                let raw = s.utf8_text(src).ok()?;
                let d = clean_comment(raw.trim_matches(|c| c == '"' || c == '\''));
                return (!d.is_empty()).then(|| truncate(d));
            }
        }
        return None;
    }
    let anchor = outer(node);
    let mut parts = Vec::new();
    let mut next_row = anchor.start_position().row;
    let mut cur = anchor.prev_sibling();
    // Rust attributes (#[derive], #[cfg]) sit between docs and the item.
    while let Some(n) = cur {
        if n.kind() == "attribute_item" || n.kind() == "inner_attribute_item" {
            next_row = n.start_position().row;
            cur = n.prev_sibling();
            continue;
        }
        if !n.kind().contains("comment") || n.end_position().row + 1 < next_row {
            break;
        }
        parts.push(n.utf8_text(src).ok()?.trim_end().to_string());
        next_row = n.start_position().row;
        cur = n.prev_sibling();
    }
    if parts.is_empty() {
        return None;
    }
    parts.reverse();
    let d = clean_comment(&parts.join("\n"));
    (!d.is_empty()).then(|| truncate(d))
}

fn truncate(s: String) -> String {
    if s.len() > 2000 {
        let mut end = 2000;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}…", &s[..end])
    } else {
        s
    }
}
