use std::error::Error;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crema_core::EditParams;
use crema_io::{Extent, decode_extent};
use crema_pipeline::{OutputSpec, auto_adjust, orient, render};
use image::{Rgba, RgbaImage};

fn main() -> Result<(), Box<dyn Error>> {
    crema_io::silence_contained_panics();
    let mut args = std::env::args_os().skip(1);
    let out = PathBuf::from(
        args.next()
            .ok_or("usage: auto_review <new-output-dir> <photo>...")?,
    );
    let files = args.map(PathBuf::from).collect::<Vec<_>>();
    if files.is_empty() {
        return Err("supply at least one photo".into());
    }
    if files.len() > 64 {
        return Err("review at most 64 photos per contact sheet".into());
    }
    let parent = out.parent().unwrap_or(Path::new(".")).canonicalize()?;
    for file in &files {
        let source = file.canonicalize()?;
        if parent.starts_with(source.parent().ok_or("photo has no parent")?) {
            return Err("the output must be outside every original photo folder".into());
        }
    }
    fs::create_dir(&out)?;
    let mut report = String::from(
        "file\tms\texposure_ev\thighlights\tshadows\tmidtones\trecovery\tcontrast\tvibrancy\tbefore_mean\tafter_mean\n",
    );
    let mut sheet = RgbaImage::from_pixel(768, 256 * files.len() as u32, Rgba([25, 25, 25, 255]));
    for (i, file) in files.iter().enumerate() {
        let decoded = decode_extent(file, Extent::LongEdge(1024))?;
        if let Some(damage) = decoded.damage {
            return Err(format!("{}: {damage}", file.display()).into());
        }
        let image = orient(&decoded.image, decoded.exif.orientation);
        let context = EditParams::default();
        let before = render(&image, &context, OutputSpec::LongEdge(768));
        let start = Instant::now();
        let result = auto_adjust(&image, &context)
            .ok_or_else(|| format!("{}: no usable tones", file.display()))?;
        let elapsed = start.elapsed().as_secs_f64() * 1000.0;
        let mut edits = context;
        edits.tone.enabled = true;
        edits.tone.params = result.tone;
        edits.enhance.enabled = true;
        edits.enhance.params = result.enhance;
        assert_eq!(
            auto_adjust(&image, &edits),
            Some(result),
            "Auto must be stable"
        );
        let after = render(&image, &edits, OutputSpec::LongEdge(768));
        let mean = |rgba: &[u8]| {
            rgba.as_chunks::<4>()
                .0
                .iter()
                .map(|p| {
                    0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2])
                })
                .sum::<f64>()
                / (rgba.len() / 4) as f64
        };
        writeln!(
            report,
            "{}\t{elapsed:.1}\t{:.3}\t{:.3}\t{:.3}\t{:.3}\t{:.3}\t{:.3}\t{:.3}\t{:.2}\t{:.2}",
            file.display(),
            result.tone.exposure_ev,
            result.tone.highlights,
            result.tone.shadows,
            result.tone.midtones,
            result.tone.recovery,
            result.enhance.contrast,
            result.enhance.vibrancy,
            mean(&before.rgba8),
            mean(&after.rgba8)
        )?;
        let before = RgbaImage::from_raw(before.width, before.height, before.rgba8)
            .ok_or("before dimensions do not match")?;
        let after = RgbaImage::from_raw(after.width, after.height, after.rgba8)
            .ok_or("after dimensions do not match")?;
        before.save(out.join(format!("{i:02}-before.png")))?;
        after.save(out.join(format!("{i:02}-auto.png")))?;
        for (col, image) in [before, after].iter().enumerate() {
            let thumb = image::imageops::thumbnail(image, 384, 256);
            image::imageops::overlay(
                &mut sheet,
                &thumb,
                (col as i64 * 384) + i64::from(384 - thumb.width()) / 2,
                i as i64 * 256 + i64::from(256 - thumb.height()) / 2,
            );
        }
    }
    sheet.save(out.join("before-auto.png"))?;
    fs::write(out.join("report.tsv"), &report)?;
    print!("{report}");
    Ok(())
}
