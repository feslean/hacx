//! Heatmap, build profiles, conditional regions and tags.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use hx_core::{Repo, rev};
use hx_engine::builds::{self, Env, Profile};
use hx_engine::heat::{self, HeatOpts};
use hx_engine::tags::{self, StackEntry};
use hx_engine::{format_age, format_date};
use serde_json::json;

use crate::emit;

fn bar(frac: f64, width: usize) -> String {
    let n = (frac * width as f64).round() as usize;
    format!("{}{}", "█".repeat(n.min(width)), "·".repeat(width - n.min(width)))
}

fn age(t: i64) -> String {
    format_age(hx_core::change::now().0 - t)
}

pub fn heat(repo: &Repo, spec: &str, limit: Option<usize>, since: Option<String>, path: Option<String>, top: usize, json: bool) -> Result<()> {
    let tip = match repo.head()?.id {
        Some(_) => Some(rev::resolve(repo, spec)?),
        None => None,
    };
    let since = since.map(|s| hx_engine::coord::parse_duration(&s).map(|d| hx_core::change::now().0 - d)).transpose()?;
    let h = heat::heat(repo, tip, &HeatOpts { limit, since, prefix: path, half_life_days: None })?;
    if json {
        let mut v = serde_json::to_value(&h)?;
        if let Some(files) = v["files"].as_array_mut() {
            files.truncate(top.max(1) * 10);
        }
        println!("{v}");
        return Ok(());
    }
    if h.files.is_empty() {
        println!("no changes in range");
        return Ok(());
    }
    println!(
        "{} change(s){}, {} file(s) — hottest first (recency-weighted, half-life 14d)",
        h.scanned,
        match (h.from, h.to) {
            (Some(f), Some(t)) => format!(" {} → {}", format_date(f), format_date(t)),
            _ => String::new(),
        },
        h.files.len()
    );
    let w = h.files.iter().take(top).map(|f| f.path.len()).max().unwrap_or(0).min(48);
    for f in h.files.iter().take(top) {
        let syms: Vec<String> = f.symbols.iter().take(3).map(|s| format!("{}×{}", s.symbol, s.changes)).collect();
        println!(
            "{} {:<w$} {:>3}× +{:<5} −{:<5} {:>9}  {}{}",
            bar(f.heat, 10),
            f.path,
            f.changes,
            f.added,
            f.removed,
            age(f.last),
            f.authors.join(","),
            if syms.is_empty() { String::new() } else { format!("  [{}]", syms.join(" ")) },
        );
    }
    if h.files.len() > top {
        println!("… {} more (--top N)", h.files.len() - top);
    }
    Ok(())
}

pub fn builds(repo: &Repo, json: bool) -> Result<()> {
    let ps = builds::load(repo)?;
    if json {
        println!("{}", json!({ "file": builds::FILE, "profiles": ps }));
        return Ok(());
    }
    if ps.is_empty() {
        println!(
            "no build profiles. Create {} like:\n\n[profile.debug]\ndefines = {{ DEBUG = \"1\" }}\nfeatures = [\"serde\"]\ncfg = [\"unix\", \"debug_assertions\"]",
            builds::FILE
        );
        return Ok(());
    }
    for p in ps {
        let mut parts = Vec::new();
        if !p.defines.is_empty() {
            parts.push(format!("-D {}", p.defines.iter().map(|(k, v)| if v.is_empty() || v == "1" { k.clone() } else { format!("{k}={v}") }).collect::<Vec<_>>().join(" ")));
        }
        if !p.undefines.is_empty() {
            parts.push(format!("-U {}", p.undefines.join(" ")));
        }
        if !p.features.is_empty() {
            parts.push(format!("features {}", p.features.join(",")));
        }
        if !p.cfg.is_empty() {
            parts.push(format!("cfg {}", p.cfg.join(",")));
        }
        if let Some(cc) = &p.compile_commands {
            parts.push(format!("from {cc}"));
        }
        if p.strict {
            parts.push("strict".into());
        }
        println!("{:<12} {}{}", p.name, parts.join("; "), p.description.map(|d| format!("  — {d}")).unwrap_or_default());
    }
    Ok(())
}

fn pick_profile(repo: &Repo, name: Option<String>) -> Result<Profile> {
    match name {
        Some(n) => builds::find(repo, &n),
        None => builds::load(repo)?
            .into_iter()
            .next()
            .with_context(|| format!("no build profiles: create {} with a [profile.<name>] table", builds::FILE)),
    }
}

fn read_text(repo: &Repo, path: &str) -> Result<String> {
    let bytes = hx_core::worktree::read_file(repo, path).with_context(|| format!("reading {path}"))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub fn cond(repo: &Repo, file: Option<String>, profile: Option<String>, macros: bool, json: bool) -> Result<()> {
    let p = pick_profile(repo, profile)?;
    let files: Vec<String> = match &file {
        Some(f) => vec![hx_engine::repo_rel(repo, f)?],
        None => {
            let mut v: Vec<String> = hx_core::worktree::scan(repo, false)?.into_keys().filter(|k| builds::dialect(k).is_some()).collect();
            v.sort();
            v
        }
    };
    let mut per_file = Vec::new();
    let mut uses: BTreeMap<String, (usize, std::collections::BTreeSet<String>)> = BTreeMap::new();
    let mut last_env = Env::new(&p);
    let mut in_source = std::collections::BTreeSet::new();
    for path in &files {
        let env = Env::for_file(repo, &p, path);
        let src = read_text(repo, path)?;
        for l in src.lines() {
            if let Some(rest) = l.trim_start().strip_prefix('#').map(str::trim_start).and_then(|r| r.strip_prefix("define")) {
                in_source.insert(rest.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).find(|w| !w.is_empty()).unwrap_or("").to_string());
            }
        }
        let rs = builds::regions(path, &src, &env);
        for r in &rs {
            for n in &r.names {
                let u = uses.entry(n.clone()).or_default();
                u.0 += 1;
                u.1.insert(path.clone());
            }
        }
        last_env = env;
        per_file.push((path.clone(), rs));
    }
    let macro_rows: Vec<_> = uses
        .iter()
        .map(|(n, (count, files))| {
            let (value, mut state) = builds::macro_state(&last_env, n);
            if value.is_none() && matches!(state, "undefined" | "unknown") && in_source.contains(n) {
                state = "in-source";
            }
            json!({ "name": n, "regions": count, "files": files.len(), "value": value, "state": state })
        })
        .collect();

    if json {
        let files: Vec<_> = per_file
            .iter()
            .filter(|(_, rs)| file.is_some() || !rs.is_empty())
            .map(|(path, rs)| {
                json!({
                    "path": path,
                    "regions": rs,
                    "inactive_lines": builds::inactive_lines(rs).len(),
                })
            })
            .collect();
        println!("{}", json!({ "profile": p.name, "files": files, "macros": macro_rows }));
        return Ok(());
    }

    if macros {
        println!("profile {} — {} name(s) guard code", p.name, macro_rows.len());
        for m in &macro_rows {
            println!(
                "{:<28} {:<9} {:>3} region(s) in {} file(s){}",
                m["name"].as_str().unwrap_or(""),
                m["state"].as_str().unwrap_or(""),
                m["regions"],
                m["files"],
                m["value"].as_str().map(|v| format!("  = {v}")).unwrap_or_default()
            );
        }
        return Ok(());
    }

    match &file {
        Some(_) => {
            let (path, rs) = &per_file[0];
            if builds::dialect(path).is_none() {
                println!("{path}: no conditional compilation in this language");
                return Ok(());
            }
            println!("{path} under {} — {} region(s), {} line(s) compiled out", p.name, rs.len(), builds::inactive_lines(rs).len());
            for r in rs {
                let st = match r.active {
                    Some(true) => "on ",
                    Some(false) => "OFF",
                    None => " ? ",
                };
                println!("{st} {:>5}-{:<5} {}{}", r.start, r.end, "  ".repeat(r.depth), r.cond);
            }
        }
        None => {
            let mut shown = 0;
            for (path, rs) in &per_file {
                if rs.is_empty() {
                    continue;
                }
                shown += 1;
                let off = rs.iter().filter(|r| r.active == Some(false)).count();
                let unk = rs.iter().filter(|r| r.active.is_none()).count();
                println!(
                    "{:<48} {:>3} region(s)  {:>3} off  {:>3} unknown  {:>5} line(s) out",
                    path,
                    rs.len(),
                    off,
                    unk,
                    builds::inactive_lines(rs).len()
                );
            }
            if shown == 0 {
                println!("no conditional regions in {} file(s)", files.len());
            }
        }
    }
    Ok(())
}

fn entry_line(e: &StackEntry) -> String {
    let mut s = format!("{} {}", &e.change_id[..e.change_id.len().min(12)], e.summary);
    if let Some(p) = &e.picked_from {
        s += &format!("  ⇠ {}", &p[..p.len().min(12)]);
    }
    if !e.verified_on.is_empty() {
        s += &format!("  ✓ {}", e.verified_on.join(","));
    }
    if e.merge {
        s += "  (merge)";
    }
    s
}

#[allow(clippy::too_many_arguments)]
pub fn tag_new(repo: &Repo, name: &str, at: &str, message: Option<String>, profile: Option<String>, base: Option<String>, force: bool, json: bool) -> Result<()> {
    let target = rev::resolve(repo, at)?;
    let t = tags::create(repo, name, target, tags::CreateOpts { message, profile, base, force })?;
    emit(json, serde_json::to_value(&t)?, || {
        format!(
            "tagged {} at {} — {} patch(es){}{}",
            t.name,
            &t.target.to_hex()[..12],
            t.stack.len(),
            t.base.as_ref().map(|b| format!(" since {b}")).unwrap_or_default(),
            t.profile.as_ref().map(|p| format!(", profile {p}")).unwrap_or_default()
        )
    });
    Ok(())
}

pub fn tag_list(repo: &Repo, json: bool) -> Result<()> {
    let ts = tags::list(repo)?;
    if json {
        let rows: Vec<_> = ts
            .iter()
            .map(|t| json!({ "name": t.name, "target": t.target, "change_id": t.change_id, "message": t.message, "created": t.created, "profile": t.profile, "base": t.base, "patches": t.stack.len() }))
            .collect();
        println!("{}", json!({ "tags": rows }));
        return Ok(());
    }
    if ts.is_empty() {
        println!("no tags");
    }
    for t in ts {
        println!(
            "{:<16} {} {:>3} patch(es){}{}{}",
            t.name,
            &t.target.to_hex()[..12],
            t.stack.len(),
            t.base.map(|b| format!(" since {b}")).unwrap_or_default(),
            t.profile.map(|p| format!(" [{p}]")).unwrap_or_default(),
            t.message.map(|m| format!("  {}", m.lines().next().unwrap_or(""))).unwrap_or_default()
        );
    }
    Ok(())
}

pub fn tag_show(repo: &Repo, name: &str, json: bool) -> Result<()> {
    let t = tags::load(repo, name)?;
    emit(json, serde_json::to_value(&t)?, || {
        let mut s = format!(
            "tag {} → {} ({}), {} by {}{}\n",
            t.name,
            &t.target.to_hex()[..12],
            &t.change_id[..12.min(t.change_id.len())],
            format_date(t.created),
            t.author,
            t.profile.as_ref().map(|p| format!(", profile {p}")).unwrap_or_default()
        );
        if let Some(m) = &t.message {
            s += &format!("  {m}\n");
        }
        s += &format!(
            "{} patch(es){}{}:",
            t.stack.len(),
            t.base.as_ref().map(|b| format!(" since {b}")).unwrap_or_else(|| " (from the root)".into()),
            if t.truncated { ", truncated" } else { "" }
        );
        for e in &t.stack {
            s += &format!("\n  {}", entry_line(e));
        }
        s
    });
    Ok(())
}

pub fn tag_diff(repo: &Repo, a: &str, b: &str, json: bool) -> Result<()> {
    let ia = rev::resolve(repo, a)?;
    let ib = rev::resolve(repo, b)?;
    let d = tags::diff(repo, a, ia, b, ib)?;
    emit(json, serde_json::to_value(&d)?, || {
        let mut s = format!(
            "{a} vs {b} since {}: {} only in {a}, {} only in {b}, {} in both",
            d.base.map(|x| x.to_hex()[..12].to_string()).unwrap_or_else(|| "the root".into()),
            d.only_a.len(),
            d.only_b.len(),
            d.both.len()
        );
        for e in &d.only_a {
            s += &format!("\n< {}", entry_line(e));
        }
        for e in &d.only_b {
            s += &format!("\n> {}", entry_line(e));
        }
        for (x, y) in &d.both {
            s += &format!("\n= {}", entry_line(x));
            if x.id != y.id {
                s += &format!("  (picked: {} / {})", &x.id.to_hex()[..8], &y.id.to_hex()[..8]);
            }
        }
        s
    });
    Ok(())
}

pub fn tag_export(repo: &Repo, name: &str, dir: &Path, json: bool) -> Result<()> {
    let t = tags::load(repo, name)?;
    let names = tags::export_stack(repo, &t, dir)?;
    emit(json, json!({ "tag": name, "dir": dir, "patches": names }), || {
        format!("wrote {} patch(es) to {}", names.len(), dir.display())
    });
    Ok(())
}
