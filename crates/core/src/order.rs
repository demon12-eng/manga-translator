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
    cut(&g, bg, [0, 0, w, h], rtl, 0, &mut out);
    out.into_iter().map(|b| b.map(|v| v as f32 / s)).collect()
}

fn cut(g: &GrayImage, bg: u8, b: [u32; 4], rtl: bool, depth: u32, out: &mut Vec<[u32; 4]>) {
    let (w, h) = (b[2] - b[0], b[3] - b[1]);
    if depth < 8 {
        for horizontal in [true, false] {
            let (len, across) = if horizontal { (h, w) } else { (w, h) };
            let empty: Vec<bool> = (0..len)
                .map(|i| {
                    let ink = (0..across)
                        .filter(|&j| {
                            let (x, y) = if horizontal { (b[0] + j, b[1] + i) } else { (b[0] + i, b[1] + j) };
                            g.get_pixel(x, y)[0].abs_diff(bg) > 40
                        })
                        .count();
                    ink * 200 <= across as usize // up to 0.5 % specks
                })
                .collect();
            // Content runs between gutters; slivers are noise.
            let mut parts: Vec<(u32, u32)> = Vec::new();
            let mut i = 0;
            while i < len as usize {
                let n = empty[i..].iter().take_while(|e| **e == empty[i]).count();
                if !empty[i] {
                    match parts.last_mut() {
                        // Gaps under 3 px at this scale are drawing, not gutter.
                        Some(p) if i as u32 - p.1 < 3 => p.1 = (i + n) as u32,
                        _ => parts.push((i as u32, (i + n) as u32)),
                    }
                }
                i += n;
            }
            parts.retain(|p| p.1 - p.0 >= WORK_WIDTH / 25);
            if parts.len() >= 2 {
                if !horizontal && rtl {
                    parts.reverse();
                }
                for (a, z) in parts {
                    let c = if horizontal {
                        [b[0], b[1] + a, b[2], b[1] + z]
                    } else {
                        [b[0] + a, b[1], b[0] + z, b[3]]
                    };
                    cut(g, bg, c, rtl, depth + 1, out);
                }
                return;
            }
        }
    }
    out.push(b);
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

    #[test]
    fn a_page_without_gutters_is_one_panel() {
        let p = page(&[[0, 0, 1000, 1400]]);
        assert_eq!(panels(&p, true).len(), 1);
    }
}
