//! Changes: hacx's unit of history.
//!
//! A change object is a snapshot (tree) plus parents and metadata. Its object
//! id identifies this exact *version*. `change_id` identifies the logical
//! change and survives amend/rebase, so agents can keep referring to "the
//! parser refactor" while it is rewritten. Change ids are rendered with the
//! letters k–z (like jj) so they can never be confused with hex object ids.

use std::collections::{BTreeSet, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::object::{ObjectId, ObjectKind};
use crate::{Repo, Result};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub change_id: String,
    pub parents: Vec<ObjectId>,
    pub tree: ObjectId,
    pub author: String,
    /// Unix seconds.
    pub timestamp: i64,
    /// Minutes east of UTC at authoring time.
    #[serde(default)]
    pub tz_offset: i32,
    pub message: String,
    /// What the change is *for* — distinct from the message's what/how.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<String>,
    /// Ids of the agent marks (context checkpoints) behind this change.
    /// Omitted when empty, so ids of changes without marks are unchanged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marks: Vec<String>,
}

impl Change {
    pub fn store(&self, repo: &Repo) -> Result<ObjectId> {
        repo.put(ObjectKind::Change, &serde_json::to_vec(self)?)
    }

    pub fn load(repo: &Repo, id: ObjectId) -> Result<Change> {
        Ok(serde_json::from_slice(&repo.get_kind(id, ObjectKind::Change)?)?)
    }

    /// First line of the message.
    pub fn summary(&self) -> &str {
        self.message.lines().next().unwrap_or("")
    }
}

/// Fresh, unique logical change id (32 chars, alphabet k–z).
pub fn new_change_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut h = blake3::Hasher::new();
    h.update(&std::process::id().to_le_bytes());
    h.update(&COUNTER.fetch_add(1, Ordering::Relaxed).to_le_bytes());
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
    h.update(&now.as_nanos().to_le_bytes());
    encode_change_id(&h.finalize().as_bytes()[..16])
}

pub fn encode_change_id(bytes: &[u8]) -> String {
    const ALPHA: &[u8; 16] = b"klmnopqrstuvwxyz";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(ALPHA[(b >> 4) as usize] as char);
        s.push(ALPHA[(b & 0xf) as usize] as char);
    }
    s
}

pub fn is_change_id_prefix(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| (b'k'..=b'z').contains(&b))
}

/// Current time as (unix seconds, local offset minutes). Offset is 0 when
/// it can't be determined without extra dependencies.
pub fn now() -> (i64, i32) {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    (secs, 0)
}

/// All changes reachable from `heads`, newest first (by timestamp, then id
/// for stability), each parent listed after its children.
pub fn walk(repo: &Repo, heads: &[ObjectId]) -> Result<Vec<(ObjectId, Change)>> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut stack: Vec<ObjectId> = heads.to_vec();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        let c = Change::load(repo, id)?;
        stack.extend(c.parents.iter().copied());
        out.push((id, c));
    }
    out.sort_by(|a, b| b.1.timestamp.cmp(&a.1.timestamp).then(a.0.cmp(&b.0)));
    // Enforce children-before-parents even with skewed clocks.
    topo_children_first(out)
}

fn topo_children_first(items: Vec<(ObjectId, Change)>) -> Result<Vec<(ObjectId, Change)>> {
    use std::collections::HashMap;
    let index: HashMap<ObjectId, usize> = items.iter().enumerate().map(|(i, (id, _))| (*id, i)).collect();
    let mut child_count = vec![0usize; items.len()];
    for (_, c) in &items {
        for p in &c.parents {
            if let Some(&i) = index.get(p) {
                child_count[i] += 1;
            }
        }
    }
    let mut ready: BTreeSet<usize> = (0..items.len()).filter(|&i| child_count[i] == 0).collect();
    let mut order = Vec::with_capacity(items.len());
    while let Some(i) = ready.pop_first() {
        order.push(i);
        for p in &items[i].1.parents {
            if let Some(&j) = index.get(p) {
                child_count[j] -= 1;
                if child_count[j] == 0 {
                    ready.insert(j);
                }
            }
        }
    }
    let mut slots: Vec<Option<(ObjectId, Change)>> = items.into_iter().map(Some).collect();
    Ok(order.into_iter().map(|i| slots[i].take().unwrap()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn change_ids_unique_and_alphabet() {
        let a = new_change_id();
        let b = new_change_id();
        assert_ne!(a, b);
        assert_eq!(a.len(), 32);
        assert!(is_change_id_prefix(&a));
    }

    #[test]
    fn walk_orders_children_first() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repo::init(tmp.path()).unwrap();
        let tree = crate::tree::write_flat(&repo, &Default::default()).unwrap();
        let mk = |parents: Vec<ObjectId>, ts: i64, msg: &str| {
            Change {
                change_id: new_change_id(),
                parents,
                tree,
                author: "t".into(),
                timestamp: ts,
                tz_offset: 0,
                message: msg.into(),
                intent: None,
                marks: Vec::new(),
            }
            .store(&repo)
            .unwrap()
        };
        let a = mk(vec![], 100, "a");
        // Child with an *older* timestamp (clock skew) must still come first.
        let b = mk(vec![a], 50, "b");
        let log = walk(&repo, &[b]).unwrap();
        assert_eq!(log.iter().map(|x| x.0).collect::<Vec<_>>(), vec![b, a]);
    }
}
