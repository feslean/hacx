//! hacx core: content-addressed object store, snapshots and history.

pub mod change;
pub mod object;
pub mod repo;
pub mod rev;
pub mod sync;
pub mod tree;
pub mod worktree;

pub use change::Change;
pub use object::{ObjectId, ObjectKind};
pub use repo::{Config, Eol, Head, LanePointer, LeasePolicy, Repo};
pub use tree::{FileEntry, FlatTree};

/// Name of the per-repository metadata directory.
pub const HACX_DIR: &str = ".hacx";

/// On-disk format version; bumped on incompatible layout changes.
pub const FORMAT_VERSION: u32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("not a hacx repository (or any parent): {0}")]
    NotARepo(std::path::PathBuf),
    #[error("repository already exists at {0}")]
    AlreadyExists(std::path::PathBuf),
    #[error("object not found: {0}")]
    ObjectNotFound(ObjectId),
    #[error("invalid object id: {0}")]
    InvalidId(String),
    #[error("ambiguous id prefix: {0}")]
    Ambiguous(String),
    #[error("invalid ref name: {0}")]
    InvalidRef(String),
    #[error("unknown revision: {0}")]
    UnknownRev(String),
    #[error("object {id} is a {got:?}, expected {want:?}")]
    WrongKind { id: ObjectId, want: ObjectKind, got: ObjectKind },
    #[error("corrupt object {0}: {1}")]
    Corrupt(ObjectId, &'static str),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, Error>;
