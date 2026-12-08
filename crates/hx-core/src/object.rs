//! Object identity and encoding.
//!
//! An object is stored as `<kind> <len>\0<payload>` and identified by the
//! BLAKE3 hash of that encoding, so identical content dedups across kinds
//! only when the kind matches too.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ObjectId([u8; 32]);

impl ObjectId {
    pub fn to_hex(&self) -> String {
        blake3::Hash::from_bytes(self.0).to_hex().to_string()
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn from_bytes(b: [u8; 32]) -> ObjectId {
        ObjectId(b)
    }

    /// Short form used in human/agent output (12 hex chars).
    pub fn short(&self) -> String {
        self.to_hex()[..12].to_string()
    }
}

impl fmt::Display for ObjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl fmt::Debug for ObjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ObjectId({})", self.short())
    }
}

impl FromStr for ObjectId {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        blake3::Hash::from_hex(s)
            .map(|h| ObjectId(*h.as_bytes()))
            .map_err(|_| Error::InvalidId(s.to_string()))
    }
}

impl Serialize for ObjectId {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for ObjectId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ObjectKind {
    Blob,
    Tree,
    Change,
}

impl ObjectKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ObjectKind::Blob => "blob",
            ObjectKind::Tree => "tree",
            ObjectKind::Change => "change",
        }
    }

    fn parse(s: &[u8]) -> Option<Self> {
        match s {
            b"blob" => Some(ObjectKind::Blob),
            b"tree" => Some(ObjectKind::Tree),
            b"change" => Some(ObjectKind::Change),
            _ => None,
        }
    }
}

/// Encode an object and compute its id.
pub fn encode(kind: ObjectKind, payload: &[u8]) -> (ObjectId, Vec<u8>) {
    let mut buf = Vec::with_capacity(payload.len() + 16);
    buf.extend_from_slice(kind.as_str().as_bytes());
    buf.push(b' ');
    buf.extend_from_slice(payload.len().to_string().as_bytes());
    buf.push(0);
    buf.extend_from_slice(payload);
    let id = ObjectId(*blake3::hash(&buf).as_bytes());
    (id, buf)
}

/// Decode a stored object, verifying its hash against `id`.
pub fn decode(id: ObjectId, raw: &[u8]) -> Result<(ObjectKind, Vec<u8>)> {
    if blake3::hash(raw).as_bytes() != &id.0 {
        return Err(Error::Corrupt(id, "hash mismatch"));
    }
    let nul = raw.iter().position(|&b| b == 0).ok_or(Error::Corrupt(id, "missing header"))?;
    let header = &raw[..nul];
    let sp = header.iter().position(|&b| b == b' ').ok_or(Error::Corrupt(id, "bad header"))?;
    let kind = ObjectKind::parse(&header[..sp]).ok_or(Error::Corrupt(id, "unknown kind"))?;
    let len: usize = std::str::from_utf8(&header[sp + 1..])
        .ok()
        .and_then(|s| s.parse().ok())
        .ok_or(Error::Corrupt(id, "bad length"))?;
    let payload = &raw[nul + 1..];
    if payload.len() != len {
        return Err(Error::Corrupt(id, "length mismatch"));
    }
    Ok((kind, payload.to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let (id, raw) = encode(ObjectKind::Blob, b"hello hacx");
        let (kind, payload) = decode(id, &raw).unwrap();
        assert_eq!(kind, ObjectKind::Blob);
        assert_eq!(payload, b"hello hacx");
        assert_eq!(id.to_hex().parse::<ObjectId>().unwrap(), id);
    }

    #[test]
    fn kind_affects_id() {
        assert_ne!(encode(ObjectKind::Blob, b"x").0, encode(ObjectKind::Tree, b"x").0);
    }

    #[test]
    fn detects_corruption() {
        let (id, mut raw) = encode(ObjectKind::Blob, b"data");
        *raw.last_mut().unwrap() ^= 1;
        assert!(matches!(decode(id, &raw), Err(Error::Corrupt(..))));
    }
}
