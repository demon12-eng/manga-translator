//! What each local stage does to one page.

use anyhow::Result;
use image::{imageops, DynamicImage, GrayImage, Luma, Rgb, RgbImage};
use mt_backends::{
    onnx::VisionModel,
    vision::{
        detect::{self, Class, Detection},
        inpaint as fill,
        ocr::MangaOcr,
        textmask,
    },
};
use mt_typeset::{Area, Layout, Style, Typesetter};

use crate::{
    order,
    profile::{Profile, ReadingOrder, SfxPolicy},
    project::{Page, Project, Region, RegionKind},
    util,
};

/// Below this, the editor asks for a second look at the OCR.
pub const LOW_CONFIDENCE: f64 = 0.75;

fn corners(b: &[i32; 4]) -> [f32; 4] {
    [b[0] as f32, b[1] as f32, (b[0] + b[2]) as f32, (b[1] + b[3]) as f32]
}

fn to_xywh(b: &[f32; 4]) -> [i32; 4] {
    let v = b.map(|v| v.round() as i32);
    [v[0], v[1], v[2] - v[0], v[3] - v[1]]
}

/// A box grown by `pad` and cut to the page, as x0, y0, x1, y1.
fn rect(b: &[i32; 4], pad: i32, w: u32, h: u32) -> [u32; 4] {
    let c = |v: i32, max: u32| v.clamp(0, max as i32) as u32;
    [c(b[0] - pad, w), c(b[1] - pad, h), c(b[0] + b[2] + pad, w), c(b[1] + b[3] + pad, h)]
}

// ------------------------------------------------------------------- detect

pub fn detect(
    project: &Project,
    page: &Page,
    detector: &dyn VisionModel,
    masker: &dyn VisionModel,
    profile: &Profile,
) -> Result<Vec<Region>> {
    let img = util::load_rgb(&project.page_image(page))?;
    let found = detect::detect(detector, &img, profile.detect.threshold)?;
    let mask_file = project.file("masks", page);
    let mask = if page.mask_edited && mask_file.is_file() {
        image::open(&mask_file)?.into_luma8()
    } else {
        let m = textmask::text_mask(masker, &img)?;
        util::save_png(&mask_file, &DynamicImage::ImageLuma8(m.clone()))?;
        m
    };
    let kept: Vec<Region> = project.regions(page.id)?.into_iter().filter(Region::is_users).collect();
    let mut regions = regions_from(&found, &mask);
    regions.retain(|r| {
        let a = corners(&r.bbox);
        !kept.iter().any(|k| {
            let b = corners(&k.bbox);
            detect::iou(&a, &b) > 0.3 || detect::inside(&a, &b) > 0.6 || detect::inside(&b, &a) > 0.6
        })
    });
    regions.extend(kept);
    let rtl = profile.reading_order == ReadingOrder::RightToLeft;
    let panels = order::panels(&img, rtl);
    let boxes: Vec<[f32; 4]> = regions.iter().map(|r| corners(&r.bbox)).collect();
    Ok(order::reading_order(&boxes, &panels, rtl).into_iter().map(|i| regions[i].clone()).collect())
}

fn regions_from(found: &[Detection], mask: &GrayImage) -> Vec<Region> {
    let bubbles: Vec<&Detection> = found.iter().filter(|d| d.class == Class::Bubble).collect();
    let mut out: Vec<Region> = Vec::new();
    for d in found.iter().filter(|d| d.class != Class::Bubble) {
        let home = bubbles
            .iter()
            .filter(|b| detect::inside(&d.b, &b.b) > 0.7)
            .min_by(|a, b| detect::area(&a.b).total_cmp(&detect::area(&b.b)));
        let kind = if home.is_some() || d.class == Class::BubbleText {
            RegionKind::BubbleText
        } else {
            RegionKind::FreeText
        };
        let bbox = to_xywh(&d.b);
        if bbox[2] >= 4 && bbox[3] >= 4 {
            out.push(Region { bubble: home.map(|b| to_xywh(&b.b)), ..Region::new(kind, bbox) });
        }
    }
    // A bubble with lettering in the mask but no text box: the detector missed it.
    for b in &bubbles {
        if out.iter().any(|r| detect::inside(&corners(&r.bbox), &b.b) > 0.5) {
            continue;
        }
        let (dx, dy) = ((b.b[2] - b.b[0]) * 0.08, (b.b[3] - b.b[1]) * 0.08);
        let inner = [b.b[0] + dx, b.b[1] + dy, b.b[2] - dx, b.b[3] - dy].map(|v| v.max(0.0) as u32);
        let (mut n, mut t) = (0u32, [u32::MAX, u32::MAX, 0, 0]);
        for y in inner[1]..inner[3].min(mask.height()) {
            for x in inner[0]..inner[2].min(mask.width()) {
                if mask.get_pixel(x, y)[0] > 127 {
                    n += 1;
                    t = [t[0].min(x), t[1].min(y), t[2].max(x + 1), t[3].max(y + 1)];
                }
            }
        }
        if n as f32 > detect::area(&b.b) * 0.02 {
            let bbox = [t[0] as i32 - 2, t[1] as i32 - 2, (t[2] - t[0]) as i32 + 4, (t[3] - t[1]) as i32 + 4];
            out.push(Region { bubble: Some(to_xywh(&b.b)), ..Region::new(RegionKind::BubbleText, bbox) });
        }
    }
    out
}

// ---------------------------------------------------------------------- ocr

pub fn ocr(project: &Project, page: &Page, model: &MangaOcr) -> Result<Vec<Region>> {
    let img = util::load_rgb(&project.page_image(page))?;
    let mut regions = project.regions(page.id)?;
    for r in regions.iter_mut().filter(|r| !r.source_edited) {
        let b = rect(&r.bbox, 3, page.width, page.height);
        let crop = imageops::crop_imm(&img, b[0], b[1], b[2] - b[0], b[3] - b[1]).to_image();
        let read = model.read(&crop)?;
        r.ocr_conf = Some(read.confidence as f64);
        r.source_text = if has_words(&read.text) { read.text } else { String::new() };
        r.review = None;
        if !r.edited && r.kind != RegionKind::BubbleText {
            r.kind = if is_sound(&r.source_text) { RegionKind::Sfx } else { RegionKind::FreeText };
        }
    }
    Ok(regions)
}

/// A reading without a single word or mark of feeling is a false detection.
fn has_words(s: &str) -> bool {
    s.chars().any(|c| c.is_alphanumeric() || matches!(c, '！' | '？' | '!' | '?' | '…'))
}

/// Short, kana-only text outside bubbles is almost always a sound effect.
pub fn is_sound(s: &str) -> bool {
    let body: Vec<char> = s.chars().filter(|c| !"！？!?…・ー～〜．。、♪♡".contains(*c)).collect();
    let kana = |c: &char| matches!(c, '\u{3041}'..='\u{3096}' | '\u{30a1}'..='\u{30fa}');
    (1..=6).contains(&body.len()) && body.iter().all(kana)
}

// ------------------------------------------------------------------ inpaint

/// True if the region's lettering is removed from the art.
pub fn erased(r: &Region, sfx: SfxPolicy) -> bool {
    !r.skip && !r.source_text.is_empty() && (r.kind != RegionKind::Sfx || sfx == SfxPolicy::Replace)
}

/// `lama` is called only for text over art, so plain pages never load it.
pub fn inpaint<'a>(
    project: &Project,
    page: &Page,
    profile: &Profile,
    lama: &mut dyn FnMut() -> Result<&'a dyn VisionModel>,
) -> Result<()> {
    let mut img = util::load_rgb(&project.page_image(page))?;
    let full = image::open(project.file("masks", page))?.into_luma8();
    let (w, h) = img.dimensions();
    let grow = profile.inpaint.mask_dilate_px;
    let targets: Vec<Region> =
        project.regions(page.id)?.into_iter().filter(|r| erased(r, profile.style.sfx)).collect();
    // Lettering often pokes out of its box a little.
    let reach = |r: &Region| (r.bbox[2].min(r.bbox[3]) / 12).clamp(4, 20) + grow as i32;
    let mut mask = GrayImage::new(w, h);
    for r in &targets {
        let b = rect(&r.bbox, reach(r), w, h);
        for y in b[1]..b[3] {
            for x in b[0]..b[2] {
                if full.get_pixel(x, y)[0] > 127 {
                    mask.put_pixel(x, y, Luma([255]));
                }
            }
        }
    }
    let mut mask = fill::dilate(&mask, grow);
    for r in &targets {
        let b = rect(&r.bbox, reach(r), w, h);
        match fill::plain_background(&img, &mask, b) {
            Some(bg) => {
                if !page.mask_edited {
                    fill::add_missed_strokes(&img, &mut mask, b, bg);
                }
                fill::flat_fill(&mut img, &mask, b, bg);
            }
            None => fill::lama(lama()?, &mut img, &mask, b)?,
        }
    }
    util::save_png(&project.file("clean", page), &DynamicImage::ImageRgb8(img))
}

// ------------------------------------------------------------------ typeset

struct Job {
    index: usize,
    style: Style,
    area: Area,
    /// Nearly the whole bubble, used only if the text does not fit `area`.
    loose: Option<Area>,
    min: f32,
    max: f32,
    /// Sized together with the page's other dialogue.
    dialogue: bool,
    /// How much larger or smaller the original letters this line than the
    /// page's usual dialogue; 1 for most lines.
    scale: f32,
}

/// A line lettered this much larger than the page's usual dialogue is a shout.
const LOUD: f32 = 1.35;
/// And this much smaller, an aside or a whisper.
const QUIET: f32 = 0.75;

/// The box around a region's ink in the text mask, x, y, width, height.
/// Detected boxes carry some margin, which would hide how small small
/// lettering is. Without a mask, the region's own box.
fn ink_box(mask: Option<&GrayImage>, b: &[i32; 4]) -> [i32; 4] {
    let Some(m) = mask else { return *b };
    let clamp = |v: i32, hi: u32| (v.max(0) as u32).min(hi);
    let (x0, y0) = (clamp(b[0], m.width()), clamp(b[1], m.height()));
    let (x1, y1) = (clamp(b[0] + b[2], m.width()), clamp(b[1] + b[3], m.height()));
    let mut e = [u32::MAX, u32::MAX, 0, 0];
    for y in y0..y1 {
        for x in x0..x1 {
            if m.get_pixel(x, y)[0] > 127 {
                e = [e[0].min(x), e[1].min(y), e[2].max(x + 1), e[3].max(y + 1)];
            }
        }
    }
    if e[2] <= e[0] {
        return *b;
    }
    [e[0] as i32, e[1] as i32, (e[2] - e[0]) as i32, (e[3] - e[1]) as i32]
}

/// The size of the original lettering: the largest square cell at which the
/// text's characters fill its box, in columns or in rows. A run of ! and ?
/// shares one cell, as Japanese lettering sets them.
pub fn letter_size(text: &str, b: [i32; 4]) -> Option<f32> {
    let mut n = 0usize;
    let mut last = ' ';
    for c in text.chars().filter(|c| !c.is_whitespace()) {
        let mark = |c: char| "!?！？".contains(c);
        if !(mark(c) && mark(last)) {
            n += 1;
        }
        last = c;
    }
    let (w, h) = (b[2] as f32, b[3] as f32);
    let (long, short) = (w.max(h), w.min(h));
    let fits = |s: f32| {
        let per = (long / s).floor();
        per >= 1.0 && (n as f32 / per).ceil() * s <= short + 0.5
    };
    if n < 2 || !fits(1.0) {
        return None;
    }
    let (mut lo, mut hi) = (1.0f32, short);
    while hi - lo > 0.5 {
        let mid = (lo + hi) / 2.0;
        if fits(mid) {
            lo = mid
        } else {
            hi = mid
        }
    }
    Some(lo)
}

/// The profile font for a line's role. An empty setting falls back to the
/// dialogue font. Shouts win over boxes: a shout is a shout wherever it is.
fn role_font(set: &crate::profile::Typeset, kind: RegionKind, note: bool, scale: f32) -> &str {
    fn pick(f: &str) -> Option<&str> {
        (!f.is_empty()).then_some(f)
    }
    let chosen = match kind {
        RegionKind::Sfx if !note => pick(&set.sfx_font),
        _ if scale > 1.0 => pick(&set.shout_font),
        RegionKind::FreeText | RegionKind::Sfx => pick(&set.box_font),
        RegionKind::BubbleText => None,
    };
    chosen.unwrap_or(&set.font)
}

/// For each region, how its original lettering compares with the page's
/// usual dialogue: above 1 for a shout, below 1 for an aside.
fn loudness(regions: &[Region], mask: Option<&GrayImage>) -> Vec<f32> {
    let sizes: Vec<Option<f32>> =
        regions.iter().map(|r| letter_size(&r.source_text, ink_box(mask, &r.bbox))).collect();
    let mut usual: Vec<f32> = regions
        .iter()
        .zip(&sizes)
        .filter(|(r, _)| r.kind == RegionKind::BubbleText && r.source_text.chars().count() >= 4)
        .filter_map(|(_, s)| *s)
        .collect();
    if usual.len() < 2 {
        return vec![1.0; regions.len()];
    }
    usual.sort_by(f32::total_cmp);
    let usual = usual[usual.len() / 2];
    regions
        .iter()
        .zip(sizes)
        .map(|(r, s)| match s {
            Some(s) if r.kind != RegionKind::Sfx => {
                let k = s / usual;
                if k >= LOUD {
                    k.min(2.0)
                } else if k <= QUIET {
                    k.max(0.7)
                } else {
                    1.0
                }
            }
            _ => 1.0,
        })
        .collect()
}

pub fn typeset(project: &Project, page: &Page, profile: &Profile, ts: &mut Typesetter) -> Result<Vec<Region>> {
    let source = util::load_rgb(&project.page_image(page))?;
    let mut img = util::load_rgb(&project.file("clean", page))?;
    let mut regions = project.regions(page.id)?;
    let (w, h) = img.dimensions();
    // Print sizes refer to a manga page 516 points (182 mm) wide.
    let per_pt = if w > h { w as f32 / 2.0 } else { w as f32 } / 516.0;
    let set = &profile.typeset;
    let cjk = matches!(profile.target_lang.split('-').next(), Some("ja" | "zh"));

    let rtl = profile.reading_order == ReadingOrder::RightToLeft;
    let panels = order::panels(&source, rtl);
    // Letterers follow the original: a shout drawn large stays large.
    let mask = image::open(project.file("masks", page)).ok().map(|m| m.into_luma8());
    let loud = loudness(&regions, mask.as_ref());
    let mut jobs = Vec::new();
    for i in 0..regions.len() {
        let r = &regions[i];
        let sfx = r.kind == RegionKind::Sfx;
        if r.skip || (sfx && profile.style.sfx == SfxPolicy::Leave) {
            continue;
        }
        if r.target_text.trim().is_empty() {
            if erased(r, profile.style.sfx) {
                // An untranslated line is better than an empty bubble.
                let b = rect(&r.bbox, 24, w, h);
                let back = imageops::crop_imm(&source, b[0], b[1], b[2] - b[0], b[3] - b[1]).to_image();
                imageops::replace(&mut img, &back, b[0] as i64, b[1] as i64);
            }
            continue;
        }
        let note = sfx && profile.style.sfx == SfxPolicy::Annotate;
        let area = match (sfx, note) {
            (_, true) => beside(&regions, i, set.min_size_pt * per_pt, w, h),
            (true, _) => widened(&regions, i, &panels, w, h),
            _ => bubble_area(&img, &regions, i, 1.0).unwrap_or_else(|| widened(&regions, i, &panels, w, h)),
        };
        let loose = if sfx { None } else { bubble_area(&img, &regions, i, 0.35) };
        let scale = if r.style.size_pt.is_some() { 1.0 } else { loud[i] };
        let font = role_font(set, r.kind, note, scale);
        let mut style = Style {
            font: r.style.font.clone().unwrap_or_else(|| font.to_string()),
            bold: r.style.bold.unwrap_or(set.bold),
            italic: r.style.italic.unwrap_or(false),
            uppercase: set.uppercase,
            align: r.style.align.unwrap_or_default(),
            vertical: cjk,
            ..Default::default()
        };
        let (light, plain) = surroundings(&img, &area);
        if !light {
            style.color = [255; 3];
        }
        if note || sfx || !plain {
            style.outline = Some((if light { [255; 3] } else { [0; 3] }, if sfx && !note { 0.09 } else { 0.11 }));
        }
        if let Some(c) = r.style.color {
            style.color = c;
        }
        if let Some(c) = r.style.outline {
            style.outline = Some((c, 0.11));
        }
        let (mut min, mut max) = (set.min_size_pt * per_pt, set.max_size_pt * per_pt);
        if note {
            max = min * 1.4;
        } else if sfx {
            max *= 2.0;
        } else {
            max *= scale.max(1.0);
        }
        if let Some(s) = r.style.size_pt {
            (min, max) = (s * per_pt, s * per_pt);
        }
        let dialogue = !sfx && r.style.size_pt.is_none();
        jobs.push(Job { index: i, style, area, loose, min, max, dialogue, scale });
    }

    let lang = profile.target_lang.as_str();
    let mut laid: Vec<Layout> = jobs
        .iter()
        .map(|j| {
            let text = &regions[j.index].target_text;
            let l = ts.layout(text, lang, &j.style, &j.area, j.min, j.max);
            match &j.loose {
                Some(a) if !l.fits => ts.layout(text, lang, &j.style, a, j.min, j.min),
                _ => l,
            }
        })
        .collect();
    // Letterers keep one size per page, so a short line in a big bubble must
    // not shout. Longer lines set the pace.
    let mut sizes: Vec<f32> = jobs
        .iter()
        .zip(&laid)
        .filter(|(j, l)| j.dialogue && j.scale == 1.0 && l.fits && regions[j.index].target_text.chars().count() >= 12)
        .map(|(_, l)| l.size)
        .collect();
    if !sizes.is_empty() {
        sizes.sort_by(f32::total_cmp);
        let cap = sizes[sizes.len() / 2] * 1.2;
        for (j, l) in jobs.iter().zip(&mut laid) {
            let cap = cap * j.scale;
            if j.dialogue && l.size > cap {
                *l = ts.layout(&regions[j.index].target_text, lang, &j.style, &j.area, j.min, cap.max(j.min));
            }
        }
    }
    for r in &mut regions {
        r.review = None;
    }
    for (j, l) in jobs.iter().zip(&laid) {
        ts.draw(&mut img, l);
        if !l.fits {
            regions[j.index].review = Some("The text does not fit, even at the smallest size.".into());
        }
    }
    util::save_png(&project.file("output", page), &DynamicImage::ImageRgb8(img))?;
    Ok(regions)
}

/// Whether the area is light, and whether it is one flat colour.
fn surroundings(img: &RgbImage, a: &Area) -> (bool, bool) {
    let b = a.bounds();
    let mut v: Vec<u8> = Vec::new();
    for y in (b[1].max(0.0) as u32..(b[3].max(0.0) as u32).min(img.height())).step_by(3) {
        for x in (b[0].max(0.0) as u32..(b[2].max(0.0) as u32).min(img.width())).step_by(3) {
            if a.contains(x as f32, y as f32) {
                let p = img.get_pixel(x, y);
                v.push(((p[0] as u32 * 3 + p[1] as u32 * 6 + p[2] as u32) / 10) as u8);
            }
        }
    }
    if v.is_empty() {
        return (true, true);
    }
    v.sort_unstable();
    let at = |q: usize| v[(v.len() - 1) * q / 100];
    (at(50) >= 120, at(95) - at(5) < 24)
}

/// The inside of the region's bubble, shared fairly if it holds several regions.
/// `margin` scales the usual distance to the outline.
fn bubble_area(img: &RgbImage, regions: &[Region], i: usize, margin: f32) -> Option<Area> {
    let r = &regions[i];
    let bubble = r.bubble?;
    let (w, h) = img.dimensions();
    let bounds = rect(&bubble, 2, w, h);
    let seed = rect(&r.bbox, 0, w, h);
    let bg = middle_colour(img, seed);
    let side = bubble[2].min(bubble[3]) as f32;
    let full = Area::bubble(img, seed, bounds, bg)
        .unwrap_or_else(|| Area::ellipse([bubble[0], bubble[1], bubble[2], bubble[3]].map(|v| v as f32)));
    let mut area = full.inset(side * 0.06 * margin, side * 0.04 * margin);
    let me = corners(&r.bbox);
    let mid = |b: &[f32; 4]| ((b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0);
    for (k, o) in regions.iter().enumerate() {
        if k == i || o.bubble != r.bubble || o.skip {
            continue;
        }
        let other = corners(&o.bbox);
        let (a, b) = (mid(&me), mid(&other));
        let mut keep = [f32::MIN, f32::MIN, f32::MAX, f32::MAX];
        // Cut across the axis on which the two are further apart.
        if (a.0 - b.0).abs() > (a.1 - b.1).abs() {
            if a.0 < b.0 {
                keep[2] = (me[2] + other[0]) / 2.0 - side * 0.02;
            } else {
                keep[0] = (me[0] + other[2]) / 2.0 + side * 0.02;
            }
        } else if a.1 < b.1 {
            keep[3] = (me[3] + other[1]) / 2.0;
        } else {
            keep[1] = (me[1] + other[3]) / 2.0;
        }
        area = area.clip(keep);
    }
    (!area.is_empty()).then_some(area)
}

fn middle_colour(img: &RgbImage, b: [u32; 4]) -> Rgb<u8> {
    let mut v: [Vec<u8>; 3] = Default::default();
    for y in (b[1]..b[3]).step_by(2) {
        for x in (b[0]..b[2]).step_by(2) {
            let p = img.get_pixel(x, y);
            (0..3).for_each(|c| v[c].push(p[c]));
        }
    }
    Rgb(v.map(|mut c| {
        c.sort_unstable();
        c.get(c.len() / 2).copied().unwrap_or(255)
    }))
}

fn clear_of(regions: &[Region], i: usize, b: &[f32; 4], w: u32, h: u32) -> bool {
    b[0] >= 2.0
        && b[1] >= 2.0
        && b[2] <= w as f32 - 2.0
        && b[3] <= h as f32 - 2.0
        && !regions.iter().enumerate().any(|(k, o)| {
            let o = corners(&o.bubble.unwrap_or(o.bbox));
            k != i && detect::intersection(b, &o) > 0.0
        })
}

/// A tall column of Japanese is too narrow for English, so the box may widen
/// as long as it stays clear of other text and inside its panel.
fn widened(regions: &[Region], i: usize, panels: &[[f32; 4]], w: u32, h: u32) -> Area {
    let b = corners(&regions[i].bbox);
    let home = panels
        .iter()
        .max_by(|p, q| detect::intersection(&b, p).total_cmp(&detect::intersection(&b, q)))
        .filter(|p| detect::inside(&b, p) > 0.9)
        .copied()
        .unwrap_or([0.0, 0.0, w as f32, h as f32]);
    let rim = w as f32 * 0.01;
    let want = ((b[3] - b[1]) * 0.7).max(b[2] - b[0]);
    let mut best = b;
    for step in 1..=10 {
        let extra = (want - (b[2] - b[0])) * step as f32 / 20.0;
        // Near a border, grow to the other side only.
        let (l, r) = (b[0] - extra, b[2] + extra);
        let shift = (home[0] + rim - l).max(0.0) - (r - home[2] + rim).max(0.0);
        let t = [l + shift, b[1], r + shift, b[3]];
        if t[0] < home[0] || t[2] > home[2] || !clear_of(regions, i, &t, w, h) {
            break;
        }
        best = t;
    }
    Area::rect([best[0], best[1], best[2] - best[0], best[3] - best[1]])
}

/// Room for a small note next to a sound effect.
fn beside(regions: &[Region], i: usize, size: f32, w: u32, h: u32) -> Area {
    let b = corners(&regions[i].bbox);
    let nw = (size * 7.0).max((b[2] - b[0]).min(size * 12.0));
    let nh = size * 2.6;
    let (cx, gap) = ((b[0] + b[2]) / 2.0, size * 0.2);
    let spots = [
        [cx - nw / 2.0, b[3] + gap, cx + nw / 2.0, b[3] + gap + nh],
        [cx - nw / 2.0, b[1] - gap - nh, cx + nw / 2.0, b[1] - gap],
        [b[2] + gap, b[3] - nh, b[2] + gap + nw, b[3]],
        [b[0] - gap - nw, b[3] - nh, b[0] - gap, b[3]],
    ];
    let t = spots.into_iter().find(|s| clear_of(regions, i, s, w, h)).unwrap_or({
        // Nowhere free: over the lower edge of the art, kept on the page.
        let x = (cx - nw / 2.0).clamp(2.0, (w as f32 - nw - 2.0).max(2.0));
        let y = (b[3] - nh / 2.0).clamp(2.0, (h as f32 - nh - 2.0).max(2.0));
        [x, y, x + nw, y + nh]
    });
    Area::rect([t[0], t[1], t[2] - t[0], t[3] - t[1]])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_of_text_gets_its_font() {
        let mut set = crate::profile::Typeset {
            font: "Talk".into(),
            shout_font: "Loud".into(),
            sfx_font: "Bang".into(),
            box_font: "Box".into(),
            ..Default::default()
        };
        let f = |set: &crate::profile::Typeset, k, note, scale| role_font(set, k, note, scale).to_string();
        assert_eq!(f(&set, RegionKind::BubbleText, false, 1.0), "Talk");
        assert_eq!(f(&set, RegionKind::BubbleText, false, 1.5), "Loud");
        assert_eq!(f(&set, RegionKind::FreeText, false, 1.0), "Box");
        assert_eq!(f(&set, RegionKind::FreeText, false, 0.8), "Box");
        assert_eq!(f(&set, RegionKind::FreeText, false, 1.5), "Loud");
        assert_eq!(f(&set, RegionKind::Sfx, false, 1.0), "Bang");
        assert_eq!(f(&set, RegionKind::Sfx, true, 1.0), "Box");
        set.box_font.clear();
        set.shout_font.clear();
        assert_eq!(f(&set, RegionKind::FreeText, false, 1.0), "Talk");
        assert_eq!(f(&set, RegionKind::BubbleText, false, 1.5), "Talk");
    }

    #[test]
    fn shouts_and_asides_are_told_by_the_size_of_the_original() {
        let line = |text: &str, b: [i32; 4]| Region { source_text: text.into(), ..Region::new(RegionKind::BubbleText, b) };
        // 30 px letters: two columns, the second short.
        let normal = line("今日はいい天気ですね", [0, 0, 62, 180]);
        let size = letter_size(&normal.source_text, normal.bbox).unwrap();
        assert!((size - 30.0).abs() < 2.5, "{size}");
        let regions = vec![
            normal,
            line("そうだね、散歩しよう", [100, 0, 62, 180]),
            line("待てよ！！", [200, 0, 48, 190]),
            line("ちょっと静かに", [300, 0, 20, 140]),
        ];
        let k = loudness(&regions, None);
        // A mask shows the ink is smaller than the box around it.
        let mut mask = GrayImage::new(400, 200);
        for (x, y, p) in mask.enumerate_pixels_mut() {
            let ink = (x < 300 && y < 180 && x % 100 < 62) || (x >= 300 && x < 310 && y < 70);
            *p = Luma([if ink { 255 } else { 0 }]);
        }
        let quiet = [vec![line("ちょっと静かに", [300, 0, 40, 140])], regions[..3].to_vec()].concat();
        let q = loudness(&quiet, Some(&mask));
        assert!(q[0] < 1.0, "{q:?}");
        assert_eq!(&k[..2], &[1.0, 1.0]);
        assert!(k[2] >= LOUD, "{k:?}");
        assert!(k[3] < 1.0, "{k:?}");
    }

    #[test]
    fn sounds_are_told_from_speech() {
        for s in ["ドン", "ゴゴゴ", "ザワザワ", "ドキッ！"] {
            assert!(is_sound(s), "{s}");
        }
        for s in ["その日の夜", "ジョン・スミスです", "！？", "翌日"] {
            assert!(!is_sound(s), "{s}");
        }
    }

    #[test]
    fn text_finds_its_bubble_and_missed_text_is_recovered() {
        let d = |class, b| Detection { class, score: 0.9, b };
        let mut mask = GrayImage::new(400, 400);
        for y in 250..300 {
            for x in 250..300 {
                mask.put_pixel(x, y, Luma([255]));
            }
        }
        let r = regions_from(
            &[
                d(Class::Bubble, [10., 10., 150., 150.]),
                d(Class::FreeText, [40., 40., 100., 110.]),
                d(Class::FreeText, [300., 20., 380., 60.]),
                d(Class::Bubble, [200., 200., 350., 350.]),
                d(Class::Bubble, [10., 200., 100., 300.]),
            ],
            &mask,
        );
        assert_eq!(r.len(), 3, "{r:?}");
        assert_eq!((r[0].kind, r[0].bubble), (RegionKind::BubbleText, Some([10, 10, 140, 140])));
        assert_eq!(r[1].kind, RegionKind::FreeText);
        assert_eq!(r[2].bbox, [248, 248, 54, 54]);
    }

    #[test]
    fn notes_avoid_other_text() {
        let sfx = Region::new(RegionKind::Sfx, [100, 100, 60, 80]);
        let below = Region::new(RegionKind::FreeText, [80, 185, 100, 60]);
        let a = beside(&[sfx, below], 0, 12.0, 500, 500);
        assert!(a.bounds()[3] <= 100.0, "goes above instead: {:?}", a.bounds());
    }
}
