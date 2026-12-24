use std::num::NonZeroU32;
use std::path::Path;
use std::time::Instant;

use crema_core::{Asset, EditParams};
use crema_io::{Copyright, Dpi, ExportFormat, JpegQuality, Tags, export, xmp};
use crema_library::{Border, contained, develop_for_export};

/// How `crema render` writes its file, matching the export sheet's fields.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options {
    pub long_edge: Option<NonZeroU32>,
    pub border: Option<Border>,
    pub dpi: Dpi,
    pub copyright: Option<Copyright>,
    /// Develops as if the photo had no sidecar.
    pub ignore_edits: bool,
}

/// Develops `file` with the edits in its asset's sidecar, the way the app's export does, and
/// exports to `out` in the format its extension names, with no source metadata. The given
/// file is rendered even when it is the JPEG half of a pair, with the pair's shared edits.
/// Edits that cannot be read or applied whole stop it, unless `options` ignores them.
pub fn run(file: &Path, out: &Path, options: &Options) -> Result<(), String> {
    let format = format_for(out)?;
    crema_io::ensure_destination_free(out).map_err(|e| e.to_string())?;
    let started = Instant::now();
    let asset = crate::tag::asset(file)?;
    let edits = if options.ignore_edits {
        EditParams::default()
    } else {
        saved_edits(&asset).map_err(|e| {
            format!(
                "{}: its edits cannot be applied: {e}; --ignore-edits renders it without them",
                file.display()
            )
        })?
    };
    let read = started.elapsed();

    let t = Instant::now();
    let developed = contained(file, || {
        develop_for_export(file, &edits, options.long_edge, options.border, format)
            .map_err(|e| e.to_string())
    })?;
    let develop_time = t.elapsed();
    let image = &developed.image;

    let t = Instant::now();
    let tags = Tags {
        dpi: options.dpi,
        copyright: options.copyright.as_ref(),
        kept: None,
    };
    contained(file, || {
        export(image, format, &tags, out).map_err(|e| e.to_string())
    })?;
    let export_time = t.elapsed();

    let unedited = EditParams::default().enabled();
    let enabled = edits
        .enabled()
        .iter()
        .zip(unedited)
        .filter(|(now, was)| *now != was)
        .count();
    println!(
        "{} -> {} ({}x{}, {enabled} edit modules on)",
        file.display(),
        out.display(),
        image.width(),
        image.height()
    );
    println!(
        "sidecar {:.0} ms, decode and render {:.0} ms, export {:.0} ms, total {:.0} ms",
        ms(read),
        ms(develop_time),
        ms(export_time),
        ms(started.elapsed())
    );
    Ok(())
}

/// The edits in the asset's sidecar. Edits this version cannot apply whole are an error, since
/// a script would take the wrong picture for the right one.
fn saved_edits(asset: &Asset) -> Result<EditParams, String> {
    let sidecar = xmp::read(asset).map_err(|e| e.to_string())?;
    match sidecar.edits_lock() {
        Some(lock) => Err(lock.to_string()),
        None => sidecar.edits.map_err(|e| e.to_string()),
    }
}

fn ms(d: std::time::Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn format_for(out: &Path) -> Result<ExportFormat, String> {
    let ext = out
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" => Ok(ExportFormat::Jpeg(
            JpegQuality::new(90).expect("90 is a valid quality"),
        )),
        "png" => Ok(ExportFormat::Png),
        "tif" | "tiff" => Ok(ExportFormat::Tiff16),
        _ => Err(format!(
            "{}: the output must end in .jpg, .png, or .tif",
            out.display()
        )),
    }
}
