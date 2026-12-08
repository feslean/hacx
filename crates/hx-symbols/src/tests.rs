use super::*;

fn paths(file: &str, src: &str) -> Vec<String> {
    extract(file, src.as_bytes())
        .unwrap_or_else(|| panic!("{file}: unsupported"))
        .into_iter()
        .map(|s| format!("{} {}", s.kind, s.path))
        .collect()
}

#[test]
fn every_language_compiles_its_query() {
    let failed: Vec<_> = lang::ALL.iter().filter(|l| !lang::query_ok(**l)).collect();
    assert!(failed.is_empty(), "queries failed for {failed:?}");
}

#[test]
fn rust_qualifies_impl_methods() {
    let p = paths(
        "a.rs",
        "struct Parser;\nimpl Parser {\n    fn parse(&self) {}\n}\nfn main() {}\nmod net { fn open() {} }\n",
    );
    assert!(p.contains(&"method Parser::parse".into()), "{p:?}");
    assert!(p.contains(&"function main".into()), "{p:?}");
    assert!(p.contains(&"module net".into()), "{p:?}");
    assert!(p.iter().any(|s| s.ends_with("net::open")), "{p:?}");
}

#[test]
fn c_functions_and_macros() {
    let p = paths("a.c", "#define MAX 10\nstatic int add(int a, int b) { return a + b; }\nstruct pt { int x; };\n");
    assert!(p.contains(&"function add".into()), "{p:?}");
    assert!(p.contains(&"macro MAX".into()), "{p:?}");
}

#[test]
fn cpp_namespaces_and_classes() {
    let p = paths("a.hpp", "namespace net {\nclass Socket {\npublic:\n  void open() {}\n};\n}\n");
    assert!(p.iter().any(|s| s.ends_with("net::Socket")), "{p:?}");
    assert!(p.iter().any(|s| s.contains("Socket::open")), "{p:?}");
}

#[test]
fn python_classes() {
    let p = paths("a.py", "class Foo:\n    def bar(self):\n        pass\n\ndef baz():\n    pass\n");
    assert!(p.contains(&"class Foo".into()), "{p:?}");
    assert!(p.contains(&"function Foo.bar".into()), "{p:?}");
    assert!(p.contains(&"function baz".into()), "{p:?}");
}

#[test]
fn typescript_and_others_find_something() {
    let cases = [
        ("a.ts", "export class A { m(): void {} }\nfunction f() {}\ninterface I { x: number }\n"),
        ("a.tsx", "function App() { return <div/>; }\n"),
        ("a.js", "class A { m() {} }\nfunction f() {}\n"),
        ("a.go", "package x\nfunc F() {}\ntype T struct{}\nfunc (t T) M() {}\n"),
        ("A.java", "class A { void m() {} }\n"),
        ("a.cs", "class A { void M() {} }\n"),
        ("a.rb", "class A\n  def m; end\nend\n"),
        ("a.php", "<?php\nclass A { function m() {} }\nfunction f() {}\n"),
        ("a.kt", "class A { fun m() {} }\nfun f() {}\n"),
        ("a.scala", "object A { def m(): Unit = {} }\n"),
        ("a.swift", "class A { func m() {} }\nfunc f() {}\n"),
        ("a.lua", "function f() end\nlocal function g() end\n"),
        ("a.sh", "f() { echo hi; }\nfunction g { echo hi; }\n"),
    ];
    for (file, src) in cases {
        let p = paths(file, src);
        assert!(!p.is_empty(), "{file}: no symbols");
    }
}

#[test]
fn symbol_diff() {
    let old = "fn a() { 1 }\nfn b() { 2 }\nfn c() {}\n";
    let new = "fn c() {}\n\nfn a() { 1 }\nfn b() { 3 }\nfn d() {}\n";
    let mut d: Vec<_> =
        diff("x.rs", Some(old.as_bytes()), Some(new.as_bytes())).unwrap().into_iter().map(|c| format!("{}{}", c.status.sigil(), c.path)).collect();
    d.sort();
    // `a` and `c` moved but did not change.
    assert_eq!(d, vec!["+d", "~b"]);
}

#[test]
fn container_not_modified_when_only_method_changes() {
    let old = "class A:\n    def m(self):\n        return 1\n";
    let new = "class A:\n    def m(self):\n        return 2\n";
    let d: Vec<_> = diff("x.py", Some(old.as_bytes()), Some(new.as_bytes())).unwrap().into_iter().map(|c| c.path).collect();
    assert_eq!(d, vec!["A.m"]);
}
