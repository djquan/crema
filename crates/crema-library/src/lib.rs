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
mod presets;
mod private_dir;
mod readings;
mod recognition;
mod relocate;
mod scan;
mod sightings;
mod stored_path;
mod thumb_files;
mod thumbs;
mod volume;

#[cfg(test)]
#[path = "../../../tests/temp_dir.rs"]
mod testing;

pub use border::{Border, BorderWidth, Srgb8, add_border};
pub use config::{
    AfterExport, Config, ConfigError, ConfigLease, Dirs, ExportDefaults, ExportKind, Loaded,
    MetadataPolicy, UnknownSettings, WindowPlacement, default_export_folder,
};
pub use crema_io::image_orientation;
pub use crema_vision::{Cutter, Species};
pub use culling::{Burst, BurstSource, Culler, Faces};
pub use export::{
    Developed, ExportItem, ExportSettings, NameFields, NamePattern, PatternError, contained,
    develop, develop_for_export, export_batch, extension, write_new,
};
pub use journal::{Current, Journal, Kept, Note, OpenedJournal, Verdict, check_kept};
pub use keybook::{Chosen, KeyBook, Membership};
pub use models::{ModelError, ModelFile, ModelStore, PET_FILES, PeopleModel, Recognition, SUBJECT};
pub use people::{Being, People, PeopleError, Person, PersonId, Spot};
pub use pool::{
    JobPanicked, PoolResults, PriorityPool, Work, caught, panic_message, thumb_workers,
};
pub use presets::{Preset, PresetError, PresetSections, Presets};
pub use recognition::{
    Cast, EyesError, Index, Known, Progress, Stranger, cut_out, look_through, open_cutter,
    open_eyes, photos, unseen,
};
pub use relocate::{Bounds, LARGEST_HASHED, Left, Repair, Report, Request, Searched, look};
pub use scan::{
    BATCH_ASSETS, DirBatch, Listing, Problem, Root, ScanWarning, Scanned, Walk, asset_of,
    assets_in, scan, scan_photos, walk,
};
pub use sightings::{PhotoKey, PhotoKeys, Sightings, Subject};
pub use thumbs::{THUMB_EDGE, ThumbCache, ThumbError, ThumbSource, Thumbnail};

pub use organization::{ActiveSource, Album, AlbumId, AlbumKind, Organization, SmartRules};
