//! How paths are written in `config.toml`: as text, or as `{ bytes = "<hex>" }` when a
//! path is not UTF-8, which TOML text cannot hold. A plain string is never read as the
//! second form, so no real file name can be mistaken for it.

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
enum Stored {
    Text(String),
    Bytes { bytes: String },
}

impl From<&Path> for Stored {
    fn from(path: &Path) -> Stored {
        match path.to_str() {
            Some(text) => Stored::Text(text.to_owned()),
            None => Stored::Bytes {
                bytes: path
                    .as_os_str()
                    .as_bytes()
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect(),
            },
        }
    }
}

impl TryFrom<Stored> for PathBuf {
    type Error = String;

    fn try_from(stored: Stored) -> Result<PathBuf, String> {
        match stored {
            Stored::Text(text) => Ok(text.into()),
            Stored::Bytes { bytes } => unhex(&bytes)
                .map(|bytes| OsString::from_vec(bytes).into())
                .ok_or_else(|| format!("the path bytes {bytes:?} are not hex")),
        }
    }
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let digits: Vec<u8> = text
        .chars()
        .map(|c| c.to_digit(16).map(|digit| digit as u8))
        .collect::<Option<_>>()?;
    let (pairs, []) = digits.as_chunks::<2>() else {
        return None;
    };
    Some(pairs.iter().map(|[high, low]| high << 4 | low).collect())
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
