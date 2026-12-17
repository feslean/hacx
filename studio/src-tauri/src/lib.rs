//! hacx Studio desktop shell.
//!
//! The UI talks to `hxd` over HTTP + WebSocket exactly as it does in a
//! browser; this shell only decides which daemon to talk to:
//!
//! * `open_repo(path)` — imports a git repository on first open, reuses a
//!   running `hxd` for the repository (found via `.hacx/daemon.json` and a
//!   ping) or starts one, and returns `{port, token, root}`.
//! * `recent_repos()` — the last opened repositories.
//! * `update_prepare()` / `update_undo()` — around installing an update (the
//!   updater plugin downloads and installs it; see `Updater.tsx`).
//!
//! Daemons this shell started are shut down when the app exits; daemons that
//! were already running (started by an agent or `hxd` by hand) are left alone.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, RunEvent};

const RECENT_MAX: usize = 12;
const START_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Serialize, Clone)]
struct Session {
    port: u16,
    token: String,
    root: String,
}

#[derive(Deserialize)]
struct DaemonInfo {
    pid: u32,
    port: u16,
    token: String,
}

/// Daemons started by this app, by repository root.
#[derive(Default)]
struct Daemons(Mutex<HashMap<PathBuf, Spawned>>);

struct Spawned {
    child: Child,
    port: u16,
    token: String,
}

/// Minimal HTTP/1.1 request to a loopback daemon; returns the body.
fn request(port: u16, token: &str, method: &str, route: &str) -> Option<String> {
    let mut s = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(500)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    write!(
        s,
        "{method} {route} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Hacx-Token: {token}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    )
    .ok()?;
    let mut out = String::new();
    s.read_to_string(&mut out).ok()?;
    let (head, body) = out.split_once("\r\n\r\n")?;
    head.starts_with("HTTP/1.1 200").then(|| body.to_string())
}

fn read_info(root: &Path) -> Option<DaemonInfo> {
    let bytes = std::fs::read(root.join(".hacx").join("daemon.json")).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// The repository root for `path`. A git repository becomes a hacx one on
/// first open; hxd then imports its history in the background (Studio shows
/// the progress) and keeps following git from there on.
fn ensure_repo(path: &Path) -> Result<PathBuf, String> {
    let git = hx_git::git_root(path);
    match hx_core::Repo::discover(path) {
        // A git repository nested in a hacx one is its own project.
        Ok(repo) if !git.as_ref().is_some_and(|g| g != repo.root() && g.starts_with(repo.root())) => Ok(repo.root().to_path_buf()),
        found => match git {
            Some(g) => Ok(hx_core::Repo::init(&g).map_err(|e| e.to_string())?.root().to_path_buf()),
            None => match found {
                Err(hx_core::Error::NotARepo(_)) => Err(format!("{} is not a hacx or git repository", path.display())),
                Err(e) => Err(e.to_string()),
                Ok(repo) => Ok(repo.root().to_path_buf()),
            },
        },
    }
}

/// Where the `hxd` binary is: `HACX_HXD`, next to this executable (dev
/// builds share the workspace `target/` dir; bundles ship it alongside),
/// then `PATH`.
fn hxd_path() -> PathBuf {
    if let Some(p) = std::env::var_os("HACX_HXD") {
        return PathBuf::from(p);
    }
    let name = format!("hxd{}", std::env::consts::EXE_SUFFIX);
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        let p = dir.join(&name);
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from(name)
}

fn spawn_hxd(root: &Path) -> Result<Spawned, String> {
    let exe = hxd_path();
    let mut cmd = Command::new(&exe);
    cmd.arg("--repo").arg(root).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().map_err(|e| format!("starting {}: {e}", exe.display()))?;
    let deadline = Instant::now() + START_TIMEOUT;
    while Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!("hxd exited early ({status})"));
        }
        if let Some(info) = read_info(root).filter(|i| i.pid == child.id())
            && request(info.port, &info.token, "GET", "/api/info").is_some()
        {
            return Ok(Spawned { child, port: info.port, token: info.token });
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    Err("hxd did not start in time".into())
}

fn connect(app: &AppHandle, path: &Path) -> Result<Session, String> {
    let root = ensure_repo(path)?;
    let root_s = root.display().to_string();
    // A daemon already serving this repository (ours or someone else's).
    if let Some(info) = read_info(&root)
        && request(info.port, &info.token, "GET", "/api/info").is_some()
    {
        return Ok(Session { port: info.port, token: info.token, root: root_s });
    }
    let daemons = app.state::<Daemons>();
    let mut map = daemons.0.lock().map_err(|e| e.to_string())?;
    if let Some(mut old) = map.remove(&root) {
        let _ = old.child.kill(); // ours but unresponsive
    }
    let sp = spawn_hxd(&root)?;
    let session = Session { port: sp.port, token: sp.token.clone(), root: root_s };
    map.insert(root, sp);
    Ok(session)
}

fn recent_file(app: &AppHandle) -> Option<PathBuf> {
    app.path().app_config_dir().ok().map(|d| d.join("recent.json"))
}

fn load_recent(app: &AppHandle) -> Vec<String> {
    recent_file(app)
        .and_then(|f| std::fs::read(f).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn remember(app: &AppHandle, root: &str) {
    let mut list = load_recent(app);
    list.retain(|r| r != root);
    list.insert(0, root.to_string());
    list.truncate(RECENT_MAX);
    if let Some(f) = recent_file(app) {
        let _ = f.parent().map(std::fs::create_dir_all);
        let _ = serde_json::to_vec_pretty(&list).map(|b| std::fs::write(f, b));
    }
}

#[tauri::command]
async fn open_repo(app: AppHandle, path: String) -> Result<Session, String> {
    let handle = app.clone();
    let session = tauri::async_runtime::spawn_blocking(move || connect(&handle, Path::new(&path)))
        .await
        .map_err(|e| e.to_string())??;
    remember(&app, &session.root);
    Ok(session)
}

#[tauri::command]
fn recent_repos(app: AppHandle) -> Vec<String> {
    load_recent(&app).into_iter().filter(|r| Path::new(r).join(".hacx").is_dir()).collect()
}

/// Ask our daemons to stop (so they remove `daemon.json`), then make sure.
fn stop_daemons(app: &AppHandle) {
    let daemons = app.state::<Daemons>();
    let Ok(mut map) = daemons.0.lock() else { return };
    for (_, mut sp) in map.drain() {
        let _ = request(sp.port, &sp.token, "POST", "/api/shutdown");
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && matches!(sp.child.try_wait(), Ok(None)) {
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = sp.child.kill();
        let _ = sp.child.wait();
    }
}

/// Tools bundled next to the Studio executable, which an update replaces.
const SIDECARS: [&str; 2] = ["hx", "hxd"];
const ASIDE: &str = ".old-";

fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(Path::to_path_buf)
}

/// Right before an update installs: stop our daemons, then move the bundled
/// tools aside. Windows can't overwrite a running program (an agent may be
/// running `hx mcp` from here) but can rename it, so the installer always
/// finds the way clear.
#[tauri::command]
fn update_prepare(app: AppHandle) {
    // Elsewhere files in use can be replaced, and the restart stops daemons.
    if !cfg!(windows) {
        return;
    }
    stop_daemons(&app);
    let Some(dir) = exe_dir() else { return };
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    for s in SIDECARS {
        let name = format!("{s}{}", std::env::consts::EXE_SUFFIX);
        let from = dir.join(&name);
        if from.is_file() {
            let _ = std::fs::rename(&from, dir.join(format!("{name}{ASIDE}{stamp}")));
        }
    }
}

/// After an update (next start) or a failed install: a tool that is back
/// drops its old copy, once nothing runs it any more; a tool that is
/// missing gets its old copy back.
#[tauri::command]
fn update_undo() {
    let Some(dir) = exe_dir() else { return };
    let Ok(entries) = std::fs::read_dir(&dir) else { return };
    for e in entries.flatten() {
        let file = e.file_name().to_string_lossy().into_owned();
        for s in SIDECARS {
            let name = format!("{s}{}", std::env::consts::EXE_SUFFIX);
            if !file.starts_with(&format!("{name}{ASIDE}")) {
                continue;
            }
            let current = dir.join(&name);
            if current.exists() {
                let _ = std::fs::remove_file(e.path()); // fails while still running: next time
            } else {
                let _ = std::fs::rename(e.path(), current);
            }
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .manage(Daemons::default())
        .setup(|_| {
            update_undo();
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![open_repo, recent_repos, update_prepare, update_undo])
        .build(tauri::generate_context!())
        .expect("building hacx Studio")
        .run(|app, event| match event {
            RunEvent::Exit => stop_daemons(app),
            // Popped-out panels live only as long as the main window.
            RunEvent::WindowEvent { label, event: tauri::WindowEvent::Destroyed, .. } if label == "main" => app.exit(0),
            _ => {}
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git").args(args).current_dir(dir).stdout(Stdio::null()).status().unwrap().success();
        assert!(ok, "git {args:?}");
    }

    /// A git repo is adopted on first open, then served (and imported) by a fresh hxd.
    #[test]
    fn opens_git_repo_and_starts_daemon() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        std::fs::write(root.join("a.rs"), "pub fn a() {}\n").unwrap();
        git(root, &["add", "."]);
        git(root, &["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", "first"]);

        let got = ensure_repo(root).unwrap();
        assert!(got.join(".hacx").is_dir());
        assert_eq!(ensure_repo(root).unwrap(), got, "second open reuses the repo");

        // Tests run from target/debug/deps; hxd is one level up.
        let hxd = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join(format!("hxd{}", std::env::consts::EXE_SUFFIX));
        if !hxd.is_file() {
            eprintln!("skipping daemon part: build hxd first");
            return;
        }
        unsafe { std::env::set_var("HACX_HXD", &hxd) };
        let mut sp = spawn_hxd(&got).unwrap();
        let info = request(sp.port, &sp.token, "GET", "/api/info").unwrap();
        assert!(info.contains("\"root\""), "{info}");
        // hxd imports the git history by itself.
        let mut imported = false;
        for _ in 0..100 {
            let i = request(sp.port, &sp.token, "GET", "/api/info").unwrap_or_default();
            if i.contains("\"head\":\"") && i.contains("\"importing\":null") {
                imported = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(imported, "git history imported by hxd");
        request(sp.port, &sp.token, "POST", "/api/shutdown");
        let _ = sp.child.wait();
        assert!(read_info(&got).is_none(), "daemon.json removed on shutdown");
    }
}
