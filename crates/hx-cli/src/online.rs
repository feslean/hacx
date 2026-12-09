//! `hx remote / push / fetch / pull / clone` against an `hxhub`.

use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use hx_core::Repo;
use hx_remote::Remote;
use serde_json::json;

use crate::emit;

fn pick(repo: &Repo, name: Option<&str>) -> Result<Remote> {
    match name {
        Some(n) => hx_remote::get(repo, n),
        None => hx_remote::default(repo)?.ok_or_else(|| anyhow!("no remote configured (hx remote add origin https://hub:7420/<org>/<repo> --token …)")),
    }
}

fn current_branch(repo: &Repo) -> Result<String> {
    repo.head()?.branch.ok_or_else(|| anyhow!("HEAD is detached: name a branch with --branch"))
}

pub fn remote_add(repo: &Repo, name: &str, url: &str, token: Option<String>, json: bool) -> Result<()> {
    let token = token.or_else(|| std::env::var("HX_HUB_TOKEN").ok().filter(|t| !t.is_empty()));
    let r = hx_remote::add(repo, name, url, token)?;
    // Check the token now rather than at the first push.
    let user = if r.token.is_empty() { None } else { hx_remote::Hub::new(r.clone())?.whoami().ok() };
    emit(json, json!({ "name": r.name, "url": r.display_url(), "user": user }), || match &user {
        Some(u) => format!("remote {} → {} (as {u})", r.name, r.display_url()),
        None if r.token.is_empty() => format!("remote {} → {} (no token yet: --token or HX_HUB_TOKEN)", r.name, r.display_url()),
        None => format!("remote {} → {} (hub not reachable or token refused; saved anyway)", r.name, r.display_url()),
    });
    Ok(())
}

pub fn remote_list(repo: &Repo, json: bool) -> Result<()> {
    let all = hx_remote::list(repo)?;
    let v: Vec<_> = all.iter().map(|r| json!({ "name": r.name, "url": r.display_url(), "token": !r.token.is_empty() })).collect();
    emit(json, json!({ "remotes": v }), || {
        if all.is_empty() {
            return "no remotes".into();
        }
        all.iter().map(|r| format!("{:<10} {}", r.name, r.display_url())).collect::<Vec<_>>().join("\n")
    });
    Ok(())
}

pub fn remote_rm(repo: &Repo, name: &str, json: bool) -> Result<()> {
    if !hx_remote::remove(repo, name)? {
        bail!("no remote {name:?}");
    }
    emit(json, json!({ "removed": name }), || format!("removed remote {name}"));
    Ok(())
}

pub fn push(repo: &Repo, remote: Option<&str>, branch: Option<String>, force: bool, json: bool) -> Result<()> {
    let r = pick(repo, remote)?;
    let branch = match branch {
        Some(b) => b,
        None => current_branch(repo)?,
    };
    let out = hx_remote::push(repo, r, &branch, force)?;
    emit(json, serde_json::to_value(&out)?, || {
        if out.up_to_date {
            format!("{}/{} already at {}", out.remote, out.branch, out.to.short())
        } else {
            format!(
                "pushed {} → {}/{} ({} object(s)){}",
                out.from.map(|f| format!("{}..{}", f.short(), out.to.short())).unwrap_or_else(|| out.to.short()),
                out.remote,
                out.branch,
                out.objects,
                if force { " (forced)" } else { "" }
            )
        }
    });
    Ok(())
}

pub fn fetch(repo: &Repo, remote: Option<&str>, json: bool) -> Result<hx_remote::FetchOut> {
    let r = pick(repo, remote)?;
    let out = hx_remote::fetch(repo, r)?;
    emit(json, serde_json::to_value(&out)?, || {
        let mut s = if out.updated.is_empty() {
            format!("{}: up to date", out.remote)
        } else {
            let names: Vec<String> = out.updated.iter().map(|b| format!("{b} {}", out.branches[b].short())).collect();
            format!("fetched {} object(s): {}", out.objects, names.join(", "))
        };
        if !out.pruned.is_empty() {
            s.push_str(&format!("\nremoved (deleted on the hub): {}", out.pruned.join(", ")));
        }
        s
    });
    Ok(out)
}

pub fn pull(repo: &mut Repo, remote: Option<&str>, branch: Option<String>, json: bool) -> Result<()> {
    let r = pick(repo, remote)?;
    let name = r.name.clone();
    let branch = match branch {
        Some(b) => b,
        None => current_branch(repo)?,
    };
    // Fetch quietly; the merge result is what the caller wants to see.
    let fetched = hx_remote::fetch(repo, r)?;
    let label = format!("{name}/{branch}");
    let Some(&id) = fetched.branches.get(&label) else {
        bail!("{name} has no branch {branch} (push it first)");
    };
    let out = hx_engine::integrate::merge(repo, id, &label, None, true)?;
    crate::ops::merge_print(&label, &out, json)
}

pub fn clone(url: &str, dir: Option<&Path>, token: Option<String>, json: bool) -> Result<()> {
    let (_, hub_repo) = hx_remote::parse_url(url)?;
    let dir = match dir {
        Some(d) => d.to_path_buf(),
        None => hub_repo.rsplit('/').next().unwrap_or("repo").into(),
    };
    if dir.exists() && std::fs::read_dir(&dir).map(|mut d| d.next().is_some()).unwrap_or(true) {
        bail!("{} exists and is not empty", dir.display());
    }
    std::fs::create_dir_all(&dir)?;
    let repo = Repo::init(&dir)?;
    let token = token.or_else(|| std::env::var("HX_HUB_TOKEN").ok().filter(|t| !t.is_empty()));
    let r = hx_remote::add(&repo, "origin", url, token)?;
    let out = hx_remote::fetch(&repo, r).context("fetching from the hub")?;
    // Check out main, else the only branch.
    let pick = out.branches.get("origin/main").map(|id| ("main".to_string(), *id)).or_else(|| {
        (out.branches.len() == 1).then(|| {
            let (b, id) = out.branches.iter().next().unwrap();
            (b.trim_start_matches("origin/").to_string(), *id)
        })
    });
    let root = hx_engine::display_path(repo.root().canonicalize()?);
    match pick {
        Some((branch, id)) => {
            repo.write_branch(&branch, id)?;
            repo.set_head_branch(&branch)?;
            let files = hx_engine::checkout::update(&repo, &Default::default(), &hx_engine::flat_at(&repo, Some(id))?)?;
            emit(json, json!({ "root": root, "branch": branch, "head": id, "files": files.len(), "objects": out.objects }), || {
                format!("cloned {} into {} — {branch} at {} ({} file(s))", url, root.display(), id.short(), files.len())
            });
        }
        None => emit(json, json!({ "root": root, "branch": null, "branches": out.branches }), || {
            format!("cloned {} into {} — empty or no main branch; branches: {}", url, root.display(), out.branches.keys().cloned().collect::<Vec<_>>().join(", "))
        }),
    }
    Ok(())
}
