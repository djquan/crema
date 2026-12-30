use std::borrow::Cow;
use std::collections::BTreeSet;
use std::path::PathBuf;

use crema_core::{Asset, Flag, KeywordPath, PhotoType, Query, RatingFilter};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{Root, UnknownSettings, stored_path};

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct AlbumId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActiveSource {
    AllPhotos,
    Folder(#[serde(with = "stored_path")] PathBuf),
    Album(AlbumId),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SmartRules {
    pub rating: RatingFilter,
    pub flag: Option<Flag>,
    pub file_type: Option<PhotoType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edited: Option<bool>,
    pub name_prefix: String,
    pub keywords: BTreeSet<KeywordPath>,
}

impl SmartRules {
    pub fn query(&self) -> Query {
        Query {
            rating: self.rating,
            flag: self.flag,
            file_type: self.file_type,
            edited: self.edited,
            name_prefix: self.name_prefix.clone(),
            keywords: self.keywords.clone(),
            ..Query::default()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum AlbumKind {
    Manual {
        #[serde(with = "stored_path::set")]
        members: BTreeSet<PathBuf>,
    },
    Smart {
        rules: SmartRules,
    },
}

impl AlbumKind {
    /// Smart rules are applied separately against metadata.
    pub fn contains(&self, asset: &Asset) -> bool {
        match self {
            Self::Manual { members } => asset.files().any(|f| members.contains(f.path())),
            Self::Smart { .. } => true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Album {
    pub id: AlbumId,
    pub name: String,
    pub kind: AlbumKind,
    #[serde(flatten)]
    pub unknown: UnknownSettings,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Organization {
    pub albums: Vec<Album>,
    pub last_source: Option<ActiveSource>,
    next_id: u64,
    unknown: UnknownSettings,
    protected: Option<toml::Value>,
}

// toml::Value reads signed integers. Keep the last representable value for an
// exhausted counter so a settings save can always be opened again.
const END_OF_IDS: u64 = i64::MAX as u64;

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Stored<'a> {
    version: u32,
    albums: Cow<'a, [Album]>,
    last_source: Option<Cow<'a, ActiveSource>>,
    next_id: u64,
    #[serde(flatten)]
    unknown: Cow<'a, UnknownSettings>,
}

impl Default for Stored<'_> {
    fn default() -> Self {
        Self {
            version: 1,
            albums: Cow::default(),
            last_source: None,
            next_id: 1,
            unknown: Cow::default(),
        }
    }
}

impl Default for Organization {
    fn default() -> Self {
        Self {
            albums: Vec::new(),
            last_source: None,
            next_id: 1,
            unknown: UnknownSettings::default(),
            protected: None,
        }
    }
}

impl Serialize for Organization {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(raw) = &self.protected {
            return raw.serialize(serializer);
        }
        Stored {
            version: 1,
            albums: Cow::Borrowed(&self.albums),
            last_source: self.last_source.as_ref().map(Cow::Borrowed),
            next_id: self.next_id,
            unknown: Cow::Borrowed(&self.unknown),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Organization {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = toml::Value::deserialize(deserializer)?;
        let parsed: Result<Stored<'_>, _> = raw.clone().try_into();
        if let Ok(stored) = parsed {
            let ids: BTreeSet<_> = stored.albums.iter().map(|a| a.id).collect();
            let valid = stored.version == 1
                && ids.len() == stored.albums.len()
                && stored.albums.iter().all(|a| {
                    a.id.0 > 0
                        && !a.name.trim().is_empty()
                        && match &a.kind {
                            AlbumKind::Manual { members } => members
                                .iter()
                                .all(|p| p.is_absolute() && p.file_name().is_some()),
                            AlbumKind::Smart { .. } => true,
                        }
                });
            if valid {
                let next_id = stored
                    .next_id
                    .max(ids.last().map_or(1, |id| id.0.saturating_add(1)))
                    .min(END_OF_IDS);
                return Ok(Self {
                    albums: stored.albums.into_owned(),
                    last_source: stored.last_source.map(Cow::into_owned),
                    next_id,
                    unknown: stored.unknown.into_owned(),
                    protected: None,
                });
            }
        }
        Ok(Self {
            protected: Some(raw),
            ..Self::default()
        })
    }
}

impl Organization {
    pub fn protected(&self) -> bool {
        self.protected.is_some()
    }

    pub fn album(&self, id: AlbumId) -> Option<&Album> {
        self.albums.iter().find(|a| a.id == id)
    }

    pub fn kind_for(&self, source: Option<&ActiveSource>) -> Option<&AlbumKind> {
        match source? {
            ActiveSource::Album(id) => self.album(*id).map(|a| &a.kind),
            _ => None,
        }
    }

    pub fn create(&mut self, name: String, kind: AlbumKind) -> Option<AlbumId> {
        if self.protected() || name.trim().is_empty() || self.next_id >= END_OF_IDS {
            return None;
        }
        let id = AlbumId(self.next_id);
        self.next_id += 1;
        self.albums.push(Album {
            id,
            name: name.trim().to_owned(),
            kind,
            unknown: UnknownSettings::default(),
        });
        Some(id)
    }

    pub fn roots(&self, source: &ActiveSource, configured: &[Root]) -> Vec<Root> {
        match source {
            ActiveSource::Folder(path) => configured
                .iter()
                .filter(|r| &r.path == path)
                .cloned()
                .collect(),
            ActiveSource::AllPhotos => configured.to_vec(),
            ActiveSource::Album(id) => match self.album(*id).map(|a| &a.kind) {
                Some(AlbumKind::Manual { members }) => members
                    .iter()
                    .filter_map(|p| p.parent())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .map(|path| Root {
                        path: path.to_owned(),
                        subfolders: false,
                    })
                    .collect(),
                Some(AlbumKind::Smart { .. }) => configured.to_vec(),
                None => Vec::new(),
            },
        }
    }

    pub fn contains(&self, source: &ActiveSource, asset: &Asset) -> bool {
        match source {
            ActiveSource::Album(id) => self.album(*id).is_some_and(|a| a.kind.contains(asset)),
            _ => true,
        }
    }
}
