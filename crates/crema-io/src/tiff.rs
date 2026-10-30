//! Reading a TIFF's structure without its pixels: the header, IFDs, and the values entries
//! point to, each copied to its own offset in a zeroed buffer as long as the file. Offsets and
//! counts come from the file, so every read is clipped to the file and nothing is sized by
//! them.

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
    let Some(mut tiff) = Tiff::open(fs::File::open(path)?)? else {
        return Ok(None);
    };
    let mut next = tiff.ifd0();
    let mut seen = HashSet::new();
    while let Some(offset) = next.filter(|&o| o != 0 && seen.len() < MAX_CHAIN) {
        if !seen.insert(offset) {
            break;
        }
        next = tiff.read_ifd(offset, true)?;
    }
    Ok(Some(tiff.buf))
}

/// One IFD entry at offset `at`. `value_at` is where its value starts: inside the entry when
/// it fits in four bytes, else at the offset the entry holds.
pub(crate) struct Entry {
    pub tag: u16,
    pub kind: u16,
    pub count: u32,
    at: u64,
    value_at: u64,
    value_len: u64,
}

pub(crate) struct Tiff<R> {
    buf: Vec<u8>,
    reader: R,
    little: bool,
}

impl<R: Read + Seek> Tiff<R> {
    /// Reads the header. `None` when `reader` does not hold a TIFF.
    pub(crate) fn open(mut reader: R) -> io::Result<Option<Tiff<R>>> {
        let len = reader.seek(SeekFrom::End(0))?;
        let mut tiff = Tiff {
            buf: vec![0; usize::try_from(len).map_err(io::Error::other)?],
            reader,
            little: true,
        };
        tiff.fill(0, 8)?;
        tiff.little = match tiff.buf.get(..2) {
            Some(b"II") => true,
            Some(b"MM") => false,
            _ => return Ok(None),
        };
        Ok((tiff.u16_at(2) == Some(42)).then_some(tiff))
    }

    pub(crate) fn ifd0(&self) -> Option<u32> {
        self.u32_at(4)
    }

    /// The entries of the IFD at `offset`, stopping at the first that lies past the end of the
    /// file, and the next IFD's offset. Values are not read; see [`Tiff::value`].
    pub(crate) fn entries(&mut self, offset: u32) -> io::Result<(Vec<Entry>, Option<u32>)> {
        let offset = u64::from(offset);
        self.fill(offset, 2)?;
        let Some(count) = self.u16_at(offset) else {
            return Ok((Vec::new(), None));
        };
        let first = offset + 2;
        let next_at = first + 12 * u64::from(count);
        self.fill(first, next_at + 4 - first)?;
        let mut entries = Vec::new();
        for at in (0..u64::from(count)).map(|i| first + 12 * i) {
            let (Some(tag), Some(kind), Some(count)) =
                (self.u16_at(at), self.u16_at(at + 2), self.u32_at(at + 4))
            else {
                break;
            };
            let value_len = value_size(kind).saturating_mul(u64::from(count));
            let value_at = if value_len > 4 {
                let Some(pointer) = self.u32_at(at + 8) else {
                    break;
                };
                u64::from(pointer)
            } else {
                at + 8
            };
            entries.push(Entry {
                tag,
                kind,
                count,
                at,
                value_at,
                value_len,
            });
        }
        Ok((entries, self.u32_at(next_at)))
    }

    /// The entry's value, read from the file. `None` when it runs past the end of the file.
    pub(crate) fn value(&mut self, entry: &Entry) -> io::Result<Option<&[u8]>> {
        self.load(entry)?;
        let range = usize::try_from(entry.value_at)
            .ok()
            .zip(usize::try_from(entry.value_len).ok())
            .and_then(|(start, len)| Some(start..start.checked_add(len)?));
        Ok(range.and_then(|range| self.buf.get(range)))
    }

    /// Reads the IFD at `offset` with its values, and the sub-IFDs it points to when
    /// `follow` (rawler follows them from the root chain only). Returns the next IFD's offset.
    fn read_ifd(&mut self, offset: u32, follow: bool) -> io::Result<Option<u32>> {
        let (entries, next) = self.entries(offset)?;
        let mut sub_ifds = Vec::new();
        for entry in &entries {
            self.load(entry)?;
            if follow && SUB_IFD_TAGS.contains(&entry.tag) {
                match entry.kind {
                    4 | 13 => sub_ifds.extend(
                        (0..u64::from(entry.count))
                            .filter_map(|i| self.u32_at(entry.value_at + 4 * i)),
                    ),
                    _ => sub_ifds.extend(self.u32_at(entry.at + 8)),
                }
            }
        }
        for sub in sub_ifds {
            self.read_ifd(sub, false)?;
        }
        Ok(next)
    }

    /// Reads an out-of-line value into the buffer; one inside its entry is there already.
    fn load(&mut self, entry: &Entry) -> io::Result<()> {
        if entry.value_len > 4 {
            self.fill(entry.value_at, entry.value_len)?;
        }
        Ok(())
    }

    /// Copies `len` bytes at `offset` from the file into the buffer, clipped to the file.
    fn fill(&mut self, offset: u64, len: u64) -> io::Result<()> {
        let end = offset.saturating_add(len).min(self.buf.len() as u64);
        if offset >= end {
            return Ok(());
        }
        self.reader.seek(SeekFrom::Start(offset))?;
        self.reader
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
