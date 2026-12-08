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

fn analysis(file: &str, src: &str) -> Analysis {
    analyze(file, src.as_bytes()).unwrap()
}

fn vis(a: &Analysis, name: &str) -> Visibility {
    a.symbols.iter().find(|s| s.name == name).unwrap_or_else(|| panic!("no {name}: {:?}", a.symbols)).visibility
}

#[test]
fn visibility_classes() {
    let a = analysis("a.rs", "pub fn api() {}\npub(crate) fn module() {}\nfn helper() {}\n");
    assert_eq!((vis(&a, "api"), vis(&a, "module"), vis(&a, "helper")), (Visibility::Public, Visibility::Module, Visibility::Private));

    let a = analysis("a.c", "static int helper(void) { return 0; }\nint open_it(void) { return helper(); }\n");
    assert_eq!((vis(&a, "helper"), vis(&a, "open_it")), (Visibility::Private, Visibility::Module));
    let a = analysis("a.h", "int open_it(void);\n#define MAX 3\n");
    assert_eq!(vis(&a, "open_it"), Visibility::Public);

    let a = analysis("a.py", "def run():\n    pass\ndef _help():\n    pass\n");
    assert_eq!((vis(&a, "run"), vis(&a, "_help")), (Visibility::Public, Visibility::Private));

    let a = analysis("a.ts", "export function api() {}\nfunction helper() {}\n");
    assert_eq!((vis(&a, "api"), vis(&a, "helper")), (Visibility::Public, Visibility::Module));

    let a = analysis("A.java", "class A { public void a() {} private void b() {} }\n");
    assert_eq!((vis(&a, "a"), vis(&a, "b")), (Visibility::Public, Visibility::Private));

    let a = analysis("a.go", "package x\nfunc Open() {}\nfunc helper() {}\n");
    assert_eq!((vis(&a, "Open"), vis(&a, "helper")), (Visibility::Public, Visibility::Private));
}

#[test]
fn docs_and_signatures() {
    let a = analysis("a.rs", "/// Opens a socket.\n/// Returns the fd.\n#[inline]\npub fn open(port: u16) -> i32 {\n    0\n}\n");
    let s = &a.symbols[0];
    assert_eq!(s.doc.as_deref(), Some("Opens a socket.\nReturns the fd."));
    assert_eq!(s.signature, "pub fn open(port: u16) -> i32");

    let a = analysis("a.py", "def f(x):\n    \"\"\"Do f.\"\"\"\n    return x\n");
    assert_eq!(a.symbols[0].doc.as_deref(), Some("Do f."));
    assert_eq!(a.symbols[0].signature, "def f(x)");

    let a = analysis("a.c", "/* Adds. */\nint add(int a, int b) { return a + b; }\n");
    assert_eq!(a.symbols[0].doc.as_deref(), Some("Adds."));
}

#[test]
fn calls_and_imports() {
    let a = analysis("a.c", "#include \"net.h\"\n#include <stdio.h>\nint main(void) { open_it(); return 0; }\n");
    assert_eq!(a.imports, vec!["net.h", "stdio.h"]);
    assert!(a.calls.iter().any(|c| c.name == "open_it" && c.from.as_deref() == Some("main")), "{:?}", a.calls);

    let a = analysis("m.rs", "mod tree;\nuse crate::repo::Repo;\nfn f() { g(); }\n");
    assert!(a.imports.contains(&"tree".to_string()), "{:?}", a.imports);
    assert!(a.imports.iter().any(|i| i.starts_with("crate::repo")), "{:?}", a.imports);
    assert!(a.calls.iter().any(|c| c.name == "g"), "{:?}", a.calls);

    let a = analysis("a.py", "import os.path\nfrom .util import x\n");
    assert_eq!(a.imports, vec!["os.path", ".util"]);

    let a = analysis("a.ts", "import { x } from './util';\n");
    assert_eq!(a.imports, vec!["./util"]);
}

#[test]
fn every_language_with_imports_compiles_them() {
    for l in lang::ALL {
        if !lang::import_query_is_empty(*l) {
            assert!(lang::imports_ok(*l), "import query failed for {l:?}");
        }
    }
}

#[test]
fn c_body_change_is_detected() {
    let old = "int add(int a, int b) { return a + b; }\nint add(int a, int b);\n";
    let new = "int add(int a, int b) { return a - b; }\nint add(int a, int b);\n";
    let d: Vec<_> = diff("x.c", Some(old.as_bytes()), Some(new.as_bytes())).unwrap().into_iter().map(|c| format!("{} {}", c.kind, c.path)).collect();
    assert_eq!(d, vec!["function add"]);
}

#[test]
fn symbol_renames() {
    let old = "fn parse_all(x: u8) -> u8 {\n    let y = x + 1;\n    y * 2\n}\n\nfn keep() {}\n";
    // Renamed and recursive call updated: identical once the name is masked.
    let new = "fn parse_every(x: u8) -> u8 {\n    let y = x + 1;\n    y * 2\n}\n\nfn keep() {}\n";
    let d = diff("x.rs", Some(old.as_bytes()), Some(new.as_bytes())).unwrap();
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].status, SymbolStatus::Renamed);
    assert_eq!((d[0].path.as_str(), d[0].from.as_deref()), ("parse_every", Some("parse_all")));

    // Renamed and lightly edited (3 of 4 lines kept) still pairs; unrelated does not.
    let edited = "fn parse_every(x: u8) -> u8 {\n    let y = x + 1;\n    y * 3\n}\n\nfn keep() {}\nfn other() -> bool {\n    true\n}\n";
    let d = diff("x.rs", Some(old.as_bytes()), Some(edited.as_bytes())).unwrap();
    let mut got: Vec<String> = d.iter().map(|c| format!("{}{}", c.status.sigil(), c.path)).collect();
    got.sort();
    assert_eq!(got, vec!["+other", ">parse_every"]);
    assert!(similarity(b"a\nb\nc\n", b"a\nb\nd\n") >= 66);
}

#[test]
fn headers_pick_c_or_cpp() {
    use crate::{Lang, language_for};
    let c = b"/* class Foo { } */\n#include <stdio.h>\nstruct node { int new; int class; };\nint count(struct node *n);\n";
    assert_eq!(language_for("inc/list.h", c), Some(Lang::C));
    let syms = crate::extract("inc/list.h", c).unwrap();
    assert!(syms.iter().any(|s| s.name == "node"), "{syms:?}");
    let cpp = b"#include <vector>\nnamespace geo {\nclass Point { public: int x; };\n}\n";
    assert_eq!(language_for("inc/geo.h", cpp), Some(Lang::Cpp));
    assert_eq!(language_for("inc/geo.hpp", c), Some(Lang::Cpp));
}

#[test]
fn gdscript_by_indentation() {
    let src = "extends Node\r\n\
const NotesScript = preload(\"res://scripts/notes.gd\")\r\n\
const KEEP := 50  # per pet\r\n\
const WORDS := [\"a\",\r\n\
\t\"b # not a comment\"]\r\n\
signal tickled(times: int)\r\n\
@onready var _panel: Control = $Panel\r\n\
\r\n\
## Called on every hand event.\r\n\
## Second doc line.\r\n\
func _hand_event(ev: String,\r\n\
\t\tday: int) -> void:\r\n\
\tvar n := 1\r\n\
\tif ev == \"tickle\":\r\n\
\t\tNotesScript.note(_panel, ev)\r\n\
\t\t_bump(n)\r\n\
\t# trailing comment\r\n\
\r\n\
static func _bump(n: int) -> int:\r\n\
\treturn n + 1\r\n\
\r\n\
class Inner extends RefCounted:\r\n\
\tvar x := 0\r\n\
\tfunc poke() -> void:\r\n\
\t\tx += 1\r\n\
\t\tvar f := func(): return 1\r\n\
\r\n\
func last():\r\n\
\tpass\r\n";
    let a = crate::analyze("scripts/main.gd", src.as_bytes()).unwrap();
    let got: Vec<String> = a.symbols.iter().map(|s| format!("{} {} {}-{}", s.kind, s.path, s.start_line, s.end_line)).collect();
    assert_eq!(
        got,
        vec![
            "constant NotesScript 2-2",
            "constant KEEP 3-3",
            "constant WORDS 4-5",
            "signal tickled 6-6",
            "variable _panel 7-7",
            "function _hand_event 11-16",
            "function _bump 19-20",
            "class Inner 22-26",
            "variable Inner.x 23-23",
            "method Inner.poke 24-26",
            "function last 28-29",
        ]
    );
    let he = a.symbols.iter().find(|s| s.name == "_hand_event").unwrap();
    assert_eq!(he.signature, "func _hand_event(ev: String, day: int) -> void");
    assert_eq!(he.doc.as_deref(), Some("Called on every hand event.\nSecond doc line."));
    assert_eq!(he.visibility, crate::Visibility::Private);
    assert_eq!(a.symbols.iter().find(|s| s.name == "last").unwrap().visibility, crate::Visibility::Public);
    let calls: Vec<String> = a.calls.iter().map(|c| format!("{}:{:?}:{}", c.name, c.style, c.from.as_deref().unwrap_or("-"))).collect();
    assert!(calls.contains(&"note:Scoped:_hand_event".to_string()), "{calls:?}");
    assert!(calls.contains(&"_bump:Plain:_hand_event".to_string()), "{calls:?}");
    assert!(!calls.iter().any(|c| c.starts_with("_hand_event:") || c.starts_with("tickled:")), "{calls:?}");
    assert_eq!(a.imports, vec!["res://scripts/notes.gd".to_string()]);
}
