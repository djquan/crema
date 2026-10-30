//! The library on disk: folder roots scanned into assets with their metadata, and cached
//! thumbnails, and the config file.

mod config;
mod pool;
mod scan;
mod thumbs;

pub use config::{Config, ConfigError, Dirs, ExportDefaults, ExportKind};
pub use pool::{
    JobPanicked, PoolResults, PriorityPool, THUMB_WORKERS, ThumbPool, ThumbResult, thumb_pool,
};
pub use scan::{
    BATCH_ASSETS, DirBatch, Listing, Problem, Root, ScanWarning, Scanned, Walk, asset_of, scan,
    walk,
};
pub use thumbs::{THUMB_EDGE, ThumbCache, ThumbError, ThumbSource, Thumbnail};
