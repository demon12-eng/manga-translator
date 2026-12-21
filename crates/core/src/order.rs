//! Reading order: find the panels from the gutters between them, read panels
//! in order, then the text inside each.

use image::{imageops, GrayImage, RgbImage};
use mt_backends::vision::resize_gray;

type Box4 = [f32; 4]; // x0, y0, x1, y1

const WORK_WIDTH: u32 = 500;

/// Panels in reading order, in page pixels.
pub fn panels(page: &RgbImage, rtl: bool) -> Vec<Box4> {
    let g = imageops::grayscale(page);
    let s = WORK_WIDTH as f32 / g.width() as f32;
    let g = resize_gray(&g, WORK_WIDTH, ((g.height() as f32 * s) as u32).max(1));
    // The page colour is what most of the outer edge shows.
    let (w, h) = g.dimensions();
    let mut edge: Vec<u8> = (0..w)
        .flat_map(|x| [g.get_pixel(x, 0)[0], g.get_pixel(x, h - 1)[0]])
        .chain((0..h).flat_map(|y| [g.get_pixel(0, y)[0], g.get_pixel(w - 1, y)[0]]))
        .collect();
    edge.sort_unstable();
    let bg = edge[edge.len() / 2];
    let mut out = Vec::new();
    cut(&g, bg, &Block { rect: [0, 0, w, h], lims: Vec::new() }, rtl, 0, &mut out);
    out.into_iter().map(|b| b.map(|v| v as f32 / s)).collect()
}

/// A gutter line in work pixels: `along = c + k * across`, where along is y
/// for a horizontal gutter and x for a vertical one.
#[derive(Clone, Copy)]
struct Lim {
    horizontal: bool,
    c: f32,
    k: f32,
    /// Keep the side after the line (below or to the right).
    after: bool,
}

/// Part of the page between gutters, which may be slanted.
#[derive(Clone)]
struct Block {
    rect: [u32; 4],
    lims: Vec<Lim>,
}

impl Block {
    fn inside(&self, x: u32, y: u32) -> bool {
        self.lims.iter().all(|l| {
            let (along, across) = if l.horizontal { (y, x) } else { (x, y) };
            let d = along as f32 - (l.c + l.k * across as f32);
            if l.after {
                d >= -0.5
            } else {
                d <= 0.5
            }
        })
    }

    /// The ink inside the block, or the block itself if it has none.
    fn bounds(&self, g: &GrayImage, bg: u8) -> [u32; 4] {
        let mut r = [u32::MAX, u32::MAX, 0, 0];
        for y in self.rect[1]..self.rect[3] {
            for x in self.rect[0]..self.rect[2] {
                if g.get_pixel(x, y)[0].abs_diff(bg) > 40 && self.inside(x, y) {
                    r = [r[0].min(x), r[1].min(y), r[2].max(x + 1), r[3].max(y + 1)];
                }
            }
        }
        if r[0] == u32::MAX {
            self.rect
        } else {
            r
        }
    }
}

/// Steepest gutter followed, as a share of the length it crosses. Manga
/// gutters are often slanted, rarely by more than this.
const MAX_SLANT: f32 = 0.2;

fn cut(g: &GrayImage, bg: u8, b: &Block, rtl: bool, depth: u32, out: &mut Vec<[u32; 4]>) {
    let r = b.rect;
    let (w, h) = (r[2] - r[0], r[3] - r[1]);
    if depth < 8 && w > 0 && h > 0 {
        for horizontal in [true, false] {
            let (len, across) = if horizontal { (h, w) } else { (w, h) };
            let max_d = (across as f32 * MAX_SLANT) as i64;
            // Straight first, then ever steeper.
            let slopes = std::iter::once(0).chain((1..=max_d).flat_map(|d| [d, -d]));
            for d in slopes {
                let lo = (-d).max(0);
                let hi = len as i64 - d.max(0);
                if hi - lo < 2 {
                    continue;
                }
                let shift = |j: u32| (d as f32 * j as f32 / across as f32).round() as i64;
                let limit = across as usize / 200; // up to 0.5 % specks
                let empty: Vec<bool> = (lo..hi)
                    .map(|i| {
                        let mut ink = 0;
                        for j in 0..across {
                            let a = (i + shift(j)) as u32;
                            let (x, y) = if horizontal { (r[0] + j, r[1] + a) } else { (r[0] + a, r[1] + j) };
                            if g.get_pixel(x, y)[0].abs_diff(bg) > 40 && b.inside(x, y) {
                                ink += 1;
                                if ink > limit {
                                    return false;
                                }
                            }
                        }
                        true
                    })
                    .collect();
                // Content runs between gutters; slivers are noise.
                let mut parts: Vec<(i64, i64)> = Vec::new();
                let mut i = 0;
                while i < empty.len() {
                    let n = empty[i..].iter().take_while(|e| **e == empty[i]).count();
                    if !empty[i] {
                        let (a, z) = (lo + i as i64, lo + (i + n) as i64);
                        match parts.last_mut() {
                            // Gaps under 3 px at this scale are drawing, not gutter.
                            Some(p) if a - p.1 < 3 => p.1 = z,
                            _ => parts.push((a, z)),
                        }
                    }
                    i += n;
                }
                parts.retain(|p| p.1 - p.0 >= (WORK_WIDTH / 25) as i64);
                if parts.len() < 2 {
                    continue;
                }
                if !horizontal && rtl {
                    parts.reverse();
                }
                // Line through offset `i`: along = base + i + k * (across - start).
                let k = d as f32 / across as f32;
                let (base, start) = if horizontal { (r[1], r[0]) } else { (r[0], r[1]) };
                let line = |i: i64, after: bool| Lim {
                    horizontal,
                    c: base as f32 + i as f32 - k * start as f32,
                    k,
                    after,
                };
                for (a, z) in parts {
                    let mut c = b.clone();
                    let (from, to) = ((a + d.min(0)).max(0) as u32, ((z + d.max(0)) as u32).min(len));
                    c.rect = if horizontal {
                        [r[0], r[1] + from, r[2], r[1] + to]
                    } else {
                        [r[0] + from, r[1], r[0] + to, r[3]]
                    };
                    if d != 0 {
                        c.lims.push(line(a, true));
                        c.lims.push(line(z - 1, false));
                    }
                    cut(g, bg, &c, rtl, depth + 1, out);
                }
                return;
            }
        }
    }
    out.push(if b.lims.is_empty() { r } else { b.bounds(g, bg) });
}

/// Indices of `boxes` in reading order.
pub fn reading_order(boxes: &[Box4], panels: &[Box4], rtl: bool) -> Vec<usize> {
    let overlap = |a: &Box4, b: &Box4| (a[2].min(b[2]) - a[0].max(b[0])).max(0.0) * (a[3].min(b[3]) - a[1].max(b[1])).max(0.0);
    let mut keyed: Vec<(usize, f32, usize)> = boxes
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let (cx, cy) = ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0);
            let dist = |p: &Box4| (cx - cx.clamp(p[0], p[2])).hypot(cy - cy.clamp(p[1], p[3]));
            let k = (0..panels.len())
                .max_by(|&m, &n| {
                    let (m, n) = (&panels[m], &panels[n]);
                    overlap(b, m).total_cmp(&overlap(b, n)).then(dist(n).total_cmp(&dist(m)))
                })
                .unwrap_or(0);
            // Within a panel, both reading directions start at a top corner.
            let score = panels.get(k).map_or(cy, |p| {
                let x = (cx - p[0]) / (p[2] - p[0]).max(1.0);
                let y = (cy - p[1]) / (p[3] - p[1]).max(1.0);
                y + if rtl { 1.0 - x } else { x }
            });
            (k, score, i)
        })
        .collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
    keyed.into_iter().map(|k| k.2).collect()
}

#[cfg(test)]
mod tests {
    use image::Rgb;

    use super::*;

    fn page(panels: &[[u32; 4]]) -> RgbImage {
        let mut p = RgbImage::from_pixel(1000, 1400, Rgb([255; 3]));
        for b in panels {
            for y in b[1]..b[3] {
                for x in b[0]..b[2] {
                    p.put_pixel(x, y, Rgb([120; 3]));
                }
            }
        }
        p
    }

    #[test]
    fn right_panel_is_read_fully_before_the_left_one() {
        let p = page(&[[40, 40, 480, 680], [520, 40, 960, 680], [40, 720, 960, 1360]]);
        let boxes: Vec<Box4> = vec![
            [60., 60., 160., 200.],   // left panel, top
            [800., 60., 900., 200.],  // right panel, top
            [560., 500., 660., 640.], // right panel, bottom
            [100., 800., 200., 900.], // wide panel, left
            [800., 800., 900., 900.], // wide panel, right
        ];
        let rtl = panels(&p, true);
        assert_eq!(rtl.len(), 3);
        assert_eq!(reading_order(&boxes, &rtl, true), [1, 2, 0, 4, 3]);
        assert_eq!(reading_order(&boxes, &panels(&p, false), false), [0, 1, 2, 3, 4]);
    }

    /// The usual manga layout (as in reading guides): a tall panel on the
    /// right beside two stacked ones, split by a slanted gutter, then a row of
    /// two, then one wide panel. Read 1 to 6.
    #[test]
    fn slanted_gutters_are_followed() {
        let mut p = RgbImage::from_pixel(1000, 1400, Rgb([255; 3]));
        // The gutter between 1 and 2/3 runs from x 470 at the top to 410 at y 760.
        let split = |y: u32| 470.0 - 60.0 * (y as f32 - 40.0) / 720.0;
        for y in 40..760 {
            for x in 40..960 {
                let s = split(y);
                let left = (x as f32) < s - 15.0;
                let right = (x as f32) > s + 15.0;
                // 2 and 3 are split by a gutter that slants too.
                let gap23 = (y as f32 - (380.0 + 0.1 * x as f32)).abs() < 14.0;
                if right || (left && !gap23) {
                    p.put_pixel(x, y, Rgb([120; 3]));
                }
            }
        }
        for b in [[520, 800, 960, 1080], [40, 800, 480, 1080], [40, 1120, 960, 1360]] {
            for y in b[1]..b[3] {
                for x in b[0]..b[2] {
                    p.put_pixel(x, y, Rgb([120; 3]));
                }
            }
        }
        let boxes: Vec<Box4> = vec![
            [100., 120., 200., 250.],   // 2
            [600., 600., 700., 720.],   // 1, low in the panel
            [100., 550., 200., 700.],   // 3
            [100., 1150., 200., 1300.], // 6
            [100., 850., 200., 1000.],  // 5
            [800., 100., 900., 200.],   // 1, top
            [700., 850., 800., 1000.],  // 4
        ];
        let t = std::time::Instant::now();
        let rtl = panels(&p, true);
        assert!(t.elapsed().as_secs_f32() < 5.0, "{:?}", t.elapsed());
        assert_eq!(rtl.len(), 6, "{rtl:?}");
        assert_eq!(reading_order(&boxes, &rtl, true), [5, 1, 0, 2, 6, 4, 3]);
    }

    #[test]
    fn a_page_without_gutters_is_one_panel() {
        let p = page(&[[0, 0, 1000, 1400]]);
        assert_eq!(panels(&p, true).len(), 1);
    }
}
