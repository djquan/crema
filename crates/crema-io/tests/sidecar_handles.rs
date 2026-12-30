mod common;

use crema_io::xmp::{self, Job, SidecarChange};

// Run this binary under ulimit -n 64 to exercise descriptor pressure.
#[test]
fn large_rating_batches_leave_handles_for_commit() {
    write_ratings();
    rate_in_parallel();
}

fn rate_in_parallel() {
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(write_ratings);
        }
    });
}

fn write_ratings() {
    let dir = common::TempDir::new("many");
    let photos = crema_core::group_into_assets(
        (0..96)
            .map(|i| {
                let path = dir.path().join(format!("item{i}.jpg"));
                image::RgbImage::new(10, 10).save(&path).unwrap();
                path
            })
            .collect::<Vec<_>>(),
    );
    let change = SidecarChange {
        rating: crema_core::Rating::new(4),
        ..Default::default()
    };
    let jobs: Vec<_> = photos.iter().map(|a| Job::unbound(a, &change)).collect();
    let results = xmp::write_batch(&jobs);
    assert_eq!(results.len(), 96);
    for (photo, result) in photos.iter().zip(results) {
        result.unwrap();
        assert_eq!(xmp::read(photo).unwrap().rating, change.rating.unwrap());
    }
}

#[test]
fn a_small_file_limit_still_leaves_room_to_recheck_the_first_photo() {
    const LIMITED: &str = "CREMA_TEST_SIDECAR_LIMIT";
    if std::env::var_os(LIMITED).is_some() {
        write_ratings();
        #[cfg(target_os = "linux")]
        rate_in_parallel();
        return;
    }
    // Setting the limit here would also constrain other tests in this process.
    let result = std::process::Command::new("sh")
        .args(["-c", "ulimit -n 24 && exec \"$@\"", "sh"])
        .arg(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "a_small_file_limit_still_leaves_room_to_recheck_the_first_photo",
        ])
        .env(LIMITED, "1")
        .output()
        .unwrap();
    assert!(
        result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
        "{}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr),
    );
}
