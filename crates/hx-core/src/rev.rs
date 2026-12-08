//! Revision syntax.
//!
//! | form            | meaning                                  |
//! |-----------------|------------------------------------------|
//! | `@`             | HEAD                                     |
//! | `<rev>~N`       | N-th first-parent ancestor               |
//! | `<branch>`      | branch tip                               |
//! | `<tag>`         | tagged change (`tags/<tag>` to force)    |
//! | `<hex prefix>`  | change object id (≥ 4 chars)             |
//! | `<k–z prefix>`  | logical change id (newest version wins)  |

use crate::change::{self, Change};
use crate::object::{ObjectId, ObjectKind};
use crate::{Error, Repo, Result};

pub fn resolve(repo: &Repo, spec: &str) -> Result<ObjectId> {
    let spec = spec.trim();
    if let Some((base, n)) = spec.rsplit_once('~') {
        let n: usize = if n.is_empty() { 1 } else { n.parse().map_err(|_| Error::UnknownRev(spec.into()))? };
        let mut id = resolve(repo, base)?;
        for _ in 0..n {
            let c = Change::load(repo, id)?;
            id = *c.parents.first().ok_or_else(|| Error::UnknownRev(spec.into()))?;
        }
        return Ok(id);
    }
    if spec == "@" || spec.eq_ignore_ascii_case("HEAD") {
        return repo.head()?.id.ok_or_else(|| Error::UnknownRev("@ (no changes yet)".into()));
    }
    if let Ok(Some(id)) = repo.read_branch(spec) {
        return Ok(id);
    }
    if let Some(id) = repo.tag_target(spec.strip_prefix("tags/").unwrap_or(spec)) {
        return Ok(id);
    }
    if spec.len() >= 4 && spec.bytes().all(|b| b.is_ascii_hexdigit())
        && let Ok(id) = repo.resolve_prefix(spec)
            && repo.get(id)?.0 == ObjectKind::Change {
                return Ok(id);
            }
    if spec.len() >= 4 && change::is_change_id_prefix(spec) {
        let heads: Vec<ObjectId> = repo.branches()?.into_iter().map(|b| b.1).chain(repo.head()?.id).collect();
        // walk() is newest-first, so the first match is the latest version.
        let mut hits = change::walk(repo, &heads)?.into_iter().filter(|(_, c)| c.change_id.starts_with(spec));
        if let Some((id, c)) = hits.next() {
            if hits.any(|(_, o)| o.change_id != c.change_id) {
                return Err(Error::Ambiguous(spec.into()));
            }
            return Ok(id);
        }
    }
    Err(Error::UnknownRev(spec.into()))
}
