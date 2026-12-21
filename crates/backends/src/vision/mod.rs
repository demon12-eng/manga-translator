//! Image-in, data-out wrappers around the vision models.

pub mod detect;
pub mod inpaint;
pub mod ocr;
pub mod paddle;
pub mod textmask;

use fast_image_resize::{images::Image, FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::{GrayImage, RgbImage};

fn resize(src: Vec<u8>, from: (u32, u32), to: (u32, u32), px: PixelType) -> Vec<u8> {
    let src = Image::from_vec_u8(from.0, from.1, src, px).expect("buffer matches size");
    let mut dst = Image::new(to.0, to.1, px);
    let opt = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Bilinear));
    Resizer::new().resize(&src, &mut dst, &opt).expect("same pixel type");
    dst.into_vec()
}

pub fn resize_rgb(i: &RgbImage, w: u32, h: u32) -> RgbImage {
    if i.dimensions() == (w, h) {
        return i.clone();
    }
    RgbImage::from_raw(w, h, resize(i.as_raw().clone(), i.dimensions(), (w, h), PixelType::U8x3)).unwrap()
}

pub fn resize_gray(i: &GrayImage, w: u32, h: u32) -> GrayImage {
    if i.dimensions() == (w, h) {
        return i.clone();
    }
    GrayImage::from_raw(w, h, resize(i.as_raw().clone(), i.dimensions(), (w, h), PixelType::U8)).unwrap()
}

/// Planar float tensor data, `(value / 255 - mean) / std`.
pub(crate) fn chw(i: &RgbImage, mean: f32, std: f32) -> Vec<f32> {
    let n = (i.width() * i.height()) as usize;
    let mut v = vec![0f32; n * 3];
    for (k, p) in i.as_raw().chunks_exact(3).enumerate() {
        for c in 0..3 {
            v[c * n + k] = (p[c] as f32 / 255.0 - mean) / std;
        }
    }
    v
}

/// Long strips are processed in overlapping windows `(y, height)` so text does
/// not shrink below what the models can read.
pub(crate) fn windows(w: u32, h: u32) -> Vec<(u32, u32)> {
    if h as f32 <= w as f32 * 2.2 {
        return vec![(0, h)];
    }
    let win = (w as f32 * 1.5) as u32;
    let step = win - w / 4;
    let mut v = Vec::new();
    let mut y = 0;
    while y + win < h {
        v.push((y, win));
        y += step;
    }
    v.push((h - win, win));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_cover_the_strip() {
        assert_eq!(windows(1200, 1700), vec![(0, 1700)]);
        let v = windows(800, 9000);
        assert_eq!(v[0].0, 0);
        assert_eq!(v.last().map(|(y, h)| y + h), Some(9000));
        assert!(v.windows(2).all(|p| p[1].0 < p[0].0 + p[0].1));
    }
}
