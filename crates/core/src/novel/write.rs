//! Writes a translated novel: EPUB, Word (.docx), plain text, Markdown or a
//! single HTML file. Paragraphs not yet translated are written in the
//! original language, and counted in the report.

use std::{
    io::{Cursor, Write},
    path::{Path, PathBuf},
};

use anyhow::{ensure, Result};
use base64::Engine as _;
use serde::{Deserialize, Serialize};

use super::{Block, Kind, Novel};
use crate::util;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Epub,
    Docx,
    Txt,
    Md,
    Html,
}

impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Format::Epub => "epub",
            Format::Docx => "docx",
            Format::Txt => "txt",
            Format::Md => "md",
            Format::Html => "html",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub path: PathBuf,
    pub chapters: usize,
    /// Paragraphs written in the original language.
    pub untranslated: usize,
}

struct Ch {
    title: String,
    blocks: Vec<Block>,
}

/// One paragraph as written: the translation, and the original when the
/// export shows both.
struct Text<'a> {
    main: &'a str,
    original: Option<&'a str>,
}

fn text_of(b: &Block, bilingual: bool) -> Text<'_> {
    match (b.target.is_empty(), bilingual) {
        (true, _) => Text { main: &b.source, original: None },
        (false, true) => Text { main: &b.target, original: Some(&b.source) },
        (false, false) => Text { main: &b.target, original: None },
    }
}

fn chapters(n: &Novel, lang: &str) -> Result<(Vec<Ch>, usize)> {
    let mut out: Vec<Ch> = Vec::new();
    let mut untranslated = 0;
    let all = n.blocks_in(None, lang)?;
    for c in n.chapters()? {
        let blocks: Vec<Block> = all.iter().filter(|b| b.chapter_id == c.id).cloned().collect();
        untranslated += blocks.iter().filter(|b| b.kind.is_text() && b.target.is_empty()).count();
        let title = blocks
            .iter()
            .find(|b| b.kind == Kind::H)
            .map(|b| if b.target.is_empty() { b.source.clone() } else { b.target.clone() })
            .unwrap_or(c.title);
        out.push(Ch { title, blocks });
    }
    Ok((out, untranslated))
}

pub fn export(n: &Novel, format: Format, dest: &Path, lang: &str, bilingual: bool) -> Result<Report> {
    let (chs, untranslated) = chapters(n, lang)?;
    ensure!(!chs.is_empty(), "The book has no chapters.");
    let title = n.title()?;
    let source_lang = n.profile()?.source_lang;
    let bytes = match format {
        Format::Txt => txt(&chs, bilingual).into_bytes(),
        Format::Md => md(n, &chs, dest, bilingual)?.into_bytes(),
        Format::Html => html(n, &title, lang, &source_lang, &chs, bilingual)?.into_bytes(),
        Format::Epub => epub(n, &title, lang, &source_lang, &chs, bilingual)?,
        Format::Docx => docx(&title, &chs, bilingual)?,
    };
    util::write_atomic(dest, &bytes)?;
    Ok(Report { path: dest.into(), chapters: chs.len(), untranslated })
}

// ------------------------------------------------------------ plain text

fn txt(chs: &[Ch], bilingual: bool) -> String {
    let mut s = String::new();
    for (i, c) in chs.iter().enumerate() {
        if i > 0 {
            s.push_str("\n\n");
        }
        for b in &c.blocks {
            let t = text_of(b, bilingual);
            match b.kind {
                Kind::Img => continue,
                Kind::Hr => s.push_str("* * *\n\n"),
                Kind::H | Kind::P => {
                    if let Some(o) = t.original {
                        s.push_str(o);
                        s.push('\n');
                    }
                    s.push_str(t.main);
                    s.push_str("\n\n");
                }
            }
        }
    }
    s.trim_end().to_string() + "\n"
}

fn md(n: &Novel, chs: &[Ch], dest: &Path, bilingual: bool) -> Result<String> {
    let stem = dest.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or("book".into());
    let pics = format!("{stem}_images");
    let mut s = String::new();
    for c in chs {
        let mut first = true;
        for b in &c.blocks {
            let t = text_of(b, bilingual);
            match b.kind {
                Kind::H => {
                    s.push_str(if first { "# " } else { "## " });
                    s.push_str(t.main.lines().next().unwrap_or(""));
                    s.push_str("\n\n");
                }
                Kind::P => {
                    if let Some(o) = t.original {
                        s.push_str(&format!("> {}\n\n", o.replace('\n', "  \n> ")));
                    }
                    s.push_str(&t.main.replace('\n', "  \n"));
                    s.push_str("\n\n");
                }
                Kind::Hr => s.push_str("---\n\n"),
                Kind::Img => {
                    if let Some(p) = n.image_path(&b.source) {
                        let dir = dest.with_file_name(&pics);
                        std::fs::create_dir_all(&dir)?;
                        std::fs::copy(p, dir.join(&b.source))?;
                        s.push_str(&format!("![]({pics}/{})\n\n", b.source));
                    }
                }
            }
            first = false;
        }
    }
    Ok(s)
}

// ------------------------------------------------------------------ HTML

pub fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            c => o.push(c),
        }
    }
    o
}

fn lines(s: &str) -> String {
    s.lines().map(esc).collect::<Vec<_>>().join("<br/>")
}

const CSS: &str = "body{font-family:serif;line-height:1.6;margin:0 5%}
h1,h2{text-align:center;margin:1.5em 0 1em}
p{margin:0;text-indent:1em}
p.orig{color:#777;font-size:.9em;text-indent:0;margin-top:.6em}
p.orig+p{text-indent:0}
hr{border:0;text-align:center;margin:1.2em 0}
hr:after{content:'* * *'}
div.pic{text-align:center;margin:1em 0;text-indent:0}
div.pic img{max-width:100%;max-height:95vh}
";

/// A chapter's body. `src` gives a picture's address.
fn body(c: &Ch, source_lang: &str, bilingual: bool, src: &mut dyn FnMut(&str) -> Option<String>) -> String {
    let mut s = String::new();
    let mut first = true;
    for b in &c.blocks {
        let t = text_of(b, bilingual);
        let orig = |s: &mut String| {
            if let Some(o) = t.original {
                s.push_str(&format!("<p class=\"orig\" lang=\"{}\">{}</p>\n", esc(source_lang), lines(o)));
            }
        };
        match b.kind {
            Kind::H => {
                let tag = if first { "h1" } else { "h2" };
                orig(&mut s);
                s.push_str(&format!("<{tag}>{}</{tag}>\n", lines(t.main)));
            }
            Kind::P => {
                orig(&mut s);
                s.push_str(&format!("<p>{}</p>\n", lines(t.main)));
            }
            Kind::Hr => s.push_str("<hr/>\n"),
            Kind::Img => {
                if let Some(a) = src(&b.source) {
                    s.push_str(&format!("<div class=\"pic\"><img src=\"{}\" alt=\"\"/></div>\n", esc(&a)));
                }
            }
        }
        first = false;
    }
    if !c.blocks.first().is_some_and(|b| b.kind == Kind::H) {
        s = format!("<h1>{}</h1>\n{s}", esc(&c.title));
    }
    s
}

fn mime(file: &str) -> &'static str {
    match file.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "avif" => "image/avif",
        _ => "image/jpeg",
    }
}

fn html(n: &Novel, title: &str, lang: &str, source_lang: &str, chs: &[Ch], bilingual: bool) -> Result<String> {
    let mut s = format!(
        "<!DOCTYPE html>\n<html lang=\"{}\">\n<head>\n<meta charset=\"utf-8\"/>\n<title>{}</title>\n<style>\n{CSS}</style>\n</head>\n<body>\n",
        esc(lang),
        esc(title)
    );
    for c in chs {
        s.push_str("<section>\n");
        s.push_str(&body(c, source_lang, bilingual, &mut |f| {
            let b = std::fs::read(n.image_path(f)?).ok()?;
            Some(format!("data:{};base64,{}", mime(f), base64::engine::general_purpose::STANDARD.encode(b)))
        }));
        s.push_str("</section>\n");
    }
    s.push_str("</body>\n</html>\n");
    Ok(s)
}

// ------------------------------------------------------------------ EPUB

fn xhtml(title: &str, lang: &str, inner: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!DOCTYPE html>\n<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\" lang=\"{l}\" xml:lang=\"{l}\">\n<head>\n<meta charset=\"utf-8\"/>\n<title>{}</title>\n<link rel=\"stylesheet\" type=\"text/css\" href=\"style.css\"/>\n</head>\n<body>\n{inner}</body>\n</html>\n",
        esc(title),
        l = esc(lang)
    )
}

fn epub(n: &Novel, title: &str, lang: &str, source_lang: &str, chs: &[Ch], bilingual: bool) -> Result<Vec<u8>> {
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let deflated = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    // The first entry, uncompressed, says what the file is.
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
    let mut manifest = String::new();
    let mut spine = String::new();
    let mut nav = String::new();
    let mut ncx = String::new();
    let mut pics: Vec<String> = Vec::new();
    for (i, c) in chs.iter().enumerate() {
        let file = format!("c{:04}.xhtml", i + 1);
        let inner = body(c, source_lang, bilingual, &mut |f| {
            n.image_path(f)?;
            if !pics.iter().any(|p| p == f) {
                pics.push(f.to_string());
            }
            Some(format!("images/{f}"))
        });
        z.start_file(format!("OEBPS/{file}"), deflated)?;
        z.write_all(xhtml(&c.title, lang, &inner).as_bytes())?;
        manifest.push_str(&format!("<item id=\"c{}\" href=\"{file}\" media-type=\"application/xhtml+xml\"/>\n", i + 1));
        spine.push_str(&format!("<itemref idref=\"c{}\"/>\n", i + 1));
        nav.push_str(&format!("<li><a href=\"{file}\">{}</a></li>\n", esc(&c.title)));
        ncx.push_str(&format!(
            "<navPoint id=\"n{0}\" playOrder=\"{0}\"><navLabel><text>{1}</text></navLabel><content src=\"{file}\"/></navPoint>\n",
            i + 1,
            esc(&c.title)
        ));
    }
    for (i, f) in pics.iter().enumerate() {
        let Some(p) = n.image_path(f) else { continue };
        z.start_file(format!("OEBPS/images/{f}"), stored)?;
        z.write_all(&std::fs::read(p)?)?;
        manifest.push_str(&format!("<item id=\"i{}\" href=\"images/{f}\" media-type=\"{}\"/>\n", i + 1, mime(f)));
    }
    z.start_file("OEBPS/style.css", deflated)?;
    z.write_all(CSS.as_bytes())?;
    z.start_file("OEBPS/nav.xhtml", deflated)?;
    z.write_all(xhtml(title, lang, &format!("<nav epub:type=\"toc\" id=\"toc\">\n<h1>{}</h1>\n<ol>\n{nav}</ol>\n</nav>\n", esc(title))).as_bytes())?;
    let id = format!("urn:uuid:{}", uuid_from(&format!("{title}\0{lang}\0{}", n.dir().display())));
    z.start_file("OEBPS/toc.ncx", deflated)?;
    z.write_all(
        format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<ncx xmlns=\"http://www.daisy.org/z3986/2005/ncx/\" version=\"2005-1\">\n<head><meta name=\"dtb:uid\" content=\"{id}\"/></head>\n<docTitle><text>{}</text></docTitle>\n<navMap>\n{ncx}</navMap>\n</ncx>\n",
            esc(title)
        )
        .as_bytes(),
    )?;
    let modified = util::now().split('.').next().unwrap_or_default().trim_end_matches('Z').to_string() + "Z";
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
</metadata>
<manifest>
<item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
<item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
<item id="css" href="style.css" media-type="text/css"/>
{manifest}</manifest>
<spine toc="ncx">
{spine}</spine>
</package>
"#,
            l = esc(lang),
            t = esc(title)
        )
        .as_bytes(),
    )?;
    Ok(z.finish()?.into_inner())
}

/// A stable identifier for the book, shaped like a UUID.
pub(crate) fn uuid_from(s: &str) -> String {
    let h = util::sha256(s.as_bytes());
    format!("{}-{}-5{}-a{}-{}", &h[0..8], &h[8..12], &h[13..16], &h[17..20], &h[20..32])
}

// ------------------------------------------------------------------ Word

fn docx(title: &str, chs: &[Ch], bilingual: bool) -> Result<Vec<u8>> {
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let files: [(&str, String); 5] = [
        (
            "[Content_Types].xml",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
<Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
<Override PartName="/docProps/core.xml" ContentType="application/vnd.openxmlformats-package.core-properties+xml"/>
</Types>
"#
            .into(),
        ),
        (
            "_rels/.rels",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>
</Relationships>
"#
            .into(),
        ),
        (
            "word/_rels/document.xml.rels",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>
"#
            .into(),
        ),
        (
            "docProps/core.xml",
            format!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>{}</dc:title></cp:coreProperties>
"#,
                esc(title)
            ),
        ),
        (
            "word/styles.xml",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii="Georgia" w:hAnsi="Georgia" w:eastAsia="Yu Mincho"/><w:sz w:val="24"/></w:rPr></w:rPrDefault>
<w:pPrDefault><w:pPr><w:spacing w:after="120" w:line="300" w:lineRule="auto"/></w:pPr></w:pPrDefault></w:docDefaults>
<w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:pPr><w:ind w:firstLine="360"/></w:pPr></w:style>
<w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:pPr><w:keepNext/><w:spacing w:before="480" w:after="360"/><w:ind w:firstLine="0"/><w:jc w:val="center"/><w:outlineLvl w:val="0"/></w:pPr><w:rPr><w:b/><w:sz w:val="36"/></w:rPr></w:style>
<w:style w:type="paragraph" w:styleId="Heading2"><w:name w:val="heading 2"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:pPr><w:keepNext/><w:spacing w:before="360" w:after="240"/><w:ind w:firstLine="0"/><w:jc w:val="center"/><w:outlineLvl w:val="1"/></w:pPr><w:rPr><w:b/><w:sz w:val="28"/></w:rPr></w:style>
<w:style w:type="paragraph" w:customStyle="1" w:styleId="Original"><w:name w:val="Original"/><w:basedOn w:val="Normal"/><w:pPr><w:spacing w:before="160" w:after="40"/><w:ind w:firstLine="0"/></w:pPr><w:rPr><w:color w:val="777777"/><w:sz w:val="21"/></w:rPr></w:style>
<w:style w:type="paragraph" w:customStyle="1" w:styleId="Break"><w:name w:val="Scene break"/><w:basedOn w:val="Normal"/><w:pPr><w:ind w:firstLine="0"/><w:jc w:val="center"/></w:pPr></w:style>
</w:styles>
"#
            .into(),
        ),
    ];
    for (name, content) in files {
        z.start_file(name, o)?;
        z.write_all(content.as_bytes())?;
    }
    let para = |style: &str, text: &str, page_break: bool| {
        let mut runs = String::new();
        for (i, l) in text.lines().enumerate() {
            if i > 0 {
                runs.push_str("<w:br/>");
            }
            runs.push_str(&format!("<w:t xml:space=\"preserve\">{}</w:t>", esc(l)));
        }
        let pb = if page_break { "<w:pageBreakBefore/>" } else { "" };
        let st = if style.is_empty() { String::new() } else { format!("<w:pStyle w:val=\"{style}\"/>") };
        format!("<w:p><w:pPr>{st}{pb}</w:pPr><w:r>{runs}</w:r></w:p>\n")
    };
    let mut d = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body>\n",
    );
    for (i, c) in chs.iter().enumerate() {
        let mut first = true;
        if !c.blocks.first().is_some_and(|b| b.kind == Kind::H) {
            d.push_str(&para("Heading1", &c.title, i > 0));
            first = false;
        }
        for b in &c.blocks {
            let t = text_of(b, bilingual);
            if let (Some(o), true) = (t.original, b.kind.is_text()) {
                d.push_str(&para("Original", o, first && i > 0));
            }
            let br = first && i > 0 && t.original.is_none();
            match b.kind {
                Kind::H => d.push_str(&para(if first { "Heading1" } else { "Heading2" }, t.main, br)),
                Kind::P => d.push_str(&para("", t.main, br)),
                Kind::Hr => d.push_str(&para("Break", "* * *", br)),
                Kind::Img => continue,
            }
            first = false;
        }
    }
    d.push_str("<w:sectPr><w:pgSz w:w=\"11906\" w:h=\"16838\"/><w:pgMar w:top=\"1440\" w:right=\"1440\" w:bottom=\"1440\" w:left=\"1440\" w:header=\"708\" w:footer=\"708\" w:gutter=\"0\"/></w:sectPr>\n</w:body></w:document>\n");
    z.start_file("word/document.xml", o)?;
    z.write_all(d.as_bytes())?;
    Ok(z.finish()?.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{novel::read, profile::Profile};

    fn novel(dir: &Path) -> Novel {
        let n = Novel::create(dir, &Profile::default(), "Book & Co").unwrap();
        n.add(read::Book {
            title: None,
            chapters: vec![
                read::Chapter {
                    title: "一".into(),
                    blocks: vec![(Kind::H, "第一章".into()), (Kind::P, "「やあ」".into()), (Kind::Img, "a.png".into()), (Kind::Hr, String::new())],
                },
                read::Chapter { title: "二".into(), blocks: vec![(Kind::P, "終わり<1>".into())] },
            ],
            images: vec![("a.png".into(), vec![137, 80, 78, 71])],
            warnings: vec![],
        })
        .unwrap();
        let b = n.blocks_in(None, "en").unwrap();
        n.save_translations("en", &[(b[0].id, "Chapter One".into()), (b[1].id, "\"Hi.\"".into())]).unwrap();
        n
    }

    #[test]
    fn every_format_is_written_and_reads_back() {
        let d = tempfile::tempdir().unwrap();
        let n = novel(&d.path().join("p"));
        for f in [Format::Epub, Format::Docx, Format::Txt, Format::Md, Format::Html] {
            let out = d.path().join(format!("out.{}", f.extension()));
            let r = export(&n, f, &out, "en", false).unwrap();
            assert_eq!((r.chapters, r.untranslated), (2, 1));
            if matches!(f, Format::Epub | Format::Docx | Format::Html | Format::Txt | Format::Md) && f != Format::Docx {
                // The app's own reader takes the book back.
                let b = read::read(&out).unwrap();
                let text: Vec<String> = b.chapters.iter().flat_map(|c| c.blocks.iter().map(|(_, t)| t.clone())).collect();
                assert!(text.contains(&"\"Hi.\"".to_string()), "{f:?}: {text:?}");
                assert!(text.contains(&"終わり<1>".to_string()), "{f:?}: {text:?}");
            }
        }
        // Word documents read back too.
        let out = d.path().join("b.docx");
        export(&n, Format::Docx, &out, "en", true).unwrap();
        let b = read::read(&out).unwrap();
        let text: Vec<String> = b.chapters.iter().flat_map(|c| c.blocks.iter().map(|(_, t)| t.clone())).collect();
        assert!(text.contains(&"「やあ」".to_string()) && text.contains(&"\"Hi.\"".to_string()), "{text:?}");
        // EPUBs hold their pictures.
        let out = d.path().join("c.epub");
        export(&n, Format::Epub, &out, "en", false).unwrap();
        assert_eq!(read::read(&out).unwrap().images.len(), 1);
    }
}
