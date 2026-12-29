//! Reading a TIFF's IFDs over any `Read + Seek` without loading the file. Offsets and counts
//! come from the file, so every read is clipped to the file and nothing is sized by them.

use std::io::{self, Read, Seek, SeekFrom};

/// The entries read of one IFD. rawler stops at as many, and takes what follows them for the
/// offset of the next IFD.
const MOST_ENTRIES: usize = 4096;

/// The pointers from IFD0 to the EXIF IFD and the GPS IFD.
const EXIF_IFD: u16 = 0x8769;
const CHILD_IFD_TAGS: [u16; 2] = [EXIF_IFD, 0x8825];
const INTEROP_IFD_TAG: u16 = 0xA005;

/// One IFD entry. Its value sits in `inline` when it fits in four bytes, else at `value_at`.
pub(crate) struct Entry {
    pub tag: u16,
    pub kind: u16,
    pub count: u32,
    inline: [u8; 4],
    value_at: u64,
    value_len: u64,
}

impl Entry {
    /// Where the value sits in the file, when it is too big to sit within the entry.
    pub(crate) fn offset(&self) -> Option<u32> {
        (self.value_len > 4).then_some(self.value_at as u32)
    }

    /// The entry's last four bytes read as an offset, whatever its type says they hold.
    pub(crate) fn value_field(&self) -> u64 {
        self.value_at
    }

    pub(crate) fn fits(&self, file: u64) -> bool {
        self.value_len <= 4 || self.value_at + self.value_len <= file
    }

    /// Where the entry's value ends in the file: 0 when it sits within the entry.
    #[cfg(test)]
    pub(crate) fn end(&self) -> u64 {
        if self.value_len <= 4 {
            0
        } else {
            self.value_at + self.value_len
        }
    }
}

pub(crate) struct Tiff<R> {
    reader: R,
    len: u64,
    little: bool,
    ifd0: u32,
}

impl<R: Read + Seek> Tiff<R> {
    /// Reads the header. `None` when `reader` does not hold a TIFF, or its IFD0 offset points
    /// into the header.
    pub(crate) fn open(reader: R) -> io::Result<Option<Tiff<R>>> {
        Tiff::open_with_magics(reader, &[42])
    }

    /// `open` for a file whose header carries one of `magics` where TIFF's has 42, as
    /// Panasonic's and Olympus's RAWs do.
    pub(crate) fn open_with_magics(mut reader: R, magics: &[u16]) -> io::Result<Option<Tiff<R>>> {
        let len = reader.seek(SeekFrom::End(0))?;
        if len < 8 {
            return Ok(None);
        }
        let mut header = [0; 8];
        reader.seek(SeekFrom::Start(0))?;
        reader.read_exact(&mut header)?;
        let little = match &header[..2] {
            b"II" => true,
            b"MM" => false,
            _ => return Ok(None),
        };
        let tiff = Tiff {
            reader,
            len,
            little,
            ifd0: 0,
        };
        if !magics.contains(&tiff.u16(&header[2..4])) {
            return Ok(None);
        }
        let ifd0 = tiff.u32(&header[4..8]);
        Ok((ifd0 >= 8).then_some(Tiff { ifd0, ..tiff }))
    }

    pub(crate) fn ifd0(&self) -> u32 {
        self.ifd0
    }

    pub(crate) fn len(&self) -> u64 {
        self.len
    }

    /// The entries of the IFD at `offset`, stopping at the first that lies past the end of the
    /// file, and the next IFD's offset when the file holds it. Values are not read; see
    /// [`Tiff::value`].
    pub(crate) fn entries(&mut self, offset: u32) -> io::Result<(Vec<Entry>, Option<u32>)> {
        let Some(count) = self.read(u64::from(offset), 2)? else {
            return Ok((Vec::new(), None));
        };
        let count = usize::from(self.u16(&count)).min(MOST_ENTRIES);
        let first = u64::from(offset) + 2;
        let table_len = (12 * count + 4) as u64;
        let table = self.read_clipped(first, table_len)?;
        let entries = table
            .as_chunks::<12>()
            .0
            .iter()
            .take(count)
            .map(|raw| {
                let kind = self.u16(&raw[2..4]);
                let count = self.u32(&raw[4..8]);
                let value_len = value_size(kind).saturating_mul(u64::from(count));
                Entry {
                    tag: self.u16(&raw[..2]),
                    kind,
                    count,
                    inline: [raw[8], raw[9], raw[10], raw[11]],
                    value_at: u64::from(self.u32(&raw[8..12])),
                    value_len,
                }
            })
            .collect();
        let next = table.get(12 * count..12 * count + 4).map(|b| self.u32(b));
        Ok((entries, next))
    }

    /// The entry's value. `None` when it runs past the end of the file.
    pub(crate) fn value(&mut self, entry: &Entry) -> io::Result<Option<Vec<u8>>> {
        if entry.value_len <= 4 {
            return Ok(Some(entry.inline[..entry.value_len as usize].to_vec()));
        }
        self.read(entry.value_at, entry.value_len)
    }

    /// The entry's first value when it is a SHORT or LONG, as the TIFF tags that hold one
    /// number may be either.
    pub(crate) fn number(&mut self, entry: &Entry) -> io::Result<Option<u32>> {
        if entry.count == 0 || !matches!(entry.kind, 3 | 4) {
            return Ok(None);
        }
        if entry.value_len <= 4 {
            return Ok(Some(if entry.kind == 3 {
                u32::from(self.u16(&entry.inline[..2]))
            } else {
                self.u32(&entry.inline)
            }));
        }
        Ok(self.numbers(entry, 0, 1)?.first().copied())
    }

    /// Only read the requested part of a complete SHORT, LONG or IFD array.
    pub(crate) fn numbers(
        &mut self,
        entry: &Entry,
        start: u32,
        limit: u32,
    ) -> io::Result<Vec<u32>> {
        let size = match entry.kind {
            3 => 2,
            4 | 13 => 4,
            _ => return Ok(Vec::new()),
        };
        let count = entry.count.saturating_sub(start).min(limit);
        if count == 0 {
            return Ok(Vec::new());
        }
        let skip = u64::from(start) * size as u64;
        let len = u64::from(count) * size as u64;
        let bytes = if entry.value_len <= 4 {
            entry.inline[skip as usize..(skip + len) as usize].to_vec()
        } else {
            if !entry.fits(self.len) {
                return Ok(Vec::new());
            }
            self.read_clipped(entry.value_at + skip, len)?
        };
        Ok(bytes
            .chunks_exact(size)
            .map(|b| match size {
                2 => u32::from(self.u16(b)),
                _ => self.u32(b),
            })
            .collect())
    }

    /// The `len` bytes at `offset`, or `None` when they run past the end of the file.
    pub(crate) fn bytes(&mut self, offset: u32, len: u32) -> io::Result<Option<Vec<u8>>> {
        self.read(u64::from(offset), u64::from(len))
    }

    /// `len` bytes at `offset`, or `None` when they run past the end of the file.
    fn read(&mut self, offset: u64, len: u64) -> io::Result<Option<Vec<u8>>> {
        if offset.saturating_add(len) > self.len {
            return Ok(None);
        }
        self.read_clipped(offset, len).map(Some)
    }

    /// Up to `len` bytes at `offset`, fewer where the file ends first.
    fn read_clipped(&mut self, offset: u64, len: u64) -> io::Result<Vec<u8>> {
        let end = offset.saturating_add(len).min(self.len);
        if offset >= end {
            return Ok(Vec::new());
        }
        let mut bytes = vec![0; (end - offset) as usize];
        self.reader.seek(SeekFrom::Start(offset))?;
        self.reader.read_exact(&mut bytes)?;
        Ok(bytes)
    }

    /// IFD0 and its EXIF and GPS IFDs as a small TIFF of their own, for a parser that takes
    /// the whole file in memory. Only values of up to 4 KB come along, which leaves out the
    /// picture's strip tables and the packets other readers ask for by name. Entries that
    /// share their bytes, or their child IFD, cannot make it larger than the file.
    pub(crate) fn metadata(&mut self) -> io::Result<Vec<u8>> {
        const HEADER: usize = 8;
        let mut out = vec![0; HEADER];
        let magic: &[u8] = if self.little { b"II*\0" } else { b"MM\0*" };
        out[..4].copy_from_slice(magic);
        let (ifd0, _) = self.entries(self.ifd0)?;
        let mut children = Vec::new();
        let mut room = self.len;
        for tag in CHILD_IFD_TAGS {
            if let Some(pointer) = ifd0.iter().find(|e| e.tag == tag)
                && let Some(offset) = self.number(pointer)?
            {
                let (child, _) = self.entries(offset)?;
                // The four bytes of InteroperabilityIndex distinguish Adobe RGB from sRGB.
                let mut interop = Vec::new();
                if tag == EXIF_IFD
                    && let Some(entry) = child
                        .iter()
                        .find(|e| e.tag == INTEROP_IFD_TAG && e.kind == 4 && e.count == 1)
                    && let Some(at) = self.number(entry)?
                {
                    let (entries, _) = self.entries(at)?;
                    if let Some(index) = entries
                        .into_iter()
                        .find(|e| e.tag == 1 && e.kind == 2 && e.count == 4)
                    {
                        let offset = self.append_ifd(&mut out, &[index], &[], &mut room)?;
                        interop.push((INTEROP_IFD_TAG, offset));
                    }
                }
                children.push((tag, self.append_ifd(&mut out, &child, &interop, &mut room)?));
            }
        }
        let at = self.append_ifd(&mut out, &ifd0, &children, &mut room)?;
        out[4..HEADER].copy_from_slice(&self.u32_bytes(at));
        Ok(out)
    }

    /// Writes an IFD of `entries` and their values at the end of `out`, with pointers to
    /// `children` in place of its own, and returns where it starts. Values past `room` bytes
    /// are left out.
    fn append_ifd(
        &mut self,
        out: &mut Vec<u8>,
        entries: &[Entry],
        children: &[(u16, u32)],
        room: &mut u64,
    ) -> io::Result<u32> {
        const MOST_VALUE_BYTES: u64 = 4 << 10;
        const LONG: u16 = 4;
        let mut kept = Vec::new();
        for entry in entries {
            if entry.value_len <= MOST_VALUE_BYTES.min(*room)
                && !CHILD_IFD_TAGS.contains(&entry.tag)
                && entry.tag != INTEROP_IFD_TAG
                && let Some(value) = self.value(entry)?
            {
                *room -= entry.value_len;
                kept.push((entry.tag, entry.kind, entry.count, value));
            }
        }
        for &(tag, offset) in children {
            kept.push((tag, LONG, 1, self.u32_bytes(offset).to_vec()));
        }
        let at = out.len();
        let mut value_at = at + 2 + 12 * kept.len() + 4;
        let mut values = Vec::new();
        out.extend(self.u16_bytes(kept.len() as u16));
        for (tag, kind, count, mut value) in kept {
            out.extend(self.u16_bytes(tag));
            out.extend(self.u16_bytes(kind));
            out.extend(self.u32_bytes(count));
            if value.len() <= 4 {
                value.resize(4, 0);
                out.extend(value);
            } else {
                out.extend(self.u32_bytes(value_at as u32));
                value_at += value.len();
                values.extend(value);
            }
        }
        out.extend([0; 4]);
        out.extend(values);
        Ok(at as u32)
    }

    fn u16_bytes(&self, v: u16) -> [u8; 2] {
        if self.little {
            v.to_le_bytes()
        } else {
            v.to_be_bytes()
        }
    }

    fn u32_bytes(&self, v: u32) -> [u8; 4] {
        if self.little {
            v.to_le_bytes()
        } else {
            v.to_be_bytes()
        }
    }

    fn u16(&self, b: &[u8]) -> u16 {
        let b = b.try_into().expect("two bytes");
        if self.little {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        }
    }

    fn u32(&self, b: &[u8]) -> u32 {
        let b = b.try_into().expect("four bytes");
        if self.little {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        }
    }
}

/// Bytes per count of a TIFF field type; 0 for unknown types.
fn value_size(kind: u16) -> u64 {
    match kind {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 | 13 => 4,
        5 | 10 | 12 | 16 | 17 | 18 => 8,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn an_ifd_is_read_to_as_many_entries_as_rawler_reads() {
        let mut file = b"II*\0\x08\0\0\0\xFF\xFF".to_vec();
        for i in 0..=u16::MAX {
            file.extend(i.to_le_bytes());
            file.extend([1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        }
        let mut tiff = Tiff::open(Cursor::new(file)).unwrap().unwrap();
        let (entries, next) = tiff.entries(8).unwrap();
        assert_eq!(entries.len(), 4096);
        assert_eq!(entries[4095].tag, 4095);
        // Entry 4096 begins with its tag and type.
        assert_eq!(next, Some(4096 | 1 << 16));
    }
}
