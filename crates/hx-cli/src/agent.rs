//! Coordination commands: leases, marks, resume, lanes, switch.

use anyhow::Result;
use hx_core::Repo;
use hx_engine::coord::{self, Lease};
use hx_engine::lane::{self, SyncOut};
use hx_engine::{checkout, format_age};
use serde_json::json;

use crate::emit;

fn lease_line(l: &Lease) -> String {
    let lane = l.lane.as_deref().map(|n| format!(" lane {n}")).unwrap_or_default();
    let note = l.note.as_deref().map(|n| format!(" — {n}")).unwrap_or_default();
    format!("{} · {}{lane} · {} left{note}", l.target, l.holder, format_age(l.remaining()))
}

pub fn claim(repo: &Repo, target: &str, ttl: &str, note: Option<String>, force: bool, json: bool) -> Result<()> {
    let target = coord::resolve_target(repo, target)?;
    let me = coord::agent(repo);
    let out = coord::claim(repo, &target, &me, coord::parse_duration(ttl)?, note, force)?;
    emit(json, serde_json::to_value(&out)?, || {
        let mut s = format!("{} {}", if out.renewed { "renewed" } else { "claimed" }, lease_line(&out.lease));
        for o in &out.overridden {
            s.push_str(&format!("\nbroke {}", lease_line(o)));
        }
        s
    });
    Ok(())
}

pub fn release(repo: &Repo, target: Option<&str>, all: bool, force: bool, json: bool) -> Result<()> {
    let me = coord::agent(repo);
    let target = match (target, all) {
        (Some(t), _) => Some(coord::resolve_target(repo, t).unwrap_or_else(|_| t.to_string())),
        (None, true) => None,
        (None, false) => anyhow::bail!("name a target, or --all for every lease you hold"),
    };
    let out = coord::release(repo, target.as_deref(), &me, force)?;
    emit(json, json!({ "released": out }), || {
        if out.is_empty() { "nothing to release".into() } else { out.iter().map(|l| format!("released {}", l.target)).collect::<Vec<_>>().join("\n") }
    });
    Ok(())
}

pub fn who(repo: &Repo, json: bool) -> Result<()> {
    let ls = coord::leases(repo)?;
    let lanes: Vec<_> = lane::list(repo)?.iter().map(|l| lane::status(repo, &l.name)).collect::<Result<_>>()?;
    let me = coord::agent(repo);
    if json {
        println!("{}", json!({ "me": me, "lane": repo.lane(), "leases": ls, "lanes": lanes }));
        return Ok(());
    }
    println!("you are {me}{}", repo.lane().map(|l| format!(" in lane {l}")).unwrap_or_default());
    if ls.is_empty() {
        println!("no leases");
    }
    for l in &ls {
        println!("{} {}", if l.holder == me { '*' } else { ' ' }, lease_line(l));
    }
    for l in &lanes {
        let agent = l.agent.as_deref().map(|a| format!(" ({a})")).unwrap_or_default();
        let mark = l.last_mark.as_deref().map(|m| format!(" — {m}")).unwrap_or_default();
        println!("lane {}{agent}: {} ahead, {} behind {}{mark}", l.name, l.ahead, l.behind, l.onto);
    }
    Ok(())
}

pub fn mark(repo: &Repo, summary: String, next: Option<String>, questions: Vec<String>, json: bool) -> Result<()> {
    let m = coord::mark(repo, summary, next, questions)?;
    emit(json, serde_json::to_value(&m)?, || {
        format!("mark {} saved ({} file(s), {} symbol(s) in flight)", m.id, m.files.len(), m.symbols.len())
    });
    Ok(())
}

pub fn marks(repo: &Repo, limit: usize, agent: Option<String>, all: bool, drop: Option<String>, json: bool) -> Result<()> {
    if let Some(id) = drop {
        let m = coord::drop_mark(repo, &id)?;
        emit(json, json!({ "dropped": m.id }), || format!("dropped mark {}", m.id));
        return Ok(());
    }
    let me = coord::agent(repo);
    let who = if all { None } else { Some(agent.unwrap_or(me)) };
    let ms: Vec<_> = coord::marks(repo, who.as_deref(), None)?.into_iter().take(limit).collect();
    if json {
        println!("{}", json!(ms));
        return Ok(());
    }
    if ms.is_empty() {
        println!("no marks");
    }
    let now = hx_core::change::now().0;
    for m in &ms {
        let lane = m.lane.as_deref().map(|l| format!(" lane {l}")).unwrap_or_default();
        println!("{} {:>4} ago {}{lane}: {}", m.id, format_age(now - m.created), m.agent, m.summary);
        if let Some(n) = &m.next {
            println!("     next: {n}");
        }
    }
    Ok(())
}

pub fn resume(repo: &Repo, agent: Option<&str>, limit: usize, json: bool) -> Result<()> {
    let r = coord::resume(repo, agent, limit)?;
    if json {
        println!("{}", serde_json::to_value(&r)?);
    } else {
        print!("{}", coord::render_resume(&r));
    }
    Ok(())
}

pub fn switch(repo: &Repo, branch: &str, create: bool, json: bool) -> Result<()> {
    let out = checkout::switch(repo, branch, create)?;
    emit(json, serde_json::to_value(&out)?, || {
        if out.created {
            format!("created and switched to {branch}")
        } else {
            format!("switched to {branch} ({} file(s) updated)", out.files.len())
        }
    });
    Ok(())
}

fn sync_text(name: &str, s: &SyncOut) -> String {
    match s {
        SyncOut::UpToDate => format!("lane {name} is up to date"),
        SyncOut::FastForward { to, files, merged } => format!(
            "lane {name} fast-forwarded to {} ({} file(s){})",
            to.short(),
            files.len(),
            if merged.is_empty() { String::new() } else { format!("; local edits merged in {}", merged.join(", ")) }
        ),
        SyncOut::Rebased { onto, replayed, tip, files, merged } => format!(
            "lane {name}: replayed {replayed} change(s) onto {}, now at {} ({} file(s) updated{})",
            onto.short(),
            tip.short(),
            files.len(),
            if merged.is_empty() { String::new() } else { format!("; merged by symbol: {}", merged.join(", ")) }
        ),
        SyncOut::Conflict { overlaps } => {
            let mut t = format!("lane {name} not synced: {} file(s) need a decision", overlaps.len());
            for o in overlaps {
                let at: Vec<String> = o.conflicts.iter().map(|c| format!("{} ({:?})", c.at, c.kind)).collect();
                t.push_str(&format!(
                    "\n  {}{}: {}\n    lane: {}\n    onto: {}",
                    o.path,
                    if o.uncommitted { " [uncommitted]" } else { "" },
                    at.join(", "),
                    if o.lane.is_empty() { "-".into() } else { o.lane.join(", ") },
                    if o.onto.is_empty() { "-".into() } else { o.onto.join(", ") },
                ));
            }
            t
        }
    }
}

fn lane_name(repo: &Repo, name: Option<String>) -> Result<String> {
    name.or_else(|| repo.lane().map(str::to_string)).ok_or_else(|| anyhow::anyhow!("not in a lane; name one"))
}

pub enum LaneOp {
    New { name: String, onto: Option<String>, path: Option<std::path::PathBuf>, agent: Option<String> },
    List,
    Sync { name: Option<String> },
    Land { name: Option<String> },
    Rm { name: String, force: bool },
}

pub fn lane_cmd(repo: &Repo, op: LaneOp, json: bool) -> Result<()> {
    match op {
        LaneOp::New { name, onto, path, agent } => {
            let agent = agent.or_else(|| std::env::var("HX_AGENT").ok());
            let l = lane::create(repo, &name, onto, path, agent)?;
            emit(json, serde_json::to_value(&l)?, || {
                format!("lane {} on {} from {} at {}\nwork in: {}", l.name, l.branch, l.onto, l.base.short(), l.path.display())
            });
        }
        LaneOp::List => {
            let st: Vec<_> = lane::list(repo)?.iter().map(|l| lane::status(repo, &l.name)).collect::<Result<_>>()?;
            if json {
                println!("{}", json!(st));
            } else if st.is_empty() {
                println!("no lanes");
            } else {
                for l in st {
                    let agent = l.agent.as_deref().map(|a| format!(" ({a})")).unwrap_or_default();
                    println!("{}{agent}: {} ahead, {} behind {} · {}", l.name, l.ahead, l.behind, l.onto, l.path.display());
                }
            }
        }
        LaneOp::Sync { name } => {
            let name = lane_name(repo, name)?;
            let s = lane::sync(repo, &name)?;
            emit(json, serde_json::to_value(&s)?, || sync_text(&name, &s));
        }
        LaneOp::Land { name } => {
            let name = lane_name(repo, name)?;
            let out = lane::land(repo, &name)?;
            emit(json, serde_json::to_value(&out)?, || {
                if matches!(out.sync, SyncOut::Conflict { .. }) {
                    return sync_text(&name, &out.sync);
                }
                match out.landed {
                    0 => format!("nothing to land: {} already has lane {name}", out.onto),
                    n => format!(
                        "landed {n} change(s) from lane {name} on {} at {}{}",
                        out.onto,
                        out.tip.map(|t| t.short()).unwrap_or_default(),
                        if out.main_files.is_empty() { String::new() } else { format!(" ({} file(s) updated in the main working copy)", out.main_files.len()) }
                    ),
                }
            });
        }
        LaneOp::Rm { name, force } => {
            let out = lane::remove(repo, &name, force)?;
            emit(json, serde_json::to_value(&out)?, || format!("removed lane {name}"));
        }
    }
    Ok(())
}
