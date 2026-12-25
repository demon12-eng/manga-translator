//! Erasing lettering: a flat fill on plain bubbles, LaMa everywhere else.

use image::{imageops, GrayImage, Luma, Rgb, RgbImage};

use super::{chw, resize_gray, resize_rgb};
use crate::{
    onnx::{Tensor, VisionModel},
    Result,
};

/// x0, y0, x1, y1 in page pixels.
pub type Rect = [u32; 4];

/// Grows the white area of a mask by `r` pixels (square brush, two passes).
pub fn dilate(m: &GrayImage, r: u32) -> GrayImage {
    if r == 0 {
        return m.clone();
    }
    let (w, h) = m.dimensions();
    let pass = |src: &GrayImage, horizontal: bool| {
        let mut out = GrayImage::new(w, h);
        let (outer, inner) = if horizontal { (h, w) } else { (w, h) };
        for o in 0..outer {
            let at = |i: u32| if horizontal { (i, o) } else { (o, i) };
            // Paint while i < until; `ahead` is the next source pixel to read.
            let (mut until, mut ahead) = (0u32, 0u32);
            for i in 0..inner {
                while ahead < inner && ahead <= i + r {
                    let (x, y) = at(ahead);
                    if src.get_pixel(x, y)[0] > 127 {
                        until = ahead + r + 1;
                    }
                    ahead += 1;
                }
                // `until` may come from a pixel ahead; it covers i because ahead - r <= i.
                if i < until {
                    let (x, y) = at(i);
                    out.put_pixel(x, y, Luma([255]));
                }
            }
        }
        out
    };
    pass(&pass(m, true), false)
}

/// The background colour around the lettering in `b`, if it is plain enough
/// for a flat fill. `m` is the dilated mask.
pub fn plain_background(page: &RgbImage, m: &GrayImage, b: Rect) -> Option<Rgb<u8>> {
    plain(page, m, b, |_, _| true)
}

/// The same, going only by a narrow band around the lettering. A box around
/// text in a bubble often takes in the outline and the art behind it, though
/// the bubble itself is plain.
pub fn plain_around(page: &RgbImage, m: &GrayImage, b: Rect) -> Option<Rgb<u8>> {
    let band = band(m, b, 5);
    plain(page, m, b, |x, y| band.get_pixel(x - b[0], y - b[1])[0] > 0)
}

/// The mask in `b`, grown by `r` pixels.
fn band(m: &GrayImage, b: Rect, r: u32) -> GrayImage {
    dilate(&imageops::crop_imm(m, b[0], b[1], b[2] - b[0], b[3] - b[1]).to_image(), r)
}

fn plain(page: &RgbImage, m: &GrayImage, b: Rect, counts: impl Fn(u32, u32) -> bool) -> Option<Rgb<u8>> {
    let mut hist: [Vec<u8>; 3] = Default::default();
    for y in b[1]..b[3] {
        for x in b[0]..b[2] {
            if m.get_pixel(x, y)[0] == 0 && counts(x, y) {
                let p = page.get_pixel(x, y);
                (0..3).for_each(|c| hist[c].push(p[c]));
            }
        }
    }
    let n = hist[0].len();
    if n < 30 {
        return None;
    }
    let mut mid = [0u8; 3];
    for c in 0..3 {
        hist[c].sort_unstable();
        mid[c] = hist[c][n / 2];
        // JPEG noise is a few levels; screentone and art are far more.
        if hist[c][n * 92 / 100] - hist[c][n * 8 / 100] > 14 {
            return None;
        }
    }
    Some(Rgb(mid))
}

/// On a plain background, anything next to the lettering that is not
/// background is lettering too, so strokes the model missed are added to the
/// mask. Shapes that reach the edge of the box are left alone, and so is
/// everything on the far side of a bubble's outline, such as screentone dots.
/// An outline that only the mask's margin covers is taken out of the mask;
/// `core` is the mask without that margin. With `within`, only marks that
/// close to the known lettering count: a bubble may fade into loose dots.
pub fn add_missed_strokes(
    page: &RgbImage,
    m: &mut GrayImage,
    core: &GrayImage,
    b: Rect,
    bg: Rgb<u8>,
    within: Option<u32>,
) {
    let close = within.map(|r| band(m, b, r));
    let (w, h) = ((b[2] - b[0]) as usize, (b[3] - b[1]) as usize);
    let at = |i: usize| (b[0] + (i % w) as u32, b[1] + (i / w) as u32);
    let ink: Vec<bool> = (0..w * h)
        .map(|i| {
            let (x, y) = at(i);
            let p = page.get_pixel(x, y);
            (0..3).any(|c| p[c].abs_diff(bg[c]) > 40)
        })
        .collect();
    let near = |i: usize| {
        let (x, y) = (i % w, i / w);
        [(x > 0).then(|| i - 1), (x + 1 < w).then(|| i + 1), (y > 0).then(|| i - w), (y + 1 < h).then(|| i + w)]
            .into_iter()
            .flatten()
    };
    // Background that can be reached from the known lettering without
    // crossing ink; without any lettering, from the middle of the box.
    let mut ground = vec![false; w * h];
    let mut stack: Vec<usize> = (0..w * h)
        .filter(|i| {
            let (x, y) = at(*i);
            !ink[*i] && m.get_pixel(x, y)[0] > 0
        })
        .collect();
    if stack.is_empty() {
        let mid = |i: &usize| (i % w).abs_diff(w / 2) + (i / w).abs_diff(h / 2);
        stack.extend((0..w * h).filter(|i| !ink[*i]).min_by_key(mid));
    }
    stack.iter().for_each(|i| ground[*i] = true);
    while let Some(i) = stack.pop() {
        for j in near(i) {
            if !ground[j] && !ink[j] {
                ground[j] = true;
                stack.push(j);
            }
        }
    }
    let mut seen = vec![false; w * h];
    for s in 0..w * h {
        if seen[s] || !ink[s] {
            continue;
        }
        let (mut stack, mut shape, mut edge, mut touches) = (vec![s], Vec::new(), false, false);
        seen[s] = true;
        while let Some(i) = stack.pop() {
            shape.push(i);
            let (x, y) = (i % w, i / w);
            edge |= x == 0 || y == 0 || x + 1 == w || y + 1 == h;
            for j in near(i) {
                touches |= ground[j];
                if !seen[j] && ink[j] {
                    seen[j] = true;
                    stack.push(j);
                }
            }
        }
        let close = close.as_ref().is_none_or(|c| shape.iter().any(|i| c.get_pixel((i % w) as u32, (i / w) as u32)[0] > 0));
        if touches && !edge && close {
            for i in shape {
                let (x, y) = at(i);
                m.put_pixel(x, y, Luma([255]));
            }
        } else if edge && !shape.iter().any(|i| core.get_pixel(at(*i).0, at(*i).1)[0] > 0) {
            for i in shape {
                let (x, y) = at(i);
                m.put_pixel(x, y, Luma([0]));
            }
        }
    }
}

pub fn flat_fill(page: &mut RgbImage, m: &GrayImage, b: Rect, c: Rgb<u8>) {
    for y in b[1]..b[3] {
        for x in b[0]..b[2] {
            if m.get_pixel(x, y)[0] > 0 {
                page.put_pixel(x, y, c);
            }
        }
    }
}

/// Runs LaMa on a square window around `b` and copies the result in under the mask.
pub fn lama(model: &dyn VisionModel, page: &mut RgbImage, m: &GrayImage, b: Rect) -> Result<()> {
    let (w, h) = page.dimensions();
    // Enough surrounding art for the model to continue.
    let side = (((b[2] - b[0]).max(b[3] - b[1]) as f32 * 1.8) as u32).max(512);
    let place = |a: u32, z: u32, max: u32| {
        let len = side.min(max);
        (((a + z) / 2).saturating_sub(len / 2).min(max - len), len)
    };
    let ((x0, cw), (y0, ch)) = (place(b[0], b[2], w), place(b[1], b[3], h));
    let crop = imageops::crop_imm(page, x0, y0, cw, ch).to_image();
    // Only this region's lettering, so a neighbour is not half erased.
    let mut cm = imageops::crop_imm(m, x0, y0, cw, ch).to_image();
    for (x, y, p) in cm.enumerate_pixels_mut() {
        let (px, py) = (x + x0, y + y0);
        if px < b[0] || px >= b[2] || py < b[1] || py >= b[3] {
            p[0] = 0;
        }
    }
    if cm.as_raw().iter().all(|v| *v == 0) {
        return Ok(());
    }
    let scale = (1024.0 / cw.max(ch) as f32).min(1.0);
    let fit = |v: u32| ((v as f32 * scale) as u32).max(1);
    let (sw, sh) = (fit(cw), fit(ch));
    // Few fixed sizes, because GPU providers compile one plan per shape.
    let net = match sw.max(sh) {
        0..=512 => 512,
        513..=768 => 768,
        _ => 1024,
    };
    let small = resize_rgb(&crop, sw, sh);
    let small_mask = resize_gray(&cm, sw, sh);
    let mirror = |v: u32, n: u32| if v < n { v } else { (2 * n - 1).saturating_sub(v).min(n - 1) };
    let padded = RgbImage::from_fn(net, net, |x, y| *small.get_pixel(mirror(x, sw), mirror(y, sh)));
    let n = (net * net) as usize;
    let mut mask = vec![0f32; n];
    for (x, y, p) in small_mask.enumerate_pixels() {
        if p[0] > 8 {
            mask[(y * net + x) as usize] = 1.0;
        }
    }
    let mut input = chw(&padded, 0.0, 1.0);
    // The network must not see the lettering it is replacing.
    for (i, v) in input.iter_mut().enumerate() {
        *v *= 1.0 - mask[i % n];
    }
    let s = net as usize;
    let out = model.infer(vec![
        ("image", Tensor::F32(vec![1, 3, s, s], input)),
        ("mask", Tensor::F32(vec![1, 1, s, s], mask)),
    ])?;
    let (_, o) = out.into_iter().next().expect("one output").f32()?;
    // Exports differ in whether they return 0..1 or 0..255.
    let k = if o.iter().copied().fold(0f32, f32::max) > 2.0 { 1.0 } else { 255.0 };
    let filled = RgbImage::from_fn(sw, sh, |x, y| {
        let i = (y * net + x) as usize;
        Rgb([0, 1, 2].map(|c| (o[c * n + i] * k).clamp(0.0, 255.0) as u8))
    });
    let filled = resize_rgb(&filled, cw, ch);
    for (x, y, p) in cm.enumerate_pixels() {
        if p[0] > 0 {
            page.put_pixel(x + x0, y + y0, *filled.get_pixel(x, y));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dilate_grows_a_dot_to_a_square() {
        let mut m = GrayImage::new(9, 9);
        m.put_pixel(4, 4, Luma([255]));
        let d = dilate(&m, 2);
        assert_eq!(d.as_raw().iter().filter(|v| **v > 0).count(), 25);
        assert_eq!(d.get_pixel(2, 2)[0], 255);
        assert_eq!(d.get_pixel(1, 4)[0], 0);
    }

    #[test]
    fn flat_fill_erases_strokes_and_spares_the_outline() {
        let mut p = RgbImage::from_pixel(60, 60, Rgb([250, 250, 250]));
        (0..60).for_each(|y| p.put_pixel(0, y, Rgb([0, 0, 0]))); // outline on the box edge
        (20..40).for_each(|x| p.put_pixel(x, 30, Rgb([0, 0, 0]))); // lettering
        let mut m = GrayImage::new(60, 60);
        let b = [0, 0, 60, 60];
        let bg = plain_background(&p, &m, b).expect("plain");
        add_missed_strokes(&p, &mut m, &GrayImage::new(60, 60), b, bg, None);
        flat_fill(&mut p, &dilate(&m, 1), b, bg);
        assert_eq!(p.get_pixel(30, 30)[0], 250);
        assert_eq!(p.get_pixel(0, 30)[0], 0);
    }

    #[test]
    fn dots_outside_the_bubble_survive() {
        let mut p = RgbImage::from_pixel(80, 80, Rgb([255; 3]));
        for (x, y, px) in p.enumerate_pixels_mut() {
            // An outline cuts off the top left corner, which holds one dot.
            if x + y == 30 || x + y == 31 || (x, y) == (8, 8) || ((30..50).contains(&x) && y == 45) || (x, y) == (60, 60) {
                *px = Rgb([0; 3]);
            }
        }
        let mut m = GrayImage::new(80, 80);
        (28..50).for_each(|x| (43..48).for_each(|y| m.put_pixel(x, y, Luma([255]))));
        let core = m.clone();
        add_missed_strokes(&p, &mut m, &core, [0, 0, 80, 80], Rgb([255; 3]), None);
        assert_eq!(m.get_pixel(60, 60)[0], 255, "a missed stroke inside is found");
        assert_eq!(m.get_pixel(8, 8)[0], 0, "a dot outside is not");
    }

    #[test]
    fn a_plain_bubble_in_a_box_full_of_art_is_plain() {
        // Black art, a white bubble with an outline, one letter close to the
        // outline, and a dash the model missed.
        let mut p = RgbImage::from_fn(100, 100, |x, _| if x < 20 || x == 29 { Rgb([0; 3]) } else { Rgb([255; 3]) });
        let mut core = GrayImage::new(100, 100);
        for (x, y) in (33..50).flat_map(|x| (20..40).map(move |y| (x, y))) {
            p.put_pixel(x, y, Rgb([0; 3]));
            core.put_pixel(x, y, Luma([255]));
        }
        (40..80).for_each(|y| p.put_pixel(60, y, Rgb([0; 3])));
        p.put_pixel(85, 30, Rgb([0; 3])); // a dot of shading
        let mut m = dilate(&core, 4);
        let b = [0, 0, 100, 100];
        assert!(plain_background(&p, &m, b).is_none());
        let bg = plain_around(&p, &m, b).expect("plain around the letter");
        assert_eq!(bg, Rgb([255; 3]));
        add_missed_strokes(&p, &mut m, &core, b, bg, Some(8));
        flat_fill(&mut p, &m, b, bg);
        assert_eq!(p.get_pixel(40, 30)[0], 255, "the letter is gone");
        assert_eq!(p.get_pixel(60, 65)[0], 255, "and the dash");
        assert_eq!(p.get_pixel(85, 30)[0], 0, "but not the shading");
        assert_eq!(p.get_pixel(29, 30)[0], 0, "the art keeps its edge");
    }

    #[test]
    fn screentone_is_not_plain() {
        let p = RgbImage::from_fn(60, 60, |x, y| if (x + y) % 3 == 0 { Rgb([60; 3]) } else { Rgb([255; 3]) });
        assert!(plain_background(&p, &GrayImage::new(60, 60), [0, 0, 60, 60]).is_none());
        let letter = GrayImage::from_fn(60, 60, |x, y| Luma([if x.abs_diff(30) < 5 && y.abs_diff(30) < 5 { 255 } else { 0 }]));
        assert!(plain_around(&p, &letter, [0, 0, 60, 60]).is_none());
    }
}
