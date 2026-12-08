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
                    "textDocument": { "callHierarchy": { "dynamicRegistration": false }, "synchronization": { "didSave": false } },
                    "window": { "workDoneProgress": true },
                    "workspace": { "configuration": true, "workspaceFolders": true },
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

/// Callers and callees of `symbol` in `path` (working copy) from the
/// language server, waiting up to `timeout` for it to load the project.
pub fn calls(repo: &Repo, path: &str, symbol: &str, timeout: Duration) -> Result<Calls> {
    let bytes = worktree::read_file(repo, path)?;
    let text = String::from_utf8(bytes).context("not UTF-8")?;
    let lang = hx_symbols::language_for(path, text.as_bytes()).ok_or_else(|| anyhow!("{path}: unsupported language"))?;
    let syms = hx_symbols::extract(path, text.as_bytes()).unwrap_or_default();
    let s = syms
        .iter()
        .find(|s| s.path == symbol)
        .or_else(|| syms.iter().find(|s| crate::symbol_matches(&s.path, symbol)))
        .ok_or_else(|| anyhow!("no symbol {symbol} in {path}"))?;
    // The name token inside the definition.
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
    let (line, col) = position(&text, name_off);

    let root = repo.root().to_path_buf();
    let file = root.join(path);
    let mut srv = Server::start(&root, lang)?;
    srv.open(&file, lang, &text)?;
    let deadline = Instant::now() + timeout;
    let pos = json!({ "textDocument": { "uri": path_to_uri(&file) }, "position": { "line": line, "character": col } });
    // A cold server answers null / errors until it has loaded the project.
    let items = loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match srv.request("textDocument/prepareCallHierarchy", pos.clone(), left.max(Duration::from_secs(1))) {
            Ok(Value::Array(a)) if !a.is_empty() => break a,
            Ok(_) | Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(500)),
            Ok(_) => bail!("{} found no call hierarchy for {symbol}", srv.name),
            Err(e) => return Err(e),
        }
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
                    path: rel(&root, uri),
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
                path: rel(&root, to["uri"].as_str().unwrap_or("")),
                line: to.pointer("/selectionRange/start/line").and_then(Value::as_u64).unwrap_or(0) as usize + 1,
                detail: to["detail"].as_str().map(str::to_string),
            });
        }
    }
    let name = srv.name.clone();
    srv.shutdown();
    let dedup = |v: &mut Vec<CallSite>| {
        let mut seen = HashMap::new();
        v.retain(|c| seen.insert((c.path.clone(), c.line, c.name.clone()), ()).is_none());
        v.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
    };
    dedup(&mut callers);
    dedup(&mut callees);
    Ok(Calls { path: path.to_string(), symbol: s.path.clone(), server: name, callers, callees })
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
    }
}
