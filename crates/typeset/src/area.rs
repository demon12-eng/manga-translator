use image::{Rgb, RgbImage};

/// Where text may go: one horizontal span per pixel row.
#[derive(Debug, Clone)]
pub struct Area {
    y0: i32,
    rows: Vec<Option<(f32, f32)>>,
    pub cx: f32,
    pub cy: f32,
}

impl Area {
    fn new(y0: i32, rows: Vec<Option<(f32, f32)>>) -> Self {
        let used: Vec<(usize, (f32, f32))> =
            rows.iter().enumerate().filter_map(|(i, r)| r.map(|r| (i, r))).collect();
        let (first, last) = (used.first().map_or(0, |u| u.0), used.last().map_or(0, |u| u.0));
        // The middle half decides the centre, so a bubble's tail does not.
        let mid = &used[used.len() / 4..(used.len() * 3 / 4).max(used.len() / 4)];
        let mid = if mid.is_empty() { &used[..] } else { mid };
        let cx = mid.iter().map(|(_, r)| (r.0 + r.1) / 2.0).sum::<f32>() / mid.len().max(1) as f32;
        Self { y0, rows, cx, cy: y0 as f32 + (first + last + 1) as f32 / 2.0 }
    }

    /// x, y, width, height.
    pub fn rect(b: [f32; 4]) -> Self {
        Self::new(b[1].round() as i32, vec![Some((b[0], b[0] + b[2])); b[3].round().max(0.0) as usize])
    }

    pub fn ellipse(b: [f32; 4]) -> Self {
        let (cx, rx, ry) = (b[0] + b[2] / 2.0, b[2] / 2.0, b[3] / 2.0);
        let rows = (0..b[3].round().max(0.0) as usize)
            .map(|i| {
                let t = (i as f32 + 0.5 - ry) / ry;
                let h = rx * (1.0 - t * t).max(0.0).sqrt();
                (h > 1.0).then_some((cx - h, cx + h))
            })
            .collect();
        Self::new(b[1].round() as i32, rows)
    }

    /// The inside of a bubble, found by spreading from the middle of `seed`
    /// over background-coloured pixels within `bounds`. `None` if the shape
    /// is not a closed bubble. Boxes are x0, y0, x1, y1.
    pub fn bubble(page: &RgbImage, seed: [u32; 4], bounds: [u32; 4], bg: Rgb<u8>) -> Option<Self> {
        let (w, h) = ((bounds[2] - bounds[0]) as usize, (bounds[3] - bounds[1]) as usize);
        if w < 8 || h < 8 {
            return None;
        }
        let open = |i: usize| {
            let p = page.get_pixel(bounds[0] + (i % w) as u32, bounds[1] + (i / w) as u32);
            (0..3).all(|c| p[c].abs_diff(bg[c]) < 48)
        };
        let sx = ((seed[0] + seed[2]) / 2).clamp(bounds[0], bounds[2] - 1) - bounds[0];
        let sy = ((seed[1] + seed[3]) / 2).clamp(bounds[1], bounds[3] - 1) - bounds[1];
        let start = sy as usize * w + sx as usize;
        if !open(start) {
            return None;
        }
        let mut seen = vec![false; w * h];
        let mut stack = vec![start];
        seen[start] = true;
        let (mut count, mut rim) = (0usize, 0usize);
        while let Some(i) = stack.pop() {
            count += 1;
            let (x, y) = (i % w, i / w);
            if x == 0 || y == 0 || x + 1 == w || y + 1 == h {
                rim += 1;
            }
            let near =
                [(x > 0).then(|| i - 1), (x + 1 < w).then(|| i + 1), (y > 0).then(|| i - w), (y + 1 < h).then(|| i + w)];
            for j in near.into_iter().flatten() {
                if !seen[j] && open(j) {
                    seen[j] = true;
                    stack.push(j);
                }
            }
        }
        // Too small: hit an obstacle. Along most of the border: leaked out.
        if count * 100 < w * h * 35 || rim * 100 > (w + h) * 2 * 45 {
            return None;
        }
        let rows = (0..h)
            .map(|y| {
                let row = &seen[y * w..(y + 1) * w];
                // The run that crosses the seed column, else the longest one.
                let mut best = (0, 0);
                let mut a = 0;
                while a < w {
                    if !row[a] {
                        a += 1;
                        continue;
                    }
                    let b = a + row[a..].iter().take_while(|v| **v).count();
                    let hit = a <= sx as usize && (sx as usize) < b;
                    if hit || b - a > best.1 - best.0 {
                        best = (a, b);
                    }
                    if hit {
                        break;
                    }
                    a = b;
                }
                (best.1 > best.0)
                    .then_some((best.0 as f32 + bounds[0] as f32, best.1 as f32 + bounds[0] as f32))
            })
            .collect();
        Some(Self::new(bounds[1] as i32, rows))
    }

    /// Shrinks the area on every side.
    pub fn inset(mut self, dx: f32, dy: f32) -> Self {
        let n = self.rows.len();
        let cut = dy.round().max(0.0) as usize;
        let first = self.rows.iter().position(Option::is_some).unwrap_or(0);
        let last = self.rows.iter().rposition(Option::is_some).unwrap_or(0);
        for i in 0..n {
            let edge = i < first + cut || i + cut > last;
            self.rows[i] =
                self.rows[i].filter(|_| !edge).map(|(a, b)| (a + dx, b - dx)).filter(|(a, b)| b - a > 1.0);
        }
        Self::new(self.y0, self.rows)
    }

    /// Keeps only the part inside a box (x0, y0, x1, y1), for bubbles that
    /// hold more than one text region.
    pub fn clip(mut self, b: [f32; 4]) -> Self {
        for (i, r) in self.rows.iter_mut().enumerate() {
            let y = self.y0 as f32 + i as f32;
            *r = r.filter(|_| y >= b[1] && y < b[3]).map(|(l, h)| (l.max(b[0]), h.min(b[2]))).filter(|(l, h)| h > l);
        }
        Self::new(self.y0, self.rows)
    }

    /// x0, y0, x1, y1 around the whole area.
    pub fn bounds(&self) -> [f32; 4] {
        let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for (i, (l, h)) in self.rows.iter().enumerate().filter_map(|(i, r)| r.map(|r| (i, r))) {
            let y = self.y0 as f32 + i as f32;
            b = [b[0].min(l), b[1].min(y), b[2].max(h), b[3].max(y + 1.0)];
        }
        if b[2] < b[0] { [0.0; 4] } else { b }
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        let i = y - self.y0 as f32;
        i >= 0.0 && self.rows.get(i as usize).copied().flatten().is_some_and(|(l, h)| x >= l && x < h)
    }

    /// How much of the smaller of two areas lies in both, 0 to 1.
    pub fn shared(&self, o: &Area) -> f32 {
        let size = |a: &Area| a.rows.iter().flatten().map(|r| r.1 - r.0).sum::<f32>();
        let both: f32 = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| {
                let k = usize::try_from(self.y0 as i64 + i as i64 - o.y0 as i64).ok()?;
                let ((a, b), (c, d)) = ((*r)?, o.rows.get(k).copied().flatten()?);
                Some((b.min(d) - a.max(c)).max(0.0))
            })
            .sum();
        both / size(self).min(size(o)).max(1.0)
    }

    pub fn is_empty(&self) -> bool {
        self.rows.iter().all(Option::is_none)
    }

    pub fn height(&self) -> f32 {
        self.rows.iter().filter(|r| r.is_some()).count() as f32
    }

    pub fn widest(&self) -> f32 {
        self.rows.iter().flatten().map(|r| r.1 - r.0).fold(0.0, f32::max)
    }

    /// Width available to a line centred on `cx` between two heights.
    pub fn room(&self, top: f32, bottom: f32) -> f32 {
        let a = (top - self.y0 as f32).round() as i64;
        let b = ((bottom - self.y0 as f32).round() as i64).max(a + 1);
        if a < 0 || b > self.rows.len() as i64 {
            return 0.0;
        }
        self.rows[a as usize..b as usize]
            .iter()
            .map(|r| r.map_or(0.0, |(l, h)| 2.0 * (self.cx - l).min(h - self.cx)))
            .fold(f32::MAX, f32::min)
            .max(0.0)
    }

    /// A centred box that fits inside the area, for vertical text.
    pub fn inner_rect(&self) -> [f32; 4] {
        let h = self.height();
        (30..=100)
            .step_by(5)
            .map(|p| {
                let hh = h * p as f32 / 100.0;
                let w = self.room(self.cy - hh / 2.0 + 0.5, self.cy + hh / 2.0 - 0.5);
                [self.cx - w / 2.0, self.cy - hh / 2.0, w, hh]
            })
            .max_by(|a, b| (a[2] * a[3]).total_cmp(&(b[2] * b[3])))
            .unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bubble_outline_is_followed() {
        let white = Rgb([255u8; 3]);
        let mut p = RgbImage::from_pixel(200, 200, Rgb([90; 3]));
        for (x, y, px) in p.enumerate_pixels_mut() {
            let (dx, dy) = ((x as f32 - 100.0) / 70.0, (y as f32 - 100.0) / 50.0);
            if dx * dx + dy * dy < 1.0 {
                *px = white;
            }
        }
        let a = Area::bubble(&p, [80, 80, 120, 120], [25, 45, 175, 155], white).expect("closed");
        assert!((a.cx - 100.0).abs() < 1.5 && (a.cy - 100.0).abs() < 1.5);
        assert!((a.room(95.0, 105.0) - 139.0).abs() < 4.0);
        assert!(a.room(55.0, 60.0) < 90.0);
        // Open page: not a bubble.
        let page = RgbImage::from_pixel(200, 200, white);
        assert!(Area::bubble(&page, [80, 80, 120, 120], [25, 45, 175, 155], white).is_none());
    }
}
