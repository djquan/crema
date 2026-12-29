//! Structural checks before handing RAW tables and JPEG streams to decoders.

use super::{
    budget::{MOST_PIXELS, MOST_SAMPLES_PER_PIXEL, TOO_LARGE},
    classify,
};
use crate::tiff::{self, Tiff};
use crate::untrusted::open_regular;
use std::collections::HashSet;
use std::io::{self, Read, Seek};
use std::path::Path;

/// The sub-IFD pointer tags rawler follows from each IFD of the chain: SubIFDs, the EXIF
/// IFD, GPS, and the ICC profile.
const SUB_IFD_TAGS: [u16; 4] = [0x014A, 0x8769, 0x8825, 0x8773];
/// Sub-IFDs one LONG pointer may name. Cameras write a handful; DNG previews add a few more.
const MAX_SUB_IFDS: u32 = 64;
/// IFDs one file may have in all. An IFD can lie across others, so a small file has room for
/// any number of large ones.
const MOST_IFDS: usize = 256;

/// The header numbers of the TIFF-shaped RAWs: TIFF, Panasonic, and Olympus's two.
const TIFF_MAGICS: [u16; 4] = [42, 85, 0x4f52, 0x5352];

/// Why rawler must not parse this TIFF-shaped file, as its first parse would read it.
/// rawler follows the IFD chain with no record of where it has been, follows every offset
/// a sub-IFD pointer names, and sizes a buffer for each entry by its count before reading
/// it. So a chain that comes back on itself, a pointer naming thousands of sub-IFDs, or
/// entries that claim more bytes than the file holds would hang it or allocate gigabytes.
/// The walk reads only what lies inside the file. `None` for a file rawler would not read
/// as TIFF.
///
/// ```text
///   IFD0 -> IFD1 -> ... -> 0          the chain: each IFD once
///    |- SubIFDs / Exif / GPS / ICC    at most MAX_SUB_IFDS per LONG pointer, one level deep
///   every entry's count x size, summed over all of them, within twice the file
///   every picture's width x height x samples, in whole tiles, within Crema's ceiling
/// ```
pub(crate) fn tiff_damage(reader: impl Read + Seek) -> Option<&'static str> {
    let mut tiff = Tiff::open_with_magics(reader, &TIFF_MAGICS).ok()??;
    let file = tiff.len();
    let mut budget = file.saturating_mul(2);
    let mut claim = |claimed: u64| {
        budget = budget.checked_sub(claimed)?;
        Some(())
    };
    let mut seen = HashSet::new();
    let mut ifds = 0;
    let mut next = tiff.ifd0();
    while next != 0 {
        if ifds == MOST_IFDS {
            return Some("it has more IFDs than any camera writes");
        }
        if !seen.insert(next) {
            return Some("its IFD chain loops back on itself");
        }
        let (entries, following) = tiff.entries(next).ok()?;
        if entries.is_empty() {
            return None;
        }
        ifds += 1;
        if claim(entries.iter().map(rawler_value_size).sum()).is_none() {
            return Some("its IFDs claim more data than the file holds");
        }
        if let Some(reason) = picture_too_large(&mut tiff, &entries).ok()? {
            return Some(reason);
        }
        let last_read = where_rawler_gives_up(&entries, file).map(|i| &entries[i]);
        if last_read.is_some_and(|entry| entry.value_field() == u64::from(u32::MAX)) {
            return Some("its IFDs hold entries that point nowhere");
        }
        for pointer in entries.iter().filter(|e| SUB_IFD_TAGS.contains(&e.tag)) {
            let offsets = match pointer.kind {
                4 | 13 if pointer.count > MAX_SUB_IFDS => {
                    return Some("its IFDs point to more sub-IFDs than any camera writes");
                }
                4 | 13 => tiff.numbers(pointer, 0, MAX_SUB_IFDS).ok()?,
                // A byte length, as an ICC profile's is; rawler takes the value as one IFD.
                7 => pointer.offset().into_iter().collect(),
                _ => Vec::new(),
            };
            for offset in offsets {
                ifds += 1;
                if ifds > MOST_IFDS {
                    return Some("it has more IFDs than any camera writes");
                }
                let (sub, _) = tiff.entries(offset).ok()?;
                let claimed = match pointer.kind {
                    7 => bytes_kept_of_a_blob(&sub, file),
                    _ => sub.iter().map(rawler_value_size).sum(),
                };
                if claim(claimed).is_none() {
                    return Some("its IFDs claim more data than the file holds");
                }
                if pointer.kind != 7
                    && let Some(reason) = picture_too_large(&mut tiff, &sub).ok()?
                {
                    return Some(reason);
                }
            }
        }
        next = following.unwrap_or(0);
    }
    None
}

/// Why rawler must not unpack the picture an IFD describes. It allocates every sample of the
/// size the IFD gives, in whole tiles, before it reads any of them, and an allocation the
/// system refuses ends the process, which [`contain`] cannot stop.
fn picture_too_large(
    tiff: &mut Tiff<impl Read + Seek>,
    entries: &[tiff::Entry],
) -> io::Result<Option<&'static str>> {
    /// ImageWidth, ImageLength, SamplesPerPixel, TileWidth, and TileLength.
    const TAGS: [u16; 5] = [0x0100, 0x0101, 0x0115, 0x0142, 0x0143];

    // rawler keeps the last of repeated entries, and reads a number stored as any type.
    let mut largest = [0_u64; 5];
    for (most, tag) in largest.iter_mut().zip(TAGS) {
        for entry in entries.iter().filter(|e| e.tag == tag) {
            if !matches!(entry.kind, 3 | 4) {
                return Ok(Some(
                    "it does not give its picture's size as a whole number",
                ));
            }
            *most = u64::from(tiff.number(entry)?.unwrap_or(0)).max(*most);
        }
    }
    let [width, height, samples, tile_width, tile_height] = largest;
    let pixels = width
        .next_multiple_of(tile_width.max(1))
        .saturating_mul(height.next_multiple_of(tile_height.max(1)));
    let too_large = pixels > MOST_PIXELS || samples > MOST_SAMPLES_PER_PIXEL;
    Ok(too_large.then_some(TOO_LARGE))
}

/// What rawler keeps of a value it reads as an IFD though it is not one, such as an ICC
/// profile. Its "counts" are table data, so most run past the file: rawler drops each of those
/// entries, and gives up on the IFD after five in a row.
fn bytes_kept_of_a_blob(entries: &[tiff::Entry], file: u64) -> u64 {
    let read = where_rawler_gives_up(entries, file).unwrap_or(entries.len());
    entries[..read]
        .iter()
        .filter(|entry| lies_inside(entry, file))
        .map(rawler_value_size)
        .sum()
}

fn lies_inside(entry: &tiff::Entry, file: u64) -> bool {
    let size = rawler_value_size(entry);
    size <= 4 || entry.value_field() + size <= file
}

/// The entry rawler stops reading an IFD at: the fifth in a row whose value is not in the
/// file. When that one's offset is all ones rawler has not moved to it, and takes the entry
/// after it for the offset of the next IFD, which is then whatever the file says.
fn where_rawler_gives_up(entries: &[tiff::Entry], file: u64) -> Option<usize> {
    entries
        .windows(5)
        .position(|run| run.iter().all(|entry| !lies_inside(entry, file)))
        .map(|start| start + 4)
}

/// Why the picture data of the RAW at `path` is not all in the file, for a scan that shows
/// the embedded preview of a file a bad card copy cut short. `None` for anything else.
pub fn raw_cut_short(path: &Path) -> Option<&'static str> {
    if !classify(path).ok()?.is_raw() {
        return None;
    }
    picture_cut_short(open_regular(path).ok()?)
}

/// The strip and tile tables of the IFD chain and its SubIFDs against the file's length. A
/// file whose tables [`tiff_damage`] refuses for their number or size is left to it.
pub(super) fn picture_cut_short(reader: impl Read + Seek) -> Option<&'static str> {
    const DATA_TABLES: [(u16, u16); 2] = [(0x0111, 0x0117), (0x0144, 0x0145)];
    let mut tiff = Tiff::open_with_magics(reader, &TIFF_MAGICS).ok()??;
    let file = tiff.len();
    const CUT_SHORT: &str = "the file ends before its picture data does";
    if u64::from(tiff.ifd0()) >= file {
        return Some(CUT_SHORT);
    }
    let mut budget = file.saturating_mul(2);
    let mut pending = vec![tiff.ifd0()];
    let mut seen = HashSet::new();
    while let Some(ifd) = pending.pop() {
        if ifd == 0 || !seen.insert(ifd) {
            continue;
        }
        if seen.len() > MOST_IFDS {
            return None;
        }
        let (entries, next) = tiff.entries(ifd).ok()?;
        pending.extend(next);
        let tables = [0x014A, 0x0111, 0x0117, 0x0144, 0x0145];
        let claimed: u64 = entries
            .iter()
            .filter(|e| tables.contains(&e.tag) && lies_inside(e, file))
            .map(rawler_value_size)
            .sum();
        budget = budget.checked_sub(claimed)?;
        for entry in entries.iter().filter(|e| e.tag == 0x014A) {
            if entry.count > MAX_SUB_IFDS {
                return None;
            }
            if !entry.fits(file) {
                return Some(CUT_SHORT);
            }
            let subs = tiff.numbers(entry, 0, MAX_SUB_IFDS).ok()?;
            if subs.iter().any(|&sub| u64::from(sub) >= file) {
                return Some(CUT_SHORT);
            }
            if pending.len() + subs.len() > MOST_IFDS {
                return None;
            }
            pending.extend(subs);
        }
        for (offsets, counts) in DATA_TABLES {
            let table = |tag| entries.iter().find(|e| e.tag == tag);
            let (Some(offsets), Some(counts)) = (table(offsets), table(counts)) else {
                continue;
            };
            if !offsets.fits(file) || !counts.fits(file) {
                return Some(CUT_SHORT);
            }
            // These tables can cover a whole file. Scans do not hold a decode reservation.
            const CHUNK: u32 = 4096;
            for start in (0..offsets.count.min(counts.count)).step_by(CHUNK as usize) {
                let at = tiff.numbers(offsets, start, CHUNK).ok()?;
                let len = tiff.numbers(counts, start, CHUNK).ok()?;
                if at.is_empty() || len.is_empty() {
                    break;
                }
                if at
                    .into_iter()
                    .zip(len)
                    .any(|(at, len)| u64::from(at) + u64::from(len) > file)
                {
                    return Some(CUT_SHORT);
                }
            }
        }
    }
    None
}

/// Whether a JPEG stops before its end-of-image marker. The decoder fills what is missing
/// with grey and reports nothing, so the markers are walked here: past each scan's data, every
/// 0xFF is stuffed or a restart until the next marker.
pub(super) fn jpeg_ends_early(jpeg: &[u8]) -> bool {
    if !jpeg.starts_with(&[0xFF, 0xD8]) {
        return false;
    }
    let mut at = 2;
    while at + 1 < jpeg.len() {
        if jpeg[at] != 0xFF {
            at += 1;
            continue;
        }
        at += match jpeg[at + 1] {
            0xD9 => return false,
            0xFF => 1,
            0x00 | 0x01 | 0xD0..=0xD8 => 2,
            _ => match jpeg.get(at + 2..at + 4) {
                Some(&[high, low]) => 2 + usize::from(u16::from_be_bytes([high, low])),
                _ => return true,
            },
        };
    }
    true
}

/// The bytes rawler allocates for an entry's value: an unknown type counts one byte each.
fn rawler_value_size(entry: &tiff::Entry) -> u64 {
    let shift = match entry.kind {
        3 | 8 => 1,
        4 | 9 | 11 => 2,
        5 | 10 | 12 => 3,
        _ => 0,
    };
    u64::from(entry.count) << shift
}

#[cfg(test)]
mod tests;
