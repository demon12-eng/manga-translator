//! Copies pages into a project from images, folders, archives, PDFs and EPUBs.
//! Nothing here trusts file names or sizes found inside an archive.

use std::{
    collections::{HashMap, HashSet},
    io::Read,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use anyhow::{bail, ensure, Context, Result};
use image::{imageops, DynamicImage, Rgb, RgbImage};
use pdfium_render::prelude::*;
use tokio_util::sync::CancellationToken;

use crate::{
    profile::{Import, Slicing},
    project::Project,
    util,
};

const MAX_FILE: u64 = 200 << 20;
const MAX_TOTAL: u64 = 8 << 30;
const MAX_PAGES: usize = 5000;
const IMAGES: &[&str] = &["jpg", "jpeg", "png", "webp", "avif"];

#[derive(Debug, Default, serde::Serialize)]
pub struct Report {
    pub pages: usize,
    pub warnings: Vec<String>,
}

fn ext(name: &str) -> String {
    Path::new(name).extension().unwrap_or_default().to_string_lossy().to_lowercase()
}

pub(crate) fn is_picture(name: &str) -> bool {
    is_page(name)
}

fn is_page(name: &str) -> bool {
    let hidden = name.split(['/', '\\']).any(|p| (p.starts_with('.') && p != "." && p != "..") || p == "__MACOSX");
    !hidden && IMAGES.contains(&ext(name).as_str())
}

/// True if the path is something [`import`] can read.
pub fn is_supported(p: &Path) -> bool {
    let e = ext(&p.to_string_lossy());
    p.is_dir() || IMAGES.contains(&e.as_str()) || ["cbz", "zip", "cbr", "rar", "pdf", "epub"].contains(&e.as_str())
}

/// Where found pages go: into a comic project, or to a caller that reads them.
enum Sink<'a> {
    Project(&'a Project),
    Each(&'a mut dyn FnMut(&str, &[u8]) -> Result<()>),
}

struct Importer<'a> {
    sink: Sink<'a>,
    settings: Import,
    report: Report,
    total: u64,
    cancel: &'a CancellationToken,
    on: &'a mut dyn FnMut(usize),
    /// Printed width of the PDF page being added.
    width_pt: Option<f32>,
}

/// Adds every page found in `inputs`, in natural order within each input.
/// `pdfium` is the PDF library, needed only for PDFs.
pub fn import(
    project: &Project,
    inputs: &[PathBuf],
    pdfium: Option<&Path>,
    cancel: &CancellationToken,
    on: &mut dyn FnMut(usize),
) -> Result<Report> {
    let settings = project.profile()?.import;
    let i = Importer { sink: Sink::Project(project), settings, report: Report::default(), total: 0, cancel, on, width_pt: None };
    i.run(inputs, pdfium)
}

/// Like [`import`], but hands each page's file name and bytes to `each`, in
/// order, instead of adding it to a project. Pages are not prepared.
pub fn each_page(
    inputs: &[PathBuf],
    pdfium: Option<&Path>,
    cancel: &CancellationToken,
    each: &mut dyn FnMut(&str, &[u8]) -> Result<()>,
) -> Result<Report> {
    let mut on = |_| {};
    let i = Importer {
        sink: Sink::Each(each),
        settings: Import::default(),
        report: Report::default(),
        total: 0,
        cancel,
        on: &mut on,
        width_pt: None,
    };
    i.run(inputs, pdfium)
}

/// Picture files a folder holds, in natural order, without opening them.
pub fn count_pages(inputs: &[PathBuf]) -> Option<usize> {
    let mut n = 0;
    for p in inputs {
        if p.is_dir() {
            n += std::fs::read_dir(p).ok()?.filter_map(|e| e.ok()).filter(|e| is_page(&e.file_name().to_string_lossy())).count();
        } else if is_page(&p.to_string_lossy()) {
            n += 1;
        } else {
            return None;
        }
    }
    Some(n)
}

impl Importer<'_> {
    fn run(mut self, inputs: &[PathBuf], pdfium: Option<&Path>) -> Result<Report> {
        let i = &mut self;
        for p in inputs {
        ensure!(p.exists(), "{} does not exist", p.display());
        match ext(&p.to_string_lossy()).as_str() {
            _ if p.is_dir() => i.folder(p)?,
            "cbz" | "zip" => i.zip(p)?,
            "cbr" | "rar" => i.rar(p)?,
            "epub" => i.epub(p)?,
            "pdf" => i.pdf(p, pdfium)?,
            e if IMAGES.contains(&e) => i.file(p)?,
            _ => bail!("{} is not a supported file", p.display()),
        }
        }
        ensure!(self.report.pages > 0, "No pages were found.");
        Ok(self.report)
    }

    fn file(&mut self, p: &Path) -> Result<()> {
        ensure!(p.metadata()?.len() <= MAX_FILE, "{} is larger than 200 MB", p.display());
        let b = std::fs::read(p)?;
        self.page(&p.to_string_lossy(), &b)
    }

    fn folder(&mut self, dir: &Path) -> Result<()> {
        fn walk(d: &Path, depth: u32, out: &mut Vec<PathBuf>) -> Result<()> {
            for e in std::fs::read_dir(d)? {
                let e = e?;
                // Links are not followed, so a folder cannot pull in others.
                let t = e.file_type()?;
                if t.is_dir() && depth < 5 {
                    walk(&e.path(), depth + 1, out)?;
                } else if t.is_file() && is_page(&e.file_name().to_string_lossy()) {
                    out.push(e.path());
                }
            }
            Ok(())
        }
        let mut files = Vec::new();
        walk(dir, 0, &mut files)?;
        files.sort_by(|a, b| natord::compare_ignore_case(&a.to_string_lossy(), &b.to_string_lossy()));
        files.iter().try_for_each(|f| self.file(f))
    }

    /// Opens an archive and lists its files. Names are only used to sort and
    /// look up entries, never as paths on this computer.
    pub(crate) fn open_zip(&mut self, p: &Path) -> Result<(Zip, Vec<(usize, String)>)> {
        let mut z = zip::ZipArchive::new(std::io::BufReader::new(std::fs::File::open(p)?))
            .with_context(|| p.display().to_string())?;
        let mut names = Vec::new();
        for i in 0..z.len() {
            let e = z.by_index_raw(i)?;
            let Ok(n) = e.name() else {
                self.report.warnings.push("An entry with an unsafe name was skipped.".into());
                continue;
            };
            if e.is_file() {
                names.push((i, n.trim_start_matches("./").to_string()));
            }
        }
        Ok((z, names))
    }

    fn zip(&mut self, p: &Path) -> Result<()> {
        let (mut z, names) = self.open_zip(p)?;
        let mut pages: Vec<_> = names.into_iter().filter(|(_, n)| is_page(n)).collect();
        pages.sort_by(|a, b| natord::compare_ignore_case(&a.1, &b.1));
        for (i, n) in pages {
            let b = read_entry(&mut z, i, &n, MAX_FILE)?;
            self.page(&n, &b)?;
        }
        Ok(())
    }

    /// Pages in the book's reading order: the pictures of each part of its
    /// spine. Books whose order cannot be read fall back to file name order.
    fn epub(&mut self, p: &Path) -> Result<()> {
        let (mut z, names) = self.open_zip(p)?;
        let index: HashMap<String, usize> = names.iter().map(|(i, n)| (n.clone(), *i)).collect();
        let order = match epub_order(&mut z, &index) {
            Ok(o) if !o.is_empty() => o,
            Ok(_) => bail!("{} has no page pictures. Only comic books with one picture per page can be translated.", p.display()),
            Err(e) => {
                self.report.warnings.push(format!("The book's page order could not be read ({e:#}), so pages follow file names."));
                let mut pages: Vec<String> = names.into_iter().map(|(_, n)| n).filter(|n| is_page(n)).collect();
                pages.sort_by(|a, b| natord::compare_ignore_case(a, b));
                pages
            }
        };
        let locked = epub_locked(&mut z, &index);
        let mut seen = HashSet::new();
        for n in order {
            if !seen.insert(n.clone()) {
                continue;
            }
            ensure!(!locked.contains(&n), "{} is protected by DRM. Only DRM-free books can be imported.", p.display());
            match index.get(&n) {
                Some(&i) => {
                    let b = read_entry(&mut z, i, &n, MAX_FILE)?;
                    self.page(&n, &b)?;
                }
                None => self.report.warnings.push(format!("{n} is listed in the book but missing from it.")),
            }
        }
        Ok(())
    }

    fn rar(&mut self, p: &Path) -> Result<()> {
        // RAR must be read front to back, so pages wait in a temporary folder.
        let tmp = tempfile::tempdir()?;
        let mut names = Vec::new();
        let mut size = 0u64;
        let mut a = unrar::Archive::new(p).open_for_processing().with_context(|| p.display().to_string())?;
        while let Some(h) = a.read_header()? {
            self.check()?;
            let e = h.entry();
            let n = e.filename.to_string_lossy().into_owned();
            if e.is_file() && is_page(&n) {
                ensure!(e.unpacked_size <= MAX_FILE, "{n} unpacks to more than 200 MB");
                size += e.unpacked_size;
                ensure!(size <= MAX_TOTAL && names.len() < MAX_PAGES, "the archive is too large");
                let (b, rest) = h.read()?;
                std::fs::write(tmp.path().join(names.len().to_string()), b)?;
                names.push(n);
                a = rest;
            } else {
                a = h.skip()?;
            }
        }
        let mut order: Vec<usize> = (0..names.len()).collect();
        order.sort_by(|a, b| natord::compare_ignore_case(&names[*a], &names[*b]));
        for i in order {
            let b = std::fs::read(tmp.path().join(i.to_string()))?;
            self.page(&names[i], &b)?;
        }
        Ok(())
    }

    fn pdf(&mut self, p: &Path, lib: Option<&Path>) -> Result<()> {
        let lib = lib.context("PDF support needs the PDFium library. Get it in the model manager (about 4 MB).")?;
        let pdfium = pdfium(lib)?;
        let doc = pdfium.load_pdf_from_file(p, None).map_err(|e| anyhow::anyhow!("{}: {e}", p.display()))?;
        for (i, page) in doc.pages().iter().enumerate() {
            self.check()?;
            // Scans: use the resolution of the largest picture on the page.
            let scan = page
                .objects()
                .iter()
                .filter_map(|o| o.as_image_object().and_then(|i| i.width().ok()))
                .max()
                .unwrap_or(0) as i32;
            let width = if scan >= 600 { scan.min(4000) } else { 1800 };
            let img = page
                .render_with_config(&PdfRenderConfig::new().set_target_width(width))
                .map_err(|e| anyhow::anyhow!("page {}: {e}", i + 1))?;
            let (w, h) = (img.width() as u32, img.height() as u32);
            let rgba = image::RgbaImage::from_raw(w, h, img.as_rgba_bytes()).context("PDF page size")?;
            let rgb = DynamicImage::ImageRgba8(rgba).into_rgb8();
            let mut b = std::io::Cursor::new(Vec::new());
            rgb.write_to(&mut b, image::ImageFormat::Png)?;
            self.width_pt = Some(page.width().value);
            let added = self.page(&format!("page {}.png", i + 1), &b.into_inner());
            self.width_pt = None;
            added?;
        }
        Ok(())
    }

    fn check(&self) -> Result<()> {
        ensure!(!self.cancel.is_cancelled(), "Cancelled");
        Ok(())
    }

    fn page(&mut self, name: &str, bytes: &[u8]) -> Result<()> {
        self.check()?;
        self.total += bytes.len() as u64;
        ensure!(self.total <= MAX_TOTAL, "The import is larger than 8 GB.");
        ensure!(self.report.pages < MAX_PAGES, "The import has more than {MAX_PAGES} pages.");
        let project = match &mut self.sink {
            Sink::Project(p) => *p,
            Sink::Each(f) => {
                f(name, bytes)?;
                self.report.pages += 1;
                (self.on)(self.report.pages);
                return Ok(());
            }
        };
        let (img, turned) = match util::decode(bytes) {
            Ok(i) => i,
            Err(e) => {
                let short = name.rsplit(['/', '\\']).next().unwrap_or(name);
                self.report.warnings.push(format!("{short} was skipped: {e:#}"));
                return Ok(());
            }
        };
        let s = &self.settings;
        let mut seq = project.pages()?.last().map_or(0, |p| p.seq) + 1;
        let source = format!("source/{seq:04}.{}", ext(name).replace("jpeg", "jpg"));
        util::write_atomic(&project.dir().join(&source), bytes)?;

        let (w, h) = img.dimensions();
        let mut done = img;
        let mut changed = turned || source.ends_with("avif");
        if s.descreen {
            done = imageops::blur(&done, w as f32 / 1600.0 * 0.9);
            done = imageops::unsharpen(&done, w as f32 / 1600.0 * 1.6, 2);
            changed = true;
        }
        if s.denoise {
            done = despeckle(&done);
            changed = true;
        }
        if s.upscale_below_px > w {
            let nh = (h as u64 * s.upscale_below_px as u64 / w as u64) as u32;
            done = imageops::resize(&done, s.upscale_below_px, nh, imageops::FilterType::Lanczos3);
            changed = true;
        }
        let long = h as f32 > w as f32 * 2.5;
        let slices = match s.slice_long_strips {
            Slicing::On => slices(&done, 1.2),
            Slicing::Auto if long => slices(&done, 2.5),
            _ => vec![(0, done.height())],
        };
        if slices.len() == 1 && !changed {
            let id = project.add_page(&source, None, (w, h), &util::sha256(bytes), None)?;
            if let Some(pt) = self.width_pt {
                project.set_width_pt(id, pt)?;
            }
            self.report.pages += 1;
        } else {
            let strip = (slices.len() > 1).then_some(seq);
            for (y0, y1) in slices {
                let part = imageops::crop_imm(&done, 0, y0, done.width(), y1 - y0).to_image();
                let rel = format!("prepared/{seq:04}.png");
                let path = project.dir().join(&rel);
                let size = part.dimensions();
                util::save_png(&path, &DynamicImage::ImageRgb8(part))?;
                let sha = util::sha256(&std::fs::read(&path)?);
                let id = project.add_page(&source, Some(&rel), size, &sha, strip)?;
                if let Some(pt) = self.width_pt {
                    project.set_width_pt(id, pt)?;
                }
                self.report.pages += 1;
                seq += 1;
            }
        }
        (self.on)(self.report.pages);
        Ok(())
    }
}

pub(crate) type Zip = zip::ZipArchive<std::io::BufReader<std::fs::File>>;

/// Reads one entry, at most `limit` bytes. The size in the header may be
/// false, so the read itself is limited.
pub(crate) fn read_entry(z: &mut Zip, i: usize, name: &str, limit: u64) -> Result<Vec<u8>> {
    let e = z.by_index(i).with_context(|| name.to_string())?;
    let mut b = Vec::new();
    e.take(limit + 1).read_to_end(&mut b).with_context(|| name.to_string())?;
    ensure!(b.len() as u64 <= limit, "{name} unpacks to more than {} MB", limit >> 20);
    Ok(b)
}

/// Text files of a book: its index and its pages' markup.
pub(crate) const MAX_TEXT: u64 = 8 << 20;

pub(crate) fn read_text(z: &mut Zip, index: &HashMap<String, usize>, name: &str) -> Result<String> {
    let i = *index.get(name).with_context(|| format!("{name} is missing"))?;
    Ok(String::from_utf8_lossy(&read_entry(z, i, name, MAX_TEXT)?).into_owned())
}

pub(crate) fn xml(text: &str) -> Result<roxmltree::Document<'_>> {
    let o = roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() };
    Ok(roxmltree::Document::parse_with_options(text, o)?)
}

/// The folder part of a path inside the book, with its slash.
pub(crate) fn folder_of(path: &str) -> &str {
    path.rfind('/').map_or("", |i| &path[..=i])
}

/// Turns a link found in `folder` into a path inside the book. Links to the
/// web, inline data and links above the book's top are refused.
pub(crate) fn resolve(folder: &str, href: &str) -> Option<String> {
    let href = href.trim().split(['#', '?']).next()?;
    if href.is_empty() || href.contains(':') {
        return None;
    }
    let mut parts: Vec<String> = match href.starts_with('/') {
        true => Vec::new(),
        false => folder.split('/').filter(|s| !s.is_empty()).map(String::from).collect(),
    };
    for seg in href.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(percent_encoding::percent_decode_str(s).decode_utf8().ok()?.into_owned()),
        }
    }
    Some(parts.join("/"))
}

/// Pictures a page's markup shows, in order: `<img src>` and SVG `<image href>`.
/// Read as plain text, since book pages are often not strict XML.
pub(crate) fn pictures_in(markup: &str) -> Vec<String> {
    let low = markup.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(k) = low[at..].find('<') {
        let start = at + k + 1;
        let end = low[start..].find('>').map_or(low.len(), |e| start + e);
        let tag = &low[start..end];
        let name_len = tag.find(|c: char| c.is_whitespace() || c == '/').unwrap_or(tag.len());
        let wanted: &[&str] = match &tag[..name_len] {
            "img" => &["src"],
            "image" | "svg:image" => &["xlink:href", "href"],
            _ => &[],
        };
        // Attribute names are found in the lower-cased copy, values read from the original.
        for attr in wanted {
            let Some(v) = attr_value(tag, &markup[start..end], attr) else { continue };
            out.push(v);
            break;
        }
        at = end;
    }
    out
}

pub(crate) fn attr_value(low: &str, orig: &str, attr: &str) -> Option<String> {
    let mut from = 0;
    while let Some(k) = low[from..].find(attr) {
        let i = from + k;
        from = i + attr.len();
        let before = low[..i].chars().last();
        if !before.is_some_and(char::is_whitespace) {
            continue;
        }
        let rest = low[from..].trim_start();
        let Some(rest) = rest.strip_prefix('=') else { continue };
        let skip = low.len() - rest.trim_start().len();
        let q = orig[skip..].chars().next()?;
        if q != '"' && q != '\'' {
            continue;
        }
        let v = &orig[skip + 1..];
        return Some(v[..v.find(q)?].to_string());
    }
    None
}

/// The book's title and its spine: each part's path and media type, in
/// reading order.
pub(crate) fn epub_spine(z: &mut Zip, index: &HashMap<String, usize>) -> Result<(Option<String>, Vec<(String, String)>)> {
    let container = read_text(z, index, "META-INF/container.xml")?;
    let opf_path = xml(&container)?
        .descendants()
        .find(|n| n.has_tag_name("rootfile"))
        .and_then(|n| n.attribute("full-path"))
        .context("the container names no package file")?
        .to_string();
    let opf = read_text(z, index, &opf_path)?;
    let doc = xml(&opf).with_context(|| opf_path.clone())?;
    let base = folder_of(&opf_path);
    let manifest: HashMap<&str, (String, &str)> = doc
        .descendants()
        .filter(|n| n.has_tag_name("item"))
        .filter_map(|n| Some((n.attribute("id")?, (resolve(base, n.attribute("href")?)?, n.attribute("media-type").unwrap_or("")))))
        .collect();
    let spine: Vec<&str> = doc.descendants().filter(|n| n.has_tag_name("itemref")).filter_map(|n| n.attribute("idref")).collect();
    ensure!(!spine.is_empty(), "the package file has no spine");
    let title = doc.descendants().find(|n| n.tag_name().name() == "title").and_then(|n| n.text()).map(|t| t.trim().to_string());
    let parts = spine.into_iter().filter_map(|id| manifest.get(id)).map(|(p, k)| (p.clone(), k.to_string())).collect();
    Ok((title.filter(|t| !t.is_empty()), parts))
}

/// The book's pictures in reading order: the spine of its package file,
/// each part either a picture or a page showing pictures.
fn epub_order(z: &mut Zip, index: &HashMap<String, usize>) -> Result<Vec<String>> {
    let (_, spine) = epub_spine(z, index)?;
    let mut out = Vec::new();
    for (path, kind) in spine {
        if kind.starts_with("image/") || is_page(&path) {
            out.push(path);
        } else if index.contains_key(&path) {
            let markup = read_text(z, index, &path)?;
            out.extend(pictures_in(&markup).iter().filter_map(|h| resolve(folder_of(&path), h)).filter(|p| is_page(p)));
        }
        ensure!(out.len() <= MAX_PAGES, "the book has more than {MAX_PAGES} pages");
    }
    Ok(out)
}

/// Files the book says are encrypted. Font scrambling also lists fonts here,
/// which do not matter; a listed page picture means the book has DRM.
pub(crate) fn epub_locked(z: &mut Zip, index: &HashMap<String, usize>) -> HashSet<String> {
    let Ok(text) = read_text(z, index, "META-INF/encryption.xml") else { return HashSet::new() };
    let Ok(doc) = xml(&text) else { return HashSet::new() };
    doc.descendants()
        .filter(|n| n.has_tag_name("CipherReference"))
        .filter_map(|n| resolve("", n.attribute("URI")?))
        .collect()
}

/// The library can be bound only once per process.
fn pdfium(lib: &Path) -> Result<&'static Pdfium> {
    static P: OnceLock<Pdfium> = OnceLock::new();
    if let Some(p) = P.get() {
        return Ok(p);
    }
    let b = Pdfium::bind_to_library(lib).map_err(|e| anyhow::anyhow!("PDFium did not load: {e}"))?;
    Ok(P.get_or_init(|| Pdfium::new(b)))
}

/// Replaces isolated specks by the median of their neighbourhood and leaves
/// lines and tone alone.
fn despeckle(i: &RgbImage) -> RgbImage {
    let (w, h) = i.dimensions();
    let mut out = i.clone();
    for y in 1..h.saturating_sub(1) {
        for x in 1..w.saturating_sub(1) {
            let here = i.get_pixel(x, y);
            let mut near = [[0u8; 8]; 3];
            let mut k = 0;
            for (dx, dy) in [(0, 0), (1, 0), (2, 0), (0, 1), (2, 1), (0, 2), (1, 2), (2, 2)] {
                let p = i.get_pixel(x + dx - 1, y + dy - 1);
                (0..3).for_each(|c| near[c][k] = p[c]);
                k += 1;
            }
            let mut m = [0u8; 3];
            let mut odd = false;
            for c in 0..3 {
                near[c].sort_unstable();
                m[c] = near[c][4];
                odd |= here[c] as i32 > near[c][7] as i32 + 12 || (here[c] as i32) < near[c][0] as i32 - 12;
            }
            if odd {
                out.put_pixel(x, y, Rgb(m));
            }
        }
    }
    out
}

/// Cuts a strip into pages at flat rows, which are the gaps between panels.
/// Strips no longer than `limit` widths stay whole.
fn slices(i: &RgbImage, limit: f32) -> Vec<(u32, u32)> {
    let (w, h) = i.dimensions();
    let wf = w as f32;
    if h as f32 <= wf * limit {
        return vec![(0, h)];
    }
    // How much each row varies from left to right.
    let busy: Vec<u32> = (0..h)
        .map(|y| {
            let luma = |x: u32| i.get_pixel(x, y).0.iter().map(|v| *v as u32).sum::<u32>() / 3;
            let (lo, hi) = (0..w).map(luma).fold((255, 0), |(a, b), v| (a.min(v), b.max(v)));
            hi - lo
        })
        .collect();
    let mut out = Vec::new();
    let mut y0 = 0u32;
    while (h - y0) as f32 > wf * 2.2 {
        let want = y0 + (wf * 1.5) as u32;
        let (from, to) = (y0 + (wf * 0.8) as u32, (y0 + (wf * 2.2) as u32).min(h - (wf * 0.4) as u32));
        // Flattest first; among equally flat rows, the one nearest the target.
        let cut = (from..to).min_by_key(|y| (busy[*y as usize] / 12, y.abs_diff(want))).unwrap_or(want);
        out.push((y0, cut));
        y0 = cut;
    }
    out.push((y0, h));
    out
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use super::*;
    use crate::profile::Profile;

    fn png(w: u32, h: u32, shade: u8) -> Vec<u8> {
        let mut b = Cursor::new(Vec::new());
        RgbImage::from_pixel(w, h, Rgb([shade; 3])).write_to(&mut b, image::ImageFormat::Png).unwrap();
        b.into_inner()
    }

    fn run(d: &Path, profile: &Profile, input: &Path) -> (Project, Result<Report>) {
        let p = Project::create(&d.join("proj"), profile).unwrap();
        let r = import(&p, &[input.to_path_buf()], None, &CancellationToken::new(), &mut |_| {});
        (p, r)
    }

    #[test]
    fn zip_pages_come_in_natural_order_and_bad_entries_are_skipped() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("a.cbz");
        let mut z = zip::ZipWriter::new(std::fs::File::create(&f).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        for (n, b) in [
            ("./ch/10.png", png(30, 40, 10)),
            ("ch/2.png", png(20, 40, 20)),
            ("../../evil.png", png(15, 30, 1)),
            ("__MACOSX/1.png", vec![1, 2]),
            ("ch/3.png", b"not an image".to_vec()),
            ("notes.txt", vec![1]),
        ] {
            z.start_file(n, o).unwrap();
            z.write_all(&b).unwrap();
        }
        z.finish().unwrap();
        let (p, r) = run(d.path(), &Profile::default(), &f);
        let r = r.unwrap();
        // The hostile name is only a sort key: its picture lands in source/ like any other.
        assert_eq!((r.pages, r.warnings.len()), (3, 1), "{r:?}");
        let widths: Vec<u32> = p.pages().unwrap().iter().map(|p| p.width).collect();
        assert_eq!(widths, [15, 20, 30]);
        assert!(!d.path().join("evil.png").exists() && !d.path().parent().unwrap().join("evil.png").exists());
    }

    fn write_zip(f: &Path, entries: &[(&str, Vec<u8>)]) {
        let mut z = zip::ZipWriter::new(std::fs::File::create(f).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        for (n, b) in entries {
            z.start_file(*n, o).unwrap();
            z.write_all(b).unwrap();
        }
        z.finish().unwrap();
    }

    fn widths(p: &Project) -> Vec<u32> {
        p.pages().unwrap().iter().map(|p| p.width).collect()
    }

    const CONTAINER: &str = r#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#;

    #[test]
    fn epub_pages_follow_the_spine() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("book.epub");
        let opf = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <manifest>
    <item id="p1" href="Text/p1.xhtml" media-type="application/xhtml+xml"/>
    <item id="p2" href="Text/p2.xhtml" media-type="application/xhtml+xml"/>
    <item id="p3" href="Text/p3.xhtml" media-type="application/xhtml+xml"/>
    <item id="pic" href="Images/p1.png" media-type="image/png"/>
  </manifest>
  <spine page-progression-direction="rtl">
    <itemref idref="p1"/><itemref idref="p2"/><itemref idref="p3" linear="no"/><itemref idref="pic"/>
  </spine>
</package>"#;
        let page = |body: &str| format!("<!DOCTYPE html>\n<html><body>&nbsp;{body}</body></html>").into_bytes();
        write_zip(
            &f,
            &[
                ("mimetype", b"application/epub+zip".to_vec()),
                ("META-INF/container.xml", CONTAINER.as_bytes().to_vec()),
                ("OEBPS/content.opf", opf.as_bytes().to_vec()),
                ("OEBPS/Text/p1.xhtml", page(r#"<IMG class="x" SRC='../Images/p9.png'/>"#)),
                (
                    "OEBPS/Text/p2.xhtml",
                    page(r#"<svg><image width="1" xlink:href="../Images/p%2010.png#a"/></svg><img src="http://x/y.png"/>"#),
                ),
                ("OEBPS/Text/p3.xhtml", page(r#"<img src="../../../outside.png"/><img src="../Images/p9.png"/>"#)),
                ("OEBPS/Images/p1.png", png(13, 20, 1)),
                ("OEBPS/Images/p9.png", png(11, 20, 2)),
                ("OEBPS/Images/p 10.png", png(12, 20, 3)),
                ("OEBPS/Images/logo.png", png(19, 20, 4)),
            ],
        );
        let (p, r) = run(d.path(), &Profile::default(), &f);
        let r = r.unwrap();
        // Spine order, not file names; a repeated picture, a web link, a link
        // above the book and an unlisted logo are all left out.
        assert_eq!(widths(&p), [11, 12, 13], "{r:?}");
        assert!(r.warnings.is_empty(), "{r:?}");
    }

    #[test]
    fn epub_without_an_index_uses_file_names_and_drm_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("loose.epub");
        write_zip(&f, &[("img/10.png", png(14, 20, 1)), ("img/2.png", png(12, 20, 1))]);
        let (p, r) = run(d.path(), &Profile::default(), &f);
        assert_eq!((widths(&p), r.unwrap().warnings.len()), (vec![12, 14], 1));

        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("locked.epub");
        let opf = r#"<package><manifest><item id="a" href="a.png" media-type="image/png"/></manifest><spine><itemref idref="a"/></spine></package>"#;
        let enc = r#"<encryption><EncryptedData><CipherData><CipherReference URI="OEBPS/a.png"/></CipherData></EncryptedData></encryption>"#;
        write_zip(
            &f,
            &[
                ("META-INF/container.xml", CONTAINER.as_bytes().to_vec()),
                ("META-INF/encryption.xml", enc.as_bytes().to_vec()),
                ("OEBPS/content.opf", opf.as_bytes().to_vec()),
                ("OEBPS/a.png", png(5, 5, 1)),
            ],
        );
        let (_, r) = run(d.path(), &Profile::default(), &f);
        assert!(format!("{:#}", r.unwrap_err()).contains("DRM"));
    }

    #[test]
    fn strips_are_cut_at_gaps_and_cover_everything() {
        let mut i = RgbImage::from_pixel(200, 1500, Rgb([255; 3]));
        for y in 0..1500 {
            // Panels everywhere except one gap at 330..350.
            if !(330..350).contains(&y) {
                for x in 20..180 {
                    i.put_pixel(x, y, Rgb([0; 3]));
                }
            }
        }
        let s = slices(&i, 2.5);
        assert!(s.len() > 2);
        assert!((330..350).contains(&s[0].1), "{s:?}");
        assert!(s.windows(2).all(|w| w[0].1 == w[1].0) && s.last().unwrap().1 == 1500);
    }

    #[test]
    fn preparation_leaves_the_original_alone() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("p.png");
        let b = png(100, 150, 90);
        std::fs::write(&f, &b).unwrap();
        let mut prof = Profile::default();
        prof.import = Import { denoise: true, descreen: true, upscale_below_px: 200, slice_long_strips: Slicing::Auto };
        let (p, r) = run(d.path(), &prof, &f);
        assert_eq!(r.unwrap().pages, 1);
        let pg = &p.pages().unwrap()[0];
        assert_eq!((pg.width, pg.height), (200, 300));
        assert_eq!(std::fs::read(p.dir().join(&pg.source_path)).unwrap(), b);
        assert!(p.page_image(pg).ends_with("prepared/0001.png"));
    }
}
