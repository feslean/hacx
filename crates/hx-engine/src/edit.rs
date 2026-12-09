//! `hx edit`: many edits in one call, anchored to symbols, all or nothing.
//!
//! The script (stdin) is a list of operations, each a header line followed
//! by its body:
//!
//! ```text
//! @@ create path/new_file.gd          body = the whole file
//! @@ append path/file.gd              body added at the end
//! @@ replace path/file.gd::name       body replaces the definition's lines
//! @@ insert-after path/file.gd::name  body inserted after its last line
//! @@ insert-before path/file.gd::name body inserted before its first line
//! @@ delete path/file.gd::name        (no body)
//! @@ change path/file.gd[::name]      one or more blocks, searched inside
//! <<<                                 the definition (or the whole file):
//! old lines                           old must occur exactly once; when
//! ===                                 only indentation differs it still
//! new lines                           matches and new lines take the
//! >>>                                 file's indentation
//! ```
//!
//! Bodies are inserted as written (one trailing newline before the next
//! header is dropped). Files keep their line endings (CRLF stays CRLF).
//! Every operation is checked before anything is written; if one fails,
//! nothing changes and every failure is reported.

use std::collections::BTreeMap;

use anyhow::{Result, bail};
use hx_core::Repo;
use hx_symbols::SymbolChange;
use serde::Serialize;

const VERBS: &[&str] = &["create", "append", "replace", "insert-after", "insert-before", "delete", "change"];

#[derive(Debug, Clone)]
pub struct Op {
    pub verb: String,
    pub file: String,
    pub symbol: Option<String>,
    pub body: String,
    /// Script line of the header, for messages.
    pub at: usize,
}

/// Parse a script; `rel` maps user paths to repo paths.
pub fn parse(script: &str, rel: impl Fn(&str) -> Result<String>) -> Result<Vec<Op>> {
    let script = script.replace("\r\n", "\n");
    let mut ops: Vec<Op> = Vec::new();
    let mut body: Vec<&str> = Vec::new();
    let finish = |ops: &mut Vec<Op>, body: &mut Vec<&str>| {
        if let Some(op) = ops.last_mut() {
            op.body = body.join("\n");
        }
        body.clear();
    };
    for (i, line) in script.split('\n').enumerate() {
        let head = line.strip_prefix("@@ ").map(str::trim).and_then(|h| {
            let (verb, target) = h.split_once(char::is_whitespace).unwrap_or((h, ""));
            VERBS.contains(&verb).then(|| (verb.to_string(), target.trim().to_string()))
        });
        match head {
            Some((verb, target)) => {
                finish(&mut ops, &mut body);
                if target.is_empty() {
                    bail!("line {}: @@ {verb} needs a target (path or path::name)", i + 1);
                }
                let (file, symbol) = match target.split_once("::") {
                    // `file::(top level)`, `file::` or `file::*`: the whole file.
                    Some((f, s)) if matches!(s.trim(), "" | "*" | "(top level)" | "(top-level)" | "top level" | "(file)") => (f.to_string(), None),
                    Some((f, s)) => (f.to_string(), Some(s.trim().to_string())),
                    None => (target.clone(), None),
                };
                if matches!(verb.as_str(), "replace" | "insert-after" | "insert-before" | "delete") && symbol.is_none() {
                    bail!("line {}: @@ {verb} needs path::name", i + 1);
                }
                ops.push(Op { verb, file: rel(&file)?, symbol, body: String::new(), at: i + 1 });
            }
            None => {
                if ops.is_empty() {
                    if line.trim().is_empty() {
                        continue;
                    }
                    bail!("line {}: expected an operation header like `@@ replace file::name` (verbs: {})", i + 1, VERBS.join(", "));
                }
                body.push(line);
            }
        }
    }
    finish(&mut ops, &mut body);
    // A body ends with the newline before the next header (or EOF): drop one.
    for op in &mut ops {
        if op.body.ends_with('\n') {
            op.body.pop();
        } else if op.body.is_empty() {
            continue;
        }
    }
    if ops.is_empty() {
        bail!("empty script: write operations like `@@ replace file::name` followed by the new text");
    }
    Ok(ops)
}

#[derive(Debug, Serialize)]
pub struct FileOut {
    pub path: String,
    pub created: bool,
    pub ops: usize,
    pub added: usize,
    pub removed: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbols: Option<Vec<SymbolChange>>,
    /// false: the file no longer parses (tree-sitter languages only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub syntax_ok: Option<bool>,
    /// The changed lines with one line of context (modified files only),
    /// so the agent needn't run `hx diff` to check where an edit landed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
}

/// Hunks of a file's diff, LF only, header dropped, at most `cap` lines.
fn echo_diff(path: &str, old: &[u8], new: &[u8], cap: usize) -> Option<String> {
    let norm = |b: &[u8]| String::from_utf8_lossy(b).replace("\r\n", "\n").into_bytes();
    let d = hx_core::worktree::unified_diff(path, &norm(old), &norm(new), 1)?;
    let lines: Vec<&str> = d.lines().filter(|l| !l.starts_with("--- ") && !l.starts_with("+++ ")).collect();
    if lines.is_empty() {
        return None;
    }
    let mut out: Vec<String> = lines.iter().take(cap).map(|l| l.to_string()).collect();
    if lines.len() > cap {
        out.push(format!("… {} more diff line(s): hx diff {path}", lines.len() - cap));
    }
    Some(out.join("\n"))
}

struct Text {
    lines: Vec<String>,
    crlf: bool,
    final_nl: bool,
}

impl Text {
    fn from(bytes: &[u8]) -> Text {
        let s = String::from_utf8_lossy(bytes);
        let crlf = s.matches("\r\n").count() * 2 > s.matches('\n').count().max(1);
        let n = s.replace("\r\n", "\n");
        let final_nl = n.ends_with('\n');
        let body = n.strip_suffix('\n').unwrap_or(&n);
        let lines = if body.is_empty() && !final_nl { Vec::new() } else { body.split('\n').map(str::to_string).collect() };
        Text { lines, crlf, final_nl: final_nl || bytes.is_empty() }
    }
    fn bytes(&self) -> Vec<u8> {
        let nl = if self.crlf { "\r\n" } else { "\n" };
        let mut s = self.lines.join(nl);
        if self.final_nl && !self.lines.is_empty() {
            s.push_str(nl);
        }
        s.into_bytes()
    }
    fn src(&self) -> Vec<u8> {
        let mut s = self.lines.join("\n");
        s.push('\n');
        s.into_bytes()
    }
}

fn body_lines(body: &str) -> Vec<String> {
    body.split('\n').map(str::to_string).collect()
}

/// (first, last) 1-based lines of `name` in the current text.
fn locate(path: &str, t: &Text, name: &str) -> Result<(usize, usize)> {
    let src = t.src();
    let Some(syms) = hx_symbols::extract(path, &src) else { bail!("{path}: no symbol support; use @@ change {path} or @@ append") };
    let exact: Vec<_> = syms.iter().filter(|s| s.path == name).collect();
    let found: Vec<_> = if exact.is_empty() { syms.iter().filter(|s| crate::symbol_matches(&s.path, name) || s.name == name).collect() } else { exact };
    match found.as_slice() {
        [s] => Ok((s.start_line, s.end_line)),
        [] => {
            let near: Vec<&str> = syms.iter().filter(|s| s.name.to_lowercase().contains(&name.to_lowercase())).map(|s| s.path.as_str()).take(6).collect();
            bail!("no {name} in {path}{}", if near.is_empty() { String::new() } else { format!(" (similar: {})", near.join(", ")) })
        }
        many => bail!("{name} is ambiguous in {path}: {}", many.iter().map(|s| format!("{} L{}", s.path, s.start_line)).collect::<Vec<_>>().join(", ")),
    }
}

fn indent(s: &str) -> &str {
    &s[..s.len() - s.trim_start().len()]
}

/// Apply `<<< old === new >>>` blocks inside lines [lo, hi] (1-based).
fn change_blocks(t: &mut Text, lo: usize, hi: usize, body: &str, what: &str) -> Result<()> {
    let mut blocks: Vec<(Vec<String>, Vec<String>)> = Vec::new();
    let mut state = 0; // 0 outside, 1 old, 2 new
    let (mut old, mut new) = (Vec::new(), Vec::new());
    for l in body.split('\n') {
        match (state, l.trim_end()) {
            (0, "<<<") => state = 1,
            (0, x) if x.trim().is_empty() => {}
            (0, _) => bail!("{what}: text outside a <<< … === … >>> block"),
            (1, "===") => state = 2,
            (2, ">>>") => {
                blocks.push((std::mem::take(&mut old), std::mem::take(&mut new)));
                state = 0;
            }
            (1, _) => old.push(l.to_string()),
            (_, _) => new.push(l.to_string()),
        }
    }
    if state != 0 {
        bail!("{what}: unterminated block (each needs <<<, === and >>>)");
    }
    if blocks.is_empty() {
        bail!("{what}: no <<< old === new >>> block");
    }
    let mut hi = hi;
    for (old, new) in blocks {
        if old.iter().all(|l| l.trim().is_empty()) {
            bail!("{what}: an empty <<< block can't be located; use insert-after/append");
        }
        let n = old.len();
        let window = |exact: bool| -> Vec<usize> {
            (lo..=hi.saturating_sub(n - 1))
                .filter(|&s| s >= 1 && s + n - 1 <= t.lines.len())
                .filter(|&s| {
                    old.iter().enumerate().all(|(k, o)| {
                        let a = &t.lines[s - 1 + k];
                        if exact { a.trim_end() == o.trim_end() } else { a.trim() == o.trim() }
                    })
                })
                .collect()
        };
        let mut at = window(true);
        let mut reindent = false;
        if at.is_empty() {
            at = window(false);
            reindent = true;
        }
        if at.is_empty() {
            // Like an editor's replace: the old text may be part of a line
            // (or start and end mid-line), as long as it occurs once.
            match substring_replace(t, lo, hi, &old, &new) {
                Ok(Some(new_hi)) => {
                    hi = new_hi;
                    continue;
                }
                Ok(None) => {}
                Err(n) => bail!("{what}: old text occurs {n} times in it; add more of the line around it"),
            }
        }
        let start = match at.as_slice() {
            [s] => *s,
            [] => {
                let first = old.iter().find(|l| !l.trim().is_empty()).map(|l| l.trim()).unwrap_or("");
                let near: Vec<String> = (lo..=hi.min(t.lines.len()))
                    .filter(|&k| t.lines[k - 1].contains(first) || (first.len() > 12 && t.lines[k - 1].contains(&first[..12])))
                    .take(3)
                    .map(|k| format!("L{k}: {}", t.lines[k - 1].trim()))
                    .collect();
                let closest = closest_lines(t, lo, hi, &old);
                bail!(
                    "{what}: old text not found{}{}",
                    if near.is_empty() { String::new() } else { format!(" (near: {})", near.join(" | ")) },
                    closest.map(|c| format!("\n    closest text there, to copy exactly:\n{c}")).unwrap_or_default()
                )
            }
            many => bail!("{what}: old text occurs {} times (lines {}); add a line of context", many.len(), many.iter().map(|s| s.to_string()).collect::<Vec<_>>().join(", ")),
        };
        let mut repl = new.clone();
        if reindent {
            let given = old.iter().find(|l| !l.trim().is_empty()).map(|l| indent(l).to_string()).unwrap_or_default();
            let actual = (0..n).map(|k| &t.lines[start - 1 + k]).find(|l| !l.trim().is_empty()).map(|l| indent(l).to_string()).unwrap_or_default();
            repl = new.iter().map(|l| match l.strip_prefix(given.as_str()) { Some(r) if !l.trim().is_empty() => format!("{actual}{r}"), _ => l.clone() }).collect();
        }
        t.lines.splice(start - 1..start - 1 + n, repl.iter().cloned());
        hi = (hi + repl.len()).saturating_sub(n);
    }
    Ok(())
}

/// Replace `old` (joined with newlines, first line's indentation optional)
/// inside lines [lo, hi] when it occurs exactly once there. Ok(Some(new hi))
/// when replaced, Ok(None) when absent, Err(count) when ambiguous.
fn substring_replace(t: &mut Text, lo: usize, hi: usize, old: &[String], new: &[String]) -> std::result::Result<Option<usize>, usize> {
    let hi = hi.min(t.lines.len());
    if lo == 0 || lo > hi {
        return Ok(None);
    }
    let region = t.lines[lo - 1..hi].join("\n");
    let mut needle = old.join("\n");
    let mut repl = new.join("\n");
    let count = |n: &str| if n.trim().is_empty() { 0 } else { region.matches(n).count() };
    let mut n = count(&needle);
    if n == 0 {
        // The first line's indentation may be the agent's, not the file's.
        let (a, b) = (needle.trim_start().to_string(), repl.trim_start().to_string());
        if a.len() != needle.len() {
            needle = a;
            repl = b;
            n = count(&needle);
        }
    }
    match n {
        0 => Ok(None),
        1 => {
            let replaced = region.replacen(&needle, &repl, 1);
            let lines: Vec<String> = replaced.split('\n').map(str::to_string).collect();
            let new_hi = lo - 1 + lines.len();
            t.lines.splice(lo - 1..hi, lines);
            Ok(Some(new_hi))
        }
        k => Err(k),
    }
}

/// The lines in [lo, hi] most like `old` (same count), numbered, when they
/// are at least half alike: lets the agent fix its old text without reading.
fn closest_lines(t: &Text, lo: usize, hi: usize, old: &[String]) -> Option<String> {
    let n = old.len().max(1);
    let hi = hi.min(t.lines.len());
    let want = old.iter().map(|l| l.trim()).collect::<Vec<_>>().join("\n");
    let mut best: Option<(f32, usize)> = None;
    for s in lo.max(1)..=hi.saturating_sub(n - 1).max(lo.max(1)) {
        if s + n - 1 > t.lines.len() {
            break;
        }
        let got = t.lines[s - 1..s - 1 + n].iter().map(|l| l.trim()).collect::<Vec<_>>().join("\n");
        let r = similar::TextDiff::from_chars(want.as_str(), got.as_str()).ratio();
        if best.is_none_or(|(b, _)| r > b) {
            best = Some((r, s));
        }
    }
    let (r, s) = best?;
    if r < 0.5 {
        return None;
    }
    Some(t.lines[s - 1..s - 1 + n].iter().enumerate().map(|(k, l)| format!("    L{} {l}", s + k)).collect::<Vec<_>>().join("\n"))
}

fn apply_op(t: &mut Text, op: &Op, exists: bool) -> Result<()> {
    let what = format!("line {} (@@ {} {}{})", op.at, op.verb, op.file, op.symbol.as_ref().map(|s| format!("::{s}")).unwrap_or_default());
    let wrap = |e: anyhow::Error| anyhow::anyhow!("{what}: {e}");
    match op.verb.as_str() {
        "create" => {
            if exists {
                bail!("{what}: {} already exists (use replace/change/append)", op.file);
            }
            *t = Text { lines: body_lines(&op.body), crlf: false, final_nl: true };
        }
        "append" => {
            if !exists {
                bail!("{what}: no such file (use create)");
            }
            while t.lines.last().is_some_and(|l| l.is_empty()) {
                t.lines.pop();
            }
            t.lines.extend(body_lines(&op.body));
            t.final_nl = true;
        }
        "replace" | "insert-after" | "insert-before" | "delete" => {
            if !exists {
                bail!("{what}: no such file");
            }
            let (a, b) = locate(&op.file, t, op.symbol.as_deref().unwrap_or_default()).map_err(wrap)?;
            let body = body_lines(&op.body);
            match op.verb.as_str() {
                "replace" => {
                    t.lines.splice(a - 1..b, body);
                }
                "insert-after" => {
                    t.lines.splice(b..b, body);
                }
                "insert-before" => {
                    t.lines.splice(a - 1..a - 1, body);
                }
                _ => {
                    t.lines.drain(a - 1..b);
                    // Don't leave two blank lines where the definition was.
                    if a >= 2 && t.lines.get(a - 2).is_some_and(|l| l.trim().is_empty()) && t.lines.get(a - 1).is_some_and(|l| l.trim().is_empty()) {
                        t.lines.remove(a - 1);
                    }
                }
            }
        }
        "change" => {
            if !exists {
                bail!("{what}: no such file");
            }
            let (lo, hi) = match &op.symbol {
                Some(s) => locate(&op.file, t, s).map_err(wrap)?,
                None => (1, t.lines.len()),
            };
            change_blocks(t, lo, hi, &op.body, &what)?;
        }
        v => bail!("{what}: unknown verb {v}"),
    }
    Ok(())
}

/// Check every operation, then write all files (or none).
pub fn apply(repo: &Repo, ops: &[Op]) -> Result<Vec<FileOut>> {
    let mut texts: BTreeMap<String, (Option<Vec<u8>>, Text, usize)> = BTreeMap::new();
    let mut errors = Vec::new();
    for op in ops {
        let entry = match texts.get_mut(&op.file) {
            Some(e) => e,
            None => {
                let orig = std::fs::read(repo.root().join(&op.file)).ok();
                let t = Text::from(orig.as_deref().unwrap_or_default());
                texts.entry(op.file.clone()).or_insert((orig, t, 0))
            }
        };
        let exists = entry.0.is_some() || entry.2 > 0;
        if let Err(e) = apply_op(&mut entry.1, op, exists) {
            errors.push(format!("{e:#}"));
        } else {
            entry.2 += 1;
        }
    }
    if !errors.is_empty() {
        bail!("nothing was written; {} of {} operation(s) failed:\n  {}", errors.len(), ops.len(), errors.join("\n  "));
    }
    let mut out = Vec::new();
    let mut echo_left: usize = 160;
    for (path, (orig, t, n)) in &mut texts {
        if orig.is_none() {
            t.crlf = neighbours_crlf(repo, path);
        }
        let new = t.bytes();
        let full = repo.root().join(path);
        if let Some(dir) = full.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&full, &new)?;
        let old = orig.clone().unwrap_or_default();
        let (added, removed) = hx_core::worktree::line_stats(&old, &new);
        out.push(FileOut {
            path: path.clone(),
            created: orig.is_none(),
            ops: *n,
            added,
            removed,
            symbols: hx_symbols::diff(path, orig.as_deref(), Some(&new)),
            syntax_ok: hx_symbols::syntax_ok(path, &new),
            diff: match orig {
                Some(o) if echo_left > 0 => {
                    let d = echo_diff(path, o, &new, echo_left.min(70));
                    echo_left = echo_left.saturating_sub(d.as_ref().map_or(0, |d| d.lines().count()));
                    d
                }
                Some(_) => Some(format!("(diff not shown: hx diff {path})")),
                None => None,
            },
        });
    }
    Ok(out)
}

/// New files take the line endings most files beside them use.
fn neighbours_crlf(repo: &Repo, path: &str) -> bool {
    let dir = repo.root().join(path).parent().map(|d| d.to_path_buf()).unwrap_or_else(|| repo.root().to_path_buf());
    let ext = std::path::Path::new(path).extension().map(|e| e.to_os_string());
    let Ok(rd) = std::fs::read_dir(&dir) else { return false };
    let mut files: Vec<std::path::PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.is_file()).collect();
    // Same extension first.
    files.sort_by_key(|p| p.extension().map(|e| e.to_os_string()) != ext);
    let (mut crlf, mut lf) = (0, 0);
    for f in files.iter().take(6) {
        let Ok(b) = std::fs::read(f) else { continue };
        let head = &b[..b.len().min(64 << 10)];
        if head.contains(&0) {
            continue;
        }
        let n = head.iter().filter(|&&c| c == b'\n').count();
        let r = head.windows(2).filter(|w| w == b"\r\n").count();
        if n == 0 {
            continue;
        }
        if r * 2 > n { crlf += 1 } else { lf += 1 }
    }
    crlf > lf
}

pub fn text(files: &[FileOut]) -> String {
    let n: usize = files.iter().map(|f| f.ops).sum();
    let mut s = format!("edited {} file(s), {n} operation(s)\n", files.len());
    for f in files {
        s.push_str(&format!("{} {}  +{} -{}\n", if f.created { 'A' } else { 'M' }, f.path, f.added, f.removed));
        for c in f.symbols.iter().flatten() {
            s.push_str(&format!("    {} {} {}  L{}-{}\n", c.status.sigil(), c.kind, c.path, c.start_line, c.end_line));
        }
        if f.syntax_ok == Some(false) {
            s.push_str("    ! the file has syntax errors now\n");
        }
        if let Some(d) = &f.diff {
            for l in d.lines() {
                s.push_str(&format!("    {l}\n"));
            }
        }
    }
    s.push_str("(above: every line this edit changed, so no hx diff or status is needed to check it)");
    s.trim_end().to_string()
}

/// Test lines that use what an edit changed: names of the definitions it
/// modified or removed, and the scripts it modified. An agent learns here,
/// in the edit's own output, which tests may need the same change, instead
/// of hunting for them with greps and reads.
pub fn tests_touching(repo: &Repo, files: &[FileOut]) -> Vec<String> {
    const COMMON: &[&str] = &["init", "_init", "ready", "_ready", "process", "_process", "open", "close", "update", "draw", "_draw", "main", "run", "test", "setup", "name", "data", "rows", "text", "value", "items", "load", "save"];
    let edited: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
    let mut names: Vec<String> = Vec::new();
    for f in files.iter().filter(|f| !f.created) {
        for c in f.symbols.iter().flatten() {
            if matches!(c.status, hx_symbols::SymbolStatus::Added) {
                continue;
            }
            let n = c.path.rsplit(['.', ':']).next().unwrap_or(&c.path).to_string();
            if n.len() >= 4 && !COMMON.contains(&n.as_str()) && !names.contains(&n) {
                names.push(n);
            }
        }
        // A script is used by name: its file name (preload/import) and class-style name.
        let file = f.path.rsplit('/').next().unwrap_or(&f.path).to_string();
        let stem = file.split('.').next().unwrap_or("").to_string();
        if stem.len() >= 4 && !names.contains(&file) {
            names.push(file);
            let class: String = stem.split('_').filter(|w| !w.is_empty()).map(|w| w[..1].to_uppercase() + &w[1..]).collect();
            if stem.contains('_') && !names.contains(&class) {
                names.push(class);
            }
        }
    }
    if names.is_empty() {
        return Vec::new();
    }
    let Ok(work) = crate::worktree::scan(repo, false) else { return Vec::new() };
    let word = |line: &str, n: &str| {
        line.match_indices(n).any(|(i, _)| {
            let before = line[..i].chars().next_back();
            let after = line[i + n.len()..].chars().next();
            !before.is_some_and(|c| c.is_alphanumeric() || c == '_') && !after.is_some_and(|c| c.is_alphanumeric() || c == '_')
        })
    };
    let mut out = Vec::new();
    for path in work.keys() {
        if !crate::explore::is_test(path) || edited.contains(&path.as_str()) || hx_symbols::language_for_path(path).is_none() || path.split('/').any(|s| s.starts_with('.')) {
            continue;
        }
        let Ok(data) = crate::worktree::read_file(repo, path) else { continue };
        if data.len() > 2_000_000 {
            continue;
        }
        let text = String::from_utf8_lossy(&data);
        let mut hits = 0;
        for (i, line) in text.lines().enumerate() {
            let t = line.trim_start();
            if t.starts_with('#') || t.starts_with("//") || t.starts_with("--") || t.starts_with('*') {
                continue;
            }
            let used: Vec<&String> = names.iter().filter(|n| word(line, n)).collect();
            if used.is_empty() {
                continue;
            }
            hits += 1;
            if hits <= 4 {
                let l: String = line.trim().chars().take(110).collect();
                out.push(format!("{path}:{} [{}] {l}", i + 1, used.iter().map(|n| n.as_str()).collect::<Vec<_>>().join(", ")));
            }
        }
        if hits > 4 {
            out.push(format!("{path}: … {} more line(s)", hits - 4));
        }
        if out.len() >= 24 {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn tests_that_use_an_edited_definition_are_named() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repo::init(dir.path()).unwrap();
        let d = dir.path();
        fs::create_dir_all(d.join("tests")).unwrap();
        fs::write(d.join("notes_panel.gd"), "func show_rows(x):\n\treturn x\n").unwrap();
        fs::write(d.join("tests/test_panel.gd"), "const NotesPanel = preload(\"res://notes_panel.gd\")\nfunc t():\n\tassert(NotesPanel.show_rows(1) == 1)\nfunc u():\n\tpass\n").unwrap();
        let rel = |p: &str| Ok(p.to_string());
        let out = apply(&repo, &parse("@@ change notes_panel.gd::show_rows\n<<<\n\treturn x\n===\n\treturn x + 1\n>>>\n", rel).unwrap()).unwrap();
        let hits = tests_touching(&repo, &out);
        assert!(hits.iter().any(|h| h.starts_with("tests/test_panel.gd:3") && h.contains("show_rows")), "{hits:?}");
        assert!(hits.iter().any(|h| h.starts_with("tests/test_panel.gd:1")), "{hits:?}");
        assert!(!hits.iter().any(|h| h.contains(":5")), "{hits:?}");
    }

    #[test]
    fn change_takes_part_of_a_line_like_an_editor() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repo::init(dir.path()).unwrap();
        let d = dir.path();
        fs::write(d.join("m.gd"), "func _n():\n\tvar e = A.sane(B.sane(x, 1), 2)\n\treturn e\n").unwrap();
        let rel = |p: &str| Ok(p.to_string());
        let script = "@@ change m.gd::_n\n<<<\n\tvar e = A.sane(\n===\n\tvar e = C.sane(A.sane(\n>>>\n<<<\n, 2)\n===\n, 2))\n>>>\n";
        apply(&repo, &parse(script, rel).unwrap()).unwrap();
        assert_eq!(fs::read_to_string(d.join("m.gd")).unwrap(), "func _n():\n\tvar e = C.sane(A.sane(B.sane(x, 1), 2))\n\treturn e\n");
        // Ambiguous: named, nothing written.
        let e = apply(&repo, &parse("@@ change m.gd::_n\n<<<\nsane(\n===\nfoo(\n>>>\n", rel).unwrap()).unwrap_err().to_string();
        assert!(e.contains("occurs 3 times"), "{e}");
        // Not there: the closest lines are shown to copy.
        let e = apply(&repo, &parse("@@ change m.gd::_n\n<<<\n\treturn ee\n===\n\treturn e\n>>>\n", rel).unwrap()).unwrap_err().to_string();
        assert!(e.contains("closest text there") && e.contains("L3 \treturn e"), "{e}");
    }

    #[test]
    fn script_edits_by_symbol_all_or_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repo::init(dir.path()).unwrap();
        let d = dir.path();
        fs::write(d.join("main.gd"), "extends Node\r\n\r\nfunc _a(ev):\r\n\tif ev == \"tickle\":\r\n\t\tprint(ev)\r\n\r\nfunc _b():\r\n\tpass\r\n").unwrap();
        let rel = |p: &str| Ok(p.to_string());
        let script = "@@ change main.gd::_a\n<<<\n    print(ev)\n===\n    print(ev)\n    _note(ev)\n>>>\n@@ insert-after main.gd::_b\n\nfunc _note(ev):\n\tpass\n@@ create notes/k.gd\nextends RefCounted\n";
        let ops = parse(script, rel).unwrap();
        assert_eq!(ops.len(), 3);
        let out = apply(&repo, &ops).unwrap();
        let main = fs::read_to_string(d.join("main.gd")).unwrap();
        assert_eq!(
            main,
            "extends Node\r\n\r\nfunc _a(ev):\r\n\tif ev == \"tickle\":\r\n\t\tprint(ev)\r\n\t\t_note(ev)\r\n\r\nfunc _b():\r\n\tpass\r\n\r\nfunc _note(ev):\r\n\tpass\r\n"
        );
        assert_eq!(fs::read_to_string(d.join("notes/k.gd")).unwrap(), "extends RefCounted\n");
        apply(&repo, &parse("@@ create b.gd\nextends Node\npass\n", rel).unwrap()).unwrap();
        assert_eq!(fs::read_to_string(d.join("b.gd")).unwrap(), "extends Node\r\npass\r\n", "takes main.gd's CRLF");
        let t = text(&out);
        assert!(t.contains("M main.gd  +4 -0") && t.contains("+ function _note") && t.contains("~ function _a") && t.contains("A notes/k.gd"), "{t}");

        // One bad operation: nothing is written, every failure is named.
        let bad = "@@ replace main.gd::_b\nfunc _b():\n\treturn 1\n@@ replace main.gd::_zzz\nx\n@@ change main.gd\n<<<\nnot there\n===\ny\n>>>\n";
        let e = apply(&repo, &parse(bad, rel).unwrap()).unwrap_err().to_string();
        assert!(e.contains("2 of 3 operation(s) failed") && e.contains("no _zzz in main.gd") && e.contains("old text not found"), "{e}");
        assert_eq!(fs::read_to_string(d.join("main.gd")).unwrap(), main);
        assert!(parse("hello\n@@ replace main.gd\n", rel).is_err());
        let whole = parse("@@ change main.gd::(top level)\n<<<\nextends Node\n===\nextends Node2D\n>>>\n", rel).unwrap();
        assert!(whole[0].symbol.is_none());
        apply(&repo, &whole).unwrap();
        assert!(fs::read_to_string(d.join("main.gd")).unwrap().starts_with("extends Node2D\r\n"));
    }
}
