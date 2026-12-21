//! Reads a book into chapters of paragraphs: EPUB, Word (.docx), plain
//! text, Markdown and HTML. Files are read as data only: nothing in them is
//! run, and links never leave the book.

use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

use anyhow::{bail, ensure, Context, Result};

use super::Kind;
use crate::import::{epub_locked, epub_spine, folder_of, read_entry, read_text, resolve, xml, Zip, MAX_TEXT};

pub const EXTENSIONS: &[&str] = &["epub", "docx", "txt", "md", "markdown", "html", "htm", "xhtml"];

const MAX_IMAGE: u64 = 30 << 20;
const MAX_FILE: u64 = 64 << 20;

#[derive(Debug, Default)]
pub struct Book {
    pub title: Option<String>,
    pub chapters: Vec<Chapter>,
    /// Pictures by the name blocks use for them.
    pub images: Vec<(String, Vec<u8>)>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Chapter {
    pub title: String,
    pub blocks: Vec<(Kind, String)>,
}

pub fn is_book(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

pub fn read(path: &Path) -> Result<Book> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut book = match ext.as_str() {
        "epub" => epub(path)?,
        "docx" => docx(path)?,
        "txt" => text(&decode(&read_small(path)?), &stem),
        "md" | "markdown" => markdown(&decode(&read_small(path)?), path.parent(), &stem),
        "html" | "htm" | "xhtml" => html_file(&decode(&read_small(path)?), path.parent(), &stem),
        _ => bail!("{} is not a book this app reads (EPUB, DOCX, TXT, Markdown or HTML).", path.display()),
    };
    book.chapters.retain(|c| !c.blocks.is_empty());
    ensure!(!book.chapters.is_empty(), "{} has no text.", path.display());
    for (i, c) in book.chapters.iter_mut().enumerate() {
        if c.title.trim().is_empty() {
            c.title = c.blocks.iter().find(|(k, _)| *k == Kind::H).map(|(_, t)| t.clone()).unwrap_or(format!("{}", i + 1));
        }
    }
    Ok(book)
}

fn read_small(path: &Path) -> Result<Vec<u8>> {
    ensure!(path.metadata()?.len() <= MAX_FILE, "{} is larger than 64 MB.", path.display());
    Ok(std::fs::read(path)?)
}

/// Text in UTF-8, UTF-16 or the older encodings Japanese, Chinese and Korean
/// books are still sold in.
pub fn decode(b: &[u8]) -> String {
    if let Some((enc, bom)) = encoding_rs::Encoding::for_bom(b) {
        return enc.decode_without_bom_handling(&b[bom..]).0.into_owned();
    }
    if let Ok(s) = std::str::from_utf8(b) {
        return s.to_string();
    }
    for enc in [encoding_rs::SHIFT_JIS, encoding_rs::GB18030, encoding_rs::EUC_KR, encoding_rs::BIG5, encoding_rs::EUC_JP] {
        let (s, had_errors) = enc.decode_without_bom_handling(b);
        if !had_errors {
            return s.into_owned();
        }
    }
    encoding_rs::WINDOWS_1252.decode_without_bom_handling(b).0.into_owned()
}

// ------------------------------------------------------------------ text

/// A line that starts a chapter: "Chapter 3", "第三章", "プロローグ", "제1장"…
fn is_chapter_line(line: &str) -> bool {
    let l = line.trim();
    if l.is_empty() || l.chars().count() > 50 {
        return false;
    }
    let low = l.to_lowercase();
    for w in ["chapter", "prologue", "epilogue", "interlude", "afterword", "capítulo", "chapitre", "kapitel", "capitolo", "глава"] {
        if let Some(rest) = low.strip_prefix(w) {
            if rest.is_empty() || rest.starts_with([' ', ':', '.', '-', '　']) || rest.starts_with(|c: char| c.is_ascii_digit()) {
                return true;
            }
        }
    }
    for w in ["プロローグ", "エピローグ", "序章", "終章", "あとがき", "幕間", "序幕", "终章", "尾声", "楔子", "番外", "프롤로그", "에필로그"] {
        if l.starts_with(w) {
            return true;
        }
    }
    let head: String = l.chars().take(14).collect();
    let numbered = |open: char, ends: &[char]| {
        head.starts_with(open) && head.chars().skip(1).take_while(|c| !ends.contains(c)).all(|c| c.is_numeric() || "〇零一二三四五六七八九十百千两 ".contains(c)) && head.chars().any(|c| ends.contains(&c))
    };
    numbered('第', &['章', '話', '话', '回', '部', '幕', '節', '节', '巻', '卷']) || numbered('제', &['장', '화', '부'])
}

/// Plain text: chapters start at chapter lines; paragraphs are separated
/// by blank lines, or are single lines when the text has few blank lines.
fn text(s: &str, stem: &str) -> Book {
    let s = s.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = s.lines().collect();
    // Text wrapped at a fixed width has lines that stop mid-sentence: then
    // blank lines separate paragraphs and wrapped lines are joined.
    // Otherwise every line is a paragraph, as in most Japanese and Chinese
    // web novels.
    let inner: Vec<&str> = lines
        .windows(2)
        .filter(|w| !w[0].trim().is_empty() && !w[1].trim().is_empty() && !is_chapter_line(w[0]))
        .map(|w| w[0].trim())
        .collect();
    let ended = inner.iter().filter(|l| l.ends_with(|c: char| "。！？!?」』）)”\".…:：".contains(c))).count();
    let by_blank = !inner.is_empty() && ended * 2 < inner.len();
    let mut book = Book { title: None, ..Default::default() };
    let mut ch = Chapter::default();
    let mut para: Vec<&str> = Vec::new();
    let flush = |para: &mut Vec<&str>, ch: &mut Chapter| {
        if !para.is_empty() {
            ch.blocks.push((Kind::P, join_wrapped(para)));
            para.clear();
        }
    };
    for line in lines {
        let t = line.trim();
        if is_chapter_line(t) || t.starts_with("# ") {
            flush(&mut para, &mut ch);
            if !ch.blocks.is_empty() {
                book.chapters.push(std::mem::take(&mut ch));
            }
            let title = t.trim_start_matches('#').trim().to_string();
            ch.title = title.clone();
            ch.blocks.push((Kind::H, title));
        } else if t.is_empty() {
            flush(&mut para, &mut ch);
        } else if is_scene_break(t) {
            flush(&mut para, &mut ch);
            ch.blocks.push((Kind::Hr, String::new()));
        } else if by_blank {
            para.push(t);
        } else {
            para.push(line.trim_end());
            flush(&mut para, &mut ch);
        }
    }
    flush(&mut para, &mut ch);
    book.chapters.push(ch);
    if book.chapters.len() == 1 && book.chapters[0].title.is_empty() {
        book.chapters[0].title = stem.to_string();
    }
    book
}

fn is_scene_break(t: &str) -> bool {
    let t: String = t.chars().filter(|c| !c.is_whitespace()).collect();
    t.chars().count() >= 3 && t.chars().all(|c| "*＊◇◆○●■□†~〜─━-=＝#◇".contains(c))
}

/// Joins a paragraph wrapped over several lines: with spaces in spaced
/// scripts, directly in Chinese and Japanese.
fn join_wrapped(lines: &[&str]) -> String {
    let mut out = String::new();
    for l in lines {
        let l = l.trim();
        let cjk = |c: Option<char>| c.is_some_and(|c| matches!(c as u32, 0x3000..=0x9fff | 0xff00..=0xffef));
        if !out.is_empty() && !(cjk(out.chars().last()) && cjk(l.chars().next())) {
            if out.ends_with('-') && l.starts_with(|c: char| c.is_lowercase()) {
                out.pop();
            } else {
                out.push(' ');
            }
        }
        out.push_str(l);
    }
    out
}

// -------------------------------------------------------------- markdown

fn markdown(s: &str, folder: Option<&Path>, stem: &str) -> Book {
    let s = s.replace("\r\n", "\n");
    // The highest heading level used starts chapters.
    let top = s
        .lines()
        .filter_map(|l| {
            let n = l.chars().take_while(|c| *c == '#').count();
            (n > 0 && l[n..].starts_with(' ')).then_some(n)
        })
        .min()
        .unwrap_or(1);
    let mut book = Book::default();
    let mut ch = Chapter::default();
    let mut para: Vec<&str> = Vec::new();
    let mut in_code = false;
    let flush = |para: &mut Vec<&str>, ch: &mut Chapter| {
        if !para.is_empty() {
            ch.blocks.push((Kind::P, join_wrapped(para)));
            para.clear();
        }
    };
    for line in s.lines() {
        let t = line.trim();
        if t.starts_with("```") {
            in_code = !in_code;
            flush(&mut para, &mut ch);
            continue;
        }
        if in_code {
            ch.blocks.push((Kind::P, line.to_string()));
            continue;
        }
        let level = t.chars().take_while(|c| *c == '#').count();
        if level > 0 && t[level..].starts_with(' ') {
            flush(&mut para, &mut ch);
            let title = t[level..].trim().trim_end_matches('#').trim().to_string();
            if level == top {
                if !ch.blocks.is_empty() {
                    book.chapters.push(std::mem::take(&mut ch));
                }
                ch.title = title.clone();
            }
            ch.blocks.push((Kind::H, title));
        } else if t.is_empty() {
            flush(&mut para, &mut ch);
        } else if matches!(t, "---" | "***" | "___" | "* * *") || is_scene_break(t) {
            flush(&mut para, &mut ch);
            ch.blocks.push((Kind::Hr, String::new()));
        } else if let Some(src) = md_image(t) {
            flush(&mut para, &mut ch);
            if let Some((name, bytes)) = folder.and_then(|f| local_image(f, &src)) {
                ch.blocks.push((Kind::Img, name.clone()));
                book.images.push((name, bytes));
            }
        } else {
            para.push(t);
        }
    }
    flush(&mut para, &mut ch);
    book.chapters.push(ch);
    if book.chapters.len() == 1 && book.chapters[0].title.is_empty() {
        book.chapters[0].title = stem.to_string();
    }
    book
}

/// `![alt](src)` alone on a line.
fn md_image(t: &str) -> Option<String> {
    let rest = t.strip_prefix("![")?;
    let i = rest.find("](")?;
    let src = rest[i + 2..].strip_suffix(')')?;
    Some(src.split_whitespace().next()?.to_string())
}

/// A picture beside a Markdown or HTML file, inside its folder only.
fn local_image(folder: &Path, src: &str) -> Option<(String, Vec<u8>)> {
    let rel = resolve("", src)?;
    if !crate::import::is_picture(&rel) {
        return None;
    }
    let path = folder.join(&rel);
    let base = folder.canonicalize().ok()?;
    let real = path.canonicalize().ok()?;
    if !real.starts_with(&base) || real.metadata().ok()?.len() > MAX_IMAGE {
        return None;
    }
    Some((rel, std::fs::read(real).ok()?))
}

// ------------------------------------------------------------------ HTML

/// Blocks of an HTML or XHTML page. `image` turns a picture's `src` into a
/// name the book keeps, or refuses it.
pub fn html_blocks(markup: &str, image: &mut dyn FnMut(&str) -> Option<String>) -> Vec<(Kind, String)> {
    const BLOCK: &[&str] = &[
        "p", "div", "li", "blockquote", "section", "article", "dd", "dt", "figcaption", "pre", "tr", "td", "th", "body",
        "aside", "header", "footer", "table", "ul", "ol", "dl", "figure", "main", "nav",
    ];
    const SKIP: &[&str] = &["script", "style", "head", "rt", "rp", "title", "noscript", "svg:title", "template"];
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut heading = false;
    let mut skip: Vec<String> = Vec::new();
    let mut pre = 0usize;
    let flush = |buf: &mut String, heading: bool, out: &mut Vec<(Kind, String)>| {
        let t = buf.trim_matches(|c: char| c.is_whitespace() && c != '\u{3000}').trim_end().to_string();
        let t: String = t.lines().map(str::trim_end).collect::<Vec<_>>().join("\n");
        if !t.trim().is_empty() {
            out.push((if heading { Kind::H } else { Kind::P }, t));
        }
        buf.clear();
    };
    let mut rest = markup;
    while !rest.is_empty() {
        let Some(lt) = rest.find('<') else {
            if skip.is_empty() {
                push_text(&mut buf, rest, pre > 0);
            }
            break;
        };
        if skip.is_empty() {
            push_text(&mut buf, &rest[..lt], pre > 0);
        }
        rest = &rest[lt..];
        if let Some(r) = rest.strip_prefix("<!--") {
            rest = r.find("-->").map_or("", |i| &r[i + 3..]);
            continue;
        }
        if let Some(r) = rest.strip_prefix("<![CDATA[") {
            let end = r.find("]]>").unwrap_or(r.len());
            if skip.is_empty() {
                push_text(&mut buf, &r[..end], pre > 0);
            }
            rest = r.get(end + 3..).unwrap_or("");
            continue;
        }
        let end = tag_end(rest);
        let tag = &rest[1..end];
        rest = rest.get(end + 1..).unwrap_or("");
        let closing = tag.starts_with('/');
        let body = tag.trim_start_matches('/');
        let name_len = body.find(|c: char| c.is_whitespace() || c == '/' || c == '>').unwrap_or(body.len());
        let name = body[..name_len].to_ascii_lowercase();
        let self_closing = tag.trim_end().ends_with('/');
        if SKIP.contains(&name.as_str()) {
            if closing {
                if let Some(i) = skip.iter().rposition(|n| *n == name) {
                    skip.truncate(i);
                }
            } else if !self_closing {
                skip.push(name);
            }
            continue;
        }
        if !skip.is_empty() {
            continue;
        }
        let is_heading = name.len() == 2 && name.starts_with('h') && name.as_bytes()[1].is_ascii_digit();
        match name.as_str() {
            "br" => buf.push('\n'),
            "hr" => {
                flush(&mut buf, heading, &mut out);
                out.push((Kind::Hr, String::new()));
            }
            "img" | "image" | "svg:image" => {
                let low = body.to_ascii_lowercase();
                let src = ["src", "xlink:href", "href"].iter().find_map(|a| crate::import::attr_value(&low, body, a));
                if let Some(name) = src.and_then(|s| image(&s)) {
                    flush(&mut buf, heading, &mut out);
                    out.push((Kind::Img, name));
                }
            }
            _ if is_heading => {
                flush(&mut buf, heading, &mut out);
                heading = !closing;
            }
            n if BLOCK.contains(&n) => {
                flush(&mut buf, heading, &mut out);
                if n == "pre" {
                    pre = if closing { pre.saturating_sub(1) } else { pre + 1 };
                }
            }
            _ => {}
        }
    }
    flush(&mut buf, heading, &mut out);
    out
}

/// The `>` that ends a tag, outside quoted attribute values.
fn tag_end(s: &str) -> usize {
    let mut q = None;
    for (i, c) in s.char_indices().skip(1) {
        match (q, c) {
            (None, '"' | '\'') => q = Some(c),
            (Some(o), c) if o == c => q = None,
            (None, '>') => return i,
            _ => {}
        }
    }
    s.len().saturating_sub(1).max(0)
}

fn push_text(buf: &mut String, raw: &str, pre: bool) {
    let t = entities(raw);
    if pre {
        buf.push_str(&t);
        return;
    }
    for c in t.chars() {
        if c.is_whitespace() && c != '\u{3000}' && c != '\u{a0}' {
            if !buf.is_empty() && !buf.ends_with([' ', '\n']) {
                buf.push(' ');
            }
        } else {
            buf.push(c);
        }
    }
}

/// Decodes character references.
pub fn entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(j) = rest.char_indices().take(12).find(|(_, c)| *c == ';').map(|(j, _)| j) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let name = &rest[1..j];
        let c = match name {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some('\u{a0}'),
            "hellip" => Some('…'),
            "mdash" => Some('—'),
            "ndash" => Some('–'),
            "lsquo" => Some('‘'),
            "rsquo" => Some('’'),
            "ldquo" => Some('“'),
            "rdquo" => Some('”'),
            n if n.starts_with("#x") || n.starts_with("#X") => u32::from_str_radix(&n[2..], 16).ok().and_then(char::from_u32),
            n if n.starts_with('#') => n[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match c {
            Some(c) => {
                out.push(c);
                rest = &rest[j + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn html_title(markup: &str) -> Option<String> {
    let low = markup.to_ascii_lowercase();
    let a = low.find("<title")?;
    let a = a + low[a..].find('>')? + 1;
    let b = a + low[a..].find("</title")?;
    let t = entities(markup[a..b].trim());
    (!t.is_empty()).then_some(t)
}

/// One HTML file: chapters split at its highest heading level when it has
/// several of them.
fn html_file(markup: &str, folder: Option<&Path>, stem: &str) -> Book {
    let mut book = Book { title: html_title(markup), ..Default::default() };
    let mut images = Vec::new();
    let blocks = html_blocks(markup, &mut |src| {
        let (name, bytes) = folder.and_then(|f| local_image(f, src))?;
        images.push((name.clone(), bytes));
        Some(name)
    });
    book.images = images;
    book.chapters = split_at_headings(blocks, stem);
    book
}

/// Splits a long run of blocks at headings, when it has more than one.
fn split_at_headings(blocks: Vec<(Kind, String)>, fallback: &str) -> Vec<Chapter> {
    let headings = blocks.iter().filter(|(k, _)| *k == Kind::H).count();
    if headings < 2 {
        let title = blocks.iter().find(|(k, _)| *k == Kind::H).map(|(_, t)| t.clone()).unwrap_or(fallback.to_string());
        return vec![Chapter { title, blocks }];
    }
    let mut out: Vec<Chapter> = Vec::new();
    let mut cur = Chapter::default();
    for (k, t) in blocks {
        if k == Kind::H && cur.blocks.iter().any(|(k, _)| *k != Kind::H) {
            out.push(std::mem::take(&mut cur));
        }
        if k == Kind::H && cur.title.is_empty() {
            cur.title = t.clone();
        }
        cur.blocks.push((k, t));
    }
    out.push(cur);
    out
}

// ------------------------------------------------------------------ EPUB

fn epub(path: &Path) -> Result<Book> {
    let mut z = zip::ZipArchive::new(std::io::BufReader::new(std::fs::File::open(path)?))
        .with_context(|| path.display().to_string())?;
    let mut index = HashMap::new();
    for i in 0..z.len() {
        let e = z.by_index_raw(i)?;
        if let (true, Ok(n)) = (e.is_file(), e.name()) {
            index.insert(n.trim_start_matches("./").to_string(), i);
        }
    }
    let (title, spine) = epub_spine(&mut z, &index).with_context(|| format!("{} could not be read as an EPUB", path.display()))?;
    let locked = epub_locked(&mut z, &index);
    let mut book = Book { title, ..Default::default() };
    let mut taken = HashSet::new();
    for (doc, kind) in spine {
        if !(kind.contains("html") || doc.ends_with("html") || doc.ends_with(".htm")) {
            continue;
        }
        ensure!(!locked.contains(&doc), "{} is protected by DRM. Only DRM-free books can be imported.", path.display());
        let Ok(markup) = read_text(&mut z, &index, &doc) else {
            book.warnings.push(format!("{doc} is listed in the book but missing from it."));
            continue;
        };
        let folder = folder_of(&doc).to_string();
        let mut wanted = Vec::new();
        let blocks = html_blocks(&markup, &mut |src| {
            let p = resolve(&folder, src)?;
            wanted.push(p.clone());
            Some(p)
        });
        for p in wanted {
            if !taken.insert(p.clone()) || locked.contains(&p) {
                continue;
            }
            match index.get(&p).map(|&i| read_entry(&mut z, i, &p, MAX_IMAGE)) {
                Some(Ok(b)) => book.images.push((p, b)),
                _ => book.warnings.push(format!("The picture {p} could not be read.")),
            }
        }
        let have: HashSet<&String> = book.images.iter().map(|(n, _)| n).collect();
        let blocks: Vec<_> = blocks.into_iter().filter(|(k, t)| *k != Kind::Img || have.contains(t)).collect();
        if blocks.is_empty() {
            continue;
        }
        let stem = doc.rsplit('/').next().unwrap_or(&doc).to_string();
        book.chapters.push(Chapter { title: String::new(), blocks });
        let c = book.chapters.last_mut().expect("just pushed");
        c.title = c.blocks.iter().find(|(k, _)| *k == Kind::H).map(|(_, t)| t.clone()).unwrap_or(stem);
    }
    // A text-free book is a comic.
    ensure!(
        book.chapters.iter().any(|c| c.blocks.iter().any(|(k, _)| k.is_text())),
        "{} has no text: it looks like a comic. Open it as a manga or comic project instead.",
        path.display()
    );
    Ok(book)
}

// ------------------------------------------------------------------ Word

fn docx(path: &Path) -> Result<Book> {
    let mut z: Zip = zip::ZipArchive::new(std::io::BufReader::new(std::fs::File::open(path)?))
        .with_context(|| path.display().to_string())?;
    let i = z.index_for_name("word/document.xml").with_context(|| format!("{} is not a Word document", path.display()))?;
    let xml_text = String::from_utf8_lossy(&read_entry(&mut z, i, "word/document.xml", MAX_TEXT * 8)?).into_owned();
    let doc = xml(&xml_text)?;
    let mut book = Book::default();
    let mut ch = Chapter::default();
    let attr = |n: roxmltree::Node, name: &str| n.attributes().find(|a| a.name() == name).map(|a| a.value().to_string());
    for p in doc.descendants().filter(|n| n.tag_name().name() == "p") {
        let style = p
            .descendants()
            .find(|n| n.tag_name().name() == "pStyle")
            .and_then(|n| attr(n, "val"))
            .unwrap_or_default()
            .to_lowercase();
        let mut text = String::new();
        let mut page_break = false;
        for n in p.descendants() {
            match n.tag_name().name() {
                "t" => text.push_str(n.text().unwrap_or("")),
                "tab" if n.parent().is_some_and(|p| p.tag_name().name() == "r") => text.push('\t'),
                "br" => match attr(n, "type").as_deref() {
                    Some("page") => page_break = true,
                    _ => text.push('\n'),
                },
                _ => {}
            }
        }
        let text = text.trim().to_string();
        let title = style == "title" || style == "heading1" || style == "1" || style.starts_with("heading1") || style == "見出し1";
        let heading = title || style.starts_with("heading") || style.starts_with("見出し");
        if title && !text.is_empty() {
            if ch.blocks.iter().any(|(k, _)| *k != Kind::H) {
                book.chapters.push(std::mem::take(&mut ch));
            }
            if style == "title" && book.title.is_none() {
                book.title = Some(text.clone());
            }
            if ch.title.is_empty() {
                ch.title = text.clone();
            }
        }
        if !text.is_empty() {
            let kind = if heading { Kind::H } else if is_scene_break(&text) { Kind::Hr } else { Kind::P };
            ch.blocks.push((kind, if kind == Kind::Hr { String::new() } else { text }));
        }
        let _ = page_break;
    }
    book.chapters.push(ch);
    if book.chapters.len() == 1 {
        let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let blocks = std::mem::take(&mut book.chapters[0].blocks);
        book.chapters = split_at_headings(blocks, &stem);
    }
    Ok(book)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_splits_chapters_and_paragraphs() {
        let s = "第一章　始まり\n\n　朝が来た。\n「おはよう」\n\n第二章\n夜だ。\n";
        let b = text(s, "book");
        assert_eq!(b.chapters.len(), 2);
        assert_eq!(b.chapters[0].title, "第一章　始まり");
        assert_eq!(b.chapters[0].blocks[1..], [(Kind::P, "朝が来た。".to_string()), (Kind::P, "「おはよう」".to_string())]);

        // Paragraphs separated by blank lines, wrapped over lines.
        let s = "Chapter 1\n\nIt was a dark and\nstormy night.\n\nThe end.\n";
        let b = text(s, "book");
        assert_eq!(b.chapters[0].blocks[1].1, "It was a dark and stormy night.");
        assert!(is_chapter_line("第十二話 雨"));
        assert!(is_chapter_line("제3장"));
        assert!(!is_chapter_line("Chapters are long."));
    }

    #[test]
    fn html_drops_furigana_and_keeps_headings_and_pictures() {
        let m = r#"<html><head><title>T</title><style>p{}</style></head><body>
            <h1>第一章</h1><p><ruby>漢字<rt>かんじ</rt></ruby>を&amp;読む。</p>
            <p>一行目<br/>二行目</p><div><img src="../img/a.jpg" alt=""/></div><hr/><p>  </p></body></html>"#;
        let mut seen = Vec::new();
        let b = html_blocks(m, &mut |s| {
            seen.push(s.to_string());
            Some("a".into())
        });
        assert_eq!(
            b,
            [
                (Kind::H, "第一章".into()),
                (Kind::P, "漢字を&読む。".into()),
                (Kind::P, "一行目\n二行目".into()),
                (Kind::Img, "a".into()),
                (Kind::Hr, String::new())
            ]
        );
        assert_eq!(seen, ["../img/a.jpg"]);
    }

    #[test]
    fn old_encodings_are_read() {
        let (sjis, _, _) = encoding_rs::SHIFT_JIS.encode("吾輩は猫である。");
        assert_eq!(decode(&sjis), "吾輩は猫である。");
        assert_eq!(decode("héllo".as_bytes()), "héllo");
    }

    #[test]
    fn markdown_chapters_follow_the_top_heading() {
        let b = markdown("## One\n\nHello\nthere.\n\n### Part\n\n---\n\n## Two\n\nBye.", None, "x");
        assert_eq!(b.chapters.len(), 2);
        assert_eq!(b.chapters[0].blocks, [(Kind::H, "One".into()), (Kind::P, "Hello there.".into()), (Kind::H, "Part".into()), (Kind::Hr, String::new())]);
    }
}
