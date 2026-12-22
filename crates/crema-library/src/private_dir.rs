use std::fs;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

/// Creates `dir` and its missing parents for this user alone, as the XDG base directory
/// specification asks. Thumbnails are copies of the photos and settings name their folders,
/// so neither may be easier to read than the photos are. A folder that exists keeps its mode.
pub fn create(dir: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}
