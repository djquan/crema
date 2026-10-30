//! The library on disk: folder roots scanned into assets with their metadata.

mod scan;

pub use scan::{
    DirBatch, Listing, Problem, Root, ScanWarning, Scanned, Walk, scan, sidecar_collisions, walk,
};
