//! History heatmap: how often, how much and how recently each file and
//! symbol changed.
//!
//! Each change's touches (files, line counts, symbols) are computed once and
//! cached under `.hacx/cache/touch3/<id>.json`: changes are immutable, so
//! the cache never goes stale. Renamed files and symbols carry their old
//! names, so heat (and `why`) follow them back in time.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::Result;
use hx_core::change::{self, Change};
use hx_core::{ObjectId, Repo};
use hx_symbols::SymbolStatus;
use serde::{Deserialize, Serialize};

use crate::change_report;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Touch {
    pub path: String,
    /// Old path of a renamed file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub added: usize,
    pub removed: usize,
    pub symbols: Vec<TouchSymbol>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TouchSymbol {
    pub path: String,
    pub kind: String,
    pub status: SymbolStatus,
    /// Old name of a renamed symbol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

/// Files and symbols one change touched (cached).
pub fn touches(repo: &Repo, id: ObjectId, c: &Change) -> Result<Vec<Touch>> {
    let path = repo.hacx_dir().join("cache").join("touch3").join(format!("{id}.json"));
    if let Ok(bytes) = std::fs::read(&path)
        && let Ok(t) = serde_json::from_slice(&bytes)
    {
        return Ok(t);
    }
    let out: Vec<Touch> = change_report(repo, c)?
        .into_iter()
        .map(|f| Touch {
            path: f.path,
            from: f.from,
            added: f.added,
            removed: f.removed,
            symbols: f
                .symbols
                .unwrap_or_default()
                .into_iter()
                .map(|s| TouchSymbol { path: s.path, kind: s.kind, status: s.status, from: s.from })
                .collect(),
        })
        .collect();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
        let _ = hx_core::repo::write_atomic(&path, &serde_json::to_vec(&out)?);
    }
    Ok(out)
}

#[derive(Debug, Clone, Default)]
pub struct HeatOpts {
    /// At most this many changes (newest first).
    pub limit: Option<usize>,
    /// Only changes at or after this Unix time.
    pub since: Option<i64>,
    /// Only paths under this prefix.
    pub prefix: Option<String>,
    /// Half-life of the recency weight in days (default 14).
    pub half_life_days: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SymbolHeat {
    pub symbol: String,
    pub kind: String,
    pub changes: usize,
    pub last: i64,
    pub score: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileHeat {
    pub path: String,
    pub changes: usize,
    pub added: usize,
    pub removed: usize,
    pub authors: Vec<String>,
    pub first: i64,
    pub last: i64,
    /// Recency-weighted change count: each change adds 2^(-age/half-life).
    pub score: f64,
    /// 0..=1, score relative to the hottest file.
    pub heat: f64,
    pub symbols: Vec<SymbolHeat>,
}

#[derive(Debug, Serialize)]
pub struct Heat {
    pub scanned: usize,
    pub skipped_merges: usize,
    pub from: Option<i64>,
    pub to: Option<i64>,
    pub files: Vec<FileHeat>,
}

fn author_name(a: &str) -> String {
    a.split('<').next().unwrap_or(a).trim().to_string()
}

/// Churn over the history reachable from `tip`.
pub fn heat(repo: &Repo, tip: Option<ObjectId>, opts: &HeatOpts) -> Result<Heat> {
    let mut out = Heat { scanned: 0, skipped_merges: 0, from: None, to: None, files: Vec::new() };
    let Some(tip) = tip else { return Ok(out) };
    let half = opts.half_life_days.unwrap_or(14.0).max(0.01) * 86_400.0;

    struct Acc {
        changes: usize,
        added: usize,
        removed: usize,
        authors: BTreeSet<String>,
        first: i64,
        last: i64,
        score: f64,
        symbols: BTreeMap<String, SymbolHeat>,
    }
    let mut files: BTreeMap<String, Acc> = BTreeMap::new();
    let mut newest: Option<i64> = None;
    // Older names -> the name the file (or symbol) has at the tip.
    let mut file_alias: HashMap<String, String> = HashMap::new();
    let mut sym_alias: HashMap<(String, String), String> = HashMap::new();

    for (id, c) in change::walk(repo, &[tip])? {
        if opts.limit.is_some_and(|l| out.scanned >= l) {
            break;
        }
        if opts.since.is_some_and(|s| c.timestamp < s) {
            continue;
        }
        if c.parents.len() > 1 {
            // A merge's diff against its first parent repeats the merged work.
            out.skipped_merges += 1;
            continue;
        }
        out.scanned += 1;
        let now = *newest.get_or_insert(c.timestamp);
        out.to = Some(out.to.map_or(c.timestamp, |t: i64| t.max(c.timestamp)));
        out.from = Some(out.from.map_or(c.timestamp, |f: i64| f.min(c.timestamp)));
        let weight = 2f64.powf(-((now - c.timestamp).max(0) as f64) / half);
        let author = author_name(&c.author);
        for t in touches(repo, id, &c)? {
            let name = file_alias.get(&t.path).cloned().unwrap_or_else(|| t.path.clone());
            if let Some(old) = &t.from {
                file_alias.insert(old.clone(), name.clone());
            }
            if opts.prefix.as_ref().is_some_and(|p| !name.starts_with(p.as_str())) {
                continue;
            }
            let acc = files.entry(name.clone()).or_insert_with(|| Acc {
                changes: 0,
                added: 0,
                removed: 0,
                authors: BTreeSet::new(),
                first: c.timestamp,
                last: c.timestamp,
                score: 0.0,
                symbols: BTreeMap::new(),
            });
            acc.changes += 1;
            acc.added += t.added;
            acc.removed += t.removed;
            acc.authors.insert(author.clone());
            acc.first = acc.first.min(c.timestamp);
            acc.last = acc.last.max(c.timestamp);
            acc.score += weight;
            for ts in t.symbols {
                let sym = sym_alias.get(&(name.clone(), ts.path.clone())).cloned().unwrap_or(ts.path);
                if let Some(old) = ts.from {
                    sym_alias.insert((name.clone(), old), sym.clone());
                }
                let kind = ts.kind;
                let s = acc.symbols.entry(sym.clone()).or_insert_with(|| SymbolHeat {
                    symbol: sym,
                    kind,
                    changes: 0,
                    last: c.timestamp,
                    score: 0.0,
                });
                s.changes += 1;
                s.last = s.last.max(c.timestamp);
                s.score += weight;
            }
        }
    }

    let max = files.values().map(|a| a.score).fold(0.0, f64::max);
    out.files = files
        .into_iter()
        .map(|(path, a)| {
            let mut symbols: Vec<SymbolHeat> = a.symbols.into_values().collect();
            symbols.sort_by(|x, y| y.score.total_cmp(&x.score).then(y.changes.cmp(&x.changes)));
            FileHeat {
                path,
                changes: a.changes,
                added: a.added,
                removed: a.removed,
                authors: a.authors.into_iter().collect(),
                first: a.first,
                last: a.last,
                score: round(a.score),
                heat: if max > 0.0 { round(a.score / max) } else { 0.0 },
                symbols: symbols.into_iter().map(|mut s| {
                    s.score = round(s.score);
                    s
                }).collect(),
            }
        })
        .collect();
    out.files.sort_by(|a, b| b.score.total_cmp(&a.score).then(b.changes.cmp(&a.changes)).then(a.path.cmp(&b.path)));
    Ok(out)
}

fn round(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commit;

    #[test]
    fn churn_by_file_and_symbol() {
        let dir = tempfile::tempdir().unwrap();
        let mut repo = Repo::init(dir.path()).unwrap();
        let w = |p: &str, s: &str| std::fs::write(dir.path().join(p), s).unwrap();
        w("a.rs", "fn one() {}\nfn two() {}\n");
        w("b.rs", "fn b() {}\n");
        commit(&mut repo, "init".into(), None, Some("Ann <a@x>".into()), false).unwrap();
        w("a.rs", "fn one() { 1 }\nfn two() {}\n");
        commit(&mut repo, "one".into(), None, Some("Bob <b@x>".into()), false).unwrap();
        w("a.rs", "fn one() { 2 }\nfn two() {}\n");
        commit(&mut repo, "one again".into(), None, Some("Ann <a@x>".into()), false).unwrap();

        let tip = repo.head().unwrap().id;
        let h = heat(&repo, tip, &HeatOpts::default()).unwrap();
        assert_eq!(h.scanned, 3);
        let a = &h.files[0];
        assert_eq!(a.path, "a.rs");
        assert_eq!(a.changes, 3);
        assert_eq!(a.authors, vec!["Ann", "Bob"]);
        assert_eq!(a.heat, 1.0);
        assert_eq!(a.symbols[0].symbol, "one");
        assert_eq!(a.symbols[0].changes, 3);
        assert_eq!(a.symbols.iter().find(|s| s.symbol == "two").unwrap().changes, 1);
        assert_eq!(h.files[1].path, "b.rs");
        assert!(h.files[1].heat < 1.0);

        // Cached touches are reused; limit restricts the window.
        assert!(repo.hacx_dir().join("cache/touch3").read_dir().unwrap().count() >= 3);
        let h = heat(&repo, tip, &HeatOpts { limit: Some(2), ..Default::default() }).unwrap();
        assert_eq!(h.files.len(), 1);
        assert_eq!(h.files[0].changes, 2);

        // A renamed file keeps its history, and so does a renamed symbol.
        std::fs::remove_file(dir.path().join("a.rs")).unwrap();
        w("c.rs", "fn uno() { 2 }\nfn two() {}\n");
        commit(&mut repo, "rename".into(), None, Some("Ann <a@x>".into()), false).unwrap();
        let h = heat(&repo, repo.head().unwrap().id, &HeatOpts::default()).unwrap();
        let c = h.files.iter().find(|f| f.path == "c.rs").unwrap();
        assert_eq!(c.changes, 4);
        assert!(!h.files.iter().any(|f| f.path == "a.rs"));
        assert_eq!(c.symbols.iter().find(|s| s.symbol == "uno").unwrap().changes, 4);

        let ev = crate::history::symbol_history(&repo, repo.head().unwrap().id.unwrap(), "uno", None, None).unwrap();
        assert_eq!(ev.len(), 4, "{ev:?}");
        assert_eq!(ev[0].from.as_deref(), Some("one"));
        assert_eq!(ev[3].file, "a.rs");
    }
}
