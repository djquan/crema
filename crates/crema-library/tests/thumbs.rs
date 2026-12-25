mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use common::TempDir;
use crema_core::{Asset, EditParams, group_into_assets};
use crema_library::{THUMB_EDGE, ThumbCache, ThumbError, ThumbSource, Thumbnail};
use image::RgbImage;

struct Setup {
    files: TempDir,
    cache_dir: TempDir,
}

impl Setup {
    fn new() -> Setup {
        Setup {
            files: TempDir::new("thumb-files"),
            cache_dir: TempDir::new("thumb-cache"),
        }
    }

    fn cache(&self) -> ThumbCache {
        ThumbCache::new(self.cache_dir.path().join("thumbs"))
    }

    /// Copies fixtures in (as `(fixture, name)`) and groups them into one asset.
    fn asset(&self, files: &[(&str, &str)]) -> Asset {
        let paths: Vec<PathBuf> = files
            .iter()
            .map(|(fixture, name)| self.files.copy_fixture(fixture, name))
            .collect();
        let mut assets = group_into_assets(paths);
        assert_eq!(assets.len(), 1, "{assets:?}");
        assets.remove(0)
    }

    fn camera(&self, name: &str) -> Asset {
        let path = self.files.path().join(name);
        fs::copy(common::photos::camera(name), &path).unwrap();
        group_into_assets([path]).remove(0)
    }

    fn cached_files(&self) -> Vec<PathBuf> {
        match fs::read_dir(self.cache_dir.path().join("thumbs")) {
            Ok(entries) => entries.map(|e| e.unwrap().path()).collect(),
            Err(_) => Vec::new(),
        }
    }
}

fn exposure(ev: f32) -> EditParams {
    let mut edits = EditParams::default();
    edits.tone.enabled = true;
    edits.tone.params.exposure_ev = ev;
    edits
}

fn mean_luma(image: &RgbImage) -> f64 {
    let sum: f64 = image
        .pixels()
        .map(|p| 0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2]))
        .sum();
    sum / f64::from(image.width() * image.height())
}

fn make(cache: &ThumbCache, asset: &Asset, edits: &EditParams) -> Thumbnail {
    cache
        .thumbnail(asset, edits)
        .unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn raw_with_a_preview_uses_it_and_the_second_call_hits_the_cache() {
    let setup = Setup::new();
    let cache = setup.cache();
    let asset = setup.asset(&[("DSC00294.ARW", "DSC00294.ARW")]);
    let edits = EditParams::default();

    let first = make(&cache, &asset, &edits);
    assert_eq!(first.source, ThumbSource::EmbeddedPreview);
    assert_eq!(
        first.image.dimensions(),
        (512, 342),
        "1616x1080 preview fit to 512"
    );

    let stored = cache.path_for(&asset, &edits).unwrap();
    assert_eq!(setup.cached_files(), vec![stored.clone()]);
    assert_eq!(stored.extension().unwrap(), "jpg");
    assert_eq!(
        image::open(&stored).unwrap().into_rgb8().dimensions(),
        (512, 342)
    );

    let second = make(&cache, &asset, &edits);
    assert_eq!(second.source, ThumbSource::Cache);
    assert_eq!(second.image.dimensions(), (512, 342));
    assert!((mean_luma(&second.image) - mean_luma(&first.image)).abs() < 2.0);
    assert_eq!(setup.cached_files().len(), 1);
}

#[test]
fn the_embedded_preview_wins_over_a_paired_jpeg() {
    let setup = Setup::new();
    let asset = setup.asset(&[
        ("DSC00294.ARW", "DSC00294.ARW"),
        ("P8050110.JPG", "DSC00294.JPG"),
    ]);
    assert!(matches!(asset, Asset::Pair { .. }));
    let thumb = make(&setup.cache(), &asset, &EditParams::default());
    assert_eq!(thumb.source, ThumbSource::EmbeddedPreview);
}

#[test]
fn raw_without_a_preview_uses_its_paired_jpeg() {
    let setup = Setup::new();
    let asset = setup.asset(&[
        ("P8050110.ORF", "P8050110.ORF"),
        ("P8050110.JPG", "P8050110.JPG"),
    ]);
    let thumb = make(&setup.cache(), &asset, &EditParams::default());
    assert_eq!(thumb.source, ThumbSource::PairedJpeg);
    assert_eq!(thumb.image.dimensions(), (512, 384));
}

#[test]
fn a_lone_raw_without_a_preview_is_developed() {
    let setup = Setup::new();
    let asset = setup.asset(&[("P8050110.ORF", "P8050110.ORF")]);
    let thumb = make(&setup.cache(), &asset, &EditParams::default());
    assert_eq!(thumb.source, ThumbSource::Develop);
    assert_eq!(thumb.image.dimensions(), (512, 384));
    let luma = mean_luma(&thumb.image);
    assert!(
        (40.0..200.0).contains(&luma),
        "plausible exposure, got {luma}"
    );
}

/// The grid must not jump when an edit swaps the camera's preview for a develop: with
/// identity edits the two thumbnails of a RAW agree in brightness.
#[test]
fn a_default_develop_matches_the_embedded_preview() {
    let setup = Setup::new();
    let cache = setup.cache();
    let asset = setup.camera("DSC00294.ARW");
    let preview = make(&cache, &asset, &EditParams::default());
    assert_eq!(preview.source, ThumbSource::EmbeddedPreview);
    let developed = make(&cache, &asset, &exposure(0.0));
    assert_eq!(developed.source, ThumbSource::Develop);
    assert_eq!(developed.image.width(), preview.image.width());
    let (a, b) = (mean_luma(&preview.image), mean_luma(&developed.image));
    assert!(
        (a - b).abs() < 8.0,
        "preview mean {a:.1} vs develop mean {b:.1}"
    );
}

fn lens_off() -> EditParams {
    let mut edits = EditParams::default();
    edits.lens.enabled = false;
    edits
}

#[test]
fn a_raw_with_its_lens_switched_off_is_developed_not_shown_from_its_preview() {
    let setup = Setup::new();
    let cache = setup.cache();
    let asset = setup.asset(&[("DSC00294.ARW", "DSC00294.ARW")]);
    assert_eq!(
        make(&cache, &asset, &EditParams::default()).source,
        ThumbSource::EmbeddedPreview,
        "an unedited picture keeps using the camera's preview"
    );
    let off = make(&cache, &asset, &lens_off());
    assert_eq!(off.source, ThumbSource::Develop);
    assert_ne!(
        cache.path_for(&asset, &lens_off()).unwrap(),
        cache.path_for(&asset, &EditParams::default()).unwrap(),
        "the switch is part of the key"
    );
}

#[test]
fn the_lens_correction_lifts_the_dark_corner_of_a_developed_raw_thumbnail() {
    let setup = Setup::new();
    let cache = setup.cache();
    let asset = setup.asset(&[("DSC00294.ARW", "DSC00294.ARW")]);
    let on = make(&cache, &asset, &exposure(0.0));
    let mut without = exposure(0.0);
    without.lens.enabled = false;
    let off = make(&cache, &asset, &without);
    assert_eq!(on.image.dimensions(), off.image.dimensions());
    assert_ne!(on.image, off.image, "the correction moves and lifts pixels");
    let (w, h) = on.image.dimensions();
    let corner = |image: &RgbImage| {
        mean_luma(&image::imageops::crop_imm(image, 0, 0, w / 16, h / 16).to_image())
    };
    assert!(
        corner(&on.image) > corner(&off.image),
        "the dark corner is lifted: {} vs {}",
        corner(&on.image),
        corner(&off.image)
    );
}

#[test]
fn a_jpeg_has_no_lens_data_so_the_switch_changes_nothing_in_its_thumbnail() {
    let setup = Setup::new();
    let cache = setup.cache();
    let asset = setup.asset(&[("IMG_4002.JPG", "IMG_4002.JPG")]);
    let mut on = exposure(0.5);
    let mut off = exposure(0.5);
    on.lens.enabled = true;
    off.lens.enabled = false;
    assert_eq!(
        make(&cache, &asset, &on).image,
        make(&cache, &asset, &off).image
    );
}

#[test]
fn jpegs_are_decoded_upright() {
    let setup = Setup::new();
    let asset = setup.asset(&[("IMG_4002.JPG", "IMG_4002.JPG")]);
    let thumb = make(&setup.cache(), &asset, &EditParams::default());
    assert_eq!(thumb.source, ThumbSource::Encoded);
    assert_eq!(
        thumb.image.dimensions(),
        (384, 512),
        "4032x3024 stored, EXIF Rotate90, so portrait"
    );
}

#[test]
fn an_iphone_dng_uses_the_preview_in_its_ifd0_upright() {
    let setup = Setup::new();
    let asset = setup.asset(&[("IMG_4103.DNG", "IMG_4103.DNG")]);
    let thumb = make(&setup.cache(), &asset, &EditParams::default());
    assert_eq!(thumb.source, ThumbSource::EmbeddedPreview);
    assert_eq!(
        thumb.image.dimensions(),
        (384, 512),
        "4032x3024 stored, EXIF Rotate90, so portrait"
    );
}

#[test]
fn developed_raws_are_turned_upright() {
    let setup = Setup::new();
    let asset = setup.asset(&[("IMG_4103.DNG", "IMG_4103.DNG")]);
    let mut edits = EditParams::default();
    edits.tone.enabled = true;
    let thumb = make(&setup.cache(), &asset, &edits);
    assert_eq!(thumb.source, ThumbSource::Develop);
    let (w, h) = thumb.image.dimensions();
    assert_eq!(h, THUMB_EDGE);
    assert!(
        w < h,
        "EXIF Rotate90 makes the landscape sensor image portrait: {w}x{h}"
    );
}

#[test]
fn a_portrait_orf_is_developed_upright() {
    let setup = Setup::new();
    let asset = setup.camera("P8020007.ORF");
    let thumb = make(&setup.cache(), &asset, &EditParams::default());
    assert_eq!(thumb.source, ThumbSource::Develop);
    assert_eq!(thumb.image.dimensions(), (384, 512));
}

#[test]
fn a_heic_is_developed_upright_and_cached() {
    let setup = Setup::new();
    let asset = setup.asset(&[("../heic/IMG_3139.HEIC", "IMG_3139.HEIC")]);
    let cache = setup.cache();
    let first = cache.thumbnail(&asset, &EditParams::default()).unwrap();
    assert_eq!(first.source, ThumbSource::Develop);
    assert!(
        first.image.width() < first.image.height(),
        "stood upright once"
    );
    assert_eq!(first.image.height(), 512);
    assert_eq!(setup.cached_files().len(), 1);
    let again = cache.thumbnail(&asset, &EditParams::default()).unwrap();
    assert_eq!(again.source, ThumbSource::Cache);
}

#[test]
fn a_heic_cut_short_has_no_thumbnail_and_caches_nothing() {
    let setup = Setup::new();
    let asset = setup.asset(&[("IMG_3324.HEIC", "IMG_3324.HEIC")]);
    let bytes = fs::read(asset.primary().path()).unwrap();
    fs::write(asset.primary().path(), &bytes[..bytes.len() / 2]).unwrap();
    assert!(matches!(
        setup.cache().thumbnail(&asset, &EditParams::default()),
        Err(ThumbError::Decode(_))
    ));
    assert!(setup.cached_files().is_empty());
}

#[test]
fn a_jpeg_cut_short_has_no_thumbnail_and_caches_nothing() {
    let setup = Setup::new();
    let asset = setup.asset(&[("IMG_4002.JPG", "cut.JPG")]);
    let path = asset.primary().path();
    let bytes = fs::read(path).unwrap();
    fs::write(path, &bytes[..bytes.len() / 2]).unwrap();
    let error = setup
        .cache()
        .thumbnail(&asset, &EditParams::default())
        .unwrap_err();
    assert!(error.to_string().contains("cut.JPG"), "{error}");
    assert!(error.to_string().contains("ends before"), "{error}");
    assert!(setup.cached_files().is_empty());
}

#[test]
fn edits_render_through_the_pipeline_even_when_a_cheaper_source_exists() {
    let setup = Setup::new();
    let cache = setup.cache();
    let asset = setup.asset(&[
        ("P8050110.ORF", "P8050110.ORF"),
        ("P8050110.JPG", "P8050110.JPG"),
    ]);
    let brighter = make(&cache, &asset, &exposure(1.0));
    assert_eq!(brighter.source, ThumbSource::Develop);
    assert_eq!(brighter.image.dimensions(), (512, 384));
    let darker = make(&cache, &asset, &exposure(-1.0));
    assert!(
        mean_luma(&brighter.image) > mean_luma(&darker.image) + 30.0,
        "+1 EV {} vs -1 EV {}",
        mean_luma(&brighter.image),
        mean_luma(&darker.image)
    );
    assert_eq!(setup.cached_files().len(), 2);
    assert_eq!(
        make(&cache, &asset, &exposure(1.0)).source,
        ThumbSource::Cache
    );
}

#[test]
fn the_key_follows_files_and_effective_edits() {
    let setup = Setup::new();
    let cache = setup.cache();
    let asset = setup.asset(&[
        ("P8050110.ORF", "P8050110.ORF"),
        ("P8050110.JPG", "P8050110.JPG"),
    ]);
    let key = |edits: &EditParams| cache.path_for(&asset, edits).unwrap();
    let default = key(&EditParams::default());
    assert_eq!(
        default.parent(),
        Some(setup.cache_dir.path().join("thumbs").as_path())
    );
    assert_eq!(key(&EditParams::default()), default, "stable");

    let mut disabled = exposure(1.0);
    disabled.tone.enabled = false;
    assert_eq!(key(&disabled), default, "disabled modules change nothing");
    assert_ne!(key(&exposure(1.0)), default);
    assert_ne!(key(&exposure(1.0)), key(&exposure(0.5)));

    let other_cache = ThumbCache::new(setup.cache_dir.path().join("elsewhere"));
    assert_eq!(
        other_cache
            .path_for(&asset, &EditParams::default())
            .unwrap()
            .file_name(),
        default.file_name(),
        "the name does not depend on the cache location"
    );

    let jpeg = setup.files.path().join("P8050110.JPG");
    let touch = |path: &Path, at: SystemTime| {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(at)
            .unwrap();
    };
    touch(&jpeg, SystemTime::now() - Duration::from_secs(3600));
    let after_jpeg_touch = key(&EditParams::default());
    assert_ne!(
        after_jpeg_touch, default,
        "either file's mtime is in the key"
    );

    fs::OpenOptions::new()
        .append(true)
        .open(&jpeg)
        .unwrap()
        .set_len(fs::metadata(&jpeg).unwrap().len() + 1)
        .unwrap();
    touch(&jpeg, SystemTime::now() - Duration::from_secs(3600));
    assert_ne!(
        key(&EditParams::default()),
        after_jpeg_touch,
        "size is in the key"
    );
}

#[test]
fn a_corrupt_cache_entry_is_replaced() {
    let setup = Setup::new();
    let cache = setup.cache();
    let asset = setup.asset(&[("IMG_4002.JPG", "IMG_4002.JPG")]);
    let path = cache.path_for(&asset, &EditParams::default()).unwrap();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, b"not a jpeg").unwrap();

    let thumb = make(&cache, &asset, &EditParams::default());
    assert_eq!(thumb.source, ThumbSource::Encoded);
    assert_eq!(
        image::open(&path).unwrap().into_rgb8().dimensions(),
        (384, 512)
    );
}

/// A photo that fills the decode memory budget holds up every other photo, but a cached
/// thumbnail is not one.
#[test]
fn a_cached_thumbnail_does_not_wait_for_a_large_photo() {
    let setup = Setup::new();
    let cache = setup.cache();
    let small = setup.files.path().join("small.png");
    RgbImage::from_pixel(300, 200, image::Rgb([9, 90, 200]))
        .save(&small)
        .unwrap();
    let large = setup.files.path().join("large.png");
    image::GrayImage::new(12_000, 12_000).save(&large).unwrap();
    let mut assets = group_into_assets([small, large]);
    assert_eq!(assets.len(), 2);
    let (small, large) = (assets.remove(1), assets.remove(0));
    let edits = EditParams::default();
    make(&cache, &small, &edits);

    let (decoding, longest_hit) = std::thread::scope(|scope| {
        let decode = scope.spawn(|| {
            let started = Instant::now();
            make(&cache, &large, &EditParams::default());
            started.elapsed()
        });
        let mut longest = Duration::ZERO;
        while !decode.is_finished() {
            let started = Instant::now();
            assert_eq!(make(&cache, &small, &edits).source, ThumbSource::Cache);
            longest = longest.max(started.elapsed());
        }
        (decode.join().unwrap(), longest)
    });
    assert!(
        longest_hit < decoding / 2,
        "a hit took {longest_hit:?} of the {decoding:?} the large photo took"
    );
}

#[test]
fn a_cache_entry_that_is_cut_short_oversized_or_not_a_file_is_made_again() {
    let setup = Setup::new();
    let cache = setup.cache();
    let photo = setup.files.path().join("photo.png");
    RgbImage::from_fn(300, 200, |x, y| image::Rgb([x as u8, y as u8, 90]))
        .save(&photo)
        .unwrap();
    let asset = group_into_assets([photo]).remove(0);
    let edits = EditParams::default();
    let fresh = make(&cache, &asset, &edits);
    assert_eq!(fresh.source, ThumbSource::Encoded);
    let path = cache.path_for(&asset, &edits).unwrap();
    let whole = fs::read(&path).unwrap();

    let mut wide = Vec::new();
    RgbImage::new(THUMB_EDGE + 1, 8)
        .write_to(
            &mut std::io::Cursor::new(&mut wide),
            image::ImageFormat::Jpeg,
        )
        .unwrap();
    let mut padded = whole.clone();
    padded.resize(3 << 20, 0);
    padded.extend([0xff, 0xd9]);
    for (bytes, why) in [
        (&whole[..whole.len() / 2], "cut short"),
        (&whole[..whole.len() - 1], "cut by one byte"),
        (&[][..], "empty"),
        (&wide[..], "wider than a thumbnail"),
        (&padded[..], "larger than any thumbnail"),
    ] {
        fs::write(&path, bytes).unwrap();
        assert_eq!(
            make(&cache, &asset, &edits).source,
            ThumbSource::Encoded,
            "{why}"
        );
        assert_eq!(fs::read(&path).unwrap(), whole, "{why}");
    }
    assert_eq!(make(&cache, &asset, &edits).source, ThumbSource::Cache);

    let elsewhere = setup.files.write("elsewhere.jpg", &whole);
    fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &path).unwrap();
    assert_eq!(make(&cache, &asset, &edits).source, ThumbSource::Encoded);
    assert!(fs::symlink_metadata(&path).unwrap().is_file());
    assert_eq!(fs::read(&elsewhere).unwrap(), whole);
}

#[test]
fn a_damaged_entry_marked_read_only_is_replaced_and_no_other_file_is_left() {
    let setup = Setup::new();
    let cache = setup.cache();
    let photo = setup.files.path().join("photo.png");
    RgbImage::new(30, 20).save(&photo).unwrap();
    let asset = group_into_assets([photo]).remove(0);
    let edits = EditParams::default();
    make(&cache, &asset, &edits);
    let path = cache.path_for(&asset, &edits).unwrap();
    fs::write(&path, b"torn by a power cut").unwrap();
    let mut permissions = fs::metadata(&path).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&path, permissions).unwrap();

    let made = make(&cache, &asset, &edits);
    assert_eq!((made.source, made.not_cached), (ThumbSource::Encoded, None));
    assert_eq!(make(&cache, &asset, &edits).source, ThumbSource::Cache);
    assert_eq!(setup.cached_files(), [path]);
}

/// Photos in a private folder must not be readable as thumbnails.
#[test]
fn the_cache_folder_is_private_and_an_existing_one_keeps_its_mode() {
    let setup = Setup::new();
    let photo = setup.files.path().join("photo.png");
    RgbImage::new(30, 20).save(&photo).unwrap();
    let asset = group_into_assets([photo]).remove(0);
    let mode = |dir: &Path| fs::metadata(dir).unwrap().permissions().mode() & 0o777;
    let made = setup.cache_dir.path().join("crema");
    let shared = setup.cache_dir.path().join("shared");
    fs::create_dir(&shared).unwrap();
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o750)).unwrap();
    for dir in [made.join("thumbs"), shared.clone()] {
        let cache = ThumbCache::new(dir);
        let edits = EditParams::default();
        let made = make(&cache, &asset, &edits);
        assert_eq!(made.not_cached, None);
        assert_eq!(mode(&cache.path_for(&asset, &edits).unwrap()) & 0o077, 0);
    }
    assert_eq!(mode(&made), 0o700);
    assert_eq!(mode(&made.join("thumbs")), 0o700);
    assert_eq!(mode(&shared), 0o750);
}

/// A file that claims `bytes` without using the drive, last used `days` ago.
fn sparse(path: &Path, bytes: u64, days: u64) {
    let file = fs::File::create(path).unwrap();
    file.set_len(bytes).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(days * 24 * 3600))
        .unwrap();
}

fn small_photos(setup: &Setup, count: u8) -> Vec<Asset> {
    group_into_assets((0..count).map(|n| {
        let path = setup.files.path().join(format!("{n}.png"));
        RgbImage::from_pixel(30, 20, image::Rgb([n, 90, 200]))
            .save(&path)
            .unwrap();
        path
    }))
}

fn wait_until_gone(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while path.exists() {
        assert!(Instant::now() < deadline, "{} stays", path.display());
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The cache folder may hold what Crema did not put there, or be a folder of photos someone
/// pointed `--cache` at, so only names the cache makes are ever deleted.
#[test]
fn a_cache_over_its_budget_drops_the_entries_used_longest_ago_and_nothing_else() {
    const GIB: u64 = 1 << 30;
    let setup = Setup::new();
    let cache = setup.cache();
    fs::create_dir(cache.dir()).unwrap();
    let at = |name: &str| cache.dir().join(name);
    let hash = |digit: &str| digit.repeat(64);

    let oldest = at(&format!("{}.jpg", hash("a")));
    let older = at(&format!("{}.jpg", hash("b")));
    let recent = at(&format!("{}.jpg", hash("c")));
    let dead_temp = at(&format!(".{}.jpg.crema-1-2.tmp", hash("a")));
    sparse(&oldest, 3 * GIB, 30);
    sparse(&older, 3 * GIB, 20);
    sparse(&recent, 3 * GIB, 10);
    sparse(&dead_temp, 1, 1);

    let mut others = vec![
        setup.files.path().join(format!("{}.jpg", hash("a"))),
        at("holiday.jpg"),
        at(&format!("{}.jpg", hash("F"))),
        at(&format!("{}.jpg", "a".repeat(63))),
        at(&format!("{}.jpeg", hash("a"))),
        at(&format!("{}.xmp", hash("a"))),
        at(".holiday.jpg.crema-1-2.tmp"),
        at(&format!(".{}.jpg.crema-1.tmp", hash("a"))),
    ];
    for id in [
        "0-2",
        "01-2",
        "1-02",
        "4294967296-1",
        "1-18446744073709551616",
    ] {
        others.push(at(&format!(".{}.jpg.crema-{id}.tmp", hash("a"))));
    }
    for path in &others {
        sparse(path, 5 * GIB, 99);
    }
    let live_temp = at(&format!(".{}.jpg.crema-1-3.tmp", hash("a")));
    sparse(&live_temp, 1, 0);
    let folder = at(&format!("{}.jpg", hash("d")));
    fs::create_dir(&folder).unwrap();
    let link = at(&format!("{}.jpg", hash("e")));
    std::os::unix::fs::symlink(&others[0], &link).unwrap();
    let hard_link = at(&format!("{}.jpg", hash("0")));
    fs::hard_link(&others[0], &hard_link).unwrap();
    others.extend([live_temp, folder, link, hard_link]);

    let photo = &small_photos(&setup, 1)[0];
    make(&cache, photo, &EditParams::default());
    wait_until_gone(&older);
    wait_until_gone(&dead_temp);
    assert!(!oldest.exists());
    assert!(recent.exists(), "what is left fits");
    assert_eq!(
        make(&cache, photo, &EditParams::default()).source,
        ThumbSource::Cache
    );
    for path in others {
        assert!(fs::symlink_metadata(&path).is_ok(), "{}", path.display());
    }
}

#[test]
fn a_hard_link_in_the_cache_neither_supplies_pixels_nor_changes_the_other_photo() {
    let setup = Setup::new();
    let cache = setup.cache();
    let photos = small_photos(&setup, 1);
    let edits = EditParams::default();
    let path = cache.path_for(&photos[0], &edits).unwrap();
    fs::create_dir_all(cache.dir()).unwrap();
    let other = setup.files.path().join("other.jpg");
    RgbImage::from_pixel(10, 10, image::Rgb([250, 20, 20]))
        .save(&other)
        .unwrap();
    fs::File::open(&other)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH)
        .unwrap();
    fs::hard_link(&other, &path).unwrap();
    let before = crema_io::FileStamp::read(&other).unwrap();

    let thumbnail = make(&cache, &photos[0], &edits);
    assert_eq!(crema_io::FileStamp::read(&other).unwrap(), before);
    assert_eq!(thumbnail.source, ThumbSource::Encoded);
    assert_eq!(thumbnail.image.dimensions(), (30, 20));
    assert!(thumbnail.not_cached.is_some());
    assert_eq!(crema_io::FileStamp::read(&path).unwrap(), before);
}

#[test]
fn a_thumbnail_still_in_use_counts_as_recent() {
    let setup = Setup::new();
    let cache = setup.cache();
    let photo = &small_photos(&setup, 1)[0];
    let edits = EditParams::default();
    make(&cache, photo, &edits);
    let path = cache.path_for(photo, &edits).unwrap();
    let used = |ago: Duration| {
        let then = SystemTime::now() - ago;
        fs::File::open(&path).unwrap().set_modified(then).unwrap();
        assert_eq!(make(&cache, photo, &edits).source, ThumbSource::Cache);
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        modified.duration_since(then).unwrap()
    };
    let hour = Duration::from_secs(3600);
    assert!(used(48 * hour) > 47 * hour, "used now");
    assert!(
        used(hour) < Duration::from_secs(60),
        "scrolling does not write to every file it shows"
    );
}

#[cfg(unix)]
#[test]
fn replacing_a_cache_symlink_never_changes_the_original_it_points_to() {
    let setup = Setup::new();
    let asset = setup.asset(&[("IMG_4002.JPG", "photo.JPG")]);
    let original = setup.files.copy_fixture("P8020007.ORF", "original.ORF");
    let before = fs::read(&original).unwrap();
    let cache = setup.cache();
    let path = cache.path_for(&asset, &EditParams::default()).unwrap();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&original, &path).unwrap();
    let thumb = make(&cache, &asset, &EditParams::default());
    assert_eq!(thumb.source, ThumbSource::Encoded);
    assert!(
        fs::read(original).unwrap() == before,
        "an original is never a cache output"
    );
    assert!(!fs::symlink_metadata(path).unwrap().is_symlink());
}

#[test]
fn a_missing_file_is_an_io_error() {
    let setup = Setup::new();
    let asset = setup.asset(&[("IMG_4002.JPG", "IMG_4002.JPG")]);
    fs::remove_file(asset.primary().path()).unwrap();
    assert!(matches!(
        setup.cache().thumbnail(&asset, &EditParams::default()),
        Err(ThumbError::Io { .. })
    ));
}

#[test]
fn a_cache_that_cannot_be_written_still_delivers_thumbnails_and_says_so_once() {
    let setup = Setup::new();
    let blocker = setup.cache_dir.path().join("thumbs");
    fs::write(&blocker, b"a file where the cache folder should be").unwrap();
    let cache = setup.cache();
    let jpeg = setup.asset(&[("IMG_4002.JPG", "IMG_4002.JPG")]);
    let edits = EditParams::default();

    let first = make(&cache, &jpeg, &edits);
    assert_eq!(first.source, ThumbSource::Encoded);
    assert_eq!(first.image.width().max(first.image.height()), THUMB_EDGE);
    let reason = first.not_cached.expect("the first failure is reported");
    assert!(reason.contains(&*blocker.to_string_lossy()), "{reason}");
    let again = make(&cache.clone(), &jpeg, &exposure(1.0));
    assert_eq!(again.source, ThumbSource::Develop);
    assert_eq!(again.not_cached, None, "reported once, not per thumbnail");

    fs::remove_file(&blocker).unwrap();
    let stored = make(&cache, &jpeg, &exposure(0.5));
    assert_eq!(stored.not_cached, None);
    assert_eq!(setup.cached_files().len(), 1);
    fs::remove_dir_all(&blocker).unwrap();
    fs::write(&blocker, b"blocked again").unwrap();
    let after = make(&cache, &jpeg, &exposure(-0.5));
    assert!(
        after.not_cached.is_some(),
        "a new failure after a success is news"
    );
}

#[test]
fn an_edited_truncated_jpeg_is_never_cached() {
    let setup = Setup::new();
    let bytes = common::shoot::jpeg(&common::shoot::scene(2), None);
    let path = setup.files.write("cut.jpg", &bytes[..bytes.len() / 2]);
    let asset = group_into_assets(vec![path]).remove(0);
    let cache = setup.cache();
    assert!(cache.thumbnail(&asset, &EditParams::default()).is_err());
    let result = cache.thumbnail(&asset, &exposure(0.5)).map(|t| t.source);
    assert!(
        result.is_err() && setup.cached_files().is_empty(),
        "{result:?}, cache {:?}",
        setup.cached_files()
    );
}

#[test]
fn a_damaged_thumbnail_with_an_end_marker_is_rebuilt() {
    let setup = Setup::new();
    let cache = setup.cache();
    let path = setup.files.path().join("a.png");
    RgbImage::from_fn(512, 512, |x, y| image::Rgb([(x * y) as u8, 240, 30]))
        .save(&path)
        .unwrap();
    let asset = group_into_assets(vec![path]).remove(0);
    let edits = EditParams::default();
    let _ = make(&cache, &asset, &edits);
    let stored = cache.path_for(&asset, &edits).unwrap();
    let good = make(&cache, &asset, &edits);
    assert_eq!(good.source, ThumbSource::Cache);
    let mut bytes = fs::read(&stored).unwrap();
    bytes.drain(bytes.len() / 2..bytes.len() - 2);
    fs::write(&stored, bytes).unwrap();
    let again = make(&cache, &asset, &edits);
    let repaired = make(&cache, &asset, &edits);
    assert_eq!(repaired.source, ThumbSource::Cache);
    assert_eq!(repaired.image, good.image);
    assert_ne!(again.source, ThumbSource::Cache);
}
