//! Moving history between stores (hub push/fetch).
//!
//! A *pack* is the zstd-compressed concatenation of objects in their encoded
//! form, each as `id (32 bytes) | length (u32 big-endian) | bytes`, after a
//! `HXPACK1\n` magic. The receiver re-hashes every object, so a pack cannot
//! smuggle content under a wrong id.
//!
//! Negotiation is by change ids: the sender is told which changes the other
//! side already has, sends every change it has beyond those, and the trees
//! and blobs they need minus what the boundary changes (known to the
//! receiver) already contain.

use std::collections::HashSet;
use std::io::{Read, Write};

use crate::change::Change;
use crate::tree::{self, EntryKind};
use crate::{Error, ObjectId, ObjectKind, Repo, Result};

const MAGIC: &[u8] = b"HXPACK1\n";
/// Refuse single objects over this size when reading a pack.
const MAX_OBJECT: usize = 1 << 30;

/// Objects reachable from `wants` that a store holding the changes in
/// `have` (and everything they reference) lacks. Changes come last.
pub fn pack_ids(repo: &Repo, wants: &[ObjectId], have: &HashSet<ObjectId>) -> Result<Vec<ObjectId>> {
    let mut changes = Vec::new();
    let mut seen = HashSet::new();
    let mut boundary = HashSet::new();
    let mut stack: Vec<ObjectId> = wants.to_vec();
    while let Some(id) = stack.pop() {
        if have.contains(&id) {
            boundary.insert(id);
            continue;
        }
        if !seen.insert(id) {
            continue;
        }
        let c = Change::load(repo, id)?;
        stack.extend(c.parents.iter().copied());
        changes.push((id, c));
    }
    // Everything the receiver's boundary snapshots already hold.
    let mut known = HashSet::new();
    for b in boundary {
        if let Ok(c) = Change::load(repo, b) {
            collect_tree(repo, c.tree, &mut known, &HashSet::new(), &mut Vec::new())?;
        }
    }
    let mut out = Vec::new();
    let mut sent = HashSet::new();
    for (_, c) in &changes {
        collect_tree(repo, c.tree, &mut sent, &known, &mut out)?;
    }
    out.extend(changes.iter().map(|(id, _)| *id));
    Ok(out)
}

/// Add `id` and everything under it to `acc`/`out`, skipping subtrees
/// already in `acc` or `skip`.
fn collect_tree(repo: &Repo, id: ObjectId, acc: &mut HashSet<ObjectId>, skip: &HashSet<ObjectId>, out: &mut Vec<ObjectId>) -> Result<()> {
    if skip.contains(&id) || !acc.insert(id) {
        return Ok(());
    }
    for e in tree::read_entries(repo, id)? {
        match e.kind {
            EntryKind::Dir => collect_tree(repo, e.id, acc, skip, out)?,
            EntryKind::File => {
                if !skip.contains(&e.id) && acc.insert(e.id) {
                    out.push(e.id);
                }
            }
        }
    }
    out.push(id);
    Ok(())
}

/// Encode objects as a pack.
pub fn write_pack(repo: &Repo, ids: &[ObjectId]) -> Result<Vec<u8>> {
    let mut enc = zstd::Encoder::new(Vec::new(), 3)?;
    enc.write_all(MAGIC)?;
    for id in ids {
        let raw = repo.raw(*id)?;
        enc.write_all(id.as_bytes())?;
        enc.write_all(&(raw.len() as u32).to_be_bytes())?;
        enc.write_all(&raw)?;
    }
    Ok(enc.finish()?)
}

/// Store every object of a pack (each verified). Returns how many objects
/// it held and the ids of its changes.
pub fn read_pack(repo: &Repo, pack: &[u8]) -> Result<(usize, Vec<ObjectId>)> {
    let bad = |m: &'static str| Error::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, m));
    let mut dec = zstd::Decoder::new(pack)?;
    let mut magic = [0u8; 8];
    dec.read_exact(&mut magic).map_err(|_| bad("not a hacx pack"))?;
    if magic != MAGIC {
        return Err(bad("not a hacx pack"));
    }
    let (mut n, mut changes) = (0, Vec::new());
    loop {
        let mut idb = [0u8; 32];
        match dec.read(&mut idb[..1])? {
            0 => break,
            _ => dec.read_exact(&mut idb[1..])?,
        }
        let mut lb = [0u8; 4];
        dec.read_exact(&mut lb)?;
        let len = u32::from_be_bytes(lb) as usize;
        if len > MAX_OBJECT {
            return Err(bad("object too large"));
        }
        let mut raw = vec![0u8; len];
        dec.read_exact(&mut raw)?;
        let id = ObjectId::from_bytes(idb);
        if repo.put_raw(id, &raw)? == ObjectKind::Change {
            changes.push(id);
        }
        n += 1;
    }
    Ok((n, changes))
}

/// Check that `tip` and every change behind it down to `stop` are complete:
/// the change, its tree and every object under it are present.
pub fn check_connected(repo: &Repo, tip: ObjectId, stop: &HashSet<ObjectId>) -> Result<()> {
    let mut checked = HashSet::new();
    let mut seen = HashSet::new();
    let mut stack = vec![tip];
    while let Some(id) = stack.pop() {
        if stop.contains(&id) || !seen.insert(id) {
            continue;
        }
        let c = Change::load(repo, id)?;
        check_tree(repo, c.tree, &mut checked)?;
        stack.extend(c.parents.iter().copied());
    }
    Ok(())
}

fn check_tree(repo: &Repo, id: ObjectId, checked: &mut HashSet<ObjectId>) -> Result<()> {
    if !checked.insert(id) {
        return Ok(());
    }
    for e in tree::read_entries(repo, id)? {
        match e.kind {
            EntryKind::Dir => check_tree(repo, e.id, checked)?,
            EntryKind::File => {
                if !repo.has(e.id) {
                    return Err(Error::ObjectNotFound(e.id));
                }
            }
        }
    }
    Ok(())
}

/// Ids of every change reachable from `heads`.
pub fn reachable_changes(repo: &Repo, heads: &[ObjectId]) -> Result<HashSet<ObjectId>> {
    let mut seen = HashSet::new();
    let mut stack: Vec<ObjectId> = heads.to_vec();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        stack.extend(Change::load(repo, id)?.parents);
    }
    Ok(seen)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::{FileEntry, FlatTree};

    fn commit(repo: &Repo, parents: Vec<ObjectId>, files: &[(&str, &str)]) -> ObjectId {
        let mut flat = FlatTree::new();
        for (p, s) in files {
            let id = repo.put(ObjectKind::Blob, s.as_bytes()).unwrap();
            flat.insert(p.to_string(), FileEntry { id, exec: false });
        }
        let tree = tree::write_flat(repo, &flat).unwrap();
        let c = Change {
            change_id: crate::change::new_change_id(),
            parents,
            tree,
            author: "t".into(),
            timestamp: 1,
            tz_offset: 0,
            message: "m\n".into(),
            intent: None,
            marks: Vec::new(),
        };
        c.store(repo).unwrap()
    }

    #[test]
    fn incremental_pack_round_trip() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (ra, rb) = (Repo::init(a.path()).unwrap(), Repo::init(b.path()).unwrap());
        let c1 = commit(&ra, vec![], &[("a.rs", "fn a() {}\n"), ("src/b.rs", "fn b() {}\n")]);
        let ids = pack_ids(&ra, &[c1], &HashSet::new()).unwrap();
        let (n, changes) = read_pack(&rb, &write_pack(&ra, &ids).unwrap()).unwrap();
        assert_eq!(n, ids.len());
        assert_eq!(changes, vec![c1]);
        check_connected(&rb, c1, &HashSet::new()).unwrap();

        // Second push: only the new blob, its trees and the change travel.
        let c2 = commit(&ra, vec![c1], &[("a.rs", "fn a() {}\n"), ("src/b.rs", "fn b() { 1 }\n")]);
        let have = reachable_changes(&rb, &[c1]).unwrap();
        let ids = pack_ids(&ra, &[c2], &have).unwrap();
        assert_eq!(ids.len(), 4, "blob + src tree + root tree + change");
        read_pack(&rb, &write_pack(&ra, &ids).unwrap()).unwrap();
        check_connected(&rb, c2, &have).unwrap();

        // A pack with a wrong id is refused.
        let mut bad_raw = ra.raw(c2).unwrap();
        bad_raw.push(b'x');
        let mut enc = zstd::Encoder::new(Vec::new(), 3).unwrap();
        enc.write_all(MAGIC).unwrap();
        enc.write_all(c2.as_bytes()).unwrap();
        enc.write_all(&(bad_raw.len() as u32).to_be_bytes()).unwrap();
        enc.write_all(&bad_raw).unwrap();
        assert!(read_pack(&rb, &enc.finish().unwrap()).is_err());
    }
}
