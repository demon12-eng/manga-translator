//! Writes finished pages as images, CBZ, PDF or a fixed-layout EPUB, and the
//! script as text. Pictures can be fitted to an e-reader's screen.

use std::{
    collections::HashMap,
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
    /// A fixed-layout e-book, one page per screen.
    Epub,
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

    fn is_script(self) -> bool {
        matches!(self, Self::Json | Self::Txt)
    }

    /// The extension of the files it writes.
    pub fn ext(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpg => "jpg",
            Self::Webp => "webp",
            Self::Cbz => "cbz",
            Self::Pdf => "pdf",
            Self::Epub => "epub",
            Self::Json => "json",
            Self::Txt => "txt",
        }
    }
}

/// How pictures are written, for reading on a particular screen.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    /// Shrink pages to fit inside this width and height; wide pages fit
    /// the screen turned sideways.
    pub fit: Option<(u32, u32)>,
    /// Shades of grey only, for e-ink screens: smaller files.
    pub grey: bool,
    /// JPEG quality, 1 to 100.
    pub quality: u8,
    /// Which pages to export.
    pub pages: Pages,
    /// The cleaned art without any lettering, to letter in another program.
    pub cleaned: bool,
    /// One folder of pictures, or one file, per chapter as they were imported.
    /// The destination is then always a folder.
    pub by_chapter: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { fit: None, grey: false, quality: 92, pages: Pages::All, cleaned: false, by_chapter: false }
    }
}

/// Which pages an export takes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Pages {
    #[default]
    All,
    /// Only pages whose lettering is done.
    Translated,
    /// Page numbers as in a print dialog: "1-5, 8, 11-13".
    Range(String),
}

impl Pages {
    /// Reads "all", "translated" or a page range.
    pub fn parse(s: &str) -> Pages {
        match s.trim().to_lowercase().as_str() {
            "" | "all" => Pages::All,
            "translated" => Pages::Translated,
            _ => Pages::Range(s.into()),
        }
    }
}

/// Page numbers from "1-5, 8, 11-13" (commas, semicolons or spaces between
/// parts; a dash or en dash in ranges), in order, without repeats.
pub fn parse_range(spec: &str, last: i64) -> Result<Vec<i64>> {
    let mut out = std::collections::BTreeSet::new();
    let spec = spec.replace(['\u{2013}', '\u{2014}', '~'], "-");
    let spec = spec.split('-').map(str::trim).collect::<Vec<_>>().join("-");
    for part in spec.split([',', ';', ' ']).map(str::trim).filter(|s| !s.is_empty()) {
        let num = |s: &str| -> Result<i64> {
            s.parse::<i64>().map_err(|_| anyhow::anyhow!("\"{part}\" is not a page number or range such as 3-7."))
        };
        let (a, z) = match part.split_once('-') {
            Some((a, "")) => (num(a)?, last),
            Some(("", z)) => (1, num(z)?),
            Some((a, z)) => (num(a)?, num(z)?),
            None => (num(part)?, num(part)?),
        };
        ensure!(a >= 1 && a <= z, "\"{part}\" is not a page range from a lower to a higher page.");
        ensure!(z <= last, "Page {z} does not exist: the last page is {last}.");
        out.extend(a..=z);
    }
    ensure!(!out.is_empty(), "Enter the pages to export, such as 1-5, 8, 11-13.");
    Ok(out.into_iter().collect())
}

/// The page's picture to export, if it is done: cleaned, or cleaned and lettered.
fn done(p: &Project, pg: &Page, cleaned: bool) -> Result<Option<PathBuf>> {
    let (stage, dir) = if cleaned { (Stage::Inpaint, "clean") } else { (Stage::Typeset, "output") };
    let file = p.file(dir, pg);
    Ok((p.output(pg.id, stage)?.is_some_and(|o| o.status == "ok") && file.is_file()).then_some(file))
}

impl Options {
    fn apply(&self, img: RgbImage) -> RgbImage {
        let mut img = img;
        if let Some((w, h)) = self.fit.filter(|(w, h)| *w > 0 && *h > 0) {
            let (w, h) = if img.width() > img.height() { (w.max(h), w.min(h)) } else { (w.min(h), w.max(h)) };
            let k = (w as f32 / img.width() as f32).min(h as f32 / img.height() as f32);
            if k < 1.0 {
                let (nw, nh) = ((img.width() as f32 * k).round().max(1.0) as u32, (img.height() as f32 * k).round().max(1.0) as u32);
                img = imageops::resize(&img, nw, nh, imageops::FilterType::CatmullRom);
            }
        }
        if self.grey {
            img = image::DynamicImage::ImageLuma8(imageops::grayscale(&img)).to_rgb8();
        }
        img
    }

    fn jpeg(&self, img: &RgbImage) -> Result<Vec<u8>> {
        if self.grey {
            let mut b = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut b, self.quality.clamp(1, 100))
                .encode_image(&imageops::grayscale(img))?;
            return Ok(b);
        }
        util::jpeg(img, self.quality.clamp(1, 100))
    }
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub pages: usize,
    /// Numbers of pages exported as they were, since they are not done yet.
    pub originals: Vec<i64>,
    pub path: PathBuf,
    /// Chapters written separately; 0 if everything went to one place.
    pub chapters: usize,
}

/// A folder or file name from outside made safe: no separators, characters or
/// device names Windows refuses.
pub fn safe_name(s: &str) -> String {
    let s: String = s
        .chars()
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c })
        .take(120)
        .collect();
    let s = s.trim().trim_end_matches(['.', ' ']);
    let stem = s.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let port = |p: &str| stem.strip_prefix(p).is_some_and(|n| n.chars().count() == 1 && n != "0");
    if ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) || port("COM") || port("LPT") {
        return format!("_{s}");
    }
    s.into()
}

/// "cleaned" or "translated", for the name of an export.
pub fn what(p: &Project, opts: &Options) -> Result<&'static str> {
    Ok(if opts.cleaned || !p.profile()?.translate.enabled { "cleaned" } else { "translated" })
}

/// The folder an export by chapter gets of its own, such as `Series
/// translated`. Chapters written straight into a folder the user picks could
/// replace the original pages, which have the same folder and file names.
pub fn own_folder(p: &Project, opts: &Options) -> Result<String> {
    let name = safe_name(p.name().trim_end_matches(" project"));
    Ok(format!("{name} {}", what(p, opts)?).trim().into())
}

/// A chapter's place below the export folder, such as `Volume 1/Chapter 3`.
fn chapter_path(chapter: &str) -> String {
    let parts: Vec<String> = chapter.split(['/', '\\']).map(safe_name).filter(|s| !s.is_empty()).collect();
    parts.join("/")
}

/// Exported pictures with the number each gets in its file name.
type Numbered<'a> = Vec<(usize, &'a [Page])>;

/// One exported picture: a page, or all slices of a strip put back together.
fn load(p: &Project, group: &[Page], cleaned: bool, originals: &mut Vec<i64>) -> Result<RgbImage> {
    let mut parts = Vec::new();
    for pg in group {
        let file = done(p, pg, cleaned)?.unwrap_or_else(|| {
            originals.push(pg.seq);
            p.page_image(pg)
        });
        parts.push(util::load_rgb(&file)?);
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
    export_with(p, format, dest, &Options::default(), on)
}

pub fn export_with(p: &Project, format: Format, dest: &Path, opts: &Options, on: &mut dyn FnMut(usize)) -> Result<Report> {
    let all = p.pages()?;
    ensure!(!all.is_empty(), "The project has no pages.");
    // A strip's slices go together: it is taken if any slice is chosen, or,
    // for translated pages, if every slice is done.
    let wanted: Vec<i64> = match &opts.pages {
        Pages::All => Vec::new(),
        Pages::Translated => Vec::new(),
        Pages::Range(s) => parse_range(s, all.iter().map(|pg| pg.seq).max().unwrap_or(1))?,
    };
    let mut groups: Vec<&[Page]> = Vec::new();
    for g in all.chunk_by(|a, b| a.strip.is_some() && a.strip == b.strip) {
        let keep = match &opts.pages {
            Pages::All => true,
            Pages::Translated => g.iter().map(|pg| done(p, pg, opts.cleaned)).collect::<Result<Vec<_>>>()?.iter().all(|f| f.is_some()),
            Pages::Range(_) => g.iter().any(|pg| wanted.binary_search(&pg.seq).is_ok()),
        };
        if keep {
            groups.push(g);
        }
    }
    ensure!(
        !groups.is_empty(),
        "{}",
        if opts.pages == Pages::Translated { if opts.cleaned { "No page is cleaned yet." } else { "No page is finished yet." } } else { "No page matches." }
    );
    let some = opts.pages != Pages::All;
    let mut out = Writer { p, format, opts, originals: Vec::new(), done: 0, on };
    if !opts.by_chapter {
        // A selection keeps the page numbers in file names, so 5, 7 and 9 stay 0005, 0007, 0009.
        let v: Numbered = groups.iter().enumerate().map(|(i, g)| (if some { g[0].seq as usize } else { i + 1 }, *g)).collect();
        out.write(dest, &p.name(), &v, 0)?;
        let pages = if format.is_script() { v.iter().map(|(_, g)| g.len()).sum() } else { v.len() };
        return Ok(Report { pages, originals: out.originals, path: dest.into(), chapters: 0 });
    }
    ensure!(
        all.iter().any(|pg| pg.chapter.is_some()),
        "The project does not know which chapter its pages are from. Find the chapters first, from the folder the pages were imported from."
    );
    // Pages that lay beside the chapters go to the top folder, or into a file
    // named after the project.
    let loose = if format.is_folder() { String::new() } else { chapter_path(p.name().trim_end_matches(" project")) };
    struct Chapter<'a> {
        path: String,
        groups: Numbered<'a>,
        pictures: usize,
        pages: i64,
        /// Project page number minus the number in the chapter, for scripts.
        shift: i64,
    }
    let mut parts: Vec<Chapter> = Vec::new();
    // Names that differ only by case are one folder on Windows and macOS.
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut kept = groups.iter().peekable();
    for g in all.chunk_by(|a, b| a.strip.is_some() && a.strip == b.strip) {
        let path = g[0].chapter.as_deref().map(chapter_path).filter(|s| !s.is_empty()).unwrap_or_else(|| loose.clone());
        let i = *index.entry(path.to_lowercase()).or_insert_with(|| {
            parts.push(Chapter { path, groups: Vec::new(), pictures: 0, pages: 0, shift: 0 });
            parts.len() - 1
        });
        let c = &mut parts[i];
        // Every page counts, so a selection keeps its numbers within the chapter.
        c.pictures += 1;
        if kept.next_if(|k| k[0].id == g[0].id).is_some() {
            if c.groups.is_empty() {
                c.shift = g[0].seq - c.pages - 1;
            }
            c.groups.push((c.pictures, g));
        }
        c.pages += g.len() as i64;
    }
    parts.retain(|c| !c.groups.is_empty());
    let mut pages = 0;
    for c in &parts {
        let to = if format.is_folder() { dest.join(&c.path) } else { dest.join(format!("{}.{}", c.path, format.ext())) };
        if let Some(d) = to.parent() {
            std::fs::create_dir_all(d)?;
        }
        let title = if c.path == loose { p.name() } else { format!("{} - {}", p.name(), c.path.replace('/', " - ")) };
        out.write(&to, &title, &c.groups, c.shift)?;
        pages += if format.is_script() { c.groups.iter().map(|(_, g)| g.len()).sum() } else { c.groups.len() };
    }
    Ok(Report { pages, originals: out.originals, path: dest.into(), chapters: parts.len() })
}

struct Writer<'a> {
    p: &'a Project,
    format: Format,
    opts: &'a Options,
    originals: Vec<i64>,
    done: usize,
    on: &'a mut dyn FnMut(usize),
}

impl Writer<'_> {
    fn load(&mut self, g: &[Page]) -> Result<RgbImage> {
        let img = self.opts.apply(load(self.p, g, self.opts.cleaned, &mut self.originals)?);
        self.done += 1;
        (self.on)(self.done);
        Ok(img)
    }

    /// Writes one folder of pictures or one file.
    fn write(&mut self, dest: &Path, title: &str, groups: &Numbered, shift: i64) -> Result<()> {
        let (p, opts) = (self.p, self.opts);
        match self.format {
            Format::Json | Format::Txt => {
                let mut pages: Vec<Page> = groups.iter().flat_map(|(_, g)| g.iter().cloned()).collect();
                pages.iter_mut().for_each(|pg| pg.seq -= shift);
                let s = if self.format == Format::Json { script_json(p, title, &pages)? } else { script_text(p, title, &pages)? };
                util::write_atomic(dest, s.as_bytes())?;
            }
            Format::Cbz => {
                let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
                let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
                for (n, g) in groups {
                    let img = self.load(g)?;
                    z.start_file(format!("{n:04}.jpg"), o)?;
                    z.write_all(&opts.jpeg(&img)?)?;
                }
                util::write_atomic(dest, &z.finish()?.into_inner())?;
            }
            Format::Pdf => {
                let mut pdf = Pdf::new();
                for (_, g) in groups {
                    // The page keeps its printed size whatever the picture's resolution.
                    // PDF pictures here are RGB, so grey pages are written as RGB.
                    let img = self.load(g)?;
                    pdf.page(img.width(), img.height(), g[0].width_pt, &util::jpeg(&img, opts.quality.clamp(1, 100))?);
                }
                util::write_atomic(dest, &pdf.finish())?;
            }
            Format::Epub => {
                let mut pics = Vec::new();
                for (_, g) in groups {
                    let img = self.load(g)?;
                    pics.push((img.width(), img.height(), opts.jpeg(&img)?));
                }
                let prof = p.profile()?;
                let rtl = prof.reading_order == crate::profile::ReadingOrder::RightToLeft;
                util::write_atomic(dest, &comic_epub(title, &prof.target_lang, rtl, &pics)?)?;
            }
            Format::Png | Format::Jpg | Format::Webp => {
                std::fs::create_dir_all(dest)?;
                for (n, g) in groups {
                    let img = self.load(g)?;
                    let b = match self.format {
                        Format::Jpg => opts.jpeg(&img)?,
                        f => {
                            let mut b = Cursor::new(Vec::new());
                            img.write_to(&mut b, if f == Format::Png { ImageFormat::Png } else { ImageFormat::WebP })?;
                            b.into_inner()
                        }
                    };
                    util::write_atomic(&dest.join(format!("{n:04}.{}", self.format.ext())), &b)?;
                }
            }
        }
        Ok(())
    }
}

/// A fixed-layout EPUB 3: one page per screen, in the comic's reading
/// direction.
fn comic_epub(title: &str, lang: &str, rtl: bool, pics: &[(u32, u32, Vec<u8>)]) -> Result<Vec<u8>> {
    use crate::novel::write::{esc, uuid_from};
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let deflated = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    z.start_file("mimetype", stored)?;
    z.write_all(b"application/epub+zip")?;
    z.start_file("META-INF/container.xml", deflated)?;
    z.write_all(
        br#"<?xml version="1.0" encoding="utf-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
<rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>
"#,
    )?;
    let (mut manifest, mut spine) = (String::new(), String::new());
    for (i, (w, h, jpg)) in pics.iter().enumerate() {
        let n = i + 1;
        z.start_file(format!("OEBPS/images/p{n:04}.jpg"), stored)?;
        z.write_all(jpg)?;
        z.start_file(format!("OEBPS/p{n:04}.xhtml"), deflated)?;
        z.write_all(
            format!(
                "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!DOCTYPE html>\n<html xmlns=\"http://www.w3.org/1999/xhtml\" lang=\"{l}\" xml:lang=\"{l}\">\n<head>\n<meta charset=\"utf-8\"/>\n<meta name=\"viewport\" content=\"width={w}, height={h}\"/>\n<title>{n}</title>\n<style>html,body{{margin:0;padding:0}}img{{display:block;width:{w}px;height:{h}px}}</style>\n</head>\n<body><img src=\"images/p{n:04}.jpg\" alt=\"\"/></body>\n</html>\n",
                l = esc(lang)
            )
            .as_bytes(),
        )?;
        let cover = if n == 1 { " properties=\"cover-image\"" } else { "" };
        manifest.push_str(&format!(
            "<item id=\"p{n}\" href=\"p{n:04}.xhtml\" media-type=\"application/xhtml+xml\"/>\n<item id=\"i{n}\" href=\"images/p{n:04}.jpg\" media-type=\"image/jpeg\"{cover}/>\n"
        ));
        spine.push_str(&format!("<itemref idref=\"p{n}\"/>\n"));
    }
    z.start_file("OEBPS/nav.xhtml", deflated)?;
    z.write_all(
        format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!DOCTYPE html>\n<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\">\n<head><meta charset=\"utf-8\"/><title>{t}</title></head>\n<body><nav epub:type=\"toc\"><ol><li><a href=\"p0001.xhtml\">{t}</a></li></ol></nav></body>\n</html>\n",
            t = esc(title)
        )
        .as_bytes(),
    )?;
    let modified = util::now().split('.').next().unwrap_or_default().trim_end_matches('Z').to_string() + "Z";
    let id = format!("urn:uuid:{}", uuid_from(&format!("{title}\0{lang}\0{}", pics.len())));
    z.start_file("OEBPS/content.opf", deflated)?;
    z.write_all(
        format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id" xml:lang="{l}">
<metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
<dc:identifier id="id">{id}</dc:identifier>
<dc:title>{t}</dc:title>
<dc:language>{l}</dc:language>
<meta property="dcterms:modified">{modified}</meta>
<meta property="rendition:layout">pre-paginated</meta>
<meta property="rendition:spread">landscape</meta>
<meta name="cover" content="i1"/>
<meta name="fixed-layout" content="true"/>
<meta name="book-type" content="comic"/>
<meta name="primary-writing-mode" content="{mode}"/>
</metadata>
<manifest>
<item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
{manifest}</manifest>
<spine page-progression-direction="{dir}">
{spine}</spine>
</package>
"#,
            l = esc(lang),
            t = esc(title),
            dir = if rtl { "rtl" } else { "ltr" },
            mode = if rtl { "horizontal-rl" } else { "horizontal-lr" },
        )
        .as_bytes(),
    )?;
    Ok(z.finish()?.into_inner())
}

fn script_json(p: &Project, title: &str, pages: &[Page]) -> Result<String> {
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
        &json!({"project": title, "source_lang": prof.source_lang, "target_lang": prof.target_lang, "pages": out}),
    )?)
}

fn script_text(p: &Project, title: &str, pages: &[Page]) -> Result<String> {
    let mut s = format!("{title}\n");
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
    use crate::project::Output;

    #[test]
    fn comic_epubs_and_e_reader_pages() {
        let d = tempfile::tempdir().unwrap();
        let p = Project::create(&d.path().join("p"), &Profile::default()).unwrap();
        for (i, (w, h)) in [(800, 1200), (1600, 1200)].into_iter().enumerate() {
            let rel = format!("prepared/{:04}.png", i + 1);
            let img = RgbImage::from_pixel(w, h, Rgb([200, 30, 30]));
            util::save_png(&p.dir().join(&rel), &image::DynamicImage::ImageRgb8(img)).unwrap();
            p.add_page("source/x.png", Some(&rel), (w, h), "x", None).unwrap();
        }
        let opts = Options { fit: Some((400, 500)), grey: true, quality: 80, ..Options::default() };
        let out = d.path().join("j");
        export_with(&p, Format::Jpg, &out, &opts, &mut |_| {}).unwrap();
        let a = util::load_rgb(&out.join("0001.jpg")).unwrap();
        assert_eq!(a.dimensions(), (333, 500));
        let px = a.get_pixel(10, 10);
        assert!(px[0].abs_diff(px[1]) < 3, "grey");
        // A wide page fits the screen turned sideways.
        assert_eq!(util::load_rgb(&out.join("0002.jpg")).unwrap().dimensions(), (500, 375));

        let e = d.path().join("c.epub");
        export_with(&p, Format::Epub, &e, &opts, &mut |_| {}).unwrap();
        let mut z = zip::ZipArchive::new(std::fs::File::open(&e).unwrap()).unwrap();
        assert_eq!(z.by_index(0).unwrap().name().unwrap(), "mimetype");
        let mut opf = String::new();
        std::io::Read::read_to_string(&mut z.by_name("OEBPS/content.opf").unwrap(), &mut opf).unwrap();
        assert!(opf.contains("pre-paginated") && opf.contains("page-progression-direction=\"rtl\""));
        assert!(z.by_name("OEBPS/images/p0002.jpg").is_ok());
        // The comic importer reads it back in order.
        let p2 = Project::create(&d.path().join("p2"), &Profile::default()).unwrap();
        let r = crate::import::import(&p2, &[e], None, &Default::default(), &mut |_| {}).unwrap();
        assert_eq!(r.pages, 2);
    }

    #[test]
    fn page_ranges_read_like_a_print_dialog() {
        assert_eq!(parse_range("2, 4, 6, 10-12", 31).unwrap(), [2, 4, 6, 10, 11, 12]);
        assert_eq!(parse_range("10 – 12;3 3", 31).unwrap(), [3, 10, 11, 12]);
        assert_eq!(parse_range("29-", 31).unwrap(), [29, 30, 31]);
        assert_eq!(parse_range("-2", 31).unwrap(), [1, 2]);
        for bad in ["", "x", "5-3", "0", "40", "2-40", "1.5"] {
            assert!(parse_range(bad, 31).is_err(), "{bad}");
        }
        assert_eq!(Pages::parse(" Translated "), Pages::Translated);
        assert_eq!(Pages::parse(""), Pages::All);
        assert_eq!(Pages::parse("1-3"), Pages::Range("1-3".into()));
        // As the app sends them.
        let o: Options = serde_json::from_str(r#"{"fit":null,"grey":false,"quality":90,"pages":{"range":"5, 9-12"}}"#).unwrap();
        assert_eq!(o.pages, Pages::Range("5, 9-12".into()));
        let o: Options = serde_json::from_str(r#"{"pages":"translated"}"#).unwrap();
        assert_eq!((o.pages, o.quality), (Pages::Translated, 92));
    }

    #[test]
    fn only_chosen_or_translated_pages_are_exported() {
        let d = tempfile::tempdir().unwrap();
        let p = Project::create(&d.path().join("p"), &Profile::default()).unwrap();
        for i in 0..9 {
            let rel = format!("prepared/{:04}.png", i + 1);
            let img = RgbImage::from_pixel(40, 60, Rgb([i as u8 * 20; 3]));
            util::save_png(&p.dir().join(&rel), &image::DynamicImage::ImageRgb8(img)).unwrap();
            p.add_page("source/x.png", Some(&rel), (40, 60), "x", None).unwrap();
        }
        // Pages 5 and 7 are lettered.
        for pg in p.pages().unwrap().iter().filter(|pg| [5, 7].contains(&pg.seq)) {
            let img = RgbImage::from_pixel(40, 60, Rgb([250; 3]));
            util::save_png(&p.file("output", pg), &image::DynamicImage::ImageRgb8(img)).unwrap();
            let ok = Output {
                input_hash: "h".into(),
                model_id: "m".into(),
                status: "ok".into(),
                error: None,
                finished_at: "now".into(),
            };
            p.set_output(pg.id, Stage::Typeset, &ok).unwrap();
        }
        let run = |pages: Pages, f: Format, name: &str| {
            export_with(&p, f, &d.path().join(name), &Options { pages, ..Options::default() }, &mut |_| {})
        };
        let r = run(Pages::Translated, Format::Png, "t").unwrap();
        assert_eq!((r.pages, r.originals.len()), (2, 0));
        let mut names: Vec<String> =
            std::fs::read_dir(d.path().join("t")).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names, ["0005.png", "0007.png"]);
        assert_eq!(util::load_rgb(&d.path().join("t/0005.png")).unwrap().get_pixel(1, 1)[0], 250);

        let r = run(Pages::Range("2, 7-8".into()), Format::Cbz, "r.cbz").unwrap();
        assert_eq!((r.pages, r.originals), (3, vec![2, 8]));
        let z = zip::ZipArchive::new(std::fs::File::open(d.path().join("r.cbz")).unwrap()).unwrap();
        let mut names: Vec<String> = z.file_names().map(|n| n.unwrap().into_owned()).collect();
        names.sort();
        assert_eq!(names, ["0002.jpg", "0007.jpg", "0008.jpg"]);

        // Page 3 is cleaned but not lettered.
        let pg = p.pages().unwrap()[2].clone();
        util::save_png(&p.file("clean", &pg), &image::DynamicImage::ImageRgb8(RgbImage::from_pixel(40, 60, Rgb([99; 3])))).unwrap();
        let ok = p.output(p.pages().unwrap()[4].id, Stage::Typeset).unwrap().unwrap();
        p.set_output(pg.id, Stage::Inpaint, &ok).unwrap();
        let opts = Options { pages: Pages::Translated, cleaned: true, ..Options::default() };
        let r = export_with(&p, Format::Png, &d.path().join("c"), &opts, &mut |_| {}).unwrap();
        assert_eq!((r.pages, r.originals.len()), (1, 0));
        assert_eq!(util::load_rgb(&d.path().join("c/0003.png")).unwrap().get_pixel(1, 1)[0], 99);

        // Everything still exports as before, numbered from 1.
        assert_eq!(run(Pages::All, Format::Cbz, "a.cbz").unwrap().pages, 9);
        assert!(run(Pages::Range("12".into()), Format::Cbz, "x.cbz").is_err());
        let s = run(Pages::Range("5".into()), Format::Json, "s.json").unwrap();
        assert_eq!(s.pages, 1);
    }

    fn files_in(d: &Path) -> Vec<String> {
        fn walk(top: &Path, d: &Path, out: &mut Vec<String>) {
            for e in std::fs::read_dir(d).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    walk(top, &p, out);
                } else {
                    out.push(p.strip_prefix(top).unwrap().to_string_lossy().replace('\\', "/"));
                }
            }
        }
        let mut out = Vec::new();
        walk(d, d, &mut out);
        out.sort();
        out
    }

    #[test]
    fn chapters_are_exported_separately() {
        let d = tempfile::tempdir().unwrap();
        let p = Project::create(&d.path().join("Series project"), &Profile::default()).unwrap();
        // Hostile and awkward names stay inside the export folder. The third
        // and fourth pages are one strip.
        let from = [Some("Ch 1"), Some("Ch 1"), Some("Vol 2/Ch: 2."), Some("Vol 2/Ch: 2."), Some("Vol 2/Ch: 2."), Some("../../con"), None, Some("CH 1")];
        let mut set = Vec::new();
        for (i, c) in from.iter().enumerate() {
            let rel = format!("prepared/{:04}.png", i + 1);
            let img = RgbImage::from_pixel(40, 60, Rgb([i as u8 * 20; 3]));
            util::save_png(&p.dir().join(&rel), &image::DynamicImage::ImageRgb8(img)).unwrap();
            let strip = [2, 3].contains(&i).then_some(3);
            set.push((p.add_page("source/x.png", Some(&rel), (40, 60), "x", strip).unwrap(), c.map(String::from)));
        }
        let run = |f: Format, pages: Pages, name: &str| {
            let o = Options { pages, by_chapter: true, ..Options::default() };
            export_with(&p, f, &d.path().join(name), &o, &mut |_| {})
        };
        assert!(run(Format::Png, Pages::All, "none").is_err(), "no chapters known");
        p.set_chapters(&set).unwrap();

        let r = run(Format::Png, Pages::All, "png").unwrap();
        assert_eq!((r.pages, r.chapters), (7, 4));
        assert_eq!(
            files_in(&d.path().join("png")),
            ["0001.png", "Ch 1/0001.png", "Ch 1/0002.png", "Ch 1/0003.png", "Vol 2/Ch_ 2/0001.png", "Vol 2/Ch_ 2/0002.png", "_con/0001.png"]
        );
        let shade = |f: &str| util::load_rgb(&d.path().join(f)).unwrap().get_pixel(1, 1)[0];
        assert_eq!((shade("png/Ch 1/0003.png"), shade("png/Vol 2/Ch_ 2/0002.png")), (140, 80));

        // Files are named after the chapter; pages beside the chapters go
        // into one named after the project.
        for f in [Format::Cbz, Format::Pdf, Format::Epub, Format::Txt] {
            let name = f.ext();
            assert_eq!(run(f, Pages::All, name).unwrap().chapters, 4);
            assert_eq!(
                files_in(&d.path().join(name)),
                ["Ch 1", "Series", "Vol 2/Ch_ 2", "_con"].map(|n| format!("{n}.{name}"))
            );
        }
        // A selection keeps its numbers within the chapter.
        let r = run(Format::Jpg, Pages::Range("2, 5".into()), "some").unwrap();
        assert_eq!((r.pages, r.chapters, r.originals), (2, 2, vec![2, 5]));
        assert_eq!(files_in(&d.path().join("some")), ["Ch 1/0002.jpg", "Vol 2/Ch_ 2/0002.jpg"]);
        run(Format::Json, Pages::Range("5".into()), "json").unwrap();
        let s = std::fs::read_to_string(d.path().join("json/Vol 2/Ch_ 2.json")).unwrap();
        assert!(s.contains("\"page\": 3"), "{s}");
    }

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
