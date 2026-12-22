use std::io::{self, BufReader, ErrorKind, Read, Seek};

pub(crate) const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// What `read` makes of the first chunk of `kind` it makes something of, in a PNG whose
/// reader is at its start. Other chunks are stepped over, and so are those of more than
/// `most` bytes. `None` when the file ends first.
pub(crate) fn find_chunk<T>(
    reader: &mut BufReader<impl Read + Seek>,
    kind: &[u8; 4],
    most: u32,
    read: impl Fn(&[u8]) -> Option<T>,
) -> io::Result<Option<T>> {
    const CRC: i64 = 4;
    let mut signature = [0; 8];
    if !filled(reader, &mut signature)? || &signature != SIGNATURE {
        return Ok(None);
    }
    let mut head = [0; 8];
    while filled(reader, &mut head)? {
        let [l0, l1, l2, l3, name @ ..] = head;
        let len = u32::from_be_bytes([l0, l1, l2, l3]);
        let mut rest = i64::from(len) + CRC;
        if &name == kind && len <= most {
            let mut data = vec![0; len as usize];
            if !filled(reader, &mut data)? {
                return Ok(None);
            }
            if let Some(found) = read(&data) {
                return Ok(Some(found));
            }
            rest = CRC;
        }
        reader.seek_relative(rest)?;
    }
    Ok(None)
}

/// Fills `buf`, or says that the file ends first.
fn filled(reader: &mut impl Read, buf: &mut [u8]) -> io::Result<bool> {
    match reader.read_exact(buf) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == ErrorKind::UnexpectedEof => Ok(false),
        Err(e) => Err(e),
    }
}
