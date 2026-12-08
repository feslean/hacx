//! GDScript (Godot) without a grammar. The language is indentation-based, so
//! definitions and their extents come from a line scan of the source with
//! strings and comments masked out: a definition ends at the next statement
//! indented no deeper than itself.
//!
//! Symbols: `func` (function at file level, method in an inner class),
//! `class`, `signal`, `enum`, and file- or class-level `const` (constant) and
//! `var` (variable). Names starting with `_` are private. Doc comments are
//! the `#`/`##` lines right above a definition. Imports are the targets of
//! `preload(...)`, `load(...)` and `extends "..."`.

use crate::{Analysis, Call, CallStyle, Lang, Symbol, Visibility};

/// Strings and comments blanked (newlines kept), so brackets, `#` and
/// keywords inside them don't count.
fn mask(src: &[u8]) -> Vec<u8> {
    let mut m = src.to_vec();
    let mut i = 0;
    while i < src.len() {
        match src[i] {
            b'#' => {
                while i < src.len() && src[i] != b'\n' {
                    m[i] = b' ';
                    i += 1;
                }
            }
            q @ (b'"' | b'\'') => {
                let triple = src.len() >= i + 3 && src[i + 1] == q && src[i + 2] == q;
                let open = if triple { 3 } else { 1 };
                i += open;
                while i < src.len() {
                    if src[i] == b'\\' {
                        m[i] = b' ';
                        if i + 1 < src.len() && src[i + 1] != b'\n' {
                            m[i + 1] = b' ';
                        }
                        i += 2;
                        continue;
                    }
                    if src[i] == q && (!triple || (src.len() >= i + 3 && src[i + 1] == q && src[i + 2] == q)) {
                        i += open;
                        break;
                    }
                    if src[i] == b'\n' && !triple {
                        break; // unterminated: stop at the line end
                    }
                    if src[i] != b'\n' {
                        m[i] = b' ';
                    }
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    m
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80
}

fn indent_of(line: &[u8]) -> usize {
    let mut w = 0;
    for &c in line {
        match c {
            b'\t' => w += 4,
            b' ' => w += 1,
            _ => break,
        }
    }
    w
}

struct Line {
    start: usize,
    /// End, without the line break (and a `\r` before it).
    end: usize,
    indent: usize,
    /// Only whitespace once strings and comments are masked.
    empty: bool,
    /// Starts a statement: not inside brackets, not a `\` continuation.
    stmt: bool,
}

fn lines(src: &[u8], m: &[u8]) -> Vec<Line> {
    let mut out = Vec::new();
    let mut depth: i32 = 0;
    let mut cont = false;
    let mut start = 0;
    while start <= src.len() {
        let nl = src[start..].iter().position(|&c| c == b'\n').map_or(src.len(), |p| start + p);
        let mut end = nl;
        if end > start && src[end - 1] == b'\r' {
            end -= 1;
        }
        let ml = &m[start..end];
        let empty = ml.iter().all(|c| c.is_ascii_whitespace());
        let stmt = depth <= 0 && !cont && !empty;
        for &c in ml {
            match c {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                _ => {}
            }
        }
        if !empty {
            cont = ml.iter().rev().find(|c| !c.is_ascii_whitespace()) == Some(&b'\\');
        }
        out.push(Line { start, end, indent: indent_of(&src[start..end]), empty, stmt });
        if nl == src.len() {
            break;
        }
        start = nl + 1;
    }
    out
}

/// `[static ]func name`, `class Name`, … → (kind, name, keyword offset).
fn definition(text: &str) -> Option<(&'static str, String)> {
    let mut t = text.trim_start();
    // Annotations on the same line: `@onready var x`, `@export_range(0, 1) var y`.
    while let Some(rest) = t.strip_prefix('@') {
        let n = rest.bytes().take_while(|&c| is_ident(c)).count();
        let mut r = &rest[n..];
        if r.starts_with('(') {
            let mut d = 0;
            let mut cut = r.len();
            for (i, c) in r.char_indices() {
                match c {
                    '(' => d += 1,
                    ')' => {
                        d -= 1;
                        if d == 0 {
                            cut = i + 1;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            r = &r[cut..];
        }
        t = r.trim_start();
    }
    let t = t.strip_prefix("static ").map(str::trim_start).unwrap_or(t);
    let (kw, rest) = t.split_once(|c: char| c.is_whitespace())?;
    let kind = match kw {
        "func" => "function",
        "class" => "class",
        "signal" => "signal",
        "enum" => "enum",
        "const" => "constant",
        "var" => "variable",
        _ => return None,
    };
    let name: String = rest.trim_start().chars().take_while(|&c| c.is_alphanumeric() || c == '_').collect();
    if name.is_empty() {
        return None; // `func(x):` lambdas, anonymous `enum {`
    }
    Some((kind, name))
}

const NOT_CALLS: &[&str] = &[
    "if", "elif", "while", "for", "match", "return", "func", "signal", "and", "or", "not", "in", "is", "as", "await", "assert",
    "preload", "super", "self",
];

pub(crate) fn analyze(src: &[u8]) -> Analysis {
    let m = mask(src);
    let ls = lines(src, &m);
    let text = |a: usize, b: usize| String::from_utf8_lossy(&src[a..b]).into_owned();

    // (symbol index, indent) of the definitions still open.
    let mut open: Vec<(usize, usize)> = Vec::new();
    let mut syms: Vec<Symbol> = Vec::new();
    // Last line holding code, to end definitions on.
    let mut last_code: Option<usize> = None;
    let close = |syms: &mut Vec<Symbol>, idx: usize, last: usize| {
        let l = &ls[last];
        let s = &mut syms[idx];
        if l.end >= s.start_byte {
            s.end_byte = l.end;
            s.end_line = last + 1;
        }
    };
    for (n, l) in ls.iter().enumerate() {
        if l.stmt {
            while let Some(&(idx, ind)) = open.last() {
                if ind < l.indent {
                    break;
                }
                open.pop();
                if let Some(last) = last_code {
                    close(&mut syms, idx, last);
                }
            }
            let mline = String::from_utf8_lossy(&m[l.start..l.end]).into_owned();
            if let Some((mut kind, name)) = definition(&mline) {
                // Locals (vars, consts, lambdas) inside a function are not symbols.
                let parent = open.last().map(|&(i, _)| i);
                let in_func = parent.is_some_and(|i| matches!(syms[i].kind.as_str(), "function" | "method"));
                if !in_func {
                    if kind == "function" && parent.is_some_and(|i| syms[i].kind == "class") {
                        kind = "method";
                    }
                    let path = match parent {
                        Some(i) => format!("{}.{name}", syms[i].path),
                        None => name.clone(),
                    };
                    let start = l.start + (l.end - l.start) - mline.trim_start().len();
                    let signature = signature(src, &m, start, kind);
                    let doc = doc_above(src, &ls, n);
                    let visibility = if name.starts_with('_') { Visibility::Private } else { Visibility::Public };
                    syms.push(Symbol {
                        kind: kind.to_string(),
                        name,
                        path,
                        visibility,
                        signature,
                        doc,
                        start_byte: start,
                        end_byte: l.end,
                        start_line: n + 1,
                        end_line: n + 1,
                    });
                    open.push((syms.len() - 1, l.indent));
                }
            }
        }
        if !l.empty {
            last_code = Some(n);
        }
    }
    if let Some(last) = last_code {
        while let Some((idx, _)) = open.pop() {
            close(&mut syms, idx, last);
        }
    }
    syms.sort_by_key(|s| (s.start_byte, std::cmp::Reverse(s.end_byte)));

    // Call sites.
    let mut calls = Vec::new();
    let line_of = |b: usize| ls.partition_point(|l| l.start <= b);
    let mut i = 0;
    while i < m.len() {
        if is_ident(m[i]) && (i == 0 || !is_ident(m[i - 1])) {
            let s = i;
            while i < m.len() && is_ident(m[i]) {
                i += 1;
            }
            if m[s].is_ascii_digit() {
                continue;
            }
            let mut j = i;
            while j < m.len() && (m[j] == b' ' || m[j] == b'\t') {
                j += 1;
            }
            if j >= m.len() || m[j] != b'(' {
                continue;
            }
            let name = text(s, i);
            if NOT_CALLS.contains(&name.as_str()) {
                continue;
            }
            // Skip the name in `func name(` / `signal name(`.
            let before = String::from_utf8_lossy(&m[s.saturating_sub(8)..s]).into_owned();
            let before = before.trim_end();
            if before.ends_with("func") || before.ends_with("signal") {
                continue;
            }
            let mut k = s;
            while k > 0 && (m[k - 1] == b' ' || m[k - 1] == b'\t') {
                k -= 1;
            }
            let style = if k > 0 && m[k - 1] == b'.' {
                let mut q = k - 1;
                while q > 0 && is_ident(m[q - 1]) {
                    q -= 1;
                }
                if q < k - 1 && m[q].is_ascii_uppercase() { CallStyle::Scoped } else { CallStyle::Method }
            } else {
                CallStyle::Plain
            };
            let from = syms
                .iter()
                .filter(|sy| sy.start_byte <= s && i <= sy.end_byte)
                .min_by_key(|sy| sy.end_byte - sy.start_byte)
                .map(|sy| sy.path.clone());
            calls.push(Call { name, style, line: line_of(s), from });
        } else {
            i += 1;
        }
    }

    Analysis { language: Lang::GdScript, symbols: syms, calls, imports: imports(src, &m, &ls) }
}

/// The declaration head: up to the `:` that opens a body (functions,
/// classes), else the first line.
fn signature(src: &[u8], m: &[u8], start: usize, kind: &str) -> String {
    let mut depth = 0i32;
    let mut end = start;
    let body = matches!(kind, "function" | "class");
    while end < m.len() {
        match m[end] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b':' if body && depth == 0 => break,
            b'\n' if depth <= 0 => break,
            _ => {}
        }
        end += 1;
    }
    let s = String::from_utf8_lossy(&src[start..end]);
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let one = one.replace("( ", "(").replace(" )", ")");
    if one.chars().count() > 200 { one.chars().take(200).collect::<String>() + "…" } else { one }
}

/// `#` / `##` lines right above line `n` (annotation lines skipped).
fn doc_above(src: &[u8], ls: &[Line], n: usize) -> Option<String> {
    let mut out = Vec::new();
    let mut k = n;
    while k > 0 {
        k -= 1;
        let t = String::from_utf8_lossy(&src[ls[k].start..ls[k].end]).trim().to_string();
        if let Some(c) = t.strip_prefix('#') {
            let c = c.trim_start_matches('#');
            out.push(c.strip_prefix(' ').unwrap_or(c).to_string());
        } else if t.starts_with('@') && out.is_empty() {
            continue;
        } else {
            break;
        }
    }
    if out.is_empty() {
        return None;
    }
    out.reverse();
    Some(out.join("\n").trim().to_string()).filter(|s| !s.is_empty())
}

fn imports(src: &[u8], m: &[u8], ls: &[Line]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |s: String| {
        if !s.is_empty() && !out.contains(&s) {
            out.push(s);
        }
    };
    // The string right after byte `at` (skipping spaces and one `(`).
    let string_at = |mut at: usize| -> Option<String> {
        while at < src.len() && matches!(src[at], b' ' | b'\t' | b'(') {
            at += 1;
        }
        let q = *src.get(at)?;
        if q != b'"' && q != b'\'' {
            return None;
        }
        let end = src[at + 1..].iter().position(|&c| c == q || c == b'\n')? + at + 1;
        Some(String::from_utf8_lossy(&src[at + 1..end]).into_owned())
    };
    for kw in [&b"preload"[..], &b"load"[..]] {
        let mut i = 0;
        while let Some(p) = m[i..].windows(kw.len()).position(|w| w == kw) {
            let s = i + p;
            i = s + kw.len();
            let word_start = s == 0 || !is_ident(m[s - 1]);
            if word_start && i < m.len() && !is_ident(m[i]) && let Some(t) = string_at(i) {
                push(t);
            }
        }
    }
    for l in ls.iter().filter(|l| l.stmt) {
        let t = String::from_utf8_lossy(&m[l.start..l.end]);
        let t = t.trim_start();
        if let Some(rest) = t.strip_prefix("extends") {
            let at = l.end - rest.len();
            if let Some(s) = string_at(at) {
                push(s);
            }
        }
    }
    out
}
