use std::num::NonZeroU32;
use std::path::Path;
use std::time::Instant;

use crema_core::EditParams;
use crema_io::{ExportFormat, JpegQuality, Rgb16Image, decode, export, xmp};
use crema_pipeline::{OutputSpec, orient, render16};

/// Decodes `file`, applies the edits in its asset's sidecar, and exports to `out` in the
/// format its extension names. The given file is rendered even when it is the JPEG half of a
/// pair, with the pair's shared edits.
pub fn run(file: &Path, out: &Path, long_edge: Option<NonZeroU32>) -> Result<(), String> {
    let format = format_for(out)?;
    let started = Instant::now();
    let asset = crate::tag::asset(file)?;
    let edits = match xmp::read(&asset) {
        Ok(sidecar) => sidecar.edits.unwrap_or_else(|e| {
            eprintln!(
                "crema: {}: {e}; rendering without edits",
                asset.sidecar_path().display()
            );
            EditParams::default()
        }),
        Err(e) => {
            eprintln!("crema: {e}; rendering without edits");
            EditParams::default()
        }
    };
    let read = started.elapsed();

    let t = Instant::now();
    let decoded = decode(file).map_err(|e| e.to_string())?;
    let decode_time = t.elapsed();

    let t = Instant::now();
    let upright = orient(&decoded.image, decoded.exif.orientation);
    let spec = long_edge.map_or(OutputSpec::Full, |edge| OutputSpec::LongEdge(edge.get()));
    let rendered = render16(&upright, &edits, spec);
    let render_time = t.elapsed();

    let t = Instant::now();
    let image = Rgb16Image::new(rendered.width, rendered.height, rendered.rgb16)
        .expect("render16 returns three samples per pixel");
    export(&image, format, out).map_err(|e| e.to_string())?;
    let export_time = t.elapsed();

    let enabled = edits.enabled().iter().filter(|e| **e).count();
    println!(
        "{} -> {} ({}x{}, {enabled} edit modules on)",
        file.display(),
        out.display(),
        image.width(),
        image.height()
    );
    println!(
        "sidecar {:.0} ms, decode {:.0} ms, render {:.0} ms, export {:.0} ms, total {:.0} ms",
        ms(read),
        ms(decode_time),
        ms(render_time),
        ms(export_time),
        ms(started.elapsed())
    );
    Ok(())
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
