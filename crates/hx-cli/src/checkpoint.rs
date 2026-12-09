//! `hx checkpoint`: publish a branch to GitHub as one fast-forward commit per
//! checkpoint (docs/CHECKPOINTS.md).

use anyhow::{Result, bail};
use hx_core::Repo;
use serde_json::{Value, json};

use crate::emit;

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(12)]
}

fn record_line(r: &Value) -> String {
    let tag = r["tag"].as_str().map(|t| format!("  [{t}]")).unwrap_or_default();
    format!(
        "#{:<4} {}  {}  {:<20} {}{tag}",
        r["n"].as_u64().unwrap_or(0),
        short(r["sha"].as_str().unwrap_or("")),
        hx_engine::format_date(r["at"].as_i64().unwrap_or(0)),
        r["by"].as_str().unwrap_or("").split('<').next().unwrap_or("").trim(),
        r["message"].as_str().unwrap_or(""),
    )
}

pub fn publish(repo: &Repo, target: &str, message: Option<String>, tag: Option<String>, dry_run: bool, json: bool) -> Result<()> {
    let message = match message {
        Some(m) if !m.trim().is_empty() => m,
        _ if dry_run => String::new(),
        _ => bail!("a checkpoint needs a message: hx checkpoint -m \"what this state is\""),
    };
    let by = hx_engine::resolve_author(repo, None);
    let v = hx_remote::checkpoint::publish(repo, target, &message, tag.as_deref(), &by, dry_run)?;
    let via = v["via"].as_str().unwrap_or("").to_string();
    match v["status"].as_str() {
        Some("drift") => {
            let branch = v["branch"].as_str().unwrap_or("github/main");
            bail!(
                "not published: the remote has {} commit(s) hacx didn't make (now on branch {branch}). Merge them first:\n  hx merge {branch}\n  hx checkpoint -m \"…\"\nNothing on the remote was changed.",
                v["imported"].as_u64().unwrap_or(0)
            );
        }
        Some("nothing_new") => emit(json, v.clone(), || match v["last"].as_object() {
            Some(_) => format!("nothing new since checkpoint {} ({})", v["last"]["n"], short(v["last"]["sha"].as_str().unwrap_or(""))),
            None => "nothing new: the remote already has this branch".into(),
        }),
        Some("dry_run") => emit(json, v.clone(), || {
            let changes: Vec<&str> = v["changes"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
            let mut s = format!(
                "checkpoint {} would publish {} change(s) to {}{} (via {via}):",
                v["n"],
                changes.len(),
                v["url"].as_str().unwrap_or("the hub's mirror"),
                v["parent"].as_str().map(|p| format!(" on top of {}", short(p))).unwrap_or_default()
            );
            for c in changes.iter().rev() {
                s.push_str(&format!("\n  - {c}"));
            }
            if via != "this machine" && v["local"] != true {
                s.push_str("\n(the hub's branch as it is now; a real checkpoint pushes yours first)");
            }
            s
        }),
        Some("published") => emit(json, v.clone(), || {
            let r = &v["record"];
            let mut s = format!(
                "checkpoint {} published to {}: {} ({} change(s)){}",
                r["n"],
                v["url"].as_str().unwrap_or(""),
                short(r["sha"].as_str().unwrap_or("")),
                r["changes"],
                r["tag"].as_str().map(|t| format!(", tag {t}")).unwrap_or_default()
            );
            if via != "this machine" {
                s.push_str(&format!(" by the hub {via}"));
            }
            if let Some(w) = v["web"].as_str() {
                s.push_str(&format!("\n{w}"));
            }
            s
        }),
        _ => emit(json, v.clone(), || v.to_string()),
    }
    Ok(())
}

pub fn list(repo: &Repo, target: &str, json: bool) -> Result<()> {
    let v = hx_remote::checkpoint::list(repo, target)?;
    emit(json, v.clone(), || {
        let recs = v["records"].as_array().cloned().unwrap_or_default();
        let m = &v["mirror"];
        let head = match m.as_object() {
            Some(_) => format!(
                "{} → {} {} ({} history, via {})",
                m["source"].as_str().unwrap_or("?"),
                m["url"].as_str().unwrap_or("?"),
                m["branch"].as_str().unwrap_or("?"),
                m["history"].as_str().unwrap_or("squash"),
                v["via"].as_str().unwrap_or("?")
            ),
            None => "no checkpoint target yet (hx checkpoint config --url <git url>, or `hx checkpoint -m …` with a git origin)".into(),
        };
        let mut s = head;
        if let Some(d) = v["drift"].as_object() {
            s.push_str(&format!("\nGitHub has work not merged yet: hx merge {}", d.get("branch").and_then(Value::as_str).unwrap_or("github/main")));
        }
        let reqs = v["requests"].as_array().cloned().unwrap_or_default();
        if !reqs.is_empty() {
            s.push_str(if v["closes_requests"] == true {
                "\nopen pull/merge requests (merge one and checkpoint; the hub then closes it):"
            } else {
                "\nopen pull/merge requests (merge one and checkpoint, then close it there; or give the hub an API token: hxhub mirror api-token):"
            });
            for r in &reqs {
                let merged = r["merged_in"].as_u64().map(|n| format!("  [published in #{n}; close it by hand]")).unwrap_or_default();
                s.push_str(&format!(
                    "\n  #{} {} ({})  hx merge {}{merged}",
                    r["n"],
                    r["title"].as_str().unwrap_or(""),
                    r["author"].as_str().unwrap_or(""),
                    r["branch"].as_str().unwrap_or("")
                ));
            }
        }
        if recs.is_empty() {
            s.push_str("\nno checkpoints yet");
        }
        for r in recs.iter().rev() {
            s.push('\n');
            s.push_str(&record_line(r));
        }
        s
    });
    Ok(())
}

pub fn show(repo: &Repo, target: &str, n: u64, json: bool) -> Result<()> {
    let v = hx_remote::checkpoint::list(repo, target)?;
    let Some(r) = v["records"].as_array().and_then(|a| a.iter().find(|r| r["n"].as_u64() == Some(n))).cloned() else {
        bail!("no checkpoint {n}");
    };
    let web = r["web"].as_str().map(str::to_string);
    let out = json!({ "record": r, "web": web });
    emit(json, out, || {
        let mut s = record_line(&r);
        s.push_str(&format!(
            "\n  change {} ({}), {} hacx change(s){}",
            r["change_id"].as_str().unwrap_or(""),
            short(r["change"].as_str().unwrap_or("")),
            r["changes"],
            r["parent"].as_str().map(|p| format!(", on top of {}", short(p))).unwrap_or_default()
        ));
        if let Some(w) = web {
            s.push_str(&format!("\n  {w}"));
        }
        s
    });
    Ok(())
}

pub fn config(repo: &Repo, target: &str, c: hx_remote::checkpoint::Config, json: bool) -> Result<()> {
    if let hx_remote::checkpoint::Via::Hub(h) = hx_remote::checkpoint::via(repo)? {
        bail!("checkpoints of this repository are published by the hub {}; change them there (hxhub mirror …)", h.remote.display_url());
    }
    let book = hx_remote::checkpoint::config(repo, target, c)?;
    let t = &book.target;
    emit(json, json!({ "target": target, "mirror": t, "checkpoints": book.records.len() }), || {
        let key = t.ssh_key.as_ref().map(|k| format!(", ssh key {}", k.display())).unwrap_or_default();
        format!("checkpoints {target}: hacx {} → {} {} ({} history, {}{key})", t.source, t.url, t.branch, format!("{:?}", t.history).to_lowercase(), format!("{:?}", t.forge()).to_lowercase())
    });
    Ok(())
}
