//! Copies pages into a project from images, folders, archives and PDFs.
//! Nothing here trusts file names or sizes found inside an archive.

use std::{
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

fn is_page(name: &str) -> bool {
    let hidden = name.split(['/', '\\']).any(|p| (p.starts_with('.') && p != "." && p != "..") || p == "__MACOSX");
    !hidden && IMAGES.contains(&ext(name).as_str())
}

/// True if the path is something [`import`] can read.
pub fn is_supported(p: &Path) -> bool {
    let e = ext(&p.to_string_lossy());
    p.is_dir() || IMAGES.contains(&e.as_str()) || ["cbz", "zip", "cbr", "rar", "pdf"].contains(&e.as_str())
}

struct Importer<'a> {
    project: &'a Project,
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
    let mut i = Importer { project, settings, report: Report::default(), total: 0, cancel, on, width_pt: None };
    for p in inputs {
        ensure!(p.exists(), "{} does not exist", p.display());
        match ext(&p.to_string_lossy()).as_str() {
            _ if p.is_dir() => i.folder(p)?,
            "cbz" | "zip" => i.zip(p)?,
            "cbr" | "rar" => i.rar(p)?,
            "pdf" => i.pdf(p, pdfium)?,
            e if IMAGES.contains(&e) => i.file(p)?,
            _ => bail!("{} is not a supported file", p.display()),
        }
    }
    ensure!(i.report.pages > 0, "No pages were found.");
    Ok(i.report)
}

impl Importer<'_> {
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

    fn zip(&mut self, p: &Path) -> Result<()> {
        let mut z = zip::ZipArchive::new(std::io::BufReader::new(std::fs::File::open(p)?))
            .with_context(|| p.display().to_string())?;
        let mut names: Vec<(usize, String)> = Vec::new();
        for i in 0..z.len() {
            let e = z.by_index_raw(i)?;
            let Ok(n) = e.name() else {
                self.report.warnings.push("An entry with an unsafe name was skipped.".into());
                continue;
            };
            if e.is_file() && is_page(&n) {
                names.push((i, n.trim_start_matches("./").to_string()));
            }
        }
        names.sort_by(|a, b| natord::compare_ignore_case(&a.1, &b.1));
        for (i, n) in names {
            let e = z.by_index(i).with_context(|| n.clone())?;
            let mut b = Vec::new();
            // The size in the header may be false, so the read itself is limited.
            e.take(MAX_FILE + 1).read_to_end(&mut b).with_context(|| n.clone())?;
            ensure!(b.len() as u64 <= MAX_FILE, "{n} unpacks to more than 200 MB");
            self.page(&n, &b)?;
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
        let (img, turned) = match util::decode(bytes) {
            Ok(i) => i,
            Err(e) => {
                let short = name.rsplit(['/', '\\']).next().unwrap_or(name);
                self.report.warnings.push(format!("{short} was skipped: {e:#}"));
                return Ok(());
            }
        };
        let s = &self.settings;
        let mut seq = self.project.pages()?.last().map_or(0, |p| p.seq) + 1;
        let source = format!("source/{seq:04}.{}", ext(name).replace("jpeg", "jpg"));
        util::write_atomic(&self.project.dir().join(&source), bytes)?;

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
            let id = self.project.add_page(&source, None, (w, h), &util::sha256(bytes), None)?;
            if let Some(pt) = self.width_pt {
                self.project.set_width_pt(id, pt)?;
            }
            self.report.pages += 1;
        } else {
            let strip = (slices.len() > 1).then_some(seq);
            for (y0, y1) in slices {
                let part = imageops::crop_imm(&done, 0, y0, done.width(), y1 - y0).to_image();
                let rel = format!("prepared/{seq:04}.png");
                let path = self.project.dir().join(&rel);
                let size = part.dimensions();
                util::save_png(&path, &DynamicImage::ImageRgb8(part))?;
                let sha = util::sha256(&std::fs::read(&path)?);
                let id = self.project.add_page(&source, Some(&rel), size, &sha, strip)?;
                if let Some(pt) = self.width_pt {
                    self.project.set_width_pt(id, pt)?;
                }
                self.report.pages += 1;
                seq += 1;
            }
        }
        (self.on)(self.report.pages);
        Ok(())
    }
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
