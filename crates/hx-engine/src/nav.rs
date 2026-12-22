//! Code navigation that costs few tokens: search results grouped by the
//! definition they fall in, and the source of one definition instead of a
//! whole file. Built for agents (`hx grep`, `hx code`), usable by anyone.

use anyhow::{Result, bail};
use hx_core::{Repo, worktree};
use hx_symbols::Symbol;
use regex::{Regex, RegexBuilder};
use serde::Serialize;

/// Files larger than this are not searched.
const MAX_FILE: usize = 4 << 20;
/// Characters kept of a matching line.
const LINE_CHARS: usize = 160;

#[derive(Debug, Clone, Default)]
pub struct GrepOpts {
    pub pattern: String,
    /// Repo-relative path prefixes (files or folders); empty = everything.
    pub paths: Vec<String>,
    pub ignore_case: bool,
    /// Whole words only.
    pub word: bool,
    /// The pattern is literal text, not a regex.
    pub fixed: bool,
    /// Hits shown at most (all files).
    pub max: usize,
    /// Hits shown at most per file.
    pub per_file: usize,
}

#[derive(Debug, Serialize)]
pub struct Hit {
    pub line: usize,
    pub text: String,
}

#[derive(Debug, Serialize)]
pub struct Group {
    /// The innermost definition around the hits; None = file level.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol: Option<SymRef>,
    pub hits: Vec<Hit>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SymRef {
    pub kind: String,
    pub path: String,
    pub start_line: usize,
    pub end_line: usize,
}

impl From<&Symbol> for SymRef {
    fn from(s: &Symbol) -> Self {
        SymRef { kind: s.kind.clone(), path: s.path.clone(), start_line: s.start_line, end_line: s.end_line }
    }
}

#[derive(Debug, Serialize)]
pub struct FileHits {
    pub path: String,
    pub lines: usize,
    pub groups: Vec<Group>,
    /// Hits in this file beyond `per_file`.
    pub more: usize,
}

#[derive(Debug, Serialize)]
pub struct GrepOut {
    pub files: Vec<FileHits>,
    /// Every hit, shown or not.
    pub total: usize,
    pub files_matched: usize,
    pub shown: usize,
}

fn build(opts: &GrepOpts) -> Result<Regex> {
    let mut p = if opts.fixed { regex::escape(&opts.pattern) } else { opts.pattern.clone() };
    if opts.word {
        p = format!(r"\b(?:{p})\b");
    }
    Ok(RegexBuilder::new(&p).case_insensitive(opts.ignore_case).build()?)
}

fn in_scope(path: &str, scope: &[String]) -> bool {
    scope.is_empty()
        || scope.iter().any(|s| {
            let s = s.trim_end_matches('/');
            s.is_empty() || s == "." || path == s || path.strip_prefix(s).is_some_and(|r| r.starts_with('/'))
        })
}

fn clip(line: &str) -> String {
    let t = line.trim();
    if t.chars().count() > LINE_CHARS { t.chars().take(LINE_CHARS).collect::<String>() + "…" } else { t.to_string() }
}

/// The innermost definition containing `line`.
fn innermost(syms: &[Symbol], line: usize) -> Option<&Symbol> {
    syms.iter().filter(|s| s.start_line <= line && line <= s.end_line).min_by_key(|s| s.end_line - s.start_line)
}

/// Search the working copy (ignore rules apply; tracked files always count).
pub fn grep(repo: &Repo, opts: &GrepOpts) -> Result<GrepOut> {
    let re = build(opts)?;
    let work = worktree::scan(repo, false)?;
    let mut out = GrepOut { files: Vec::new(), total: 0, files_matched: 0, shown: 0 };
    for path in work.keys() {
        if !in_scope(path, &opts.paths) {
            continue;
        }
        let Ok(data) = worktree::read_file(repo, path) else { continue };
        if data.len() > MAX_FILE || data[..data.len().min(8000)].contains(&0) {
            continue;
        }
        let text = String::from_utf8_lossy(&data);
        let hits: Vec<(usize, &str)> =
            text.lines().enumerate().filter(|(_, l)| re.is_match(l)).map(|(i, l)| (i + 1, l)).collect();
        if hits.is_empty() {
            continue;
        }
        out.total += hits.len();
        out.files_matched += 1;
        let room = opts.max.saturating_sub(out.shown).min(opts.per_file);
        if room == 0 {
            continue;
        }
        let syms = hx_symbols::analyze(path, &data).map(|a| a.symbols).unwrap_or_default();
        // Group consecutive hits by their definition, keeping file order.
        let mut groups: Vec<Group> = Vec::new();
        let mut last: Option<(usize, usize)> = None;
        for &(n, l) in hits.iter().take(room) {
            let s = innermost(&syms, n);
            let key = s.map(|s| (s.start_line, s.end_line));
            if groups.is_empty() || key != last {
                groups.push(Group { symbol: s.map(SymRef::from), hits: Vec::new() });
                last = key;
            }
            groups.last_mut().expect("pushed").hits.push(Hit { line: n, text: clip(l) });
        }
        let shown = room.min(hits.len());
        out.shown += shown;
        out.files.push(FileHits { path: path.clone(), lines: text.lines().count(), groups, more: hits.len() - shown });
    }
    Ok(out)
}

/// What `hx code` was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// `file::Name` — a definition in a file (qualified or bare name).
    Symbol { file: String, name: String },
    /// `file:LINE` — the innermost definition around a line.
    Line { file: String, line: usize },
    /// One-based inclusive source lines, even inside a large definition.
    Range { file: String, start: usize, end: usize },
    /// `Name` — that definition wherever it is.
    Name(String),
    /// `file` — the whole file when it is short, else its outline.
    File(String),
}

impl Target {
    /// Parse `file::Name`, `file:LINE` or `Name`; `rel` turns a user path
    /// into a repo path.
    pub fn parse(s: &str, rel: impl Fn(&str) -> Result<String>) -> Result<Target> {
        if let Some((f, n)) = s.split_once("::")
            && f.contains(['.', '/', '\\'])
        {
            return Ok(Target::Symbol { file: rel(f)?, name: n.to_string() });
        }
        if let Some((f, n)) = s.rsplit_once(':')
            && let Some((a, b)) = n.split_once('-')
            && let (Ok(start), Ok(end)) = (a.parse::<usize>(), b.parse::<usize>())
        {
            if start == 0 || start > end {
                bail!("invalid line range {n}: expected 1 <= start <= end");
            }
            return Ok(Target::Range { file: rel(f)?, start, end });
        }
        if let Some((f, n)) = s.rsplit_once(':')
            && let Ok(line) = n.parse::<usize>()
        {
            return Ok(Target::Line { file: rel(f)?, line });
        }
        if s.contains(['/', '\\']) || s.rsplit_once('.').is_some_and(|(_, ext)| hx_symbols::language_for_path(&format!("x.{ext}")).is_some()) {
            return Ok(Target::File(rel(s)?));
        }
        Ok(Target::Name(s.to_string()))
    }
}

#[derive(Debug, Serialize)]
pub struct Code {
    pub file: String,
    pub symbol: SymRef,
    pub signature: String,
    /// The lines, numbered from `symbol.start_line`.
    pub lines: Vec<String>,
    /// Lines left out after `lines` (over the limit).
    pub cut: usize,
}

fn matches_name(s: &Symbol, name: &str) -> bool {
    s.path == name || s.name == name || s.path.ends_with(&format!(".{name}")) || s.path.ends_with(&format!("::{name}"))
}

fn code_of(file: &str, data: &[u8], s: &Symbol, max_lines: usize) -> Code {
    let text = String::from_utf8_lossy(data);
    let all: Vec<&str> = text.lines().skip(s.start_line - 1).take(s.end_line + 1 - s.start_line).collect();
    let keep = all.len().min(max_lines.max(1));
    Code {
        file: file.to_string(),
        symbol: SymRef::from(s),
        signature: s.signature.clone(),
        lines: all[..keep].iter().map(|l| l.to_string()).collect(),
        cut: all.len() - keep,
    }
}

/// Find the definitions a target names (several when a name is ambiguous).
pub fn code(repo: &Repo, target: &Target, max_lines: usize) -> Result<Vec<Code>> {
    let analyzed = |file: &str| -> Result<(Vec<u8>, Vec<Symbol>)> {
        let data = worktree::read_file(repo, file).map_err(|e| anyhow::anyhow!("{file}: {e}"))?;
        let Some(a) = hx_symbols::analyze(file, &data) else { bail!("{file}: no symbol support for this language") };
        Ok((data, a.symbols))
    };
    match target {
        Target::Range { file, start, end } => {
            if *start == 0 || start > end {
                bail!("invalid line range {start}-{end}");
            }
            let data = worktree::read_file(repo, file).map_err(|e| anyhow::anyhow!("{file}: {e}"))?;
            let text = String::from_utf8_lossy(&data);
            let mut lines = Vec::new();
            let mut count = 0;
            for line in text.lines().skip(start - 1).take(end - start + 1) {
                if count < max_lines.max(1) {
                    lines.push(line.to_owned());
                }
                count += 1;
            }
            if count == 0 {
                bail!("{file}: line {start} is beyond the end of the file");
            }
            Ok(vec![Code {
                file: file.clone(),
                symbol: SymRef { kind: "range".into(), path: format!("{start}-{end}"), start_line: *start, end_line: start + count - 1 },
                signature: String::new(),
                cut: count - lines.len(),
                lines,
            }])
        }
        Target::File(file) => {
            let data = worktree::read_file(repo, file).map_err(|e| anyhow::anyhow!("{file}: {e}"))?;
            let text = String::from_utf8_lossy(&data);
            let lines: Vec<&str> = text.lines().collect();
            if lines.len() <= max_lines.max(1) {
                return Ok(vec![Code {
                    file: file.clone(),
                    symbol: SymRef { kind: "file".into(), path: "(whole file)".into(), start_line: 1, end_line: lines.len() },
                    signature: String::new(),
                    lines: lines.iter().map(|l| l.to_string()).collect(),
                    cut: 0,
                }]);
            }
            // Too long to print whole: its outline, so the next call can name what it needs.
            let syms = hx_symbols::analyze(file, &data).map(|a| a.symbols).unwrap_or_default();
            let top: Vec<&Symbol> = syms
                .iter()
                .filter(|s| !syms.iter().any(|t| !std::ptr::eq(*s, t) && t.start_line <= s.start_line && s.end_line <= t.end_line && (t.start_line, t.end_line) != (s.start_line, s.end_line)))
                .collect();
            let shown: Vec<&Symbol> = if top.len() > 1 { top } else { syms.iter().collect() };
            Ok(vec![Code {
                file: file.clone(),
                symbol: SymRef { kind: "outline".into(), path: format!("{} lines, over --max-lines {max_lines}: its definitions; ask hx code {file}::NAME for the ones you need", lines.len()), start_line: 1, end_line: lines.len() },
                signature: String::new(),
                lines: shown.iter().take(300).map(|s| format!("L{}-{} {} {}  {}", s.start_line, s.end_line, s.kind, s.path, s.signature.lines().next().unwrap_or("").trim().chars().take(90).collect::<String>())).collect(),
                cut: shown.len().saturating_sub(300),
            }])
        }
        Target::Symbol { file, name } => {
            let (data, syms) = analyzed(file)?;
            let exact: Vec<&Symbol> = syms.iter().filter(|s| s.path == *name).collect();
            let found: Vec<&Symbol> = if exact.is_empty() { syms.iter().filter(|s| matches_name(s, name)).collect() } else { exact };
            if found.is_empty() {
                let near: Vec<&str> = syms
                    .iter()
                    .filter(|s| s.name.to_lowercase().contains(&name.to_lowercase()))
                    .map(|s| s.path.as_str())
                    .take(8)
                    .collect();
                bail!("no {name} in {file}{}", if near.is_empty() { String::new() } else { format!(" (similar: {})", near.join(", ")) });
            }
            Ok(found.into_iter().map(|s| code_of(file, &data, s, max_lines)).collect())
        }
        Target::Line { file, line } => {
            let (data, syms) = analyzed(file)?;
            match innermost(&syms, *line) {
                Some(s) => Ok(vec![code_of(file, &data, s, max_lines)]),
                None => bail!("{file}:{line} is not inside a definition"),
            }
        }
        Target::Name(name) => {
            let work = worktree::scan(repo, false)?;
            let mut out = Vec::new();
            for path in work.keys() {
                if hx_symbols::language_for_path(path).is_none() {
                    continue;
                }
                let Ok(data) = worktree::read_file(repo, path) else { continue };
                if data.len() > MAX_FILE || !data.windows(name.len()).any(|w| w == name.as_bytes()) {
                    continue;
                }
                let Some(a) = hx_symbols::analyze(path, &data) else { continue };
                for s in a.symbols.iter().filter(|s| matches_name(s, name)) {
                    out.push(code_of(path, &data, s, max_lines));
                }
                if out.len() >= 10 {
                    break;
                }
            }
            if out.is_empty() {
                bail!("no definition named {name}");
            }
            Ok(out)
        }
    }
}

/// Symbols of a file, optionally filtered by kind and name substring.
pub fn outline(syms: &[Symbol], kinds: &[String], filter: Option<&str>) -> Vec<Symbol> {
    let f = filter.map(str::to_lowercase);
    syms.iter()
        .filter(|s| kinds.is_empty() || kinds.iter().any(|k| s.kind.starts_with(k.as_str())))
        .filter(|s| f.as_ref().is_none_or(|f| s.path.to_lowercase().contains(f)))
        .cloned()
        .collect()
}

/// Text form shared by the CLI and MCP.
pub fn grep_text(o: &GrepOut) -> String {
    let mut s = String::new();
    for f in &o.files {
        s.push_str(&format!("{} ({} lines)\n", f.path, f.lines));
        for g in &f.groups {
            match &g.symbol {
                Some(sym) => s.push_str(&format!("  {} {} {}-{}\n", sym.kind, sym.path, sym.start_line, sym.end_line)),
                None => s.push_str("  (top level)\n"),
            }
            for h in &g.hits {
                s.push_str(&format!("    {}: {}\n", h.line, h.text));
            }
        }
        if f.more > 0 {
            s.push_str(&format!("  … {} more in this file\n", f.more));
        }
    }
    let rest = o.total - o.shown;
    s.push_str(&format!("{} hit(s) in {} file(s)", o.total, o.files_matched));
    if rest > 0 {
        s.push_str(&format!("; {rest} not shown (narrow with a path, -w, or raise --max)"));
    }
    s
}

pub fn code_text(cs: &[Code]) -> String {
    let mut s = String::new();
    if cs.len() > 1 {
        s.push_str(&format!("{} definitions match\n", cs.len()));
    }
    for c in cs {
        if c.symbol.kind == "outline" {
            s.push_str(&format!("{} is {}\n", c.file, c.symbol.path));
            for l in &c.lines {
                s.push_str(&format!("  {l}\n"));
            }
            if c.cut > 0 {
                s.push_str(&format!("  … {} more\n", c.cut));
            }
            continue;
        }
        s.push_str(&format!("{}:{}-{} {} {}\n", c.file, c.symbol.start_line, c.symbol.end_line, c.symbol.kind, c.symbol.path));
        for (i, l) in c.lines.iter().enumerate() {
            s.push_str(&format!("{} {l}\n", c.symbol.start_line + i));
        }
        if c.cut > 0 {
            let next = c.symbol.start_line + c.lines.len();
            let end = c.symbol.end_line.min(next.saturating_add(99));
            s.push_str(&format!("… {} more line(s). Continue with {}:{next}-{end} or raise --max-lines\n", c.cut, c.file));
        }
    }
    s.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn grep_groups_by_definition_and_code_finds_one() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repo::init(dir.path()).unwrap();
        let d = dir.path();
        fs::create_dir_all(d.join("game")).unwrap();
        fs::write(d.join("game/project.godot"), "").unwrap();
        fs::write(
            d.join("game/main.gd"),
            "extends Node\n# click docs\nconst KEEP := 20\n\nfunc _hand_event(ev: String) -> void:\n\tif ev == \"click\":\n\t\t_note(ev)\n\nfunc _note(ev):\n\tprint(ev)\n",
        )
        .unwrap();
        fs::write(d.join("lib.rs"), "pub fn click() -> u8 {\n    1\n}\n").unwrap();

        let o = grep(&repo, &GrepOpts { pattern: "click".into(), max: 80, per_file: 25, ..Default::default() }).unwrap();
        assert_eq!((o.total, o.files_matched), (3, 2));
        let text = grep_text(&o);
        assert!(text.contains("game/main.gd (10 lines)\n  (top level)\n    2: # click docs\n  function _hand_event 5-7\n    6: if ev == \"click\":"), "{text}");
        assert!(text.contains("lib.rs (3 lines)\n  function click 1-3\n    1: pub fn click() -> u8 {"), "{text}");

        // Scoped to a folder, whole words, capped.
        let o = grep(&repo, &GrepOpts { pattern: "ev".into(), paths: vec!["game".into()], word: true, max: 2, per_file: 25, ..Default::default() }).unwrap();
        assert_eq!(o.shown, 2);
        assert!(o.total > 2 && grep_text(&o).contains("not shown"));

        let rel = |p: &str| Ok(p.replace('\\', "/"));
        let t = Target::parse("game/main.gd::_note", rel).unwrap();
        let c = code(&repo, &t, 400).unwrap();
        assert_eq!(code_text(&c), "game/main.gd:9-10 function _note\n9 func _note(ev):\n10 \tprint(ev)");
        let t = Target::parse("game/main.gd:6", rel).unwrap();
        assert_eq!(code(&repo, &t, 1).unwrap()[0].cut, 2);
        assert_eq!(Target::parse("click", rel).unwrap(), Target::Name("click".into()));
        assert_eq!(code(&repo, &Target::Name("click".into()), 400).unwrap()[0].file, "lib.rs");
        assert_eq!(Target::parse("game/main.gd", rel).unwrap(), Target::File("game/main.gd".into()));
        let whole = code(&repo, &Target::File("game/main.gd".into()), 400).unwrap();
        assert_eq!(whole[0].symbol.start_line, 1);
        assert!(code_text(&whole).contains("(whole file)"));
        let outline = code(&repo, &Target::File("game/main.gd".into()), 2).unwrap();
        assert!(code_text(&outline).contains("its definitions"), "{}", code_text(&outline));
        let e = code(&repo, &Target::parse("game/main.gd::note_x", rel).unwrap(), 400).unwrap_err().to_string();
        assert!(e.contains("no note_x in game/main.gd"), "{e}");
    }
}
