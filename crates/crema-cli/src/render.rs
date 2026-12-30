mod source;

use std::ffi::OsString;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crema_core::{Asset, EditParams};
use crema_io::{Copyright, Dpi, ExportFormat, ExportTarget, JpegQuality, Tags, xmp};
use crema_library::{Border, BorderWidth, MetadataPolicy, Srgb8, contained, develop_for_export};

/// How `crema render` writes its file, matching the export sheet's fields.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options {
    pub metadata: Option<MetadataPolicy>,
    pub quality: Option<JpegQuality>,
    pub long_edge: Option<NonZeroU32>,
    pub border: Option<Border>,
    pub dpi: Dpi,
    pub copyright: Option<Copyright>,
    /// Skip the edit recipe, even when retaining metadata.
    pub ignore_edits: bool,
}

pub fn parse(rest: &[OsString]) -> Result<(PathBuf, Options), String> {
    let mut out = None;
    let mut options = Options::default();
    let (mut border_width, mut border_color) = (None, None);
    let mut words = rest.iter();
    while let Some(flag) = words.next() {
        if flag == "--ignore-edits" {
            options.ignore_edits = true;
            continue;
        }
        let value = words.next().ok_or_else(|| crate::unexpected(&[flag]))?;
        let text = value.to_string_lossy();
        match flag.to_str() {
            Some("--out") => out = Some(PathBuf::from(value)),
            Some("--long-edge") => {
                options.long_edge = Some(
                    text.parse::<NonZeroU32>()
                        .map_err(|_| format!("--long-edge wants a positive number, not {text}"))?,
                )
            }
            Some("--metadata") => {
                if options.metadata.is_some() {
                    return Err("give --metadata only once".into());
                }
                options.metadata = Some(match text.as_ref() {
                    "strip" => MetadataPolicy::Strip,
                    "keep" => MetadataPolicy::Keep,
                    "no-gps" => MetadataPolicy::WithoutGps,
                    _ => {
                        return Err(format!(
                            "--metadata wants strip, no-gps, or keep, not {text}"
                        ));
                    }
                });
            }
            Some("--quality") => {
                if options.quality.is_some() {
                    return Err("give --quality only once".into());
                }
                options.quality = Some(text.parse().ok().and_then(JpegQuality::new).ok_or_else(
                    || format!("--quality wants a number from 1 to 100, not {text}"),
                )?);
            }
            Some("--dpi") => {
                options.dpi = text.parse().ok().and_then(Dpi::new).ok_or_else(|| {
                    format!(
                        "--dpi wants a number from {} to {}, not {text}",
                        Dpi::MIN,
                        Dpi::MAX
                    )
                })?
            }
            Some("--copyright") => {
                let text = value.to_str().ok_or("--copyright is not UTF-8 text")?;
                options.copyright =
                    Some(Copyright::new(text).map_err(|e| format!("--copyright: {e}"))?)
            }
            Some("--border") => {
                border_width = Some(BorderWidth::parse_percent(&text).ok_or_else(|| {
                    format!("--border wants a percent from 0.5 to 10 in tenths, not {text}")
                })?)
            }
            Some("--border-color") => {
                border_color = Some(
                    Srgb8::parse(&text)
                        .ok_or_else(|| format!("--border-color wants #rrggbb, not {text}"))?,
                )
            }
            _ => return Err(crate::unexpected(&[flag, value])),
        }
    }
    options.border = match (border_width, border_color) {
        (Some(width), color) => Some(Border {
            width,
            color: color.unwrap_or(Border::default().color),
        }),
        (None, Some(_)) => return Err("--border-color needs --border".into()),
        (None, None) => None,
    };
    Ok((out.ok_or("render needs --out")?, options))
}

/// Render the named file, even for the JPEG half of a pair. Both halves share edits and XMP.
pub fn run(file: &Path, out: &Path, options: &Options) -> Result<(), String> {
    let format = format_for(out, options.quality)?;
    let target = ExportTarget::new(out).map_err(|e| e.to_string())?;
    let started = Instant::now();
    let policy = options.metadata.unwrap_or(MetadataPolicy::Strip);
    let source = source::Source::open(
        file,
        !options.ignore_edits || policy != MetadataPolicy::Strip,
    )
    .map_err(|e| format!("{}: {e}", file.display()))?;
    let (sidecar, descriptive) =
        read_source(source.asset(), policy).map_err(|e| format!("{}: {e}", file.display()))?;
    let edits = if options.ignore_edits {
        EditParams::default()
    } else {
        if let Some(lock) = sidecar.edits_lock() {
            return Err(format!(
                "{}: its edits cannot be applied: {lock}; --ignore-edits renders it without them",
                file.display()
            ));
        }
        sidecar
            .edits
            .map_err(|e| format!("{}: {e}", file.display()))?
    };
    let read = started.elapsed();

    let t = Instant::now();
    let mut developed = contained(file, || {
        develop_for_export(file, &edits, options.long_edge, options.border, format)
            .map_err(|e| e.to_string())
    })?;
    let develop_time = t.elapsed();

    let t = Instant::now();
    let mut kept = developed.take_exif_metadata(policy);
    if let Some(metadata) = &mut kept {
        metadata.rating = sidecar.rating;
        metadata.keywords = sidecar.keywords;
        metadata.descriptive = descriptive;
    }
    let image = &developed.image;
    let tags = Tags {
        dpi: options.dpi,
        copyright: options.copyright.as_ref(),
        kept: kept.as_ref(),
    };
    contained(file, || {
        target
            .write(image, format, &tags, || {
                source
                    .check()
                    .map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", file.display())))
            })
            .map_err(|e| e.to_string())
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

fn read_source(
    asset: Option<&Asset>,
    policy: MetadataPolicy,
) -> Result<(xmp::Sidecar, xmp::Descriptive), String> {
    let Some(asset) = asset else {
        return Ok(Default::default());
    };
    match policy {
        MetadataPolicy::Strip => xmp::read(asset)
            .map(|sidecar| (sidecar, Default::default()))
            .map_err(|e| {
                format!("its edits cannot be applied: {e}; --ignore-edits renders it without them")
            }),
        MetadataPolicy::Keep | MetadataPolicy::WithoutGps => {
            xmp::read_with_description(asset).map_err(|e| format!("cannot keep metadata: {e}"))
        }
    }
}

fn ms(d: std::time::Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn format_for(out: &Path, quality: Option<JpegQuality>) -> Result<ExportFormat, String> {
    let ext = out
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" => Ok(ExportFormat::Jpeg(quality.unwrap_or_default())),
        _ if quality.is_some() => Err(format!("{}: --quality needs a JPEG output", out.display())),
        "png" => Ok(ExportFormat::Png),
        "tif" | "tiff" => Ok(ExportFormat::Tiff16),
        _ => Err(format!(
            "{}: the output must end in .jpg, .png, or .tif",
            out.display()
        )),
    }
}
