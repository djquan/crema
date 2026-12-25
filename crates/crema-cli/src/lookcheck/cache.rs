//! A cache entry pairs the reference PNG with the linear develop measured against it.
//! The two renames cannot be atomic together. The last file binds both to the same input.

use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crema_core::{Asset, LinearImage};
use crema_io::{FileStamp, cached_png, read_regular, write_atomically};

use super::{EDGE, Pair, ReferenceSource};

const MAGIC: &[u8] = b"crema-lookcheck-4\n";
const MAX_LINEAR: u64 = 4 << 20;
const MAX_PNG: u64 = 1 << 20;

pub(super) fn key(dir: &Path, asset: &Asset) -> Result<PathBuf, String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(MAGIC);
    hasher.update(&EDGE.to_le_bytes());
    for file in asset.files() {
        let path = file.path();
        let stamp = FileStamp::opened(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let name = path.as_os_str().as_encoded_bytes();
        hasher.update(&(name.len() as u64).to_le_bytes());
        hasher.update(name);
        hasher.update(&stamp.device.to_le_bytes());
        hasher.update(&stamp.inode.to_le_bytes());
        hasher.update(&stamp.size.to_le_bytes());
        hasher.update(&stamp.changed.0.to_le_bytes());
        hasher.update(&stamp.changed.1.to_le_bytes());
        let mtime = stamp
            .modified
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        hasher.update(&mtime.as_nanos().to_le_bytes());
    }
    Ok(dir.join(hasher.finalize().to_hex().as_str()))
}

pub(super) fn check(expected: &Path, asset: &Asset) -> Result<(), String> {
    if key(expected.parent().expect("cache directory"), asset)? != expected {
        return Err("a photo changed during comparison".into());
    }
    Ok(())
}

fn checksum(key: &Path, develop: &[u8], reference: &[u8]) -> blake3::Hash {
    let mut hash = blake3::Hasher::new();
    hash.update(key.file_name().expect("cache key").as_encoded_bytes());
    hash.update(&(develop.len() as u64).to_le_bytes());
    hash.update(develop);
    hash.update(reference);
    hash.finalize()
}

fn present(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
        Ok(meta) if meta.is_file() && meta.nlink() == 1 => Ok(true),
        Ok(_) => Err(io::Error::other(
            "expected a regular cache file with no other links",
        )),
    }
}

pub(super) fn store(key: &Path, pair: &Pair) -> Result<(), String> {
    let dir = key.parent().expect("cache directory");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut png = Vec::new();
    pair.reference
        .write_to(&mut io::Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|e| format!("{}: {e}", key.display()))?;
    let mut bytes = Vec::with_capacity(128 + pair.camera.len() + pair.develop.pixels.len() * 12);
    bytes.extend_from_slice(MAGIC);
    bytes.push(match pair.source {
        ReferenceSource::Preview => b'p',
        ReferenceSource::PairedJpeg => b'j',
    });
    bytes.extend_from_slice(pair.camera.as_bytes());
    bytes.push(b'\n');
    bytes.extend_from_slice(&pair.baseline_ev.to_le_bytes());
    bytes.extend_from_slice(&pair.develop.width.to_le_bytes());
    bytes.extend_from_slice(&pair.develop.height.to_le_bytes());
    for v in pair.develop.pixels.iter().flatten() {
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes.extend_from_slice(checksum(key, &bytes, &png).as_bytes());
    for (ext, contents) in [("png", png), ("linear", bytes)] {
        let path = key.with_extension(ext);
        present(&path)
            .and_then(|_| write_atomically(&path, &contents))
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(())
}

fn read(path: &Path, limit: u64) -> Result<Option<Vec<u8>>, String> {
    let error = |e| format!("{}: {e}", path.display());
    if !present(path).map_err(error)? {
        return Ok(None);
    }
    match read_regular(path, limit) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::FileTooLarge | io::ErrorKind::NotFound
            ) =>
        {
            Ok(None)
        }
        Err(e) => Err(error(e)),
    }
}

pub(super) fn load(key: &Path) -> Result<Option<Pair>, String> {
    let linear = read(&key.with_extension("linear"), MAX_LINEAR)?;
    let png = read(&key.with_extension("png"), MAX_PNG)?;
    Ok(linear
        .zip(png)
        .and_then(|(bytes, png)| parse(key, &bytes, &png)))
}

fn parse(key: &Path, bytes: &[u8], png: &[u8]) -> Option<Pair> {
    let (body, digest) = bytes.split_at(bytes.len().checked_sub(blake3::OUT_LEN)?);
    if checksum(key, body, png).as_bytes() != digest {
        return None;
    }
    let (source, rest) = body.strip_prefix(MAGIC)?.split_first()?;
    let source = match source {
        b'p' => ReferenceSource::Preview,
        b'j' => ReferenceSource::PairedJpeg,
        _ => return None,
    };
    let newline = rest.iter().position(|b| *b == b'\n')?;
    let camera = std::str::from_utf8(&rest[..newline]).ok()?;
    if camera.contains(char::is_control) {
        return None;
    }
    let (header, samples) = rest[newline + 1..].split_at_checked(12)?;
    let baseline_ev = f32::from_le_bytes(header[..4].try_into().ok()?);
    let width = u32::from_le_bytes(header[4..8].try_into().ok()?);
    let height = u32::from_le_bytes(header[8..].try_into().ok()?);
    if !baseline_ev.is_finite()
        || !(1..=EDGE).contains(&width)
        || !(1..=EDGE).contains(&height)
        || samples.len() != (width * height * 12) as usize
    {
        return None;
    }
    let reference = cached_png(&key.with_extension("png"), png, EDGE)?;
    if reference.dimensions() != (width, height) {
        return None;
    }
    let mut pixels = Vec::with_capacity((width * height) as usize);
    for sample in samples.as_chunks::<12>().0 {
        let rgb = [
            f32::from_le_bytes(sample[0..4].try_into().ok()?),
            f32::from_le_bytes(sample[4..8].try_into().ok()?),
            f32::from_le_bytes(sample[8..12].try_into().ok()?),
        ];
        if !rgb.into_iter().all(f32::is_finite) {
            return None;
        }
        pixels.push(rgb);
    }
    Some(Pair {
        camera: camera.to_owned(),
        source,
        reference,
        develop: LinearImage::new(width, height, pixels)?,
        baseline_ev,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn even_a_matching_checksum_cannot_authorize_invalid_dimensions_or_samples() {
        let key = Path::new("entry");
        let mut png = io::Cursor::new(Vec::new());
        image::RgbImage::new(1, 1)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let png = png.into_inner();
        let read = |width: u32, ev: f32, value: f32, reference: &[u8]| {
            let mut bytes = MAGIC.to_vec();
            bytes.extend_from_slice(b"pCamera\n");
            bytes.extend_from_slice(&ev.to_le_bytes());
            bytes.extend_from_slice(&width.to_le_bytes());
            bytes.extend_from_slice(&1_u32.to_le_bytes());
            bytes.extend_from_slice(&value.to_le_bytes().repeat(3));
            bytes.extend_from_slice(checksum(key, &bytes, reference).as_bytes());
            parse(key, &bytes, reference)
        };
        assert!(read(1, 0.0, 0.5, &png).is_some());
        for width in [0, 2, EDGE + 1, u32::MAX] {
            assert!(read(width, 0.0, 0.5, &png).is_none());
        }
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(read(1, bad, 0.5, &png).is_none());
            assert!(read(1, 0.0, bad, &png).is_none());
        }
        assert!(read(1, 0.0, 0.5, &png[..20]).is_none());
    }
}
