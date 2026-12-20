use std::{
    io::Cursor,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbImage};
use sha2::{Digest, Sha256};

pub fn sha256(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

/// UTC time as `2026-12-20T13:45:00Z`.
pub fn now() -> String {
    let s = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    stamp(s)
}

fn stamp(s: u64) -> String {
    // Days to a calendar date, after Howard Hinnant's civil_from_days.
    let z = s / 86400 + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + u64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", s / 3600 % 24, s / 60 % 60, s % 60)
}

/// Decodes an image, applying the orientation stored by cameras and putting
/// transparent pages on white. The flag says whether the pixels were turned.
pub fn decode(bytes: &[u8]) -> Result<(RgbImage, bool)> {
    if bytes.get(4..8) == Some(b"ftyp") {
        return Ok((crate::avif::decode(bytes)?, false));
    }
    let mut r = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(40_000);
    limits.max_image_height = Some(200_000);
    limits.max_alloc = Some(2 << 30);
    r.limits(limits);
    let mut d = r.into_decoder().context("not a supported image")?;
    let turn = d.orientation()?;
    let mut img = DynamicImage::from_decoder(d)?;
    img.apply_orientation(turn);
    let turned = turn != image::metadata::Orientation::NoTransforms;
    if !img.color().has_alpha() {
        return Ok((img.into_rgb8(), turned));
    }
    let a = img.into_rgba8();
    let out = RgbImage::from_fn(a.width(), a.height(), |x, y| {
        let p = a.get_pixel(x, y).0;
        let k = p[3] as u32;
        image::Rgb([0, 1, 2].map(|c| ((p[c] as u32 * k + 255 * (255 - k)) / 255) as u8))
    });
    Ok((out, turned))
}

pub fn load_rgb(p: &Path) -> Result<RgbImage> {
    let b = std::fs::read(p).with_context(|| p.display().to_string())?;
    Ok(decode(&b).with_context(|| p.display().to_string())?.0)
}

/// Writes to a temporary name first, so a crash never leaves half a file.
pub fn write_atomic(p: &Path, b: &[u8]) -> Result<()> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut tmp = p.as_os_str().to_owned();
    tmp.push(".tmp");
    std::fs::write(&tmp, b)?;
    std::fs::rename(&tmp, p).with_context(|| p.display().to_string())
}

pub fn save_png(p: &Path, i: &DynamicImage) -> Result<()> {
    let mut b = Cursor::new(Vec::new());
    i.write_to(&mut b, ImageFormat::Png)?;
    write_atomic(p, &b.into_inner())
}

pub fn jpeg(i: &RgbImage, quality: u8) -> Result<Vec<u8>> {
    let mut b = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut b, quality).encode_image(i)?;
    Ok(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(stamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(stamp(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(stamp(1_797_773_105), "2026-12-20T13:25:05Z");
    }

    #[test]
    fn transparent_pages_turn_white() {
        let i = image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 0, 0]));
        let mut b = Cursor::new(Vec::new());
        i.write_to(&mut b, ImageFormat::Png).unwrap();
        assert_eq!(decode(b.get_ref()).unwrap().0.get_pixel(1, 1).0, [255; 3]);
    }
}
