mod common;

use common::TempDir;
use crema_library::{AlbumKind, Config, ConfigError, ConfigLease};
use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn a_config_lease_survives_atomic_saves_and_releases_on_drop() {
    let dir = TempDir::new("config-lease");
    let path = dir.path().join("settings/config.toml");
    let lease = ConfigLease::acquire(&path).unwrap();
    assert!(!path.exists());
    let photo = dir.write("photo.jpg", b"original photo bytes");
    let mut config = Config::default();
    config
        .organization
        .create(
            "Keep".into(),
            AlbumKind::Manual {
                members: BTreeSet::from([photo.clone()]),
            },
        )
        .unwrap();
    config.save(lease.path()).unwrap();
    config.thumbnail_size = 256;
    config.save(lease.path()).unwrap();
    assert!(matches!(
        ConfigLease::acquire(&path),
        Err(ConfigError::InUse { .. })
    ));
    assert_eq!(Config::load(&path).config, config);
    assert_eq!(fs::read(photo).unwrap(), b"original photo bytes");
    drop(lease);
    assert!(ConfigLease::acquire(&path).is_ok());
}

#[cfg(unix)]
#[test]
fn a_config_directory_alias_cannot_acquire_a_second_lease() {
    let dir = TempDir::new("config-lease-alias");
    let path = dir.path().join("settings/config.toml");
    let _lease = ConfigLease::acquire(&path).unwrap();
    let alias = dir.path().join("alias");
    std::os::unix::fs::symlink(path.parent().unwrap(), &alias).unwrap();
    assert!(matches!(
        ConfigLease::acquire(&alias.join("config.toml")),
        Err(ConfigError::InUse { .. })
    ));
}

#[cfg(unix)]
#[test]
fn a_config_file_alias_cannot_acquire_a_second_lease() {
    let dir = TempDir::new("config-lease-file-alias");
    let path = dir.path().join("settings/config.toml");
    let _lease = ConfigLease::acquire(&path).unwrap();
    Config::default().save(&path).unwrap();
    let alias = dir.path().join("config.toml");
    std::os::unix::fs::symlink(&path, &alias).unwrap();
    assert!(matches!(
        ConfigLease::acquire(&alias),
        Err(ConfigError::InUse { .. })
    ));
}

#[cfg(unix)]
#[test]
fn a_configuration_symlink_to_a_photo_is_refused_without_moving_the_photo() {
    let dir = TempDir::new("config-photo-link");
    let photo = dir.path().join("original.jpg");
    image::RgbImage::from_pixel(8, 6, image::Rgb([40, 90, 120]))
        .save(&photo)
        .unwrap();
    let original = fs::read(&photo).unwrap();
    let config = dir.path().join("config.toml");
    std::os::unix::fs::symlink(&photo, &config).unwrap();
    assert!(
        ConfigLease::acquire(&config).is_err(),
        "an image cannot be a linked config target"
    );
    assert!(fs::read(&photo).unwrap() == original);
    assert!(fs::symlink_metadata(config).unwrap().is_symlink());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[test]
fn a_config_lease_is_refused_by_another_process() {
    const CHILD: &str = "CREMA_TEST_CONFIG_LEASE_CHILD";
    if let Some(path) = std::env::var_os(CHILD) {
        let error = ConfigLease::acquire(&PathBuf::from(path)).unwrap_err();
        assert!(matches!(error, ConfigError::InUse { .. }));
        assert!(error.to_string().contains("another Crema"));
        return;
    }
    let dir = TempDir::new("config-lease-process");
    let path = dir.path().join("config.toml");
    let _lease = ConfigLease::acquire(&path).unwrap();
    let result = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "a_config_lease_is_refused_by_another_process",
            "--nocapture",
        ])
        .env(CHILD, path)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
}

#[test]
fn a_killed_process_releases_its_config_lease() {
    const CHILD: &str = "CREMA_TEST_CONFIG_LEASE_OWNER";
    if let Some(path) = std::env::var_os(CHILD) {
        let path = PathBuf::from(path);
        let _lease = ConfigLease::acquire(&path).unwrap();
        fs::write(path.with_extension("ready"), b"held").unwrap();
        let _ = std::io::stdin().read_exact(&mut [0u8]);
        return;
    }
    let dir = TempDir::new("config-lease-killed");
    let path = dir.path().join("config.toml");
    let mut owner = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "a_killed_process_releases_its_config_lease",
            "--nocapture",
        ])
        .env(CHILD, &path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !path.with_extension("ready").exists() {
        if Instant::now() > deadline {
            let _ = owner.kill();
            let _ = owner.wait();
            panic!("the child did not acquire its config lease");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(matches!(
        ConfigLease::acquire(&path),
        Err(ConfigError::InUse { .. })
    ));
    owner.kill().unwrap();
    owner.wait().unwrap();
    assert!(ConfigLease::acquire(&path).is_ok());
}

#[test]
fn an_unusable_lock_file_refuses_to_open_the_configuration() {
    let dir = TempDir::new("config-lease-unusable");
    fs::create_dir(dir.path().join(".crema-config.lock")).unwrap();
    let path = dir.path().join("config.toml");
    fs::write(&path, b"unreadable config must stay here").unwrap();
    assert!(matches!(
        ConfigLease::acquire(&path),
        Err(ConfigError::Io { .. })
    ));
    assert_eq!(
        fs::read(&path).unwrap(),
        b"unreadable config must stay here"
    );
}
