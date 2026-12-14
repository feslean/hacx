//! How a function can end: its declared return type and every exit in its
//! body (`return`, a Rust tail expression, `?`, `throw`/`raise`, `panic!`,
//! `yield`), read from the syntax tree. Nested functions and closures are
//! skipped: their returns are not the enclosing function's.

use serde::Serialize;
use tree_sitter::{Node, Parser};

use crate::lang::{self, Lang};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ExitKind {
    /// An explicit `return`.
    Return,
    /// The value of the body's last expression (Rust blocks, arrow bodies).
    Tail,
    /// Rust `?`: returns early with the error.
    Try,
    /// `throw` / `raise`.
    Throw,
    /// `panic!`, `unreachable!`, `todo!`, `unimplemented!`.
    Panic,
    /// `bail!` / `ensure!`: returns an error early.
    Bail,
    /// `yield`: a value handed out without ending.
    Yield,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Exit {
    pub kind: ExitKind,
    /// 1-based line.
    pub line: usize,
    /// The returned (or thrown) expression as written, on one line; empty for a bare `return`.
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Exits {
    /// Declared return type as written, if the language and code have one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub returns: Option<String>,
    pub exits: Vec<Exit>,
    /// The body can run off its end (no tail value): an implicit bare return.
    pub falls_through: bool,
}

/// Kinds that start a new function scope.
fn is_scope(kind: &str) -> bool {
    kind.contains("lambda")
        || kind.contains("closure")
        || matches!(
            kind,
            "function_item"
                | "function_definition"
                | "function_declaration"
                | "function_expression"
                | "function"
                | "arrow_function"
                | "generator_function"
                | "generator_function_declaration"
                | "method_definition"
                | "method_declaration"
                | "method"
                | "singleton_method"
                | "constructor_declaration"
                | "func_literal"
                | "local_function_statement"
                | "anonymous_function"
                | "anonymous_function_creation_expression"
                | "async_block"
                | "class_declaration"
                | "class_definition"
                | "class"
                | "impl_item"
                | "struct_item"
                | "trait_item"
                | "mod_item"
        )
}

fn one_line(s: &str) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > 120 { format!("{}…", s.chars().take(119).collect::<String>()) } else { s }
}

fn text<'a>(n: Node, src: &'a [u8]) -> &'a str {
    n.utf8_text(src).unwrap_or("")
}

/// The function node for a symbol's byte range (a `const f = () => …`
/// declaration resolves to its arrow function).
fn function_node<'t>(root: Node<'t>, start: usize, end: usize) -> Option<Node<'t>> {
    let mut n = root.named_descendant_for_byte_range(start, end)?;
    while n.start_byte() > start || n.end_byte() < end {
        n = n.parent()?;
    }
    if is_scope(n.kind()) {
        return Some(n);
    }
    // A declaration whose value is a function.
    let mut stack = vec![(n, 0)];
    while let Some((c, d)) = stack.pop() {
        if d > 0 && is_scope(c.kind()) {
            return Some(c);
        }
        if d < 3 {
            let mut w = c.walk();
            for ch in c.named_children(&mut w) {
                stack.push((ch, d + 1));
            }
        }
    }
    Some(n)
}

fn declared_type(f: Node, src: &[u8]) -> Option<String> {
    let t = ["return_type", "result", "returns"]
        .iter()
        .find_map(|k| f.child_by_field_name(k))
        .or_else(|| {
            // C/C++/Java/C#: `type` is the return type on function-like nodes only.
            matches!(f.kind(), "function_definition" | "method_declaration" | "local_function_statement")
                .then(|| f.child_by_field_name("type"))
                .flatten()
        })?;
    let s = one_line(text(t, src));
    let s = s.trim_start_matches(':').trim_start_matches("->").trim();
    (!s.is_empty()).then(|| s.to_string())
}

const PANICS: &[&str] = &["panic", "unreachable", "todo", "unimplemented"];
const BAILS: &[&str] = &["bail", "ensure"];

/// Exits of the function defined at `start..end` (a symbol's byte range).
pub fn exits(path: &str, src: &[u8], start: usize, end: usize) -> Option<Exits> {
    let lang = lang::language_for(path, src)?;
    let spec = lang::spec(lang)?;
    let mut parser = Parser::new();
    parser.set_language(&spec.language).ok()?;
    let tree = parser.parse(src, None)?;
    let f = function_node(tree.root_node(), start, end)?;
    let mut out = Vec::new();
    let body = f.child_by_field_name("body");

    // Walk the body, not entering nested scopes.
    let mut stack: Vec<Node> = body.into_iter().collect();
    if stack.is_empty() {
        let mut w = f.walk();
        stack.extend(f.named_children(&mut w));
    }
    while let Some(n) = stack.pop() {
        let k = n.kind();
        if is_scope(k) {
            continue;
        }
        let exit = |kind, value: Option<Node>| Exit { kind, line: n.start_position().row + 1, value: value.map(|v| one_line(text(v, src))).unwrap_or_default() };
        match k {
            "return_statement" | "return_expression" | "return" if n.is_named() => {
                let mut w = n.walk();
                let v = n.named_children(&mut w).find(|c| !c.kind().contains("comment"));
                // Go returns several values: `return a, b` is an expression_list.
                out.push(exit(ExitKind::Return, v));
            }
            "throw_statement" | "throw_expression" | "raise_statement" => {
                let mut w = n.walk();
                let v = n.named_children(&mut w).find(|c| !c.kind().contains("comment"));
                out.push(exit(ExitKind::Throw, v));
            }
            "try_expression" if lang == Lang::Rust => {
                out.push(exit(ExitKind::Try, n.named_child(0)));
            }
            "yield_expression" | "yield_statement" | "yield" if n.is_named() => {
                let mut w = n.walk();
                let v = n.named_children(&mut w).find(|c| !c.kind().contains("comment"));
                out.push(exit(ExitKind::Yield, v));
            }
            "macro_invocation" => {
                let name = n.child_by_field_name("macro").map(|m| text(m, src)).unwrap_or("");
                let name = name.rsplit("::").next().unwrap_or(name);
                if PANICS.contains(&name) {
                    out.push(Exit { kind: ExitKind::Panic, line: n.start_position().row + 1, value: one_line(text(n, src)) });
                } else if BAILS.contains(&name) {
                    out.push(Exit { kind: ExitKind::Bail, line: n.start_position().row + 1, value: one_line(text(n, src)) });
                }
            }
            _ => {}
        }
        let mut w = n.walk();
        // Reverse so the walk (a stack) visits in source order.
        let kids: Vec<Node> = n.named_children(&mut w).collect();
        stack.extend(kids.into_iter().rev());
    }

    // Tail values: Rust blocks, and expression bodies (arrow functions, lambdas).
    let mut falls_through = false;
    if let Some(b) = body {
        if lang == Lang::Rust && b.kind() == "block" {
            let mut tails = Vec::new();
            rust_tails(b, src, &mut tails);
            if tails.is_empty() {
                falls_through = true;
            }
            out.extend(tails);
        } else if !b.kind().contains("block") && !b.kind().contains("body") && !b.kind().contains("statement") {
            out.push(Exit { kind: ExitKind::Tail, line: b.start_position().row + 1, value: one_line(text(b, src)) });
        } else {
            // Statement bodies run off the end unless their last statement leaves.
            let mut w = b.walk();
            let last = b.named_children(&mut w).filter(|c| !c.kind().contains("comment")).last();
            falls_through = !last.is_some_and(|l| {
                let k = l.kind();
                k.contains("return") || k.contains("throw") || k.contains("raise")
            });
        }
    }
    out.sort_by_key(|e| e.line);
    out.dedup();
    Some(Exits { returns: declared_type(f, src), exits: out, falls_through })
}

/// The values a Rust block evaluates to, following `if`/`match`/nested blocks.
fn rust_tails(block: Node, src: &[u8], out: &mut Vec<Exit>) {
    let mut w = block.walk();
    let last = block.named_children(&mut w).filter(|c| !c.kind().contains("comment")).last();
    let Some(mut e) = last else { return };
    // A block-like expression (`match`, `if`) at the end parses as a statement
    // unless a `;` really ends it.
    if e.kind() == "expression_statement" && !text(e, src).trim_end().ends_with(';')
        && let Some(inner) = e.named_child(0)
    {
        e = inner;
    }
    if e.kind().ends_with("_statement") || e.kind().ends_with("_declaration") || e.kind().ends_with("_item") || e.kind() == "empty_statement" {
        return;
    }
    rust_value(e, src, out);
}

fn rust_value(e: Node, src: &[u8], out: &mut Vec<Exit>) {
    match e.kind() {
        // Counted by the walk already.
        "return_expression" | "macro_invocation" => {}
        "block" | "unsafe_block" => rust_tails(e, src, out),
        "if_expression" => {
            if let Some(c) = e.child_by_field_name("consequence") {
                rust_tails(c, src, out);
            }
            if let Some(alt) = e.child_by_field_name("alternative") {
                // else_clause: `else { … }` or `else if …`.
                let mut w = alt.walk();
                for ch in alt.named_children(&mut w) {
                    rust_value(ch, src, out);
                }
            }
        }
        "match_expression" => {
            if let Some(b) = e.child_by_field_name("body") {
                let mut w = b.walk();
                for arm in b.named_children(&mut w).filter(|a| a.kind() == "match_arm") {
                    if let Some(v) = arm.child_by_field_name("value") {
                        rust_value(v, src, out);
                    }
                }
            }
        }
        _ => out.push(Exit { kind: ExitKind::Tail, line: e.start_position().row + 1, value: one_line(text(e, src)) }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(path: &str, src: &str, name: &str) -> Exits {
        let syms = crate::extract(path, src.as_bytes()).unwrap();
        let s = syms.iter().find(|s| s.name == name).unwrap();
        exits(path, src.as_bytes(), s.start_byte, s.end_byte).unwrap()
    }

    fn kinds(e: &Exits) -> Vec<(ExitKind, String)> {
        e.exits.iter().map(|x| (x.kind, x.value.clone())).collect()
    }

    #[test]
    fn rust_returns_tails_and_early_exits() {
        let src = r#"
fn parse(s: &str) -> Result<u32, Error> {
    if s.is_empty() {
        return Err(Error::Empty);
    }
    let n = s.parse::<u32>()?;
    let f = |x: u32| { return x + 1; };
    if n > 10 { bail!("too big") }
    match n {
        0 => Ok(0),
        _ => { Ok(f(n)) }
    }
}
"#;
        let e = run("a.rs", src, "parse");
        assert_eq!(e.returns.as_deref(), Some("Result<u32, Error>"));
        assert_eq!(
            kinds(&e),
            vec![
                (ExitKind::Return, "Err(Error::Empty)".into()),
                (ExitKind::Try, "s.parse::<u32>()".into()),
                (ExitKind::Bail, "bail!(\"too big\")".into()),
                (ExitKind::Tail, "Ok(0)".into()),
                (ExitKind::Tail, "Ok(f(n))".into()),
            ]
        );
        assert!(!e.falls_through);
    }

    #[test]
    fn rust_unit_function_falls_through() {
        let e = run("a.rs", "fn go(x: i32) {\n    if x > 0 { panic!(\"no\"); }\n    println!(\"{x}\");\n}\n", "go");
        assert_eq!(e.returns, None);
        assert_eq!(kinds(&e), vec![(ExitKind::Panic, "panic!(\"no\")".into())]);
        assert!(e.falls_through);
    }

    #[test]
    fn python_returns_raises_and_fallthrough() {
        let src = "def f(x) -> int:\n    if x:\n        raise ValueError(x)\n    def g():\n        return 9\n    return x + 1\n";
        let e = run("a.py", src, "f");
        assert_eq!(e.returns.as_deref(), Some("int"));
        assert_eq!(kinds(&e), vec![(ExitKind::Throw, "ValueError(x)".into()), (ExitKind::Return, "x + 1".into())]);
        assert!(!e.falls_through);
    }

    #[test]
    fn typescript_arrow_and_function() {
        let src = "function a(x: number): string {\n  if (x) throw new Error('no');\n  return `${x}`;\n}\nconst b = (y: number) => y * 2;\n";
        let e = run("a.ts", src, "a");
        assert_eq!(e.returns.as_deref(), Some("string"));
        assert_eq!(kinds(&e), vec![(ExitKind::Throw, "new Error('no')".into()), (ExitKind::Return, "`${x}`".into())]);
        let e = run("a.ts", src, "b");
        assert_eq!(kinds(&e), vec![(ExitKind::Tail, "y * 2".into())]);
    }

    #[test]
    fn go_multiple_values() {
        let src = "package p\nfunc f(x int) (int, error) {\n\tif x < 0 {\n\t\treturn 0, errors.New(\"neg\")\n\t}\n\treturn x, nil\n}\n";
        let e = run("a.go", src, "f");
        assert_eq!(e.returns.as_deref(), Some("(int, error)"));
        assert_eq!(kinds(&e), vec![(ExitKind::Return, "0, errors.New(\"neg\")".into()), (ExitKind::Return, "x, nil".into())]);
    }
}
