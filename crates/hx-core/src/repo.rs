//! Repository layout, object storage, refs and config.
//!
//! ```text
//! .hacx/
//!   config.json        format version, eol policy, default author
//!   HEAD               "ref: heads/<branch>"
//!   objects/ab/cdef…   loose objects (zstd), sharded by first byte
//!   refs/heads/<name>  branch tips (change object ids)
//!   marks/             agent context marks
//!   leases/            active symbol leases
//!   lanes/<name>.json  lane registry (workspaces may live in lanes/<name>/)
//! ```
//!
//! A **lane** is an extra workspace sharing this store. Its own `.hacx/`
//! holds only `lane.json` (pointer to the store), `HEAD` and `index`; every
//! other path resolves to the shared store.
//!
//! Object ids hash the *uncompressed* encoding, so compression settings can
//! change without changing history.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::object::{self, ObjectId, ObjectKind};
use crate::{Error, FORMAT_VERSION, HACX_DIR, Result};

/// Line-ending policy applied when snapshotting the working copy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Eol {
    /// Store bytes exactly as found.
    #[default]
    Keep,
    /// Convert CRLF to LF in text files (no NUL bytes) before storing.
    Lf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub format_version: u32,
    #[serde(default)]
    pub eol: Eol,
    /// Default author, e.g. "Ada <ada@example.com>" or "agent:claude".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// What committing over someone else's lease does.
    #[serde(default)]
    pub leases: LeasePolicy,
    /// Follow a git repository in the same folder automatically.
    #[serde(default = "yes")]
    pub git_sync: bool,
    /// Let hxd fetch the hub's pushes to followed branches in the background
    /// (`<remote>/<branch>` only; moving a local branch is `auto_pull`'s).
    #[serde(default = "yes")]
    pub auto_fetch: bool,
    /// After a background fetch, let hxd fast-forward the current branch to
    /// the hub's when nothing can be disturbed (see hxd's hub module).
    #[serde(default = "yes")]
    pub auto_pull: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LeasePolicy {
    /// Commit, but report the overlap.
    #[default]
    Warn,
    /// Refuse the commit.
    Block,
}

/// Contents of a lane workspace's `.hacx/lane.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LanePointer {
    /// Absolute path of the shared `.hacx` store.
    pub store: PathBuf,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Head {
    /// Current branch; None when detached.
    pub branch: Option<String>,
    /// Tip change; None on an unborn branch.
    pub id: Option<ObjectId>,
}

#[derive(Debug)]
pub struct Repo {
    /// Working-copy root of this workspace.
    root: PathBuf,
    /// Shared store: objects, refs, config, marks, leases, lanes.
    store: PathBuf,
    /// This workspace's own state: HEAD, index, daemon.json.
    local: PathBuf,
    lane: Option<String>,
    config: Config,
}

const SUBDIRS: &[&str] = &["objects", "refs/heads", "marks", "leases"];
pub const DEFAULT_BRANCH: &str = "main";
const ZSTD_LEVEL: i32 = 3;

impl Repo {
    /// Create a new repository at `root`.
    pub fn init(root: impl AsRef<Path>) -> Result<Repo> {
        let root = root.as_ref().to_path_buf();
        let dir = root.join(HACX_DIR);
        if dir.exists() {
            return Err(Error::AlreadyExists(root));
        }
        for sub in SUBDIRS {
            fs::create_dir_all(dir.join(sub))?;
        }
        let config = Config { format_version: FORMAT_VERSION, eol: Eol::Keep, user: None, leases: LeasePolicy::Warn, git_sync: true, auto_fetch: true, auto_pull: true };
        fs::write(dir.join("config.json"), serde_json::to_vec_pretty(&config)?)?;
        fs::write(dir.join("HEAD"), format!("ref: heads/{DEFAULT_BRANCH}\n"))?;
        Ok(Repo { root, store: dir.clone(), local: dir, lane: None, config })
    }

    /// Create a lane workspace at `dir` sharing this repository's store,
    /// with HEAD on `branch`. Files are not written; see the engine's checkout.
    pub fn init_lane(&self, dir: impl AsRef<Path>, name: &str, branch: &str) -> Result<Repo> {
        validate_ref_name(branch)?;
        let root = dir.as_ref().to_path_buf();
        let local = root.join(HACX_DIR);
        if local.exists() {
            return Err(Error::AlreadyExists(root));
        }
        fs::create_dir_all(&local)?;
        let store = self.store.canonicalize()?;
        let ptr = LanePointer { store: store.clone(), name: name.to_string() };
        fs::write(local.join("lane.json"), serde_json::to_vec_pretty(&ptr)?)?;
        fs::write(local.join("HEAD"), format!("ref: heads/{branch}\n"))?;
        Ok(Repo { root, store, local, lane: Some(name.to_string()), config: self.config.clone() })
    }

    /// Find the repository containing `start` by walking up the tree.
    pub fn discover(start: impl AsRef<Path>) -> Result<Repo> {
        let start = start.as_ref();
        let mut cur = Some(start);
        while let Some(p) = cur {
            let dir = p.join(HACX_DIR);
            let cfg = dir.join("config.json");
            if cfg.is_file() {
                let config: Config = serde_json::from_slice(&fs::read(cfg)?)?;
                return Ok(Repo { root: p.to_path_buf(), store: dir.clone(), local: dir, lane: None, config });
            }
            let ptr = dir.join("lane.json");
            if ptr.is_file() {
                let ptr: LanePointer = serde_json::from_slice(&fs::read(ptr)?)?;
                let config: Config = serde_json::from_slice(&fs::read(ptr.store.join("config.json"))?)?;
                return Ok(Repo { root: p.to_path_buf(), store: ptr.store, local: dir, lane: Some(ptr.name), config });
            }
            cur = p.parent();
        }
        Err(Error::NotARepo(start.to_path_buf()))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The shared store (objects, refs, config, marks, leases, lanes).
    pub fn hacx_dir(&self) -> PathBuf {
        self.store.clone()
    }

    /// This workspace's private state dir (HEAD, index, daemon.json).
    pub fn local_dir(&self) -> PathBuf {
        self.local.clone()
    }

    /// Lane name when this workspace is a lane.
    pub fn lane(&self) -> Option<&str> {
        self.lane.as_deref()
    }

    /// Working-copy root of the main workspace (the store's parent).
    pub fn main_root(&self) -> PathBuf {
        self.store.parent().map(Path::to_path_buf).unwrap_or_else(|| self.root.clone())
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn save_config(&mut self, config: Config) -> Result<()> {
        write_atomic(&self.hacx_dir().join("config.json"), &serde_json::to_vec_pretty(&config)?)?;
        self.config = config;
        Ok(())
    }

    // ---- objects -------------------------------------------------------

    fn object_path(&self, id: ObjectId) -> PathBuf {
        let hex = id.to_hex();
        self.hacx_dir().join("objects").join(&hex[..2]).join(&hex[2..])
    }

    /// Store an object; returns its id. Idempotent and safe under concurrency.
    pub fn put(&self, kind: ObjectKind, payload: &[u8]) -> Result<ObjectId> {
        let (id, raw) = object::encode(kind, payload);
        let path = self.object_path(id);
        if path.exists() {
            return Ok(id);
        }
        let packed = zstd::encode_all(&raw[..], ZSTD_LEVEL)?;
        write_atomic(&path, &packed)?;
        Ok(id)
    }

    pub fn get(&self, id: ObjectId) -> Result<(ObjectKind, Vec<u8>)> {
        let packed = fs::read(self.object_path(id)).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Error::ObjectNotFound(id),
            _ => e.into(),
        })?;
        let raw = zstd::decode_all(&packed[..]).map_err(|_| Error::Corrupt(id, "bad compression"))?;
        object::decode(id, &raw)
    }

    /// The object's encoded bytes (`<kind> <len>\0<payload>`), as hashed.
    pub fn raw(&self, id: ObjectId) -> Result<Vec<u8>> {
        let packed = fs::read(self.object_path(id)).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Error::ObjectNotFound(id),
            _ => e.into(),
        })?;
        zstd::decode_all(&packed[..]).map_err(|_| Error::Corrupt(id, "bad compression"))
    }

    /// Store encoded bytes received from elsewhere, after checking they hash
    /// to `id` and parse as an object.
    pub fn put_raw(&self, id: ObjectId, raw: &[u8]) -> Result<ObjectKind> {
        let (kind, _) = object::decode(id, raw)?;
        let path = self.object_path(id);
        if !path.exists() {
            write_atomic(&path, &zstd::encode_all(raw, ZSTD_LEVEL)?)?;
        }
        Ok(kind)
    }

    /// Fetch an object and check its kind.
    pub fn get_kind(&self, id: ObjectId, want: ObjectKind) -> Result<Vec<u8>> {
        let (kind, data) = self.get(id)?;
        if kind != want {
            return Err(Error::WrongKind { id, want, got: kind });
        }
        Ok(data)
    }

    pub fn has(&self, id: ObjectId) -> bool {
        self.object_path(id).is_file()
    }

    /// Resolve a full or abbreviated (>= 4 hex chars) object id.
    pub fn resolve_prefix(&self, prefix: &str) -> Result<ObjectId> {
        if prefix.len() == 64 {
            return prefix.parse();
        }
        if prefix.len() < 4 || !prefix.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::InvalidId(prefix.to_string()));
        }
        let prefix = prefix.to_ascii_lowercase();
        let dir = self.hacx_dir().join("objects").join(&prefix[..2]);
        let mut found = None;
        if dir.is_dir() {
            for e in fs::read_dir(dir)? {
                let name = e?.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') || !name.starts_with(&prefix[2..]) {
                    continue;
                }
                if found.is_some() {
                    return Err(Error::Ambiguous(prefix));
                }
                found = Some(format!("{}{}", &prefix[..2], name).parse()?);
            }
        }
        found.ok_or(Error::InvalidId(prefix))
    }

    // ---- refs ----------------------------------------------------------

    pub fn head(&self) -> Result<Head> {
        let s = fs::read_to_string(self.local.join("HEAD"))?;
        let s = s.trim();
        if let Some(name) = s.strip_prefix("ref: heads/") {
            Ok(Head { branch: Some(name.to_string()), id: self.read_branch(name)? })
        } else {
            Ok(Head { branch: None, id: Some(s.parse()?) })
        }
    }

    pub fn set_head_branch(&self, name: &str) -> Result<()> {
        validate_ref_name(name)?;
        write_atomic(&self.local.join("HEAD"), format!("ref: heads/{name}\n").as_bytes())
    }

    pub fn read_branch(&self, name: &str) -> Result<Option<ObjectId>> {
        validate_ref_name(name)?;
        match fs::read_to_string(self.branch_path(name)) {
            Ok(s) => Ok(Some(s.trim().parse()?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub fn write_branch(&self, name: &str, id: ObjectId) -> Result<()> {
        validate_ref_name(name)?;
        write_atomic(&self.branch_path(name), format!("{id}\n").as_bytes())
    }

    /// Advance whatever HEAD points at (branch or detached) to `id`.
    pub fn update_head(&self, id: ObjectId) -> Result<()> {
        match self.head()?.branch {
            Some(b) => self.write_branch(&b, id),
            None => write_atomic(&self.local.join("HEAD"), format!("{id}\n").as_bytes()),
        }
    }

    /// File holding tag `name` (`/` in names is kept as `%2F`).
    pub fn tag_path(&self, name: &str) -> PathBuf {
        self.hacx_dir().join("tags").join(format!("{}.json", name.replace('%', "%25").replace('/', "%2F")))
    }

    /// The change a tag points at, if the tag exists.
    pub fn tag_target(&self, name: &str) -> Option<ObjectId> {
        if name.is_empty() || name.contains("..") || name.contains('\\') {
            return None;
        }
        let bytes = fs::read(self.tag_path(name)).ok()?;
        let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        v.get("target")?.as_str()?.parse().ok()
    }

    pub fn delete_branch(&self, name: &str) -> Result<bool> {
        validate_ref_name(name)?;
        match fs::remove_file(self.branch_path(name)) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    pub fn branches(&self) -> Result<Vec<(String, ObjectId)>> {
        let base = self.hacx_dir().join("refs").join("heads");
        let mut out = Vec::new();
        collect_refs(&base, &base, &mut out)?;
        out.sort();
        Ok(out)
    }

    fn branch_path(&self, name: &str) -> PathBuf {
        self.hacx_dir().join("refs").join("heads").join(name)
    }
}

fn collect_refs(base: &Path, dir: &Path, out: &mut Vec<(String, ObjectId)>) -> Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    for e in fs::read_dir(dir)? {
        let p = e?.path();
        if p.is_dir() {
            collect_refs(base, &p, out)?;
        } else if !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')) {
            let name = p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            out.push((name, fs::read_to_string(&p)?.trim().parse()?));
        }
    }
    Ok(())
}

fn validate_ref_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && !name.starts_with('/')
        && !name.ends_with('/')
        && name.split('/').all(|c| !c.is_empty() && c != "." && c != ".." && !c.starts_with('.'))
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c));
    if ok { Ok(()) } else { Err(Error::InvalidRef(name.to_string())) }
}

/// Write via temp file + rename so readers never observe partial content.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let dir = path.parent().expect("path has parent");
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        ".tmp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e.into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_put_get_discover() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repo::init(tmp.path()).unwrap();
        let id = repo.put(ObjectKind::Blob, b"fn main() {}").unwrap();
        assert!(repo.has(id));
        assert_eq!(repo.put(ObjectKind::Blob, b"fn main() {}").unwrap(), id);
        let (kind, data) = repo.get(id).unwrap();
        assert_eq!(kind, ObjectKind::Blob);
        assert_eq!(data, b"fn main() {}");
        assert_eq!(repo.resolve_prefix(&id.short()).unwrap(), id);

        let nested = tmp.path().join("a/b");
        fs::create_dir_all(&nested).unwrap();
        assert_eq!(Repo::discover(&nested).unwrap().root(), tmp.path());
    }

    #[test]
    fn lane_shares_store_but_not_head() {
        let tmp = tempfile::tempdir().unwrap();
        let main = Repo::init(tmp.path().join("m")).unwrap();
        let id = main.put(ObjectKind::Blob, b"x").unwrap();
        main.update_head(id).unwrap();
        main.write_branch("lane/a", id).unwrap();
        let lane = main.init_lane(tmp.path().join("l"), "a", "lane/a").unwrap();
        let found = Repo::discover(tmp.path().join("l")).unwrap();
        assert_eq!(found.lane(), Some("a"));
        assert!(found.has(id));
        assert_eq!(found.head().unwrap().branch.as_deref(), Some("lane/a"));
        let id2 = lane.put(ObjectKind::Blob, b"y").unwrap();
        lane.update_head(id2).unwrap();
        assert_eq!(main.head().unwrap().id, Some(id), "main HEAD untouched");
        assert_eq!(main.read_branch("lane/a").unwrap(), Some(id2));
        assert_eq!(found.main_root().canonicalize().unwrap(), tmp.path().join("m").canonicalize().unwrap());
    }

    #[test]
    fn init_twice_fails() {
        let tmp = tempfile::tempdir().unwrap();
        Repo::init(tmp.path()).unwrap();
        assert!(matches!(Repo::init(tmp.path()), Err(Error::AlreadyExists(_))));
    }

    #[test]
    fn refs() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repo::init(tmp.path()).unwrap();
        assert_eq!(repo.head().unwrap(), Head { branch: Some("main".into()), id: None });
        let id = repo.put(ObjectKind::Blob, b"x").unwrap();
        repo.update_head(id).unwrap();
        assert_eq!(repo.head().unwrap().id, Some(id));
        repo.write_branch("feature/a", id).unwrap();
        assert_eq!(repo.branches().unwrap().len(), 2);
        assert!(repo.write_branch("../evil", id).is_err());
    }
}
