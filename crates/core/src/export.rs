//! Writes finished pages as images, CBZ or PDF, and the script as text.

use std::{
    io::{Cursor, Write},
    path::{Path, PathBuf},
};

use anyhow::{ensure, Result};
use image::{imageops, ImageFormat, RgbImage};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    project::{Page, Project, Stage},
    util,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Png,
    Jpg,
    Webp,
    Cbz,
    Pdf,
    /// The script, for other tools.
    Json,
    /// The script, for reading.
    Txt,
}

impl Format {
    /// Image formats write a folder, the others one file.
    pub fn is_folder(self) -> bool {
        matches!(self, Self::Png | Self::Jpg | Self::Webp)
    }
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub pages: usize,
    /// Numbers of pages exported without a translation.
    pub originals: Vec<i64>,
    pub path: PathBuf,
}

/// One exported picture: a page, or all slices of a strip put back together.
fn load(p: &Project, group: &[Page], originals: &mut Vec<i64>) -> Result<RgbImage> {
    let mut parts = Vec::new();
    for pg in group {
        let out = p.file("output", pg);
        let ready = p.output(pg.id, Stage::Typeset)?.is_some_and(|o| o.status == "ok") && out.is_file();
        if !ready {
            originals.push(pg.seq);
        }
        parts.push(util::load_rgb(&if ready { out } else { p.page_image(pg) })?);
    }
    if parts.len() == 1 {
        return Ok(parts.remove(0));
    }
    let w = parts.iter().map(|i| i.width()).max().unwrap_or(1);
    let mut all = RgbImage::new(w, parts.iter().map(|i| i.height()).sum());
    let mut y = 0;
    for i in &parts {
        imageops::replace(&mut all, i, 0, y);
        y += i.height() as i64;
    }
    Ok(all)
}

pub fn export(p: &Project, format: Format, dest: &Path, on: &mut dyn FnMut(usize)) -> Result<Report> {
    let pages = p.pages()?;
    ensure!(!pages.is_empty(), "The project has no pages.");
    let mut originals = Vec::new();
    if matches!(format, Format::Json | Format::Txt) {
        let s = if format == Format::Json { script_json(p, &pages)? } else { script_text(p, &pages)? };
        util::write_atomic(dest, s.as_bytes())?;
        return Ok(Report { pages: pages.len(), originals, path: dest.into() });
    }
    let groups: Vec<&[Page]> = pages.chunk_by(|a, b| a.strip.is_some() && a.strip == b.strip).collect();
    let name = |i: usize, e: &str| format!("{:04}.{e}", i + 1);
    match format {
        Format::Cbz => {
            let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
            let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            for (i, g) in groups.iter().enumerate() {
                z.start_file(name(i, "jpg"), o)?;
                z.write_all(&util::jpeg(&load(p, g, &mut originals)?, 92)?)?;
                on(i + 1);
            }
            util::write_atomic(dest, &z.finish()?.into_inner())?;
        }
        Format::Pdf => {
            let mut pdf = Pdf::new();
            for (i, g) in groups.iter().enumerate() {
                let img = load(p, g, &mut originals)?;
                pdf.page(img.width(), img.height(), g[0].width_pt, &util::jpeg(&img, 92)?);
                on(i + 1);
            }
            util::write_atomic(dest, &pdf.finish())?;
        }
        _ => {
            std::fs::create_dir_all(dest)?;
            for (i, g) in groups.iter().enumerate() {
                let img = load(p, g, &mut originals)?;
                let (e, b) = match format {
                    Format::Jpg => ("jpg", util::jpeg(&img, 92)?),
                    f => {
                        let (e, f) = if f == Format::Png { ("png", ImageFormat::Png) } else { ("webp", ImageFormat::WebP) };
                        let mut b = Cursor::new(Vec::new());
                        img.write_to(&mut b, f)?;
                        (e, b.into_inner())
                    }
                };
                util::write_atomic(&dest.join(name(i, e)), &b)?;
                on(i + 1);
            }
        }
    }
    Ok(Report { pages: groups.len(), originals, path: dest.into() })
}

fn script_json(p: &Project, pages: &[Page]) -> Result<String> {
    let mut out = Vec::new();
    for pg in pages {
        let regions: Vec<_> = p
            .regions(pg.id)?
            .iter()
            .map(|r| {
                json!({"order": r.seq, "kind": r.kind, "box": r.bbox, "source": r.source_text,
                       "translation": r.target_text, "skipped": r.skip})
            })
            .collect();
        out.push(json!({"page": pg.seq, "regions": regions}));
    }
    let prof = p.profile()?;
    Ok(serde_json::to_string_pretty(
        &json!({"project": p.name(), "source_lang": prof.source_lang, "target_lang": prof.target_lang, "pages": out}),
    )?)
}

fn script_text(p: &Project, pages: &[Page]) -> Result<String> {
    let mut s = format!("{}\n", p.name());
    for pg in pages {
        s.push_str(&format!("\nPage {}\n", pg.seq));
        for r in p.regions(pg.id)?.iter().filter(|r| !r.skip && !r.source_text.is_empty()) {
            s.push_str(&format!("{}. {}\n   {}\n", r.seq, r.source_text, r.target_text));
        }
    }
    Ok(s)
}

const B5_WIDTH_PT: f32 = 182.0 / 25.4 * 72.0;

/// A PDF with one JPEG per page, which is all a comic needs.
struct Pdf {
    out: Vec<u8>,
    offsets: Vec<usize>,
    pages: Vec<usize>,
}

impl Pdf {
    fn new() -> Self {
        // Objects 1 and 2 are the catalogue and the page tree, written last.
        Self { out: b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec(), offsets: vec![0, 0], pages: vec![] }
    }

    fn object(&mut self, head: &str, stream: Option<&[u8]>) -> usize {
        self.offsets.push(self.out.len());
        let id = self.offsets.len();
        self.out.extend(format!("{id} 0 obj\n{head}\n").bytes());
        if let Some(s) = stream {
            self.out.extend(b"stream\n");
            self.out.extend(s);
            self.out.extend(b"\nendstream\n");
        }
        self.out.extend(b"endobj\n");
        id
    }

    /// `width_pt`: the source PDF's page width; pages from pictures are set
    /// B5 wide (182 mm), a common manga size.
    fn page(&mut self, w: u32, h: u32, width_pt: Option<f32>, jpeg: &[u8]) {
        let width_pt = width_pt.filter(|p| *p > 0.0).unwrap_or(B5_WIDTH_PT);
        // Within the format's 200-inch limit, which long strips can reach.
        let k = (width_pt / w as f32).min(14_000.0 / w.max(h) as f32);
        let (pw, ph) = (w as f32 * k, h as f32 * k);
        let img = self.object(
            &format!("<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>", jpeg.len()),
            Some(jpeg),
        );
        let draw = format!("q {pw:.2} 0 0 {ph:.2} 0 0 cm /I Do Q");
        let c = self.object(&format!("<< /Length {} >>", draw.len()), Some(draw.as_bytes()));
        let id = self.object(
            &format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {pw:.2} {ph:.2}] /Resources << /XObject << /I {img} 0 R >> >> /Contents {c} 0 R >>"),
            None,
        );
        self.pages.push(id);
    }

    fn finish(mut self) -> Vec<u8> {
        self.offsets[0] = self.out.len();
        self.out.extend(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        self.offsets[1] = self.out.len();
        let kids: Vec<String> = self.pages.iter().map(|i| format!("{i} 0 R")).collect();
        self.out.extend(
            format!("2 0 obj\n<< /Type /Pages /Count {} /Kids [{}] >>\nendobj\n", kids.len(), kids.join(" ")).bytes(),
        );
        let (start, n) = (self.out.len(), self.offsets.len() + 1);
        self.out.extend(format!("xref\n0 {n}\n0000000000 65535 f \n").bytes());
        for o in &self.offsets {
            self.out.extend(format!("{o:010} 00000 n \n").bytes());
        }
        self.out.extend(format!("trailer\n<< /Size {n} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n").bytes());
        self.out
    }
}

#[cfg(test)]
mod tests {
    use image::Rgb;

    use super::*;
    use crate::profile::Profile;

    #[test]
    fn strips_are_stitched_and_originals_reported() {
        let d = tempfile::tempdir().unwrap();
        let p = Project::create(&d.path().join("p"), &Profile::default()).unwrap();
        for (i, (h, strip)) in [(50, Some(1)), (70, Some(1)), (40, None)].into_iter().enumerate() {
            let rel = format!("prepared/{:04}.png", i + 1);
            let img = RgbImage::from_pixel(60, h, Rgb([i as u8 * 50; 3]));
            util::save_png(&p.dir().join(&rel), &image::DynamicImage::ImageRgb8(img)).unwrap();
            p.add_page("source/x.png", Some(&rel), (60, h), "x", strip).unwrap();
        }
        let out = d.path().join("out");
        let r = export(&p, Format::Png, &out, &mut |_| {}).unwrap();
        assert_eq!((r.pages, r.originals), (2, vec![1, 2, 3]));
        let a = util::load_rgb(&out.join("0001.png")).unwrap();
        assert_eq!(a.dimensions(), (60, 120));
        assert_eq!((a.get_pixel(5, 49)[0], a.get_pixel(5, 50)[0]), (0, 50));
        let last = p.pages().unwrap()[2].id;
        p.set_width_pt(last, 400.0).unwrap();
        for (f, n) in [(Format::Pdf, "a.pdf"), (Format::Cbz, "a.cbz"), (Format::Json, "a.json"), (Format::Webp, "w")] {
            export(&p, f, &d.path().join(n), &mut |_| {}).unwrap();
        }
        // Every offset in the PDF's table must point at its object.
        let b = std::fs::read(d.path().join("a.pdf")).unwrap();
        let s = String::from_utf8_lossy(&b);
        assert!(s.contains("/Count 2"));
        // Picture pages are B5 wide; PDF pages keep their printed width.
        assert!(s.contains("/MediaBox [0 0 515.91 1031.81]"), "{s}");
        assert!(s.contains("/MediaBox [0 0 400.00 266.67]"));
        let table = b.windows(5).rposition(|w| w == b"xref\n").unwrap(); // also matches "startxref\n"
        let table = b[..table].windows(5).rposition(|w| w == b"xref\n").unwrap_or(table);
        let text = String::from_utf8_lossy(&b[table..]).into_owned();
        for (i, l) in text.lines().skip(3).take_while(|l| l.ends_with(" n ")).enumerate() {
            let at: usize = l[..10].parse().unwrap();
            assert!(b[at..].starts_with(format!("{} 0 obj", i + 1).as_bytes()), "object {}", i + 1);
        }
    }
}
