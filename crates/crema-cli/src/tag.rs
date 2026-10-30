use std::path::Path;

use crema_core::Asset;
use crema_io::xmp::{self, SidecarChange};
use crema_library::asset_of;

/// The asset `file` belongs to, so either half of a pair resolves to the pair.
pub fn asset(file: &Path) -> Result<Asset, String> {
    asset_of(file)
        .map_err(|e| format!("{}: {e}", file.display()))?
        .ok_or_else(|| format!("{}: not an image Crema reads", file.display()))
}

/// Writes a rating or flag to the asset's one `STEM.xmp` sidecar.
pub fn run(file: &Path, change: SidecarChange) -> Result<(), String> {
    let asset = asset(file)?;
    xmp::write(&asset, &change).map_err(|e| e.to_string())?;
    println!("{}", asset.sidecar_path().display());
    Ok(())
}
