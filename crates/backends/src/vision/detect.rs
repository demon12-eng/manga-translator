//! RT-DETR-v2 speech bubble and text detector.

use image::{imageops, RgbImage};

use super::{chw, resize_rgb, windows};
use crate::{
    onnx::{Tensor, VisionModel},
    BackendError, Result,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Bubble,
    BubbleText,
    FreeText,
}

#[derive(Debug, Clone, Copy)]
pub struct Detection {
    pub class: Class,
    pub score: f32,
    /// x0, y0, x1, y1 in page pixels.
    pub b: [f32; 4],
}

pub fn area(b: &[f32; 4]) -> f32 {
    (b[2] - b[0]).max(0.0) * (b[3] - b[1]).max(0.0)
}

pub fn intersection(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    area(&[a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])])
}

pub fn iou(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    let i = intersection(a, b);
    i / (area(a) + area(b) - i).max(1.0)
}

/// Share of `a` that lies inside `b`.
pub fn inside(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    intersection(a, b) / area(a).max(1.0)
}

pub fn detect(model: &dyn VisionModel, page: &RgbImage, threshold: f32) -> Result<Vec<Detection>> {
    let (w, h) = page.dimensions();
    let mut all = Vec::new();
    for (y0, wh) in windows(w, h) {
        let small = if wh == h {
            resize_rgb(page, 640, 640)
        } else {
            resize_rgb(&imageops::crop_imm(page, 0, y0, w, wh).to_image(), 640, 640)
        };
        let out = model.infer(vec![
            ("images", Tensor::F32(vec![1, 3, 640, 640], chw(&small, 0.0, 1.0))),
            ("orig_target_sizes", Tensor::I64(vec![1, 2], vec![w as i64, wh as i64])),
        ])?;
        let [labels, boxes, scores]: [Tensor; 3] = out
            .try_into()
            .map_err(|_| BackendError::Other("the detection model must have three outputs".into()))?;
        let (labels, boxes, scores) = (labels.i64()?.1, boxes.f32()?.1, scores.f32()?.1);
        for i in 0..scores.len() {
            if scores[i] < threshold {
                continue;
            }
            let class = match labels[i] {
                0 => Class::Bubble,
                1 => Class::BubbleText,
                _ => Class::FreeText,
            };
            let q = &boxes[i * 4..i * 4 + 4];
            let (fw, fh, fy) = (w as f32, wh as f32, y0 as f32);
            let b = [q[0].clamp(0.0, fw), q[1].clamp(0.0, fh) + fy, q[2].clamp(0.0, fw), q[3].clamp(0.0, fh) + fy];
            if area(&b) >= 36.0 {
                all.push(Detection { class, score: scores[i], b });
            }
        }
    }
    Ok(clean(all))
}

/// Removes duplicates. Text boxes compete with each other whichever class they
/// have; bubbles compete only with bubbles.
pub fn clean(mut all: Vec<Detection>) -> Vec<Detection> {
    all.sort_by(|a, b| b.score.total_cmp(&a.score));
    let same_group = |a: &Detection, b: &Detection| (a.class == Class::Bubble) == (b.class == Class::Bubble);
    // A box around two or more separate, confident boxes is the model merging neighbours.
    let is_merged = |i: usize| {
        let a = &all[i];
        let parts: Vec<&Detection> = all
            .iter()
            .enumerate()
            .filter(|(j, b)| {
                *j != i
                    && same_group(a, b)
                    && b.score > 0.5
                    && area(&b.b) < area(&a.b) * 0.75
                    && inside(&b.b, &a.b) > 0.85
            })
            .map(|(_, b)| b)
            .collect();
        parts.iter().any(|p| parts.iter().any(|q| iou(&p.b, &q.b) < 0.1))
    };
    let mut keep: Vec<Detection> = Vec::new();
    for (i, d) in all.iter().enumerate() {
        let clash = keep.iter().any(|k| {
            same_group(k, d) && (iou(&k.b, &d.b) > 0.5 || inside(&d.b, &k.b) > 0.8 || inside(&k.b, &d.b) > 0.8)
        });
        if !clash && !is_merged(i) {
            keep.push(*d);
        }
    }
    keep
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(class: Class, score: f32, b: [f32; 4]) -> Detection {
        Detection { class, score, b }
    }

    #[test]
    fn drops_duplicates_and_merged_boxes_but_keeps_text_in_its_bubble() {
        use Class::*;
        let got = clean(vec![
            d(Bubble, 0.9, [0., 0., 200., 200.]),
            d(BubbleText, 0.9, [40., 40., 160., 160.]),
            d(FreeText, 0.4, [42., 41., 161., 158.]),
            d(BubbleText, 0.70, [166., 2298., 728., 2563.]),
            d(BubbleText, 0.67, [164., 2301., 727., 2421.]),
            d(BubbleText, 0.60, [216., 2440., 681., 2565.]),
        ]);
        assert_eq!(got.len(), 4);
        assert!(!got.iter().any(|x| x.score == 0.70 || x.score == 0.4));
    }
}
