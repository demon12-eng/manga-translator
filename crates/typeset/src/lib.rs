//! Fits translated text into speech bubbles and draws it.
//!
//! Layout works on an [`Area`]: for every pixel row, the span where text may
//! go. Rows near the top and bottom of a bubble are narrower, so lines come
//! out in the rounded shape letterers use.

mod area;
mod text;

use std::{collections::HashMap, path::Path};

pub use area::Area;
use cosmic_text::{
    fontdb, Attrs, Buffer, Command, Family, FeatureTag, FontFeatures, FontSystem, Metrics, Shaping, Style as Slant,
    SwashCache, Weight, Wrap,
};
use image::RgbImage;
use serde::{Deserialize, Serialize};
pub use text::normalize;
use text::{break_cost, tokens, Piece, Token};
use tiny_skia::{FillRule, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform};

/// Widths are measured once at this size and scaled.
const REF: f32 = 64.0;
const CJK_FALLBACK: &str = "Noto Sans JP";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Align {
    Left,
    #[default]
    Center,
    Right,
}

#[derive(Debug, Clone)]
pub struct Style {
    pub font: String,
    pub bold: bool,
    pub italic: bool,
    pub uppercase: bool,
    pub align: Align,
    pub color: [u8; 3],
    /// Colour and width as a share of the font size.
    pub outline: Option<([u8; 3], f32)>,
    /// Multiple of the font size.
    pub line_height: f32,
    /// Columns from right to left, for Japanese and Chinese.
    pub vertical: bool,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            font: "Comic Neue".into(),
            bold: true,
            italic: false,
            uppercase: true,
            align: Align::Center,
            color: [0; 3],
            outline: None,
            line_height: 1.08,
            vertical: false,
        }
    }
}

#[derive(Debug, Clone)]
struct Line {
    pieces: Vec<Piece>,
    /// Left edge and top of the line box.
    x: f32,
    y: f32,
}

#[derive(Debug, Clone)]
pub struct Layout {
    lines: Vec<Line>,
    style: Style,
    pub size: f32,
    /// False if the text does not fit even at the smallest size.
    pub fits: bool,
    /// x, y, width, height of the text block.
    pub bbox: [f32; 4],
}

impl Layout {
    pub fn line_texts(&self) -> Vec<String> {
        self.lines.iter().map(|l| l.pieces.iter().map(|p| p.text.as_str()).collect()).collect()
    }
}

pub struct Typesetter {
    fonts: FontSystem,
    swash: SwashCache,
    /// Whether a family has a glyph for a character.
    glyphs: HashMap<(String, char), bool>,
}

impl Typesetter {
    /// Loads the bundled fonts, then any `.ttf`/`.otf` in `extra`, then the
    /// system's fonts.
    pub fn new(extra: Option<&Path>) -> Self {
        let mut db = fontdb::Database::new();
        for f in BUNDLED {
            db.load_font_data(f.to_vec());
        }
        if let Some(d) = extra {
            db.load_fonts_dir(d);
        }
        db.load_system_fonts();
        Self {
            fonts: FontSystem::new_with_locale_and_db("en-US".into(), db),
            swash: SwashCache::new(),
            glyphs: HashMap::new(),
        }
    }

    /// Family names the user can choose from.
    pub fn families(&self) -> Vec<String> {
        let mut v: Vec<String> =
            self.fonts.db().faces().filter_map(|f| f.families.first().map(|(n, _)| n.clone())).collect();
        v.sort();
        v.dedup();
        v
    }

    pub fn has_family(&self, name: &str) -> bool {
        self.fonts.db().faces().any(|f| f.families.iter().any(|(n, _)| n.eq_ignore_ascii_case(name)))
    }

    /// Whether the family has a bold and an italic cut. Asking for a missing
    /// one would silently switch to another font.
    fn cuts(&self, family: &str) -> (bool, bool) {
        let faces = || {
            self.fonts.db().faces().filter(|f| f.families.iter().any(|(n, _)| n.eq_ignore_ascii_case(family)))
        };
        (faces().any(|f| f.weight.0 >= 600), faces().any(|f| f.style != Slant::Normal))
    }

    fn shape(&mut self, pieces: &[Piece], style: &Style, size: f32) -> Buffer {
        let family = if self.has_family(&style.font) { style.font.clone() } else { "Comic Neue".into() };
        let (has_bold, has_italic) = self.cuts(&family);
        let plain;
        let pieces = if style.uppercase && family.eq_ignore_ascii_case("Comic Neue") {
            plain = text::plain_i(pieces);
            &plain
        } else {
            pieces
        };
        let mut b = Buffer::new(&mut self.fonts, Metrics::new(size, size * style.line_height));
        b.set_wrap(Wrap::None);
        b.set_size(None, None);
        let base = Attrs::new().family(Family::Name(&family));
        // Characters the font lacks (Japanese, hearts, stars, notes) come from
        // the bundled Japanese font, so they match from page to page.
        let mut runs: Vec<(&Piece, &str, bool)> = Vec::new();
        for p in pieces {
            let mut start = 0;
            let mut other = None;
            for (i, c) in p.text.char_indices() {
                let missing = !c.is_whitespace() && !self.covers(&family, c);
                match other {
                    Some(o) if o != missing && !c.is_whitespace() => {
                        runs.push((p, &p.text[start..i], o));
                        start = i;
                        other = Some(missing);
                    }
                    None if !c.is_whitespace() => other = Some(missing),
                    _ => {}
                }
            }
            if start < p.text.len() {
                runs.push((p, &p.text[start..], other.unwrap_or(false)));
            }
        }
        let spans: Vec<(&str, Attrs)> = runs
            .into_iter()
            .map(|(p, run, other)| {
                // With an already bold style, stress is shown by slanting.
                let italic = style.italic != (p.strong && style.bold);
                let cjk = run.chars().any(text::is_cjk);
                let mut a = base.clone();
                if other {
                    a = a.family(Family::Name(CJK_FALLBACK));
                }
                let bold = (style.bold || p.strong) && (has_bold || other);
                a = a.weight(if bold { Weight::BOLD } else { Weight::NORMAL });
                a = a.style(if italic && has_italic && !cjk && !other { Slant::Italic } else { Slant::Normal });
                if style.vertical {
                    let mut f = FontFeatures::new();
                    f.enable(FeatureTag::new(b"vert"));
                    a = a.font_features(f);
                }
                (run, a)
            })
            .collect();
        b.set_rich_text(spans, &base, Shaping::Advanced, None);
        b.shape_until_scroll(&mut self.fonts, false);
        b
    }

    fn covers(&mut self, family: &str, c: char) -> bool {
        if let Some(&v) = self.glyphs.get(&(family.to_string(), c)) {
            return v;
        }
        let db = self.fonts.db();
        let has = db
            .faces()
            .find(|f| f.families.iter().any(|(n, _)| n.eq_ignore_ascii_case(family)))
            .and_then(|face| {
                db.with_face_data(face.id, |data, i| {
                    swash::FontRef::from_index(data, i as usize).is_some_and(|f| f.charmap().map(c) != 0)
                })
            })
            .unwrap_or(false);
        self.glyphs.insert((family.to_string(), c), has);
        has
    }

    fn width(&mut self, pieces: &[Piece], style: &Style) -> f32 {
        self.shape(pieces, style, REF).layout_runs().map(|r| r.line_w).fold(0.0, f32::max) / REF
    }

    /// Finds the largest size between `min` and `max` at which `text` fits.
    pub fn layout(&mut self, text: &str, lang: &str, style: &Style, area: &Area, min: f32, max: f32) -> Layout {
        let max = max.max(min);
        let toks = tokens(text, lang, style.uppercase && !style.vertical);
        if toks.is_empty() || area.is_empty() {
            return Layout { lines: vec![], style: style.clone(), size: min, fits: true, bbox: [0.0; 4] };
        }
        if style.vertical {
            return self.vertical(&toks, style, area, min, max);
        }
        let widths: Vec<f32> = toks.iter().map(|t| self.width(&t.pieces, style)).collect();
        let p = |s: &str| [Piece { text: s.into(), strong: false }];
        let space = self.width(&p("n n"), style) - self.width(&p("nn"), style);
        let hyphen = self.width(&p("-"), style);
        let brk: Vec<f32> = toks.iter().map(|t| break_cost(t, lang)).collect();
        let m = Measured { toks: &toks, widths: &widths, space, hyphen, brk: &brk, lh: style.line_height };
        let fit = |r: Rules| m.largest(area, min, max, r);
        let (neat, loose, tidy) = (fit(Rules::Neat), fit(Rules::Loose), fit(Rules::Tidy));
        // Avoid ugly breaks unless that costs a good deal of size; a hyphen
        // is better than a short word stranded on its own line.
        let whole = match (neat, loose) {
            (Some(n), Some(l)) if n.0 >= l.0 * 0.8 => Some(n),
            (_, Some(l)) => match tidy {
                Some(t) if t.0 >= l.0 * 0.95 => Some(t),
                _ => Some(l),
            },
            (n, None) => n,
        };
        // Otherwise split a word only when whole words would leave the text small.
        let best = match (whole, fit(Rules::Split)) {
            (Some(w), Some(s)) if w.0 < min * 1.4 && s.0 >= w.0 * 1.15 => Some(s),
            (None, s) => s,
            (w, _) => w,
        };
        let fits = best.is_some();
        let (size, ends) = best.unwrap_or_else(|| (min, m.overflow(area, min)));
        self.place(&m, style, area, size, &ends, fits)
    }

    fn place(&mut self, m: &Measured, style: &Style, area: &Area, size: f32, ends: &[usize], fits: bool) -> Layout {
        let lh = size * style.line_height;
        let top = area.cy - lh * ends.len() as f32 / 2.0;
        let mut lines = Vec::new();
        let (mut x0, mut x1) = (f32::MAX, f32::MIN);
        let mut start = 0;
        let widest = ends.iter().scan(0, |s, &e| Some(m.run(std::mem::replace(s, e), e))).fold(0.0, f32::max) * size;
        for (i, &end) in ends.iter().enumerate() {
            let w = m.run(start, end) * size;
            let x = match style.align {
                Align::Center => area.cx - w / 2.0,
                Align::Left => area.cx - widest / 2.0,
                Align::Right => area.cx + widest / 2.0 - w,
            };
            let mut pieces: Vec<Piece> = Vec::new();
            for (k, t) in m.toks[start..end].iter().enumerate() {
                for (j, p) in t.pieces.iter().enumerate() {
                    let lead = if k > 0 && j == 0 && t.space { " " } else { "" };
                    match pieces.last_mut() {
                        Some(l) if l.strong == p.strong => l.text.push_str(&format!("{lead}{}", p.text)),
                        Some(l) => {
                            l.text.push_str(lead);
                            pieces.push(p.clone());
                        }
                        None => pieces.push(p.clone()),
                    }
                }
            }
            if m.hyphenated(end) {
                if let Some(l) = pieces.last_mut() {
                    l.text.push('-');
                }
            }
            x0 = x0.min(x);
            x1 = x1.max(x + w);
            lines.push(Line { pieces, x, y: top + lh * i as f32 });
            start = end;
        }
        Layout { bbox: [x0, top, x1 - x0, lh * ends.len() as f32], lines, style: style.clone(), size, fits }
    }

    fn vertical(&mut self, toks: &[Token], style: &Style, area: &Area, min: f32, max: f32) -> Layout {
        let chars: Vec<Piece> = toks
            .iter()
            .flat_map(|t| &t.pieces)
            .flat_map(|p| p.text.chars().map(|c| Piece { text: c.to_string(), strong: p.strong }))
            .filter(|p| !p.text.trim().is_empty())
            .collect();
        let [ax, ay, aw, ah] = area.inner_rect();
        let columns = |size: f32| -> Vec<std::ops::Range<usize>> {
            let per = ((ah / size) as usize).max(1);
            let mut v = Vec::new();
            let mut i = 0;
            while i < chars.len() {
                let mut e = (i + per).min(chars.len());
                // Closing marks may hang below the column, never start a new one.
                while e < chars.len() && chars[e].text.chars().all(text::no_line_start) && e - i < per + 1 {
                    e += 1;
                }
                v.push(i..e);
                i = e;
            }
            v
        };
        let ok = |size: f32| columns(size).len() as f32 * size * style.line_height <= aw && ah >= size;
        let fits = ok(min);
        let (mut lo, mut hi) = (min, max);
        while fits && hi - lo > 0.25 {
            let mid = (lo + hi) / 2.0;
            if ok(mid) {
                lo = mid
            } else {
                hi = mid
            }
        }
        let (size, pitch) = (lo, lo * style.line_height);
        let cols = columns(size);
        let tallest = cols.iter().map(|c| c.len()).max().unwrap_or(0) as f32 * size;
        let w = cols.len() as f32 * pitch;
        let (right, top) = (ax + aw / 2.0 + w / 2.0, ay + (ah - tallest).max(0.0) / 2.0);
        let mut lines = Vec::new();
        for (c, r) in cols.into_iter().enumerate() {
            for (k, i) in r.enumerate() {
                lines.push(Line {
                    pieces: vec![chars[i].clone()],
                    x: right - pitch * (c as f32 + 1.0) + (pitch - size) / 2.0,
                    y: top + size * k as f32,
                });
            }
        }
        Layout { lines, style: style.clone(), size, fits, bbox: [right - w, top, w, tallest] }
    }

    /// Draws a layout onto the page.
    pub fn draw(&mut self, page: &mut RgbImage, l: &Layout) {
        if l.lines.is_empty() {
            return;
        }
        let pad = l.size * 1.5;
        let (ox, oy) = ((l.bbox[0] - pad).floor(), (l.bbox[1] - pad).floor());
        let (pw, ph) = ((l.bbox[2] + pad * 2.0).ceil() as u32, (l.bbox[3] + pad * 2.0).ceil() as u32);
        let Some(mut pix) = Pixmap::new(pw.max(1), ph.max(1)) else { return };
        let mut path = PathBuilder::new();
        for line in &l.lines {
            let b = self.shape(&line.pieces, &l.style, l.size);
            for run in b.layout_runs() {
                for g in run.glyphs {
                    let p = g.physical((line.x - ox, line.y - oy + run.line_y), 1.0);
                    let (gx, gy) = (p.x as f32, p.y as f32);
                    let Some(cmds) = self.swash.get_outline_commands(&mut self.fonts, p.cache_key) else { continue };
                    for c in cmds {
                        // Font outlines point up, images point down.
                        match c {
                            Command::MoveTo(a) => path.move_to(gx + a.x, gy - a.y),
                            Command::LineTo(a) => path.line_to(gx + a.x, gy - a.y),
                            Command::QuadTo(a, b) => path.quad_to(gx + a.x, gy - a.y, gx + b.x, gy - b.y),
                            Command::CurveTo(a, b, c) => {
                                path.cubic_to(gx + a.x, gy - a.y, gx + b.x, gy - b.y, gx + c.x, gy - c.y)
                            }
                            Command::Close => path.close(),
                        }
                    }
                }
            }
        }
        let Some(path) = path.finish() else { return };
        let paint = |c: [u8; 3]| {
            let mut p = Paint::default();
            p.set_color_rgba8(c[0], c[1], c[2], 255);
            p
        };
        if let Some((c, w)) = l.style.outline {
            let s = Stroke { width: l.size * w * 2.0, line_join: LineJoin::Round, ..Default::default() };
            pix.stroke_path(&path, &paint(c), &s, Transform::identity(), None);
        }
        pix.fill_path(&path, &paint(l.style.color), FillRule::Winding, Transform::identity(), None);
        for (i, p) in pix.pixels().iter().enumerate() {
            if p.alpha() == 0 {
                continue;
            }
            let (x, y) = (ox as i64 + (i as u32 % pw) as i64, oy as i64 + (i as u32 / pw) as i64);
            if x < 0 || y < 0 || x >= page.width() as i64 || y >= page.height() as i64 {
                continue;
            }
            let d = page.get_pixel_mut(x as u32, y as u32);
            let keep = 255 - p.alpha() as u16;
            for (k, s) in [p.red(), p.green(), p.blue()].into_iter().enumerate() {
                d[k] = (s as u16 + (d[k] as u16 * keep + 127) / 255).min(255) as u8;
            }
        }
    }
}

const BUNDLED: &[&[u8]] = &[
    include_bytes!("../../../assets/fonts/ComicNeue-Regular.ttf"),
    include_bytes!("../../../assets/fonts/ComicNeue-Bold.ttf"),
    include_bytes!("../../../assets/fonts/ComicNeue-Italic.ttf"),
    include_bytes!("../../../assets/fonts/ComicNeue-BoldItalic.ttf"),
    include_bytes!("../../../assets/fonts/Bangers-Regular.ttf"),
    include_bytes!("../../../assets/fonts/PatrickHand-Regular.ttf"),
    include_bytes!("../../../assets/fonts/NotoSansJP.ttf"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rules {
    /// No ugly breaks.
    Neat,
    /// Short words may stand alone and hyphenated names may break.
    Loose,
    /// No ugly breaks, but words may break at a syllable.
    Tidy,
    /// Anything goes.
    Split,
}

struct Measured<'a> {
    toks: &'a [Token],
    /// Widths at size 1.
    widths: &'a [f32],
    space: f32,
    hyphen: f32,
    /// Cost of ending a line after each token.
    brk: &'a [f32],
    lh: f32,
}

impl Measured<'_> {
    /// Whether a line ending before token `b` splits a word.
    fn hyphenated(&self, b: usize) -> bool {
        b > 0 && b < self.toks.len() && self.toks[b - 1].hyph
    }

    fn run(&self, a: usize, b: usize) -> f32 {
        let w: f32 =
            (a..b).map(|i| self.widths[i] + if i > a && self.toks[i].space { self.space } else { 0.0 }).sum();
        w + if self.hyphenated(b) { self.hyphen } else { 0.0 }
    }

    /// The largest size that fits, with its line ends.
    fn largest(&self, area: &Area, min: f32, max: f32, neat: Rules) -> Option<(f32, Vec<usize>)> {
        let mut best = (min, self.breaks(area, min, neat)?);
        if let Some(b) = self.breaks(area, max, neat) {
            return Some((max, b));
        }
        let (mut lo, mut hi) = (min, max);
        while hi - lo > 0.25 {
            let mid = (lo + hi) / 2.0;
            match self.breaks(area, mid, neat) {
                Some(b) => {
                    lo = mid;
                    best = (mid, b);
                }
                None => hi = mid,
            }
        }
        Some(best)
    }

    /// A hyphenated word split in two, or a tiny word alone on a line.
    fn ugly(&self, a: usize, b: usize) -> bool {
        let len = |t: &Token| t.pieces.iter().map(|p| p.text.chars().count()).sum::<usize>();
        let split = b < self.toks.len()
            && !self.toks[b].space
            && self.toks[b - 1].pieces.last().is_some_and(|p| p.text.ends_with('-') && !p.text.ends_with("--"));
        split || (b - a == 1 && self.toks.len() > 1 && len(&self.toks[a]) <= 2)
    }

    /// Line ends for the most even set of lines at `size`, or `None`.
    fn breaks(&self, area: &Area, size: f32, neat: Rules) -> Option<Vec<usize>> {
        let lh = size * self.lh;
        let most = ((area.height() / lh) as usize).min(self.toks.len());
        let mut best: Option<(f32, Vec<usize>)> = None;
        for lines in 1..=most {
            let top = area.cy - lh * lines as f32 / 2.0;
            let room: Vec<f32> =
                (0..lines).map(|i| area.room(top + lh * i as f32, top + lh * (i + 1) as f32) / size).collect();
            if let Some((c, e)) = self.even(&room, neat) {
                // Fewer lines win a near tie.
                let c = c / lines as f32 + lines as f32 * 0.01;
                if best.as_ref().is_none_or(|(b, _)| c < *b) {
                    best = Some((c, e));
                }
            }
        }
        best.map(|(_, e)| e)
    }

    /// Splits the tokens into exactly `room.len()` lines, each within its
    /// room, minimising the squared empty share of each line.
    fn even(&self, room: &[f32], rules: Rules) -> Option<(f32, Vec<usize>)> {
        let n = self.toks.len();
        let mut cost = vec![f32::INFINITY; n + 1];
        cost[0] = 0.0;
        let mut from = vec![vec![0usize; n + 1]; room.len()];
        for (l, &r) in room.iter().enumerate() {
            let mut next = vec![f32::INFINITY; n + 1];
            for a in 0..n {
                if !cost[a].is_finite() {
                    continue;
                }
                for b in a + 1..=n {
                    let w = self.run(a, b);
                    if w > r {
                        // A hyphen can make a line too wide where the whole word was not.
                        if self.hyphenated(b) {
                            continue;
                        }
                        break;
                    }
                    if (b < n && self.toks[b].glued)
                        || (matches!(rules, Rules::Neat | Rules::Tidy) && self.ugly(a, b))
                        || (matches!(rules, Rules::Neat | Rules::Loose) && self.hyphenated(b))
                    {
                        continue;
                    }
                    let lining = if b < n { self.brk[b - 1] } else { 0.0 };
                    let c = cost[a] + ((r - w) / r).powi(2) + lining;
                    if c < next[b] {
                        next[b] = c;
                        from[l][b] = a;
                    }
                }
            }
            cost = next;
        }
        if !cost[n].is_finite() {
            return None;
        }
        let mut ends = vec![n];
        for l in (1..room.len()).rev() {
            ends.push(from[l][ends[ends.len() - 1]]);
        }
        ends.reverse();
        Some((cost[n], ends))
    }

    /// Used when nothing fits: fill lines to the widest part of the area.
    fn overflow(&self, area: &Area, size: f32) -> Vec<usize> {
        let r = area.widest() / size;
        let mut ends = Vec::new();
        let mut a = 0;
        for b in 1..self.toks.len() {
            if self.run(a, b + 1) > r && !self.toks[b].glued {
                ends.push(b);
                a = b;
            }
        }
        ends.push(self.toks.len());
        ends
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, OnceLock};

    use super::*;

    /// Scanning system fonts is slow, so the tests share one instance.
    fn ts() -> std::sync::MutexGuard<'static, Typesetter> {
        static T: OnceLock<Mutex<Typesetter>> = OnceLock::new();
        T.get_or_init(|| Mutex::new(Typesetter::new(None))).lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn long_text_gets_smaller_and_stays_inside() {
        let mut t = ts();
        let area = Area::rect([100.0, 100.0, 300.0, 200.0]);
        let s = Style::default();
        let short = t.layout("Hi!", "en", &s, &area, 10.0, 60.0);
        let long = t.layout(
            "I never thought that the final blow of yesterday's match would be so incredible!",
            "en",
            &s,
            &area,
            10.0,
            60.0,
        );
        assert!(short.fits && long.fits);
        assert!(short.size > long.size);
        let b = long.bbox;
        assert!(b[0] >= 100.0 && b[1] >= 100.0 && b[0] + b[2] <= 400.5 && b[1] + b[3] <= 300.5, "{b:?}");
        assert_eq!(long.line_texts().join(" ").split_whitespace().count(), 14);
    }

    #[test]
    fn impossible_text_is_flagged_not_shrunk() {
        let l = ts().layout(
            "Incomprehensibilities everywhere",
            "en",
            &Style::default(),
            &Area::rect([0.0, 0.0, 40.0, 20.0]),
            12.0,
            30.0,
        );
        assert!(!l.fits);
        assert_eq!(l.size, 12.0);
    }

    #[test]
    fn ellipse_lines_are_widest_in_the_middle() {
        let l = ts().layout(
            "She believes that they are a major threat to all of her plans",
            "en",
            &Style::default(),
            &Area::ellipse([0.0, 0.0, 400.0, 300.0]),
            10.0,
            60.0,
        );
        let n: Vec<usize> = l.line_texts().iter().map(|s| s.len()).collect();
        assert!(n.len() >= 3);
        assert!(n[n.len() / 2] >= n[0] && n[n.len() / 2] >= n[n.len() - 1], "{n:?}");
    }

    #[test]
    fn names_stay_whole_and_no_word_is_stranded() {
        let mut t = ts();
        let area = Area::ellipse([0.0, 0.0, 240.0, 360.0]);
        let l = t.layout("Good morning, Tanaka-san!", "en", &Style::default(), &area, 10.0, 46.0);
        assert!(l.line_texts().contains(&"TANAKA-SAN!".to_string()), "{:?}", l.line_texts());
        let l = t.layout("I was so close...", "en", &Style::default(), &area, 10.0, 46.0);
        assert!(l.line_texts()[0].len() > 1, "{:?}", l.line_texts());
    }

    #[test]
    fn narrow_bubbles_split_long_words_wide_ones_do_not() {
        let mut t = ts();
        let text = "The lab is dedicated to improving longevity.";
        let narrow = t.layout(text, "en", &Style::default(), &Area::ellipse([0.0, 0.0, 50.0, 420.0]), 8.0, 40.0);
        let lines = narrow.line_texts();
        assert!(narrow.fits && lines.iter().any(|l| l.ends_with('-')), "{lines:?}");
        assert!(lines.iter().all(|l| !l.starts_with(['.', '-'])), "{lines:?}");
        let joined: String = lines.iter().map(|l| l.trim_end_matches('-')).collect::<Vec<_>>().join(" ");
        assert_eq!(joined.replace(' ', ""), text.to_uppercase().replace(' ', ""));
        let wide = t.layout(text, "en", &Style::default(), &Area::ellipse([0.0, 0.0, 420.0, 300.0]), 8.0, 40.0);
        assert!(wide.line_texts().iter().all(|l| !l.ends_with('-')), "{:?}", wide.line_texts());
    }

    #[test]
    fn lines_break_where_a_reader_pauses() {
        let mut t = ts();
        let area = Area::ellipse([0.0, 0.0, 330.0, 330.0]);
        let l = t.layout("I bet she doesn't even know that I exist at all.", "en", &Style::default(), &area, 8.0, 40.0);
        let weak = ["I", "THE", "TO", "A", "MY", "AND"];
        for line in &l.line_texts()[..l.line_texts().len() - 1] {
            assert!(!weak.contains(&line.rsplit(' ').next().unwrap()), "{:?}", l.line_texts());
        }
        let l = t.layout(
            "So really, between you, your mother, your brother, and all your kids, I've just about had enough.",
            "en",
            &Style::default(),
            &Area::ellipse([0.0, 0.0, 300.0, 420.0]),
            8.0,
            40.0,
        );
        let lines = l.line_texts();
        let commas = lines.iter().filter(|s| s.ends_with(',')).count();
        assert!(commas * 2 >= lines.len() - 1, "{lines:?}");
    }

    #[test]
    fn symbols_come_from_a_font_that_has_them() {
        let mut t = ts();
        for c in ['♥', '♡', '☆', '★', '♪'] {
            assert!(t.covers(CJK_FALLBACK, c), "{c}");
        }
        let mut p = RgbImage::from_pixel(300, 200, image::Rgb([255; 3]));
        let l = t.layout("Sorry to make you wait ♪", "en", &Style::default(), &Area::rect([20.0, 20.0, 260.0, 160.0]), 10.0, 40.0);
        assert!(l.line_texts().last().unwrap().ends_with("WAIT♪") || l.line_texts().last().unwrap().ends_with('♪'));
        t.draw(&mut p, &l);
    }

    #[test]
    fn a_font_without_a_bold_cut_is_still_used() {
        let mut t = ts();
        let p = [Piece { text: "BOOM".into(), strong: false }];
        let w = |t: &mut Typesetter, bold| t.width(&p, &Style { font: "Bangers".into(), bold, ..Default::default() });
        assert_eq!(w(&mut t, true), w(&mut t, false));
    }

    #[test]
    fn vertical_japanese_runs_in_columns() {
        let s = Style { vertical: true, uppercase: false, ..Default::default() };
        let l = ts().layout("おはようございます、田中さん！", "ja", &s, &Area::rect([0.0, 0.0, 200.0, 300.0]), 10.0, 50.0);
        assert!(l.fits);
        assert!(l.lines[0].x > l.lines.last().unwrap().x, "columns go right to left");
    }

    #[test]
    fn drawing_marks_the_page() {
        let mut t = ts();
        let mut p = RgbImage::from_pixel(300, 200, image::Rgb([255; 3]));
        let l = t.layout("Wait...", "en", &Style::default(), &Area::rect([20.0, 20.0, 260.0, 160.0]), 10.0, 60.0);
        t.draw(&mut p, &l);
        let dark = p.pixels().filter(|p| p[0] < 100).count();
        assert!(dark > 300, "{dark}");
    }
}
