//! The library on disk: folder roots scanned into assets with their metadata, and cached
//! thumbnails.

mod pool;
mod scan;
mod thumbs;

pub use pool::{PriorityPool, THUMB_WORKERS, ThumbPool, ThumbResult, thumb_pool};
pub use scan::{
    DirBatch, Listing, Problem, Root, ScanWarning, Scanned, Walk, scan, sidecar_collisions, walk,
};
pub use thumbs::{THUMB_EDGE, ThumbCache, ThumbError, ThumbSource, Thumbnail};
