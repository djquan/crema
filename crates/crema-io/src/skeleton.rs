use std::collections::HashSet;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// SubIFDs, Exif IFD, GPS IFD, and ICC profile: the tags whose values rawler parses as IFDs
/// when it reads the root chain.
const SUB_IFD_TAGS: [u16; 4] = [330, 34665, 34853, 34675];
const MAX_CHAIN: usize = 64;

/// The bytes of a TIFF-based file that rawler reads to parse its structure, at their offsets
/// in a zeroed buffer as long as the file: the header, every IFD of the root chain and the
/// sub-IFDs it points to, and each entry's out-of-line value. Pixel data is never read, so a
/// 90 MB DNG costs a few small reads. `None` when the file is not TIFF.
pub(crate) fn tiff_skeleton(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let mut file = fs::File::open(path)?;
    let len = file.metadata()?.len();
    let mut skeleton = Skeleton {
        buf: vec![0; usize::try_from(len).map_err(io::Error::other)?],
        file: &mut file,
        little: true,
    };
    skeleton.fill(0, 8)?;
    skeleton.little = match &skeleton.buf[..2.min(skeleton.buf.len())] {
        b"II" => true,
        b"MM" => false,
        _ => return Ok(None),
    };
    if skeleton.u16_at(2) != Some(42) {
        return Ok(None);
    }
    let mut next = skeleton.u32_at(4);
    let mut seen = HashSet::new();
    while let Some(offset) = next.filter(|&o| o != 0 && seen.len() < MAX_CHAIN) {
        if !seen.insert(offset) {
            break;
        }
        next = skeleton.ifd(offset, true)?;
    }
    Ok(Some(skeleton.buf))
}

struct Skeleton<'f> {
    buf: Vec<u8>,
    file: &'f mut fs::File,
    little: bool,
}

impl Skeleton<'_> {
    /// Copies `len` bytes at `offset` from the file into the buffer, clipped to the file.
    fn fill(&mut self, offset: u64, len: u64) -> io::Result<()> {
        let end = offset.saturating_add(len).min(self.buf.len() as u64);
        if offset >= end {
            return Ok(());
        }
        self.file.seek(SeekFrom::Start(offset))?;
        self.file
            .read_exact(&mut self.buf[offset as usize..end as usize])
    }

    fn bytes<const N: usize>(&self, offset: u64) -> Option<[u8; N]> {
        let start = usize::try_from(offset).ok()?;
        self.buf.get(start..start.checked_add(N)?)?.try_into().ok()
    }

    fn u16_at(&self, offset: u64) -> Option<u16> {
        let b = self.bytes(offset)?;
        Some(if self.little {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    }

    fn u32_at(&self, offset: u64) -> Option<u32> {
        let b = self.bytes(offset)?;
        Some(if self.little {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        })
    }

    /// Reads the IFD at `offset` with its values, and the sub-IFDs it points to when
    /// `follow` (rawler follows them from the root chain only). Returns the next IFD's offset.
    fn ifd(&mut self, offset: u32, follow: bool) -> io::Result<Option<u32>> {
        let offset = u64::from(offset);
        self.fill(offset, 2)?;
        let Some(count) = self.u16_at(offset) else {
            return Ok(None);
        };
        let entries = offset + 2;
        let next_at = entries + 12 * u64::from(count);
        self.fill(entries, next_at + 4 - entries)?;
        let mut sub_ifds = Vec::new();
        for entry in (0..u64::from(count)).map(|i| entries + 12 * i) {
            let (Some(tag), Some(kind), Some(n)) = (
                self.u16_at(entry),
                self.u16_at(entry + 2),
                self.u32_at(entry + 4),
            ) else {
                break;
            };
            let size = value_size(kind).saturating_mul(u64::from(n));
            let value_at = if size > 4 {
                let Some(at) = self.u32_at(entry + 8) else {
                    break;
                };
                self.fill(u64::from(at), size)?;
                u64::from(at)
            } else {
                entry + 8
            };
            if follow && SUB_IFD_TAGS.contains(&tag) {
                match kind {
                    4 | 13 => sub_ifds
                        .extend((0..u64::from(n)).filter_map(|i| self.u32_at(value_at + 4 * i))),
                    _ => sub_ifds.extend(self.u32_at(entry + 8)),
                }
            }
        }
        for sub in sub_ifds {
            self.ifd(sub, false)?;
        }
        Ok(self.u32_at(next_at))
    }
}

/// Bytes per count of a TIFF field type; 0 for types rawler does not read out of line.
fn value_size(kind: u16) -> u64 {
    match kind {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 | 13 => 4,
        5 | 10 | 12 | 16 | 17 | 18 => 8,
        _ => 0,
    }
}
