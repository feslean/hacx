//! `hxd` — the hacx daemon.
//!
//! Serves a local HTTP + WebSocket API for hacx Studio and agents, and
//! watches the working copy to push live, symbol-level change events.
//!
//! Security: binds to 127.0.0.1 only; every request needs the random token
//! written to `.hacx/daemon.json` (header `X-Hacx-Token` or `?token=`), and
//! the Host header must be a loopback name — this blocks other local web
//! pages and DNS-rebinding attacks from reading the repository.

mod api;
mod hub;
mod watch;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use clap::Parser;
use hx_core::Repo;
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, broadcast};

#[derive(Parser)]
#[command(name = "hxd", version, about = "hacx daemon")]
struct Args {
    /// Repository path (default: discover from the current directory).
    #[arg(long)]
    repo: Option<PathBuf>,
    /// Port on 127.0.0.1 (default: pick a free one).
    #[arg(long, default_value_t = 0)]
    port: u16,
}

/// Contents of `.hacx/daemon.json`, read by `hx daemon` and Studio.
#[derive(Debug, Serialize, Deserialize)]
pub struct DaemonInfo {
    pub pid: u32,
    pub port: u16,
    pub token: String,
    pub started: u64,
}

pub struct AppState {
    pub root: PathBuf,
    pub token: String,
    pub port: u16,
    pub events: broadcast::Sender<String>,
    pub shutdown: Notify,
    /// Parsed files by content id, shared by /api/graph calls.
    pub analyses: std::sync::Mutex<hx_engine::graph::AnalysisCache>,
    /// Recent events with sequence numbers, for `/api/changes` polling.
    pub log: std::sync::Mutex<EventLog>,
    /// Woken on every new event.
    pub logged: Notify,
    /// The organization as last seen on the hub.
    pub org: std::sync::Mutex<hub::Org>,
    /// Live edits on their way to the hub (set when the link starts).
    pub hub_tx: std::sync::Mutex<Option<std::sync::mpsc::Sender<hub::Edit>>>,
    /// A git history import in progress: (commits done, total).
    pub importing: std::sync::Mutex<Option<(usize, usize)>>,
    /// Language servers kept running between questions (calls, definition, references).
    pub lsp: hx_engine::lsp::Pool,
}

#[derive(Default)]
pub struct EventLog {
    pub next: u64,
    pub items: std::collections::VecDeque<serde_json::Value>,
}

const LOG_CAP: usize = 2000;

impl AppState {
    pub fn repo(&self) -> Result<Repo> {
        Ok(Repo::discover(&self.root)?)
    }

    /// Number an event, keep it for pollers and push it to WebSocket clients.
    pub fn emit(&self, mut ev: serde_json::Value) {
        {
            let mut log = self.log.lock().unwrap_or_else(|e| e.into_inner());
            log.next += 1;
            ev["seq"] = log.next.into();
            log.items.push_back(ev.clone());
            while log.items.len() > LOG_CAP {
                log.items.pop_front();
            }
        }
        let _ = self.events.send(ev.to_string());
        self.logged.notify_waiters();
    }
}

pub fn new_token() -> String {
    let mut h = blake3::Hasher::new();
    h.update(&std::process::id().to_le_bytes());
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
    h.update(&now.as_nanos().to_le_bytes());
    // Mix in per-process randomness from the std hasher's random keys.
    use std::hash::{BuildHasher, Hasher};
    let mut sh = std::collections::hash_map::RandomState::new().build_hasher();
    sh.write_u64(now.as_secs());
    h.update(&sh.finish().to_le_bytes());
    let mut sh2 = std::collections::hash_map::RandomState::new().build_hasher();
    sh2.write_u32(std::process::id());
    h.update(&sh2.finish().to_le_bytes());
    h.finalize().to_hex()[..40].to_string()
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let start = match args.repo {
        Some(p) => p,
        None => std::env::current_dir()?,
    };
    let start = hx_engine::display_path(start.canonicalize().with_context(|| format!("no such directory {}", start.display()))?);
    // A plain git repository is adopted: served right away (empty), its
    // history imported in the background (see `gitsync`).
    let git = hx_git::git_root(&start);
    let repo = match Repo::discover(&start) {
        Ok(r) if !git.as_ref().is_some_and(|g| g != r.root() && g.starts_with(r.root())) => r,
        found => match &git {
            Some(g) => Repo::init(g)?,
            None => found?,
        },
    };
    let root = repo.root().to_path_buf();

    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], args.port)))
        .await
        .context("binding 127.0.0.1")?;
    let port = listener.local_addr()?.port();
    let token = new_token();
    let (events, _) = broadcast::channel(256);
    let state = Arc::new(AppState {
        root: root.clone(),
        token: token.clone(),
        port,
        events,
        shutdown: Notify::new(),
        analyses: Default::default(),
        log: Default::default(),
        logged: Notify::new(),
        org: Default::default(),
        hub_tx: Default::default(),
        importing: Default::default(),
        lsp: hx_engine::lsp::Pool::new(&root),
    });

    let info_path = repo.local_dir().join("daemon.json");
    let info = DaemonInfo {
        pid: std::process::id(),
        port,
        token,
        started: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs(),
    };
    std::fs::write(&info_path, serde_json::to_vec_pretty(&info)?)?;

    let _watcher = watch::start(state.clone())?;
    {
        let st = state.clone();
        std::thread::Builder::new().name("hxd-git".into()).spawn(move || watch::git_sync(&st))?;
    }
    hub::start(state.clone());
    {
        // Stop language servers nobody asked anything for ten minutes.
        let st = state.clone();
        std::thread::Builder::new().name("hxd-lsp-reaper".into()).spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(60));
            st.lsp.reap(std::time::Duration::from_secs(600));
        })?;
    }
    println!("hxd: serving {} on http://127.0.0.1:{port}", root.display());

    let app = api::router(state.clone());
    let st = state.clone();
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = st.shutdown.notified() => {}
            }
        })
        .await?;

    {
        let st = state.clone();
        let _ = tokio::task::spawn_blocking(move || {
            hub::leave(&st);
            st.lsp.shutdown();
        })
        .await;
    }
    // Only remove the file if it is still ours.
    if let Ok(cur) = std::fs::read(&info_path).map(|b| serde_json::from_slice::<DaemonInfo>(&b))
        && cur.is_ok_and(|c| c.pid == std::process::id()) {
            let _ = std::fs::remove_file(&info_path);
        }
    println!("hxd: stopped");
    Ok(())
}
