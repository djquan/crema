//! Which drive a folder is on. A path alone does not say: another memory card at the same mount
//! point has the same paths.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

const TABLE: &str = "/proc/self/mountinfo";
const UUIDS: &str = "/dev/disk/by-uuid";
/// File systems without a time of creation report the start of 1970 or of 1980.
const FIRST_TRUE_BIRTH: Duration = Duration::from_secs(11 * 365 * 24 * 60 * 60);

/// A mounted drive or share other than the one the system started from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Volume {
    pub(crate) mount: PathBuf,
    /// What tells this drive from another at the same place, or `None` when nothing does.
    pub(crate) id: Option<[u8; 16]>,
}

/// Whether `then` and `now` are certainly one drive. `None` is the system's own.
pub(crate) fn same_drive(then: Option<&Volume>, now: Option<&Volume>) -> bool {
    match (then, now) {
        (None, None) => true,
        (Some(then), Some(now)) => then.id.is_some() && then == now,
        _ => false,
    }
}

/// The drives as they are mounted now. Made anew for each look, because drives come and go.
pub(crate) struct Mounts {
    /// Empty where the system has no table of them, such as on macOS.
    table: Vec<Mount>,
    folders: HashMap<PathBuf, Option<Volume>>,
    ids: HashMap<PathBuf, Option<[u8; 16]>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Mount {
    at: PathBuf,
    /// The folder of the drive that is mounted here, which is not `/` for a bind mount.
    root: PathBuf,
    source: OsString,
}

impl Mounts {
    pub(crate) fn now() -> Mounts {
        Mounts {
            table: fs::read(TABLE).map_or_else(|_| Vec::new(), |table| parse(&table)),
            folders: HashMap::new(),
            ids: HashMap::new(),
        }
    }

    /// The drive the folder `dir` is on, or would be: a folder that is gone counts as on the
    /// drive of the nearest one above it that is there.
    pub(crate) fn of(&mut self, dir: &Path) -> io::Result<Option<Volume>> {
        if let Some(volume) = self.folders.get(dir) {
            return Ok(volume.clone());
        }
        let real = nearest(dir)?;
        let mount = if self.table.is_empty() {
            device_top(&real)?
        } else {
            let mounts = self.table.iter().map(|mount| &mount.at);
            mounts
                .filter(|at| real.starts_with(at))
                .max_by_key(|at| at.components().count())
                .cloned()
        };
        let volume = mount.filter(|at| at != Path::new("/")).map(|mount| Volume {
            id: *self
                .ids
                .entry(mount.clone())
                .or_insert_with(|| identity(&self.table, &mount)),
            mount,
        });
        self.folders.insert(dir.to_path_buf(), volume.clone());
        Ok(volume)
    }
}

fn nearest(dir: &Path) -> io::Result<PathBuf> {
    let mut last = io::Error::from(io::ErrorKind::NotFound);
    for folder in dir.ancestors() {
        match fs::canonicalize(folder) {
            Ok(real) => return Ok(real),
            Err(e) if e.kind() == io::ErrorKind::NotFound => last = e,
            Err(e) => return Err(e),
        }
    }
    Err(last)
}

/// The highest folder on the device `dir` is on.
fn device_top(dir: &Path) -> io::Result<Option<PathBuf>> {
    let device = fs::metadata(dir)?.dev();
    let mut top = dir;
    for folder in dir.ancestors() {
        if fs::metadata(folder)?.dev() != device {
            break;
        }
        top = folder;
    }
    Ok(Some(top.to_path_buf()))
}

fn identity(table: &[Mount], at: &Path) -> Option<[u8; 16]> {
    // Of two drives mounted at one place, the later one hides the other.
    let mount = table.iter().rev().find(|mount| mount.at == at);
    let source = mount.and_then(|mount| {
        let source = mount.source.as_bytes();
        let shared = source.starts_with(b"//") || source.windows(2).any(|two| two == b":/");
        let name = if shared {
            Some(mount.source.clone())
        } else {
            uuid(Path::new(&mount.source))
        }?;
        Some([name.as_bytes(), b"\0", mount.root.as_os_str().as_bytes()].concat())
    });
    let source = source.or_else(|| {
        let meta = fs::metadata(at).ok()?;
        let born = meta.created().ok()?.duration_since(UNIX_EPOCH).ok()?;
        birthmark(born, meta.ino())
    })?;
    let mut id = [0; 16];
    id.copy_from_slice(&blake3::hash(&source).as_bytes()[..16]);
    Some(id)
}

/// What the time `born`, since 1970, at which the top folder of a drive was made says of it.
fn birthmark(born: Duration, inode: u64) -> Option<Vec<u8>> {
    (born > FIRST_TRUE_BIRTH).then(|| format!("born {born:?} {inode}").into_bytes())
}

/// The name the system gives the file system on a block device.
fn uuid(device: &Path) -> Option<OsString> {
    if !device.starts_with("/dev") {
        return None;
    }
    let device = fs::canonicalize(device).ok()?;
    fs::read_dir(UUIDS)
        .ok()?
        .flatten()
        .find(|entry| fs::canonicalize(entry.path()).is_ok_and(|named| named == device))
        .map(|entry| entry.file_name())
}

/// Reads lines such as `36 35 98:0 /root /at rw,noatime master:1 - ext3 /dev/sda1 rw`.
fn parse(table: &[u8]) -> Vec<Mount> {
    let line = |line: &[u8]| {
        let mut fields = line.split(|&byte| byte == b' ');
        let root = plain(fields.nth(3)?);
        let at = plain(fields.next()?);
        fields.find(|&field| field == b"-")?;
        let source = plain(fields.nth(1)?);
        Some(Mount {
            at: at.into(),
            root: root.into(),
            source,
        })
    };
    table
        .split(|&byte| byte == b'\n')
        .filter_map(line)
        .collect()
}

/// Undoes the `\040` that stands for a space, and the like.
fn plain(field: &[u8]) -> OsString {
    let mut bytes = Vec::with_capacity(field.len());
    let mut rest = field;
    while let Some((&byte, after)) = rest.split_first() {
        let code = (byte == b'\\')
            .then(|| after.first_chunk::<3>())
            .flatten()
            .and_then(|code| u8::from_str_radix(str::from_utf8(code).ok()?, 8).ok());
        bytes.push(code.unwrap_or(byte));
        rest = &after[if code.is_some() { 3 } else { 0 }..];
    }
    OsString::from_vec(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir as Folder;

    fn volume(mount: &str, id: Option<u8>) -> Volume {
        Volume {
            mount: mount.into(),
            id: id.map(|n| [n; 16]),
        }
    }

    #[test]
    fn a_table_of_mounts_is_read_with_its_spaces_and_optional_fields() {
        let table = b"1 0 259:2 / / rw shared:1 - ext4 /dev/nvme0n1p2 rw\n\
            90 1 8:1 / /media/dan/MY\\040CARD rw,nosuid shared:9 master:2 - vfat /dev/sda1 rw\n\
            91 1 0:60 /photos /mnt/share rw - cifs //nas/photo\\134s rw\n\
            damaged line\n";
        let mount = |at: &str, root: &str, source: &str| Mount {
            at: at.into(),
            root: root.into(),
            source: source.into(),
        };
        assert_eq!(
            parse(table),
            [
                mount("/", "/", "/dev/nvme0n1p2"),
                mount("/media/dan/MY CARD", "/", "/dev/sda1"),
                mount("/mnt/share", "/photos", "//nas/photo\\s"),
            ]
        );
    }

    #[test]
    fn only_a_drive_that_can_be_told_from_others_is_ever_the_same_one() {
        let (a, b) = (volume("/m", Some(1)), volume("/m", Some(2)));
        assert!(same_drive(None, None));
        assert!(same_drive(Some(&a), Some(&a)));
        assert!(!same_drive(Some(&a), Some(&b)), "another card");
        assert!(!same_drive(Some(&a), Some(&volume("/n", Some(1)))));
        assert!(!same_drive(Some(&a), None), "it is away");
        assert!(!same_drive(None, Some(&a)), "a drive hides the folder");
        let unknown = volume("/m", None);
        assert!(!same_drive(Some(&unknown), Some(&unknown)));
    }

    #[test]
    fn a_share_is_known_by_its_name_and_by_the_folder_of_it_that_is_mounted() {
        let folder = Folder::new("volume-share");
        let share = |source: &str, root: &str| {
            let mount = Mount {
                at: folder.0.clone(),
                root: root.into(),
                source: source.into(),
            };
            identity(&[mount], &folder.0).unwrap()
        };
        let one = share("//nas/photos", "/");
        assert_eq!(one, share("//nas/photos", "/"));
        assert_ne!(one, share("//nas/other", "/"));
        assert_ne!(one, share("//nas/photos", "/trip"));
        assert_ne!(share("nas:/a", "/"), share("nas:/b", "/"));
    }

    #[test]
    fn a_folder_that_is_gone_is_on_the_drive_of_the_one_above_it() {
        let folder = Folder::new("volume-gone");
        let mut mounts = Mounts::now();
        let here = mounts.of(&folder.0).unwrap();
        assert_eq!(mounts.of(&folder.0.join("no/such/folder")).unwrap(), here);
    }

    #[test]
    fn without_a_table_a_drive_is_found_by_its_device() {
        let shm = Path::new("/dev/shm");
        if !shm.is_dir() {
            return;
        }
        let mut mounts = Mounts {
            table: Vec::new(),
            folders: HashMap::new(),
            ids: HashMap::new(),
        };
        let found = mounts.of(shm).unwrap().unwrap();
        assert_eq!(found.mount, shm);
        assert_eq!(Mounts::now().of(shm).unwrap().unwrap(), found);
    }
    #[test]
    fn a_time_of_creation_that_every_such_drive_reports_tells_none_apart() {
        let years = |n: u64| Duration::from_secs(n * 365 * 24 * 60 * 60 + 3 * 24 * 60 * 60);
        assert_eq!(birthmark(Duration::ZERO, 1), None);
        assert_eq!(birthmark(years(10), 1), None, "1980, as on a card");
        assert_ne!(birthmark(years(50), 1), None);
        assert_ne!(birthmark(years(50), 1), birthmark(years(51), 1));
    }

    #[test]
    fn of_two_drives_mounted_at_one_place_the_later_one_counts() {
        let folder = Folder::new("volume-over");
        let share = |source: &str| Mount {
            at: folder.0.clone(),
            root: "/".into(),
            source: source.into(),
        };
        let id = |table: &[Mount]| identity(table, &folder.0).unwrap();
        let both = id(&[share("//nas/a"), share("//nas/b")]);
        assert_eq!(both, id(&[share("//nas/b")]));
        assert_ne!(both, id(&[share("//nas/a")]));
    }
}
