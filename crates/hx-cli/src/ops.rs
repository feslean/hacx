//! Text/JSON rendering for CLI commands; logic lives in `hx-engine`.

use anyhow::{Context, Result};
use hx_core::change::{self, Change};
use hx_core::{ObjectId, Repo, tree, worktree};
use hx_engine::{FileReport, Side, change_report, flat_at, format_date, report, symbol_matches, symbol_patch};
use serde::Serialize;
use serde_json::json;

pub fn print_reports(files: &[FileReport]) {
    let width = files.iter().map(|f| f.label().chars().count()).max().unwrap_or(0).min(60);
    for f in files {
        let mut counts = if f.binary { "binary".to_string() } else { format!("+{} -{}", f.added, f.removed) };
        if let Some(r) = f.refs.filter(|&r| r > 0) {
            counts.push_str(&format!("  ({r} #: reference lines moved, not shown)"));
        }
        println!("{} {:<width$}  {counts}", f.status.letter(), f.label());
        for s in f.symbols.iter().flatten() {
            println!("    {} {:<9} {}  L{}-{}", s.status.sigil(), s.kind, hx_engine::symbol_label(s), s.start_line, s.end_line);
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
            let mut o = old.read(repo, &f.path)?.unwrap_or_default();
            let mut n = new.read(repo, &f.path)?.unwrap_or_default();
            if f.refs.is_some() {
                (o, n) = (hx_engine::strip_refs(&o), hx_engine::strip_refs(&n));
            }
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
            if f.refs.is_some_and(|r| r > 0) && f.patch.is_none() && !f.binary {
                println!("{}: only #: reference lines changed", f.path);
                continue;
            }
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
                .map(|s| format!("{}{}", s.status.sigil(), hx_engine::symbol_label(s)))
                .collect();
            if symbol.is_some() && syms.is_empty() {
                continue;
            }
            println!("    {} {}{}", f.status.letter(), f.label(), if syms.is_empty() { String::new() } else { format!("  {}", syms.join(" ")) });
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

/// `hx calls`: language server first, name matching as the fallback.
pub fn calls(repo: &Repo, target: &str, names: bool, timeout: u64, json: bool) -> Result<()> {
    let (p, sym) = hx_engine::coord::split_target(target);
    let sym = sym.ok_or_else(|| anyhow::anyhow!("give a symbol: path::Symbol"))?;
    let path = hx_engine::repo_rel(repo, p)?;
    let lang = hx_symbols::language_for_path(&path);
    let mut note = None;
    let c = match lang.and_then(hx_engine::lsp::server_for).filter(|_| !names) {
        Some(_) => match hx_engine::lsp::calls(repo, &path, sym, std::time::Duration::from_secs(timeout)) {
            Ok(c) => c,
            Err(e) => {
                note = Some(format!("language server failed ({e:#}); matched by name"));
                hx_engine::graph::name_calls(repo, &path, sym, &mut Default::default())?
            }
        },
        None => hx_engine::graph::name_calls(repo, &path, sym, &mut Default::default())?,
    };
    if json {
        println!("{}", json!({ "calls": c, "note": note }));
        return Ok(());
    }
    if let Some(n) = note {
        eprintln!("{n}");
    }
    println!("{}::{} (via {})", c.path, c.symbol, c.server);
    let site = |s: &hx_engine::lsp::CallSite| {
        let d = s.detail.as_deref().map(|d| format!("  [{d}]")).unwrap_or_default();
        format!("{}:{} {}{d}", s.path, s.line, s.name)
    };
    println!("callers ({}):", c.callers.len());
    for s in &c.callers {
        println!("  < {}", site(s));
    }
    println!("callees ({}):", c.callees.len());
    for s in &c.callees {
        println!("  > {}", site(s));
    }
    Ok(())
}

/// Minimal HTTP/1.1 GET against the local daemon; returns the body.
fn daemon_get(repo: &Repo, route: &str, timeout: std::time::Duration) -> Result<serde_json::Value> {
    use std::io::{Read, Write};
    let path = repo.local_dir().join("daemon.json");
    let info: serde_json::Value = std::fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or_else(|| anyhow::anyhow!("the daemon is not running (start it with `hxd`)"))?;
    let port = info["port"].as_u64().unwrap_or(0) as u16;
    let token = info["token"].as_str().unwrap_or("");
    let mut s = std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), std::time::Duration::from_millis(800))
        .map_err(|e| anyhow::anyhow!("cannot reach the daemon on port {port}: {e}"))?;
    s.set_read_timeout(Some(timeout))?;
    write!(s, "GET {route} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Hacx-Token: {token}\r\nConnection: close\r\n\r\n")?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw)?;
    let text = String::from_utf8_lossy(&raw);
    let (head, body) = text.split_once("\r\n\r\n").ok_or_else(|| anyhow::anyhow!("bad response from daemon"))?;
    let body = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        // size CRLF data CRLF ... 0 CRLF CRLF
        let mut out = String::new();
        let mut rest = body;
        while let Some((size, after)) = rest.split_once("\r\n") {
            let n = usize::from_str_radix(size.trim(), 16).unwrap_or(0);
            if n == 0 || after.len() < n {
                break;
            }
            out.push_str(&after[..n]);
            rest = after[n..].trim_start_matches("\r\n");
        }
        out
    } else {
        body.to_string()
    };
    let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| anyhow::anyhow!("daemon: {e}: {body}"))?;
    if v.get("ok") == Some(&serde_json::Value::Bool(false)) {
        anyhow::bail!("daemon: {}", v["error"].as_str().unwrap_or("error"));
    }
    Ok(v)
}

fn query_escape(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.~/:".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

fn print_event(ev: &serde_json::Value) {
    match ev["type"].as_str().unwrap_or("") {
        "files_changed" => {
            for c in ev["changes"].as_array().into_iter().flatten() {
                let letter = match c["edit"].as_str() {
                    Some("added") => 'A',
                    Some("deleted") => 'D',
                    _ => 'M',
                };
                let syms: Vec<String> = c
                    .get("delta")
                    .filter(|d| d.is_array())
                    .or_else(|| c.pointer("/vs_head/symbols"))
                    .and_then(|s| s.as_array())
                    .into_iter()
                    .flatten()
                    .map(|s| {
                        let sig = match s["status"].as_str() {
                            Some("added") => "+",
                            Some("removed") => "-",
                            Some("renamed") => ">",
                            _ => "~",
                        };
                        format!("{sig}{}", s["path"].as_str().unwrap_or("?"))
                    })
                    .collect();
                let by = c["by"].as_str().map(|b| format!(" by {b}")).unwrap_or_default();
                let syms = if syms.is_empty() { String::new() } else { format!("  {}", syms.join(" ")) };
                println!("{letter} {}{by}{syms}", c["path"].as_str().unwrap_or("?"));
            }
        }
        "lease_violation" => println!(
            "! {} edited by {} under {}'s lease on {}",
            ev["target"].as_str().unwrap_or("?"),
            ev["by"].as_str().unwrap_or("?"),
            ev["holder"].as_str().unwrap_or("?"),
            ev["lease"].as_str().unwrap_or("?")
        ),
        "head_changed" => println!(
            "@ {} {}",
            ev["branch"].as_str().unwrap_or("(detached)"),
            ev["head"].as_str().map(|h| &h[..12.min(h.len())]).unwrap_or("")
        ),
        "coord_changed" => println!("* leases/marks/lanes changed"),
        "tags_changed" => println!("* tags changed"),
        other => println!("* {other}"),
    }
}

/// `hx watch`: long-poll the daemon's event log.
pub fn watch(repo: &Repo, path: Option<String>, symbol: Option<String>, since: Option<u64>, once: bool, wait: u64, json: bool) -> Result<()> {
    let (mut path, mut symbol) = (path.map(|p| hx_engine::repo_rel(repo, &p)).transpose()?, symbol);
    if let Some((p, s)) = symbol.clone().and_then(|s| s.split_once("::").map(|(a, b)| (a.to_string(), b.to_string())))
        && path.is_none()
        && !p.is_empty()
        && (p.contains('.') || p.contains('/'))
    {
        path = Some(hx_engine::repo_rel(repo, &p)?);
        symbol = Some(s);
    }
    let mut filter = String::new();
    if let Some(p) = &path {
        filter.push_str(&format!("&path={}", query_escape(p)));
    }
    if let Some(s) = &symbol {
        filter.push_str(&format!("&symbol={}", query_escape(s)));
    }
    let mut seq = match since {
        Some(s) => s,
        None => daemon_get(repo, "/api/changes?since=18446744073709551615&wait=0", std::time::Duration::from_secs(5))?["seq"].as_u64().unwrap_or(0),
    };
    loop {
        let route = format!("/api/changes?since={seq}&wait={wait}{filter}");
        let v = daemon_get(repo, &route, std::time::Duration::from_secs(wait + 10))?;
        let events = v["events"].as_array().cloned().unwrap_or_default();
        seq = v["seq"].as_u64().unwrap_or(seq);
        if json {
            if once || !events.is_empty() {
                println!("{}", json!({ "seq": seq, "events": events }));
            }
        } else {
            for ev in &events {
                print_event(ev);
            }
        }
        if once {
            if !json {
                println!("seq {seq}{}", if events.is_empty() { " (no changes)" } else { "" });
            }
            return Ok(());
        }
        use std::io::Write;
        let _ = std::io::stdout().flush();
    }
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

pub fn apply_print(repo: &mut Repo, p: &hx_engine::patch::Patch, check: bool, commit: bool, strict: bool, json: bool) -> Result<()> {
    use hx_engine::patch::Outcome;
    let r = hx_engine::patch::apply_opts(repo, p, check, strict)?;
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
