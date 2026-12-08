//! Symbol history: every change that touched a symbol, newest first.
//!
//! Served from the per-change touch cache (see [`crate::heat`]), so asking
//! without a file is cheap after the first run. Renames are followed: once a
//! symbol (or its file) turns out to have had another name, older changes
//! are searched under that name.

use anyhow::Result;
use hx_core::change;
use hx_core::{ObjectId, Repo};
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
    /// Old name, when this change renamed the symbol.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

/// Changes reachable from `tip` that added, modified, renamed or removed a
/// symbol matching `query` (optionally only in `file`). Merges are skipped:
/// the changes they bring in are listed themselves.
pub fn symbol_history(repo: &Repo, tip: ObjectId, query: &str, file: Option<&str>, limit: Option<usize>) -> Result<Vec<SymbolEvent>> {
    let mut out = Vec::new();
    let mut names: Vec<String> = vec![query.to_string()];
    let mut file = file.map(str::to_string);
    for (id, c) in change::walk(repo, &[tip])? {
        if limit.is_some_and(|l| out.len() >= l) {
            break;
        }
        if c.parents.len() > 1 {
            continue;
        }
        let mut older_file = None;
        let mut older_names = Vec::new();
        for t in crate::heat::touches(repo, id, &c)? {
            if file.as_ref().is_some_and(|f| *f != t.path) {
                continue;
            }
            if t.from.is_some() && file.is_some() {
                older_file = t.from.clone();
            }
            for s in t.symbols {
                if !names.iter().any(|q| symbol_matches(&s.path, q)) {
                    continue;
                }
                if let (SymbolStatus::Renamed, Some(old)) = (s.status, &s.from) {
                    older_names.push(old.clone());
                }
                out.push(SymbolEvent {
                    id,
                    change_id: c.change_id.clone(),
                    author: c.author.clone(),
                    timestamp: c.timestamp,
                    summary: c.summary().to_string(),
                    intent: c.intent.clone(),
                    file: t.path.clone(),
                    kind: s.kind,
                    symbol: s.path,
                    status: s.status,
                    from: s.from,
                });
            }
        }
        if older_file.is_some() {
            file = older_file;
        }
        for n in older_names {
            if !names.contains(&n) {
                names.push(n);
            }
        }
    }
    if let Some(l) = limit {
        out.truncate(l);
    }
    Ok(out)
}
