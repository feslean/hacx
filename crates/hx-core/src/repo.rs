//! Repository layout, object storage, refs and config.
//!
//! ```text
//! .hacx/
//!   config.json        format version, eol policy, default author
//!   HEAD               "ref: heads/<branch>"
//!   objects/ab/cdef…   loose objects (zstd), sharded by first byte
//!   refs/heads/<name>  branch tips (change object ids)
//!   marks/             agent context marks        (phase 4)
//!   leases/            active symbol leases       (phase 4)
//! ```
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
    root: PathBuf,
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
        let config = Config { format_version: FORMAT_VERSION, eol: Eol::Keep, user: None };
        fs::write(dir.join("config.json"), serde_json::to_vec_pretty(&config)?)?;
        fs::write(dir.join("HEAD"), format!("ref: heads/{DEFAULT_BRANCH}\n"))?;
        Ok(Repo { root, config })
    }

    /// Find the repository containing `start` by walking up the tree.
    pub fn discover(start: impl AsRef<Path>) -> Result<Repo> {
        let start = start.as_ref();
        let mut cur = Some(start);
        while let Some(p) = cur {
            let cfg = p.join(HACX_DIR).join("config.json");
            if cfg.is_file() {
                let config: Config = serde_json::from_slice(&fs::read(cfg)?)?;
                return Ok(Repo { root: p.to_path_buf(), config });
            }
            cur = p.parent();
        }
        Err(Error::NotARepo(start.to_path_buf()))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn hacx_dir(&self) -> PathBuf {
        self.root.join(HACX_DIR)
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
        let s = fs::read_to_string(self.hacx_dir().join("HEAD"))?;
        let s = s.trim();
        if let Some(name) = s.strip_prefix("ref: heads/") {
            Ok(Head { branch: Some(name.to_string()), id: self.read_branch(name)? })
        } else {
            Ok(Head { branch: None, id: Some(s.parse()?) })
        }
    }

    pub fn set_head_branch(&self, name: &str) -> Result<()> {
        validate_ref_name(name)?;
        write_atomic(&self.hacx_dir().join("HEAD"), format!("ref: heads/{name}\n").as_bytes())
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
            None => write_atomic(&self.hacx_dir().join("HEAD"), format!("{id}\n").as_bytes()),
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
pub(crate) fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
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
