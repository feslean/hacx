//! Build profiles and conditional regions.
//!
//! A profile (from `hacx.builds.toml` at the repository root) names the macros,
//! features and cfg flags of one build. Each source file is then cut into the
//! regions guarded by `#if`-family directives (C, C++, C#, Objective-C) or by
//! `#[cfg(...)]` attributes (Rust, on items and statements; `cfg_attr` gives
//! "soft" regions whose code is always compiled) or by Go build constraints
//! (`//go:build`, `// +build`, `_GOOS_GOARCH.go` file names), and each
//! region is evaluated against the profile: active, inactive, or unknown when
//! the profile does not say. Macros defined in `#include "..."` headers of the
//! working copy count. CMake presets (`CMakePresets.json`) become profiles
//! named `cmake:<preset>`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use hx_core::Repo;
use serde::{Deserialize, Serialize};

pub const FILE: &str = "hacx.builds.toml";

/// One build configuration.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    #[serde(skip_deserializing)]
    pub name: String,
    pub description: Option<String>,
    /// Preprocessor macros, `NAME = "value"` (use `""` or `"1"` for flags).
    pub defines: BTreeMap<String, String>,
    /// Macros known to be undefined in this build.
    pub undefines: Vec<String>,
    /// Treat every macro not listed in `defines` as undefined (as the compiler
    /// would). Off by default: unlisted macros make a region unknown.
    pub strict: bool,
    /// Rust features enabled (`feature = "x"`); unlisted features are off.
    pub features: Vec<String>,
    /// Rust cfg flags: `unix`, `test`, `target_os = "linux"`, ...
    pub cfg: Vec<String>,
    /// A `compile_commands.json` whose per-file `-D`/`-U` flags are added.
    pub compile_commands: Option<String>,
    /// Patch stacks verified against this profile carry its name.
    pub verify: Option<String>,
    /// Go build tags, GOOS and GOARCH in effect (`linux`, `amd64`, `cgo`,
    /// custom tags). Empty: Go constraints are unknown.
    pub tags: Vec<String>,
}

#[derive(Deserialize, Default)]
struct BuildsFile {
    #[serde(default)]
    profile: BTreeMap<String, Profile>,
}

/// Parse the profiles file text.
pub fn parse(text: &str) -> Result<Vec<Profile>> {
    let file: BuildsFile = toml::from_str(text).context("parsing hacx.builds.toml")?;
    Ok(file
        .profile
        .into_iter()
        .map(|(name, mut p)| {
            p.name = name;
            p
        })
        .collect())
}

/// The profiles defined in the working copy: `hacx.builds.toml`, then CMake
/// presets (as `cmake:<name>`).
pub fn load(repo: &Repo) -> Result<Vec<Profile>> {
    let path = repo.root().join(FILE);
    let mut out = match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    for p in cmake_presets(repo.root()) {
        if !out.iter().any(|q| q.name == p.name) {
            out.push(p);
        }
    }
    Ok(out)
}

/// Configure presets of `CMakePresets.json` / `CMakeUserPresets.json`: each
/// reads its build directory's compile_commands.json, and the build type
/// decides `NDEBUG`.
pub fn cmake_presets(root: &Path) -> Vec<Profile> {
    use serde_json::Value;
    let mut presets: Vec<Value> = Vec::new();
    for f in ["CMakePresets.json", "CMakeUserPresets.json"] {
        if let Ok(t) = std::fs::read_to_string(root.join(f))
            && let Ok(v) = serde_json::from_str::<Value>(&t)
            && let Some(a) = v.get("configurePresets").and_then(Value::as_array)
        {
            presets.extend(a.iter().cloned());
        }
    }
    let by_name: HashMap<String, &Value> =
        presets.iter().filter_map(|p| Some((p.get("name")?.as_str()?.to_string(), p))).collect();
    // The preset and its ancestors, nearest first.
    fn chain<'a>(p: &'a Value, by_name: &HashMap<String, &'a Value>, out: &mut Vec<&'a Value>) {
        if out.len() > 16 || out.iter().any(|q| std::ptr::eq(*q, p)) {
            return;
        }
        out.push(p);
        let parents: Vec<&str> = match p.get("inherits") {
            Some(Value::String(s)) => vec![s.as_str()],
            Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        for n in parents {
            if let Some(q) = by_name.get(n) {
                chain(q, by_name, out);
            }
        }
    }
    let mut out = Vec::new();
    for p in &presets {
        let Some(name) = p.get("name").and_then(Value::as_str) else { continue };
        if p.get("hidden").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let mut lineage = Vec::new();
        chain(p, &by_name, &mut lineage);
        let field = |k: &str| lineage.iter().find_map(|q| q.get(k).and_then(Value::as_str).map(str::to_string));
        let mut cache: BTreeMap<String, String> = BTreeMap::new();
        for q in lineage.iter().rev() {
            if let Some(m) = q.get("cacheVariables").and_then(Value::as_object) {
                for (k, v) in m {
                    let v = match v {
                        Value::Object(o) => o.get("value").map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string())),
                        Value::String(s) => Some(s.clone()),
                        Value::Bool(b) => Some(if *b { "ON".into() } else { "OFF".into() }),
                        other => Some(other.to_string()),
                    };
                    if let Some(v) = v {
                        cache.insert(k.clone(), v);
                    }
                }
            }
        }
        let mut prof = Profile {
            name: format!("cmake:{name}"),
            description: Some(field("displayName").unwrap_or_else(|| format!("CMake preset {name}"))),
            ..Profile::default()
        };
        if let Some(dir) = field("binaryDir") {
            let dir = dir.replace("${sourceDir}/", "").replace("${sourceDir}", "").replace("${presetName}", name);
            prof.compile_commands = Some(format!("{}/compile_commands.json", dir.trim_end_matches('/')));
        }
        match cache.get("CMAKE_BUILD_TYPE").map(String::as_str) {
            Some("Release" | "RelWithDebInfo" | "MinSizeRel") => {
                prof.defines.insert("NDEBUG".into(), "1".into());
            }
            Some("Debug") => prof.undefines.push("NDEBUG".into()),
            _ => {}
        }
        out.push(prof);
    }
    out
}

pub fn find(repo: &Repo, name: &str) -> Result<Profile> {
    let all = load(repo)?;
    let names: Vec<String> = all.iter().map(|p| p.name.clone()).collect();
    all.into_iter().find(|p| p.name == name).with_context(|| {
        if names.is_empty() {
            format!("no build profiles: create {FILE} with [profile.{name}]")
        } else {
            format!("no profile {name:?} (have: {})", names.join(", "))
        }
    })
}

/// Macro environment for one file: profile defines, compile_commands flags.
#[derive(Debug, Clone, Default)]
pub struct Env {
    defines: HashMap<String, String>,
    undefined: BTreeSet<String>,
    strict: bool,
    features: BTreeSet<String>,
    cfg_flags: BTreeSet<String>,
    cfg_pairs: BTreeSet<(String, String)>,
    cfg_known_keys: BTreeSet<String>,
    /// Go build tags; None when the profile names none.
    go_tags: Option<BTreeSet<String>>,
    /// Working-copy root for resolving `#include "..."`.
    root: Option<PathBuf>,
    /// Headers already read (include guards, cycles).
    seen: BTreeSet<String>,
}

const WELL_KNOWN_CFG: &[&str] = &[
    "unix",
    "windows",
    "test",
    "debug_assertions",
    "miri",
    "doc",
    "target_os",
    "target_family",
    "target_arch",
    "target_env",
    "target_vendor",
    "target_pointer_width",
    "target_endian",
    "panic",
];

impl Env {
    pub fn new(profile: &Profile) -> Env {
        let mut env = Env {
            defines: profile.defines.clone().into_iter().collect(),
            undefined: profile.undefines.iter().cloned().collect(),
            strict: profile.strict,
            features: profile.features.iter().cloned().collect(),
            go_tags: (!profile.tags.is_empty()).then(|| profile.tags.iter().cloned().collect()),
            ..Env::default()
        };
        for entry in &profile.cfg {
            match entry.split_once('=') {
                Some((k, v)) => {
                    let (k, v) = (k.trim().to_string(), v.trim().trim_matches('"').to_string());
                    env.cfg_known_keys.insert(k.clone());
                    env.cfg_pairs.insert((k, v));
                }
                None => {
                    env.cfg_flags.insert(entry.trim().to_string());
                }
            }
        }
        if !profile.cfg.is_empty() {
            env.cfg_known_keys.extend(WELL_KNOWN_CFG.iter().map(|s| s.to_string()));
        }
        env
    }

    /// The environment for `path`, adding its compile_commands flags.
    pub fn for_file(repo: &Repo, profile: &Profile, path: &str) -> Env {
        let mut env = Env::new(profile);
        env.root = Some(repo.root().to_path_buf());
        if let Some(cc) = &profile.compile_commands
            && let Some(flags) = compile_flags(&repo.root().join(cc), repo.root(), path)
        {
            for (name, value) in flags {
                match value {
                    Some(v) => {
                        env.undefined.remove(&name);
                        env.defines.insert(name, v);
                    }
                    None => {
                        env.defines.remove(&name);
                        env.undefined.insert(name);
                    }
                }
            }
        }
        env
    }

    fn define(&mut self, name: &str, value: &str) {
        self.undefined.remove(name);
        self.defines.insert(name.to_string(), value.to_string());
    }

    fn undef(&mut self, name: &str) {
        self.defines.remove(name);
        self.undefined.insert(name.to_string());
    }

    /// Some(true) defined, Some(false) undefined, None unknown.
    fn is_defined(&self, name: &str) -> Option<bool> {
        if self.defines.contains_key(name) {
            Some(true)
        } else if self.undefined.contains(name) || self.strict {
            Some(false)
        } else {
            None
        }
    }
}

/// `-D`/`-U` flags of `path` from a compile_commands.json (None if absent).
fn compile_flags(cc: &Path, root: &Path, path: &str) -> Option<Vec<(String, Option<String>)>> {
    let text = std::fs::read_to_string(cc).ok()?;
    let entries: Vec<serde_json::Value> = serde_json::from_str(&text).ok()?;
    let want = path.replace('\\', "/");
    for e in entries {
        let dir = e.get("directory").and_then(|d| d.as_str()).unwrap_or("");
        let file = e.get("file").and_then(|f| f.as_str())?;
        let full = Path::new(dir).join(file);
        let rel = full
            .strip_prefix(root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| file.replace('\\', "/"));
        if rel != want && !rel.ends_with(&format!("/{want}")) {
            continue;
        }
        let args: Vec<String> = match e.get("arguments").and_then(|a| a.as_array()) {
            Some(a) => a.iter().filter_map(|s| s.as_str().map(String::from)).collect(),
            None => e
                .get("command")
                .and_then(|c| c.as_str())
                .unwrap_or("")
                .split_whitespace()
                .map(String::from)
                .collect(),
        };
        let mut out = Vec::new();
        let mut it = args.iter();
        while let Some(a) = it.next() {
            let (flag, rest) = if let Some(r) = a.strip_prefix("-D").or_else(|| a.strip_prefix("/D")) {
                ('D', r)
            } else if let Some(r) = a.strip_prefix("-U").or_else(|| a.strip_prefix("/U")) {
                ('U', r)
            } else {
                continue;
            };
            let body = if rest.is_empty() { it.next().map(String::as_str).unwrap_or("") } else { rest };
            if flag == 'D' {
                let (n, v) = body.split_once('=').unwrap_or((body, "1"));
                out.push((n.to_string(), Some(v.to_string())));
            } else {
                out.push((body.to_string(), None));
            }
        }
        return Some(out);
    }
    None
}

/// A span of lines guarded by one condition.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Region {
    /// First and last guarded line, 1-based inclusive (the directive lines
    /// themselves are not included for the preprocessor; for Rust the region
    /// covers the attribute and the item).
    pub start: usize,
    pub end: usize,
    /// true active, false compiled out, None unknown in this profile.
    pub active: Option<bool>,
    /// The condition as written, e.g. `#ifdef DEBUG` or `#[cfg(test)]`.
    pub cond: String,
    /// Macro or cfg names the condition reads.
    pub names: Vec<String>,
    /// Line of the directive or attribute.
    pub line: usize,
    /// Nesting depth (0 = top level).
    pub depth: usize,
    /// The code is compiled either way; only an attribute is conditional
    /// (`cfg_attr`). Never counts as compiled out.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub soft: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Dialect {
    Preprocessor,
    RustCfg,
    GoBuild,
}

pub fn dialect(path: &str) -> Option<Dialect> {
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase())?;
    match ext.as_str() {
        "c" | "h" | "cc" | "cpp" | "cxx" | "c++" | "hpp" | "hh" | "hxx" | "h++" | "inl" | "ipp" | "m" | "mm"
        | "cs" | "cu" | "cuh" => Some(Dialect::Preprocessor),
        "rs" => Some(Dialect::RustCfg),
        "go" => Some(Dialect::GoBuild),
        _ => None,
    }
}

/// Conditional regions of a file under `env` (empty for other languages).
pub fn regions(path: &str, src: &str, env: &Env) -> Vec<Region> {
    match dialect(path) {
        Some(Dialect::Preprocessor) => preprocessor(path, src, env.clone()),
        Some(Dialect::RustCfg) => rust_cfg(src, env),
        Some(Dialect::GoBuild) => go_build(path, src, env),
        None => Vec::new(),
    }
}

/// Lines (1-based) compiled out by at least one inactive region.
pub fn inactive_lines(regions: &[Region]) -> BTreeSet<usize> {
    let mut out = BTreeSet::new();
    for r in regions.iter().filter(|r| r.active == Some(false) && !r.soft) {
        out.extend(r.start..=r.end);
    }
    out
}

// ---------------------------------------------------------------------------
// Three-valued logic.

fn and3(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

fn not3(a: Option<bool>) -> Option<bool> {
    a.map(|v| !v)
}

// ---------------------------------------------------------------------------
// C preprocessor.

struct Frame {
    /// Activity of the enclosing context.
    outer: Option<bool>,
    /// Whether an earlier branch was taken (three-valued).
    taken: Option<bool>,
    /// Index in `out` of the region currently open for this frame.
    open: Option<usize>,
    /// Text of the `#if` for labelling `#else` branches.
    head: String,
    guard: Option<String>,
}

fn preprocessor(path: &str, src: &str, mut env: Env) -> Vec<Region> {
    preprocess(path, src, &mut env)
}

/// `a/b/../c.h` -> `a/c.h`; None when it climbs out of the root.
fn normalize(p: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for c in p.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            c => parts.push(c),
        }
    }
    Some(parts.join("/"))
}

/// Macros a quoted `#include` defines (read from the working copy, next to
/// the including file first, then from the root).
fn include_defines(from: &str, name: &str, env: &mut Env) {
    let Some(root) = env.root.clone() else { return };
    if env.seen.len() >= 64 {
        return;
    }
    let dir = from.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let cands = [if dir.is_empty() { name.to_string() } else { format!("{dir}/{name}") }, name.to_string()];
    for c in cands {
        let Some(c) = normalize(&c) else { continue };
        if env.seen.contains(&c) {
            return;
        }
        if let Ok(text) = std::fs::read_to_string(root.join(&c)) {
            env.seen.insert(c.clone());
            preprocess(&c, &text, env);
            return;
        }
    }
}

fn preprocess(path: &str, src: &str, env: &mut Env) -> Vec<Region> {
    // Join continuation lines but keep 1-based numbering of the first line.
    let raw: Vec<&str> = src.lines().collect();
    let mut logical: Vec<(usize, usize, String)> = Vec::new(); // (first, last, text)
    let mut i = 0;
    while i < raw.len() {
        let first = i;
        let mut text = raw[i].trim_end().to_string();
        while text.ends_with('\\') && i + 1 < raw.len() {
            text.pop();
            i += 1;
            text.push(' ');
            text.push_str(raw[i].trim_end());
        }
        logical.push((first + 1, i + 1, text));
        i += 1;
    }

    let mut out: Vec<Region> = Vec::new();
    let mut stack: Vec<Frame> = Vec::new();
    let active_now = |stack: &[Frame], out: &[Region]| -> Option<bool> {
        match stack.last() {
            None => Some(true),
            Some(f) => match f.open {
                Some(ix) => out[ix].active,
                None => Some(false),
            },
        }
    };

    let close = |out: &mut Vec<Region>, frame: &Frame, before: usize| {
        if let Some(ix) = frame.open {
            out[ix].end = before.saturating_sub(1).max(out[ix].start.saturating_sub(1));
        }
    };

    for (k, (first, last, text)) in logical.iter().enumerate() {
        let t = text.trim_start();
        let Some(rest) = t.strip_prefix('#') else { continue };
        let rest = strip_comments(rest.trim_start());
        let (word, arg) = split_word(&rest);
        match word {
            "if" | "ifdef" | "ifndef" => {
                let outer = active_now(&stack, &out);
                let (cond, names, guard) = match word {
                    "ifdef" => {
                        let n = first_ident(arg);
                        (env.is_defined(&n), vec![n], None)
                    }
                    "ifndef" => {
                        let n = first_ident(arg);
                        // Include guard: `#ifndef X` followed by `#define X`.
                        let next = logical.get(k + 1).map(|l| l.2.trim().to_string()).unwrap_or_default();
                        let is_guard = next
                            .strip_prefix('#')
                            .map(|r| {
                                let (w, a) = split_word(r.trim_start());
                                w == "define" && first_ident(a) == n
                            })
                            .unwrap_or(false);
                        let c = if is_guard && env.is_defined(&n).is_none() {
                            Some(true)
                        } else {
                            not3(env.is_defined(&n))
                        };
                        (c, vec![n.clone()], is_guard.then_some(n))
                    }
                    _ => {
                        let names = expr_names(arg);
                        (eval_expr(arg, env), names, None)
                    }
                };
                let label = format!("#{word} {}", arg.trim());
                let ix = out.len();
                out.push(Region {
                    start: last + 1,
                    end: last + 1,
                    active: and3(outer, cond),
                    cond: label.clone(),
                    names,
                    line: *first,
                    depth: stack.len(),
                    soft: false,
                });
                stack.push(Frame { outer, taken: cond, open: Some(ix), head: label, guard });
            }
            "elif" | "elifdef" | "elifndef" | "else" => {
                let Some(frame) = stack.last_mut() else { continue };
                close(&mut out, frame, *first);
                let (cond, names) = match word {
                    "else" => (Some(true), Vec::new()),
                    "elifdef" => {
                        let n = first_ident(arg);
                        (env.is_defined(&n), vec![n])
                    }
                    "elifndef" => {
                        let n = first_ident(arg);
                        (not3(env.is_defined(&n)), vec![n])
                    }
                    _ => (eval_expr(arg, env), expr_names(arg)),
                };
                let branch = and3(not3(frame.taken), cond);
                frame.taken = match (frame.taken, cond) {
                    (Some(true), _) | (_, Some(true)) => Some(true),
                    (Some(false), Some(false)) => Some(false),
                    _ => None,
                };
                let label = if word == "else" {
                    format!("#else (of {})", frame.head)
                } else {
                    format!("#{word} {}", arg.trim())
                };
                let ix = out.len();
                let depth = stack.len() - 1;
                let frame = stack.last_mut().unwrap();
                out.push(Region {
                    start: last + 1,
                    end: last + 1,
                    active: and3(frame.outer, branch),
                    cond: label,
                    names,
                    line: *first,
                    depth,
                    soft: false,
                });
                frame.open = Some(ix);
            }
            "endif" => {
                if let Some(frame) = stack.pop() {
                    close(&mut out, &frame, *first);
                    if frame.guard.is_some()
                        && let Some(ix) = frame.open
                    {
                        // Keep the guard visible but never dim it.
                        out[ix].active = Some(true);
                    }
                }
            }
            "define" if active_now(&stack, &out) == Some(true) => {
                let name = first_ident(arg);
                if !name.is_empty() && !arg.trim_start()[name.len()..].starts_with('(') {
                    let value = arg.trim_start()[name.len()..].trim();
                    env.define(&name, if value.is_empty() { "1" } else { value });
                }
            }
            "undef" if active_now(&stack, &out) == Some(true) => {
                let name = first_ident(arg);
                env.undef(&name);
            }
            "include" if active_now(&stack, &out) == Some(true) => {
                if let Some(name) = arg.trim().strip_prefix('"').and_then(|r| r.split('"').next()) {
                    include_defines(path, name, env);
                }
            }
            _ => {}
        }
    }
    // Unterminated conditionals run to end of file.
    let n = raw.len();
    for frame in stack.iter().rev() {
        if let Some(ix) = frame.open {
            out[ix].end = n;
        }
    }
    out.retain(|r| r.end >= r.start);
    out
}

fn split_word(s: &str) -> (&str, &str) {
    let end = s.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(s.len());
    (&s[..end], &s[end..])
}

fn first_ident(s: &str) -> String {
    split_word(s.trim_start()).0.to_string()
}

fn strip_comments(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("/*") {
        out.push_str(&rest[..i]);
        match rest[i..].find("*/") {
            Some(j) => rest = &rest[i + j + 2..],
            None => return out,
        }
        out.push(' ');
    }
    out.push_str(rest);
    match out.find("//") {
        Some(i) => out[..i].to_string(),
        None => out,
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(i64),
    Ident(String),
    Op(&'static str),
    Unknown,
}

const OPS: &[&str] = &[
    "<<", ">>", "<=", ">=", "==", "!=", "&&", "||", "(", ")", "!", "~", "-", "+", "*", "/", "%", "<", ">", "&", "^",
    "|", "?", ":", ",",
];

fn lex(s: &str) -> Vec<Tok> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    'outer: while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c.is_ascii_digit() {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'\'') {
                i += 1;
            }
            let lit: String = s[start..i].chars().filter(|&c| c != '\'').collect();
            let lit = lit.trim_end_matches(['u', 'U', 'l', 'L']);
            let v = if let Some(h) = lit.strip_prefix("0x").or_else(|| lit.strip_prefix("0X")) {
                i64::from_str_radix(h, 16).ok()
            } else if let Some(bin) = lit.strip_prefix("0b").or_else(|| lit.strip_prefix("0B")) {
                i64::from_str_radix(bin, 2).ok()
            } else if lit.len() > 1 && lit.starts_with('0') {
                i64::from_str_radix(&lit[1..], 8).ok()
            } else {
                lit.parse().ok()
            };
            out.push(v.map(Tok::Num).unwrap_or(Tok::Unknown));
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push(Tok::Ident(s[start..i].to_string()));
            continue;
        }
        if c == b'\'' {
            // Character literal.
            let start = i;
            i += 1;
            while i < b.len() && b[i] != b'\'' {
                if b[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            i += 1;
            let body = s.get(start + 1..i.saturating_sub(1)).unwrap_or("");
            out.push(if body.len() == 1 { Tok::Num(body.as_bytes()[0] as i64) } else { Tok::Unknown });
            continue;
        }
        for op in OPS {
            if s[i..].starts_with(op) {
                out.push(Tok::Op(op));
                i += op.len();
                continue 'outer;
            }
        }
        out.push(Tok::Unknown);
        i += 1;
    }
    out
}

fn expr_names(s: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for t in lex(s) {
        if let Tok::Ident(n) = t
            && n != "defined"
            && n != "__has_include"
            && !names.contains(&n)
        {
            names.push(n);
        }
    }
    names
}

/// Evaluate a `#if` expression: Some(truth) or None when it depends on
/// macros the profile does not know.
pub fn eval_expr(s: &str, env: &Env) -> Option<bool> {
    let toks = lex(s);
    let mut p = Parser { toks: &toks, pos: 0, env, depth: 0 };
    let v = p.ternary()?;
    if p.pos != toks.len() {
        return None;
    }
    v.map(|v| v != 0)
}

/// Value: Ok(Some(v)) known, Ok(None) unknown; Err (as None) on parse error.
type Val = Option<i64>;

struct Parser<'a> {
    toks: &'a [Tok],
    pos: usize,
    env: &'a Env,
    depth: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn eat(&mut self, op: &str) -> bool {
        if matches!(self.peek(), Some(Tok::Op(o)) if *o == op) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    // Each level returns Option<Val>: None = syntax error.
    fn ternary(&mut self) -> Option<Val> {
        let c = self.binary(0)?;
        if self.eat("?") {
            let a = self.ternary()?;
            if !self.eat(":") {
                return None;
            }
            let b = self.ternary()?;
            return Some(match c {
                Some(c) if c != 0 => a,
                Some(_) => b,
                None if a == b => a,
                None => None,
            });
        }
        Some(c)
    }

    fn binary(&mut self, min: u8) -> Option<Val> {
        let mut lhs = self.unary()?;
        while let Some(Tok::Op(op)) = self.peek() {
            let op = *op;
            let prec = match op {
                "||" => 1,
                "&&" => 2,
                "|" => 3,
                "^" => 4,
                "&" => 5,
                "==" | "!=" => 6,
                "<" | ">" | "<=" | ">=" => 7,
                "<<" | ">>" => 8,
                "+" | "-" => 9,
                "*" | "/" | "%" => 10,
                _ => break,
            };
            if prec <= min {
                break;
            }
            self.pos += 1;
            let rhs = self.binary(prec)?;
            lhs = match op {
                "||" => match (lhs, rhs) {
                    (Some(a), _) if a != 0 => Some(1),
                    (_, Some(b)) if b != 0 => Some(1),
                    (Some(_), Some(_)) => Some(0),
                    _ => None,
                },
                "&&" => match (lhs, rhs) {
                    (Some(0), _) | (_, Some(0)) => Some(0),
                    (Some(_), Some(_)) => Some(1),
                    _ => None,
                },
                _ => match (lhs, rhs) {
                    (Some(a), Some(b)) => Some(match op {
                        "|" => a | b,
                        "^" => a ^ b,
                        "&" => a & b,
                        "==" => (a == b) as i64,
                        "!=" => (a != b) as i64,
                        "<" => (a < b) as i64,
                        ">" => (a > b) as i64,
                        "<=" => (a <= b) as i64,
                        ">=" => (a >= b) as i64,
                        "<<" => a.checked_shl(b as u32).unwrap_or(0),
                        ">>" => a.checked_shr(b as u32).unwrap_or(0),
                        "+" => a.wrapping_add(b),
                        "-" => a.wrapping_sub(b),
                        "*" => a.wrapping_mul(b),
                        "/" => a.checked_div(b)?,
                        "%" => a.checked_rem(b)?,
                        _ => unreachable!(),
                    }),
                    _ => None,
                },
            };
        }
        Some(lhs)
    }

    fn unary(&mut self) -> Option<Val> {
        if self.eat("!") {
            return Some(self.unary()?.map(|v| (v == 0) as i64));
        }
        if self.eat("~") {
            return Some(self.unary()?.map(|v| !v));
        }
        if self.eat("-") {
            return Some(self.unary()?.map(|v| v.wrapping_neg()));
        }
        if self.eat("+") {
            return self.unary();
        }
        self.primary()
    }

    fn primary(&mut self) -> Option<Val> {
        let tok = self.peek()?.clone();
        self.pos += 1;
        match tok {
            Tok::Num(n) => Some(Some(n)),
            Tok::Unknown => Some(None),
            Tok::Op("(") => {
                let v = self.ternary()?;
                self.eat(")").then_some(v)
            }
            Tok::Ident(name) if name == "defined" => {
                let paren = self.eat("(");
                let Some(Tok::Ident(n)) = self.peek().cloned() else { return None };
                self.pos += 1;
                if paren && !self.eat(")") {
                    return None;
                }
                Some(self.env.is_defined(&n).map(|d| d as i64))
            }
            Tok::Ident(name) => {
                // Function-like macro call or __has_include(...): unknown.
                if self.eat("(") {
                    let mut depth = 1;
                    while depth > 0 {
                        match self.peek()? {
                            Tok::Op("(") => depth += 1,
                            Tok::Op(")") => depth -= 1,
                            _ => {}
                        }
                        self.pos += 1;
                    }
                    return Some(None);
                }
                match name.as_str() {
                    "true" => return Some(Some(1)),
                    "false" => return Some(Some(0)),
                    _ => {}
                }
                match self.env.defines.get(&name) {
                    Some(value) if self.depth < 8 => {
                        let toks = lex(value);
                        if toks.is_empty() {
                            // Defined as nothing: C# style flag, truthy.
                            return Some(Some(1));
                        }
                        let mut sub = Parser { toks: &toks, pos: 0, env: self.env, depth: self.depth + 1 };
                        let v = sub.ternary();
                        Some(match v {
                            Some(v) if sub.pos == toks.len() => v,
                            _ => None,
                        })
                    }
                    Some(_) => Some(None),
                    None => match self.env.is_defined(&name) {
                        Some(false) => Some(Some(0)),
                        _ => Some(None),
                    },
                }
            }
            Tok::Op(_) => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Rust #[cfg(...)].

#[derive(Debug, Clone)]
enum Cfg {
    Name(String),
    Pair(String, String),
    All(Vec<Cfg>),
    Any(Vec<Cfg>),
    Not(Box<Cfg>),
}

fn parse_cfg(s: &str) -> Option<Cfg> {
    fn ws(s: &str, i: &mut usize) {
        while *i < s.len() && s.as_bytes()[*i].is_ascii_whitespace() {
            *i += 1;
        }
    }
    fn item(s: &str, i: &mut usize) -> Option<Cfg> {
        ws(s, i);
        let start = *i;
        while *i < s.len() && (s.as_bytes()[*i].is_ascii_alphanumeric() || s.as_bytes()[*i] == b'_') {
            *i += 1;
        }
        let name = s[start..*i].to_string();
        if name.is_empty() {
            return None;
        }
        ws(s, i);
        if s[*i..].starts_with('=') {
            *i += 1;
            ws(s, i);
            if !s[*i..].starts_with('"') {
                return None;
            }
            let end = s[*i + 1..].find('"')? + *i + 1;
            let value = s[*i + 1..end].to_string();
            *i = end + 1;
            return Some(Cfg::Pair(name, value));
        }
        if s[*i..].starts_with('(') {
            *i += 1;
            let mut list = Vec::new();
            loop {
                ws(s, i);
                if s[*i..].starts_with(')') {
                    *i += 1;
                    break;
                }
                list.push(item(s, i)?);
                ws(s, i);
                if s[*i..].starts_with(',') {
                    *i += 1;
                }
            }
            return match name.as_str() {
                "all" => Some(Cfg::All(list)),
                "any" => Some(Cfg::Any(list)),
                "not" if list.len() == 1 => Some(Cfg::Not(Box::new(list.pop()?))),
                _ => None,
            };
        }
        Some(Cfg::Name(name))
    }
    let mut i = 0;
    let c = item(s, &mut i)?;
    ws(s, &mut i);
    (i == s.len()).then_some(c)
}

fn cfg_names(c: &Cfg, out: &mut Vec<String>) {
    match c {
        Cfg::Name(n) => out.push(n.clone()),
        Cfg::Pair(k, v) => out.push(format!("{k}=\"{v}\"")),
        Cfg::All(l) | Cfg::Any(l) => l.iter().for_each(|c| cfg_names(c, out)),
        Cfg::Not(c) => cfg_names(c, out),
    }
}

fn eval_cfg(c: &Cfg, env: &Env) -> Option<bool> {
    match c {
        Cfg::Name(n) => {
            if env.cfg_flags.contains(n) {
                Some(true)
            } else if env.cfg_known_keys.contains(n) {
                Some(false)
            } else {
                None
            }
        }
        Cfg::Pair(k, v) if k == "feature" => Some(env.features.contains(v)),
        Cfg::Pair(k, v) => {
            if env.cfg_pairs.contains(&(k.clone(), v.clone())) {
                Some(true)
            } else if env.cfg_known_keys.contains(k) {
                Some(false)
            } else {
                None
            }
        }
        Cfg::All(l) => {
            let mut acc = Some(true);
            for c in l {
                acc = and3(acc, eval_cfg(c, env));
            }
            acc
        }
        Cfg::Any(l) => {
            // any(x, y) = not(all(not x, not y))
            let mut acc = Some(true);
            for c in l {
                acc = and3(acc, not3(eval_cfg(c, env)));
            }
            not3(acc)
        }
        Cfg::Not(c) => not3(eval_cfg(c, env)),
    }
}

/// Byte offsets of line starts.
fn line_starts(src: &str) -> Vec<usize> {
    std::iter::once(0).chain(src.match_indices('\n').map(|(i, _)| i + 1)).collect()
}

fn line_of(starts: &[usize], off: usize) -> usize {
    match starts.binary_search(&off) {
        Ok(i) => i + 1,
        Err(i) => i,
    }
}

/// Scan Rust source skipping comments, strings and char literals. Calls `f`
/// with each significant byte offset and byte.
fn rust_scan(src: &str, mut f: impl FnMut(usize, u8) -> bool) {
    let b = src.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if c == b'/' && b.get(i + 1) == Some(&b'*') {
            let mut depth = 1;
            i += 2;
            while i < b.len() && depth > 0 {
                if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 1;
                } else if b[i] == b'*' && b.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 1;
                }
                i += 1;
            }
            continue;
        }
        if c == b'r' && (b.get(i + 1) == Some(&b'"') || b.get(i + 1) == Some(&b'#'))
            && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_'))
        {
            let mut j = i + 1;
            let mut hashes = 0;
            while b.get(j) == Some(&b'#') {
                hashes += 1;
                j += 1;
            }
            if b.get(j) == Some(&b'"') {
                let close: Vec<u8> = std::iter::once(b'"').chain(std::iter::repeat_n(b'#', hashes)).collect();
                j += 1;
                while j < b.len() && !b[j..].starts_with(&close) {
                    j += 1;
                }
                i = j + close.len();
                continue;
            }
        }
        if c == b'"' {
            i += 1;
            while i < b.len() && b[i] != b'"' {
                if b[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            i += 1;
            continue;
        }
        if c == b'\'' {
            // Char literal ('x', '\n', '\u{..}') vs lifetime ('a).
            if b.get(i + 1) == Some(&b'\\') {
                let mut j = i + 2;
                while j < b.len() && b[j] != b'\'' && j < i + 12 {
                    j += 1;
                }
                i = j + 1;
                continue;
            }
            let ch_len = src[i + 1..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
            if b.get(i + 1 + ch_len) == Some(&b'\'') {
                i += 2 + ch_len;
                continue;
            }
        }
        if !f(i, c) {
            return;
        }
        i += 1;
    }
}

fn rust_cfg(src: &str, env: &Env) -> Vec<Region> {
    let starts = line_starts(src);
    // Collect significant bytes once (positions outside comments/strings).
    let mut sig: Vec<(usize, u8)> = Vec::new();
    rust_scan(src, |i, c| {
        sig.push((i, c));
        true
    });
    let mut out = Vec::new();
    let mut k = 0;
    while k < sig.len() {
        let (pos, c) = sig[k];
        // `#[cfg(` (outer attribute). Inner `#![cfg]` applies to the whole file.
        if c != b'#' {
            k += 1;
            continue;
        }
        let inner = src[pos + 1..].starts_with('!');
        let after = pos + 1 + inner as usize;
        let rest = src[after..].trim_start();
        if !rest.starts_with('[') {
            k += 1;
            continue;
        }
        let body_start = src.len() - rest.len() + 1;
        let body = src[body_start..].trim_start();
        let attr = body.starts_with("cfg_attr") && body[8..].trim_start().starts_with('(');
        let plain = body.starts_with("cfg") && body[3..].trim_start().starts_with('(');
        if !(attr || plain) {
            k += 1;
            continue;
        }
        // Find the closing `]` of the attribute.
        let mut depth = 0i32;
        let mut attr_end = None;
        let mut kk = k;
        while kk < sig.len() {
            let (p, ch) = sig[kk];
            if p >= body_start {
                match ch {
                    b'[' | b'(' => depth += 1,
                    b')' => depth -= 1,
                    b']' if depth == 0 => {
                        attr_end = Some((kk, p));
                        break;
                    }
                    b']' => depth -= 1,
                    _ => {}
                }
            }
            kk += 1;
        }
        let Some((end_k, end_pos)) = attr_end else { break };
        let attr_text = &src[pos..=end_pos];
        let inside = src[body_start..end_pos].trim();
        let pred_text = inside[if attr { 8 } else { 3 }..].trim_start();
        let pred_text = pred_text.strip_prefix('(').and_then(|p| p.strip_suffix(')')).unwrap_or("");
        let mut soft = false;
        let (pred, active) = if attr {
            // cfg_attr(pred, attrs...): a nested cfg(c) compiles the item out
            // when pred holds and c does not; other attributes are soft.
            let parts = split_top(pred_text);
            let pred = parts.first().and_then(|p| parse_cfg(p));
            let when = pred.as_ref().and_then(|p| eval_cfg(p, env));
            let inner = parts[1..].iter().find_map(|a| a.trim().strip_prefix("cfg").and_then(|r| r.trim_start().strip_prefix('(')).and_then(|r| r.strip_suffix(')')).and_then(parse_cfg));
            match (pred, inner) {
                (Some(p), Some(c)) => {
                    let active = not3(and3(eval_cfg(&p, env), not3(eval_cfg(&c, env))));
                    (Some(Cfg::All(vec![p, c])), active)
                }
                (p, _) => {
                    soft = true;
                    (p, when)
                }
            }
        } else {
            let pred = parse_cfg(pred_text);
            let active = pred.as_ref().and_then(|p| eval_cfg(p, env));
            (pred, active)
        };
        let mut names = Vec::new();
        if let Some(p) = &pred {
            cfg_names(p, &mut names);
        }
        let line = line_of(&starts, pos);
        let end_line = if inner {
            starts.len()
        } else {
            // The item ends at the first `;` at depth 0 or at the `}` closing
            // its first top-level brace. Later attributes are part of it.
            let mut depth = 0i32;
            let mut angle = 0i32;
            let mut end = None;
            for &(p, ch) in &sig[end_k + 1..] {
                match ch {
                    b'<' if depth == 0 => angle += 1,
                    b'>' if depth == 0 && !matches!(src.as_bytes()[p - 1], b'-' | b'=') => {
                        angle = (angle - 1).max(0)
                    }
                    b'{' | b'(' | b'[' => depth += 1,
                    b'}' | b')' | b']' => {
                        depth -= 1;
                        if depth == 0 && ch == b'}' {
                            end = Some(p);
                            break;
                        }
                        if depth < 0 {
                            end = Some(p.saturating_sub(1));
                            break;
                        }
                    }
                    b';' if depth == 0 => {
                        end = Some(p);
                        break;
                    }
                    b',' if depth == 0 && angle == 0 => {
                        end = Some(p);
                        break;
                    }
                    _ => {}
                }
            }
            line_of(&starts, end.unwrap_or(src.len().saturating_sub(1)))
        };
        out.push(Region {
            start: line,
            end: end_line.max(line),
            active,
            cond: attr_text.split_whitespace().collect::<Vec<_>>().join(" "),
            names,
            line,
            depth: 0,
            soft,
        });
        k = end_k + 1;
    }
    // Nesting depth: count enclosing regions.
    let spans: Vec<(usize, usize)> = out.iter().map(|r| (r.start, r.end)).collect();
    for (i, r) in out.iter_mut().enumerate() {
        r.depth = spans
            .iter()
            .enumerate()
            .filter(|&(j, &(s, e))| j != i && s <= r.start && e >= r.end && (s, e) != (r.start, r.end))
            .count();
    }
    out
}

/// Split at top-level commas (outside parentheses and strings).
fn split_top(s: &str) -> Vec<&str> {
    let (mut out, mut depth, mut start, mut quoted) = (Vec::new(), 0i32, 0, false);
    for (i, c) in s.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '(' if !quoted => depth += 1,
            ')' if !quoted => depth -= 1,
            ',' if !quoted && depth == 0 => {
                out.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    if !s[start..].trim().is_empty() {
        out.push(s[start..].trim());
    }
    out
}

// ---------------------------------------------------------------------------
// Go build constraints.

const GOOS: &[&str] = &[
    "aix", "android", "darwin", "dragonfly", "freebsd", "hurd", "illumos", "ios", "js", "linux", "nacl", "netbsd", "openbsd",
    "plan9", "solaris", "wasip1", "windows", "zos",
];
const GOARCH: &[&str] = &[
    "386", "amd64", "amd64p32", "arm", "armbe", "arm64", "arm64be", "loong64", "mips", "mipsle", "mips64", "mips64le",
    "mips64p32", "mips64p32le", "ppc", "ppc64", "ppc64le", "riscv", "riscv64", "s390", "s390x", "sparc", "sparc64", "wasm",
];
const UNIX_GOOS: &[&str] =
    &["aix", "android", "darwin", "dragonfly", "freebsd", "hurd", "illumos", "ios", "linux", "netbsd", "openbsd", "solaris"];

/// `//go:build` expression: `&&`, `||`, `!`, parentheses, tags.
fn parse_go(s: &str) -> Option<Cfg> {
    let mut toks: Vec<String> = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if s[i..].starts_with("&&") || s[i..].starts_with("||") {
            toks.push(s[i..i + 2].to_string());
            i += 2;
        } else if matches!(c, b'!' | b'(' | b')') {
            toks.push((c as char).to_string());
            i += 1;
        } else if c.is_ascii_alphanumeric() || c == b'_' || c == b'.' {
            let st = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'.') {
                i += 1;
            }
            toks.push(s[st..i].to_string());
        } else {
            return None;
        }
    }
    fn or(t: &[String], i: &mut usize) -> Option<Cfg> {
        let mut l = vec![and(t, i)?];
        while t.get(*i).is_some_and(|x| x == "||") {
            *i += 1;
            l.push(and(t, i)?);
        }
        Some(if l.len() == 1 { l.pop()? } else { Cfg::Any(l) })
    }
    fn and(t: &[String], i: &mut usize) -> Option<Cfg> {
        let mut l = vec![unary(t, i)?];
        while t.get(*i).is_some_and(|x| x == "&&") {
            *i += 1;
            l.push(unary(t, i)?);
        }
        Some(if l.len() == 1 { l.pop()? } else { Cfg::All(l) })
    }
    fn unary(t: &[String], i: &mut usize) -> Option<Cfg> {
        let x = t.get(*i)?;
        *i += 1;
        match x.as_str() {
            "!" => Some(Cfg::Not(Box::new(unary(t, i)?))),
            "(" => {
                let e = or(t, i)?;
                (t.get(*i)? == ")").then_some(())?;
                *i += 1;
                Some(e)
            }
            "&&" | "||" | ")" => None,
            name => Some(Cfg::Name(name.to_string())),
        }
    }
    let mut i = 0;
    let e = or(&toks, &mut i)?;
    (i == toks.len()).then_some(e)
}

/// Legacy `// +build a,b c` lines: space = or, comma = and; lines and.
fn parse_plus_build(lines: &[&str]) -> Option<Cfg> {
    let mut all = Vec::new();
    for l in lines {
        let mut any = Vec::new();
        for opt in l.split_whitespace() {
            let terms: Vec<Cfg> = opt
                .split(',')
                .map(|t| match t.strip_prefix('!') {
                    Some(n) => Cfg::Not(Box::new(Cfg::Name(n.to_string()))),
                    None => Cfg::Name(t.to_string()),
                })
                .collect();
            any.push(Cfg::All(terms));
        }
        all.push(Cfg::Any(any));
    }
    (!all.is_empty()).then_some(Cfg::All(all))
}

fn eval_go(c: &Cfg, env: &Env) -> Option<bool> {
    let tags = env.go_tags.as_ref()?;
    fn ev(c: &Cfg, tags: &BTreeSet<String>) -> bool {
        match c {
            Cfg::Name(n) if n == "unix" => tags.contains(n) || UNIX_GOOS.iter().any(|g| tags.contains(*g)),
            Cfg::Name(n) => tags.contains(n),
            Cfg::Pair(..) => false,
            Cfg::All(l) => l.iter().all(|c| ev(c, tags)),
            Cfg::Any(l) => l.iter().any(|c| ev(c, tags)),
            Cfg::Not(c) => !ev(c, tags),
        }
    }
    Some(ev(c, tags))
}

/// File name constraints: `x_test.go`, `x_linux.go`, `x_amd64.go`,
/// `x_linux_amd64.go`.
fn go_file_tags(path: &str) -> Vec<String> {
    let file = path.rsplit('/').next().unwrap_or(path);
    let Some(stem) = file.strip_suffix(".go") else { return Vec::new() };
    let mut out = Vec::new();
    let stem = match stem.strip_suffix("_test") {
        Some(s) => {
            out.push("test".to_string());
            s
        }
        None => stem,
    };
    let parts: Vec<&str> = stem.split('_').collect();
    let n = parts.len();
    if n >= 3 && GOOS.contains(&parts[n - 2]) && GOARCH.contains(&parts[n - 1]) {
        out.push(parts[n - 2].to_string());
        out.push(parts[n - 1].to_string());
    } else if n >= 2 && (GOOS.contains(&parts[n - 1]) || GOARCH.contains(&parts[n - 1])) {
        out.push(parts[n - 1].to_string());
    }
    out
}

fn go_build(path: &str, src: &str, env: &Env) -> Vec<Region> {
    let total = src.lines().count().max(1);
    let mut out = Vec::new();
    let mut go_line: Option<(usize, &str)> = None;
    let mut plus: Vec<(usize, &str)> = Vec::new();
    for (i, l) in src.lines().enumerate() {
        let t = l.trim();
        if t.starts_with("package ") {
            break;
        }
        if let Some(e) = t.strip_prefix("//go:build ") {
            go_line = Some((i + 1, e));
        } else if let Some(e) = t.strip_prefix("// +build ") {
            plus.push((i + 1, e));
        }
    }
    let mut push = |line: usize, cond: String, c: Option<Cfg>| {
        let mut names = Vec::new();
        if let Some(c) = &c {
            cfg_names(c, &mut names);
        }
        out.push(Region {
            start: 1,
            end: total,
            active: c.as_ref().and_then(|c| eval_go(c, env)),
            cond,
            names,
            line,
            depth: 0,
            soft: false,
        });
    };
    match go_line {
        Some((line, e)) => push(line, format!("//go:build {}", e.trim()), parse_go(e)),
        None if !plus.is_empty() => {
            let lines: Vec<&str> = plus.iter().map(|x| x.1).collect();
            push(plus[0].0, format!("// +build {}", lines.join(" / ")), parse_plus_build(&lines));
        }
        None => {}
    }
    let ft = go_file_tags(path);
    if !ft.is_empty() {
        let c = Cfg::All(ft.iter().map(|t| Cfg::Name(t.clone())).collect());
        push(1, format!("file name: {}", ft.join(" && ")), Some(c));
    }
    out
}

/// Per-file summary of a profile over a tree of files.
#[derive(Debug, Serialize)]
pub struct FileCond {
    pub path: String,
    pub regions: usize,
    pub inactive: usize,
    pub unknown: usize,
    pub inactive_lines: usize,
}

/// Macro usage across files: which macros guard how many regions.
#[derive(Debug, Serialize, Default)]
pub struct MacroUse {
    pub name: String,
    pub regions: usize,
    pub files: usize,
    /// Value in this profile: Some(value) defined, None undefined/unknown.
    pub value: Option<String>,
    pub state: &'static str,
}

pub fn macro_state(env: &Env, name: &str) -> (Option<String>, &'static str) {
    if let Some((k, v)) = name.split_once('=') {
        let v = v.trim_matches('"');
        let known = k == "feature" || env.cfg_known_keys.contains(k);
        let on = if k == "feature" {
            env.features.contains(v)
        } else {
            env.cfg_pairs.contains(&(k.to_string(), v.to_string()))
        };
        return (None, if on { "on" } else if known { "off" } else { "unknown" });
    }
    if let Some(v) = env.defines.get(name) {
        return (Some(v.clone()), "defined");
    }
    if env.cfg_flags.contains(name) {
        return (None, "on");
    }
    if env.cfg_known_keys.contains(name) {
        return (None, "off");
    }
    match env.is_defined(name) {
        Some(false) => (None, "undefined"),
        _ => (None, "unknown"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(toml: &str) -> Profile {
        parse(toml).unwrap().into_iter().next().unwrap()
    }

    #[test]
    fn parses_profiles() {
        let ps = parse(
            "[profile.debug]\ndefines = { DEBUG = \"1\" }\nfeatures = [\"serde\"]\n[profile.release]\nundefines = [\"DEBUG\"]\n",
        )
        .unwrap();
        assert_eq!(ps.len(), 2);
        assert_eq!(ps[0].name, "debug");
        assert_eq!(ps[0].defines["DEBUG"], "1");
        assert_eq!(ps[1].undefines, vec!["DEBUG"]);
    }

    #[test]
    fn expressions() {
        let p = profile(
            "[profile.x]\ndefines = { A = \"1\", B = \"0\", V = \"3\", ALIAS = \"V + 1\", EMPTY = \"\" }\nundefines = [\"U\"]\n",
        );
        let env = Env::new(&p);
        let e = |s: &str| eval_expr(s, &env);
        assert_eq!(e("A"), Some(true));
        assert_eq!(e("B"), Some(false));
        assert_eq!(e("defined(A) && !defined U"), Some(true));
        assert_eq!(e("V >= 2 && V < 4"), Some(true));
        assert_eq!(e("ALIAS == 4"), Some(true));
        assert_eq!(e("(V << 2) | 1"), Some(true));
        assert_eq!(e("0x10 == 16 && 010 == 8"), Some(true));
        assert_eq!(e("A ? V == 3 : 0"), Some(true));
        assert_eq!(e("UNKNOWN"), None);
        assert_eq!(e("B && UNKNOWN"), Some(false));
        assert_eq!(e("A || UNKNOWN"), Some(true));
        assert_eq!(e("U"), Some(false));
        assert_eq!(e("EMPTY"), Some(true));
        assert_eq!(e("FOO(1)"), None);
        assert_eq!(e("1 +"), None);
        assert_eq!(e("1 - 1 - 1 == -1"), Some(true));
        assert_eq!(e("2 * 3 + 1 == 7"), Some(true));
        let strict = Env::new(&profile("[profile.s]\nstrict = true\n"));
        assert_eq!(eval_expr("UNKNOWN", &strict), Some(false));
    }

    #[test]
    fn preprocessor_regions() {
        let src = "\
#ifndef GUARD_H
#define GUARD_H
#ifdef DEBUG
int debug = 1;
#elif LEVEL > 2
int loud = 1;
#else
int quiet = 1;
#endif
#if defined(WIN32) \\
    && 0
int never;
#endif
#define LOCAL 1
#if LOCAL
int local;
#endif
#endif
";
        let env = Env::new(&profile("[profile.r]\nundefines = [\"DEBUG\"]\ndefines = { LEVEL = \"3\" }\n"));
        let rs = regions("x.h", src, &env);
        let get = |cond: &str| rs.iter().find(|r| r.cond.starts_with(cond)).unwrap();
        assert_eq!(get("#ifndef GUARD_H").active, Some(true));
        let d = get("#ifdef DEBUG");
        assert_eq!((d.start, d.end, d.active, d.depth), (4, 4, Some(false), 1));
        assert_eq!(get("#elif LEVEL").active, Some(true));
        let e = get("#else");
        assert_eq!((e.start, e.end, e.active), (8, 8, Some(false)));
        let w = get("#if defined(WIN32)");
        assert_eq!((w.line, w.start, w.end, w.active), (10, 12, 12, Some(false)));
        assert_eq!(w.names, vec!["WIN32"]);
        assert_eq!(get("#if LOCAL").active, Some(true));
        assert_eq!(inactive_lines(&rs).into_iter().collect::<Vec<_>>(), vec![4, 8, 12]);

        // Unknown macro: nothing dimmed.
        let env = Env::new(&Profile::default());
        let rs = regions("x.c", src, &env);
        assert!(rs.iter().find(|r| r.cond == "#ifdef DEBUG").unwrap().active.is_none());
    }

    #[test]
    fn rust_cfg_regions() {
        let src = r#"use std::fmt;

#[cfg(feature = "serde")]
impl Serialize for X {
    fn f() { let s = "}"; }
}

#[cfg(all(unix, not(test)))]
fn unix_only() {}

#[cfg(windows)]
const W: u8 = b'}';

#[cfg(target_os = "macos")]
mod mac;

#[cfg(test)]
mod tests {
    #[cfg(feature = "slow")]
    #[test]
    fn slow() {}
}
"#;
        let env = Env::new(&profile(
            "[profile.linux]\nfeatures = [\"serde\"]\ncfg = [\"unix\", 'target_os = \"linux\"']\n",
        ));
        let rs = regions("lib.rs", src, &env);
        let by = |c: &str| rs.iter().find(|r| r.cond.contains(c)).unwrap();
        let s = by("serde");
        assert_eq!((s.start, s.end, s.active), (3, 6, Some(true)));
        let u = by("all(unix");
        assert_eq!((u.start, u.end, u.active), (8, 9, Some(true)));
        assert_eq!(by("windows").active, Some(false));
        assert_eq!(by("windows").end, 12);
        assert_eq!(by("macos").active, Some(false));
        let t = by("cfg(test)");
        assert_eq!((t.start, t.end, t.active), (17, 22, Some(false)));
        let slow = by("slow");
        assert_eq!((slow.start, slow.end, slow.active, slow.depth), (19, 21, Some(false), 1));

        // A profile without cfg leaves platform flags unknown, features known.
        let env = Env::new(&Profile::default());
        let rs = regions("lib.rs", src, &env);
        assert_eq!(rs.iter().find(|r| r.cond.contains("windows")).unwrap().active, None);
        assert_eq!(rs.iter().find(|r| r.cond.contains("serde")).unwrap().active, Some(false));
    }

    #[test]
    fn rust_cfg_attr_and_statements() {
        let src = r#"#[cfg_attr(test, derive(Debug))]
struct S;

#[cfg_attr(unix, cfg(test))]
fn unix_tests_only() {}

fn body() {
    #[cfg(windows)]
    let x = 1;
    #[cfg(unix)]
    {
        call();
    }
    done();
}
"#;
        let env = Env::new(&profile("[profile.l]\ncfg = [\"unix\"]\n"));
        let rs = regions("lib.rs", src, &env);
        let by = |c: &str| rs.iter().find(|r| r.cond.contains(c)).unwrap();
        let a = by("derive");
        assert!(a.soft && a.active == Some(false));
        let b = by("cfg(test))");
        assert!(!b.soft);
        assert_eq!((b.start, b.end, b.active), (4, 5, Some(false)));
        let w = by("cfg(windows)");
        assert_eq!((w.start, w.end, w.active), (8, 9, Some(false)));
        let u = by("cfg(unix)]");
        assert_eq!((u.start, u.end, u.active), (10, 13, Some(true)));
        let dim = inactive_lines(&rs);
        assert!(!dim.contains(&1) && dim.contains(&5) && dim.contains(&9) && !dim.contains(&14));
    }

    #[test]
    fn go_build_constraints() {
        let src = "//go:build linux && (amd64 || arm64) && !cgo\n\npackage x\n\nfunc F() {}\n";
        let linux = Env::new(&profile("[profile.l]\ntags = [\"linux\", \"amd64\"]\n"));
        let rs = regions("x/f.go", src, &linux);
        assert_eq!(rs.len(), 1);
        assert_eq!((rs[0].start, rs[0].end, rs[0].active), (1, 5, Some(true)));
        let cgo = Env::new(&profile("[profile.c]\ntags = [\"linux\", \"amd64\", \"cgo\"]\n"));
        assert_eq!(regions("x/f.go", src, &cgo)[0].active, Some(false));
        assert_eq!(regions("x/f.go", src, &Env::new(&Profile::default()))[0].active, None);

        let legacy = "// +build linux,386 darwin,!cgo\n\npackage x\n";
        assert_eq!(regions("x/g.go", legacy, &linux)[0].active, Some(false));
        let mac = Env::new(&profile("[profile.m]\ntags = [\"darwin\", \"arm64\"]\n"));
        assert_eq!(regions("x/g.go", legacy, &mac)[0].active, Some(true));

        let rs = regions("x/sys_windows_amd64.go", "package x\n", &linux);
        assert_eq!(rs[0].names, vec!["windows", "amd64"]);
        assert_eq!(rs[0].active, Some(false));
        assert_eq!(regions("x/sys_linux.go", "package x\n", &linux)[0].active, Some(true));
        assert_eq!(regions("x/x_test.go", "package x\n", &linux)[0].active, Some(false));
        assert!(regions("x/plain.go", "package x\n", &linux).is_empty());
        assert!(regions("x/unix.go", "//go:build unix\npackage x\n", &linux)[0].active == Some(true));
    }

    #[test]
    fn macros_from_quoted_includes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::create_dir_all(dir.path().join("include")).unwrap();
        std::fs::write(dir.path().join("src/config.h"), "#ifndef CONFIG_H\n#define CONFIG_H\n#define USE_FAST 1\n#include \"../include/more.h\"\n#endif\n").unwrap();
        std::fs::write(dir.path().join("include/more.h"), "#define LEVEL 3\n").unwrap();
        let src = "#include \"config.h\"\n#include <stdio.h>\n#if USE_FAST\nfast();\n#endif\n#if LEVEL > 2\nhigh();\n#endif\n#ifdef MISSING\nx();\n#endif\n";
        let mut env = Env::new(&Profile { strict: true, ..Profile::default() });
        env.root = Some(dir.path().to_path_buf());
        let rs = regions("src/main.c", src, &env);
        let act: Vec<_> = rs.iter().map(|r| r.active).collect();
        assert_eq!(act, vec![Some(true), Some(true), Some(false)], "{rs:?}");
    }

    #[test]
    fn cmake_presets_become_profiles() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("CMakePresets.json"),
            r#"{"version": 3, "configurePresets": [
                {"name": "base", "hidden": true, "binaryDir": "${sourceDir}/build/${presetName}"},
                {"name": "debug", "inherits": "base", "cacheVariables": {"CMAKE_BUILD_TYPE": "Debug"}},
                {"name": "release", "inherits": ["base"], "displayName": "Release", "cacheVariables": {"CMAKE_BUILD_TYPE": {"type": "STRING", "value": "Release"}}}
            ]}"#,
        )
        .unwrap();
        let ps = cmake_presets(dir.path());
        assert_eq!(ps.len(), 2);
        assert_eq!(ps[0].name, "cmake:debug");
        assert_eq!(ps[0].compile_commands.as_deref(), Some("build/debug/compile_commands.json"));
        assert_eq!(ps[0].undefines, vec!["NDEBUG"]);
        assert_eq!(ps[1].description.as_deref(), Some("Release"));
        assert_eq!(ps[1].defines.get("NDEBUG").map(String::as_str), Some("1"));
    }

    #[test]
    fn rust_cfg_on_real_source() {
        let src = include_str!("lane.rs");
        let env = Env::new(&profile("[profile.r]\ncfg = [\"unix\"]\n"));
        let rs = regions("lane.rs", src, &env);
        let t = rs.iter().find(|r| r.cond == "#[cfg(test)]").expect("tests module");
        assert_eq!(t.active, Some(false));
        assert_eq!(t.end, src.lines().count());
    }
}
