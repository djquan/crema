use super::*;
use crate::decode::{DecodeError, decode, open_raw, raw_decoder, tests::RAWS};
use crate::fixture;
use std::fs;
use std::io::Cursor;
use std::path::PathBuf;

/// A TIFF with `magic` whose IFDs, one entry each, sit at 8, 26, 44, ... and name the
/// next IFDs in `next`.
fn chained(big: bool, magic: u16, next: &[u32]) -> Vec<u8> {
    let u16b = |v: u16| {
        if big {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    };
    let u32b = |v: u32| {
        if big {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    };
    let mut out = if big { b"MM".to_vec() } else { b"II".to_vec() };
    out.extend(u16b(magic));
    out.extend(u32b(8));
    for n in next {
        out.extend(u16b(1));
        out.extend(u16b(0x0100));
        out.extend(u16b(4));
        out.extend(u32b(1));
        out.extend(u32b(64));
        out.extend(u32b(*n));
    }
    out
}

const LOOPS: Option<&str> = Some("its IFD chain loops back on itself");

fn ifd_chain_loops(reader: impl Read + Seek) -> bool {
    tiff_damage(reader) == LOOPS
}

#[test]
fn a_chain_that_comes_back_on_itself_loops() {
    for big in [false, true] {
        for magic in [42, 85, 0x4f52, 0x5352] {
            let loops = |next: &[u32]| ifd_chain_loops(Cursor::new(chained(big, magic, next)));
            assert!(loops(&[8]), "an IFD naming itself, big {big} magic {magic}");
            assert!(loops(&[26, 44, 26]), "a later IFD naming an earlier one");
            assert!(!loops(&[26, 44, 0]), "a chain that ends");
            assert!(!loops(&[0]), "one IFD");
            assert!(!loops(&[26, 4000]), "a chain that runs off the file");
        }
    }
    assert!(!ifd_chain_loops(Cursor::new(chained(false, 43, &[8]))));
    assert!(!ifd_chain_loops(Cursor::new(b"GIF89a".to_vec())));
    for name in RAWS {
        let source = open_raw(&fixture(name)).unwrap();
        assert_eq!(tiff_damage(source.reader()), None, "{name}");
    }
}

/// A little-endian TIFF whose IFD0 holds one LONG entry `tag` of `count` values, each
/// naming one small IFD after them.
fn pointing(tag: u16, count: u32) -> Vec<u8> {
    let small = 26 + 4 * count;
    let mut out = b"II".to_vec();
    out.extend(42u16.to_le_bytes());
    out.extend(8u32.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(tag.to_le_bytes());
    out.extend(4u16.to_le_bytes());
    out.extend(count.to_le_bytes());
    out.extend(26u32.to_le_bytes());
    out.extend(0u32.to_le_bytes());
    for _ in 0..count {
        out.extend(small.to_le_bytes());
    }
    out.extend(1u16.to_le_bytes());
    out.extend([0, 1, 3, 0, 1, 0, 0, 0, 64, 0, 0, 0]);
    out.extend(0u32.to_le_bytes());
    out
}

/// rawler would take the last entry, tag 8 of type 0, for the offset of the next IFD: 8,
/// which is this one, for ever.
#[test]
fn a_chain_that_loops_through_an_entry_is_damage() {
    let entry = |tag: u16, kind: u16, count: u32, value: u32| {
        let mut out = [tag.to_le_bytes(), kind.to_le_bytes()].concat();
        out.extend([count.to_le_bytes(), value.to_le_bytes()].concat());
        out
    };
    let nowhere = entry(0x9000, 4, 2, u32::MAX);
    let past_the_end = entry(0x9000, 4, 2, 1 << 20);
    for unreadable in [
        [&nowhere; 5],
        [
            &past_the_end,
            &past_the_end,
            &nowhere,
            &past_the_end,
            &nowhere,
        ],
    ] {
        let mut file = b"II*\0\x08\0\0\0\x07\0".to_vec();
        file.extend(entry(0x0100, 4, 1, 64));
        unreadable.into_iter().for_each(|entry| file.extend(entry));
        file.extend(entry(8, 0, 0, 0));
        file.resize(4096, 0);
        assert_eq!(
            tiff_damage(Cursor::new(file)),
            Some("its IFDs hold entries that point nowhere")
        );
    }
}

#[test]
fn a_small_file_cannot_ask_for_endless_ifds() {
    let chain = |ifds: u32| {
        let next: Vec<u32> = (1..ifds).map(|i| 8 + 18 * i).chain([0]).collect();
        chained(false, 42, &next)
    };
    let most = MOST_IFDS as u32;
    assert_eq!(tiff_damage(Cursor::new(chain(most))), None);
    assert_eq!(
        tiff_damage(Cursor::new(chain(most + 1))),
        Some("it has more IFDs than any camera writes")
    );
    // Four IFDs in the chain that each name 64 more, all of them the same one.
    let mut crowded = b"II*\0\x08\0\0\0".to_vec();
    let (chain_end, small) = (80_u32, 80_u32 + 256);
    for i in 1..=4_u32 {
        crowded.extend([1, 0, 0x4A, 0x01, 4, 0, 64, 0, 0, 0]);
        crowded.extend(chain_end.to_le_bytes());
        crowded.extend(if i < 4 { 8 + 18 * i } else { 0 }.to_le_bytes());
    }
    (0..64).for_each(|_| crowded.extend(small.to_le_bytes()));
    crowded.resize(4096, 0);
    assert_eq!(
        tiff_damage(Cursor::new(crowded)),
        Some("it has more IFDs than any camera writes")
    );
}

#[test]
fn a_pointer_to_thousands_of_sub_ifds_is_damage() {
    for tag in SUB_IFD_TAGS.into_iter().filter(|&t| t != 0x8773) {
        assert_eq!(
            tiff_damage(Cursor::new(pointing(tag, MAX_SUB_IFDS))),
            None,
            "{tag:#x}"
        );
        assert_eq!(
            tiff_damage(Cursor::new(pointing(tag, MAX_SUB_IFDS + 1))),
            Some("its IFDs point to more sub-IFDs than any camera writes"),
            "{tag:#x}"
        );
    }
    assert_eq!(
        tiff_damage(Cursor::new(pointing(0x0100, 40_000))),
        None,
        "a long array under another tag names no IFDs"
    );
}

/// A profile as an ICC writer lays one out: size, then the signature at 36, then tables.
fn icc_profile(len: u32) -> Vec<u8> {
    let mut state = len | 1;
    let mut profile: Vec<u8> = (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        })
        .collect();
    profile[..4].copy_from_slice(&len.to_be_bytes());
    profile[36..40].copy_from_slice(b"acsp");
    profile
}

/// `tiff` with an InterColorProfile entry added to IFD0, as exiftool leaves one: the IFD
/// moves to the end of the file, the profile after it, and the header names the new IFD.
fn with_icc(mut tiff: Vec<u8>, profile: &[u8]) -> Vec<u8> {
    let big = &tiff[..2] == b"MM";
    let u16_at = |t: &[u8], at: usize| {
        let b = [t[at], t[at + 1]];
        if big {
            u16::from_be_bytes(b)
        } else {
            u16::from_le_bytes(b)
        }
    };
    let u32_at = |t: &[u8], at: usize| {
        let b = [t[at], t[at + 1], t[at + 2], t[at + 3]];
        if big {
            u32::from_be_bytes(b)
        } else {
            u32::from_le_bytes(b)
        }
    };
    let bytes16 = |v: u16| {
        if big {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    };
    let bytes32 = |v: u32| {
        if big {
            v.to_be_bytes()
        } else {
            v.to_le_bytes()
        }
    };

    let ifd0 = u32_at(&tiff, 4) as usize;
    let count = usize::from(u16_at(&tiff, ifd0));
    let table = &tiff[ifd0 + 2..ifd0 + 2 + 12 * count];
    let mut entries: Vec<[u8; 12]> = table.as_chunks::<12>().0.to_vec();
    let next = u32_at(&tiff, ifd0 + 2 + 12 * count);
    tiff.resize(tiff.len().next_multiple_of(2), 0);
    let moved = tiff.len();
    let value_at = moved + 2 + 12 * (count + 1) + 4;
    let mut entry = [0; 12];
    entry[..2].copy_from_slice(&bytes16(0x8773));
    entry[2..4].copy_from_slice(&bytes16(7));
    entry[4..8].copy_from_slice(&bytes32(profile.len() as u32));
    entry[8..12].copy_from_slice(&bytes32(value_at as u32));
    let place = entries.partition_point(|e| {
        let tag = [e[0], e[1]];
        (if big {
            u16::from_be_bytes(tag)
        } else {
            u16::from_le_bytes(tag)
        }) < 0x8773
    });
    entries.insert(place, entry);
    tiff.extend(bytes16(count as u16 + 1));
    tiff.extend(entries.as_flattened());
    tiff.extend(bytes32(next));
    tiff.extend(profile);
    tiff[4..8].copy_from_slice(&bytes32(moved as u32));
    tiff
}

#[test]
fn a_raw_with_an_embedded_icc_profile_reads() {
    let work = crate::testing::TempDir::new("icc");
    let dir = work.path();
    for name in RAWS {
        for len in [3144, 0x1_0000, 557_168, 3 << 20] {
            let path = dir.join(name);
            let tiff = fs::read(fixture(name)).unwrap();
            fs::write(&path, with_icc(tiff, &icc_profile(len))).unwrap();

            let source = open_raw(&path).unwrap();
            assert_eq!(tiff_damage(source.reader()), None, "{name} {len}");
            assert!(raw_decoder(&path, &source).is_ok(), "{name} {len}");
        }
    }
}

#[test]
fn a_pointer_of_bytes_counts_bytes_not_sub_ifds() {
    for tag in SUB_IFD_TAGS {
        let mut tiff = pointing(tag, 1);
        tiff[12] = 7;
        tiff.resize(40_000, 0);
        tiff[14..18].copy_from_slice(&(MAX_SUB_IFDS * 500).to_le_bytes());
        tiff[18..22].copy_from_slice(&30u32.to_le_bytes());
        assert_eq!(tiff_damage(Cursor::new(tiff)), None, "{tag:#x}");
    }
}

#[test]
fn a_blob_rawler_reads_as_an_ifd_is_charged_for_what_rawler_keeps() {
    let blob = |misses: u32| {
        let mut out = b"II".to_vec();
        out.extend(42u16.to_le_bytes());
        out.extend(8u32.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(0x8773u16.to_le_bytes());
        out.extend(7u16.to_le_bytes());
        out.extend(900u32.to_le_bytes());
        out.extend(26u32.to_le_bytes());
        out.extend(0u32.to_le_bytes());
        out.extend((misses as u16 + 3).to_le_bytes());
        let entry = |count: u32, at: u32| {
            let mut e = vec![0x0F, 0x01, 1, 0];
            e.extend(count.to_le_bytes());
            e.extend(at.to_le_bytes());
            e
        };
        for _ in 0..misses {
            out.extend(entry(u32::MAX, 50));
        }
        for _ in 0..3 {
            out.extend(entry(900, 50));
        }
        out.resize(1000, 0);
        out
    };
    let too_much = Some("its IFDs claim more data than the file holds");
    assert_eq!(tiff_damage(Cursor::new(blob(0))), too_much);
    assert_eq!(tiff_damage(Cursor::new(blob(4))), too_much);
    assert_eq!(
        tiff_damage(Cursor::new(blob(5))),
        None,
        "rawler stops at five misses in a row and never reaches the rest"
    );
}

#[test]
fn a_jpeg_ends_at_its_end_of_image_marker() {
    let whole = fs::read(fixture("IMG_4002.JPG")).unwrap();
    assert!(!jpeg_ends_early(&whole));
    for keep in [whole.len() - 1, whole.len() / 2, 1000, 3, 2] {
        assert!(jpeg_ends_early(&whole[..keep]), "first {keep} bytes");
    }
    assert!(!jpeg_ends_early(b"not a jpeg"));

    let mut trailed = whole.clone();
    trailed.extend([0; 4096]);
    assert!(!jpeg_ends_early(&trailed), "padding past the end is fine");

    let scan = [
        0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 0xFF, 0xD9, 0xFF, 0xDA, 0, 2, 7, 0xFF, 0, 8, 0xFF, 0xD3, 9,
    ];
    assert!(
        jpeg_ends_early(&scan),
        "a marker inside a segment, stuffing, and a restart are not the end"
    );
    assert!(!jpeg_ends_early(&[&scan[..], &[0xFF, 0xFF, 0xD9]].concat()));
}

/// The fixture cut through its picture data.
fn cut_short(name: &str, keep: f64, dir: &Path) -> PathBuf {
    let whole = fs::read(fixture(name)).unwrap();
    let path = dir.join(name);
    fs::write(&path, &whole[..(whole.len() as f64 * keep) as usize]).unwrap();
    path
}

#[test]
fn a_raw_cut_short_says_so_without_decoding() {
    let work = crate::testing::TempDir::new("cut-short");
    let dir = work.path();
    for name in RAWS {
        assert_eq!(raw_cut_short(&fixture(name)), None, "{name}");
    }
    for name in RAWS {
        let path = cut_short(name, 0.5, dir);
        assert_eq!(
            raw_cut_short(&path),
            Some("the file ends before its picture data does"),
            "{name}"
        );
        assert!(
            matches!(decode(&path), Err(DecodeError::Damaged { .. })),
            "{name}"
        );
    }
    assert_eq!(raw_cut_short(&fixture("IMG_4002.JPG")), None);
}

#[test]
fn entries_claiming_more_than_twice_the_file_are_damage() {
    let claiming = |count: u32| {
        let mut out = b"II".to_vec();
        out.extend(42u16.to_le_bytes());
        out.extend(8u32.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend([0x0F, 0x01, 1, 0]);
        out.extend(count.to_le_bytes());
        out.extend(26u32.to_le_bytes());
        out.extend(0u32.to_le_bytes());
        out.resize(1000, 0);
        out
    };
    assert_eq!(tiff_damage(Cursor::new(claiming(2000))), None);
    assert_eq!(
        tiff_damage(Cursor::new(claiming(2001))),
        Some("its IFDs claim more data than the file holds")
    );
    assert_eq!(
        tiff_damage(Cursor::new(claiming(u32::MAX))),
        Some("its IFDs claim more data than the file holds"),
        "a count no file could hold"
    );
}

#[test]
fn reading_a_single_width_does_not_read_the_array_behind_it() {
    use std::io::Seek;
    let work = crate::testing::TempDir::new("width");
    let path = work.path().join("photo.dng");
    let bytes = pointing(0x0100, 40_000);
    fs::write(&path, &bytes).unwrap();
    let mut file = fs::File::open(&path).unwrap();
    assert_eq!(tiff_damage(&mut file), None);
    assert!(
        file.stream_position().unwrap() <= 30,
        "only the first LONG is the width"
    );
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
fn a_problem_on_the_last_strip_or_tile_is_still_reported() {
    const N: u32 = 16_391;
    for (offsets, counts) in [(0x0111u16, 0x0117u16), (0x0144, 0x0145)] {
        let mut file = b"II*\0\x08\0\0\0\x02\0".to_vec();
        let start = 38u32;
        let data = start + 6 * N;
        for (tag, kind, at) in [(offsets, 4u16, start), (counts, 3u16, start + 4 * N)] {
            file.extend(tag.to_le_bytes());
            file.extend(kind.to_le_bytes());
            file.extend(N.to_le_bytes());
            file.extend(at.to_le_bytes());
        }
        file.extend([0; 4]);
        for i in 0..N {
            file.extend((data + i).to_le_bytes());
        }
        for _ in 0..N {
            file.extend(1u16.to_le_bytes());
        }
        file.resize((data + N) as usize, 128);
        assert_eq!(picture_cut_short(Cursor::new(&file)), None);
        file.pop();
        assert_eq!(
            picture_cut_short(Cursor::new(&file)),
            Some("the file ends before its picture data does")
        );
    }
}

#[test]
fn a_strip_table_cut_short_cannot_make_the_photo_look_complete() {
    let mut file = b"II*\0\x08\0\0\0\x02\0".to_vec();
    for (tag, at) in [(0x0111u16, 38u32), (0x0117, 50)] {
        file.extend(tag.to_le_bytes());
        file.extend(4u16.to_le_bytes());
        file.extend(3u32.to_le_bytes());
        file.extend(at.to_le_bytes());
    }
    file.resize(61, 0);
    assert_eq!(
        picture_cut_short(Cursor::new(file)),
        Some("the file ends before its picture data does")
    );
}

#[test]
fn a_sub_ifd_array_cut_short_is_reported_during_the_scan() {
    let mut file = pointing(0x014A, 2);
    file.truncate(33);
    assert_eq!(
        picture_cut_short(Cursor::new(file)),
        Some("the file ends before its picture data does")
    );
}
