//! `hx brief`: a short project brief that is the same for every agent on
//! one repository state: the layout, the project's rules for agents and how
//! much project memory there is.
//!
//! It is meant for the cached part of an agent's prompt (MCP server
//! instructions, or a section of CLAUDE.md / AGENTS.md), where it costs a
//! tenth of what a tool result costs and needs no call. So it has to be
//! stable (no timestamps, sorted output) and small.

use std::collections::BTreeMap;

use anyhow::Result;
use hx_core::{Repo, worktree};

/// Folders never shown in the layout.
const SKIP: &[&str] = &["vendor", "third_party", "node_modules", "target", "build", "dist", "__pycache__", "qa", "bench", "benches", "examples", "fixtures", "testdata"];

/// One-off folders named for a date (`review-2026-10-01`) are not layout.
fn dated(part: &str) -> bool {
    let b = part.as_bytes();
    b.windows(7).any(|w| w[..4].iter().all(u8::is_ascii_digit) && w[4] == b'-' && w[5..].iter().all(u8::is_ascii_digit))
}

pub struct BriefOpts {
    /// Include the project's rules (leave out when the brief is written
    /// into the very file the rules come from).
    pub rules: bool,
    /// Folders shown at most.
    pub folders: usize,
}

impl Default for BriefOpts {
    fn default() -> Self {
        BriefOpts { rules: true, folders: 14 }
    }
}

struct Dir {
    files: usize,
    tests: usize,
    exts: BTreeMap<String, usize>,
    code: Vec<(u64, String)>,
}

pub fn brief(repo: &Repo, opts: &BriefOpts) -> Result<String> {
    let work = worktree::scan(repo, false)?;
    let mut dirs: BTreeMap<String, Dir> = BTreeMap::new();
    let mut root_files: Vec<String> = Vec::new();
    for path in work.keys() {
        let parts: Vec<&str> = path.split('/').collect();
        if parts[..parts.len() - 1].iter().any(|p| p.starts_with('.') || SKIP.contains(p) || dated(p)) || parts.last().is_some_and(|f| f.starts_with('.') || f.ends_with(".uid")) {
            continue;
        }
        let (dir, name) = match path.rsplit_once('/') {
            Some((d, n)) => (d.to_string(), n.to_string()),
            None => {
                root_files.push(path.clone());
                continue;
            }
        };
        let d = dirs.entry(dir).or_insert_with(|| Dir { files: 0, tests: 0, exts: BTreeMap::new(), code: Vec::new() });
        d.files += 1;
        if crate::explore::is_test(path) {
            d.tests += 1;
        }
        let ext = name.rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default();
        if !ext.is_empty() {
            *d.exts.entry(ext).or_default() += 1;
        }
        if hx_symbols::language_for_path(path).is_some() && !crate::explore::is_test(path) {
            let size = std::fs::metadata(repo.root().join(path)).map(|m| m.len()).unwrap_or(0);
            d.code.push((size, name));
        }
    }

    let mut out = String::from("PROJECT BRIEF (from hx brief: the same for every agent on this repository state)\n");
    let mut root_files: Vec<&String> = root_files.iter().filter(|f| !f.starts_with('.')).collect();
    root_files.sort();
    if !root_files.is_empty() {
        let shown: Vec<&str> = root_files.iter().take(12).map(|s| s.as_str()).collect();
        out.push_str(&format!("top level: {}{}\n", shown.join(", "), if root_files.len() > 12 { format!(", … {} more", root_files.len() - 12) } else { String::new() }));
    }

    // The folders with the most code (then the most files), shown in path order.
    let mut ranked: Vec<(&String, &Dir)> = dirs.iter().collect();
    ranked.sort_by_key(|(p, d)| (std::cmp::Reverse(d.code.len()), std::cmp::Reverse(d.files), (*p).clone()));
    let mut shown: Vec<(&String, &Dir)> = ranked.into_iter().take(opts.folders).collect();
    shown.sort_by_key(|(p, _)| (*p).clone());
    if !shown.is_empty() {
        out.push_str("LAYOUT (folder: files by type; its biggest code files)\n");
        for (p, d) in &shown {
            let mut exts: Vec<(&String, &usize)> = d.exts.iter().collect();
            exts.sort_by_key(|(e, n)| (std::cmp::Reverse(**n), (*e).clone()));
            let kinds: Vec<String> = exts.iter().take(4).map(|(e, n)| format!("{n} .{e}")).collect();
            let mut code = d.code.clone();
            code.sort_by_key(|(size, name)| (std::cmp::Reverse(*size), name.clone()));
            let names: Vec<&str> = code.iter().take(6).map(|(_, n)| n.as_str()).collect();
            let tests = if d.tests > 0 { format!(", {} test(s)", d.tests) } else { String::new() };
            out.push_str(&format!(
                "  {p}/: {}{tests}{}{}\n",
                kinds.join(", "),
                if names.is_empty() { String::new() } else { format!("; {}", names.join(", ")) },
                if code.len() > names.len() { format!(", … {} more", code.len() - names.len()) } else { String::new() },
            ));
        }
        if dirs.len() > shown.len() {
            out.push_str(&format!("  … {} more folder(s)\n", dirs.len() - shown.len()));
        }
    }

    if opts.rules {
        let rules = crate::explore::rules(repo, &[], 10);
        if !rules.is_empty() {
            out.push_str("RULES (the project's instructions for agents)\n");
            for r in &rules {
                out.push_str(&format!("  {r}\n"));
            }
        }
    }

    let facts = crate::memory::facts(repo).len();
    if facts > 0 {
        out.push_str(&format!("MEMORY: {facts} fact(s) left by earlier agents; hx explore shows the ones that bear on a task.\n"));
    }
    Ok(out.trim_end().to_string())
}

const START: &str = "<!-- hx brief: start (regenerate with hx brief --write) -->";
const END: &str = "<!-- hx brief: end -->";

/// Put `text` into `file` between the brief markers, replacing an earlier
/// brief, or append it. Returns true when the file changed.
pub fn write_into(repo: &Repo, file: &str, text: &str) -> Result<bool> {
    let full = repo.root().join(file);
    let old = std::fs::read_to_string(&full).unwrap_or_default();
    let crlf = old.contains("\r\n");
    let body = old.replace("\r\n", "\n");
    let block = format!("{START}\n{text}\n{END}");
    let new = match (body.find(START), body.find(END)) {
        (Some(a), Some(b)) if b > a => format!("{}{block}{}", &body[..a], &body[b + END.len()..]),
        _ if body.trim().is_empty() => format!("{block}\n"),
        _ => format!("{}\n\n{block}\n", body.trim_end()),
    };
    if new == body {
        return Ok(false);
    }
    let new = if crlf { new.replace('\n', "\r\n") } else { new };
    std::fs::write(&full, new)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn brief_is_stable_and_rewritten_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repo::init(dir.path()).unwrap();
        let d = dir.path();
        fs::create_dir_all(d.join("src/ui")).unwrap();
        fs::create_dir_all(d.join("tests")).unwrap();
        fs::create_dir_all(d.join(".hidden")).unwrap();
        fs::write(d.join("src/main.py"), "def main():\n    return 1\n").unwrap();
        fs::write(d.join("src/ui/panel.py"), "class Panel:\n    pass\n").unwrap();
        fs::write(d.join("tests/test_main.py"), "def test_main():\n    pass\n").unwrap();
        fs::write(d.join(".hidden/x.py"), "x = 1\n").unwrap();
        fs::write(d.join("CLAUDE.md"), "# Agents\n\n- Always run `python tools/i18n.py` after changing player text.\n- Never edit generated files.\n").unwrap();
        let a = brief(&repo, &BriefOpts::default()).unwrap();
        let b = brief(&repo, &BriefOpts::default()).unwrap();
        assert_eq!(a, b, "same state, same brief");
        assert!(a.contains("src/: 1 .py; main.py") && a.contains("src/ui/: 1 .py; panel.py") && a.contains("tests/: 1 .py, 1 test(s)"), "{a}");
        assert!(!a.contains(".hidden"), "{a}");
        assert!(a.contains("RULES") && a.contains("i18n.py"), "{a}");
        let no_rules = brief(&repo, &BriefOpts { rules: false, ..Default::default() }).unwrap();
        assert!(!no_rules.contains("RULES"));

        assert!(write_into(&repo, "CLAUDE.md", "one").unwrap());
        assert!(write_into(&repo, "CLAUDE.md", "two").unwrap());
        assert!(!write_into(&repo, "CLAUDE.md", "two").unwrap(), "unchanged brief, unchanged file");
        let md = fs::read_to_string(d.join("CLAUDE.md")).unwrap();
        assert!(md.starts_with("# Agents") && md.contains("two") && !md.contains("one\n") && md.matches(START).count() == 1, "{md}");
    }
}
