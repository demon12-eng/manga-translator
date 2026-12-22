//! Reads scanned or photographed book pages into chapters of paragraphs.
//!
//! A page is cut into lines by where its ink is: columns for vertical
//! Chinese and Japanese, rows otherwise. The running header and footer are
//! dropped, and so is furigana beside a column. Each line is read with the
//! profile's text reader, and lines are joined into paragraphs: a line that
//! is indented, starts with an opening quote, or follows a line that stopped
//! short begins a new one. Colour or dark pages are kept as pictures, and a
//! picture after some text starts a new chapter.

use std::path::{Path, PathBuf};

use anyhow::Result;
use image::{imageops, GrayImage, Rgb, RgbImage};
use mt_backends::vision::paddle::Script;
use serde::{Deserialize, Serialize};

use super::{
    read::{Book, Chapter},
    Kind,
};
use crate::{stages::Reader, util};

/// Raised when the layout or the reading changes, so cached pages are read again.
const VERSION: u32 = 6;
/// manga-ocr reads best in pieces of about this many characters.
const CHUNK: f32 = 6.0;
/// Characters that open a quote or an aside, and so start a paragraph.
const OPENERS: &[char] = &['「', '『', '（', '(', '〈', '《', '【', '〔', '［', '“', '"', '‘', '—', '―', '〝'];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PageKind {
    Text,
    Picture,
    Blank,
}

/// One line of a page, in page pixels. `start`..`end` runs along the line
/// (down a column, or across a row); `across` is where the line sits the
/// other way (a column's right edge, a row's top); `size` is its thickness.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub start: u32,
    pub end: u32,
    pub across: u32,
    pub size: u32,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageText {
    pub kind: PageKind,
    pub vertical: bool,
    pub lines: Vec<Line>,
}

/// Where a line is on the page.
#[derive(Debug, Clone, Copy, PartialEq)]
struct LineBox {
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
}

#[derive(Debug, Clone, PartialEq)]
struct Layout {
    kind: PageKind,
    vertical: bool,
    lines: Vec<LineBox>,
}

/// Runs of `true` as (start, end) with end exclusive. Gaps shorter than
/// `join` are bridged.
fn runs(v: &[bool], join: usize) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = vec![];
    let mut i = 0;
    while i < v.len() {
        if !v[i] {
            i += 1;
            continue;
        }
        let s = i;
        while i < v.len() && v[i] {
            i += 1;
        }
        match out.last_mut() {
            Some(l) if s - l.1 < join => l.1 = i,
            _ => out.push((s, i)),
        }
    }
    out
}

fn median(mut v: Vec<u32>) -> u32 {
    if v.is_empty() {
        return 0;
    }
    v.sort_unstable();
    v[v.len() / 2]
}

/// Otsu's threshold between ink and paper, kept to a sensible range.
fn threshold(g: &GrayImage) -> u8 {
    let mut hist = [0u64; 256];
    for p in g.pixels() {
        hist[p[0] as usize] += 1;
    }
    let total: u64 = hist.iter().sum();
    let sum: f64 = hist.iter().enumerate().map(|(i, &n)| i as f64 * n as f64).sum();
    let (mut wb, mut sb, mut best, mut t) = (0f64, 0f64, 0f64, 128u8);
    for (i, &n) in hist.iter().enumerate() {
        wb += n as f64;
        if wb == 0.0 {
            continue;
        }
        let wf = total as f64 - wb;
        if wf == 0.0 {
            break;
        }
        sb += i as f64 * n as f64;
        let (mb, mf) = (sb / wb, (sum - sb) / wf);
        let between = wb * wf * (mb - mf) * (mb - mf);
        if between > best {
            best = between;
            t = i as u8;
        }
    }
    t.clamp(80, 200)
}

/// Pages of colour or mostly dark are pictures; pages with almost no ink are blank.
fn first_look(page: &RgbImage, ink: u8) -> Option<PageKind> {
    let (w, h) = page.dimensions();
    let (mut n, mut colour, mut dark, mut inked) = (0u32, 0u32, 0u32, 0u32);
    for y in (0..h).step_by(3) {
        for x in (0..w).step_by(3) {
            let Rgb([r, g, b]) = *page.get_pixel(x, y);
            let (hi, lo) = (r.max(g).max(b), r.min(g).min(b));
            n += 1;
            colour += (hi - lo > 60) as u32;
            let l = ((r as u32 * 3 + g as u32 * 6 + b as u32) / 10) as u8;
            dark += (l < 100) as u32;
            inked += (l < ink) as u32;
        }
    }
    let f = |c: u32| c as f32 / n.max(1) as f32;
    if f(colour) > 0.04 || f(dark) > 0.3 {
        Some(PageKind::Picture)
    } else if f(inked) < 0.0015 {
        Some(PageKind::Blank)
    } else {
        None
    }
}

/// Cuts a page into lines. `vertical_ok` is false for scripts never set in columns.
fn layout(page: &RgbImage, vertical_ok: bool) -> Layout {
    let mut g = imageops::grayscale(page);
    let t = threshold(&g);
    let none = |kind| Layout { kind, vertical: false, lines: vec![] };
    if let Some(k) = first_look(page, t) {
        return none(k);
    }
    let (w, h) = g.dimensions();
    let is_ink = |g: &GrayImage, x: u32, y: u32| g.get_pixel(x, y)[0] < t;

    // The running header and footer are thin bands apart from the body.
    let rows: Vec<bool> = (0..h).map(|y| (0..w).filter(|&x| is_ink(&g, x, y)).count() > 2).collect();
    let bands = runs(&rows, (h / 150).max(2) as usize);
    let thin = |b: &(usize, usize)| b.1 - b.0 < h as usize / 25;
    let mut body: Vec<(usize, usize)> = bands.clone();
    if body.len() > 1 && thin(&body[0]) {
        body.remove(0);
    }
    if body.len() > 1 && thin(body.last().unwrap()) {
        body.pop();
    }
    let (Some(first), Some(last)) = (body.first(), body.last()) else { return none(PageKind::Blank) };
    let (top, bottom) = (first.0 as u32, last.1 as u32);
    for y in (0..top).chain(bottom..h) {
        for x in 0..w {
            g.put_pixel(x, y, image::Luma([255]));
        }
    }

    // Columns if the body breaks into more and wider-spaced runs left to
    // right than top to bottom: the gaps between lines are wider than those
    // between characters, which rarely line up across lines anyway.
    let spread = |v: Vec<bool>| {
        let r = runs(&v, 3);
        let gaps = median(r.windows(2).map(|p| (p[1].0 - p[0].1) as u32).collect());
        r.len() as u32 * gaps
    };
    let xs = spread((0..w).map(|x| (top..bottom).filter(|&y| is_ink(&g, x, y)).count() > 1).collect());
    let ys = spread((top..bottom).map(|y| (0..w).filter(|&x| is_ink(&g, x, y)).count() > 1).collect());
    let vertical = vertical_ok && xs > ys;

    // Work on columns: a page of rows is turned so its rows become columns.
    let work = if vertical { g } else { transpose(&g) };
    let boxes = columns(&work, t);
    let lines: Vec<LineBox> = if vertical {
        boxes.into_iter().rev().collect()
    } else {
        boxes.into_iter().map(|b| LineBox { x0: b.y0, y0: b.x0, x1: b.y1, y1: b.x1 }).collect()
    };
    let (ww, wh) = if vertical { (w, h) } else { (h, w) };
    // Text lines are thin and alike; a drawing breaks into a few wide, uneven runs.
    let sizes: Vec<u32> = lines.iter().map(|b| if vertical { b.x1 - b.x0 } else { b.y1 - b.y0 }).collect();
    let m = median(sizes.clone());
    let alike = sizes.iter().filter(|&&s| s * 10 >= m * 7 && s * 10 <= m * 14).count();
    if lines.is_empty() {
        return none(PageKind::Blank);
    }
    if m > ww.max(wh) / 12 || (lines.len() >= 3 && alike * 10 < lines.len() * 6) {
        return none(PageKind::Picture);
    }
    Layout { kind: PageKind::Text, vertical, lines }
}

fn transpose(g: &GrayImage) -> GrayImage {
    GrayImage::from_fn(g.height(), g.width(), |x, y| *g.get_pixel(y, x))
}

/// Columns of text, left to right, with furigana left out.
fn columns(g: &GrayImage, t: u8) -> Vec<LineBox> {
    let (w, h) = g.dimensions();
    let ink_in = |x: u32| (0..h).filter(|&y| g.get_pixel(x, y)[0] < t).count();
    let dens: Vec<usize> = (0..w).map(ink_in).collect();
    let inked: Vec<bool> = dens.iter().map(|&d| d > 1).collect();
    let rs = runs(&inked, 3);
    if rs.is_empty() {
        return vec![];
    }
    let mut widths: Vec<u32> = rs.iter().map(|r| (r.1 - r.0) as u32).collect();
    widths.sort_unstable();
    let p90 = widths[widths.len() * 9 / 10];
    let cw = median(widths.into_iter().filter(|&v| v * 2 >= p90).collect()).max(4) as usize;
    // Again, bridging gaps inside a character (the two strokes of い), so a
    // short column of such characters is not taken for furigana.
    let rs = runs(&inked, (cw / 4).max(3));
    let mut out = vec![];
    for (a, b) in rs {
        let rw = b - a;
        if rw * 100 < cw * 55 {
            continue; // furigana or a speck
        }
        let (mut x0, mut x1) = (a, b);
        if rw * 100 > cw * 135 {
            // Furigana stuck to a column: keep the densest strip one character wide.
            let sums: Vec<usize> = (0..=rw - cw).map(|s| dens[a + s..a + s + cw].iter().sum()).collect();
            let (s, best) = sums.iter().enumerate().max_by_key(|(_, v)| **v).map(|(i, v)| (i, *v)).unwrap();
            let rest: usize = dens[a..b].iter().sum::<usize>() - best;
            let rest_w = rw - cw;
            if rest * cw * 100 < best * rest_w * 35 {
                (x0, x1) = (a + s, a + s + cw);
            }
        }
        let ys: Vec<bool> = (0..h).map(|y| (x0..x1).any(|x| g.get_pixel(x as u32, y)[0] < t)).collect();
        let yr = runs(&ys, cw * 2);
        let (Some(f), Some(l)) = (yr.first(), yr.last()) else { continue };
        out.push(LineBox { x0: x0 as u32, y0: f.0 as u32, x1: x1 as u32, y1: l.1 as u32 });
    }
    out
}

fn framed(img: &RgbImage, pad: u32) -> RgbImage {
    let mut out = RgbImage::from_pixel(img.width() + 2 * pad, img.height() + 2 * pad, Rgb([255, 255, 255]));
    imageops::replace(&mut out, img, pad as i64, pad as i64);
    out
}

/// Where to cut a line of type into pieces of about [`CHUNK`] characters,
/// as offsets into `profile` (ink across the line at each step along it).
/// Cuts go in blank gaps. Type sits on a grid, so the grid is fitted to the
/// gaps first, and gaps off it (inside a character, between the two
/// strokes of こ) are passed over where one on it is near.
fn grid_cuts(profile: &[f32], size: f32) -> Vec<u32> {
    let n = profile.len();
    if (n as f32) < size * (CHUNK + 2.0) {
        return vec![];
    }
    let gaps: Vec<f32> = runs(&profile.iter().map(|&v| v == 0.0).collect::<Vec<_>>(), 0)
        .into_iter()
        .filter(|r| r.1 - r.0 >= 3)
        .map(|r| (r.0 + r.1) as f32 / 2.0)
        .collect();
    if gaps.is_empty() {
        return vec![];
    }
    let off = |g: f32, pitch: f32, phase: f32| {
        let d = (g - phase).rem_euclid(pitch);
        d.min(pitch - d)
    };
    let mut grid = (size, 0f32, f32::MIN);
    let mut pitch = size * 0.85;
    while pitch <= size * 1.3 {
        let mut phase = 0f32;
        while phase < pitch {
            let score: f32 = gaps.iter().map(|&g| (1.0 - off(g, pitch, phase) / (pitch * 0.15)).max(0.0)).sum();
            if score > grid.2 {
                grid = (pitch, phase, score);
            }
            phase += 0.5;
        }
        pitch += 0.1;
    }
    let (pitch, phase, _) = grid;
    let on_grid: Vec<f32> = gaps.iter().copied().filter(|&g| off(g, pitch, phase) < pitch * 0.2).collect();
    let nearest = |list: &[f32], target: f32, after: f32, within: f32| {
        list.iter()
            .copied()
            .filter(|&g| g > after && (g - target).abs() < within)
            .min_by(|x, y| (x - target).abs().total_cmp(&(y - target).abs()))
    };
    let mut out = vec![];
    let mut prev = 0f32;
    loop {
        let target = prev + CHUNK * pitch;
        if target > n as f32 - pitch * 2.0 {
            break;
        }
        let after = prev + pitch;
        let Some(at) = nearest(&on_grid, target, after, pitch * 2.0).or_else(|| nearest(&gaps, target, after, pitch * 2.0)) else {
            break;
        };
        if at > n as f32 - pitch {
            break;
        }
        out.push(at as u32);
        prev = at;
    }
    out
}

/// Reads pages with the profile's text reader, keeping what it read so a
/// stopped import picks up where it left off.
pub struct Scanner<'a> {
    pub reader: &'a Reader,
    /// The reader's model, part of the cache key.
    pub model: String,
    pub cache: PathBuf,
}

impl Scanner<'_> {
    fn cache_file(&self, bytes: &[u8]) -> PathBuf {
        let model: String = self.model.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
        self.cache.join(format!("{}-{model}-v{VERSION}.json", &util::sha256(bytes)[..24]))
    }

    pub fn page(&self, bytes: &[u8]) -> Result<PageText> {
        let file = self.cache_file(bytes);
        if let Some(p) = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
            return Ok(p);
        }
        let (img, _) = util::decode(bytes)?;
        let vertical_ok = match self.reader {
            Reader::Manga(_) => true,
            Reader::Paddle(_, s) => *s != Script::Spaced,
        };
        let l = layout(&img, vertical_ok);
        let mut lines = vec![];
        for b in &l.lines {
            let text = self.read_line(&img, b, l.vertical)?;
            if text.trim().is_empty() {
                continue;
            }
            let (start, end, across, size) =
                if l.vertical { (b.y0, b.y1, b.x1, b.x1 - b.x0) } else { (b.x0, b.x1, b.y0, b.y1 - b.y0) };
            lines.push(Line { start, end, across, size, text });
        }
        let kind = if l.kind == PageKind::Text && lines.is_empty() { PageKind::Blank } else { l.kind };
        let p = PageText { kind, vertical: l.vertical, lines };
        if std::fs::create_dir_all(&self.cache).is_ok() {
            let _ = util::write_atomic(&file, &serde_json::to_vec(&p)?);
        }
        Ok(p)
    }

    fn read_line(&self, img: &RgbImage, b: &LineBox, vertical: bool) -> Result<String> {
        let (w, h) = img.dimensions();
        let crop = |x0: u32, y0: u32, x1: u32, y1: u32| {
            let (x0, y0) = (x0.min(w - 1), y0.min(h - 1));
            imageops::crop_imm(img, x0, y0, x1.min(w).saturating_sub(x0).max(1), y1.min(h).saturating_sub(y0).max(1)).to_image()
        };
        match self.reader {
            Reader::Manga(m) => {
                // In pieces cut between characters. Type sits on a grid, so
                // the cuts follow it: a gap inside a character (the two
                // strokes of こ) is not taken for one between characters.
                let size = if vertical { b.x1 - b.x0 } else { b.y1 - b.y0 };
                let (a, z) = if vertical { (b.y0, b.y1) } else { (b.x0, b.x1) };
                let g = imageops::grayscale(img);
                let t = threshold(&g);
                let profile: Vec<f32> = (a..z)
                    .map(|u| {
                        let it = if vertical { b.x0..b.x1 } else { b.y0..b.y1 };
                        it.filter(|&v| {
                            let (x, y) = if vertical { (v, u) } else { (u, v) };
                            g.get_pixel(x, y)[0] < t
                        })
                        .count() as f32
                    })
                    .collect();
                let cuts = grid_cuts(&profile, size as f32).into_iter().map(|c| a + c).collect::<Vec<u32>>();
                let mut cuts: Vec<u32> = std::iter::once(a).chain(cuts).collect();
                cuts.push(z);
                let mut text = String::new();
                for p in cuts.windows(2) {
                    // Exactly the line, framed in white: page edges and
                    // furigana beside it make the reader see characters
                    // that are not there.
                    let piece = if vertical { crop(b.x0, p[0], b.x1, p[1]) } else { crop(p[0], b.y0, p[1], b.y1) };
                    text.push_str(&m.read(&framed(&piece, (size / 4).max(4)))?.text);
                }
                Ok(text)
            }
            Reader::Paddle(m, _) => {
                let mut line = crop(b.x0.saturating_sub(2), b.y0.saturating_sub(2), b.x1 + 2, b.y1 + 2);
                if vertical {
                    line = imageops::rotate270(&line);
                }
                Ok(m.read_line(&framed(&line, (line.height() / 4).max(4)))?.text)
            }
        }
    }
}

/// Joins read pages into chapters of paragraphs.
pub struct Assembler {
    spaced: bool,
    book: Book,
    chapter: Chapter,
    /// Scan page numbers of the current chapter's first and last page.
    pages: (usize, usize),
    para: String,
    /// The last line stopped short of the end, so the next one begins a paragraph.
    short: bool,
    /// Text margins and line size from the last full page: (start, end, size).
    margins: Option<(u32, u32, u32)>,
}

impl Assembler {
    /// `spaced` is true for languages that put spaces between words.
    pub fn new(spaced: bool) -> Self {
        Self {
            spaced,
            book: Book::default(),
            chapter: Chapter::default(),
            pages: (0, 0),
            para: String::new(),
            short: false,
            margins: None,
        }
    }

    fn flush(&mut self) {
        let p = std::mem::take(&mut self.para);
        if !p.trim().is_empty() {
            self.chapter.blocks.push((Kind::P, p.trim().to_string()));
        }
    }

    fn close_chapter(&mut self) {
        self.flush();
        let mut c = std::mem::take(&mut self.chapter);
        if c.blocks.iter().any(|(k, _)| k.is_text()) || !c.blocks.is_empty() {
            c.title = c
                .blocks
                .iter()
                .find(|(k, _)| *k == Kind::H)
                .map(|(_, t)| t.clone())
                .unwrap_or_else(|| format!("Pages {}–{}", self.pages.0, self.pages.1));
            self.book.chapters.push(c);
        }
    }

    fn has_text(&self) -> bool {
        !self.para.is_empty() || self.chapter.blocks.iter().any(|(k, _)| k.is_text())
    }

    fn touch(&mut self, page: usize) {
        if self.chapter.blocks.is_empty() && self.para.is_empty() {
            self.pages.0 = page;
        }
        self.pages.1 = page;
    }

    /// Adds scan page `page` (counted from 1). `picture` is its file name and
    /// bytes, kept if the page turns out to be a picture.
    pub fn push(&mut self, page: usize, text: &PageText, picture: impl FnOnce() -> (String, Vec<u8>)) {
        match text.kind {
            PageKind::Blank => {}
            PageKind::Picture => {
                if self.has_text() {
                    self.close_chapter();
                }
                self.touch(page);
                let (name, bytes) = picture();
                self.chapter.blocks.push((Kind::Img, name.clone()));
                self.book.images.push((name, bytes));
                self.short = true;
            }
            PageKind::Text => {
                self.touch(page);
                self.text_page(text);
            }
        }
    }

    fn text_page(&mut self, page: &PageText) {
        let size = median(page.lines.iter().map(|l| l.size).collect());
        let normal: Vec<&Line> = page.lines.iter().filter(|l| l.size * 10 >= size * 7 && l.size * 10 <= size * 14).collect();
        if normal.len() >= 5 {
            let start = normal.iter().map(|l| l.start).min().unwrap_or(0);
            let end = normal.iter().map(|l| l.end).max().unwrap_or(0);
            self.margins = Some((start, end, size));
        }
        let (start, end, size) = self.margins.unwrap_or_else(|| {
            (
                normal.iter().map(|l| l.start).min().unwrap_or(0),
                normal.iter().map(|l| l.end).max().unwrap_or(0),
                size.max(1),
            )
        });
        let pitch = median(normal.windows(2).map(|w| w[0].across.abs_diff(w[1].across)).collect());
        let mut prev_across: Option<u32> = None;
        for l in &page.lines {
            let text = l.text.trim();
            if l.size * 100 > size * 145 && text.chars().count() <= 40 {
                self.flush();
                self.chapter.blocks.push((Kind::H, text.to_string()));
                self.short = true;
                prev_across = Some(l.across);
                continue;
            }
            // An empty line's worth of space between lines is a scene break.
            if let Some(p) = prev_across {
                if pitch > 0 && p.abs_diff(l.across) * 10 > pitch * 18 {
                    self.flush();
                    if self.chapter.blocks.last().is_some_and(|(k, _)| *k == Kind::P) {
                        self.chapter.blocks.push((Kind::Hr, String::new()));
                    }
                    self.short = true;
                }
            }
            prev_across = Some(l.across);
            let indented = l.start > start + size / 2;
            let opens = text.starts_with(OPENERS);
            if indented || opens || self.short {
                self.flush();
            }
            self.join(text);
            self.short = l.end + size < end;
        }
    }

    fn join(&mut self, text: &str) {
        if !self.spaced || self.para.is_empty() {
            self.para.push_str(text);
        } else if self.para.ends_with('-') && self.para[..self.para.len() - 1].ends_with(|c: char| c.is_alphabetic()) {
            self.para.pop();
            self.para.push_str(text);
        } else {
            self.para.push(' ');
            self.para.push_str(text);
        }
    }

    pub fn finish(mut self) -> Book {
        self.close_chapter();
        self.book
    }
}

/// The name a scanned page is kept under when it is a picture.
pub fn picture_name(page: usize, file: &str) -> String {
    let ext = Path::new(file).extension().and_then(|e| e.to_str()).unwrap_or("png").to_ascii_lowercase();
    format!("scan-{page:04}.{}", if ext == "jpeg" { "jpg" } else { &ext })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(start: u32, end: u32, across: u32, text: &str) -> Line {
        Line { start, end, across, size: 30, text: text.into() }
    }

    fn page(lines: Vec<Line>) -> PageText {
        PageText { kind: PageKind::Text, vertical: true, lines }
    }

    #[test]
    fn lines_join_into_paragraphs() {
        let mut a = Assembler::new(false);
        // Columns from the right: full, full, short, indented, quote, full.
        let p1 = page(vec![
            line(100, 900, 1000, "冬の終わりは"),
            line(100, 900, 960, "まだ遠く、"),
            line(100, 400, 920, "空気は冷たい。"),
            line(130, 900, 880, "しかし彼は"),
            line(100, 500, 840, "「寒くない」"),
            line(100, 900, 800, "それは怒り"),
        ]);
        a.push(1, &p1, || unreachable!());
        // The next page continues the open paragraph, then a picture starts a chapter.
        a.push(2, &page(vec![line(100, 300, 1000, "だった。")]), || unreachable!());
        a.push(3, &PageText { kind: PageKind::Picture, vertical: true, lines: vec![] }, || ("scan-0003.jpg".into(), vec![1]));
        a.push(4, &page(vec![line(130, 500, 1000, "次の章。")]), || unreachable!());
        let book = a.finish();
        assert_eq!(book.chapters.len(), 2);
        let texts: Vec<&str> = book.chapters[0].blocks.iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(texts, ["冬の終わりはまだ遠く、空気は冷たい。", "しかし彼は", "「寒くない」", "それは怒りだった。"]);
        assert_eq!(book.chapters[0].title, "Pages 1–2");
        assert_eq!(book.chapters[1].blocks[0], (Kind::Img, "scan-0003.jpg".into()));
        assert_eq!(book.chapters[1].blocks[1], (Kind::P, "次の章。".into()));
        assert_eq!(book.images.len(), 1);
    }

    #[test]
    fn spaced_lines_join_with_spaces_and_hyphens_are_undone() {
        let mut a = Assembler::new(true);
        let lines =
            vec![line(100, 900, 100, "The night was"), line(100, 900, 140, "cold and dark-"), line(100, 600, 180, "ness fell.")];
        a.push(1, &PageText { kind: PageKind::Text, vertical: false, lines }, || unreachable!());
        let book = a.finish();
        assert_eq!(book.chapters[0].blocks, [(Kind::P, "The night was cold and darkness fell.".into())]);
    }

    /// A page drawn like a typeset vertical page: a header, three columns
    /// (the middle one indented, the left one with furigana beside it).
    fn drawn_page() -> RgbImage {
        let mut img = RgbImage::from_pixel(600, 800, Rgb([255, 255, 255]));
        let mut block = |x: u32, y: u32, w: u32, h: u32| {
            for yy in y..y + h {
                for xx in x..x + w {
                    img.put_pixel(xx, yy, Rgb([0, 0, 0]));
                }
            }
        };
        // Header: a thin row of small marks.
        for i in 0..10 {
            block(20 + i * 14, 10, 10, 12);
        }
        // Columns of 26-pixel characters, 4 pixels apart, a little uneven as
        // real glyphs are, so the gaps between them do not line up across columns.
        let column = |block: &mut dyn FnMut(u32, u32, u32, u32), x: u32, from: u32, n: u32| {
            for k in 0..n {
                let j = (k * 7 + x / 10) % 5;
                block(x, from + k * 30 + j, 26, 28 - j);
            }
        };
        column(&mut block, 500, 60, 20);
        column(&mut block, 456, 90, 20);
        column(&mut block, 412, 60, 10);
        // Furigana right beside the left column.
        block(440, 70, 8, 8);
        block(440, 82, 8, 8);
        img
    }

    #[test]
    fn a_vertical_page_is_cut_into_columns_without_header_or_furigana() {
        let l = layout(&drawn_page(), true);
        assert_eq!(l.kind, PageKind::Text);
        assert!(l.vertical);
        assert_eq!(l.lines.len(), 3, "{:?}", l.lines);
        // Right to left; the indented column starts lower.
        assert!(l.lines[0].x0 >= 498 && l.lines[0].x1 <= 528);
        assert!(l.lines[1].y0 > l.lines[0].y0 + 20);
        assert!(l.lines[2].x1 <= 440, "furigana left out: {:?}", l.lines[2]);
        assert!(l.lines.iter().all(|b| b.y0 >= 50), "header left out");
    }

    #[test]
    fn cuts_fall_between_characters_not_inside_them() {
        // Cells 30 steps long. Every third character is like こ: two strokes
        // with a wider gap between them than between characters.
        let profile: Vec<f32> = (0..30 * 20)
            .map(|i| match (i / 30 % 3 == 0, i % 30) {
                (true, 2..=9 | 19..=27) | (false, 2..=27) => 10.0,
                _ => 0.0,
            })
            .collect();
        let cuts = grid_cuts(&profile, 28.0);
        assert!(!cuts.is_empty());
        for c in cuts {
            let in_cell = c % 30;
            assert!(!(10..=18).contains(&in_cell), "cut at {c} is inside a character");
        }
    }

    #[test]
    fn colour_and_blank_pages_are_told_apart() {
        let colour = RgbImage::from_fn(300, 400, |x, _| Rgb([200, (x % 255) as u8, 40]));
        assert_eq!(layout(&colour, true).kind, PageKind::Picture);
        let white = RgbImage::from_pixel(300, 400, Rgb([250, 250, 250]));
        assert_eq!(layout(&white, true).kind, PageKind::Blank);
    }
}
