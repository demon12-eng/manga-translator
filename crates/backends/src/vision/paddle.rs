//! PaddleOCR text-line readers (PP-OCRv5 and v6, ONNX), for comics that are
//! not in Japanese: Chinese, English, Korean, Latin- and Cyrillic-script
//! languages. A reader takes one line of text, so a block is first cut into
//! lines at the gaps between them.

use std::path::Path;

use image::{imageops, GrayImage, RgbImage};

use super::{ocr::Reading, resize_rgb};
use crate::{
    onnx::{Device, OnnxModel, Tensor, VisionModel},
    BackendError, Result,
};

const HEIGHT: u32 = 48;
const MAX_WIDTH: u32 = 3200;

pub struct PaddleRec {
    model: OnnxModel,
    /// Class 0 is the CTC blank; class `i` is `dict[i - 1]`.
    dict: Vec<String>,
}

/// How a block of text is laid out, which decides how it is cut into lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Script {
    /// Words separated by spaces, always horizontal.
    Spaced,
    /// Chinese: no spaces, horizontal or vertical.
    Cjk,
    /// Korean: spaces between words, horizontal or vertical.
    Hangul,
}

impl PaddleRec {
    /// `dir` holds `inference.onnx` and `inference.yml` (its character list).
    pub fn load(dir: &Path, device: Device) -> Result<Self> {
        let yml = std::fs::read_to_string(dir.join("inference.yml"))?;
        let dict = character_dict(&yml);
        if dict.len() < 50 {
            return Err(BackendError::Other("the OCR character list in inference.yml is missing or too short".into()));
        }
        Ok(Self { model: OnnxModel::open(dir.join("inference.onnx"), device)?, dict })
    }

    /// Reads one line, left to right.
    pub fn read_line(&self, line: &RgbImage) -> Result<Reading> {
        let (w, h) = line.dimensions();
        if w == 0 || h == 0 {
            return Ok(Reading { text: String::new(), confidence: 0.0 });
        }
        let nw = ((w as f32 * HEIGHT as f32 / h as f32).ceil() as u32).clamp(16, MAX_WIDTH);
        let img = resize_rgb(line, nw, HEIGHT);
        // Paddle's readers take BGR, scaled to -1..1.
        let n = (nw * HEIGHT) as usize;
        let mut x = vec![0f32; n * 3];
        for (k, p) in img.as_raw().chunks_exact(3).enumerate() {
            for c in 0..3 {
                x[c * n + k] = p[2 - c] as f32 / 127.5 - 1.0;
            }
        }
        let out = self.model.infer(vec![("x", Tensor::F32(vec![1, 3, HEIGHT as usize, nw as usize], x))])?;
        let (shape, probs) = out.into_iter().next().ok_or_else(|| BackendError::Other("the OCR model returned nothing".into()))?.f32()?;
        let classes = *shape.last().unwrap_or(&0);
        if classes < 2 || probs.len() % classes != 0 {
            return Err(BackendError::Other(format!("unexpected OCR output shape {shape:?}")));
        }
        Ok(self.decode(&probs, classes))
    }

    /// Greedy CTC decoding: the best class at each step, repeats and blanks
    /// dropped. Models trained with a space class have one more class than
    /// their list has characters.
    fn decode(&self, probs: &[f32], classes: usize) -> Reading {
        let space = classes == self.dict.len() + 2;
        let mut text = String::new();
        let (mut sum, mut n, mut prev) = (0f32, 0usize, 0usize);
        for step in probs.chunks_exact(classes) {
            let soft = softmax_if_needed(step);
            let (best, p) = soft.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).map(|(i, p)| (i, *p)).unwrap_or((0, 0.0));
            if best != 0 && best != prev {
                match self.dict.get(best - 1) {
                    Some(c) => text.push_str(c),
                    None if space && best == self.dict.len() + 1 => text.push(' '),
                    None => {}
                }
                sum += p;
                n += 1;
            }
            prev = best;
        }
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        Reading { text, confidence: if n == 0 { 0.0 } else { sum / n as f32 } }
    }

    /// Reads a block of one or more lines and joins them in reading order.
    pub fn read_block(&self, crop: &RgbImage, script: Script) -> Result<Reading> {
        let (lines, vertical) = text_lines(crop, script);
        let mut parts = Vec::new();
        let mut conf = 1f32;
        for (x, y, w, h) in lines {
            let mut line = imageops::crop_imm(crop, x, y, w, h).to_image();
            if vertical {
                // A column turned on its side reads top to bottom as left to right.
                line = imageops::rotate270(&line);
            }
            let r = self.read_line(&margin(&line))?;
            if !r.text.trim().is_empty() {
                conf = conf.min(r.confidence);
                parts.push(r.text);
            }
        }
        if parts.is_empty() {
            return Ok(Reading { text: String::new(), confidence: 0.0 });
        }
        Ok(Reading { text: join_lines(&parts, script), confidence: conf })
    }
}

/// Adds a border of the background colour around a line: the readers
/// were trained on lines with some room above and below, and taking that
/// room from the page would bring in pieces of the lines beside it.
fn margin(line: &RgbImage) -> RgbImage {
    let (w, h) = line.dimensions();
    let m = (h / 5).max(2);
    let mut corners: Vec<image::Rgb<u8>> = [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)].iter().map(|&(x, y)| *line.get_pixel(x, y)).collect();
    corners.sort_by_key(|p| p.0.iter().map(|v| *v as u32).sum::<u32>());
    let bg = corners[2];
    let mut out = RgbImage::from_pixel(w + 2 * m, h + 2 * m, bg);
    imageops::replace(&mut out, line, m as i64, m as i64);
    out
}

fn softmax_if_needed(v: &[f32]) -> Vec<f32> {
    if v.iter().all(|p| (0.0..=1.0).contains(p)) {
        return v.to_vec();
    }
    let max = v.iter().copied().fold(f32::MIN, f32::max);
    let e: Vec<f32> = v.iter().map(|x| (x - max).exp()).collect();
    let s: f32 = e.iter().sum();
    e.into_iter().map(|x| x / s).collect()
}

/// Reads `PostProcess.character_dict` from a Paddle `inference.yml`: one
/// entry per `  - ` line, plain or quoted.
pub fn character_dict(yml: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut inside = false;
    for line in yml.lines() {
        if !inside {
            inside = line.trim_start().starts_with("character_dict:");
            continue;
        }
        let Some(v) = line.strip_prefix("  - ").or_else(|| (line == "  -").then_some("")) else { break };
        out.push(unquote(v));
    }
    out
}

fn unquote(v: &str) -> String {
    if v.len() >= 2 && v.starts_with('\'') && v.ends_with('\'') {
        return v[1..v.len() - 1].replace("''", "'");
    }
    if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
        let mut out = String::new();
        let mut it = v[1..v.len() - 1].chars();
        while let Some(c) = it.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match it.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('u') => {
                    let hex: String = it.by_ref().take(4).collect();
                    out.extend(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32));
                }
                Some(o) => out.push(o),
                None => {}
            }
        }
        return out;
    }
    v.to_string()
}

/// Joins lines read from one block. A word broken with a hyphen at the end
/// of a line is joined again.
pub fn join_lines(parts: &[String], script: Script) -> String {
    let mut out = String::new();
    for p in parts {
        let p = p.trim();
        if out.is_empty() {
            out.push_str(p);
        } else if script == Script::Cjk {
            out.push_str(p);
        } else if out.ends_with('-') && !out.ends_with("--") && p.starts_with(|c: char| c.is_lowercase()) {
            out.pop();
            out.push_str(p);
        } else {
            out.push(' ');
            out.push_str(p);
        }
    }
    out
}

/// The lines of a block as `(x, y, w, h)` in reading order, and whether
/// they are vertical columns (read right to left).
pub fn text_lines(crop: &RgbImage, script: Script) -> (Vec<(u32, u32, u32, u32)>, bool) {
    let ink = ink_map(crop);
    let (w, h) = ink.dimensions();
    let (row_p, col_p) = (profile(&ink, false), profile(&ink, true));
    let rows = bands(&row_p, w);
    let cols = bands(&col_p, h);
    // Spaced scripts are always horizontal. In Chinese and Korean the gaps
    // between lines (or columns) are wider than those between letters, so
    // the axis with the wider gaps is the one lines are separated along;
    // with no gaps either way, a tall block is vertical.
    let (row_gap, col_gap) = (typical_gap(&row_p, w), typical_gap(&col_p, h));
    let vertical = script != Script::Spaced
        && match (row_gap, col_gap) {
            (0, 0) => h > w * 3 / 2,
            (r, c) => c * 5 > r * 6,
        };
    if vertical {
        let mut v: Vec<_> = widen(&cols, w).into_iter().map(|(a, b)| (a, 0, b - a, h)).collect();
        v.reverse();
        (if v.is_empty() { vec![(0, 0, w, h)] } else { v }, true)
    } else {
        let v: Vec<_> = widen(&rows, h).into_iter().map(|(a, b)| (0, a, w, b - a)).collect();
        (if v.is_empty() { vec![(0, 0, w, h)] } else { v }, false)
    }
}

/// Dark-on-light or light-on-dark lettering as `true` pixels.
fn ink_map(crop: &RgbImage) -> GrayImage {
    let g = imageops::grayscale(crop);
    let mean = g.pixels().map(|p| p[0] as u64).sum::<u64>() / (g.len().max(1) as u64);
    let light_text = mean < 110;
    GrayImage::from_fn(g.width(), g.height(), |x, y| {
        let v = g.get_pixel(x, y)[0];
        image::Luma([u8::from(if light_text { v > 160 } else { v < 100 })])
    })
}

/// Ink per row (or per column).
fn profile(ink: &GrayImage, columns: bool) -> Vec<u32> {
    let (w, h) = ink.dimensions();
    let n = if columns { w } else { h };
    (0..n)
        .map(|i| {
            if columns {
                (0..h).map(|y| ink.get_pixel(i, y)[0] as u32).sum()
            } else {
                (0..w).map(|x| ink.get_pixel(x, i)[0] as u32).sum()
            }
        })
        .collect()
}

/// The median length of the empty runs between the first and last ink.
fn typical_gap(profile: &[u32], across: u32) -> u32 {
    let on = (across / 100).max(1);
    let (Some(first), Some(last)) = (profile.iter().position(|v| *v >= on), profile.iter().rposition(|v| *v >= on)) else {
        return 0;
    };
    let mut gaps = Vec::new();
    let mut run = 0;
    for &v in &profile[first..=last] {
        if v >= on {
            if run > 0 {
                gaps.push(run);
            }
            run = 0;
        } else {
            run += 1;
        }
    }
    gaps.sort_unstable();
    gaps.get(gaps.len() / 2).copied().unwrap_or(0)
}

/// Runs of inked rows (or columns), in order. A row with only a trace of
/// ink compared with a full line (an accent, a dot, a descender touching
/// the next line) does not join two lines. A band much taller than the
/// others is two lines that touch, and is cut at its thinnest row.
fn bands(profile: &[u32], across: u32) -> Vec<(u32, u32)> {
    let mut full: Vec<u32> = profile.iter().copied().filter(|v| *v > 0).collect();
    full.sort_unstable();
    let peak = full.get(full.len() * 9 / 10).copied().unwrap_or(0);
    let on = (across / 100).max(1).max(peak / 8);
    let mut runs: Vec<(u32, u32)> = Vec::new();
    let mut start = None;
    for (i, &v) in profile.iter().chain(std::iter::once(&0)).enumerate() {
        match (v >= on, start) {
            (true, None) => start = Some(i as u32),
            (false, Some(s)) => {
                runs.push((s, i as u32));
                start = None;
            }
            _ => {}
        }
    }
    let median = |r: &[(u32, u32)]| {
        let mut s: Vec<u32> = r.iter().map(|(a, b)| b - a).collect();
        s.sort_unstable();
        s.get(s.len() / 2).copied().unwrap_or(0)
    };
    let typical = median(&runs);
    let mut merged: Vec<(u32, u32)> = Vec::new();
    for r in runs {
        match merged.last_mut() {
            Some(last) if r.0 - last.1 <= (typical / 10).max(1) => last.1 = r.1,
            _ => merged.push(r),
        }
    }
    let min = (typical / 4).max(3);
    let mut out: Vec<(u32, u32)> = merged.into_iter().filter(|(a, b)| b - a >= min).collect();
    // Touching lines.
    let line = median(&out);
    let mut i = 0;
    while i < out.len() {
        let (a, b) = out[i];
        if out.len() > 1 && line > 0 && (b - a) * 10 > line * 17 {
            let (lo, hi) = (a + (b - a) * 3 / 10, b - (b - a) * 3 / 10);
            if let Some(cut) = (lo..hi).min_by_key(|y| profile[*y as usize]) {
                out.splice(i..=i, [(a, cut), (cut, b)]);
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Widens each band halfway into the gaps beside it (at most a quarter of
/// its size), so accents and descenders read with their line.
fn widen(bands: &[(u32, u32)], max: u32) -> Vec<(u32, u32)> {
    bands
        .iter()
        .enumerate()
        .map(|(i, &(a, b))| {
            let reach = ((b - a) / 4).max(2);
            let before = if i == 0 { a } else { (a - bands[i - 1].1) / 2 };
            let after = if i + 1 == bands.len() { max - b } else { (bands[i + 1].0 - b) / 2 };
            (a - before.min(reach), b + after.min(reach))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_character_list_is_read_from_the_yaml() {
        let yml = "Global:\n  model_name: x\nPostProcess:\n  name: CTCLabelDecode\n  character_dict:\n  - '0'\n  - A\n  - ''''\n  - \\\n  - \"\\u00e9\"\n  - 한\n";
        assert_eq!(character_dict(yml), ["0", "A", "'", "\\", "é", "한"]);
    }

    #[test]
    fn hyphenated_words_are_joined_across_lines() {
        let p = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(join_lines(&p(&["I can't be-", "lieve it!"]), Script::Spaced), "I can't believe it!");
        assert_eq!(join_lines(&p(&["WAIT -", "NO!"]), Script::Spaced), "WAIT - NO!");
        assert_eq!(join_lines(&p(&["你好", "世界"]), Script::Cjk), "你好世界");
    }

    fn block(lines: &[(u32, u32)], vertical: bool, size: (u32, u32)) -> RgbImage {
        let mut i = RgbImage::from_pixel(size.0, size.1, image::Rgb([255; 3]));
        for &(a, b) in lines {
            for t in a..b {
                for u in 10..(if vertical { size.1 } else { size.0 } - 10) {
                    let (x, y) = if vertical { (t, u) } else { (u, t) };
                    if (u / 3) % 2 == 0 {
                        i.put_pixel(x, y, image::Rgb([0; 3]));
                    }
                }
            }
        }
        i
    }

    #[test]
    fn blocks_are_cut_into_lines_in_reading_order() {
        let h = block(&[(10, 30), (40, 60), (70, 90)], false, (200, 100));
        let (lines, vertical) = text_lines(&h, Script::Spaced);
        assert!(!vertical);
        assert_eq!(lines.len(), 3);
        assert!(lines.windows(2).all(|w| w[0].1 < w[1].1));

        // Chinese columns read right to left.
        let v = block(&[(10, 30), (40, 60)], true, (70, 200));
        let (cols, vertical) = text_lines(&v, Script::Cjk);
        assert!(vertical);
        assert_eq!(cols.len(), 2);
        assert!(cols[0].0 > cols[1].0);

        // The same columns in an English block are taken as one line.
        assert!(!text_lines(&v, Script::Spaced).1);
    }
}
