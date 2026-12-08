//! Language registry: file extensions, grammars, tag queries, qualification.

use std::sync::OnceLock;

use serde::Serialize;
use tree_sitter::{Language, Query};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    C,
    Cpp,
    CSharp,
    /// Godot's GDScript: no grammar, see `gdscript.rs`.
    GdScript,
    Go,
    Java,
    JavaScript,
    Kotlin,
    Lua,
    Php,
    Python,
    Ruby,
    Rust,
    Scala,
    Shell,
    Swift,
    Tsx,
    TypeScript,
}

pub const ALL: &[Lang] = &[
    Lang::C,
    Lang::Cpp,
    Lang::CSharp,
    Lang::Go,
    Lang::Java,
    Lang::JavaScript,
    Lang::Kotlin,
    Lang::Lua,
    Lang::Php,
    Lang::Python,
    Lang::Ruby,
    Lang::Rust,
    Lang::Scala,
    Lang::Shell,
    Lang::Swift,
    Lang::Tsx,
    Lang::TypeScript,
];

/// Language of a file from its path and content: a `.h` header is C++ only
/// when it uses C++ (classes, namespaces, templates, `::`, access labels),
/// otherwise C, so C code that uses C++ keywords as names still parses.
pub fn language_for(path: &str, src: &[u8]) -> Option<Lang> {
    let lang = language_for_path(path)?;
    let file = path.rsplit('/').next().unwrap_or(path);
    if lang == Lang::Cpp && file.to_ascii_lowercase().ends_with(".h") && !looks_like_cpp(src) {
        return Some(Lang::C);
    }
    Some(lang)
}

fn looks_like_cpp(src: &[u8]) -> bool {
    let raw = String::from_utf8_lossy(&src[..src.len().min(256 * 1024)]);
    // Drop block comments (keeping line breaks) so their words don't count.
    let mut text = String::with_capacity(raw.len());
    let mut rest: &str = &raw;
    while let Some(i) = rest.find("/*") {
        text.push_str(&rest[..i]);
        match rest[i + 2..].find("*/") {
            Some(j) => {
                text.extend(rest[i..i + 2 + j + 2].chars().filter(|c| *c == '\n'));
                rest = &rest[i + 2 + j + 2..];
            }
            None => {
                rest = "";
            }
        }
    }
    text.push_str(rest);
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with("//") || l.is_empty() {
            continue;
        }
        let words: Vec<&str> = l.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).collect();
        let first = words.first().copied().unwrap_or("");
        let cpp_start = match first {
            "namespace" | "template" => true,
            "class" => !l.contains('='),
            "using" => words.len() >= 2 && l.ends_with(';'),
            _ => false,
        };
        if cpp_start {
            return true;
        }
        if l.starts_with('#') {
            // `#include <vector>`: standard C++ headers have no extension.
            if let Some(rest) = l.strip_prefix("#include") {
                let r = rest.trim();
                if r.starts_with('<') && r.ends_with('>') && !r.contains('.') {
                    return true;
                }
            }
            continue;
        }
        if matches!(l, "public:" | "private:" | "protected:") || l.contains("::") || l.contains("extern \"C++\"") || words.contains(&"constexpr") {
            return true;
        }
    }
    false
}

pub fn language_for_path(path: &str) -> Option<Lang> {
    let file = path.rsplit('/').next().unwrap_or(path);
    let ext = file.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())?;
    Some(match ext.as_str() {
        "c" => Lang::C,
        // Headers are parsed as C++: a superset that handles both in practice.
        "h" | "hh" | "hpp" | "hxx" | "h++" | "cc" | "cpp" | "cxx" | "c++" | "ino" | "ipp" | "tpp" => Lang::Cpp,
        "cs" => Lang::CSharp,
        "gd" => Lang::GdScript,
        "go" => Lang::Go,
        "java" => Lang::Java,
        "js" | "mjs" | "cjs" | "jsx" => Lang::JavaScript,
        "kt" | "kts" => Lang::Kotlin,
        "lua" => Lang::Lua,
        "php" => Lang::Php,
        "py" | "pyi" => Lang::Python,
        "rb" | "rake" | "gemspec" => Lang::Ruby,
        "rs" => Lang::Rust,
        "scala" | "sc" => Lang::Scala,
        "sh" | "bash" => Lang::Shell,
        "swift" => Lang::Swift,
        "tsx" => Lang::Tsx,
        "ts" | "mts" | "cts" => Lang::TypeScript,
        _ => return None,
    })
}

pub(crate) struct Spec {
    pub language: Language,
    pub query: Query,
    /// (node kind, name field) of non-definition nodes that qualify names.
    pub containers: &'static [(&'static str, &'static str)],
    pub separator: &'static str,
    /// Query with a `@path` capture for import/include targets.
    pub imports: Option<Query>,
}

const BASH_TAGS: &str = r#"
(function_definition name: (word) @name) @definition.function
"#;

const KOTLIN_TAGS: &str = r#"
(class_declaration name: (identifier) @name) @definition.class
(object_declaration name: (identifier) @name) @definition.object
(function_declaration name: (identifier) @name) @definition.function
"#;

const SCALA_TAGS: &str = r#"
(class_definition name: (_) @name) @definition.class
(object_definition name: (_) @name) @definition.object
(trait_definition name: (_) @name) @definition.interface
(enum_definition name: (_) @name) @definition.enum
(function_definition name: (_) @name) @definition.function
(function_declaration name: (_) @name) @definition.function
"#;

/// Extra C/C++ definitions the upstream tag queries omit. Prototypes make
/// header APIs visible even when their bodies live elsewhere.
const C_EXTRA: &str = r#"
(preproc_def name: (identifier) @name) @definition.macro
(preproc_function_def name: (identifier) @name) @definition.macro
(declaration declarator: (function_declarator declarator: (identifier) @name)) @definition.prototype
(declaration declarator: (pointer_declarator declarator: (function_declarator declarator: (identifier) @name))) @definition.prototype
"#;

/// Call-site patterns for grammars whose tag queries capture none.
fn call_query(lang: Lang) -> &'static str {
    match lang {
        Lang::C => {
            "(call_expression function: (identifier) @name) @reference.call
             (call_expression function: (field_expression field: (field_identifier) @name)) @reference.call"
        }
        Lang::Cpp => {
            "(call_expression function: (identifier) @name) @reference.call
             (call_expression function: (field_expression field: (field_identifier) @name)) @reference.call
             (call_expression function: (qualified_identifier name: (identifier) @name)) @reference.call"
        }
        Lang::CSharp => {
            "(invocation_expression function: (identifier) @name) @reference.call
             (invocation_expression function: (member_access_expression name: (identifier) @name)) @reference.call"
        }
        Lang::Swift => "(call_expression (simple_identifier) @name) @reference.call",
        Lang::Shell => "(command name: (command_name (word) @name)) @reference.call",
        _ => "",
    }
}

/// Import/include queries; each captures the target as `@path`.
fn import_query(lang: Lang) -> &'static str {
    match lang {
        Lang::C | Lang::Cpp => "(preproc_include path: (_) @path)",
        Lang::Python => {
            "(import_statement name: (dotted_name) @path)
             (import_statement name: (aliased_import name: (dotted_name) @path))
             (import_from_statement module_name: (_) @path)"
        }
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx => {
            "(import_statement source: (string (string_fragment) @path))
             (export_statement source: (string (string_fragment) @path))"
        }
        Lang::Rust => {
            "(mod_item name: (identifier) @path !body)
             (use_declaration argument: (_) @path)"
        }
        Lang::Go => "(import_spec path: (interpreted_string_literal) @path)",
        Lang::Java => "(import_declaration (scoped_identifier) @path)",
        Lang::CSharp => "(using_directive (qualified_name) @path) (using_directive (identifier) @path)",
        Lang::Kotlin => "(import (qualified_identifier) @path)",
        Lang::Php => "(namespace_use_clause (qualified_name) @path)",
        Lang::Lua | Lang::Ruby | Lang::Shell | Lang::Swift | Lang::Scala | Lang::GdScript => "",
    }
}

const CPP_EXTRA: &str = r#"
(namespace_definition name: (_) @name) @definition.module
"#;

fn build(lang: Lang) -> Option<Spec> {
    let ts_js = || format!("{}\n{}", tree_sitter_javascript::TAGS_QUERY, tree_sitter_typescript::TAGS_QUERY);
    let (language, queries, containers, separator): (Language, Vec<String>, &'static [(&str, &str)], &str) = match lang {
        Lang::GdScript => return None, // scanned by gdscript.rs, no grammar
        Lang::C => (
            tree_sitter_c::LANGUAGE.into(),
            vec![format!("{}\n{C_EXTRA}", tree_sitter_c::TAGS_QUERY), tree_sitter_c::TAGS_QUERY.into()],
            &[],
            "::",
        ),
        Lang::Cpp => (
            tree_sitter_cpp::LANGUAGE.into(),
            vec![
                format!("{}\n{}\n{C_EXTRA}\n{CPP_EXTRA}", tree_sitter_c::TAGS_QUERY, tree_sitter_cpp::TAGS_QUERY),
                format!("{}\n{C_EXTRA}\n{CPP_EXTRA}", tree_sitter_cpp::TAGS_QUERY),
                tree_sitter_cpp::TAGS_QUERY.into(),
            ],
            &[],
            "::",
        ),
        Lang::CSharp => (tree_sitter_c_sharp::LANGUAGE.into(), vec![tree_sitter_c_sharp::TAGS_QUERY.into()], &[], "."),
        Lang::Go => (tree_sitter_go::LANGUAGE.into(), vec![tree_sitter_go::TAGS_QUERY.into()], &[], "."),
        Lang::Java => (tree_sitter_java::LANGUAGE.into(), vec![tree_sitter_java::TAGS_QUERY.into()], &[], "."),
        Lang::JavaScript => {
            (tree_sitter_javascript::LANGUAGE.into(), vec![tree_sitter_javascript::TAGS_QUERY.into()], &[], ".")
        }
        Lang::Kotlin => (tree_sitter_kotlin_ng::LANGUAGE.into(), vec![KOTLIN_TAGS.into()], &[], "."),
        Lang::Lua => (tree_sitter_lua::LANGUAGE.into(), vec![tree_sitter_lua::TAGS_QUERY.into()], &[], "."),
        Lang::Php => (tree_sitter_php::LANGUAGE_PHP.into(), vec![tree_sitter_php::TAGS_QUERY.into()], &[], "::"),
        Lang::Python => (tree_sitter_python::LANGUAGE.into(), vec![tree_sitter_python::TAGS_QUERY.into()], &[], "."),
        Lang::Ruby => (tree_sitter_ruby::LANGUAGE.into(), vec![tree_sitter_ruby::TAGS_QUERY.into()], &[], "::"),
        Lang::Rust => (
            tree_sitter_rust::LANGUAGE.into(),
            vec![tree_sitter_rust::TAGS_QUERY.into()],
            &[("impl_item", "type")],
            "::",
        ),
        Lang::Scala => (tree_sitter_scala::LANGUAGE.into(), vec![SCALA_TAGS.into()], &[], "."),
        Lang::Shell => (tree_sitter_bash::LANGUAGE.into(), vec![BASH_TAGS.into()], &[], "."),
        Lang::Swift => (tree_sitter_swift::LANGUAGE.into(), vec![tree_sitter_swift::TAGS_QUERY.into()], &[], "."),
        Lang::Tsx => (
            tree_sitter_typescript::LANGUAGE_TSX.into(),
            vec![ts_js(), tree_sitter_typescript::TAGS_QUERY.into()],
            &[],
            ".",
        ),
        Lang::TypeScript => (
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            vec![ts_js(), tree_sitter_typescript::TAGS_QUERY.into()],
            &[],
            ".",
        ),
    };
    // Try the richest query first (with call sites); fall back if it doesn't
    // compile against this grammar version.
    let calls = call_query(lang);
    let variants: Vec<String> = queries
        .iter()
        .filter(|_| !calls.is_empty())
        .map(|q| format!("{q}\n{calls}"))
        .chain(queries.iter().cloned())
        .collect();
    let query = variants.iter().find_map(|q| Query::new(&language, q).ok())?;
    // A Rust `mod x;` is an import of a file; `!body` needs a recent runtime,
    // so fall back to `use` only if that query fails.
    let iq = import_query(lang);
    let imports = if iq.is_empty() {
        None
    } else {
        Query::new(&language, iq).ok().or_else(|| match lang {
            Lang::Rust => Query::new(&language, "(use_declaration argument: (_) @path)").ok(),
            Lang::Kotlin => None,
            _ => {
                // Try each pattern alone and keep the ones that compile.
                let ok: Vec<&str> = iq.split('\n').map(str::trim).filter(|l| Query::new(&language, l).is_ok()).collect();
                Query::new(&language, &ok.join("\n")).ok()
            }
        })
    };
    Some(Spec { language, query, containers, separator, imports })
}

pub(crate) fn spec(lang: Lang) -> Option<&'static Spec> {
    static CACHE: OnceLock<Vec<(Lang, OnceLock<Option<Spec>>)>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| ALL.iter().map(|&l| (l, OnceLock::new())).collect());
    let slot = &cache.iter().find(|(l, _)| *l == lang)?.1;
    slot.get_or_init(|| build(lang)).as_ref()
}

#[allow(dead_code)]
pub fn import_query_is_empty(lang: Lang) -> bool {
    import_query(lang).is_empty()
}

/// Whether imports are extracted for this language.
#[allow(dead_code)]
pub fn imports_ok(lang: Lang) -> bool {
    spec(lang).is_some_and(|s| s.imports.is_some())
}

/// Whether this language's query compiled (for `hx doctor` later).
#[allow(dead_code)]
pub fn query_ok(lang: Lang) -> bool {
    spec(lang).is_some()
}
