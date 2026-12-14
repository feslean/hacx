//! Symbol tier B: precise call hierarchy from a language server.
//!
//! Tier A (the graph) links calls to definitions by name. When a language
//! server is installed, `calls` asks it instead (LSP `callHierarchy`), which
//! resolves overloads, methods, traits and re-exports exactly.
//!
//! Servers: rust-analyzer, clangd, gopls, pyright, typescript-language-server,
//! jdtls, csharp-ls — found on PATH (or `~/.cargo/bin`), or set one with
//! `HX_LSP_<LANG>` (e.g. `HX_LSP_RUST="rust-analyzer"`, `HX_LSP_PYTHON=
//! "pylsp"`); `HX_LSP_<LANG>=off` disables it. The server is started for one
//! question and shut down after, so a cold index may take a while: answers
//! wait up to the given timeout for the server to finish loading.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use hx_core::{Repo, worktree};
use hx_symbols::Lang;
use serde::Serialize;
use serde_json::{Value, json};

/// Server command for a language: env override, else the usual binary.
pub fn server_for(lang: Lang) -> Option<(String, Vec<String>)> {
    let key = format!("HX_LSP_{}", format!("{lang:?}").to_ascii_uppercase());
    if let Ok(v) = std::env::var(&key) {
        let v = v.trim();
        if v.is_empty() || v == "off" {
            return None;
        }
        let mut parts = v.split_whitespace().map(str::to_string);
        let cmd = parts.next()?;
        return Some((cmd, parts.collect()));
    }
    let (bin, args): (&str, &[&str]) = match lang {
        Lang::Rust => ("rust-analyzer", &[]),
        Lang::C | Lang::Cpp => ("clangd", &[]),
        Lang::Go => ("gopls", &[]),
        Lang::Python => ("pyright-langserver", &["--stdio"]),
        Lang::TypeScript | Lang::Tsx | Lang::JavaScript => ("typescript-language-server", &["--stdio"]),
        Lang::Java => ("jdtls", &[]),
        Lang::CSharp => ("csharp-ls", &[]),
        _ => return None,
    };
    let path = find_exe(bin)?;
    Some((path.to_string_lossy().into_owned(), args.iter().map(|s| s.to_string()).collect()))
}

fn find_exe(bin: &str) -> Option<PathBuf> {
    let exts: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat", ""] } else { &[""] };
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        dirs.push(PathBuf::from(home).join(".cargo").join("bin"));
    }
    for d in dirs {
        for e in exts {
            let p = d.join(format!("{bin}{e}"));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn language_id(lang: Lang) -> &'static str {
    match lang {
        Lang::Rust => "rust",
        Lang::C => "c",
        Lang::Cpp => "cpp",
        Lang::Go => "go",
        Lang::Python => "python",
        Lang::TypeScript => "typescript",
        Lang::Tsx => "typescriptreact",
        Lang::JavaScript => "javascript",
        Lang::Java => "java",
        Lang::CSharp => "csharp",
        _ => "plaintext",
    }
}

pub fn path_to_uri(p: &Path) -> String {
    let s = crate::display_path(p.to_path_buf()).to_string_lossy().replace('\\', "/");
    let mut out = String::from(if s.starts_with('/') { "file://" } else { "file:///" });
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~:".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let mut bytes = Vec::new();
    let b = rest.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            bytes.push(v);
            i += 3;
            continue;
        }
        bytes.push(b[i]);
        i += 1;
    }
    let s = String::from_utf8(bytes).ok()?;
    // file:///C:/x -> C:/x on Windows
    let s = if s.len() > 2 && s.as_bytes()[0] == b'/' && s.as_bytes()[2] == b':' { s[1..].to_string() } else { s };
    Some(PathBuf::from(s))
}

/// A running language server.
pub struct Server {
    child: Child,
    stdin: ChildStdin,
    rx: mpsc::Receiver<Value>,
    next: i64,
    pub name: String,
}

impl Server {
    pub fn start(root: &Path, lang: Lang) -> Result<Server> {
        let (cmd, args) = server_for(lang).ok_or_else(|| anyhow!("no language server for {lang:?} (set HX_LSP_{})", format!("{lang:?}").to_ascii_uppercase()))?;
        let mut child = Command::new(&cmd)
            .args(&args)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("starting {cmd}"))?;
        let stdin = child.stdin.take().context("server stdin")?;
        let stdout = child.stdout.take().context("server stdout")?;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut r = BufReader::new(stdout);
            loop {
                let mut len = None;
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let l = line.trim_end();
                    if l.is_empty() {
                        break;
                    }
                    if let Some(v) = l.strip_prefix("Content-Length:") {
                        len = v.trim().parse::<usize>().ok();
                    }
                }
                let Some(n) = len else { continue };
                let mut buf = vec![0; n];
                if r.read_exact(&mut buf).is_err() {
                    return;
                }
                if let Ok(v) = serde_json::from_slice::<Value>(&buf)
                    && tx.send(v).is_err()
                {
                    return;
                }
            }
        });
        let name = Path::new(&cmd).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or(cmd);
        let mut s = Server { child, stdin, rx, next: 1, name };
        let root_uri = path_to_uri(root);
        s.request(
            "initialize",
            json!({
                "processId": std::process::id(),
                "rootUri": root_uri,
                "workspaceFolders": [{ "uri": root_uri, "name": "root" }],
                "capabilities": {
                    "textDocument": {
                        "callHierarchy": { "dynamicRegistration": false },
                        "synchronization": { "didSave": false },
                        "definition": { "linkSupport": true },
                        "references": {},
                    },
                    "window": { "workDoneProgress": true },
                    "workspace": { "configuration": true, "workspaceFolders": true, "didChangeWatchedFiles": { "dynamicRegistration": false } },
                },
            }),
            Duration::from_secs(60),
        )?;
        s.notify("initialized", json!({}))?;
        Ok(s)
    }

    fn send(&mut self, v: &Value) -> Result<()> {
        let body = v.to_string();
        write!(self.stdin, "Content-Length: {}\r\n\r\n{body}", body.len())?;
        self.stdin.flush()?;
        Ok(())
    }

    pub fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.send(&json!({ "jsonrpc": "2.0", "method": method, "params": params }))
    }

    /// Send a request and wait for its answer, answering the server's own
    /// requests (configuration, progress tokens) on the way.
    pub fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let id = self.next;
        self.next += 1;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                bail!("{} did not answer {method} in time", self.name);
            }
            let msg = match self.rx.recv_timeout(left) {
                Ok(m) => m,
                Err(mpsc::RecvTimeoutError::Timeout) => bail!("{} did not answer {method} in time", self.name),
                Err(_) => bail!(
                    "{} exited{}",
                    self.name,
                    if self.name == "rust-analyzer" { " (installed? `rustup component add rust-analyzer`)" } else { "" }
                ),
            };
            if let Some(m) = msg.get("method").and_then(Value::as_str) {
                if let Some(rid) = msg.get("id").cloned() {
                    let result = match m {
                        "workspace/configuration" => {
                            let n = msg.pointer("/params/items").and_then(Value::as_array).map_or(1, Vec::len);
                            Value::Array(vec![Value::Null; n])
                        }
                        _ => Value::Null,
                    };
                    self.send(&json!({ "jsonrpc": "2.0", "id": rid, "result": result }))?;
                }
                continue;
            }
            if msg.get("id").and_then(Value::as_i64) == Some(id) {
                if let Some(e) = msg.get("error") {
                    bail!("{} {method}: {}", self.name, e.get("message").and_then(Value::as_str).unwrap_or("error"));
                }
                return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    }

    pub fn open(&mut self, file: &Path, lang: Lang, text: &str) -> Result<()> {
        self.notify(
            "textDocument/didOpen",
            json!({ "textDocument": { "uri": path_to_uri(file), "languageId": language_id(lang), "version": 1, "text": text } }),
        )
    }

    pub fn shutdown(mut self) {
        let _ = self.request("shutdown", Value::Null, Duration::from_secs(3));
        let _ = self.notify("exit", Value::Null);
        std::thread::sleep(Duration::from_millis(50));
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CallSite {
    /// Name as the server reports it (e.g. `parse`, `Parser::parse`).
    pub name: String,
    /// Repository-relative path (absolute when outside the repository).
    pub path: String,
    /// 1-based line: the call site for callers, the definition for callees.
    pub line: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Calls {
    pub path: String,
    pub symbol: String,
    /// Server that answered.
    pub server: String,
    pub callers: Vec<CallSite>,
    pub callees: Vec<CallSite>,
}

/// LSP position (line, UTF-16 column) of byte offset `off`.
fn position(text: &str, off: usize) -> (usize, usize) {
    let before = &text[..off.min(text.len())];
    let line = before.matches('\n').count();
    let col = before.rsplit('\n').next().unwrap_or("").encode_utf16().count();
    (line, col)
}

fn rel(root: &Path, uri: &str) -> String {
    let Some(p) = uri_to_path(uri) else { return uri.to_string() };
    let root = crate::display_path(root.to_path_buf());
    let norm = |p: &Path| p.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
    let (pr, rr) = (norm(&p), norm(&root));
    let full = p.to_string_lossy().replace('\\', "/");
    if pr.starts_with(&format!("{rr}/")) { full[rr.len() + 1..].to_string() } else { full }
}

/// A place in the working copy, from a language server.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Location {
    /// Repository-relative path (absolute when outside the repository).
    pub path: String,
    /// 1-based line and column (UTF-16 code units, as the server counts).
    pub line: usize,
    pub col: usize,
}

/// The symbol's name token, as an LSP position (line, UTF-16 column).
fn symbol_position(text: &str, path: &str, symbol: &str) -> Result<((usize, usize), String)> {
    let syms = hx_symbols::extract(path, text.as_bytes()).unwrap_or_default();
    let s = syms
        .iter()
        .find(|s| s.path == symbol)
        .or_else(|| syms.iter().find(|s| crate::symbol_matches(&s.path, symbol)))
        .ok_or_else(|| anyhow!("no symbol {symbol} in {path}"))?;
    let body = &text[s.start_byte..s.end_byte];
    let name_off = body
        .match_indices(&s.name)
        .find(|(i, _)| {
            let b = body.as_bytes();
            let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
            (*i == 0 || !word(b[i - 1])) && b.get(i + s.name.len()).is_none_or(|c| !word(*c))
        })
        .map(|(i, _)| s.start_byte + i)
        .unwrap_or(s.start_byte);
    Ok((position(text, name_off), s.path.clone()))
}

fn read_text(repo: &Repo, path: &str) -> Result<(String, Lang)> {
    let bytes = worktree::read_file(repo, path)?;
    let text = String::from_utf8(bytes).context("not UTF-8")?;
    let lang = hx_symbols::language_for(path, text.as_bytes()).ok_or_else(|| anyhow!("{path}: unsupported language"))?;
    Ok((text, lang))
}

/// Ask until the server has loaded the project: a cold one answers null or
/// errors at first. `ready` skips the waiting once it has answered before.
fn ask_until(srv: &mut Server, method: &str, params: &Value, deadline: Instant, ready: bool) -> Result<Value> {
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match srv.request(method, params.clone(), left.max(Duration::from_secs(1))) {
            Ok(v) if ready || !(v.is_null() || v.as_array().is_some_and(Vec::is_empty)) => return Ok(v),
            Ok(_) | Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(500)),
            Ok(v) => return Ok(v),
            Err(e) => return Err(e),
        }
    }
}

fn calls_on(srv: &mut Server, root: &Path, path: &str, text: &str, symbol: &str, deadline: Instant, ready: bool) -> Result<Calls> {
    let ((line, col), qualified) = symbol_position(text, path, symbol)?;
    let file = root.join(path);
    let pos = json!({ "textDocument": { "uri": path_to_uri(&file) }, "position": { "line": line, "character": col } });
    let items = match ask_until(srv, "textDocument/prepareCallHierarchy", &pos, deadline, ready)? {
        Value::Array(a) if !a.is_empty() => a,
        _ => bail!("{} found no call hierarchy for {symbol}", srv.name),
    };
    let item = items[0].clone();
    let left = || deadline.saturating_duration_since(Instant::now()).max(Duration::from_secs(5));
    let mut callers = Vec::new();
    if let Value::Array(a) = srv.request("callHierarchy/incomingCalls", json!({ "item": item }), left())? {
        for c in a {
            let from = &c["from"];
            let uri = from["uri"].as_str().unwrap_or("");
            let ranges = c["fromRanges"].as_array().cloned().unwrap_or_default();
            let lines: Vec<usize> = if ranges.is_empty() {
                vec![from.pointer("/selectionRange/start/line").and_then(Value::as_u64).unwrap_or(0) as usize]
            } else {
                ranges.iter().map(|r| r.pointer("/start/line").and_then(Value::as_u64).unwrap_or(0) as usize).collect()
            };
            for l in lines {
                callers.push(CallSite {
                    name: from["name"].as_str().unwrap_or("?").to_string(),
                    path: rel(root, uri),
                    line: l + 1,
                    detail: from["detail"].as_str().map(str::to_string),
                });
            }
        }
    }
    let mut callees = Vec::new();
    if let Value::Array(a) = srv.request("callHierarchy/outgoingCalls", json!({ "item": item }), left())? {
        for c in a {
            let to = &c["to"];
            callees.push(CallSite {
                name: to["name"].as_str().unwrap_or("?").to_string(),
                path: rel(root, to["uri"].as_str().unwrap_or("")),
                line: to.pointer("/selectionRange/start/line").and_then(Value::as_u64).unwrap_or(0) as usize + 1,
                detail: to["detail"].as_str().map(str::to_string),
            });
        }
    }
    let dedup = |v: &mut Vec<CallSite>| {
        let mut seen = HashMap::new();
        v.retain(|c| seen.insert((c.path.clone(), c.line, c.name.clone()), ()).is_none());
        v.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
    };
    dedup(&mut callers);
    dedup(&mut callees);
    Ok(Calls { path: path.to_string(), symbol: qualified, server: srv.name.clone(), callers, callees })
}

/// Locations in a definition/references answer (Location, Location[] or LocationLink[]).
fn locations(root: &Path, v: &Value) -> Vec<Location> {
    let one = |l: &Value| {
        let uri = l.get("targetUri").or_else(|| l.get("uri"))?.as_str()?;
        let r = l.get("targetSelectionRange").or_else(|| l.get("range"))?;
        Some(Location {
            path: rel(root, uri),
            line: r.pointer("/start/line")?.as_u64()? as usize + 1,
            col: r.pointer("/start/character")?.as_u64()? as usize + 1,
        })
    };
    let mut out: Vec<Location> = match v {
        Value::Array(a) => a.iter().filter_map(one).collect(),
        Value::Object(_) => one(v).into_iter().collect(),
        _ => Vec::new(),
    };
    out.sort_by(|a, b| (&a.path, a.line, a.col).cmp(&(&b.path, b.line, b.col)));
    out.dedup();
    out
}

/// Callers and callees of `symbol` in `path` (working copy) from the
/// language server, waiting up to `timeout` for it to load the project.
/// Starts a server for this one question; [`Pool`] keeps them running.
pub fn calls(repo: &Repo, path: &str, symbol: &str, timeout: Duration) -> Result<Calls> {
    let (text, lang) = read_text(repo, path)?;
    let root = repo.root().to_path_buf();
    let mut srv = Server::start(&root, lang)?;
    srv.open(&root.join(path), lang, &text)?;
    let r = calls_on(&mut srv, &root, path, &text, symbol, Instant::now() + timeout, false);
    srv.shutdown();
    r
}

/// A server kept running between questions, with the documents it was sent.
struct Warm {
    srv: Server,
    /// Open documents: version and the text the server has.
    docs: HashMap<String, (i64, String)>,
    used: Instant,
    /// It has answered a question with something: the project is loaded.
    ready: bool,
}

impl Warm {
    /// Make the server's copy of `path` match `text`.
    fn sync(&mut self, root: &Path, path: &str, lang: Lang, text: &str) -> Result<()> {
        let uri = path_to_uri(&root.join(path));
        match self.docs.get_mut(path) {
            Some((_, t)) if t == text => Ok(()),
            Some((v, t)) => {
                *v += 1;
                *t = text.to_string();
                let v = *v;
                self.srv.notify("textDocument/didChange", json!({ "textDocument": { "uri": uri, "version": v }, "contentChanges": [{ "text": text }] }))
            }
            None => {
                self.srv.open(&root.join(path), lang, text)?;
                self.docs.insert(path.to_string(), (1, text.to_string()));
                Ok(())
            }
        }
    }
}

/// Language servers kept running for a repository, one per language, so
/// questions after the first are answered at once. Idle ones are stopped
/// by [`Pool::reap`].
pub struct Pool {
    root: PathBuf,
    servers: Mutex<HashMap<Lang, Arc<Mutex<Option<Warm>>>>>,
}

/// State of one language's server, for display.
#[derive(Debug, Clone, Serialize)]
pub struct PoolEntry {
    pub language: Lang,
    pub server: String,
    pub ready: bool,
    pub documents: usize,
    pub idle_secs: u64,
}

impl Pool {
    pub fn new(root: &Path) -> Pool {
        Pool { root: root.to_path_buf(), servers: Mutex::new(HashMap::new()) }
    }

    fn slot(&self, lang: Lang) -> Arc<Mutex<Option<Warm>>> {
        let mut m = self.servers.lock().unwrap_or_else(|e| e.into_inner());
        m.entry(lang).or_default().clone()
    }

    /// Run `f` on the running server for `path`'s language (started if
    /// needed), with `path` synced to its working-copy text.
    fn with<T>(&self, repo: &Repo, path: &str, f: impl FnOnce(&mut Warm, &str) -> Result<T>) -> Result<T> {
        let (text, lang) = read_text(repo, path)?;
        server_for(lang).ok_or_else(|| anyhow!("no language server for {lang:?}"))?;
        let slot = self.slot(lang);
        let mut g = slot.lock().unwrap_or_else(|e| e.into_inner());
        // A server that exited is started again.
        if g.as_mut().is_some_and(|w| w.srv.child.try_wait().ok().flatten().is_some()) {
            *g = None;
        }
        if g.is_none() {
            let srv = Server::start(&self.root, lang)?;
            *g = Some(Warm { srv, docs: HashMap::new(), used: Instant::now(), ready: false });
        }
        let w = g.as_mut().expect("started");
        w.used = Instant::now();
        w.sync(&self.root, path, lang, &text)?;
        let r = f(w, &text);
        if r.is_err() && w.srv.child.try_wait().ok().flatten().is_some() {
            *g = None;
        }
        r
    }

    pub fn calls(&self, repo: &Repo, path: &str, symbol: &str, timeout: Duration) -> Result<Calls> {
        let root = self.root.clone();
        self.with(repo, path, |w, text| {
            let r = calls_on(&mut w.srv, &root, path, text, symbol, Instant::now() + timeout, w.ready)?;
            w.ready = true;
            Ok(r)
        })
    }

    /// Where the name at `line`:`col` (1-based, UTF-16 column) is defined.
    pub fn definition(&self, repo: &Repo, path: &str, line: usize, col: usize, timeout: Duration) -> Result<(String, Vec<Location>)> {
        let root = self.root.clone();
        self.with(repo, path, |w, _| {
            let p = json!({ "textDocument": { "uri": path_to_uri(&root.join(path)) }, "position": { "line": line.saturating_sub(1), "character": col.saturating_sub(1) } });
            let v = ask_until(&mut w.srv, "textDocument/definition", &p, Instant::now() + timeout, w.ready)?;
            let l = locations(&root, &v);
            w.ready |= !l.is_empty();
            Ok((w.srv.name.clone(), l))
        })
    }

    /// Every reference to `symbol` (its definition excluded).
    pub fn references(&self, repo: &Repo, path: &str, symbol: &str, timeout: Duration) -> Result<(String, Vec<Location>)> {
        let root = self.root.clone();
        self.with(repo, path, |w, text| {
            let ((line, col), _) = symbol_position(text, path, symbol)?;
            let p = json!({
                "textDocument": { "uri": path_to_uri(&root.join(path)) },
                "position": { "line": line, "character": col },
                "context": { "includeDeclaration": false },
            });
            let v = ask_until(&mut w.srv, "textDocument/references", &p, Instant::now() + timeout, w.ready)?;
            let l = locations(&root, &v);
            w.ready |= !l.is_empty();
            Ok((w.srv.name.clone(), l))
        })
    }

    /// Files changed on disk: tell every running server, and resend the
    /// text of documents it has open.
    pub fn changed(&self, paths: &[String]) {
        if paths.is_empty() {
            return;
        }
        let slots: Vec<_> = self.servers.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
        for slot in slots {
            // Busy answering a question: it gets the news with the next one's sync.
            let Ok(mut g) = slot.try_lock() else { continue };
            let Some(w) = g.as_mut() else { continue };
            let changes: Vec<Value> = paths.iter().map(|p| json!({ "uri": path_to_uri(&self.root.join(p)), "type": 2 })).collect();
            let _ = w.srv.notify("workspace/didChangeWatchedFiles", json!({ "changes": changes }));
            for p in paths {
                if !w.docs.contains_key(p) {
                    continue;
                }
                let Ok(bytes) = std::fs::read(self.root.join(p)) else { continue };
                let Ok(text) = String::from_utf8(bytes) else { continue };
                if let Some(lang) = hx_symbols::language_for(p, text.as_bytes()) {
                    let _ = w.sync(&self.root, p, lang, &text);
                }
            }
        }
    }

    /// Stop servers idle for longer than `idle`.
    pub fn reap(&self, idle: Duration) {
        let slots: Vec<_> = self.servers.lock().unwrap_or_else(|e| e.into_inner()).values().cloned().collect();
        for slot in slots {
            let Ok(mut g) = slot.try_lock() else { continue };
            if g.as_ref().is_some_and(|w| w.used.elapsed() > idle)
                && let Some(w) = g.take()
            {
                w.srv.shutdown();
            }
        }
    }

    pub fn status(&self) -> Vec<PoolEntry> {
        let m = self.servers.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<PoolEntry> = m
            .iter()
            .filter_map(|(lang, slot)| {
                let g = slot.try_lock().ok()?;
                let w = g.as_ref()?;
                Some(PoolEntry { language: *lang, server: w.srv.name.clone(), ready: w.ready, documents: w.docs.len(), idle_secs: w.used.elapsed().as_secs() })
            })
            .collect();
        out.sort_by_key(|e| format!("{:?}", e.language));
        out
    }

    pub fn shutdown(&self) {
        let slots: Vec<_> = self.servers.lock().unwrap_or_else(|e| e.into_inner()).drain().map(|(_, s)| s).collect();
        for slot in slots {
            if let Some(w) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                w.srv.shutdown();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris_round_trip() {
        let p = if cfg!(windows) { PathBuf::from("C:/x y/ação.rs") } else { PathBuf::from("/x y/ação.rs") };
        let u = path_to_uri(&p);
        assert!(u.starts_with("file:///") && u.contains("%20"), "{u}");
        assert_eq!(uri_to_path(&u).unwrap().to_string_lossy().replace('\\', "/"), p.to_string_lossy().replace('\\', "/"));
        assert_eq!(position("ab\ncé\nx", 6), (1, 2));
    }

    /// A scripted server: null until "indexed", then one caller and callee.
    const MOCK: &str = r#"
import sys, json
def read():
    n = None
    while True:
        l = sys.stdin.buffer.readline()
        if not l: sys.exit(0)
        l = l.strip()
        if not l: break
        if l.lower().startswith(b"content-length:"): n = int(l.split(b":")[1])
    return json.loads(sys.stdin.buffer.read(n))
def send(m):
    b = json.dumps(m).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(b) + b); sys.stdout.buffer.flush()
tries = 0
root = None
texts = {}
while True:
    m = read()
    meth, i = m.get("method"), m.get("id")
    if meth == "initialize":
        root = m["params"]["rootUri"]
        send({"jsonrpc": "2.0", "id": 99, "method": "workspace/configuration", "params": {"items": [{}]}})
        send({"jsonrpc": "2.0", "id": i, "result": {"capabilities": {"callHierarchyProvider": True}}})
    elif meth == "textDocument/prepareCallHierarchy":
        tries += 1
        p = m["params"]["position"]
        item = {"name": "target", "kind": 12, "uri": m["params"]["textDocument"]["uri"], "range": {"start": p, "end": p}, "selectionRange": {"start": p, "end": p}, "data": p}
        send({"jsonrpc": "2.0", "id": i, "result": None if tries < 2 else [item]})
    elif meth == "callHierarchy/incomingCalls":
        u = root + "/src/main.rs"
        send({"jsonrpc": "2.0", "id": i, "result": [{"from": {"name": "main", "kind": 12, "uri": u, "range": {"start": {"line": 0, "character": 0}, "end": {"line": 9, "character": 0}}, "selectionRange": {"start": {"line": 0, "character": 3}, "end": {"line": 0, "character": 7}}}, "fromRanges": [{"start": {"line": 4, "character": 4}, "end": {"line": 4, "character": 10}}]}]})
    elif meth == "callHierarchy/outgoingCalls":
        pos = m["params"]["item"]["data"]
        send({"jsonrpc": "2.0", "id": i, "result": [{"to": {"name": "helper", "kind": 12, "uri": root + "/src/lib.rs", "detail": "line %d col %d" % (pos["line"], pos["character"]), "range": {"start": {"line": 6, "character": 0}, "end": {"line": 6, "character": 1}}, "selectionRange": {"start": {"line": 6, "character": 3}, "end": {"line": 6, "character": 9}}}, "fromRanges": []}]})
    elif meth == "textDocument/didOpen":
        texts[m["params"]["textDocument"]["uri"]] = m["params"]["textDocument"]["text"]
    elif meth == "textDocument/didChange":
        texts[m["params"]["textDocument"]["uri"]] = m["params"]["contentChanges"][0]["text"]
    elif meth == "textDocument/definition":
        u = m["params"]["textDocument"]["uri"]
        send({"jsonrpc": "2.0", "id": i, "result": [{"targetUri": u, "targetRange": {"start": {"line": 6, "character": 0}, "end": {"line": 6, "character": 1}}, "targetSelectionRange": {"start": {"line": 6, "character": 3}, "end": {"line": 6, "character": 9}}}]})
    elif meth == "textDocument/references":
        u = m["params"]["textDocument"]["uri"]
        # The line is the number of lines the server has for the file: proves syncing.
        send({"jsonrpc": "2.0", "id": i, "result": [{"uri": u, "range": {"start": {"line": len(texts[u].splitlines()) - 1, "character": 4}, "end": {"line": 0, "character": 0}}}]})
    elif meth == "shutdown":
        send({"jsonrpc": "2.0", "id": i, "result": None})
    elif meth == "exit":
        sys.exit(0)
"#;

    #[test]
    fn call_hierarchy_from_a_server() {
        let py = ["python", "python3"].into_iter().find(|p| Command::new(p).arg("--version").output().is_ok_and(|o| o.status.success()));
        let Some(py) = py else { return }; // no python: skip
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repo::init(tmp.path()).unwrap();
        std::fs::create_dir_all(tmp.path().join("src")).unwrap();
        std::fs::write(tmp.path().join("src/lib.rs"), "/// doc\npub fn target() {\n    helper();\n}\n\n// x\nfn helper() {}\n").unwrap();
        let mock = tmp.path().join("mock.py");
        std::fs::write(&mock, MOCK).unwrap();
        // SAFETY: only this test reads HX_LSP_RUST.
        unsafe { std::env::set_var("HX_LSP_RUST", format!("{py} {}", mock.display())) };
        let c = calls(&repo, "src/lib.rs", "target", Duration::from_secs(20)).unwrap();
        assert_eq!(c.symbol, "target");
        assert_eq!(c.server, py);
        assert_eq!(c.callers, vec![CallSite { name: "main".into(), path: "src/main.rs".into(), line: 5, detail: None }]);
        assert_eq!(c.callees.len(), 1);
        assert_eq!((c.callees[0].name.as_str(), c.callees[0].path.as_str(), c.callees[0].line), ("helper", "src/lib.rs", 7));
        // The cursor was put on the name: line 1 (0-based), column 7.
        assert_eq!(c.callees[0].detail.as_deref(), Some("line 1 col 7"));

        // The pool keeps one server running and keeps its copy of files current.
        let pool = Pool::new(repo.root());
        let c = pool.calls(&repo, "src/lib.rs", "target", Duration::from_secs(20)).unwrap();
        assert_eq!(c.callers.len(), 1);
        let (srv, d) = pool.definition(&repo, "src/lib.rs", 3, 6, Duration::from_secs(5)).unwrap();
        assert_eq!(srv, py);
        assert_eq!(d, vec![Location { path: "src/lib.rs".into(), line: 7, col: 4 }]);
        let (_, r) = pool.references(&repo, "src/lib.rs", "target", Duration::from_secs(5)).unwrap();
        assert_eq!(r[0].line, 7);
        std::fs::write(tmp.path().join("src/lib.rs"), "/// doc\npub fn target() {\n    helper();\n}\n\nfn helper() {}\n").unwrap();
        pool.changed(&["src/lib.rs".to_string()]);
        let (_, r) = pool.references(&repo, "src/lib.rs", "target", Duration::from_secs(5)).unwrap();
        assert_eq!(r[0].line, 6);
        assert_eq!(pool.status().len(), 1);
        pool.reap(Duration::ZERO);
        assert!(pool.status().is_empty());
    }
}
