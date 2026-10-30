//! The library on disk: folder roots scanned into assets with their metadata, cached
//! thumbnails, the config file, and exports.

mod config;
mod export;
mod pool;
mod scan;
mod thumbs;

pub use config::{
    AfterExport, Config, ConfigError, Dirs, ExportDefaults, ExportKind, MetadataPolicy,
    WindowPlacement, default_export_folder,
};
pub use export::{
    ExportItem, ExportSettings, NameFields, NamePattern, PatternError, develop, export_batch,
    export_item, extension, write_new,
};
pub use pool::{JobPanicked, PoolResults, PriorityPool, THUMB_WORKERS};
pub use scan::{
    BATCH_ASSETS, DirBatch, Listing, Problem, Root, ScanWarning, Scanned, Walk, asset_of, scan,
    walk,
};
pub use thumbs::{THUMB_EDGE, ThumbCache, ThumbError, ThumbSource, Thumbnail, image_orientation};
