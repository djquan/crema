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
