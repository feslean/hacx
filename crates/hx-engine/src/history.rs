//! Symbol history: every change that touched a symbol, newest first.

use anyhow::Result;
use hx_core::change::{self, Change};
use hx_core::{ObjectId, ObjectKind, Repo, tree};
use hx_symbols::SymbolStatus;
use serde::Serialize;

use crate::symbol_matches;

#[derive(Debug, Clone, Serialize)]
pub struct SymbolEvent {
    pub id: ObjectId,
    pub change_id: String,
    pub author: String,
    pub timestamp: i64,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub intent: Option<String>,
    pub file: String,
    pub kind: String,
    pub symbol: String,
    pub status: SymbolStatus,
}

/// Changes reachable from `tip` that added, modified or removed a symbol
/// matching `query`. With `file`, only that file is examined (much faster).
pub fn symbol_history(repo: &Repo, tip: ObjectId, query: &str, file: Option<&str>, limit: Option<usize>) -> Result<Vec<SymbolEvent>> {
    let mut out = Vec::new();
    for (id, c) in change::walk(repo, &[tip])? {
        if limit.is_some_and(|l| out.len() >= l) {
            break;
        }
        let parent = match c.parents.first() {
            Some(p) => Some(Change::load(repo, *p)?),
            None => None,
        };
        let files: Vec<String> = match file {
            Some(f) => vec![f.to_string()],
            None => {
                let old = match &parent {
                    Some(p) => tree::read_flat(repo, p.tree)?,
                    None => Default::default(),
                };
                let new = tree::read_flat(repo, c.tree)?;
                hx_core::worktree::compare(&old, &new).into_iter().map(|f| f.path).collect()
            }
        };
        for path in files {
            if hx_symbols::language_for_path(&path).is_none() {
                continue;
            }
            let new = tree::lookup(repo, c.tree, &path)?;
            let old = match &parent {
                Some(p) => tree::lookup(repo, p.tree, &path)?,
                None => None,
            };
            if old.map(|e| e.id) == new.map(|e| e.id) {
                continue;
            }
            let read = |e: Option<hx_core::FileEntry>| -> Result<Option<Vec<u8>>> {
                Ok(match e {
                    Some(e) => Some(repo.get_kind(e.id, ObjectKind::Blob)?),
                    None => None,
                })
            };
            let (o, n) = (read(old)?, read(new)?);
            for s in hx_symbols::diff(&path, o.as_deref(), n.as_deref()).unwrap_or_default() {
                if symbol_matches(&s.path, query) {
                    out.push(SymbolEvent {
                        id,
                        change_id: c.change_id.clone(),
                        author: c.author.clone(),
                        timestamp: c.timestamp,
                        summary: c.summary().to_string(),
                        intent: c.intent.clone(),
                        file: path.clone(),
                        kind: s.kind,
                        symbol: s.path,
                        status: s.status,
                    });
                }
            }
        }
    }
    Ok(out)
}
