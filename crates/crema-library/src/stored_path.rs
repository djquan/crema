//! How paths are written in `config.toml`: as text, or as `{ bytes = "<hex>" }` when a
//! path is not UTF-8, which TOML text cannot hold. A plain string is never read as the
//! second form, so no real file name can be mistaken for it.

use std::borrow::Cow;
use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

#[derive(Serialize, Deserialize)]
#[serde(
    untagged,
    deny_unknown_fields,
    expecting = "a path, or a table holding its bytes in hex"
)]
enum Stored<'a> {
    Text(Cow<'a, str>),
    Bytes { bytes: String },
}

impl<'a> From<&'a Path> for Stored<'a> {
    fn from(path: &'a Path) -> Self {
        match path.to_str() {
            Some(text) => Stored::Text(Cow::Borrowed(text)),
            None => Stored::Bytes {
                bytes: hex(path.as_os_str().as_bytes()),
            },
        }
    }
}

impl TryFrom<Stored<'_>> for PathBuf {
    type Error = String;

    fn try_from(stored: Stored<'_>) -> Result<PathBuf, String> {
        match stored {
            Stored::Text(text) => Ok(text.into_owned().into()),
            Stored::Bytes { bytes } => unhex(&bytes)
                .map(|bytes| OsString::from_vec(bytes).into())
                .ok_or_else(|| format!("the path bytes {bytes:?} are not hex")),
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        text.push(DIGITS[usize::from(byte >> 4)] as char);
        text.push(DIGITS[usize::from(byte & 15)] as char);
    }
    text
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let (pairs, []) = text.as_bytes().as_chunks::<2>() else {
        return None;
    };
    let digit = |byte| char::from(byte).to_digit(16).map(|value| value as u8);
    let mut bytes = Vec::with_capacity(pairs.len());
    for &[high, low] in pairs {
        bytes.push(digit(high)? << 4 | digit(low)?);
    }
    Some(bytes)
}

pub fn serialize<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
    Stored::from(path).serialize(serializer)
}

pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PathBuf, D::Error> {
    Stored::deserialize(deserializer)?
        .try_into()
        .map_err(de::Error::custom)
}

/// The same for a path that may be missing.
pub mod option {
    use super::*;

    pub fn serialize<S: Serializer>(
        path: &Option<PathBuf>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        path.as_deref().map(Stored::from).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<PathBuf>, D::Error> {
        Option::<Stored>::deserialize(deserializer)?
            .map(PathBuf::try_from)
            .transpose()
            .map_err(de::Error::custom)
    }
}

/// The same for a set of paths.
pub mod set {
    use std::collections::BTreeSet;

    use super::*;

    pub fn serialize<S: Serializer>(
        paths: &BTreeSet<PathBuf>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(paths.iter().map(|path| Stored::from(path.as_path())))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeSet<PathBuf>, D::Error> {
        Vec::<Stored>::deserialize(deserializer)?
            .into_iter()
            .map(PathBuf::try_from)
            .collect::<Result<_, _>>()
            .map_err(de::Error::custom)
    }
}
