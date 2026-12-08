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

pub fn language_for_path(path: &str) -> Option<Lang> {
    let file = path.rsplit('/').next().unwrap_or(path);
    let ext = file.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())?;
    Some(match ext.as_str() {
        "c" => Lang::C,
        // Headers are parsed as C++: a superset that handles both in practice.
        "h" | "hh" | "hpp" | "hxx" | "h++" | "cc" | "cpp" | "cxx" | "c++" | "ino" | "ipp" | "tpp" => Lang::Cpp,
        "cs" => Lang::CSharp,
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

/// Extra C/C++ definitions the upstream tag queries omit.
const C_EXTRA: &str = r#"
(preproc_def name: (identifier) @name) @definition.macro
(preproc_function_def name: (identifier) @name) @definition.macro
"#;

const CPP_EXTRA: &str = r#"
(namespace_definition name: (_) @name) @definition.module
"#;

fn build(lang: Lang) -> Option<Spec> {
    let ts_js = || format!("{}\n{}", tree_sitter_javascript::TAGS_QUERY, tree_sitter_typescript::TAGS_QUERY);
    let (language, queries, containers, separator): (Language, Vec<String>, &'static [(&str, &str)], &str) = match lang {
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
    // Try the richest query first; fall back if it doesn't compile against
    // this grammar version.
    let query = queries.iter().find_map(|q| Query::new(&language, q).ok())?;
    Some(Spec { language, query, containers, separator })
}

pub(crate) fn spec(lang: Lang) -> Option<&'static Spec> {
    static CACHE: OnceLock<Vec<(Lang, OnceLock<Option<Spec>>)>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| ALL.iter().map(|&l| (l, OnceLock::new())).collect());
    let slot = &cache.iter().find(|(l, _)| *l == lang)?.1;
    slot.get_or_init(|| build(lang)).as_ref()
}

/// Whether this language's query compiled (for `hx doctor` later).
#[allow(dead_code)]
pub fn query_ok(lang: Lang) -> bool {
    spec(lang).is_some()
}
