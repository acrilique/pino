// Copyright (c) 2026 Lluc Simó Margalef <lluc.simo@protonmail.com>
//
// This program is free software: you can redistribute it and/or modify it under
// the terms of the GNU Affero General Public License as published by the Free
// Software Foundation, either version 3 of the License, or (at your option) any
// later version.
//
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Device artwork: the covers embedded in audio files, resized into the JPEG files a device
//! export names. rekordlib only says where the files go; writing them is done here.

use super::SyncError;
use image::DynamicImage;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

const JPEG_QUALITY: u8 = 90;

/// Places covers on a device, giving identical covers one artwork.
pub(super) struct ArtworkStore<'a> {
    dest_dir: &'a Path,
    /// Cover hash → artwork id, kept across pushes so the tracks of an album share one artwork.
    by_hash: &'a mut BTreeMap<String, u32>,
    /// Device paths of artwork some track of the export already names.
    used: HashSet<String>,
    next_id: u32,
}

impl<'a> ArtworkStore<'a> {
    pub fn new(
        dest_dir: &'a Path,
        by_hash: &'a mut BTreeMap<String, u32>,
        used: HashSet<String>,
    ) -> Self {
        Self {
            dest_dir,
            by_hash,
            used,
            next_id: 1,
        }
    }

    /// Import the cover embedded in `audio_file` and return its device path, or `None` if the
    /// file has no cover.
    pub fn import_cover(&mut self, audio_file: &Path) -> Result<Option<String>, SyncError> {
        let Some(cover) = embedded_cover(audio_file) else {
            return Ok(None);
        };
        let hash = content_hash(&cover);

        if let Some(&id) = self.by_hash.get(&hash) {
            let spec = rekordlib::artwork_spec(id)?;
            if self.device_file(&spec.thumbnail_path).is_file() {
                return Ok(Some(spec.thumbnail_path));
            }
        }

        let image = image::load_from_memory(&cover)
            .map_err(|e| std::io::Error::other(format!("unreadable cover image: {e}")))?;
        let (id, spec) = self.free_artwork()?;
        let image = presized(image, &[spec.thumbnail_size, spec.medium_size]);
        let thumbnail = encode_jpeg(&image, spec.thumbnail_size)?;
        let medium = encode_jpeg(&image, spec.medium_size)?;
        for (device_path, bytes) in [
            (&spec.thumbnail_path, &thumbnail),
            (&spec.ol_thumbnail_path, &thumbnail),
            (&spec.medium_path, &medium),
            (&spec.ol_medium_path, &medium),
        ] {
            let path = self.device_file(device_path);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(path, bytes)?;
        }

        self.by_hash.insert(hash, id);
        self.used.insert(spec.thumbnail_path.clone());
        Ok(Some(spec.thumbnail_path))
    }

    /// The lowest artwork id no track names and no file on the device occupies.
    fn free_artwork(&mut self) -> Result<(u32, rekordlib::ArtworkSpec), SyncError> {
        loop {
            let id = self.next_id;
            self.next_id += 1;
            let spec = rekordlib::artwork_spec(id)?;
            if !self.used.contains(&spec.thumbnail_path)
                && !self.device_file(&spec.thumbnail_path).exists()
            {
                return Ok((id, spec));
            }
        }
    }

    fn device_file(&self, device_path: &str) -> std::path::PathBuf {
        self.dest_dir.join(device_path.trim_start_matches('/'))
    }
}

/// Shrink a large `image` with a cheap box filter, leaving it at least twice as large as every
/// one of `sizes`. Covers are often a few thousand pixels wide, and the fine filter of
/// [`encode_jpeg`] takes a few hundred milliseconds on each of those; on what this returns it
/// takes a few, and looks the same.
fn presized(image: DynamicImage, sizes: &[(u16, u16)]) -> DynamicImage {
    let width = sizes
        .iter()
        .map(|size| u32::from(size.0))
        .max()
        .unwrap_or(0)
        * 2;
    let height = sizes
        .iter()
        .map(|size| u32::from(size.1))
        .max()
        .unwrap_or(0)
        * 2;
    if width == 0 || height == 0 {
        return image;
    }
    // The largest whole factor that keeps both sides at least that large.
    let factor = (image.width() / width).min(image.height() / height);
    if factor < 2 {
        return image;
    }
    image.thumbnail_exact(image.width() / factor, image.height() / factor)
}

/// Scale `image` to exactly `size`, cropping what does not fit, and encode it as JPEG.
fn encode_jpeg(image: &DynamicImage, size: (u16, u16)) -> Result<Vec<u8>, SyncError> {
    let resized = image
        .resize_to_fill(u32::from(size.0), u32::from(size.1), FilterType::Lanczos3)
        .into_rgb8();
    let mut bytes = Vec::new();
    JpegEncoder::new_with_quality(&mut bytes, JPEG_QUALITY)
        .encode_image(&resized)
        .map_err(|e| std::io::Error::other(format!("cover encoding failed: {e}")))?;
    Ok(bytes)
}

/// The front cover embedded in an audio file (or else its first picture), as the image's bytes.
fn embedded_cover(audio_file: &Path) -> Option<Vec<u8>> {
    use lofty::config::ParseOptions;
    use lofty::file::TaggedFileExt;
    use lofty::picture::PictureType;
    use lofty::probe::Probe;

    let file = Probe::open(audio_file)
        .ok()?
        .options(ParseOptions::new().read_properties(false))
        .read()
        .ok()?;
    let pictures = || file.tags().iter().flat_map(lofty::tag::Tag::pictures);
    let picture = pictures()
        .find(|picture| picture.pic_type() == PictureType::CoverFront)
        .or_else(|| pictures().next())?;
    Some(picture.data().to_vec())
}

/// A hash of `bytes` that stays the same across builds and platforms (64-bit FNV-1a, plus the
/// length), since it is stored on the device.
fn content_hash(bytes: &[u8]) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}-{:x}", bytes.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_hash_is_stable() {
        assert_eq!(content_hash(b""), "cbf29ce484222325-0");
        assert_eq!(content_hash(b"a"), "af63dc4c8601ec8c-1");
        assert_ne!(content_hash(b"ab"), content_hash(b"ba"));
    }

    #[test]
    fn presized_keeps_twice_the_largest_size() {
        let sizes = [(80, 80), (240, 240)];
        let size = |width, height| {
            let image = presized(DynamicImage::new_rgb8(width, height), &sizes);
            (image.width(), image.height())
        };
        assert_eq!(size(3000, 3000), (500, 500));
        assert_eq!(size(1400, 1000), (700, 500));
        // Too small to shrink by a whole factor.
        assert_eq!(size(900, 900), (900, 900));
        assert_eq!(size(100, 4000), (100, 4000));
    }
}
