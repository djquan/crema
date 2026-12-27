use std::collections::HashSet;

use crema_library::PhotoKey;
use crema_vision::Rect;

use super::*;
use crate::testing::TempDir;

fn workers(dir: &TempDir) -> (Recognizer, Receiver<(thread::ThreadId, Heard)>) {
    let dirs = Dirs {
        config: dir.path().join("config"),
        cache: dir.path().join("cache"),
        data: dir.path().join("data"),
    };
    let (tx, rx) = mpsc::channel();
    let recognizer = Recognizer::new(&dirs, move |heard| {
        let _ = tx.send((thread::current().id(), heard));
    });
    (recognizer, rx)
}

#[test]
fn a_download_retry_reuses_the_worker_and_reports_the_storage_error_each_time() {
    let dir = TempDir::new("download-worker");
    let block = dir.path().join("data");
    std::fs::write(&block, b"keep").unwrap();
    let (mut recognizer, rx) = workers(&dir);
    let mut workers = HashSet::new();
    for turn in 1..=4 {
        recognizer.run(Order::Download {
            turn,
            files: vec![crema_library::SUBJECT],
        });
        let (worker, reply) = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let Heard::Downloaded {
            turn: received,
            result: Err(reason),
        } = reply
        else {
            panic!("missing download failure");
        };
        assert_eq!(turn, received);
        assert!(reason.contains("models"), "{reason}");
        workers.insert(worker);
    }
    assert_eq!(std::fs::read(block).unwrap(), b"keep");
    assert_eq!(workers.len(), 1);
}

#[test]
fn successive_face_requests_share_workers_and_deliver_each_picture() {
    let dir = TempDir::new("recognizer-workers");
    let path = dir.path().join("person.png");
    image::RgbImage::from_pixel(160, 96, image::Rgb([72, 120, 190]))
        .save(&path)
        .unwrap();
    let photo = PhotoKey::of(&path).unwrap();
    let (mut recognizer, rx) = workers(&dir);
    let mut expected = HashSet::new();
    for n in 0..24 {
        let spot = Spot {
            photo,
            rect: Rect {
                x: n as f32 / 32.0,
                y: 0.25,
                width: 0.125,
                height: 0.25,
            },
        };
        expected.insert(spot.key());
        recognizer.run(Order::Faces {
            turn: 1,
            wanted: vec![(spot, vec![path.clone()])],
        });
    }
    let mut workers = HashSet::new();
    while !expected.is_empty() {
        let (worker, reply) = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let Heard::Face {
            turn: 1,
            spot,
            picture: Some(Handle::Rgba { pixels, .. }),
        } = reply
        else {
            panic!("a requested face was not delivered");
        };
        assert!(expected.remove(&spot.key()));
        assert_eq!(&pixels[..4], &[72, 120, 190, 255]);
        workers.insert(worker);
    }
    assert!(workers.len() <= FACE_THREADS, "{} workers", workers.len());
}
