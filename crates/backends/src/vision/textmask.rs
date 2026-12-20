//! Pixel-level text mask from comic-text-detector's segmentation output.

use image::{imageops, GrayImage, Luma, RgbImage};

use super::{chw, resize_gray, resize_rgb, windows};
use crate::{
    onnx::{Tensor, VisionModel},
    BackendError, Result,
};

const SIDE: u32 = 1024;
/// 0.3 on the model's 0..1 scale.
const THRESHOLD: u8 = 76;

/// White where the model sees lettering, black elsewhere.
pub fn text_mask(model: &dyn VisionModel, page: &RgbImage) -> Result<GrayImage> {
    let (w, h) = page.dimensions();
    let mut mask = GrayImage::new(w, h);
    for (y0, wh) in windows(w, h) {
        let s = SIDE as f32 / w.max(wh) as f32;
        let fit = |v: u32| ((v as f32 * s) as u32).clamp(1, SIDE);
        let (nw, nh) = (fit(w), fit(wh));
        let small = if wh == h {
            resize_rgb(page, nw, nh)
        } else {
            resize_rgb(&imageops::crop_imm(page, 0, y0, w, wh).to_image(), nw, nh)
        };
        let mut canvas = RgbImage::new(SIDE, SIDE);
        imageops::replace(&mut canvas, &small, 0, 0);
        let side = SIDE as usize;
        let out = model.infer(vec![("images", Tensor::F32(vec![1, 3, side, side], chw(&canvas, 0.0, 1.0)))])?;
        // Outputs are blk, seg, det; seg is the only single-channel image.
        let seg = out
            .into_iter()
            .filter_map(|t| t.f32().ok())
            .find(|(s, _)| s == &[1, 1, side, side])
            .ok_or_else(|| BackendError::Other("the text mask model has no segmentation output".into()))?
            .1;
        let small = GrayImage::from_fn(nw, nh, |x, y| Luma([(seg[(y * SIDE + x) as usize] * 255.0) as u8]));
        for (x, y, p) in resize_gray(&small, w, wh).enumerate_pixels() {
            if p[0] > THRESHOLD {
                mask.put_pixel(x, y + y0, Luma([255]));
            }
        }
    }
    Ok(mask)
}
