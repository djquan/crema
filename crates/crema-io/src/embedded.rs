use std::fs;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use crema_core::Format;

use crate::decode::classify;
use crate::png::find_chunk;
use crate::tiff::Tiff;
use crate::untrusted::{self, open_regular};
use crate::xmp::{MOST_XMP_BYTES, XmpError};

pub(crate) const JPEG_XMP_SIGNATURE: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const TIFF_XMP_TAG: u16 = 700;

/// The `iTXt` keyword of a PNG's XMP packet.
pub(crate) const PNG_XMP_KEYWORD: &[u8] = b"XML:com.adobe.xmp\0";

/// The XMP packet a file carries inside itself: the APP1 segment of a JPEG, the `iTXt` chunk
/// of a PNG, or TIFF tag 700 in IFD0 of a TIFF, DNG, or other TIFF-based RAW. HEIC and
/// non-TIFF RAWs (ORF's header is not TIFF's) return `None`, and so does a file cut off
/// before its packet ends.
pub fn embedded_xmp(path: &Path) -> Result<Option<String>, XmpError> {
    let format = classify(path).map_err(|_| XmpError::UnknownFormat(path.to_path_buf()))?;
    let io_error = |source| XmpError::Io {
        path: path.to_path_buf(),
        source,
    };
    let find: fn(&mut BufReader<fs::File>) -> io::Result<Option<Vec<u8>>> = match format {
        Format::Jpeg => jpeg_xmp,
        Format::Tiff | Format::Raw(_) => tiff_xmp,
        Format::Png => png_xmp,
        Format::Heic => return Ok(None),
    };
    let mut reader = BufReader::new(open_regular(path).map_err(io_error)?);
    let packet = match find(&mut reader) {
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => None,
        found => found.map_err(io_error)?,
    };
    packet
        .map(|bytes| String::from_utf8(bytes).map_err(|_| XmpError::NotUtf8(path.to_path_buf())))
        .transpose()
}

/// Walks JPEG marker segments up to the start of scan, returning the first standard XMP
/// APP1 payload.
fn jpeg_xmp(reader: &mut (impl Read + Seek)) -> io::Result<Option<Vec<u8>>> {
    let mut soi = [0u8; 2];
    reader.read_exact(&mut soi)?;
    if soi != [0xFF, 0xD8] {
        return Ok(None);
    }
    loop {
        let mut marker = [0u8; 2];
        reader.read_exact(&mut marker)?;
        if marker[0] != 0xFF {
            return Ok(None);
        }
        match marker[1] {
            0xFF => {
                reader.seek(SeekFrom::Current(-1))?;
                continue;
            }
            0xD8 | 0x01 | 0xD0..=0xD7 => continue,
            0xD9 | 0xDA => return Ok(None),
            _ => {}
        }
        let mut length = [0u8; 2];
        reader.read_exact(&mut length)?;
        let payload_len = usize::from(u16::from_be_bytes(length)).saturating_sub(2);
        if marker[1] == 0xE1 && payload_len >= JPEG_XMP_SIGNATURE.len() {
            let mut payload = vec![0u8; payload_len];
            reader.read_exact(&mut payload)?;
            if let Some(packet) = payload.strip_prefix(JPEG_XMP_SIGNATURE) {
                return Ok(Some(packet.to_vec()));
            }
        } else {
            reader.seek(SeekFrom::Current(payload_len as i64))?;
        }
    }
}

/// The text of a PNG's XMP chunk. XMP forbids compressing it, so a compressed one is `None`.
fn png_xmp(reader: &mut BufReader<impl Read + Seek>) -> io::Result<Option<Vec<u8>>> {
    find_chunk(reader, b"iTXt", MOST_XMP_BYTES as u32, |chunk| {
        let [0, _method, text @ ..] = chunk.strip_prefix(PNG_XMP_KEYWORD)? else {
            return None;
        };
        // A language and a translated keyword come first, each ending in a zero.
        text.splitn(3, |&byte| byte == 0).nth(2).map(<[u8]>::to_vec)
    })
}

/// A reduced-resolution JPEG stored as IFD0's one strip, with IFD0's EXIF orientation, as
/// an iPhone DNG keeps its preview. `None` when IFD0 holds anything else.
pub(crate) fn ifd0_jpeg(path: &Path) -> io::Result<Option<(Vec<u8>, u32)>> {
    const NEW_SUBFILE_TYPE: u16 = 254;
    const COMPRESSION: u16 = 259;
    const STRIP_OFFSETS: u16 = 273;
    const ORIENTATION: u16 = 274;
    const STRIP_BYTE_COUNTS: u16 = 279;
    const REDUCED: u32 = 1;
    const OLD_JPEG: u32 = 6;
    const JPEG: u32 = 7;

    let Some(mut tiff) = Tiff::open(BufReader::new(open_regular(path)?))? else {
        return Ok(None);
    };
    let ifd0 = tiff.ifd0();
    let (entries, _) = tiff.entries(ifd0)?;
    let mut number = |tag| match entries.iter().find(|e| e.tag == tag) {
        Some(entry) => tiff.number(entry),
        None => Ok(None),
    };
    let reduced = number(NEW_SUBFILE_TYPE)? == Some(REDUCED);
    let jpeg = matches!(number(COMPRESSION)?, Some(OLD_JPEG | JPEG));
    let one_strip = entries
        .iter()
        .filter(|e| matches!(e.tag, STRIP_OFFSETS | STRIP_BYTE_COUNTS))
        .all(|e| e.count == 1);
    let (Some(offset), Some(len)) = (number(STRIP_OFFSETS)?, number(STRIP_BYTE_COUNTS)?) else {
        return Ok(None);
    };
    let orientation = number(ORIENTATION)?.unwrap_or(1);
    if !(reduced && jpeg && one_strip) {
        return Ok(None);
    }
    Ok(tiff
        .bytes(offset, len)?
        .filter(|jpeg| jpeg.starts_with(&[0xFF, 0xD8]))
        .map(|jpeg| (jpeg, orientation)))
}

/// Reads tag 700 from IFD0 without loading the rest of the file.
fn tiff_xmp(reader: &mut (impl Read + Seek)) -> io::Result<Option<Vec<u8>>> {
    let Some(mut tiff) = Tiff::open(reader)? else {
        return Ok(None);
    };
    let ifd0 = tiff.ifd0();
    let (entries, _) = tiff.entries(ifd0)?;
    let Some(entry) = entries.iter().find(|e| e.tag == TIFF_XMP_TAG) else {
        return Ok(None);
    };
    // BYTE (1) and UNDEFINED (7) are one byte per count, as the XMP spec requires.
    if entry.kind != 1 && entry.kind != 7 {
        return Ok(None);
    }
    let len = u64::from(entry.count);
    if len > MOST_XMP_BYTES && entry.value_field() + len <= tiff.len() {
        return Err(untrusted::too_large(MOST_XMP_BYTES));
    }
    Ok(tiff.value(entry)?.filter(|packet| !packet.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::png::SIGNATURE;
    use std::io::Cursor;

    fn itxt(png: Vec<u8>, data: &[u8]) -> Vec<u8> {
        let mut out = png;
        out.extend((data.len() as u32).to_be_bytes());
        out.extend(b"iTXt");
        out.extend(data);
        out.extend([0; 4]);
        out
    }

    #[test]
    fn a_pngs_packet_is_found_wherever_it_is_and_only_when_it_is_one() {
        let found = |png: &[u8]| png_xmp(&mut BufReader::new(Cursor::new(png))).unwrap();
        let picture = [&SIGNATURE[..], b"\0\0\x20\0IDAT", &[7; 0x2004]].concat();
        let comment = itxt(picture, b"Comment\0\0\0\0\0XML:com.adobe.xmp\0");
        assert_eq!(found(&comment), None);
        let translated = b"XML:com.adobe.xmp\0\0\0en\0ein Paket\0<x:xmpmeta/>";
        let png = itxt(comment.clone(), translated);
        assert_eq!(found(&png).as_deref(), Some(&b"<x:xmpmeta/>"[..]));
        for len in 0..png.len() - 4 {
            assert_eq!(found(&png[..len]), None, "cut to {len} bytes");
        }
        for unusable in [
            &b"XML:com.adobe.xmp\0\x01\0\0\0<x:xmpmeta/>"[..],
            b"XML:com.adobe.xmp\0\0\0en",
            b"XML:com.adobe.xmp\0",
        ] {
            assert_eq!(found(&itxt(comment.clone(), unusable)), None);
        }
        let mut endless = comment;
        endless.extend(b"\xFF\xFF\xFF\xFFiTXtXML:com.adobe.xmp\0");
        assert_eq!(found(&endless), None);
    }

    fn segment(marker: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![0xFF, marker];
        out.extend_from_slice(&u16::try_from(payload.len() + 2).unwrap().to_be_bytes());
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn finds_xmp_after_an_exif_app1() {
        let mut jpeg = vec![0xFF, 0xD8];
        jpeg.extend(segment(0xE0, b"JFIF\0stuff"));
        jpeg.extend(segment(0xE1, b"Exif\0\0not xmp"));
        jpeg.extend(segment(
            0xE1,
            &[JPEG_XMP_SIGNATURE, b"<x:xmpmeta/>"].concat(),
        ));
        jpeg.extend([0xFF, 0xDA]);
        assert_eq!(
            jpeg_xmp(&mut Cursor::new(jpeg)).unwrap().as_deref(),
            Some(&b"<x:xmpmeta/>"[..])
        );
    }

    #[test]
    fn stops_at_start_of_scan() {
        let mut jpeg = vec![0xFF, 0xD8];
        jpeg.extend(segment(0xE0, b"JFIF\0"));
        jpeg.extend([0xFF, 0xDA]);
        jpeg.extend(segment(0xE1, &[JPEG_XMP_SIGNATURE, b"after scan"].concat()));
        assert_eq!(jpeg_xmp(&mut Cursor::new(jpeg)).unwrap(), None);
    }

    #[test]
    fn non_jpeg_bytes_have_no_packet() {
        assert_eq!(
            jpeg_xmp(&mut Cursor::new(b"GIF89a....".to_vec())).unwrap(),
            None
        );
    }

    fn tiff_with_tag(little: bool, field_type: u16, packet: &[u8]) -> Vec<u8> {
        let u16b = |v: u16| {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        let u32b = |v: u32| {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        let mut out = Vec::new();
        out.extend_from_slice(if little { b"II" } else { b"MM" });
        out.extend(u16b(42));
        out.extend(u32b(8));
        out.extend(u16b(2));
        out.extend(u16b(256));
        out.extend(u16b(3));
        out.extend(u32b(1));
        out.extend(u32b(64));
        out.extend(u16b(TIFF_XMP_TAG));
        out.extend(u16b(field_type));
        out.extend(u32b(u32::try_from(packet.len()).unwrap()));
        let data_offset = 8 + 2 + 24 + 4;
        out.extend(u32b(data_offset));
        out.extend(u32b(0));
        out.extend_from_slice(packet);
        out
    }

    #[test]
    fn reads_tag_700_in_both_byte_orders() {
        for little in [true, false] {
            for field_type in [1, 7] {
                let tiff = tiff_with_tag(little, field_type, b"<x:xmpmeta>packet</x:xmpmeta>");
                assert_eq!(
                    tiff_xmp(&mut Cursor::new(tiff)).unwrap().as_deref(),
                    Some(&b"<x:xmpmeta>packet</x:xmpmeta>"[..]),
                    "little={little} type={field_type}"
                );
            }
        }
    }

    #[test]
    fn a_packet_claiming_more_bytes_than_the_file_has_is_none() {
        let packet = b"<x:xmpmeta>packet</x:xmpmeta>";
        let mut tiff = tiff_with_tag(true, 7, packet);
        assert_eq!(
            tiff_xmp(&mut Cursor::new(tiff.clone())).unwrap().as_deref(),
            Some(&packet[..]),
            "a packet that ends exactly at the end of the file"
        );
        let count_at = 8 + 2 + 12 + 4;
        for claimed in [packet.len() as u32 + 1, 0xFFFF_FFF0] {
            tiff[count_at..count_at + 4].copy_from_slice(&claimed.to_le_bytes());
            assert_eq!(
                tiff_xmp(&mut Cursor::new(tiff.clone())).unwrap(),
                None,
                "{claimed}"
            );
        }
    }

    #[test]
    fn a_file_cut_off_before_its_packet_has_none() {
        let mut jpeg = vec![0xFF, 0xD8];
        jpeg.extend(segment(
            0xE1,
            &[JPEG_XMP_SIGNATURE, b"<x:xmpmeta/>"].concat(),
        ));
        let tiff = tiff_with_tag(true, 1, b"<x:xmpmeta>packet</x:xmpmeta>");
        let dir = std::env::temp_dir().join(format!("crema-io-cut-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for (name, bytes) in [("cut.jpg", &jpeg), ("cut.tif", &tiff)] {
            for len in 0..bytes.len() - 1 {
                let path = dir.join(name);
                fs::write(&path, &bytes[..len]).unwrap();
                assert_eq!(
                    embedded_xmp(&path).unwrap(),
                    None,
                    "{name} cut to {len} bytes"
                );
            }
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_empty_packet_or_an_ifd0_inside_the_header_has_none() {
        assert_eq!(
            tiff_xmp(&mut Cursor::new(tiff_with_tag(true, 7, b""))).unwrap(),
            None
        );
        for ifd0 in 0..8u32 {
            let mut tiff = tiff_with_tag(true, 7, b"<x:xmpmeta/>");
            tiff[4..8].copy_from_slice(&ifd0.to_le_bytes());
            assert!(
                Tiff::open(Cursor::new(tiff)).unwrap().is_none(),
                "IFD0 at {ifd0} lies in the header"
            );
        }
    }

    #[test]
    fn ignores_tag_700_of_the_wrong_type_and_non_tiff_headers() {
        let tiff = tiff_with_tag(true, 2, b"<x:xmpmeta/>");
        assert_eq!(tiff_xmp(&mut Cursor::new(tiff)).unwrap(), None);
        assert_eq!(
            tiff_xmp(&mut Cursor::new(b"IIRO\x08\0\0\0".to_vec())).unwrap(),
            None
        );
    }
}
