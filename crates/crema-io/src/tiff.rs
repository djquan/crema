//! Reading a TIFF's IFDs over any `Read + Seek` without loading the file. Offsets and counts
//! come from the file, so every read is clipped to the file and nothing is sized by them.

use std::io::{self, Read, Seek, SeekFrom};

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
        let count = usize::from(self.u16(&count));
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
        let bytes = match entry.kind {
            3 | 4 => self.value(entry)?,
            _ => None,
        };
        Ok(bytes.and_then(|b| match entry.kind {
            3 => b.get(..2).map(|b| u32::from(self.u16(b))),
            _ => b.get(..4).map(|b| self.u32(b)),
        }))
    }

    /// Every value of a SHORT, LONG, or IFD entry; none when it runs past the end of the
    /// file or holds another type.
    pub(crate) fn numbers(&mut self, entry: &Entry) -> io::Result<Vec<u32>> {
        let size = match entry.kind {
            3 => 2,
            4 | 13 => 4,
            _ => return Ok(Vec::new()),
        };
        let Some(bytes) = self.value(entry)? else {
            return Ok(Vec::new());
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
