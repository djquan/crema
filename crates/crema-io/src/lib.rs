//! The filesystem boundary: decoding images to the working space, reading EXIF and embedded
//! XMP, patching sidecars, and encoding exports.

mod decode;
mod embedded;
mod exif;
mod export;
mod export_temp;
mod heic;
mod icc;
mod lens;
mod opcode;
mod png;
mod sps;
mod stamp;
mod tiff;
mod untrusted;
pub mod xmp;

#[cfg(test)]
#[path = "../../../tests/temp_dir.rs"]
mod testing;

pub use decode::{
    DecodeError, Decoded, Extent, LensCorrection, Parts, Permit as ExportPermit, Preview, Region,
    cached_jpeg, cached_png, decode, decode_extent, decode_for_export, decode_lens,
    embedded_preview, encoded_preview, encoded_reference, image_orientation, raw_cut_short,
    silence_contained_panics,
};
pub use embedded::embedded_xmp;
pub use exif::{
    Altitude, Coordinate, ExifError, ExifSummary, Fraction, Gps, GpsTime, Sexagesimal, ShotInfo,
    read_exif, read_shot_info,
};
pub use export::{
    Copyright, CopyrightError, Dpi, ExportError, ExportFormat, JpegQuality, KeptMetadata,
    Rgb16Image, Tags, encode, encode_to, ensure_destination_free, export, publish_new,
};
pub use export_temp::ExportTemp;
pub use image::RgbImage;
pub use stamp::FileStamp;
pub use untrusted::{open_private, open_regular, read_regular};
pub use xmp::{write_atomically, write_if_unchanged};

#[cfg(test)]
#[path = "../tests/common/dng.rs"]
mod dng;
#[cfg(test)]
#[path = "../tests/common/icc.rs"]
mod test_profile;

/// A file in `fixtures/raw/`, which `scripts/fetch-fixtures.sh` copies from the photo library.
#[cfg(test)]
pub(crate) fn fixture(name: &str) -> std::path::PathBuf {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/raw")
        .join(name);
    assert!(
        path.is_file(),
        "missing fixture {}: run scripts/fetch-fixtures.sh",
        path.display()
    );
    path
}
