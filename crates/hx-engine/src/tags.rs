//! Tags with patch stacks.
//!
//! A tag names a change and records the stack of changes it adds on top of a
//! base tag (by default the nearest tagged ancestor). Each stack entry keeps
//! its logical change id, its `Picked-From:` origin and the profiles it was
//! verified on, so two tags (say a release and its hotfix branch) can be
//! compared patch by patch even when the same fix was picked onto both.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use anyhow::{Context, Result, bail};
use hx_core::change::{self, Change};
use hx_core::{ObjectId, Repo};
use serde::{Deserialize, Serialize};

use crate::trailer;

/// Stacks longer than this are cut (the oldest entries are dropped).
pub const MAX_STACK: usize = 1000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StackEntry {
    pub id: ObjectId,
    pub change_id: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<String>,
    pub author: String,
    pub timestamp: i64,
    /// Change id this one was picked from (`Picked-From:` trailer).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picked_from: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub verified_on: Vec<String>,
    #[serde(default)]
    pub merge: bool,
}

impl StackEntry {
    /// The patch's identity across picks: where it came from, else itself.
    pub fn origin(&self) -> &str {
        self.picked_from.as_deref().unwrap_or(&self.change_id)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tag {
    pub name: String,
    pub target: ObjectId,
    pub change_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    pub author: String,
    pub created: i64,
    /// Build profile the tagged build used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Tag the stack is measured from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_target: Option<ObjectId>,
    /// Changes in `target` but not in `base_target`, newest first.
    pub stack: Vec<StackEntry>,
    #[serde(default)]
    pub truncated: bool,
}

pub fn validate_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && !name.starts_with(['-', '.', '/'])
        && !name.ends_with(['/', '.'])
        && !name.contains("..")
        && !name.contains("//")
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "._-/+".contains(c));
    if !ok {
        bail!("invalid tag name {name:?} (letters, digits and . _ - / + only)");
    }
    Ok(())
}

/// A tag, with its stack refreshed if its base tag moved or went away.
pub fn load(repo: &Repo, name: &str) -> Result<Tag> {
    validate_name(name)?;
    let path = repo.tag_path(name);
    let bytes = std::fs::read(&path).with_context(|| format!("no tag {name:?}"))?;
    let mut tag: Tag = serde_json::from_slice(&bytes).with_context(|| format!("reading tag {name}"))?;
    if tag.base.is_some() {
        let all = read_all(repo)?;
        refresh(repo, &mut tag, &all)?;
    }
    Ok(tag)
}

/// All tags as stored, newest first.
fn read_all(repo: &Repo) -> Result<Vec<Tag>> {
    let dir = repo.hacx_dir().join("tags");
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(&dir) else { return Ok(out) };
    for e in rd {
        let p = e?.path();
        if p.extension().is_some_and(|x| x == "json")
            && let Ok(bytes) = std::fs::read(&p)
            && let Ok(t) = serde_json::from_slice::<Tag>(&bytes)
        {
            out.push(t);
        }
    }
    out.sort_by(|a, b| b.created.cmp(&a.created).then(a.name.cmp(&b.name)));
    Ok(out)
}

/// All tags, newest first; stacks whose base tag moved are refreshed.
pub fn list(repo: &Repo) -> Result<Vec<Tag>> {
    let all = read_all(repo)?;
    let mut out = all.clone();
    for t in &mut out {
        refresh(repo, t, &all)?;
    }
    Ok(out)
}

/// Recompute a tag's stack when its base tag was moved (`tag --force`) or
/// deleted, and save it. Returns whether anything changed.
pub fn refresh(repo: &Repo, tag: &mut Tag, all: &[Tag]) -> Result<bool> {
    let Some(base_name) = tag.base.clone() else { return Ok(false) };
    let new_base = match all.iter().find(|t| t.name == base_name) {
        Some(b) if Some(b.target) == tag.base_target => return Ok(false),
        Some(b) => Some(b.clone()),
        // The base is gone: fall back to the nearest remaining tagged ancestor.
        None => nearest_in(repo, all, tag.target, &tag.name)?,
    };
    let (stack, truncated) = stack(repo, tag.target, new_base.as_ref().map(|b| b.target))?;
    tag.base = new_base.as_ref().map(|b| b.name.clone());
    tag.base_target = new_base.map(|b| b.target);
    tag.stack = stack;
    tag.truncated = truncated;
    // Best effort: a read-only repo still gets the fresh stack in memory.
    let _ = hx_core::repo::write_atomic(&repo.tag_path(&tag.name), &serde_json::to_vec_pretty(&tag)?);
    Ok(true)
}

fn entry(id: ObjectId, c: &Change) -> StackEntry {
    StackEntry {
        id,
        change_id: c.change_id.clone(),
        summary: c.summary().to_string(),
        intent: c.intent.clone(),
        author: c.author.clone(),
        timestamp: c.timestamp,
        picked_from: trailer(&c.message, "Picked-From"),
        verified_on: trailer(&c.message, "Verified-On")
            .map(|v| v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect())
            .unwrap_or_default(),
        merge: c.parents.len() > 1,
    }
}

fn ancestors(repo: &Repo, id: ObjectId) -> Result<HashSet<ObjectId>> {
    Ok(change::walk(repo, &[id])?.into_iter().map(|(i, _)| i).collect())
}

/// Changes reachable from `target` but not from `base`, newest first.
pub fn stack(repo: &Repo, target: ObjectId, base: Option<ObjectId>) -> Result<(Vec<StackEntry>, bool)> {
    let skip = match base {
        Some(b) => ancestors(repo, b)?,
        None => HashSet::new(),
    };
    let mut out: Vec<StackEntry> =
        change::walk(repo, &[target])?.into_iter().filter(|(i, _)| !skip.contains(i)).map(|(i, c)| entry(i, &c)).collect();
    let truncated = out.len() > MAX_STACK;
    out.truncate(MAX_STACK);
    Ok((out, truncated))
}

/// The newest tag whose target is an ancestor of (or equal to) `target`.
fn nearest_base(repo: &Repo, target: ObjectId, exclude: &str) -> Result<Option<Tag>> {
    nearest_in(repo, &read_all(repo)?, target, exclude)
}

fn nearest_in(repo: &Repo, all: &[Tag], target: ObjectId, exclude: &str) -> Result<Option<Tag>> {
    let anc = ancestors(repo, target)?;
    Ok(all
        .iter()
        .filter(|t| t.name != exclude && anc.contains(&t.target))
        .max_by_key(|t| Change::load(repo, t.target).map(|c| c.timestamp).unwrap_or(0))
        .cloned())
}

pub struct CreateOpts {
    pub message: Option<String>,
    pub profile: Option<String>,
    /// Base tag; None picks the nearest tagged ancestor.
    pub base: Option<String>,
    pub force: bool,
}

pub fn create(repo: &Repo, name: &str, target: ObjectId, opts: CreateOpts) -> Result<Tag> {
    validate_name(name)?;
    let path = repo.tag_path(name);
    if path.exists() && !opts.force {
        bail!("tag {name} already exists (use --force to move it)");
    }
    if let Some(p) = &opts.profile {
        crate::builds::find(repo, p)?;
    }
    let base = match &opts.base {
        Some(b) => Some(load(repo, b)?),
        None => nearest_base(repo, target, name)?,
    };
    let c = Change::load(repo, target)?;
    let (stack, truncated) = stack(repo, target, base.as_ref().map(|b| b.target))?;
    let tag = Tag {
        name: name.to_string(),
        target,
        change_id: c.change_id.clone(),
        message: opts.message,
        author: crate::resolve_author(repo, None),
        created: hx_core::change::now().0,
        profile: opts.profile,
        base: base.as_ref().map(|b| b.name.clone()),
        base_target: base.map(|b| b.target),
        stack,
        truncated,
    };
    std::fs::create_dir_all(path.parent().unwrap())?;
    hx_core::repo::write_atomic(&path, &serde_json::to_vec_pretty(&tag)?)?;
    Ok(tag)
}

pub fn delete(repo: &Repo, name: &str) -> Result<()> {
    validate_name(name)?;
    std::fs::remove_file(repo.tag_path(name)).with_context(|| format!("no tag {name:?}"))
}

/// How two tags differ, patch by patch.
#[derive(Debug, Serialize)]
pub struct TagDiff {
    pub a: String,
    pub b: String,
    /// The merge base both stacks are measured from.
    pub base: Option<ObjectId>,
    /// Patches only in `a` / only in `b` (by origin change id).
    pub only_a: Vec<StackEntry>,
    pub only_b: Vec<StackEntry>,
    /// Patches in both, as (a's entry, b's entry): picked across or shared.
    pub both: Vec<(StackEntry, StackEntry)>,
}

/// Compare the changes since the common ancestor of two tags (or revisions).
pub fn diff(repo: &Repo, a_name: &str, a: ObjectId, b_name: &str, b: ObjectId) -> Result<TagDiff> {
    let base = crate::integrate::merge_base(repo, a, b)?;
    let (sa, _) = stack(repo, a, base)?;
    let (sb, _) = stack(repo, b, base)?;
    let mut in_b: BTreeMap<String, StackEntry> = sb.iter().map(|e| (e.origin().to_string(), e.clone())).collect();
    let mut only_a = Vec::new();
    let mut both = Vec::new();
    for e in sa {
        match in_b.remove(e.origin()) {
            Some(other) => both.push((e, other)),
            None => only_a.push(e),
        }
    }
    let only_b: Vec<StackEntry> = sb.into_iter().filter(|e| in_b.contains_key(e.origin())).collect();
    Ok(TagDiff { a: a_name.into(), b: b_name.into(), base, only_a, only_b, both })
}

/// Write each stack entry as an hxpatch file, oldest first
/// (`0001-<change_id>.hxpatch`). Merges are skipped. Returns the file names.
pub fn export_stack(repo: &Repo, tag: &Tag, dir: &Path) -> Result<Vec<String>> {
    std::fs::create_dir_all(dir)?;
    let mut names = Vec::new();
    let profile = tag.profile.clone();
    for (i, e) in tag.stack.iter().rev().filter(|e| !e.merge).enumerate() {
        let mut p = crate::patch::create(repo, e.id)?;
        if let Some(pr) = &profile
            && !p.verified_on.contains(pr)
            && e.verified_on.is_empty()
        {
            // Untested by trailer: say which build the tag shipped with.
            p.verified_on.push(format!("tag:{}@{pr}", tag.name));
        }
        let name = format!("{:04}-{}.hxpatch", i + 1, &e.change_id[..e.change_id.len().min(12)]);
        std::fs::write(dir.join(&name), serde_json::to_vec_pretty(&p)?)?;
        names.push(name);
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commit;

    #[test]
    fn stacks_and_diff() {
        let dir = tempfile::tempdir().unwrap();
        let mut repo = Repo::init(dir.path()).unwrap();
        let w = |p: &str, s: &str| std::fs::write(dir.path().join(p), s).unwrap();
        let opts = || CreateOpts { message: None, profile: None, base: None, force: false };
        w("a.rs", "fn a() {}\n");
        commit(&mut repo, "init".into(), None, None, false).unwrap();
        let v1 = repo.head().unwrap().id.unwrap();
        let t1 = create(&repo, "v1", v1, opts()).unwrap();
        assert_eq!(t1.stack.len(), 1);
        assert!(t1.base.is_none());
        assert!(create(&repo, "v1", v1, opts()).is_err());
        assert_eq!(hx_core::rev::resolve(&repo, "v1").unwrap(), v1);

        w("b.rs", "fn b() {}\n");
        let fix = commit(&mut repo, "fix\n\nVerified-On: debug, release".into(), None, None, false).unwrap();
        w("c.rs", "fn c() {}\n");
        commit(&mut repo, "feature".into(), None, None, false).unwrap();
        let tip = repo.head().unwrap().id.unwrap();
        let t2 = create(&repo, "release/2", tip, opts()).unwrap();
        assert_eq!(t2.base.as_deref(), Some("v1"));
        assert_eq!(t2.stack.len(), 2);
        assert_eq!(t2.stack[1].verified_on, vec!["debug", "release"]);
        assert_eq!(list(&repo).unwrap().len(), 2);

        // A hotfix branch from v1 picks the fix.
        let fix_change = Change::load(&repo, fix.id).unwrap();
        repo.write_branch("hotfix", v1).unwrap();
        crate::checkout::switch(&repo, "hotfix", false).unwrap();
        assert!(!dir.path().join("c.rs").exists());
        w("b.rs", "fn b() {}\n");
        commit(&mut repo, format!("fix\n\nPicked-From: {}", fix_change.change_id), None, None, false).unwrap();
        let hot = repo.head().unwrap().id.unwrap();
        create(&repo, "v1.1", hot, opts()).unwrap();

        let d = diff(&repo, "v1.1", hot, "release/2", tip).unwrap();
        assert_eq!(d.base, Some(v1));
        assert_eq!(d.both.len(), 1);
        assert!(d.only_a.is_empty());
        assert_eq!(d.only_b.len(), 1);
        assert_eq!(d.only_b[0].summary, "feature");

        let out = dir.path().join("out");
        let names = export_stack(&repo, &load(&repo, "release/2").unwrap(), &out).unwrap();
        assert_eq!(names.len(), 2);
        assert!(names[0].starts_with("0001-"));
        let p: crate::patch::Patch = serde_json::from_slice(&std::fs::read(out.join(&names[0])).unwrap()).unwrap();
        assert_eq!(p.verified_on, vec!["debug", "release"]);

        // Moving the base tag forward shrinks the stack built on it.
        let fix_id = fix.id;
        create(&repo, "v1", fix_id, CreateOpts { force: true, ..opts() }).unwrap();
        let r2 = load(&repo, "release/2").unwrap();
        assert_eq!(r2.base_target, Some(fix_id));
        assert_eq!(r2.stack.len(), 1);
        assert_eq!(r2.stack[0].summary, "feature");

        delete(&repo, "v1").unwrap();
        assert!(load(&repo, "v1").is_err());
        // With its base gone, the stack falls back to the nearest tag left.
        let r2 = list(&repo).unwrap().into_iter().find(|t| t.name == "release/2").unwrap();
        assert_ne!(r2.base.as_deref(), Some("v1"));
        assert_eq!(r2.stack.len(), 3);
    }
}
