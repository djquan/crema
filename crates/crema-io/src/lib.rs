//! The filesystem boundary: decoding images to the working space, reading EXIF and embedded
//! XMP, patching sidecars, and encoding exports.

mod decode;
mod embedded;
mod exif;
mod export;
mod skeleton;
pub mod xmp;

pub use decode::{DecodeError, Decoded, Preview, decode, decode_scaled, embedded_preview};
pub use embedded::embedded_xmp;
pub use exif::{ExifError, ExifSummary, ShotInfo, read_exif, read_shot_info};
pub use export::{
    ExportError, ExportFormat, JpegQuality, KeptMetadata, Rgb16Image, encode, export,
};
pub use image::RgbImage;
pub use xmp::write_atomically;
