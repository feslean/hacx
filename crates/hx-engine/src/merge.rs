//! Three-way merging, symbol-structured first, line-based as a fallback.
//!
//! A file is cut into **units**: each top-level symbol with its leading doc
//! comments and attributes, separated by **gaps** (blank lines, imports, …)
//! and framed by a **head** and **tail**. Units are keyed by
//! `(kind, qualified name, occurrence)`, not by position.
//!
//! [`diff_text`] turns `old → new` into unit [`Edits`] (modify / add after X /
//! delete). [`apply_text`] replays edits onto *another* version of the file
//! by key, so it does not care what moved around them. A three-way merge is
//! `apply(ours, diff(base, theirs))`, and an hx patch is just serialized
//! edits — one engine for both.
//!
//! When both sides changed the same unit, its body is merged recursively
//! (methods of a class / `impl`), then with line diff3 inside the unit. Two
//! agents adding functions at the end of a file, or editing neighbouring
//! functions, therefore never conflict. Whatever cannot be segmented
//! (unsupported language, two definitions on one line) falls back to diff3
//! of the whole file. A structured result that no longer parses — while
//! both inputs did — is retried with plain diff3 or reported as a conflict.

use std::collections::{HashMap, HashSet};

use hx_symbols::Symbol;
use serde::{Deserialize, Serialize};
use similar::{Algorithm, DiffOp, capture_diff_slices};

// ---- line diff3 --------------------------------------------------------------

fn split_lines(t: &str) -> Vec<&str> {
    t.split_inclusive('\n').collect()
}

struct Hunk {
    bs: usize,
    be: usize,
    xs: usize,
    xe: usize,
}

/// Changed regions of `x` relative to `base`, in base line coordinates.
fn hunks(base: &[&str], x: &[&str]) -> Vec<Hunk> {
    let mut out: Vec<Hunk> = Vec::new();
    for op in capture_diff_slices(Algorithm::Myers, base, x) {
        let (bs, be, xs, xe) = match op {
            DiffOp::Equal { .. } => continue,
            DiffOp::Delete { old_index, old_len, new_index } => (old_index, old_index + old_len, new_index, new_index),
            DiffOp::Insert { old_index, new_index, new_len } => (old_index, old_index, new_index, new_index + new_len),
            DiffOp::Replace { old_index, old_len, new_index, new_len } => (old_index, old_index + old_len, new_index, new_index + new_len),
        };
        match out.last_mut() {
            Some(h) if h.be == bs && h.xe == xs => {
                h.be = be;
                h.xe = xe;
            }
            _ => out.push(Hunk { bs, be, xs, xe }),
        }
    }
    out
}

fn ensure_nl(out: &mut String) {
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
}

/// Conflict markers in diff3 style (the base section helps humans and
/// agents see what each side actually did).
fn markers(out: &mut String, label: &str, ours: &str, base: &str, theirs: &str) {
    ensure_nl(out);
    out.push_str(&format!("<<<<<<< ours{label}\n"));
    out.push_str(ours);
    ensure_nl(out);
    out.push_str("||||||| base\n");
    out.push_str(base);
    ensure_nl(out);
    out.push_str("=======\n");
    out.push_str(theirs);
    ensure_nl(out);
    out.push_str(&format!(">>>>>>> theirs{label}\n"));
}

/// Classic line-based three-way merge. Changes that overlap or touch are
/// conflicts unless both sides made the same change. Returns the text (with
/// markers) and the number of conflicting regions.
pub fn diff3(base: &str, ours: &str, theirs: &str, label: &str) -> (String, usize) {
    let b = split_lines(base);
    let o = split_lines(ours);
    let t = split_lines(theirs);
    let ho = hunks(&b, &o);
    let ht = hunks(&b, &t);
    let (mut i, mut j, mut pos) = (0, 0, 0);
    let (mut d_o, mut d_t) = (0isize, 0isize);
    let mut out = String::new();
    let mut conflicts = 0;
    while i < ho.len() || j < ht.len() {
        let gs = match (ho.get(i), ht.get(j)) {
            (Some(a), Some(c)) => a.bs.min(c.bs),
            (Some(a), None) => a.bs,
            (None, Some(c)) => c.bs,
            (None, None) => unreachable!(),
        };
        let (i0, j0) = (i, j);
        let mut ge = gs;
        loop {
            let mut grew = false;
            if i < ho.len() && ho[i].bs <= ge {
                ge = ge.max(ho[i].be);
                i += 1;
                grew = true;
            }
            if j < ht.len() && ht[j].bs <= ge {
                ge = ge.max(ht[j].be);
                j += 1;
                grew = true;
            }
            if !grew {
                break;
            }
        }
        for l in &b[pos..gs] {
            out.push_str(l);
        }
        let side = |hs: &[Hunk], delta: isize, x: &[&str]| -> (String, isize) {
            if hs.is_empty() {
                return (b[gs..ge].concat(), delta);
            }
            let after = delta + hs.iter().map(|h| (h.xe - h.xs) as isize - (h.be - h.bs) as isize).sum::<isize>();
            let s = (gs as isize + delta) as usize;
            let e = (ge as isize + after) as usize;
            (x[s..e].concat(), after)
        };
        let (ot, na) = side(&ho[i0..i], d_o, &o);
        let (tt, nb) = side(&ht[j0..j], d_t, &t);
        d_o = na;
        d_t = nb;
        let (oc, tc) = (i > i0, j > j0);
        if oc && !tc {
            out.push_str(&ot);
        } else if tc && !oc {
            out.push_str(&tt);
        } else if ot == tt {
            out.push_str(&ot);
        } else {
            conflicts += 1;
            markers(&mut out, label, &ot, &b[gs..ge].concat(), &tt);
        }
        pos = ge;
    }
    for l in &b[pos..] {
        out.push_str(l);
    }
    (out, conflicts)
}

// ---- conflicts -----------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictKind {
    /// Both sides changed the same lines.
    BothModified,
    /// Theirs deleted what ours modified.
    DeletedModified,
    /// Theirs modified what ours deleted.
    ModifiedDeleted,
    /// Both added the same symbol with different content.
    BothAdded,
    /// The merged text no longer parses.
    Syntax,
    /// Binary content changed on both sides.
    Binary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conflict {
    /// Symbol (`Parser::parse`), `head`, `tail` or `file`.
    pub at: String,
    pub kind: ConflictKind,
}

// ---- segmentation ------------------------------------------------------------------

/// Identity of a unit across versions.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Key {
    pub kind: String,
    pub path: String,
    /// Occurrence among same kind + path (overloads, redefinitions).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub n: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

struct Unit {
    key: Key,
    /// Text between the previous unit and this one ("" for the first).
    gap: String,
    /// Leading comments/attributes + the definition, whole lines.
    body: String,
    sym: usize,
    start: usize,
    end: usize,
}

struct Seg {
    head: String,
    units: Vec<Unit>,
    tail: String,
}

struct Version<'a> {
    src: &'a str,
    syms: Vec<Symbol>,
}

fn version<'a>(path: &str, src: &'a str) -> Option<Version<'a>> {
    Some(Version { src, syms: hx_symbols::extract(path, src.as_bytes())? })
}

/// Comment / attribute / decorator lines that belong to the next definition.
fn is_note_line(l: &str) -> bool {
    let t = l.trim();
    !t.is_empty()
        && (t.starts_with("//")
            || t.starts_with("/*")
            || t.starts_with('*')
            || t.starts_with("#[")
            || t.starts_with("#![")
            || t.starts_with("# ")
            || t == "#"
            || t.starts_with('@')
            || t.starts_with("--"))
}

/// Cut `src[lo..hi]` into the direct child definitions of `parent` (or the
/// top level). None when two definitions share a line.
fn segment(v: &Version, lo: usize, hi: usize, parent: Option<usize>) -> Option<Seg> {
    let src = v.src;
    let span = |i: usize| (v.syms[i].start_byte, v.syms[i].end_byte);
    let pspan = parent.map(span);
    let cand: Vec<usize> = (0..v.syms.len())
        .filter(|&i| Some(i) != parent && Some(span(i)) != pspan && span(i).0 >= lo && span(i).1 <= hi && span(i).0 < span(i).1)
        .collect();
    let mut direct: Vec<usize> = cand
        .iter()
        .copied()
        .filter(|&i| !cand.iter().any(|&j| j != i && span(j).0 <= span(i).0 && span(i).1 <= span(j).1 && (span(j) != span(i) || j < i)))
        .collect();
    direct.sort_by_key(|&i| span(i));

    let mut units: Vec<Unit> = Vec::new();
    let mut prev_end = lo;
    let mut counts: HashMap<(String, String), usize> = HashMap::new();
    for &i in &direct {
        let (s, e) = span(i);
        // Units are whole lines: `export default`, `const x = memo(` before a
        // definition and `);` after it belong to it. Two definitions sharing
        // a line can't be separated, so that falls back to diff3.
        let mut ls = src[..s].rfind('\n').map_or(0, |p| p + 1).max(lo);
        if ls < prev_end {
            return None;
        }
        let le = match src[e..hi].find('\n') {
            Some(p) => e + p + 1,
            None => hi,
        };
        while ls > prev_end {
            let pstart = src[..ls - 1].rfind('\n').map_or(0, |p| p + 1).max(lo);
            if pstart < prev_end || !is_note_line(&src[pstart..ls]) {
                break;
            }
            ls = pstart;
        }
        let sym = &v.syms[i];
        let n = counts.entry((sym.kind.clone(), sym.path.clone())).or_default();
        let key = Key { kind: sym.kind.clone(), path: sym.path.clone(), n: *n };
        *n += 1;
        let gap = if units.is_empty() { String::new() } else { src[prev_end..ls].to_string() };
        units.push(Unit { key, gap, body: src[ls..le].to_string(), sym: i, start: ls, end: le });
        prev_end = le;
    }
    let head = match units.first() {
        Some(u) => src[lo..u.start].to_string(),
        None => src[lo..hi].to_string(),
    };
    let tail = match units.last() {
        Some(u) => src[u.end..hi].to_string(),
        None => String::new(),
    };
    Some(Seg { head, units, tail })
}

// ---- edits ---------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pair {
    pub old: String,
    pub new: String,
}

fn pair(a: &str, b: &str) -> Option<Pair> {
    (a != b).then(|| Pair { old: a.into(), new: b.into() })
}

/// One change to one unit, located by key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum UnitEdit {
    Modify {
        key: Key,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gap: Option<Pair>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        body: Option<Pair>,
        /// The same change at the level of the unit's own children.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inner: Option<Box<Edits>>,
    },
    Add {
        key: Key,
        /// Placement: after this unit, else before `before`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<Key>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<Key>,
        gap: String,
        body: String,
    },
    Delete {
        key: Key,
        body: String,
    },
    /// The unit `from` now lives under `key` (body may also have changed).
    Rename {
        from: Key,
        key: Key,
        body: Pair,
    },
    /// The unit was moved: re-place it after `after`, else before `before`.
    Move {
        key: Key,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<Key>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<Key>,
    },
}

impl UnitEdit {
    pub fn key(&self) -> &Key {
        match self {
            UnitEdit::Modify { key, .. }
            | UnitEdit::Add { key, .. }
            | UnitEdit::Delete { key, .. }
            | UnitEdit::Rename { key, .. }
            | UnitEdit::Move { key, .. } => key,
        }
    }
}

/// Bare name of a qualified symbol path (`A::b` / `A.b` -> `b`).
fn bare(path: &str) -> &str {
    let tail = path.rsplit("::").next().unwrap_or(path);
    tail.rsplit('.').next().unwrap_or(tail)
}

/// `text` with whole-word occurrences of `name` replaced by a placeholder.
fn mask_name(text: &str, name: &str) -> String {
    if name.is_empty() {
        return text.to_string();
    }
    let b = text.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if text[i..].starts_with(name) && (i == 0 || !word(b[i - 1])) && (i + name.len() >= b.len() || !word(b[i + name.len()])) {
            out.push('\u{1}');
            i += name.len();
        } else {
            let c = text[i..].chars().next().unwrap();
            out.push(c);
            i += c.len_utf8();
        }
    }
    out
}

/// Whether two unit bodies are the same definition under different names.
fn same_definition(a_key: &Key, a: &str, b_key: &Key, b: &str) -> bool {
    if a_key.kind != b_key.kind {
        return false;
    }
    let (ma, mb) = (mask_name(a, bare(&a_key.path)), mask_name(b, bare(&b_key.path)));
    ma == mb || (ma.lines().count() >= 3 && hx_symbols::similarity(ma.as_bytes(), mb.as_bytes()) >= 70)
}

/// Longest common subsequence of two key sequences (indices into `a`).
fn lcs(a: &[&Key], b: &[&Key]) -> Vec<usize> {
    let (n, m) = (a.len(), b.len());
    let mut t = vec![vec![0u16; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            t[i][j] = if a[i] == b[j] { t[i + 1][j + 1] + 1 } else { t[i + 1][j].max(t[i][j + 1]) };
        }
    }
    let (mut i, mut j, mut out) = (0, 0, Vec::new());
    while i < n && j < m {
        if a[i] == b[j] {
            out.push(i);
            i += 1;
            j += 1;
        } else if t[i + 1][j] >= t[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

/// Symbol-anchored description of how a file changed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<Pair>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub units: Vec<UnitEdit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tail: Option<Pair>,
}

impl Edits {
    pub fn is_empty(&self) -> bool {
        self.head.is_none() && self.units.is_empty() && self.tail.is_none()
    }
}

fn diff_seg(a: &Version, sa: &Seg, b: &Version, sb: &Seg) -> Edits {
    let mut e = Edits { head: pair(&sa.head, &sb.head), units: Vec::new(), tail: pair(&sa.tail, &sb.tail) };
    let ia: HashMap<&Key, &Unit> = sa.units.iter().map(|u| (&u.key, u)).collect();
    let ib: HashMap<&Key, &Unit> = sb.units.iter().map(|u| (&u.key, u)).collect();
    // Renames: a unit gone from `a` and a new one in `b` with the same definition.
    let gone: Vec<&Unit> = sa.units.iter().filter(|u| !ib.contains_key(&u.key)).collect();
    let mut renamed_to: HashMap<&Key, &Unit> = HashMap::new(); // new key -> old unit
    let mut renamed_from: HashSet<&Key> = HashSet::new();
    if gone.len() * sb.units.len() <= 4000 {
        for u in sb.units.iter().filter(|u| !ia.contains_key(&u.key)) {
            if let Some(o) = gone.iter().find(|o| !renamed_from.contains(&o.key) && same_definition(&o.key, &o.body, &u.key, &u.body)) {
                renamed_from.insert(&o.key);
                renamed_to.insert(&u.key, o);
            }
        }
    }
    for u in &gone {
        if !renamed_from.contains(&u.key) {
            e.units.push(UnitEdit::Delete { key: u.key.clone(), body: u.body.clone() });
        }
    }
    for (idx, u) in sb.units.iter().enumerate() {
        if let Some(o) = renamed_to.get(&u.key) {
            e.units.push(UnitEdit::Rename { from: o.key.clone(), key: u.key.clone(), body: Pair { old: o.body.clone(), new: u.body.clone() } });
            continue;
        }
        match ia.get(&u.key) {
            Some(old) => {
                let gap = pair(&old.gap, &u.gap);
                let body = pair(&old.body, &u.body);
                if gap.is_none() && body.is_none() {
                    continue;
                }
                let inner = if body.is_some() { inner_edits(a, old, b, u).map(Box::new) } else { None };
                e.units.push(UnitEdit::Modify { key: u.key.clone(), gap, body, inner });
            }
            None => e.units.push(UnitEdit::Add {
                key: u.key.clone(),
                after: idx.checked_sub(1).map(|p| sb.units[p].key.clone()),
                before: sb.units[idx + 1..].iter().find(|x| ia.contains_key(&x.key)).map(|x| x.key.clone()),
                gap: u.gap.clone(),
                body: u.body.clone(),
            }),
        }
    }
    // Moves: units present on both sides that left the longest common order.
    let ka: Vec<&Key> = sa.units.iter().map(|u| &u.key).filter(|k| ib.contains_key(k)).collect();
    let kb: Vec<&Key> = sb.units.iter().map(|u| &u.key).filter(|k| ia.contains_key(k)).collect();
    if ka != kb && ka.len() <= 2000 {
        let keep: HashSet<&Key> = lcs(&ka, &kb).into_iter().map(|i| ka[i]).collect();
        // Anchors are keys the base has, so moves can run before other edits.
        let anchor = |x: &Unit| -> Option<Key> {
            if ia.contains_key(&x.key) {
                Some(x.key.clone())
            } else {
                renamed_to.get(&x.key).map(|o| o.key.clone())
            }
        };
        for (idx, u) in sb.units.iter().enumerate() {
            if ia.contains_key(&u.key) && !keep.contains(&u.key) {
                let after = sb.units[..idx].iter().rev().find_map(anchor);
                let before = sb.units[idx + 1..].iter().find_map(anchor);
                e.units.push(UnitEdit::Move { key: u.key.clone(), after, before });
            }
        }
    }
    e
}

fn inner_edits(a: &Version, ua: &Unit, b: &Version, ub: &Unit) -> Option<Edits> {
    let sa = segment(a, ua.start, ua.end, Some(ua.sym))?;
    let sb = segment(b, ub.start, ub.end, Some(ub.sym))?;
    if sa.units.is_empty() || sb.units.is_empty() {
        return None;
    }
    Some(diff_seg(a, &sa, b, &sb))
}

/// Symbol-anchored edits from `old` to `new`; None when the language is
/// unsupported or the file can't be cut into definitions.
pub fn diff_text(path: &str, old: &str, new: &str) -> Option<Edits> {
    let a = version(path, old)?;
    let b = version(path, new)?;
    let sa = segment(&a, 0, old.len(), None)?;
    let sb = segment(&b, 0, new.len(), None)?;
    // Text with no definitions at all is better served by diff3.
    if (sa.units.is_empty() && !old.trim().is_empty()) || (sb.units.is_empty() && !new.trim().is_empty()) {
        return None;
    }
    Some(diff_seg(&a, &sa, &b, &sb))
}

// ---- apply ------------------------------------------------------------------------

fn merge_piece(old: &str, cur: &str, new: &str, at: &str, conflicts: &mut Vec<Conflict>) -> String {
    if cur == old {
        return new.to_string();
    }
    if cur == new || old == new {
        return cur.to_string();
    }
    let (t, n) = diff3(old, cur, new, &format!(" ({at})"));
    if n > 0 {
        conflicts.push(Conflict { at: at.to_string(), kind: ConflictKind::BothModified });
    }
    t
}

/// Merge three versions of one definition whose name may differ between
/// them: names are masked out so a rename never collides with a body edit.
fn merge_renamed(old: &str, ko: &Key, cur: &str, kc: &Key, new: &str, kn: &Key, conflicts: &mut Vec<Conflict>) -> String {
    let name = if kc != ko { kc } else { kn };
    let (mo, mc, mn) = (mask_name(old, bare(&ko.path)), mask_name(cur, bare(&kc.path)), mask_name(new, bare(&kn.path)));
    if !old.contains('\u{1}') && !cur.contains('\u{1}') && !new.contains('\u{1}') {
        let mut c = Vec::new();
        let t = merge_piece(&mo, &mc, &mn, &name.path, &mut c);
        if c.is_empty() {
            return t.replace('\u{1}', bare(&name.path));
        }
    }
    merge_piece(old, cur, new, &name.path, conflicts)
}

fn marked(label: &str, ours: &str, base: &str, theirs: &str) -> String {
    let mut s = String::new();
    markers(&mut s, &format!(" ({label})"), ours, base, theirs);
    s
}

struct Out {
    key: Option<Key>,
    gap: String,
    body: String,
    /// Index into the segment's units while the body is still the original.
    orig: Option<usize>,
}

fn apply_seg(o: &Version, so: &Seg, edits: &Edits, conflicts: &mut Vec<Conflict>) -> String {
    let head = match &edits.head {
        Some(p) => merge_piece(&p.old, &so.head, &p.new, "head", conflicts),
        None => so.head.clone(),
    };
    let tail = match &edits.tail {
        Some(p) => merge_piece(&p.old, &so.tail, &p.new, "tail", conflicts),
        None => so.tail.clone(),
    };
    let mut units: Vec<Out> =
        so.units.iter().enumerate().map(|(i, u)| Out { key: Some(u.key.clone()), gap: u.gap.clone(), body: u.body.clone(), orig: Some(i) }).collect();
    let pos = |units: &[Out], k: &Key| units.iter().position(|u| u.key.as_ref() == Some(k));

    let moves = edits.units.iter().filter(|e| matches!(e, UnitEdit::Move { .. }));
    let rest = edits.units.iter().filter(|e| !matches!(e, UnitEdit::Move { .. }));
    for ed in moves.chain(rest) {
        match ed {
            UnitEdit::Delete { key, body } => {
                if let Some(p) = pos(&units, key) {
                    if units[p].body == *body {
                        units.remove(p);
                    } else {
                        conflicts.push(Conflict { at: key.path.clone(), kind: ConflictKind::DeletedModified });
                        units[p].body = marked(&key.path, &units[p].body, body, "");
                        units[p].orig = None;
                    }
                }
            }
            UnitEdit::Modify { key, gap, body, inner } => match pos(&units, key).or_else(|| {
                // Renamed on this side: find it by its definition.
                body.as_ref().and_then(|b| {
                    units.iter().position(|u| u.key.as_ref().is_some_and(|k| k != key && same_definition(key, &b.old, k, &u.body)))
                })
            }) {
                None => {
                    if let Some(b) = body {
                        conflicts.push(Conflict { at: key.path.clone(), kind: ConflictKind::ModifiedDeleted });
                        units.push(Out { key: None, gap: "\n".into(), body: marked(&key.path, "", &b.old, &b.new), orig: None });
                    }
                }
                Some(p) => {
                    if let Some(g) = gap {
                        units[p].gap = merge_piece(&g.old, &units[p].gap, &g.new, &key.path, conflicts);
                    }
                    let here = units[p].key.clone().unwrap_or_else(|| key.clone());
                    if let (Some(b), true) = (body, here != *key) {
                        let cur = units[p].body.clone();
                        units[p].body = merge_renamed(&b.old, key, &cur, &here, &b.new, key, conflicts);
                        units[p].orig = None;
                    } else if let Some(b) = body {
                        let cur = units[p].body.clone();
                        units[p].body = if cur == b.old {
                            b.new.clone()
                        } else if cur == b.new {
                            cur
                        } else {
                            let nested = match (inner, units[p].orig) {
                                (Some(ie), Some(i)) => {
                                    let u = &so.units[i];
                                    let mut c = Vec::new();
                                    apply_range(o, u.start, u.end, Some(u.sym), ie, &mut c).map(|t| (t, c))
                                }
                                _ => None,
                            };
                            match nested {
                                Some((t, c)) => {
                                    conflicts.extend(c);
                                    t
                                }
                                None => merge_piece(&b.old, &cur, &b.new, &key.path, conflicts),
                            }
                        };
                        units[p].orig = None;
                    }
                }
            },
            UnitEdit::Rename { from, key, body } => match (pos(&units, from), pos(&units, key)) {
                (Some(p), None) => {
                    let cur = units[p].body.clone();
                    units[p].body = merge_renamed(&body.old, from, &cur, from, &body.new, key, conflicts);
                    units[p].key = Some(key.clone());
                    units[p].orig = None;
                }
                (_, Some(q)) => {
                    // Already renamed here (both sides did it, or a re-apply).
                    if units[q].body != body.new && !same_definition(key, &units[q].body, key, &body.new) {
                        conflicts.push(Conflict { at: key.path.clone(), kind: ConflictKind::BothAdded });
                        units[q].body = marked(&key.path, &units[q].body, "", &body.new);
                        units[q].orig = None;
                    }
                }
                (None, None) => {
                    // Deleted here, or renamed to something else.
                    let other = units.iter().position(|u| u.key.as_ref().is_some_and(|k| same_definition(from, &body.old, k, &u.body)));
                    match other {
                        Some(p) => {
                            let k = units[p].key.clone().unwrap();
                            conflicts.push(Conflict { at: format!("{} ({} vs {})", from.path, k.path, key.path), kind: ConflictKind::BothModified });
                            units[p].body = marked(&from.path, &units[p].body, &body.old, &body.new);
                            units[p].orig = None;
                        }
                        None => {
                            conflicts.push(Conflict { at: from.path.clone(), kind: ConflictKind::ModifiedDeleted });
                            units.push(Out { key: None, gap: "\n".into(), body: marked(&key.path, "", &body.old, &body.new), orig: None });
                        }
                    }
                }
            },
            UnitEdit::Move { key, after, before } => {
                if let Some(p) = pos(&units, key) {
                    let mut u = units.remove(p);
                    // Gaps travel with their unit, but the first unit has none.
                    if p == 0 && !units.is_empty() {
                        u.gap = std::mem::take(&mut units[0].gap);
                    }
                    let at = after
                        .as_ref()
                        .and_then(|k| pos(&units, k))
                        .map(|q| q + 1)
                        .or_else(|| before.as_ref().and_then(|k| pos(&units, k)))
                        .unwrap_or(if after.is_none() { 0 } else { units.len() });
                    if at == 0 {
                        if !units.is_empty() && units[0].gap.is_empty() {
                            units[0].gap = std::mem::take(&mut u.gap);
                        }
                        u.gap.clear();
                    } else if u.gap.is_empty() {
                        u.gap = "\n".into();
                    }
                    units.insert(at, u);
                }
            }
            UnitEdit::Add { key, after, before, gap, body } => match pos(&units, key) {
                Some(p) => {
                    if units[p].body != *body {
                        conflicts.push(Conflict { at: key.path.clone(), kind: ConflictKind::BothAdded });
                        units[p].body = marked(&key.path, &units[p].body, "", body);
                        units[p].orig = None;
                    }
                }
                None => {
                    let at = after
                        .as_ref()
                        .and_then(|k| pos(&units, k))
                        .map(|p| p + 1)
                        .or_else(|| before.as_ref().and_then(|k| pos(&units, k)))
                        .unwrap_or(if after.is_none() { 0 } else { units.len() });
                    // A unit that was first on its side has no gap of its own.
                    let gap = if gap.is_empty() && at > 0 {
                        units.get(at).or(units.get(at - 1)).map(|u| u.gap.clone()).unwrap_or_default()
                    } else {
                        gap.clone()
                    };
                    units.insert(at, Out { key: Some(key.clone()), gap, body: body.clone(), orig: None });
                }
            },
        }
    }
    let mut s = head;
    for u in &units {
        s.push_str(&u.gap);
        s.push_str(&u.body);
    }
    s.push_str(&tail);
    s
}

fn apply_range(o: &Version, lo: usize, hi: usize, parent: Option<usize>, edits: &Edits, conflicts: &mut Vec<Conflict>) -> Option<String> {
    let so = segment(o, lo, hi, parent)?;
    if parent.is_some() && so.units.is_empty() {
        return None;
    }
    Some(apply_seg(o, &so, edits, conflicts))
}

#[derive(Debug, Clone, Serialize)]
pub struct TextMerge {
    pub text: String,
    pub conflicts: Vec<Conflict>,
    /// Whether the symbol-structured path produced the result.
    pub structured: bool,
}

/// Replay symbol edits onto `cur`. None when `cur` can't be segmented.
pub fn apply_text(path: &str, cur: &str, edits: &Edits) -> Option<TextMerge> {
    let o = version(path, cur)?;
    let mut conflicts = Vec::new();
    let text = apply_range(&o, 0, cur.len(), None, edits, &mut conflicts)?;
    Some(TextMerge { text, conflicts, structured: true })
}

fn parses(path: &str, s: &str) -> Option<bool> {
    hx_symbols::syntax_ok(path, s.as_bytes())
}

/// Three-way merge of text files.
pub fn merge_text(path: &str, base: &str, ours: &str, theirs: &str) -> TextMerge {
    let plain = |text: &str| TextMerge { text: text.to_string(), conflicts: Vec::new(), structured: false };
    if ours == theirs || base == theirs {
        return plain(ours);
    }
    if base == ours {
        return plain(theirs);
    }
    let lines = || {
        let (text, n) = diff3(base, ours, theirs, "");
        let conflicts = if n > 0 { vec![Conflict { at: "file".into(), kind: ConflictKind::BothModified }] } else { Vec::new() };
        TextMerge { text, conflicts, structured: false }
    };
    let Some(m) = diff_text(path, base, theirs).and_then(|e| apply_text(path, ours, &e)) else { return lines() };
    // Safety net: a clean structured merge must still parse if both inputs did.
    if m.conflicts.is_empty() && parses(path, ours) == Some(true) && parses(path, theirs) == Some(true) && parses(path, &m.text) == Some(false) {
        let l = lines();
        if l.conflicts.is_empty() && parses(path, &l.text) != Some(false) {
            return l;
        }
        return TextMerge { text: m.text, conflicts: vec![Conflict { at: "file".into(), kind: ConflictKind::Syntax }], structured: true };
    }
    m
}

/// Result of merging one file's three versions (None = absent / deleted).
#[derive(Debug, Clone)]
pub struct FileMerge {
    pub content: Option<Vec<u8>>,
    pub conflicts: Vec<Conflict>,
    pub structured: bool,
}

fn text(b: &[u8]) -> Option<&str> {
    if b.contains(&0) { None } else { std::str::from_utf8(b).ok() }
}

/// Three-way merge of one file. Deletion against modification keeps the
/// modified content (so nothing is lost) and reports a conflict.
pub fn merge_file(path: &str, base: Option<&[u8]>, ours: Option<&[u8]>, theirs: Option<&[u8]>) -> FileMerge {
    let take = |c: Option<&[u8]>| FileMerge { content: c.map(<[u8]>::to_vec), conflicts: Vec::new(), structured: false };
    if ours == theirs || base == theirs {
        return take(ours);
    }
    if base == ours {
        return take(theirs);
    }
    let file = |kind| vec![Conflict { at: "file".into(), kind }];
    match (ours, theirs) {
        (Some(o), Some(t)) => match (text(base.unwrap_or(b"")), text(o), text(t)) {
            (Some(b), Some(o), Some(t)) => {
                let m = merge_text(path, b, o, t);
                FileMerge { content: Some(m.text.into_bytes()), conflicts: m.conflicts, structured: m.structured }
            }
            _ => FileMerge { content: Some(o.to_vec()), conflicts: file(ConflictKind::Binary), structured: false },
        },
        (None, Some(t)) => FileMerge { content: Some(t.to_vec()), conflicts: file(ConflictKind::ModifiedDeleted), structured: false },
        (Some(o), None) => FileMerge { content: Some(o.to_vec()), conflicts: file(ConflictKind::DeletedModified), structured: false },
        (None, None) => take(None),
    }
}

/// Whether text still contains conflict markers.
pub fn has_markers(s: &[u8]) -> bool {
    let s = String::from_utf8_lossy(s);
    s.lines().any(|l| l.starts_with("<<<<<<< ")) && s.lines().any(|l| l.starts_with(">>>>>>> "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean(path: &str, base: &str, ours: &str, theirs: &str) -> String {
        let m = merge_text(path, base, ours, theirs);
        assert!(m.conflicts.is_empty(), "unexpected conflicts {:?}\n{}", m.conflicts, m.text);
        m.text
    }

    #[test]
    fn diff3_lines() {
        let (t, n) = diff3("a\nb\nc\nd\ne\n", "A\nb\nc\nd\ne\n", "a\nb\nc\nd\nE\n", "");
        assert_eq!((t.as_str(), n), ("A\nb\nc\nd\nE\n", 0));
        let (t, n) = diff3("a\nb\nc\n", "a\nX\nc\n", "a\nY\nc\n", "");
        assert_eq!(n, 1);
        assert!(t.contains("<<<<<<< ours\nX\n||||||| base\nb\n=======\nY\n>>>>>>> theirs\n"), "{t}");
        let (t, n) = diff3("a\n", "a\nsame\n", "a\nsame\n", "");
        assert_eq!((t.as_str(), n), ("a\nsame\n", 0));
    }

    const BASE: &str = "use std::fmt;\n\n/// One.\nfn one() -> u8 {\n    1\n}\n\nfn two() -> u8 {\n    2\n}\n";

    #[test]
    fn both_append_functions() {
        let ours = format!("{BASE}\nfn three() -> u8 {{\n    3\n}}\n");
        let theirs = format!("{BASE}\n/// Four.\nfn four() -> u8 {{\n    4\n}}\n");
        let m = clean("a.rs", BASE, &ours, &theirs);
        assert!(m.contains("fn three()") && m.contains("/// Four.\nfn four()"), "{m}");
        assert_eq!(hx_symbols::syntax_ok("a.rs", m.as_bytes()), Some(true));
        // Line diff3 alone would conflict here.
        assert!(diff3(BASE, &ours, &theirs, "").1 > 0);
    }

    #[test]
    fn neighbouring_functions_edited() {
        let ours = BASE.replace("    1\n", "    10\n");
        let theirs = BASE.replace("fn two() -> u8 {\n    2", "fn two() -> u8 {\n    20");
        let m = clean("a.rs", BASE, &ours, &theirs);
        assert!(m.contains("    10\n") && m.contains("    20\n"), "{m}");
    }

    #[test]
    fn methods_appended_inside_impl_and_class() {
        let base = "struct P;\n\nimpl P {\n    fn a(&self) {}\n}\n";
        let ours = "struct P;\n\nimpl P {\n    fn a(&self) {}\n\n    fn b(&self) {}\n}\n";
        let theirs = "struct P;\n\nimpl P {\n    fn a(&self) {}\n\n    fn c(&self) {}\n}\n";
        let m = clean("p.rs", base, ours, theirs);
        assert!(m.contains("fn b(&self)") && m.contains("fn c(&self)") && m.matches('}').count() == 4, "{m}");

        let base = "class P:\n    def a(self):\n        return 1\n";
        let ours = "class P:\n    def a(self):\n        return 1\n\n    def b(self):\n        return 2\n";
        let theirs = "class P:\n    def a(self):\n        return 1\n\n    def c(self):\n        return 3\n";
        let m = clean("p.py", base, ours, theirs);
        assert!(m.contains("def b") && m.contains("def c"), "{m}");
        assert_eq!(hx_symbols::syntax_ok("p.py", m.as_bytes()), Some(true));
    }

    #[test]
    fn same_function_far_apart_lines_merge() {
        let base = "fn f() {\n    let a = 1;\n    let b = 2;\n    let c = 3;\n    let d = 4;\n}\n";
        let ours = base.replace("a = 1", "a = 10");
        let theirs = base.replace("d = 4", "d = 40");
        let m = clean("f.rs", base, &ours, &theirs);
        assert!(m.contains("a = 10") && m.contains("d = 40"));
    }

    #[test]
    fn real_conflicts_are_named() {
        let ours = BASE.replace("    2\n", "    22\n");
        let theirs = BASE.replace("    2\n", "    23\n");
        let m = merge_text("a.rs", BASE, &ours, &theirs);
        assert_eq!(m.conflicts, vec![Conflict { at: "two".into(), kind: ConflictKind::BothModified }]);
        assert!(m.text.contains("<<<<<<< ours (two)"), "{}", m.text);
        assert!(has_markers(m.text.as_bytes()));

        let ours = BASE.replace("    1\n", "    11\n");
        let theirs = BASE.replace("/// One.\nfn one() -> u8 {\n    1\n}\n\n", "");
        let m = merge_text("a.rs", BASE, &ours, &theirs);
        assert_eq!(m.conflicts[0].kind, ConflictKind::DeletedModified, "{}", m.text);
    }

    #[test]
    fn edits_survive_unrelated_changes_elsewhere() {
        // A patch made against BASE still applies after ours moved things around.
        let edits = diff_text("a.rs", BASE, &BASE.replace("    2\n", "    2 + 0\n")).unwrap();
        let moved = "use std::fmt;\nuse std::io;\n\nfn two() -> u8 {\n    2\n}\n\nfn zero() {}\n\n/// One.\nfn one() -> u8 {\n    1\n}\n";
        let m = apply_text("a.rs", moved, &edits).unwrap();
        assert!(m.conflicts.is_empty());
        assert_eq!(m.text, moved.replace("    2\n", "    2 + 0\n"));
        let json = serde_json::to_string(&edits).unwrap();
        assert_eq!(serde_json::from_str::<Edits>(&json).unwrap(), edits);
    }

    #[test]
    fn c_and_typescript() {
        let base = "#include <stdio.h>

static int a(void) {
    return 1;
}

int main(void) {
    return a();
}
";
        let ours = base.replace("    return 1;", "    return 2;");
        let theirs = format!("{base}
/* helper */
int b(int x) {{
    return x;
}}
");
        let m = clean("m.c", base, &ours, &theirs);
        assert!(m.contains("return 2;") && m.contains("/* helper */
int b"), "{m}");
        assert_eq!(hx_symbols::syntax_ok("m.c", m.as_bytes()), Some(true));

        let base = "export class S {
  a(): number {
    return 1;
  }
}
";
        let ours = "export class S {
  a(): number {
    return 1;
  }

  b(): number {
    return 2;
  }
}
";
        let theirs = "export class S {
  /** c */
  c(): number {
    return 3;
  }

  a(): number {
    return 1;
  }
}
";
        let m = clean("s.ts", base, ours, theirs);
        assert!(m.contains("b(): number") && m.contains("/** c */
  c(): number"), "{m}");
        assert_eq!(hx_symbols::syntax_ok("s.ts", m.as_bytes()), Some(true), "{m}");
    }

    #[test]
    fn real_sources_round_trip() {
        let files: &[(&str, &str)] = &[
            ("merge.rs", include_str!("merge.rs")),
            ("lane.rs", include_str!("lane.rs")),
            ("lang.rs", include_str!("../../hx-symbols/src/lang.rs")),
            ("App.tsx", include_str!("../../../studio/src/App.tsx")),
            ("api.ts", include_str!("../../../studio/src/api.ts")),
        ];
        for (name, src) in files {
            let src = src.replace("\r\n", "\n");
            let e = diff_text(name, &src, &src).unwrap_or_else(|| panic!("{name}: could not segment"));
            assert!(e.is_empty(), "{name}: self-diff not empty");
            // Edit the middle unit and append a new one; diff + apply must reproduce it.
            let lines: Vec<&str> = src.lines().collect();
            let mid = lines.len() / 2;
            let mut new = lines[..mid].join("\n");
            new.push_str("\n// touched\n");
            new.push_str(&lines[mid..].join("\n"));
            new.push_str("\n\nfunction extra() {}\n");
            let new = if name.ends_with(".rs") { new.replace("function extra() {}", "fn extra() {}") } else { new };
            let e = diff_text(name, &src, &new).unwrap();
            let m = apply_text(name, &src, &e).unwrap();
            assert!(m.conflicts.is_empty(), "{name}: {:?}", m.conflicts);
            assert_eq!(m.text, new, "{name}: round trip differs");
        }
    }

    #[test]
    fn rename_on_one_side_edit_on_the_other() {
        let base = "fn parse(x: u8) -> u8 {\n    let y = x + 1;\n    y * 2\n}\n\nfn other() {}\n";
        let renamed = "fn parse_all(x: u8) -> u8 {\n    let y = x + 1;\n    y * 2\n}\n\nfn other() {}\n";
        let edited = "fn parse(x: u8) -> u8 {\n    let y = x + 10;\n    y * 2\n}\n\nfn other() {}\n";
        let want = "fn parse_all(x: u8) -> u8 {\n    let y = x + 10;\n    y * 2\n}\n\nfn other() {}\n";
        // theirs renames, ours edits
        let m = merge_text("x.rs", base, edited, renamed);
        assert!(m.conflicts.is_empty(), "{:?}", m.conflicts);
        assert_eq!(m.text, want);
        // ours renames, theirs edits
        let m = merge_text("x.rs", base, renamed, edited);
        assert!(m.conflicts.is_empty(), "{:?}", m.conflicts);
        assert_eq!(m.text, want);
        // the rename is a single edit, not delete + add
        let e = diff_text("x.rs", base, renamed).unwrap();
        assert!(matches!(e.units.as_slice(), [UnitEdit::Rename { .. }]), "{e:?}");
    }

    #[test]
    fn reorder_on_one_side_is_kept() {
        let base = "fn a() {\n    1;\n}\n\nfn b() {\n    2;\n}\n\nfn c() {\n    3;\n}\n";
        let moved = "fn c() {\n    3;\n}\n\nfn a() {\n    1;\n}\n\nfn b() {\n    2;\n}\n";
        let edited = "fn a() {\n    1;\n}\n\nfn b() {\n    22;\n}\n\nfn c() {\n    3;\n}\n";
        let want = "fn c() {\n    3;\n}\n\nfn a() {\n    1;\n}\n\nfn b() {\n    22;\n}\n";
        let m = merge_text("x.rs", base, edited, moved);
        assert!(m.conflicts.is_empty(), "{:?}", m.conflicts);
        assert_eq!(m.text, want);
        let m = merge_text("x.rs", base, moved, edited);
        assert_eq!(m.text, want);
    }

    #[test]
    fn rename_against_delete_conflicts() {
        let base = "fn parse(x: u8) -> u8 {\n    let y = x + 1;\n    y * 2\n}\n\nfn other() {}\n";
        let renamed = "fn parse_all(x: u8) -> u8 {\n    let y = x + 1;\n    y * 2\n}\n\nfn other() {}\n";
        let deleted = "fn other() {}\n";
        let m = merge_text("x.rs", base, deleted, renamed);
        assert_eq!(m.conflicts.len(), 1, "{:?}", m.conflicts);
        assert_eq!(m.conflicts[0].kind, ConflictKind::ModifiedDeleted);
    }

    #[test]
    fn unsupported_files_use_diff3() {
        let m = merge_text("notes.txt", "a\nb\nc\nd\n", "A\nb\nc\nd\n", "a\nb\nc\nD\n");
        assert!(!m.structured && m.conflicts.is_empty());
        assert_eq!(m.text, "A\nb\nc\nD\n");
        let f = merge_file("x.bin", Some(b"\0a"), Some(b"\0b"), Some(b"\0c"));
        assert_eq!(f.conflicts[0].kind, ConflictKind::Binary);
    }
}

/// Conflicts in one file.
#[derive(Debug, Clone, Serialize)]
pub struct FileConflict {
    pub path: String,
    pub conflicts: Vec<Conflict>,
}
