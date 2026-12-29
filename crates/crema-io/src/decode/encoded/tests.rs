use super::*;
use crate::decode::budget::DECODE_BUDGET;

#[test]
fn whole_inputs_reserve_their_copies_until_the_last_read() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/synthetic/sane.HEIC");
    let input = read_whole(&path).unwrap();
    assert_eq!(
        input._permit.reserved(),
        input.bytes.len() as u64 * HEIC_BYTES_PER_FILE_BYTE
    );
    drop(input);

    let dir = crate::testing::TempDir::new("buffer");
    let path = dir.path().join("buffer.jpg");
    RgbImage::from_pixel(8, 6, image::Rgb([30, 80, 140]))
        .save(&path)
        .unwrap();
    let jpeg = Encoded::open(&path).unwrap();
    let Contents::Whole(input) = jpeg.contents else {
        panic!("the JPEG was not buffered")
    };
    assert_eq!(
        input._permit.reserved(),
        jpeg.len * ENCODED_BYTES_PER_FILE_BYTE
    );
    let grown = BufferedInput::read(open_regular(&path).unwrap(), jpeg.len - 1, 2);
    assert!(matches!(grown, Err(e) if e.kind() == io::ErrorKind::FileTooLarge));
}

#[test]
fn an_encoded_preview_waits_for_the_shared_memory_budget() {
    use std::sync::mpsc;
    use std::time::Duration;

    let dir = crate::testing::TempDir::new("preview-budget");
    let path = dir.path().join("preview-budget.jpg");
    RgbImage::from_pixel(8, 6, image::Rgb([30, 80, 140]))
        .save(&path)
        .unwrap();
    let held = GATE.admit(DECODE_BUDGET);
    let (tx, rx) = mpsc::channel();
    let (started, waiting) = mpsc::channel();
    let worker_path = path.clone();
    let worker = std::thread::spawn(move || {
        started.send(()).unwrap();
        tx.send(encoded_preview(&worker_path, 4)).unwrap();
    });
    waiting.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(matches!(
        rx.recv_timeout(Duration::from_millis(100)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));
    drop(held);
    let preview = rx.recv_timeout(Duration::from_secs(60)).unwrap().unwrap();
    assert_eq!(preview.image.dimensions(), (4, 3));
    assert_eq!(preview.orientation, Orientation::Normal);
    worker.join().unwrap();
}

#[test]
fn streamed_photos_reserve_their_metadata_even_when_the_picture_is_small() {
    use image::{
        ImageEncoder,
        codecs::{png::PngEncoder, tiff::TiffEncoder},
    };
    fn write(mut encoder: impl ImageEncoder) {
        encoder.set_icc_profile(vec![0; 1 << 20]).unwrap();
        RgbImage::from_pixel(8, 6, image::Rgb([30, 80, 140]))
            .write_with_encoder(encoder)
            .unwrap();
    }
    let dir = crate::testing::TempDir::new("header-budget");
    for ext in ["png", "tif"] {
        let path = dir.path().join(format!("small.{ext}"));
        let file = fs::File::create(&path).unwrap();
        if ext == "png" {
            write(PngEncoder::new(file));
            assert!(fs::metadata(&path).unwrap().len() < 16 << 10);
        } else {
            write(TiffEncoder::new(file));
        }
        assert_eq!(encoded_dimensions(&path).unwrap(), (8, 6));
        let (decoded, permit) = decode_encoded(&path, Extent::Full).unwrap();
        assert_eq!(decoded.image.pixels.len(), 48);
        assert!(permit.reserved() >= METADATA_ROOM, "{ext}");
        drop(permit);
        let preview = encoded_preview(&path, 4).unwrap();
        assert_eq!(preview.image.get_pixel(0, 0).0, [30, 80, 140]);
    }
}

#[test]
fn reading_dimensions_waits_for_header_space_before_opening_a_streamed_decoder() {
    use std::sync::mpsc;
    use std::time::Duration;

    let dir = crate::testing::TempDir::new("streamed-headers");
    let png = dir.path().join("small.png");
    let tiff = dir.path().join("small.tif");
    let image = RgbImage::from_pixel(8, 6, image::Rgb([30, 80, 140]));
    image.save(&png).unwrap();
    image.save(&tiff).unwrap();
    let input = INPUTS.admit(INPUT_BUDGET);
    let held = GATE.admit(DECODE_BUDGET);
    let (tx, rx) = mpsc::channel();
    let (started, ready) = mpsc::channel();
    std::thread::scope(|scope| {
        for path in [&png, &tiff] {
            scope.spawn(|| {
                started.send(()).unwrap();
                tx.send(encoded_dimensions(path)).unwrap();
            });
        }
        for _ in 0..2 {
            ready.recv_timeout(Duration::from_secs(10)).unwrap();
        }
        let early = rx.recv_timeout(Duration::from_millis(100));
        drop(held);
        drop(input);
        assert!(matches!(early, Err(mpsc::RecvTimeoutError::Timeout)));
        for _ in 0..2 {
            assert_eq!(
                rx.recv_timeout(Duration::from_secs(60)).unwrap().unwrap(),
                (8, 6)
            );
        }
    });
}

#[test]
fn a_tiff_whose_dimensions_changed_cannot_use_the_first_pictures_reservation() {
    let dir = crate::testing::TempDir::new("changed-tiff");
    let path = dir.path().join("photo.tif");
    RgbImage::new(8, 6).save(&path).unwrap();
    let file = Encoded::open(&path).unwrap();
    let mut input = tiff_input(file.reader().unwrap(), file.len).unwrap();
    assert_eq!(input.dimensions, Some((8, 6)));
    assert!(input.permit.reserved() < DECODE_BUDGET);
    RgbImage::new(800, 600).save(&path).unwrap();
    let decoder = file.decoder(&path).unwrap();
    assert!(
        matches!(input.check(&path, &decoder, file.len), Err(DecodeError::Damaged {path: reported, ..}) if reported == path)
    );
}
