use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crema_core::{Asset, BaseLook, EditParams, LinearImage, Referred, group_into_assets};
use crema_io::{Extent, decode_extent, embedded_preview, write_atomically};
use crema_library::image_orientation;
use crema_pipeline::{OutputSpec, orient, render, render_linear};
use image::{DynamicImage, ImageReader, RgbImage};

/// Long edge of the compared images. A camera preview is 1616 wide on a Sony; shrinking
/// both sides to this keeps a cached develop at 2 MB.
const EDGE: u32 = 512;
const CACHE_MAGIC: &[u8] = b"crema-lookcheck-3\n";

/// The output transform to measure: the default base look, another look to try, or none,
/// which shows a RAW as if it were display-referred.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Look {
    Default,
    None,
    Custom(BaseLook),
}

impl Look {
    /// `none`, or `exposure_ev,contrast,skew,white`.
    pub fn parse(text: &str) -> Result<Look, String> {
        if text == "none" {
            return Ok(Look::None);
        }
        let numbers: Vec<f32> = text
            .split(',')
            .map(|n| n.trim().parse::<f32>())
            .collect::<Result<_, _>>()
            .map_err(|_| format!("--look wants none or four numbers, not {text}"))?;
        match numbers[..] {
            [exposure_ev, contrast, skew, white] => {
                BaseLook::new(exposure_ev, contrast, skew, white)
                    .map(Look::Custom)
                    .ok_or_else(|| {
                        format!(
                            "--look {text}: contrast and skew must be positive and white above 0.18"
                        )
                    })
            }
            _ => Err(format!("--look wants none or four numbers, not {text}")),
        }
    }

    /// The referred state a RAW gets, keeping its own baseline exposure on top.
    fn referred(self, baseline_ev: f32) -> Referred {
        match self {
            Look::Default => Referred::Scene(BaseLook::default().plus_exposure(baseline_ev)),
            Look::None => Referred::Display,
            Look::Custom(look) => Referred::Scene(look.plus_exposure(baseline_ev)),
        }
    }
}

/// Compares the default develop of every RAW under `dir` that has a reference (its embedded
/// preview, else the JPEG it is paired with) against that reference, and prints the mean
/// luma and per-channel differences plus the earth mover's distance between the luma
/// histograms, per file and per camera. `limit` takes every k-th asset so a sample spans the
/// folder; `cache` keeps the scene-linear develops so a rerun with another `look` skips the
/// decodes.
pub fn run(
    dir: &Path,
    limit: Option<usize>,
    cache: Option<&Path>,
    look: Look,
) -> Result<(), String> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|p| p.is_file())
        .collect();
    paths.sort();
    let raws: Vec<Asset> = group_into_assets(paths)
        .into_iter()
        .filter(|asset| asset.primary().format().is_raw())
        .collect();
    let sample = stride(&raws, limit);

    let mut rows = Vec::new();
    let mut without_reference = 0;
    for asset in sample {
        let primary = asset.primary().path();
        let name = primary
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let pair = match reference(asset, cache) {
            Ok(Some(pair)) => pair,
            Ok(None) => {
                without_reference += 1;
                continue;
            }
            Err(e) => {
                eprintln!("crema: {name}: {e}");
                continue;
            }
        };
        let develop = pair.develop.with_referred(look.referred(pair.baseline_ev));
        let rendered = render(&develop, &EditParams::default(), OutputSpec::Full);
        let row = Row {
            camera: pair.camera,
            diff: compare(&rendered.rgba8, 4, pair.reference.as_raw(), 3),
        };
        println!(
            "{name:<28} {:<22} {} ({})",
            row.camera,
            row.diff,
            match pair.source {
                ReferenceSource::Preview => "preview",
                ReferenceSource::PairedJpeg => "paired jpeg",
            }
        );
        rows.push(row);
    }
    print!("{}", summary(&rows, without_reference));
    println!(
        "look {}",
        match look {
            Look::Default => format!("{:?} (default)", BaseLook::default()),
            Look::None => "none".to_string(),
            Look::Custom(look) => format!("{look:?}"),
        }
    );
    Ok(())
}

/// Every k-th element so that about `limit` remain, the whole slice when `limit` is `None`
/// or already covers it.
fn stride<T>(items: &[T], limit: Option<usize>) -> Vec<&T> {
    let limit = limit.unwrap_or(items.len()).max(1);
    let step = items.len().div_ceil(limit).max(1);
    items.iter().step_by(step).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ReferenceSource {
    Preview,
    PairedJpeg,
}

/// A RAW's scene-linear default develop beside the camera's own rendering of it, both
/// upright at the same size, and the baseline exposure the file states.
struct Pair {
    camera: String,
    source: ReferenceSource,
    reference: RgbImage,
    develop: LinearImage,
    baseline_ev: f32,
}

fn reference(asset: &Asset, cache: Option<&Path>) -> Result<Option<Pair>, String> {
    let primary = asset.primary().path();
    let key = cache.map(|dir| cache_key(dir, asset)).transpose()?;
    if let Some(key) = &key
        && let Some(pair) = load_cached(key)?
    {
        return Ok(Some(pair));
    }
    let (reference, source) = match embedded_preview(primary).map_err(|e| e.to_string())? {
        Some(preview) => {
            let mut image = DynamicImage::ImageRgb8(preview.image);
            image.apply_orientation(image_orientation(preview.orientation));
            (shrink(image), ReferenceSource::Preview)
        }
        None => match asset {
            Asset::Pair { jpeg, .. } => (encoded(jpeg.path())?, ReferenceSource::PairedJpeg),
            Asset::Single { .. } => return Ok(None),
        },
    };
    let (develop, camera, baseline_ev) = develop(primary, reference.dimensions())?;
    let pair = Pair {
        camera,
        source,
        reference,
        develop,
        baseline_ev,
    };
    if let Some(key) = &key {
        store_cached(key, &pair)?;
    }
    Ok(Some(pair))
}

/// The default scene-linear develop of a RAW, upright at `size`, with its camera model and
/// the exposure its file adds to the base look.
fn develop(path: &Path, size: (u32, u32)) -> Result<(LinearImage, String, f32), String> {
    let decoded = decode_extent(path, Extent::LongEdge(EDGE * 2)).map_err(|e| e.to_string())?;
    let upright = orient(&decoded.image, decoded.exif.orientation);
    let develop = render_linear(
        &upright,
        &EditParams::default(),
        OutputSpec::Exact {
            width: size.0,
            height: size.1,
        },
    );
    let baseline_ev = match decoded.image.referred {
        Referred::Scene(look) => look.exposure_ev() - BaseLook::default().exposure_ev(),
        Referred::Display => 0.0,
    };
    let camera = decoded
        .exif
        .camera
        .map(|c| c.model)
        .unwrap_or_else(|| "unknown".to_string());
    Ok((develop, camera, baseline_ev))
}

/// A JPEG decoded with its own EXIF orientation applied.
fn encoded(path: &Path) -> Result<RgbImage, String> {
    let error = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let mut decoder = ImageReader::open(path)
        .map_err(|e| error(&e))?
        .with_guessed_format()
        .map_err(|e| error(&e))?
        .into_decoder()
        .map_err(|e| error(&e))?;
    let orientation = image::ImageDecoder::orientation(&mut decoder).map_err(|e| error(&e))?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(|e| error(&e))?;
    image.apply_orientation(orientation);
    Ok(shrink(image))
}

fn shrink(image: DynamicImage) -> RgbImage {
    if image.width().max(image.height()) > EDGE {
        image.thumbnail(EDGE, EDGE).into_rgb8()
    } else {
        image.into_rgb8()
    }
}

/// `dir/<blake3 of the asset's paths, sizes, and mtimes>`, the stem of its two cache files.
fn cache_key(dir: &Path, asset: &Asset) -> Result<PathBuf, String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(CACHE_MAGIC);
    hasher.update(&EDGE.to_le_bytes());
    for file in asset.files() {
        let meta =
            fs::metadata(file.path()).map_err(|e| format!("{}: {e}", file.path().display()))?;
        let mtime = meta
            .modified()
            .map_err(|e| format!("{}: {e}", file.path().display()))?
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        hasher.update(file.path().as_os_str().as_encoded_bytes());
        hasher.update(&meta.len().to_le_bytes());
        hasher.update(&mtime.as_nanos().to_le_bytes());
    }
    Ok(dir.join(hasher.finalize().to_hex().as_str()))
}

fn reference_path(key: &Path) -> PathBuf {
    key.with_extension("png")
}

fn develop_path(key: &Path) -> PathBuf {
    key.with_extension("linear")
}

/// The `.linear` file: the magic, the source kind, the camera model, the baseline exposure
/// and size, then f32 little-endian RGB samples, scene-linear with no look applied.
fn store_cached(key: &Path, pair: &Pair) -> Result<(), String> {
    let dir = key.parent().unwrap_or(Path::new(""));
    fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(CACHE_MAGIC);
    bytes.push(match pair.source {
        ReferenceSource::Preview => b'p',
        ReferenceSource::PairedJpeg => b'j',
    });
    bytes.extend_from_slice(pair.camera.as_bytes());
    bytes.push(b'\n');
    bytes.extend_from_slice(&pair.baseline_ev.to_le_bytes());
    bytes.extend_from_slice(&pair.develop.width.to_le_bytes());
    bytes.extend_from_slice(&pair.develop.height.to_le_bytes());
    for v in pair.develop.pixels.iter().flatten() {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    let io_error = |e: io::Error| format!("{}: {e}", key.display());
    write_atomically(&develop_path(key), &bytes).map_err(io_error)?;
    let mut png = Vec::new();
    pair.reference
        .write_to(&mut io::Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|e| format!("{}: {e}", key.display()))?;
    write_atomically(&reference_path(key), &png).map_err(io_error)
}

fn load_cached(key: &Path) -> Result<Option<Pair>, String> {
    let Ok(mut file) = fs::File::open(develop_path(key)) else {
        return Ok(None);
    };
    let bad = || format!("{}: not a lookcheck cache file", key.display());
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|e| format!("{}: {e}", key.display()))?;
    let rest = bytes.strip_prefix(CACHE_MAGIC).ok_or_else(bad)?;
    let (source, rest) = rest.split_first().ok_or_else(bad)?;
    let source = match source {
        b'p' => ReferenceSource::Preview,
        b'j' => ReferenceSource::PairedJpeg,
        _ => return Err(bad()),
    };
    let newline = rest.iter().position(|b| *b == b'\n').ok_or_else(bad)?;
    let camera = String::from_utf8(rest[..newline].to_vec()).map_err(|_| bad())?;
    let rest = &rest[newline + 1..];
    let (header, samples) = rest.split_at_checked(12).ok_or_else(bad)?;
    let baseline_ev = f32::from_le_bytes(header[..4].try_into().expect("four bytes"));
    let width = u32::from_le_bytes(header[4..8].try_into().expect("four bytes"));
    let height = u32::from_le_bytes(header[8..].try_into().expect("four bytes"));
    let (chunks, tail) = samples.as_chunks::<12>();
    if !tail.is_empty() {
        return Err(bad());
    }
    let pixels = chunks
        .iter()
        .map(|c| {
            [
                f32::from_le_bytes(c[0..4].try_into().expect("four bytes")),
                f32::from_le_bytes(c[4..8].try_into().expect("four bytes")),
                f32::from_le_bytes(c[8..12].try_into().expect("four bytes")),
            ]
        })
        .collect();
    let develop = LinearImage::new(width, height, pixels).ok_or_else(bad)?;
    let reference = image::open(reference_path(key))
        .map_err(|e| format!("{}: {e}", key.display()))?
        .into_rgb8();
    if reference.dimensions() != (width, height) {
        return Err(bad());
    }
    Ok(Some(Pair {
        camera,
        source,
        reference,
        develop,
        baseline_ev,
    }))
}

/// How a develop differs from its reference, in 8-bit code values.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Diff {
    /// Develop minus reference, mean luma.
    luma: f64,
    rgb: [f64; 3],
    /// Earth mover's distance between the luma histograms.
    emd: f64,
}

impl std::fmt::Display for Diff {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "luma {:>6.1}  rgb {:>6.1} {:>6.1} {:>6.1}  emd {:>5.1}",
            self.luma, self.rgb[0], self.rgb[1], self.rgb[2], self.emd
        )
    }
}

fn luma(p: &[u8]) -> f64 {
    0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2])
}

/// `a` and `b` hold the same number of pixels, `a_stride` and `b_stride` samples apart.
fn compare(a: &[u8], a_stride: usize, b: &[u8], b_stride: usize) -> Diff {
    let pixels = a.len() / a_stride;
    assert_eq!(pixels, b.len() / b_stride, "same pixel count");
    let n = pixels.max(1) as f64;
    let mut diff = Diff::default();
    let mut hist_a = [0.0f64; 256];
    let mut hist_b = [0.0f64; 256];
    for (pa, pb) in a.chunks_exact(a_stride).zip(b.chunks_exact(b_stride)) {
        for c in 0..3 {
            diff.rgb[c] += (f64::from(pa[c]) - f64::from(pb[c])) / n;
        }
        let (la, lb) = (luma(pa), luma(pb));
        diff.luma += (la - lb) / n;
        hist_a[(la.round() as usize).min(255)] += 1.0 / n;
        hist_b[(lb.round() as usize).min(255)] += 1.0 / n;
    }
    diff.emd = emd(&hist_a, &hist_b);
    diff
}

/// Earth mover's distance between two normalized histograms over the same bins, in bins.
fn emd(a: &[f64; 256], b: &[f64; 256]) -> f64 {
    let mut carried = 0.0;
    let mut total = 0.0;
    for (x, y) in a.iter().zip(b) {
        carried += x - y;
        total += carried.abs();
    }
    total
}

struct Row {
    camera: String,
    diff: Diff,
}

#[derive(Default)]
struct Aggregate {
    n: usize,
    luma: f64,
    abs_luma: f64,
    rgb: [f64; 3],
    emd: f64,
}

impl Aggregate {
    fn add(&mut self, diff: &Diff) {
        self.n += 1;
        self.luma += diff.luma;
        self.abs_luma += diff.luma.abs();
        for c in 0..3 {
            self.rgb[c] += diff.rgb[c];
        }
        self.emd += diff.emd;
    }

    fn line(&self, label: &str) -> String {
        let n = self.n.max(1) as f64;
        format!(
            "{label:<24} {:>5}  luma {:>6.1}  |luma| {:>5.1}  rgb {:>6.1} {:>6.1} {:>6.1}  emd {:>5.1}\n",
            self.n,
            self.luma / n,
            self.abs_luma / n,
            self.rgb[0] / n,
            self.rgb[1] / n,
            self.rgb[2] / n,
            self.emd / n
        )
    }
}

fn summary(rows: &[Row], without_reference: usize) -> String {
    let mut cameras: BTreeMap<&str, Aggregate> = BTreeMap::new();
    let mut all = Aggregate::default();
    for row in rows {
        cameras.entry(&row.camera).or_default().add(&row.diff);
        all.add(&row.diff);
    }
    let mut out = String::new();
    let _ = writeln!(
        out,
        "\n{:<24} {:>5}  develop minus reference, 8-bit",
        "camera", "n"
    );
    for (camera, aggregate) in &cameras {
        out.push_str(&aggregate.line(camera));
    }
    out.push_str(&all.line("all"));
    let _ = writeln!(out, "no reference {without_reference}");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crema_core::Orientation;

    #[test]
    fn stride_spreads_the_sample_over_the_whole_list() {
        let items: Vec<u32> = (0..10).collect();
        assert_eq!(stride(&items, Some(3)), [&0, &4, &8]);
        assert_eq!(stride(&items, Some(5)), [&0, &2, &4, &6, &8]);
        assert_eq!(stride(&items, Some(100)).len(), 10);
        assert_eq!(stride(&items, None).len(), 10);
        assert_eq!(stride(&items, Some(0)), [&0]);
        assert!(stride::<u32>(&[], Some(3)).is_empty());
    }

    #[test]
    fn look_parses_none_and_four_numbers() {
        assert_eq!(Look::parse("none"), Ok(Look::None));
        assert_eq!(
            Look::parse("0.5, 1.3,1.1,1"),
            Ok(Look::Custom(BaseLook::new(0.5, 1.3, 1.1, 1.0).unwrap()))
        );
        for bad in [
            "",
            "default",
            "1,2,3",
            "1,2,3,4,5",
            "0,0,1,1",
            "0,1,1,0.1",
            "a,b,c,d",
        ] {
            assert!(Look::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_file_baseline_rides_on_every_look_but_none() {
        let custom = BaseLook::new(0.5, 1.3, 1.1, 1.0).unwrap();
        assert_eq!(
            Look::Custom(custom).referred(2.0),
            Referred::Scene(BaseLook::new(2.5, 1.3, 1.1, 1.0).unwrap())
        );
        assert_eq!(
            Look::Default.referred(1.0),
            Referred::Scene(BaseLook::default().plus_exposure(1.0))
        );
        assert_eq!(Look::None.referred(3.0), Referred::Display);
    }

    #[test]
    fn emd_is_zero_for_equal_histograms_and_the_shift_for_a_moved_spike() {
        let mut a = [0.0; 256];
        let mut b = [0.0; 256];
        a[10] = 1.0;
        b[10] = 1.0;
        assert_eq!(emd(&a, &b), 0.0);
        b[10] = 0.0;
        b[40] = 1.0;
        assert_eq!(emd(&a, &b), 30.0);
        b[40] = 0.5;
        b[20] = 0.5;
        assert_eq!(emd(&a, &b), 20.0);
    }

    #[test]
    fn compare_reports_signed_means_and_handles_strides() {
        let a = [10u8, 20, 30, 255, 50, 60, 70, 255];
        let b = [0u8, 0, 0, 50, 60, 70];
        let diff = compare(&a, 4, &b, 3);
        assert_eq!(diff.rgb, [5.0, 10.0, 15.0]);
        assert!((diff.luma - (luma(&[10, 20, 30]) - luma(&[0, 0, 0])) / 2.0).abs() < 1e-9);
        assert!(diff.emd > 0.0);
        assert_eq!(compare(&a, 4, &a, 4), Diff::default());
    }

    #[test]
    fn summary_groups_by_camera() {
        let rows = vec![
            Row {
                camera: "A".into(),
                diff: Diff {
                    luma: -10.0,
                    rgb: [-1.0, -2.0, -3.0],
                    emd: 12.0,
                },
            },
            Row {
                camera: "A".into(),
                diff: Diff {
                    luma: 6.0,
                    rgb: [1.0, 2.0, 3.0],
                    emd: 8.0,
                },
            },
            Row {
                camera: "B".into(),
                diff: Diff {
                    luma: 1.0,
                    rgb: [0.0; 3],
                    emd: 1.0,
                },
            },
        ];
        let text = summary(&rows, 2);
        let line = |label: &str| {
            text.lines()
                .find(|l| l.starts_with(label))
                .unwrap_or_else(|| panic!("{label} in {text}"))
                .split_whitespace()
                .map(String::from)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            line("A ")[1..],
            [
                "2", "luma", "-2.0", "|luma|", "8.0", "rgb", "0.0", "0.0", "0.0", "emd", "10.0"
            ]
        );
        assert_eq!(line("B ")[1], "1");
        assert_eq!(line("all")[1], "3");
        assert_eq!(line("all")[3], "-1.0");
        assert!(text.ends_with("no reference 2\n"));
    }

    fn fixture(name: &str) -> PathBuf {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/raw")
            .join(name);
        assert!(
            path.is_file(),
            "missing fixture {}: run scripts/fetch-fixtures.sh",
            path.display()
        );
        path
    }

    /// The full-size rendering Apple stores as an iPhone DNG's IFD0: one JPEG strip.
    fn apple_rendering(path: &Path) -> RgbImage {
        let bytes = fs::read(path).unwrap();
        let big = match &bytes[..4] {
            b"MM\0*" => true,
            b"II*\0" => false,
            other => panic!("not a TIFF: {other:?}"),
        };
        let u16_at = |at: usize| {
            let b = [bytes[at], bytes[at + 1]];
            if big {
                u16::from_be_bytes(b)
            } else {
                u16::from_le_bytes(b)
            }
        };
        let u32_at = |at: usize| {
            let b: [u8; 4] = bytes[at..at + 4].try_into().unwrap();
            if big {
                u32::from_be_bytes(b)
            } else {
                u32::from_le_bytes(b)
            }
        };
        let ifd0 = u32_at(4) as usize;
        let entry = |tag: u16| {
            let at = (0..usize::from(u16_at(ifd0)))
                .map(|i| ifd0 + 2 + 12 * i)
                .find(|&at| u16_at(at) == tag)
                .unwrap();
            match u16_at(at + 2) {
                3 => usize::from(u16_at(at + 8)),
                4 => u32_at(at + 8) as usize,
                other => panic!("tag {tag} has type {other}"),
            }
        };
        let (offset, length) = (entry(273), entry(279));
        let mut image = image::load_from_memory(&bytes[offset..offset + length]).unwrap();
        let orientation = crema_io::read_exif(path).unwrap().orientation;
        image.apply_orientation(image_orientation(orientation));
        shrink(image)
    }

    /// Mean luma of the develop minus Apple's rendering, in eight bands across the sensor's
    /// rows. The DNG's lens shading correction makes these bands even.
    fn bands_against_apple(name: &str) -> (Diff, Vec<f64>) {
        let path = fixture(name);
        let reference = apple_rendering(&path);
        let (develop, _, baseline_ev) = develop(&path, reference.dimensions()).unwrap();
        let develop = develop.with_referred(Look::Default.referred(baseline_ev));
        let rendered = render(&develop, &EditParams::default(), OutputSpec::Full).rgba8;
        let (width, height) = (reference.width() as usize, reference.height() as usize);
        let sideways = matches!(
            crema_io::read_exif(&path).unwrap().orientation,
            Orientation::Rotate90
                | Orientation::Rotate270
                | Orientation::Transpose
                | Orientation::Transverse
        );
        let band_of = |x: usize, y: usize| {
            if sideways {
                x * 8 / width
            } else {
                y * 8 / height
            }
        };
        let mut sums = vec![(0.0, 0.0); 8];
        for (i, (a, b)) in rendered
            .as_chunks::<4>()
            .0
            .iter()
            .zip(reference.as_raw().as_chunks::<3>().0)
            .enumerate()
        {
            let band = &mut sums[band_of(i % width, i / width)];
            band.0 += luma(a) - luma(b);
            band.1 += 1.0;
        }
        let bands = sums.into_iter().map(|(sum, n)| sum / n).collect();
        let diff = compare(&rendered, 4, reference.as_raw(), 3);
        (diff, bands)
    }

    /// F4: iPhone DNGs developed far brighter than Apple's own rendering, and without the
    /// lens shading their GainMap opcode corrects: the telephoto's frame edges came out 2 EV
    /// darker than its center. IMG_4095 is an evenly lit scene, so its bands must agree;
    /// IMG_4103's bright trunk is where Apple's local tone mapping differs.
    #[test]
    fn iphone_dngs_develop_close_to_apples_rendering() {
        for (name, even) in [("IMG_4095.DNG", true), ("IMG_4103.DNG", false)] {
            let (diff, bands) = bands_against_apple(name);
            println!("{name}: {diff}, bands {bands:.1?}");
            let spread = bands.iter().cloned().fold(f64::MIN, f64::max)
                - bands.iter().cloned().fold(f64::MAX, f64::min);
            assert!(
                !even || spread < 15.0,
                "{name}: the develop's brightness against Apple's varies {spread:.1} across the frame: {bands:.1?}"
            );
            assert!(diff.luma.abs() < 8.0, "{name}: {diff}");
            assert!(diff.emd < 10.0, "{name}: {diff}");
        }
    }
}
