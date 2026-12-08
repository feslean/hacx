//! Text/JSON rendering for CLI commands; logic lives in `hx-engine`.

use anyhow::{Context, Result};
use hx_core::change::{self, Change};
use hx_core::{ObjectId, Repo, tree, worktree};
use hx_engine::{FileReport, Side, change_report, flat_at, format_date, report, symbol_matches, symbol_patch};
use serde::Serialize;
use serde_json::json;

pub fn print_reports(files: &[FileReport]) {
    let width = files.iter().map(|f| f.path.len()).max().unwrap_or(0).min(60);
    for f in files {
        let counts = if f.binary { "binary".to_string() } else { format!("+{} -{}", f.added, f.removed) };
        println!("{} {:<width$}  {counts}", f.status.letter(), f.path);
        for s in f.symbols.iter().flatten() {
            println!("    {} {:<9} {}  L{}-{}", s.status.sigil(), s.kind, s.path, s.start_line, s.end_line);
        }
    }
}

pub fn diff_cmd(repo: &Repo, old: &Side, new: &Side, symbol: Option<&str>, stat: bool, context: usize, json: bool) -> Result<()> {
    let mut files = report(repo, old, new, true)?;
    if let Some(q) = symbol {
        files.retain(|f| f.symbols.iter().flatten().any(|s| symbol_matches(&s.path, q)));
    }
    if !stat {
        for f in &mut files {
            let o = old.read(repo, &f.path)?.unwrap_or_default();
            let n = new.read(repo, &f.path)?.unwrap_or_default();
            f.patch = match symbol {
                Some(q) => symbol_patch(&f.path, &o, &n, q, context),
                None => worktree::unified_diff(&f.path, &o, &n, context),
            };
        }
    }
    if json {
        println!("{}", json!({ "files": files }));
    } else if stat {
        print_reports(&files);
    } else {
        for f in &files {
            match &f.patch {
                Some(p) => print!("{p}"),
                None => println!("Binary file {} differs", f.path),
            }
        }
    }
    Ok(())
}

#[derive(Serialize)]
struct LogEntry<'a> {
    id: ObjectId,
    change_id: &'a str,
    parents: &'a [ObjectId],
    author: &'a str,
    timestamp: i64,
    date: String,
    summary: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    intent: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    files: Option<Vec<FileReport>>,
}

pub fn log_cmd(repo: &Repo, tip: ObjectId, limit: Option<usize>, symbols: bool, symbol: Option<&str>, json: bool) -> Result<()> {
    let mut entries = Vec::new();
    let all = change::walk(repo, &[tip])?;
    for (id, c) in &all {
        if limit.is_some_and(|l| entries.len() >= l) {
            break;
        }
        let files = if symbols || symbol.is_some() { Some(change_report(repo, c)?) } else { None };
        if let (Some(q), Some(fs)) = (symbol, &files)
            && !fs.iter().any(|f| f.symbols.iter().flatten().any(|s| symbol_matches(&s.path, q))) {
                continue;
            }
        entries.push(LogEntry {
            id: *id,
            change_id: &c.change_id,
            parents: &c.parents,
            author: &c.author,
            timestamp: c.timestamp,
            date: format_date(c.timestamp + c.tz_offset as i64 * 60),
            summary: c.summary(),
            intent: c.intent.as_deref(),
            files: if symbols || symbol.is_some() { files } else { None },
        });
    }
    if json {
        println!("{}", serde_json::to_string(&entries)?);
        return Ok(());
    }
    for e in &entries {
        let who = e.author.split(" <").next().unwrap_or(e.author);
        println!("{} {} {} {:<16} {}", e.id.short(), &e.change_id[..12], &e.date[..10], truncate(who, 16), e.summary);
        if let Some(i) = e.intent {
            println!("    intent: {i}");
        }
        for f in e.files.iter().flatten() {
            let syms: Vec<_> = f
                .symbols
                .iter()
                .flatten()
                .filter(|s| symbol.is_none_or(|q| symbol_matches(&s.path, q)))
                .map(|s| format!("{}{}", s.status.sigil(), s.path))
                .collect();
            if symbol.is_some() && syms.is_empty() {
                continue;
            }
            println!("    {} {}{}", f.status.letter(), f.path, if syms.is_empty() { String::new() } else { format!("  {}", syms.join(" ")) });
        }
    }
    Ok(())
}

pub fn show_cmd(repo: &Repo, id: ObjectId, stat: bool, json: bool) -> Result<()> {
    let c = Change::load(repo, id)?;
    let old = flat_at(repo, c.parents.first().copied())?;
    let new = tree::read_flat(repo, c.tree)?;
    let git_sha = hx_git::git_sha_for(repo, id)?;
    if json {
        let mut files = report(repo, &Side::Tree(&old), &Side::Tree(&new), true)?;
        if !stat {
            for f in &mut files {
                let o = Side::Tree(&old).read(repo, &f.path)?.unwrap_or_default();
                let n = Side::Tree(&new).read(repo, &f.path)?.unwrap_or_default();
                f.patch = worktree::unified_diff(&f.path, &o, &n, 3);
            }
        }
        println!("{}", json!({ "id": id, "change": c, "git": git_sha, "files": files }));
        return Ok(());
    }
    println!("change  {} ({})", id, c.change_id);
    if let Some(g) = git_sha {
        println!("git     {g}");
    }
    for p in &c.parents {
        println!("parent  {}", p.short());
    }
    println!("author  {}", c.author);
    println!("date    {}", format_date(c.timestamp + c.tz_offset as i64 * 60));
    if let Some(i) = &c.intent {
        println!("intent  {i}");
    }
    println!();
    for l in c.message.lines() {
        println!("    {l}");
    }
    println!();
    diff_cmd(repo, &Side::Tree(&old), &Side::Tree(&new), None, true, 3, false)?;
    if !stat {
        println!();
        diff_cmd(repo, &Side::Tree(&old), &Side::Tree(&new), None, false, 3, false)?;
    }
    Ok(())
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { s.chars().take(n - 1).collect::<String>() + "…" }
}

pub fn origin_cmd(repo: &Repo, target: &str, at: Option<&str>, json: bool) -> Result<()> {
    use hx_engine::blame::{self, Start};
    // Split "path:line" / "path:a-b"; a bare "C:\..." drive colon is left alone.
    let (path, range) = match target.rsplit_once(':') {
        Some((p, r)) if !r.is_empty() && r.chars().all(|c| c.is_ascii_digit() || c == '-') => {
            let (a, b) = match r.split_once('-') {
                Some((a, b)) => (a.parse()?, b.parse()?),
                None => {
                    let n: usize = r.parse()?;
                    (n, n)
                }
            };
            (p, Some((a, b)))
        }
        _ => (target, None),
    };
    let path = hx_engine::repo_rel(repo, path)?;
    let start = match at {
        Some(r) => Start::Change(hx_core::rev::resolve(repo, r)?),
        None => Start::WorkingCopy,
    };
    let text = match &start {
        Start::Change(id) => {
            let c = Change::load(repo, *id)?;
            let e = hx_core::tree::lookup(repo, c.tree, &path)?.ok_or_else(|| anyhow::anyhow!("{path} not in revision"))?;
            repo.get_kind(e.id, hx_core::ObjectKind::Blob)?
        }
        Start::WorkingCopy => worktree::read_file(repo, &path).with_context(|| format!("reading {path}"))?,
    };
    let mut lines = blame::blame(repo, &path, start)?;
    if let Some((a, b)) = range {
        lines.retain(|o| o.line >= a && o.line <= b);
    }
    // Which symbol each line sits in (innermost).
    let syms = hx_symbols::extract(&path, &text).unwrap_or_default();
    let symbol_at = |line: usize| {
        syms.iter().filter(|s| s.start_line <= line && line <= s.end_line).min_by_key(|s| s.end_line - s.start_line).map(|s| s.path.clone())
    };
    let mut meta: std::collections::BTreeMap<ObjectId, (Change, Option<String>)> = Default::default();
    for o in &lines {
        if let Some(id) = o.change
            && let std::collections::btree_map::Entry::Vacant(e) = meta.entry(id) {
                e.insert((Change::load(repo, id)?, hx_git::git_sha_for(repo, id)?));
            }
    }
    // The context mark an agent left just before recording each change.
    let all_marks = hx_engine::coord::marks(repo, None, None)?;
    let mark_for = |c: &Change| {
        let parent = c.parents.first().copied();
        all_marks.iter().find(|m| m.head == parent && m.created <= c.timestamp + 5)
    };
    if json {
        let ls: Vec<_> = lines.iter().map(|o| json!({ "line": o.line, "change": o.change, "orig_line": o.orig_line, "symbol": symbol_at(o.line) })).collect();
        let cs: serde_json::Map<String, serde_json::Value> = meta
            .iter()
            .map(|(id, (c, g))| {
                let mark = mark_for(c).map(|m| json!({ "id": m.id, "agent": m.agent, "summary": m.summary, "next": m.next }));
                (id.to_hex(), json!({ "change_id": c.change_id, "author": c.author, "timestamp": c.timestamp, "summary": c.summary(), "intent": c.intent, "git": g, "mark": mark }))
            })
            .collect();
        println!("{}", json!({ "path": path, "lines": ls, "changes": cs }));
        return Ok(());
    }
    let src = String::from_utf8_lossy(&text);
    let src_lines: Vec<&str> = src.lines().collect();
    let detailed = lines.len() <= 5;
    for o in &lines {
        let code = src_lines.get(o.line - 1).copied().unwrap_or("");
        match o.change.and_then(|id| meta.get(&id).map(|m| (id, m))) {
            Some((id, (c, g))) => {
                let who = c.author.split(" <").next().unwrap_or(&c.author);
                println!("{:>5} {} {} {:<12} | {code}", o.line, id.short(), &format_date(c.timestamp)[..10], truncate(who, 12));
                if detailed {
                    println!("      {} ({}){}", c.summary(), &c.change_id[..12], g.as_ref().map(|g| format!(" git {}", &g[..12])).unwrap_or_default());
                    if let Some(i) = &c.intent {
                        println!("      intent: {i}");
                    }
                    if let Some(m) = mark_for(c) {
                        println!("      mark {} ({}): {}", m.id, m.agent, m.summary);
                    }
                    if let Some(s) = symbol_at(o.line) {
                        println!("      in: {s}");
                    }
                }
            }
            None => println!("{:>5} {:<12} {:<10} {:<12} | {code}", o.line, "uncommitted", "", ""),
        }
    }
    Ok(())
}

pub fn why_print(_repo: &Repo, symbol: &str, ev: &[hx_engine::history::SymbolEvent], json: bool) -> Result<()> {
    if json {
        println!("{}", json!({ "symbol": symbol, "events": ev }));
        return Ok(());
    }
    if ev.is_empty() {
        println!("no changes touched {symbol}");
    }
    for e in ev {
        let who = e.author.split(" <").next().unwrap_or(&e.author);
        println!(
            "{} {} {} {:<14} {} {} {}  {}",
            e.id.short(),
            &e.change_id[..12],
            &format_date(e.timestamp)[..10],
            truncate(who, 14),
            e.status.sigil(),
            e.symbol,
            e.file,
            e.summary
        );
        if let Some(i) = &e.intent {
            println!("    intent: {i}");
        }
    }
    Ok(())
}

pub fn daemon_cmd(repo: &Repo, action: &str, json: bool) -> Result<()> {
    use std::io::{Read, Write};
    let path = repo.local_dir().join("daemon.json");
    let info: Option<serde_json::Value> = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok());
    let Some(info) = info else {
        if json {
            println!("{}", json!({ "running": false }));
        } else {
            println!("not running (start it with `hxd`)");
        }
        return Ok(());
    };
    let port = info["port"].as_u64().unwrap_or(0) as u16;
    let token = info["token"].as_str().unwrap_or("");
    let request = |method: &str, route: &str| -> Option<String> {
        let mut s = std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), std::time::Duration::from_millis(500)).ok()?;
        s.set_read_timeout(Some(std::time::Duration::from_secs(5))).ok()?;
        write!(s, "{method} {route} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Hacx-Token: {token}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").ok()?;
        let mut out = String::new();
        s.read_to_string(&mut out).ok()?;
        out.split_once("\r\n\r\n").map(|(_, body)| body.to_string())
    };
    match action {
        "stop" => {
            let ok = request("POST", "/api/shutdown").is_some();
            if !ok {
                let _ = std::fs::remove_file(&path); // stale file
            }
            if json {
                println!("{}", json!({ "stopped": ok }));
            } else {
                println!("{}", if ok { "stopped" } else { "was not running (removed stale daemon.json)" });
            }
        }
        _ => {
            let alive = request("GET", "/api/info").is_some();
            if json {
                println!("{}", json!({ "running": alive, "pid": info["pid"], "port": port, "url": format!("http://127.0.0.1:{port}") }));
            } else if alive {
                println!("running: pid {} at http://127.0.0.1:{port}", info["pid"]);
            } else {
                println!("not running (stale daemon.json for pid {})", info["pid"]);
            }
        }
    }
    Ok(())
}

fn conflict_lines(c: &[hx_engine::merge::FileConflict]) -> String {
    c.iter()
        .map(|f| format!("  {}: {}", f.path, f.conflicts.iter().map(|c| format!("{} ({:?})", c.at, c.kind)).collect::<Vec<_>>().join(", ")))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn merge_print(label: &str, out: &hx_engine::integrate::MergeOut, json: bool) -> Result<()> {
    use hx_engine::integrate::MergeOut;
    if json {
        println!("{}", serde_json::to_value(out)?);
        return Ok(());
    }
    match out {
        MergeOut::UpToDate => println!("already up to date with {label}"),
        MergeOut::FastForward { to, files } => println!("fast-forwarded to {} ({} file(s))", to.short(), files.len()),
        MergeOut::Merged { id, files, merged } => {
            let how = if merged.is_empty() { String::new() } else { format!("; merged by symbol: {}", merged.join(", ")) };
            match id {
                Some(id) => println!("merged {label} as {} ({} file(s){how})", id.short(), files.len()),
                None => println!("merged {label} into the working copy ({} file(s){how}); `hx commit` to record", files.len()),
            }
        }
        MergeOut::Conflicts { conflicts, merged, .. } => {
            println!("merge of {label} needs a decision in {} file(s):\n{}", conflicts.len(), conflict_lines(conflicts));
            if !merged.is_empty() {
                println!("merged cleanly: {}", merged.join(", "));
            }
            println!("edit the marked regions, then `hx commit` (or `hx merge --abort`)");
        }
    }
    Ok(())
}

pub fn apply_print(repo: &mut Repo, p: &hx_engine::patch::Patch, check: bool, commit: bool, json: bool) -> Result<()> {
    use hx_engine::patch::Outcome;
    let r = hx_engine::patch::apply(repo, p, check)?;
    let committed = if commit && !check && r.clean() && r.files.iter().any(|f| f.outcome != Outcome::AlreadyApplied) {
        let msg = format!("{}\nPicked-From: {}\n", p.message.trim_end(), p.change_id);
        Some(hx_engine::commit(repo, msg, p.intent.clone(), Some(p.author.clone()), false)?)
    } else {
        None
    };
    if json {
        println!("{}", json!({ "apply": r, "committed": committed }));
        return Ok(());
    }
    for f in &r.files {
        let what = match f.outcome {
            Outcome::Applied => "applied",
            Outcome::Merged => "merged",
            Outcome::AlreadyApplied => "already applied",
            Outcome::Conflict => "CONFLICT",
        };
        let at = if f.conflicts.is_empty() { String::new() } else { format!(": {}", f.conflicts.iter().map(|c| c.at.as_str()).collect::<Vec<_>>().join(", ")) };
        println!("{what:>15} {}{at}", f.path);
    }
    for m in &r.missing {
        println!("{:>15} {} in {} (the patch calls it; this tree lacks it)", "MISSING", m.symbol, m.file);
    }
    match (&committed, check, r.clean()) {
        (Some(c), _, _) => println!("committed {} ({})", c.id.short(), &c.change_id[..12]),
        (None, true, true) => println!("applies cleanly"),
        (None, _, false) if !check => println!("resolve the marked regions, then commit"),
        _ => {}
    }
    Ok(())
}
