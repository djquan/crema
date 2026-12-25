#![allow(dead_code)]

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use std::{fs, io};

use crema_io::FileStamp;
use crema_io::xmp::SidecarChange;
use crema_library::{Journal, Kept, Note};

/// A file in `fixtures/raw/`, which `scripts/fetch-fixtures.sh` copies from the photo library.
pub fn raw_fixture(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/raw")
        .join(name);
    assert!(
        path.is_file(),
        "missing fixture {}: run scripts/fetch-fixtures.sh to copy it from the photo library",
        path.display()
    );
    path
}

/// A fresh, canonical directory removed on drop.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(label: &str) -> TempDir {
        Self::new_in(&std::env::temp_dir(), label)
    }

    pub fn new_in(parent: &Path, label: &str) -> TempDir {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = parent.join(format!(
            "crema-library-{label}-{}-{nanos}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        TempDir(fs::canonicalize(path).unwrap())
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Copies a `fixtures/raw/` file to `rel` inside the directory, creating parents.
    pub fn copy_fixture(&self, name: &str, rel: &str) -> PathBuf {
        let dest = self.0.join(rel);
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::copy(raw_fixture(name), &dest).unwrap();
        dest
    }

    pub fn write(&self, rel: &str, bytes: &[u8]) -> PathBuf {
        let dest = self.0.join(rel);
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::write(&dest, bytes).unwrap();
        dest
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Pictures for culling: scenes of hard-edged rectangles, as JPEGs that say when and by
/// what camera they were taken.
pub mod shoot {
    use image::codecs::jpeg::JpegEncoder;
    use image::{Rgb, RgbImage, imageops};

    pub const WIDTH: u32 = 1000;
    pub const HEIGHT: u32 = 700;

    /// A scene that is the same for the same `seed` and unlike any other.
    pub fn scene(seed: u64) -> RgbImage {
        let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 40) as u32
        };
        let mut picture = RgbImage::from_pixel(WIDTH, HEIGHT, Rgb([128; 3]));
        for _ in 0..80 {
            let (w, h) = (next() % 260 + 30, next() % 200 + 30);
            let (x, y) = (next() % (WIDTH - w), next() % (HEIGHT - h));
            let color = Rgb([next() as u8, next() as u8, next() as u8]);
            for row in y..y + h {
                for column in x..x + w {
                    picture.put_pixel(column, row, color);
                }
            }
        }
        picture
    }

    pub fn blurred(picture: &RgbImage, sigma: f32) -> RgbImage {
        imageops::blur(picture, sigma)
    }

    /// The EXIF of a camera: its make and model, and the moment as the camera writes it.
    pub struct Exif<'a> {
        pub make: &'a str,
        pub model: &'a str,
        /// `2026:10:04 08:04:58`
        pub date: &'a str,
        /// The digits after the decimal point.
        pub subsec: &'a str,
    }

    /// The JPEG of `picture`, with `exif` in it when given.
    pub fn jpeg(picture: &RgbImage, exif: Option<&Exif>) -> Vec<u8> {
        let mut bytes = Vec::new();
        JpegEncoder::new_with_quality(&mut bytes, 92)
            .encode_image(picture)
            .unwrap();
        let Some(exif) = exif else {
            return bytes;
        };
        let tiff = tiff(exif);
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend(tiff);
        let mut out = bytes[..2].to_vec();
        out.extend([0xff, 0xe1]);
        out.extend((app1.len() as u16 + 2).to_be_bytes());
        out.extend(app1);
        out.extend(&bytes[2..]);
        out
    }

    /// A little-endian TIFF: IFD0 with the make, model, and a pointer to the EXIF IFD, which
    /// has the date and its fraction.
    fn tiff(exif: &Exif) -> Vec<u8> {
        const IFD0: u32 = 8;
        const EXIF_IFD: u32 = IFD0 + 2 + 3 * 12 + 4;
        const DATA: u32 = EXIF_IFD + 2 + 2 * 12 + 4;
        let mut data = Vec::new();
        let mut entry = |tag: u16, text: &str| {
            let mut bytes = text.as_bytes().to_vec();
            bytes.push(0);
            let count = bytes.len() as u32;
            let value = if count <= 4 {
                bytes.resize(4, 0);
                u32::from_le_bytes(bytes.try_into().unwrap())
            } else {
                let at = DATA + data.len() as u32;
                data.extend(bytes);
                at
            };
            let mut out = tag.to_le_bytes().to_vec();
            out.extend(2u16.to_le_bytes());
            out.extend(count.to_le_bytes());
            out.extend(value.to_le_bytes());
            out
        };
        let make = entry(0x010f, exif.make);
        let model = entry(0x0110, exif.model);
        let date = entry(0x9003, exif.date);
        let subsec = entry(0x9291, exif.subsec);
        let mut out = b"II*\0".to_vec();
        out.extend(IFD0.to_le_bytes());
        out.extend(3u16.to_le_bytes());
        out.extend(make);
        out.extend(model);
        out.extend(0x8769u16.to_le_bytes());
        out.extend(4u16.to_le_bytes());
        out.extend(1u32.to_le_bytes());
        out.extend(EXIF_IFD.to_le_bytes());
        out.extend(0u32.to_le_bytes());
        out.extend(2u16.to_le_bytes());
        out.extend(date);
        out.extend(subsec);
        out.extend(0u32.to_le_bytes());
        out.extend(data);
        out
    }
}

/// Runs the calling test again where it may mount drives, and says whether this is that run.
/// Where the system does not allow it, the test does nothing.
pub fn may_mount(test: &str) -> bool {
    if std::env::var_os("CREMA_TEST_MAY_MOUNT").is_some() {
        return true;
    }
    let apart = |args: &[&str]| {
        std::process::Command::new("unshare")
            .arg("-Urm")
            .args(args)
            .env("CREMA_TEST_MAY_MOUNT", "1")
            .output()
    };
    if !apart(&["true"]).is_ok_and(|out| out.status.success()) {
        eprintln!("skipped {test}: drives cannot be mounted here");
        return false;
    }
    let me = std::env::current_exe().unwrap();
    let out = apart(&[me.to_str().unwrap(), "--exact", test, "--nocapture"]).unwrap();
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success() && said.contains("1 passed"),
        "{said}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    false
}

/// A journal, and what the app has unsaved of each photo beside it.
pub struct Session {
    journal: Journal,
    unsaved: HashMap<PathBuf, Kept>,
    made: u64,
}

pub struct Change {
    pub photo: PathBuf,
    pub file: FileStamp,
    /// What the properties it sets held before.
    pub was: SidecarChange,
    pub change: SidecarChange,
}

/// What happens to a photo, or a note as it is.
pub enum Told {
    Change(Box<Change>),
    Saved(PathBuf),
    Note(Note),
}

impl Session {
    pub fn new(journal: Journal) -> Session {
        Session {
            journal,
            unsaved: HashMap::new(),
            made: 0,
        }
    }

    pub fn open(dir: &TempDir) -> Session {
        Session::new(Journal::open(dir.path()).unwrap().journal)
    }

    /// What was found is unsaved work of this session now, under its own id, or `anew` as one
    /// more change that was made here.
    pub fn take_over(&mut self, kept: Kept, anew: bool) -> Vec<Told> {
        let id = kept.id;
        let ours = match self.unsaved.entry(kept.photo.clone()) {
            Entry::Occupied(ours) => {
                let ours = ours.into_mut();
                ours.absorb(kept);
                ours
            }
            Entry::Vacant(free) if anew => {
                self.made += 1;
                let ours = free.insert(Kept::new(self.made, kept.photo.clone()));
                ours.absorb(kept);
                ours
            }
            Entry::Vacant(free) => free.insert(kept),
        };
        let mut notes = vec![Told::Note(Note::Keep(Box::new(ours.clone())))];
        if ours.id != id {
            notes.push(Told::Note(Note::Settled(id)));
        }
        notes
    }

    pub fn note(&mut self, told: Vec<Told>) -> io::Result<()> {
        let notes = told.into_iter().map(|told| match told {
            Told::Change(told) => {
                let Change {
                    photo,
                    file,
                    was,
                    change,
                } = *told;
                let kept = self.unsaved.entry(photo).or_insert_with_key(|photo| {
                    self.made += 1;
                    Kept::new(self.made, photo.clone())
                });
                kept.set_file(file);
                kept.add(&was, change);
                Note::Keep(Box::new(kept.clone()))
            }
            Told::Saved(photo) => Note::Settled(self.unsaved.remove(&photo).unwrap().id),
            Told::Note(note) => note,
        });
        let notes = notes.collect();
        self.journal.note(notes)
    }
}

impl Deref for Session {
    type Target = Journal;

    fn deref(&self) -> &Journal {
        &self.journal
    }
}

impl DerefMut for Session {
    fn deref_mut(&mut self) -> &mut Journal {
        &mut self.journal
    }
}
