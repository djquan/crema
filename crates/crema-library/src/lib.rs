//! The library on disk: folder roots scanned into assets with their metadata, cached
//! thumbnails, the config file, and exports.

mod border;
mod config;
mod culling;
mod export;
mod journal;
mod keybook;
mod log;
mod models;
mod organization;
mod people;
mod pool;
mod private_dir;
mod recognition;
mod relocate;
mod scan;
mod sightings;
mod stored_path;
mod thumb_files;
mod thumbs;

pub use border::{Border, BorderWidth, Srgb8, add_border};
pub use config::{
    AfterExport, Config, ConfigError, ConfigLease, Dirs, ExportDefaults, ExportKind, Loaded,
    MetadataPolicy, UnknownSettings, WindowPlacement, default_export_folder,
};
pub use crema_vision::Species;
pub use culling::{Burst, Culler, Faces};
pub use export::{
    ExportItem, ExportSettings, NameFields, NamePattern, PatternError, contained, develop,
    export_batch, extension, write_new,
};
pub use journal::{
    Current, FileStamp, Journal, Kept, Note, OpenedJournal, Past, Unsaved, Verdict, check_kept,
};
pub use keybook::{Fingerprint, KeyBook};
pub use models::{ModelError, ModelFile, ModelStore, PET_FILES, PeopleModel, Recognition};
pub use people::{Being, People, PeopleError, Person, PersonId, Spot};
pub use pool::{
    JobPanicked, PoolResults, PriorityPool, Work, caught, panic_message, thumb_workers,
};
pub use recognition::{
    Cast, EyesError, Index, Known, Progress, Stranger, cut_out, look_through, open_eyes, photos,
    unseen,
};
pub use relocate::{
    Bounds, LARGEST_HASHED, Learned, Left, Look, Repair, Report, Request, Searched, learn, look,
};
pub use scan::{
    BATCH_ASSETS, DirBatch, Listing, Problem, Root, ScanWarning, Scanned, Walk, asset_of, scan,
    walk,
};
pub use sightings::{PhotoKey, PhotoKeys, Sightings, Subject};
pub use thumbs::{THUMB_EDGE, ThumbCache, ThumbError, ThumbSource, Thumbnail, image_orientation};

pub use organization::{ActiveSource, Album, AlbumId, AlbumKind, Organization, SmartRules};
