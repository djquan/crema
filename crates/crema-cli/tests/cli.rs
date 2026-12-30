use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use crema_core::{Asset, EditParams, File, Flag, Rating, SidecarName};
use crema_io::xmp::{self, SidecarChange};

#[path = "../../../tests/photos.rs"]
mod photos;
#[path = "../../../tests/temp_dir.rs"]
mod temp_dir;
use temp_dir::TempDir;

#[path = "cli/metadata.rs"]
mod metadata;

impl TempDir {
    /// Copies a `fixtures/raw/` file in, keeping its name.
    fn copy(&self, name: &str) -> PathBuf {
        self.copy_as(name, name)
    }

    fn copy_as(&self, name: &str, dest: &str) -> PathBuf {
        let source = photos::sample(name);
        let dest = self.0.join(dest);
        fs::copy(source, &dest).unwrap();
        dest
    }

    fn entries(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

fn crema(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_crema"))
        .args(args)
        .output()
        .expect("crema runs")
}

fn ok(args: &[&str]) -> String {
    let out = crema(args);
    assert!(
        out.status.success(),
        "crema {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn s(path: &Path) -> &str {
    path.to_str().unwrap()
}

fn mean_luma(path: &Path) -> f64 {
    let image = image::open(path).unwrap().into_rgb8();
    let sum: f64 = image
        .pixels()
        .map(|p| 0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2]))
        .sum();
    sum / f64::from(image.width() * image.height())
}

fn single(path: &Path) -> Asset {
    Asset::Single {
        file: File::new(path.to_path_buf()).unwrap(),
        sidecar: SidecarName::Stem,
    }
}

/// A bare file name has an empty parent, which must mean the working folder.
#[test]
fn the_version_is_told() {
    let told = ok(&["--version"]);
    assert_eq!(told.trim(), concat!("crema ", env!("CARGO_PKG_VERSION")));
}

#[test]
fn a_bare_file_name_is_found_in_the_working_folder() {
    let dir = TempDir::new("bare-name");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/synthetic/sane.HEIC");
    fs::copy(source, dir.path().join("sane.HEIC")).unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_crema"))
            .args(args)
            .current_dir(dir.path())
            .output()
            .expect("crema runs")
    };
    let rated = run(&["rate", "sane.HEIC", "3"]);
    assert!(rated.status.success(), "{rated:?}");
    assert!(dir.path().join("sane.HEIC.xmp").is_file());
    let rendered = run(&["render", "sane.HEIC", "--out", "sane.jpg"]);
    assert!(rendered.status.success(), "{rendered:?}");
    assert!(dir.path().join("sane.jpg").is_file());
}

/// A script that asked for an edited photo must not get the unedited one and a success code.
#[test]
fn render_refuses_edits_it_cannot_apply_unless_told_to_ignore_them() {
    let sidecar = |attributes: &str| {
        format!(
            r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:crema="https://crema.photo/ns/1.0/" {attributes}/></rdf:RDF></x:xmpmeta>"#
        )
    };
    let edits = "[tone]&#xA;enabled = true&#xA;[tone.params]&#xA;exposure_ev = 1.0&#xA;";
    for (name, text, reason) in [
        (
            "newer",
            sidecar(&format!(r#"crema:Version="99" crema:Edits="{edits}""#)),
            "newer Crema",
        ),
        ("damaged", sidecar(r#"crema:Edits="[tone""#), "not valid"),
        (
            "broken",
            "<x:xmpmeta><open></x:xmpmeta>".into(),
            "malformed",
        ),
    ] {
        let dir = TempDir::new(name);
        let photo = dir.path().join("photo.png");
        let out = dir.path().join("out.png");
        image::RgbImage::from_pixel(8, 8, image::Rgb([90, 90, 90]))
            .save(&photo)
            .unwrap();
        fs::write(dir.path().join("photo.png.xmp"), text).unwrap();

        let refused = crema(&["render", s(&photo), "--out", s(&out)]);
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert_eq!(refused.status.code(), Some(1), "{name}: {stderr}");
        for part in [s(&photo), reason, "--ignore-edits"] {
            assert!(stderr.contains(part), "{name}: {part:?} in {stderr}");
        }
        assert!(!out.exists(), "{name}: no picture that looks right");

        ok(&["render", s(&photo), "--ignore-edits", "--out", s(&out)]);
        assert_eq!(
            image::open(&out).unwrap().into_rgb8().get_pixel(4, 4).0,
            [90, 90, 90],
            "{name}"
        );
    }
}

/// macOS keeps file names as text, so only Linux can hold this one.
#[cfg(target_os = "linux")]
#[test]
fn a_photo_whose_name_is_not_utf8_is_rated_and_rendered() {
    use std::os::unix::ffi::OsStrExt;
    let dir = TempDir::new("latin1");
    let name = |bytes| dir.path().join(std::ffi::OsStr::from_bytes(bytes));
    let photo = name(b"Jos\xe9.png");
    image::RgbImage::new(8, 8)
        .save_with_format(&photo, image::ImageFormat::Png)
        .unwrap();
    let run = |args: &[&std::ffi::OsStr]| {
        let out = Command::new(env!("CARGO_BIN_EXE_crema"))
            .args(args)
            .output()
            .expect("crema runs");
        assert!(out.status.success(), "{out:?}");
    };
    run(&["rate".as_ref(), photo.as_ref(), "4".as_ref()]);
    assert!(name(b"Jos\xe9.png.xmp").is_file());
    let out = name(b"caf\xe9.jpg");
    run(&[
        "render".as_ref(),
        photo.as_ref(),
        "--out".as_ref(),
        out.as_ref(),
    ]);
    assert!(out.is_file());
}

#[test]
fn render_applies_the_sidecar_exposure() {
    let dir = TempDir::new("render");
    let orf = dir.copy("P8050110.ORF");
    let plain = dir.path().join("plain.jpg");
    let stdout = ok(&["render", s(&orf), "--out", s(&plain), "--long-edge", "512"]);
    assert!(stdout.contains("(512x384, 0 edit modules on)"), "{stdout}");
    for stage in ["decode", "render", "export", "total"] {
        assert!(
            stdout.contains(&format!("{stage} ")),
            "{stage} timing in {stdout}"
        );
    }

    let mut edits = EditParams::default();
    edits.tone.enabled = true;
    edits.tone.params.exposure_ev = 1.0;
    xmp::write(
        &single(&orf),
        &SidecarChange {
            edits: Some(edits),
            ..SidecarChange::default()
        },
    )
    .unwrap();
    let brighter = dir.path().join("brighter.jpg");
    let stdout = ok(&[
        "render",
        s(&orf),
        "--out",
        s(&brighter),
        "--long-edge",
        "512",
    ]);
    assert!(stdout.contains("1 edit modules on"), "{stdout}");

    let (before, after) = (mean_luma(&plain), mean_luma(&brighter));
    assert!(
        after > before + 20.0,
        "+1 EV should brighten clearly: {before:.1} -> {after:.1}"
    );
}

#[test]
fn render_writes_each_format_upright_at_the_requested_size() {
    let dir = TempDir::new("render-formats");
    let dng = dir.copy("IMG_4103.DNG");
    for (name, format) in [
        ("out.jpg", image::ImageFormat::Jpeg),
        ("out.png", image::ImageFormat::Png),
        ("out.tif", image::ImageFormat::Tiff),
    ] {
        let out = dir.path().join(name);
        ok(&["render", s(&dng), "--out", s(&out), "--long-edge", "300"]);
        assert_eq!(image::ImageFormat::from_path(&out).unwrap(), format);
        let decoded = image::open(&out).unwrap();
        assert_eq!(
            (decoded.width(), decoded.height()),
            (225, 300),
            "{name}: the portrait DNG is turned upright"
        );
        if format == image::ImageFormat::Tiff {
            assert_eq!(decoded.color(), image::ColorType::Rgb16);
        }
    }
}

#[test]
fn render_writes_the_border_resolution_and_copyright_it_is_given() {
    let dir = TempDir::new("render-extras");
    let dng = dir.copy("IMG_4103.DNG");
    for name in ["out.jpg", "out.png", "out.tif"] {
        let out = dir.path().join(name);
        ok(&[
            "render",
            s(&dng),
            "--out",
            s(&out),
            "--long-edge",
            "300",
            "--border",
            "5",
            "--border-color",
            "#ff0000",
            "--dpi",
            "150",
            "--copyright",
            "© 2026 Dan Quan",
        ]);
        let decoded = image::open(&out).unwrap().to_rgb8();
        assert_eq!(
            decoded.dimensions(),
            (225 + 30, 300 + 30),
            "{name}: 5% of the 300 pixel long edge on each side"
        );
        for (x, y) in [(0, 0), (254, 329), (7, 100), (127, 7), (247, 322)] {
            let [r, g, b] = decoded.get_pixel(x, y).0;
            assert!(
                r > 240 && g < 15 && b < 15,
                "{name}: ({x}, {y}) is the red border, not {:?}",
                [r, g, b]
            );
        }
        let exif = Command::new("exiftool")
            .args(["-s3", "-f", "-n", "-EXIF:XResolution", "-EXIF:Copyright"])
            .args(["-XMP-dc:Rights", "-EXIF:Make"])
            .arg(&out)
            .output()
            .expect("exiftool must be installed for the interoperability tests");
        assert_eq!(
            String::from_utf8(exif.stdout).unwrap(),
            "150\n(C) 2026 Dan Quan\n© 2026 Dan Quan\n-\n",
            "{name}: the resolution and copyright, and no camera"
        );
    }
}

#[test]
fn render_of_a_full_size_jpeg_keeps_its_dimensions() {
    let dir = TempDir::new("render-full");
    let jpeg = dir.copy("IMG_4002.JPG");
    let out = dir.path().join("full.png");
    let stdout = ok(&["render", s(&jpeg), "--out", s(&out)]);
    assert!(stdout.contains("(3024x4032,"), "{stdout}");
}

#[test]
fn jpeg_quality_changes_the_pixels_and_file_size_and_defaults_to_ninety() {
    let dir = TempDir::new("render-quality");
    let input = dir.path().join("texture.png");
    let texture = image::RgbImage::from_fn(160, 120, |x, y| {
        let value = ((x * 17 + y * 31 + x * y) % 256) as u8;
        image::Rgb([value; 3])
    });
    texture.save(&input).unwrap();
    let render = |name: &str, extra: &[&str]| {
        let file = dir.path().join(name);
        let mut args = vec!["render", s(&input), "--out", s(&file)];
        args.extend_from_slice(extra);
        ok(&args);
        fs::read(file).unwrap()
    };
    let default = render("default.jpg", &[]);
    assert_eq!(default, render("ninety.JPEG", &["--quality", "90"]));
    let low = render("low.jpg", &["--quality", "1"]);
    let high = render("high.jpg", &["--quality", "100"]);
    let error = |bytes: &[u8]| {
        let decoded = image::load_from_memory(bytes).unwrap().into_rgb8();
        assert_eq!(decoded.dimensions(), texture.dimensions());
        decoded
            .iter()
            .zip(texture.iter())
            .map(|(a, b)| u64::from(a.abs_diff(*b)))
            .sum::<u64>()
    };
    assert!(low.len() < default.len() && default.len() < high.len());
    assert!(error(&low) > error(&default) && error(&default) > error(&high));
}

#[test]
fn an_invalid_or_misplaced_quality_never_writes_an_export() {
    let dir = TempDir::new("render-bad-quality");
    let input = dir.path().join("photo.png");
    image::RgbImage::new(8, 8).save(&input).unwrap();
    for (ext, extra) in [
        ("jpg", "--quality"),
        ("jpg", "--quality 0"),
        ("jpg", "--quality 101"),
        ("jpg", "--quality 1.5"),
        ("jpg", "--quality 75 --quality 89"),
        ("png", "--quality 90"),
        ("TIFF", "--quality 1"),
    ] {
        let output = dir.path().join(format!("copy.{ext}"));
        let mut args = vec!["render", s(&input), "--out", s(&output)];
        args.extend(extra.split_whitespace());
        let result = crema(&args);
        assert!(!result.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&result.stderr)
                .lines()
                .next()
                .unwrap()
                .contains("--quality")
        );
        assert_eq!(dir.entries(), ["photo.png"]);
    }
}

#[test]
fn render_rejects_bad_outputs_and_inputs() {
    let dir = TempDir::new("render-bad");
    let jpeg = dir.copy("IMG_4002.JPG");
    let out = crema(&["render", s(&jpeg), "--out", s(&dir.path().join("x.gif"))]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains(".jpg, .png, or .tif"));

    let out = crema(&[
        "render",
        s(&dir.path().join("none.ORF")),
        "--out",
        s(&dir.path().join("x.jpg")),
    ]);
    assert_eq!(out.status.code(), Some(1));

    let heic = dir.path().join("IMG_3324.HEIC");
    fs::write(&heic, b"not a HEIC").unwrap();
    let out = crema(&["render", s(&heic), "--out", s(&dir.path().join("x.jpg"))]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(dir.entries(), vec!["IMG_3324.HEIC", "IMG_4002.JPG"]);
}

#[test]
fn render_refuses_to_replace_any_existing_photo_or_export() {
    let dir = TempDir::new("render-no-clobber");
    let source = dir.path().join("original.jpg");
    image::RgbImage::from_pixel(8, 6, image::Rgb([30, 80, 140]))
        .save(&source)
        .unwrap();
    let original = fs::read(&source).unwrap();
    let occupied = dir.path().join("other.png");
    fs::write(&occupied, b"keep these bytes").unwrap();
    for dest in [&source, &occupied] {
        let out = crema(&["render", s(&source), "--out", s(dest)]);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(s(dest)),
            "{out:?}"
        );
    }
    assert_eq!(fs::read(source).unwrap(), original);
    assert_eq!(fs::read(occupied).unwrap(), b"keep these bytes");
    assert_eq!(dir.entries(), ["original.jpg", "other.png"]);
}

/// Every line of `original` appears in `written`, in order, so nothing Lightroom wrote was
/// dropped or reordered. A trailing `>` is ignored because new attributes are inserted
/// before the tag closes.
fn assert_keeps_every_line(original: &str, written: &str) {
    let mut written = written.lines().map(|l| l.trim_end_matches('>'));
    for line in original.lines().map(|l| l.trim_end_matches('>')) {
        assert!(
            written.any(|w| w == line),
            "lost or reordered line {line:?}"
        );
    }
}

#[test]
fn rate_and_flag_on_a_pair_write_its_one_sidecar_and_keep_lightroom_data() {
    let dir = TempDir::new("rate-pair");
    let orf = dir.copy("P8050110.ORF");
    let jpeg = dir.copy("P8050110.JPG");
    let sidecar = dir.copy("P8050110.xmp");
    let original = fs::read_to_string(&sidecar).unwrap();
    assert!(
        original.matches("crs:").count() > 100,
        "the fixture carries Lightroom develop settings"
    );

    let stdout = ok(&["rate", s(&jpeg), "3"]);
    assert_eq!(
        stdout.trim(),
        s(&sidecar),
        "rating the JPEG half writes the pair's sidecar"
    );
    ok(&["flag", s(&orf), "picked"]);

    assert_eq!(
        dir.entries(),
        vec!["P8050110.JPG", "P8050110.ORF", "P8050110.xmp"],
        "one sidecar for the pair, no STEM_ext.xmp beside it"
    );
    let written = fs::read_to_string(&sidecar).unwrap();
    assert_keeps_every_line(&original, &written);
    assert_eq!(
        written.matches("crs:").count(),
        original.matches("crs:").count()
    );
    let parsed = xmp::parse(&written).unwrap();
    assert_eq!(parsed.rating, Rating::new(3).unwrap());
    assert_eq!(parsed.flag, Flag::Picked);
    assert_eq!(parsed.edits.unwrap(), EditParams::default());

    ok(&["rate", s(&orf), "0"]);
    ok(&["flag", s(&jpeg), "rejected"]);
    let parsed = xmp::parse(&fs::read_to_string(&sidecar).unwrap()).unwrap();
    assert_eq!(
        (parsed.rating, parsed.flag),
        (Rating::UNRATED, Flag::Rejected)
    );
    assert_eq!(dir.entries().len(), 3);
}

#[test]
fn rate_creates_a_sidecar_for_a_single_and_writing_twice_is_stable() {
    let dir = TempDir::new("rate-single");
    let jpeg = dir.copy("IMG_4002.JPG");
    ok(&["rate", s(&jpeg), "5"]);
    let sidecar = dir.path().join("IMG_4002.JPG.xmp");
    let first = fs::read(&sidecar).unwrap();
    ok(&["rate", s(&jpeg), "5"]);
    assert_eq!(fs::read(&sidecar).unwrap(), first);
    assert_eq!(
        xmp::parse(std::str::from_utf8(&first).unwrap())
            .unwrap()
            .rating,
        Rating::MAX
    );
    assert_eq!(dir.entries(), vec!["IMG_4002.JPG", "IMG_4002.JPG.xmp"]);
}

#[test]
fn heic_and_jpeg_with_one_stem_are_rated_through_their_own_sidecars() {
    let dir = TempDir::new("rate-heic-jpeg");
    let heic = dir.copy_as("IMG_3324.HEIC", "IMG_2725.HEIC");
    let jpeg = dir.copy_as("IMG_4002.JPG", "IMG_2725.jpg");
    let heic_sidecar = dir.path().join("IMG_2725.HEIC.xmp");
    let jpeg_sidecar = dir.path().join("IMG_2725.jpg.xmp");

    assert_eq!(ok(&["rate", s(&jpeg), "4"]).trim(), s(&jpeg_sidecar));
    assert_eq!(
        dir.entries(),
        vec!["IMG_2725.HEIC", "IMG_2725.jpg", "IMG_2725.jpg.xmp"]
    );
    let jpeg_written = fs::read(&jpeg_sidecar).unwrap();

    assert_eq!(ok(&["rate", s(&heic), "2"]).trim(), s(&heic_sidecar));
    assert_eq!(
        fs::read(&jpeg_sidecar).unwrap(),
        jpeg_written,
        "rating the HEIC leaves the JPEG's sidecar alone"
    );
    let rating = |path: &Path| {
        xmp::parse(&fs::read_to_string(path).unwrap())
            .unwrap()
            .rating
    };
    assert_eq!(rating(&heic_sidecar), Rating::new(2).unwrap());
    assert_eq!(rating(&jpeg_sidecar), Rating::new(4).unwrap());
    assert_eq!(
        dir.entries(),
        vec![
            "IMG_2725.HEIC",
            "IMG_2725.HEIC.xmp",
            "IMG_2725.jpg",
            "IMG_2725.jpg.xmp"
        ]
    );
}

#[test]
fn a_heic_beside_a_raw_jpeg_pair_never_touches_the_pairs_sidecar() {
    let dir = TempDir::new("rate-pair-heic");
    let orf = dir.copy("P8050110.ORF");
    dir.copy("P8050110.JPG");
    let pair_sidecar = dir.copy("P8050110.xmp");
    let heic = dir.copy_as("IMG_3324.HEIC", "P8050110.HEIC");
    let lightroom = fs::read(&pair_sidecar).unwrap();

    let heic_sidecar = dir.path().join("P8050110.HEIC.xmp");
    assert_eq!(ok(&["rate", s(&heic), "1"]).trim(), s(&heic_sidecar));
    assert_eq!(
        fs::read(&pair_sidecar).unwrap(),
        lightroom,
        "the pair's Lightroom sidecar is untouched"
    );
    let heic_written = fs::read(&heic_sidecar).unwrap();

    assert_eq!(ok(&["rate", s(&orf), "5"]).trim(), s(&pair_sidecar));
    assert_eq!(fs::read(&heic_sidecar).unwrap(), heic_written);
    let parsed = xmp::parse(&fs::read_to_string(&pair_sidecar).unwrap()).unwrap();
    assert_eq!(parsed.rating, Rating::MAX);
    assert_eq!(
        dir.entries(),
        vec![
            "P8050110.HEIC",
            "P8050110.HEIC.xmp",
            "P8050110.JPG",
            "P8050110.ORF",
            "P8050110.xmp"
        ]
    );
}

#[test]
fn invalid_rate_and_flag_arguments_write_nothing() {
    let dir = TempDir::new("rate-bad");
    let jpeg = dir.copy("IMG_4002.JPG");
    for args in [
        vec!["rate", s(&jpeg), "6"],
        vec!["rate", s(&jpeg), "three"],
        vec!["flag", s(&jpeg), "maybe"],
    ] {
        let out = crema(&args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("usage:"));
    }
    let clip = dir.path().join("clip.MP4");
    fs::write(&clip, b"x").unwrap();
    let out = crema(&["rate", s(&clip), "1"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("not an image Crema reads"));
    assert_eq!(dir.entries(), vec!["IMG_4002.JPG", "clip.MP4"]);
}

/// The value after `label` on the line of `out` that starts with `prefix`.
fn number_after(out: &str, prefix: &str, label: &str) -> f64 {
    let line = out
        .lines()
        .find(|l| l.starts_with(prefix))
        .unwrap_or_else(|| panic!("no line for {prefix} in {out}"));
    let mut words = line.split_whitespace();
    words.by_ref().find(|w| *w == label).expect(label);
    words.next().unwrap().parse().unwrap()
}

#[test]
fn lookcheck_measures_each_raw_against_its_camera_rendering() {
    let photos = TempDir::new("lookcheck-photos");
    let cache = TempDir::new("lookcheck-cache");
    let (source, model) = if photos::staged().is_some() {
        ("../preview.ARW", "ILCE-7M3")
    } else {
        ("DSC00294.ARW", "ILCE-7RM5")
    };
    fs::copy(photos::sample(source), photos.path().join("DSC00294.ARW")).unwrap();
    for name in [
        "P8050110.ORF",
        "P8050110.JPG",
        "IMG_4095.DNG",
        "IMG_4002.JPG",
    ] {
        fs::copy(photos::sample(name), photos.path().join(name)).unwrap();
    }
    let cache_dir = cache.path().join("look");
    let out = ok(&["lookcheck", s(photos.path()), "--cache", s(&cache_dir)]);
    let sony = out.lines().find(|l| l.starts_with("DSC00294.ARW")).unwrap();
    assert!(
        sony.contains(model) && sony.ends_with("(preview)"),
        "{sony}"
    );
    let orf = out.lines().find(|l| l.starts_with("P8050110.ORF")).unwrap();
    assert!(orf.ends_with("(paired jpeg)"), "{orf}");
    let iphone = out.lines().find(|l| l.starts_with("IMG_4095.DNG")).unwrap();
    assert!(
        iphone.ends_with("(preview)"),
        "the iPhone DNG's preview sits in IFD0: {iphone}"
    );
    assert!(out.contains("\nno reference 0\n"), "{out}");
    assert!(out.contains("(default)"), "{out}");
    assert!(
        number_after(&out, "DSC00294.ARW", "luma").abs() < 8.0,
        "the default develop sits on the camera's preview: {sony}"
    );
    assert!(number_after(&out, "DSC00294.ARW", "emd") < 8.0, "{sony}");
    assert_eq!(
        number_after(&out, model, "|luma|"),
        number_after(&out, "DSC00294.ARW", "luma").abs()
    );
    assert_eq!(
        fs::read_dir(&cache_dir).unwrap().count(),
        6,
        "a .linear and a .png per RAW"
    );
    assert_eq!(photos.entries().len(), 5, "the photo folder is only read");

    let again = ok(&["lookcheck", s(photos.path()), "--cache", s(&cache_dir)]);
    assert_eq!(again, out, "the cache gives the same numbers");

    let none = ok(&[
        "lookcheck",
        s(photos.path()),
        "--cache",
        s(&cache_dir),
        "--look",
        "none",
    ]);
    assert!(
        number_after(&none, "DSC00294.ARW", "luma") < -30.0,
        "without the look the develop is far darker than the preview: {none}"
    );
    let limited = ok(&["lookcheck", s(photos.path()), "--limit", "1"]);
    assert_eq!(
        limited.lines().filter(|l| l.ends_with("(preview)")).count(),
        1,
        "{limited}"
    );
}

/// `(source, count)` for each source line of `crema thumbs` output.
fn source_counts(out: &str) -> Vec<(String, usize)> {
    out.lines()
        .filter(|l| l.ends_with(" ms each"))
        .map(|l| {
            let mut words = l.split_whitespace();
            let source = words.next().unwrap().to_string();
            (source, words.next().unwrap().parse().unwrap())
        })
        .collect()
}

#[test]
fn thumbs_fills_a_cold_cache_then_reads_it_back() {
    let photos = TempDir::new("thumbs-photos");
    let cache = TempDir::new("thumbs-cache");
    for name in [
        "DSC00294.ARW",
        "P8050110.ORF",
        "P8050110.JPG",
        "IMG_4002.JPG",
        "IMG_3324.HEIC",
        "P8020007.ORF",
    ] {
        photos.copy(name);
    }

    let cold = ok(&["thumbs", s(photos.path()), "--cache", s(cache.path())]);
    assert!(cold.contains("5 assets (0 edited)"), "{cold}");
    assert_eq!(
        source_counts(&cold),
        vec![
            ("EmbeddedPreview".to_string(), 1),
            ("PairedJpeg".to_string(), 1),
            ("Encoded".to_string(), 1),
            ("Develop".to_string(), 2),
        ],
        "{cold}"
    );
    assert!(cold.contains("failures 0\n"), "{cold}");
    assert_eq!(
        fs::read_dir(cache.path().join("thumbs")).unwrap().count(),
        5
    );

    let warm = ok(&["thumbs", s(photos.path()), "--cache", s(cache.path())]);
    assert_eq!(
        source_counts(&warm),
        vec![("Cache".to_string(), 5)],
        "{warm}"
    );
    assert_eq!(photos.entries().len(), 6, "the photo folder is only read");
}

#[test]
fn thumbs_counts_what_it_made_and_what_it_could_not() {
    let photos = TempDir::new("thumbs-counts");
    let cache = TempDir::new("thumbs-counts-cache");
    for n in 0..6 {
        image::RgbImage::from_pixel(700, 500, image::Rgb([n * 40, 90, 90]))
            .save(photos.path().join(format!("{n}.jpg")))
            .unwrap();
    }
    fs::write(photos.path().join("empty.jpg"), b"").unwrap();
    let run = || ok(&["thumbs", s(photos.path()), "--cache", s(cache.path())]);
    let cold = run();
    assert!(cold.contains("7 assets (0 edited)"), "{cold}");
    assert_eq!(source_counts(&cold), [("Encoded".to_string(), 6)], "{cold}");
    assert!(cold.contains("failures 1\n"), "{cold}");
    let warm = run();
    assert_eq!(source_counts(&warm), [("Cache".to_string(), 6)], "{warm}");
}

/// Two `crema` processes tagging one asset at once both land, as the app's writer and the CLI
/// would when run against the same folder.
#[test]
fn concurrent_processes_tagging_one_asset_keep_both_changes() {
    let dir = TempDir::new("race");
    let orf = dir.copy("P8020007.ORF");
    let sidecar = dir.path().join("P8020007.xmp");
    for round in 0..15 {
        let _ = fs::remove_file(&sidecar);
        let stars = (round % 5 + 1).to_string();
        let spawn = |args: &[&str]| {
            Command::new(env!("CARGO_BIN_EXE_crema"))
                .args(args)
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap()
        };
        let mut rate = spawn(&["rate", s(&orf), &stars]);
        let mut flag = spawn(&["flag", s(&orf), "picked"]);
        assert!(rate.wait().unwrap().success() && flag.wait().unwrap().success());
        let read = xmp::read(&single(&orf)).unwrap();
        assert_eq!(
            (read.rating.stars().to_string(), read.flag),
            (stars, Flag::Picked),
            "round {round}"
        );
    }
}

#[test]
fn a_folder_command_names_an_unlistable_root_and_fails() {
    let dir = TempDir::new("roots");
    let file = dir.path().join("one.jpg");
    fs::write(&file, b"just a file").unwrap();
    for path in [file, dir.path().join("missing")] {
        for command in ["thumbs", "scan", "lookcheck"] {
            let out = crema(&[command, s(&path)]);
            assert!(!out.status.success(), "{command} {}", path.display());
            let message = String::from_utf8(out.stderr).unwrap();
            assert!(message.contains(s(&path)), "{message}");
            assert!(out.stdout.is_empty());
        }
    }
}

#[path = "../../crema-io/tests/common/dng.rs"]
mod dng;

#[test]
fn lookcheck_rebuilds_incomplete_or_mismatched_pairs_and_leaves_the_photo_alone() {
    let photos = TempDir::new("lookcheck-dng");
    let cache = TempDir::new("lookcheck");
    let photo = photos.path().join("source.dng");
    let raw = dng::with_preview(dng::Photometric::Linear, 1);
    fs::write(&photo, &raw).unwrap();
    let run = || ok(&["lookcheck", s(photos.path()), "--cache", s(cache.path())]);
    let expected = run();
    assert!(expected.contains("(preview)"), "{expected}");
    let linear = fs::read_dir(cache.path())
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().unwrap() == "linear")
        .unwrap();
    let png = linear.with_extension("png");
    let pixels = fs::read(&linear).unwrap();
    let reference = fs::read(&png).unwrap();
    let mut changed = pixels.clone();
    *changed.last_mut().unwrap() ^= 1;
    fs::write(&linear, changed).unwrap();
    assert_eq!(run(), expected);
    assert_eq!(
        blake3::hash(&fs::read(&linear).unwrap()),
        blake3::hash(&pixels)
    );
    fs::remove_file(&png).unwrap();
    assert_eq!(run(), expected);
    assert_eq!(fs::read(&png).unwrap(), reference);
    let (width, height) = image::image_dimensions(&png).unwrap();
    image::RgbImage::new(width, height).save(&png).unwrap();
    assert_eq!(run(), expected);
    assert_eq!(fs::read(&png).unwrap(), reference);
    fs::File::create(&linear).unwrap().set_len(5 << 20).unwrap();
    assert_eq!(run(), expected);
    assert_eq!(
        blake3::hash(&fs::read(&linear).unwrap()),
        blake3::hash(&pixels)
    );
    let original = cache.path().join("keep.png");
    fs::rename(&png, &original).unwrap();
    std::os::unix::fs::symlink(&original, &png).unwrap();
    let out = crema(&["lookcheck", s(photos.path()), "--cache", s(cache.path())]);
    assert!(!out.status.success());
    assert!(String::from_utf8(out.stderr).unwrap().contains(s(&png)));
    assert!(png.is_symlink());
    assert_eq!(fs::read(original).unwrap(), reference);
    assert_eq!(fs::read(&photo).unwrap(), raw);
}

#[test]
fn lookcheck_follows_a_replaced_jpeg_and_refuses_a_short_one_by_name() {
    let photos = TempDir::new("lookcheck-pair");
    let cache = TempDir::new("lookcheck");
    let raw = photos.path().join("pair.dng");
    let jpeg = photos.path().join("pair.jpg");
    let make = |c| {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(32, 24, image::Rgb(c))
            .write_to(&mut bytes, image::ImageFormat::Jpeg)
            .unwrap();
        bytes.into_inner()
    };
    let tags = dng::tags(64, 48, dng::Photometric::Bayer);
    fs::write(&raw, dng::file(tags, &[12345; 64 * 48])).unwrap();
    let args = ["lookcheck", s(photos.path()), "--cache", s(cache.path())];
    let mut dark = make([10; 3]);
    let mut light = make([220; 3]);
    let length = dark.len().max(light.len());
    for bytes in [&mut dark, &mut light] {
        let end = bytes.split_off(bytes.len() - 2);
        bytes.resize(length - 2, 0xff);
        bytes.extend(end);
    }
    fs::write(&jpeg, dark).unwrap();
    let stamp = fs::metadata(&jpeg).unwrap().modified().unwrap();
    let first = ok(&args);
    assert!(first.contains("(paired jpeg)"), "{first}");
    let next = photos.path().join("next");
    fs::write(&next, &light).unwrap();
    fs::File::open(&next).unwrap().set_modified(stamp).unwrap();
    fs::rename(&next, &jpeg).unwrap();
    let second = ok(&args);
    assert_ne!(first, second);
    assert_eq!(second, ok(&["lookcheck", s(photos.path())]));
    fs::write(&jpeg, &light[..light.len() - 2]).unwrap();
    let out = crema(&args);
    assert!(!out.status.success());
    assert!(String::from_utf8(out.stderr).unwrap().contains("pair.jpg"));
}
