//! A project folder: SQLite for data, plain files for images.

use std::{
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

use anyhow::{bail, ensure, Context, Result};
use mt_backends::translate::{Character, Term};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::{
    profile::{Profile, SfxPolicy},
    story::{
        self,
        store::{self, story_tables, StoryProject},
    },
    util::now,
};

/// Numbered migrations. Never edit one that has shipped; add another.
const MIGRATIONS: &[&str] = &[
    // 1: the schema from the design document.
    r#"
    CREATE TABLE page (
      id INTEGER PRIMARY KEY, seq INTEGER NOT NULL UNIQUE, source_path TEXT NOT NULL,
      width INTEGER NOT NULL, height INTEGER NOT NULL, sha256 TEXT NOT NULL);
    CREATE TABLE region (
      id INTEGER PRIMARY KEY, page_id INTEGER NOT NULL REFERENCES page(id) ON DELETE CASCADE,
      seq INTEGER NOT NULL, kind TEXT NOT NULL CHECK (kind IN ('bubble_text','free_text','sfx')),
      bbox TEXT NOT NULL, polygon TEXT, direction TEXT CHECK (direction IN ('h','v')),
      skip INTEGER NOT NULL DEFAULT 0, edited INTEGER NOT NULL DEFAULT 0);
    CREATE INDEX region_page ON region(page_id, seq);
    CREATE TABLE region_text (
      region_id INTEGER PRIMARY KEY REFERENCES region(id) ON DELETE CASCADE,
      source_text TEXT, ocr_conf REAL, target_text TEXT,
      source_edited INTEGER NOT NULL DEFAULT 0, target_edited INTEGER NOT NULL DEFAULT 0, style TEXT);
    CREATE TABLE stage_output (
      page_id INTEGER NOT NULL REFERENCES page(id) ON DELETE CASCADE, stage TEXT NOT NULL,
      input_hash TEXT NOT NULL, model_id TEXT NOT NULL,
      status TEXT NOT NULL CHECK (status IN ('ok','failed','stale')),
      error TEXT, finished_at TEXT NOT NULL, PRIMARY KEY (page_id, stage));
    CREATE TABLE glossary (
      id INTEGER PRIMARY KEY, source_term TEXT NOT NULL UNIQUE, target_term TEXT NOT NULL, note TEXT);
    CREATE TABLE character (
      id INTEGER PRIMARY KEY, source_name TEXT NOT NULL UNIQUE, target_name TEXT NOT NULL, voice TEXT);
    CREATE TABLE run (
      id INTEGER PRIMARY KEY, started_at TEXT NOT NULL, finished_at TEXT,
      profile TEXT NOT NULL, egress TEXT NOT NULL);
    "#,
    // 2: what the design left open: bubble outlines, review notes, processed
    //    and sliced pages, hand-painted masks, project settings and undo.
    r#"
    ALTER TABLE page ADD COLUMN prepared_path TEXT;
    ALTER TABLE page ADD COLUMN strip INTEGER;
    ALTER TABLE page ADD COLUMN mask_edited INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE region ADD COLUMN bubble TEXT;
    ALTER TABLE region_text ADD COLUMN review TEXT;
    CREATE TABLE setting (key TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE undo (
      id INTEGER PRIMARY KEY, page_id INTEGER NOT NULL REFERENCES page(id) ON DELETE CASCADE,
      label TEXT NOT NULL, before TEXT NOT NULL, after TEXT NOT NULL, undone INTEGER NOT NULL DEFAULT 0);
    "#,
    // 3: the printed width of pages that came from a PDF, kept on export.
    r#"
    ALTER TABLE page ADD COLUMN width_pt REAL;
    "#,
    // 4: translations into other languages, kept while another is open.
    //    Region rows are rewritten on every edit with the same IDs, so these
    //    rows do not cascade from them; rows of deleted regions are dropped
    //    when their language is opened again.
    r#"
    CREATE TABLE lang_text (
      region_id INTEGER NOT NULL, lang TEXT NOT NULL, target_text TEXT,
      target_edited INTEGER NOT NULL DEFAULT 0, review TEXT, PRIMARY KEY (region_id, lang));
    CREATE TABLE lang_output (
      page_id INTEGER NOT NULL REFERENCES page(id) ON DELETE CASCADE, lang TEXT NOT NULL, stage TEXT NOT NULL,
      input_hash TEXT NOT NULL, model_id TEXT NOT NULL, status TEXT NOT NULL, error TEXT, finished_at TEXT NOT NULL,
      PRIMARY KEY (page_id, lang, stage));
    CREATE TABLE lang_list (
      lang TEXT PRIMARY KEY, glossary TEXT NOT NULL DEFAULT '[]', characters TEXT NOT NULL DEFAULT '[]');
    "#,
    // 5: the story check. `drafted` marks names a model wrote.
    concat!("ALTER TABLE character ADD COLUMN drafted INTEGER NOT NULL DEFAULT 0;", story_tables!()),
    // 6: where each line's lettering went, so it can be moved on the page.
    r#"
    ALTER TABLE region_text ADD COLUMN frame TEXT;
    ALTER TABLE lang_text ADD COLUMN frame TEXT;
    "#,
    // 7: the chapter each page came from: the folder it was in, or its file.
    r#"
    ALTER TABLE page ADD COLUMN chapter TEXT;
    "#,
];

/// Stages whose results belong to one target language.
const PER_LANGUAGE: &str = "('translate', 'typeset')";

/// A language code such as `en`, `pt-br` or `zh-hant`, safe in a folder name.
pub fn valid_lang(code: &str) -> bool {
    let mut parts = code.split('-');
    let first = parts.next().unwrap_or_default();
    (2..=3).contains(&first.len())
        && first.chars().all(|c| c.is_ascii_lowercase())
        && parts.all(|p| (2..=8).contains(&p.len()) && p.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()))
}

/// Languages written in the Latin alphabet, which can share romanized names.
fn latin_script(code: &str) -> bool {
    !matches!(code.split('-').next(), Some("ja" | "zh" | "ko" | "ru" | "uk" | "bg" | "el" | "ar" | "he" | "th" | "hi"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    Detect,
    Ocr,
    Translate,
    Inpaint,
    Typeset,
}

impl Stage {
    pub const ALL: [Stage; 5] = [Self::Detect, Self::Ocr, Self::Translate, Self::Inpaint, Self::Typeset];

    pub fn as_str(self) -> &'static str {
        ["detect", "ocr", "translate", "inpaint", "typeset"][self as usize]
    }

    /// Stages whose saved output this one reads. Without a translation
    /// (`Translate::enabled` off), cleaned pages are lettered as they are.
    pub fn needs(self, translate: bool) -> &'static [Stage] {
        match self {
            Self::Typeset if !translate => &[Self::Inpaint],
            Self::Detect => &[],
            Self::Ocr => &[Self::Detect],
            Self::Translate | Self::Inpaint => &[Self::Ocr],
            Self::Typeset => &[Self::Translate, Self::Inpaint],
        }
    }
}

impl std::str::FromStr for Stage {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s).with_context(|| format!("`{s}` is not a stage"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegionKind {
    BubbleText,
    FreeText,
    Sfx,
}

impl RegionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BubbleText => "bubble_text",
            Self::FreeText => "free_text",
            Self::Sfx => "sfx",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Page {
    pub id: i64,
    pub seq: i64,
    pub source_path: String,
    pub width: u32,
    pub height: u32,
    pub sha256: String,
    pub prepared_path: Option<String>,
    /// Pages with the same number were cut from one long strip.
    pub strip: Option<i64>,
    pub mask_edited: bool,
    /// Printed width in points, for pages imported from a PDF.
    pub width_pt: Option<f32>,
    /// The folder or file the page came from, such as `Volume 1/Chapter 3`.
    /// Only a label: names in it come from outside and are not safe paths.
    pub chapter: Option<String>,
}

/// Per-region overrides; `None` follows the profile.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RegionStyle {
    pub font: Option<String>,
    pub size_pt: Option<f32>,
    pub align: Option<mt_typeset::Align>,
    pub color: Option<[u8; 3]>,
    pub outline: Option<[u8; 3]>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    /// The box the user put the lettering in: x, y, width, height. Reading and
    /// cleaning keep to the region's own box.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<[i32; 4]>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Region {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub page_id: i64,
    #[serde(default)]
    pub seq: i64,
    pub kind: RegionKind,
    /// x, y, width, height in page pixels.
    pub bbox: [i32; 4],
    #[serde(default)]
    pub bubble: Option<[i32; 4]>,
    /// "h" or "v".
    #[serde(default = "vertical")]
    pub direction: String,
    #[serde(default)]
    pub skip: bool,
    #[serde(default)]
    pub edited: bool,
    #[serde(default)]
    pub source_text: String,
    #[serde(default)]
    pub ocr_conf: Option<f64>,
    #[serde(default)]
    pub target_text: String,
    #[serde(default)]
    pub source_edited: bool,
    #[serde(default)]
    pub target_edited: bool,
    #[serde(default)]
    pub style: RegionStyle,
    /// Why this region needs a look, if it does.
    #[serde(default)]
    pub review: Option<String>,
    /// Around the finished lettering: x, y, width, height.
    #[serde(default)]
    pub frame: Option<[i32; 4]>,
}

fn vertical() -> String {
    "v".into()
}

impl Region {
    pub fn new(kind: RegionKind, bbox: [i32; 4]) -> Self {
        Self {
            id: 0,
            page_id: 0,
            seq: 0,
            kind,
            bbox,
            bubble: None,
            direction: if bbox[2] > bbox[3] * 3 / 2 { "h" } else { "v" }.into(),
            skip: false,
            edited: false,
            source_text: String::new(),
            ocr_conf: None,
            target_text: String::new(),
            source_edited: false,
            target_edited: false,
            style: RegionStyle::default(),
            review: None,
            frame: None,
        }
    }

    /// What the user should look at, if anything.
    pub fn issues(&self, p: &Profile) -> Vec<String> {
        let mut v = Vec::new();
        let left = self.kind == RegionKind::Sfx && p.style.sfx == SfxPolicy::Leave;
        if self.skip || left || self.source_text.is_empty() {
            return v;
        }
        if !self.source_edited && self.ocr_conf.is_some_and(|c| c < crate::stages::LOW_CONFIDENCE) {
            v.push(format!("OCR is unsure about \u{201c}{}\u{201d}.", self.source_text));
        }
        if p.translate.enabled && self.target_text.trim().is_empty() {
            v.push("There is no translation.".into());
        }
        v.extend(self.review.clone());
        v
    }

    /// Touched by the user in any way, so detection must not drop it.
    pub fn is_users(&self) -> bool {
        self.edited || self.source_edited || self.target_edited || self.skip || self.style != RegionStyle::default()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Output {
    pub input_hash: String,
    pub model_id: String,
    pub status: String,
    pub error: Option<String>,
    pub finished_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunRecord {
    pub id: i64,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub profile: String,
    pub egress: serde_json::Value,
}

/// A page's regions and, if it changed, its mask, as kept for undo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Snapshot {
    regions: Vec<Region>,
    mask_edited: bool,
    /// File name under `masks/undo/`.
    mask: Option<String>,
}

pub struct Project {
    dir: PathBuf,
    conn: Mutex<Connection>,
}

const REGION_SQL: &str = "SELECT r.id, r.page_id, r.seq, r.kind, r.bbox, r.bubble, r.direction, r.skip, r.edited,
    t.source_text, t.ocr_conf, t.target_text, t.source_edited, t.target_edited, t.style, t.review, t.frame
    FROM region r LEFT JOIN region_text t ON t.region_id = r.id";

fn region_row(r: &Row) -> rusqlite::Result<Region> {
    let js = |s: String| serde_json::from_str(&s).unwrap_or([0; 4]);
    Ok(Region {
        id: r.get(0)?,
        page_id: r.get(1)?,
        seq: r.get(2)?,
        kind: match r.get::<_, String>(3)?.as_str() {
            "free_text" => RegionKind::FreeText,
            "sfx" => RegionKind::Sfx,
            _ => RegionKind::BubbleText,
        },
        bbox: js(r.get(4)?),
        bubble: r.get::<_, Option<String>>(5)?.map(js),
        direction: r.get::<_, Option<String>>(6)?.unwrap_or_else(vertical),
        skip: r.get(7)?,
        edited: r.get(8)?,
        source_text: r.get::<_, Option<String>>(9)?.unwrap_or_default(),
        ocr_conf: r.get(10)?,
        target_text: r.get::<_, Option<String>>(11)?.unwrap_or_default(),
        source_edited: r.get::<_, Option<bool>>(12)?.unwrap_or_default(),
        target_edited: r.get::<_, Option<bool>>(13)?.unwrap_or_default(),
        style: r.get::<_, Option<String>>(14)?.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default(),
        review: r.get(15)?,
        frame: r.get::<_, Option<String>>(16)?.and_then(|s| serde_json::from_str(&s).ok()),
    })
}

fn insert_region(c: &Connection, page: i64, r: &Region) -> Result<i64> {
    // An existing ID is kept, so undo restores the same row.
    let id = (r.id > 0).then_some(r.id);
    c.execute(
        "INSERT INTO region (id, page_id, seq, kind, bbox, bubble, direction, skip, edited) VALUES (?,?,?,?,?,?,?,?,?)",
        params![
            id,
            page,
            r.seq,
            r.kind.as_str(),
            serde_json::to_string(&r.bbox)?,
            r.bubble.map(|b| serde_json::to_string(&b)).transpose()?,
            if r.direction == "h" { "h" } else { "v" },
            r.skip,
            r.edited
        ],
    )?;
    let id = c.last_insert_rowid();
    c.execute(
        "INSERT INTO region_text (region_id, source_text, ocr_conf, target_text, source_edited, target_edited, style, review, frame)
         VALUES (?,?,?,?,?,?,?,?,?)",
        params![
            id,
            r.source_text,
            r.ocr_conf,
            r.target_text,
            r.source_edited,
            r.target_edited,
            (r.style != RegionStyle::default()).then(|| serde_json::to_string(&r.style)).transpose()?,
            r.review,
            r.frame.map(|b| serde_json::to_string(&b)).transpose()?
        ],
    )?;
    Ok(id)
}

fn replace_regions(c: &Connection, page: i64, regions: &[Region]) -> Result<()> {
    c.execute("DELETE FROM region WHERE page_id = ?", [page])?;
    for (i, r) in regions.iter().enumerate() {
        insert_region(c, page, &Region { seq: i as i64 + 1, ..r.clone() })?;
    }
    Ok(())
}

fn regions_of(c: &Connection, page: i64) -> Result<Vec<Region>> {
    let mut s = c.prepare_cached(&format!("{REGION_SQL} WHERE r.page_id = ? ORDER BY r.seq, r.id"))?;
    let v = s.query_map([page], region_row)?.collect::<rusqlite::Result<_>>()?;
    Ok(v)
}

impl Project {
    pub fn create(dir: &Path, profile: &Profile) -> Result<Self> {
        ensure!(!dir.join("project.db").exists(), "{} already holds a project.", dir.display());
        for d in ["source", "prepared", "masks", "clean", "output", "logs"] {
            std::fs::create_dir_all(dir.join(d))?;
        }
        let p = Self::connect(dir)?;
        p.set_profile(profile)?;
        Ok(p)
    }

    pub fn open(dir: &Path) -> Result<Self> {
        ensure!(dir.join("project.db").is_file(), "{} is not a project folder.", dir.display());
        Self::connect(dir)
    }

    fn connect(dir: &Path) -> Result<Self> {
        let mut c = Connection::open(dir.join("project.db"))?;
        c.pragma_update(None, "journal_mode", "WAL")?;
        c.pragma_update(None, "foreign_keys", true)?;
        c.pragma_update(None, "synchronous", "NORMAL")?;
        c.busy_timeout(std::time::Duration::from_secs(10))?;
        let have: i64 = c.pragma_query_value(None, "user_version", |r| r.get(0))?;
        let have = have as usize;
        ensure!(have <= MIGRATIONS.len(), "This project was made by a newer version of the app.");
        for (i, m) in MIGRATIONS.iter().enumerate().skip(have) {
            let t = c.transaction()?;
            t.execute_batch(m)?;
            t.pragma_update(None, "user_version", i as i64 + 1)?;
            t.commit()?;
        }
        Ok(Self { dir: dir.into(), conn: Mutex::new(c) })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn name(&self) -> String {
        self.dir.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ------------------------------------------------------------ settings

    pub fn profile(&self) -> Result<Profile> {
        let s: Option<String> =
            self.db().query_row("SELECT value FROM setting WHERE key = 'profile'", [], |r| r.get(0)).optional()?;
        s.map_or_else(|| Ok(Profile::default()), |s| Profile::parse(&s))
    }

    /// Saves the project's profile. A new target language opens that
    /// language's translations, as [`Self::switch_language`] does.
    pub fn set_profile(&self, p: &Profile) -> Result<()> {
        p.validate()?;
        let old = self.profile()?.target_lang;
        if old != p.target_lang {
            return self.swap_language(&old, p);
        }
        self.db().execute("INSERT OR REPLACE INTO setting (key, value) VALUES ('profile', ?)", [p.to_toml()])?;
        Ok(())
    }

    // ----------------------------------------------------------- languages

    /// The open target language first, then the others kept in the project.
    pub fn languages(&self) -> Result<Vec<String>> {
        let mut v = vec![self.profile()?.target_lang];
        let c = self.db();
        let mut s = c.prepare("SELECT lang FROM lang_list ORDER BY lang")?;
        for l in s.query_map([], |r| r.get::<_, String>(0))? {
            let l = l?;
            if !v.contains(&l) {
                v.push(l);
            }
        }
        Ok(v)
    }

    /// Makes `lang` the target language. The open language's translations,
    /// stage results, glossary and finished pages are put aside and the new
    /// one's are brought back, or start empty. Detection, OCR and cleaning
    /// are shared by every language and stay as they are. Undo history is
    /// cleared, since it holds the old language's text.
    pub fn switch_language(&self, lang: &str) -> Result<()> {
        let mut p = self.profile()?;
        if p.target_lang == lang {
            return Ok(());
        }
        let old = std::mem::replace(&mut p.target_lang, lang.to_string());
        self.swap_language(&old, &p)
    }

    /// Forgets a language that is not open.
    pub fn remove_language(&self, lang: &str) -> Result<()> {
        ensure!(self.profile()?.target_lang != lang, "Open another language before removing this one.");
        ensure!(valid_lang(lang), "`{lang}` is not a language code.");
        let mut c = self.db();
        let t = c.transaction()?;
        for table in ["lang_text", "lang_output", "lang_list"] {
            t.execute(&format!("DELETE FROM {table} WHERE lang = ?"), [lang])?;
        }
        store::forget_language(&t, lang)?;
        t.commit()?;
        let dir = self.output_dir_for(lang);
        if dir.is_dir() {
            std::fs::remove_dir_all(dir)?;
        }
        Ok(())
    }

    fn output_dir_for(&self, lang: &str) -> PathBuf {
        self.dir.join(format!("output.{lang}"))
    }

    fn swap_language(&self, old: &str, p: &Profile) -> Result<()> {
        let new = p.target_lang.as_str();
        ensure!(valid_lang(old) && valid_lang(new), "`{new}` is not a language code.");
        let glossary = serde_json::to_string(&self.glossary()?)?;
        let characters = serde_json::to_string(&character_rows(&self.db())?)?;
        // Finished pages first, so a failure leaves the database as it was.
        let (out, kept, back) = (self.dir.join("output"), self.output_dir_for(old), self.output_dir_for(new));
        if kept.exists() {
            std::fs::remove_dir_all(&kept)?;
        }
        if out.exists() {
            std::fs::rename(&out, &kept)?;
        }
        let from_back = back.exists();
        let moved = if from_back { std::fs::rename(&back, &out) } else { std::fs::create_dir_all(&out) };
        // Puts both folders back if a later step fails.
        let undo_files = |e: anyhow::Error| -> anyhow::Error {
            let _ = if from_back { std::fs::rename(&out, &back) } else { std::fs::remove_dir_all(&out) };
            let _ = std::fs::rename(&kept, &out);
            e
        };
        moved.map_err(|e| undo_files(e.into()))?;
        let db = (|| -> Result<()> {
            let mut c = self.db();
            let t = c.transaction()?;
            t.execute("DELETE FROM lang_text WHERE lang = ?1 OR region_id NOT IN (SELECT id FROM region)", [old])?;
            t.execute(
                "INSERT INTO lang_text (region_id, lang, target_text, target_edited, review, frame)
                 SELECT region_id, ?1, target_text, target_edited, review, frame FROM region_text",
                [old],
            )?;
            t.execute("DELETE FROM lang_output WHERE lang = ?", [old])?;
            t.execute(
                &format!(
                    "INSERT INTO lang_output (page_id, lang, stage, input_hash, model_id, status, error, finished_at)
                     SELECT page_id, ?1, stage, input_hash, model_id, status, error, finished_at
                     FROM stage_output WHERE stage IN {PER_LANGUAGE}"
                ),
                [old],
            )?;
            t.execute(
                "INSERT OR REPLACE INTO lang_list (lang, glossary, characters) VALUES (?,?,?)",
                params![old, glossary, characters],
            )?;

            t.execute(
                "UPDATE region_text SET
                   target_text = COALESCE((SELECT l.target_text FROM lang_text l WHERE l.region_id = region_text.region_id AND l.lang = ?1), ''),
                   target_edited = COALESCE((SELECT l.target_edited FROM lang_text l WHERE l.region_id = region_text.region_id AND l.lang = ?1), 0),
                   review = (SELECT l.review FROM lang_text l WHERE l.region_id = region_text.region_id AND l.lang = ?1),
                   frame = (SELECT l.frame FROM lang_text l WHERE l.region_id = region_text.region_id AND l.lang = ?1)",
                [new],
            )?;
            t.execute(&format!("DELETE FROM stage_output WHERE stage IN {PER_LANGUAGE}"), [])?;
            t.execute(
                "INSERT INTO stage_output (page_id, stage, input_hash, model_id, status, error, finished_at)
                 SELECT page_id, stage, input_hash, model_id, status, error, finished_at FROM lang_output WHERE lang = ?",
                [new],
            )?;
            let saved: Option<(String, String)> = t
                .query_row("SELECT glossary, characters FROM lang_list WHERE lang = ?", [new], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?;
            let (mut terms, mut chars): (Vec<Term>, Vec<Character>) = match &saved {
                Some((g, ch)) => (serde_json::from_str(g)?, serde_json::from_str(ch)?),
                None => (serde_json::from_str(&glossary)?, serde_json::from_str(&characters)?),
            };
            // A new language starts from the old lists; names in another
            // script are left for the user to fill in.
            if saved.is_none() && !(latin_script(old) && latin_script(new)) {
                terms.iter_mut().for_each(|g| g.target.clear());
                chars.iter_mut().for_each(|g| g.target_name.clear());
            }
            t.execute("DELETE FROM glossary", [])?;
            for g in &terms {
                t.execute(
                    "INSERT OR REPLACE INTO glossary (source_term, target_term, note) VALUES (?,?,?)",
                    params![g.source, g.target, g.note],
                )?;
            }
            t.execute("DELETE FROM character", [])?;
            for g in &chars {
                insert_character(&t, g)?;
            }
            for table in ["lang_text", "lang_output", "lang_list"] {
                t.execute(&format!("DELETE FROM {table} WHERE lang = ?"), [new])?;
            }
            t.execute("DELETE FROM undo", [])?;
            t.execute("INSERT OR REPLACE INTO setting (key, value) VALUES ('profile', ?)", [p.to_toml()])?;
            t.commit()?;
            Ok(())
        })();
        db.map_err(undo_files)
    }

    // --------------------------------------------------------------- pages

    #[allow(clippy::too_many_arguments)]
    pub fn add_page(
        &self,
        source: &str,
        prepared: Option<&str>,
        (width, height): (u32, u32),
        sha256: &str,
        strip: Option<i64>,
    ) -> Result<i64> {
        let c = self.db();
        c.execute(
            "INSERT INTO page (seq, source_path, prepared_path, width, height, sha256, strip)
             VALUES ((SELECT COALESCE(MAX(seq), 0) + 1 FROM page), ?, ?, ?, ?, ?, ?)",
            params![source, prepared, width, height, sha256, strip],
        )?;
        Ok(c.last_insert_rowid())
    }

    pub fn set_width_pt(&self, page_id: i64, pt: f32) -> Result<()> {
        self.db().execute("UPDATE page SET width_pt = ? WHERE id = ?", params![pt, page_id])?;
        Ok(())
    }

    /// Notes which chapter pages belong to.
    pub fn set_chapters(&self, pages: &[(i64, Option<String>)]) -> Result<()> {
        let mut c = self.db();
        let t = c.transaction()?;
        for (id, chapter) in pages {
            t.execute("UPDATE page SET chapter = ? WHERE id = ?", params![chapter, id])?;
        }
        t.commit()?;
        Ok(())
    }

    pub fn pages(&self) -> Result<Vec<Page>> {
        let c = self.db();
        let mut s = c.prepare_cached(
            "SELECT id, seq, source_path, width, height, sha256, prepared_path, strip, mask_edited, width_pt, chapter FROM page ORDER BY seq",
        )?;
        let v = s
            .query_map([], |r| {
                Ok(Page {
                    id: r.get(0)?,
                    seq: r.get(1)?,
                    source_path: r.get(2)?,
                    width: r.get(3)?,
                    height: r.get(4)?,
                    sha256: r.get(5)?,
                    prepared_path: r.get(6)?,
                    strip: r.get(7)?,
                    mask_edited: r.get(8)?,
                    width_pt: r.get(9)?,
                    chapter: r.get(10)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }

    pub fn page(&self, id: i64) -> Result<Page> {
        self.pages()?.into_iter().find(|p| p.id == id).with_context(|| format!("page {id} does not exist"))
    }

    /// The image every stage works on.
    pub fn page_image(&self, p: &Page) -> PathBuf {
        self.dir.join(p.prepared_path.as_ref().unwrap_or(&p.source_path))
    }

    pub fn file(&self, folder: &str, p: &Page) -> PathBuf {
        self.dir.join(folder).join(format!("{:04}.png", p.seq))
    }

    // ------------------------------------------------------------- regions

    pub fn regions(&self, page: i64) -> Result<Vec<Region>> {
        regions_of(&self.db(), page)
    }

    /// Detection result: keeps the user's regions, replaces the rest.
    pub fn commit_detection(&self, page: i64, regions: &[Region], out: &Output) -> Result<()> {
        let mut c = self.db();
        let t = c.transaction()?;
        replace_regions(&t, page, regions)?;
        save_output(&t, page, Stage::Detect, out)?;
        t.commit()?;
        Ok(())
    }

    /// Stores a stage's text results and its output row in one transaction.
    /// Edited values are never overwritten, even if the edit happened while
    /// the stage was running.
    pub fn commit_text(&self, page: i64, stage: Stage, changed: &[Region], out: &Output) -> Result<()> {
        let mut c = self.db();
        let t = c.transaction()?;
        for r in changed {
            match stage {
                Stage::Ocr => {
                    t.execute(
                        "UPDATE region_text SET source_text = ?, ocr_conf = ?, review = ? WHERE region_id = ? AND source_edited = 0",
                        params![r.source_text, r.ocr_conf, r.review, r.id],
                    )?;
                    t.execute("UPDATE region SET kind = ? WHERE id = ? AND edited = 0", params![r.kind.as_str(), r.id])?;
                }
                Stage::Translate => {
                    t.execute(
                        "UPDATE region_text SET target_text = ?, review = ? WHERE region_id = ? AND target_edited = 0",
                        params![r.target_text, r.review, r.id],
                    )?;
                }
                _ => {
                    let frame = r.frame.map(|b| serde_json::to_string(&b)).transpose()?;
                    t.execute(
                        "UPDATE region_text SET review = ?, frame = ? WHERE region_id = ?",
                        params![r.review, frame, r.id],
                    )?;
                }
            }
        }
        save_output(&t, page, stage, out)?;
        t.commit()?;
        Ok(())
    }

    pub fn set_output(&self, page: i64, stage: Stage, out: &Output) -> Result<()> {
        save_output(&self.db(), page, stage, out)
    }

    pub fn output(&self, page: i64, stage: Stage) -> Result<Option<Output>> {
        Ok(self
            .db()
            .query_row(
                "SELECT input_hash, model_id, status, error, finished_at FROM stage_output WHERE page_id = ? AND stage = ?",
                params![page, stage.as_str()],
                |r| {
                    Ok(Output {
                        input_hash: r.get(0)?,
                        model_id: r.get(1)?,
                        status: r.get(2)?,
                        error: r.get(3)?,
                        finished_at: r.get(4)?,
                    })
                },
            )
            .optional()?)
    }

    // --------------------------------------------------------------- edits

    fn snapshot(&self, c: &Connection, page: &Page, with_mask: bool) -> Result<Snapshot> {
        let mask_edited =
            c.query_row("SELECT mask_edited FROM page WHERE id = ?", [page.id], |r| r.get::<_, bool>(0))?;
        let mut mask = None;
        let f = self.file("masks", page);
        if with_mask && f.is_file() {
            let dir = self.dir.join("masks").join("undo");
            std::fs::create_dir_all(&dir)?;
            let name = format!("{}.png", crate::util::sha256(&std::fs::read(&f)?));
            std::fs::copy(&f, dir.join(&name))?;
            mask = Some(name);
        }
        Ok(Snapshot { regions: regions_of(c, page.id)?, mask_edited, mask })
    }

    fn restore(&self, c: &Connection, page: &Page, s: &Snapshot) -> Result<()> {
        replace_regions(c, page.id, &s.regions)?;
        c.execute("UPDATE page SET mask_edited = ? WHERE id = ?", params![s.mask_edited, page.id])?;
        if let Some(m) = &s.mask {
            std::fs::copy(self.dir.join("masks").join("undo").join(m), self.file("masks", page))?;
        }
        Ok(())
    }

    /// Applies an edit to a page and records it for undo.
    pub fn edit(&self, page_id: i64, label: &str, f: impl FnOnce(&mut Vec<Region>) -> Result<()>) -> Result<()> {
        self.edit_inner(page_id, label, None, f)
    }

    /// Replaces the page's mask with one painted by the user.
    pub fn edit_mask(&self, page_id: i64, png: &[u8]) -> Result<()> {
        let p = self.page(page_id)?;
        let img = image::load_from_memory_with_format(png, image::ImageFormat::Png)?.into_luma8();
        ensure!(img.dimensions() == (p.width, p.height), "the mask does not match the page size");
        self.edit_inner(page_id, "Paint mask", Some(img), |_| Ok(()))
    }

    fn edit_inner(
        &self,
        page_id: i64,
        label: &str,
        mask: Option<image::GrayImage>,
        f: impl FnOnce(&mut Vec<Region>) -> Result<()>,
    ) -> Result<()> {
        let page = self.page(page_id)?;
        let mut c = self.db();
        let t = c.transaction()?;
        let before = self.snapshot(&t, &page, mask.is_some())?;
        let mut regions = before.regions.clone();
        f(&mut regions)?;
        for r in &mut regions {
            clamp(&mut r.bbox, &page)?;
            if let Some(b) = &mut r.style.place {
                clamp(b, &page)?;
            }
        }
        if let Some(m) = &mask {
            crate::util::save_png(&self.file("masks", &page), &image::DynamicImage::ImageLuma8(m.clone()))?;
            t.execute("UPDATE page SET mask_edited = 1 WHERE id = ?", [page_id])?;
        }
        replace_regions(&t, page_id, &regions)?;
        let after = self.snapshot(&t, &page, mask.is_some())?;
        if after == before {
            return Ok(());
        }
        t.execute("DELETE FROM undo WHERE undone = 1", [])?;
        t.execute(
            "INSERT INTO undo (page_id, label, before, after) VALUES (?,?,?,?)",
            params![page_id, label, serde_json::to_string(&before)?, serde_json::to_string(&after)?],
        )?;
        t.commit()?;
        Ok(())
    }

    /// Reverts (or repeats) the latest edit; returns its page and label.
    pub fn undo(&self, redo: bool) -> Result<Option<(i64, String)>> {
        let mut c = self.db();
        let t = c.transaction()?;
        let sql = if redo {
            "SELECT id, page_id, label, after FROM undo WHERE undone = 1 ORDER BY id LIMIT 1"
        } else {
            "SELECT id, page_id, label, before FROM undo WHERE undone = 0 ORDER BY id DESC LIMIT 1"
        };
        let row: Option<(i64, i64, String, String)> =
            t.query_row(sql, [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).optional()?;
        let Some((id, page_id, label, snap)) = row else { return Ok(None) };
        let page = {
            let mut s = t.prepare("SELECT seq, width, height FROM page WHERE id = ?")?;
            s.query_row([page_id], |r| {
                Ok(Page {
                    id: page_id,
                    seq: r.get(0)?,
                    width: r.get(1)?,
                    height: r.get(2)?,
                    source_path: String::new(),
                    sha256: String::new(),
                    prepared_path: None,
                    strip: None,
                    mask_edited: false,
                    width_pt: None,
                    chapter: None,
                })
            })?
        };
        self.restore(&t, &page, &serde_json::from_str(&snap)?)?;
        t.execute("UPDATE undo SET undone = ? WHERE id = ?", params![!redo, id])?;
        t.commit()?;
        Ok(Some((page_id, label)))
    }

    /// Labels of the next undo and redo steps.
    pub fn undo_state(&self) -> Result<(Option<String>, Option<String>)> {
        let c = self.db();
        let get = |sql: &str| c.query_row(sql, [], |r| r.get(0)).optional();
        Ok((
            get("SELECT label FROM undo WHERE undone = 0 ORDER BY id DESC LIMIT 1")?,
            get("SELECT label FROM undo WHERE undone = 1 ORDER BY id LIMIT 1")?,
        ))
    }

    // ------------------------------------------------- glossary, characters

    pub fn glossary(&self) -> Result<Vec<Term>> {
        let c = self.db();
        let mut s = c.prepare_cached("SELECT source_term, target_term, COALESCE(note, '') FROM glossary ORDER BY id")?;
        let v = s
            .query_map([], |r| Ok(Term { source: r.get(0)?, target: r.get(1)?, note: r.get(2)? }))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }

    pub fn set_glossary(&self, terms: &[Term]) -> Result<()> {
        let mut c = self.db();
        let t = c.transaction()?;
        t.execute("DELETE FROM glossary", [])?;
        for g in terms.iter().filter(|g| !g.source.trim().is_empty()) {
            t.execute(
                "INSERT OR REPLACE INTO glossary (source_term, target_term, note) VALUES (?,?,?)",
                params![g.source.trim(), g.target.trim(), g.note.trim()],
            )?;
        }
        t.commit()?;
        Ok(())
    }

    /// The open language's characters with what the book's notes say about
    /// them, then people that have no name in this language yet.
    pub fn characters(&self) -> Result<Vec<Character>> {
        let c = self.db();
        store::with_people(&c, character_rows(&c)?)
    }

    /// Saves the list as the user left it. Gender and who they are count for
    /// every language; the name and voice for the open one.
    pub fn set_characters(&self, chars: &[Character]) -> Result<()> {
        self.save_people(&story::keep_marks(&self.characters()?, chars))
    }

    /// Characters as the translate stage's hash sees them. What a model drafted
    /// is left out, so drafting notes does not make finished pages stale, and
    /// so are gender and who they are unless the prompt uses them (`notes`).
    pub fn hashed_characters(&self, notes: bool) -> Result<Vec<Character>> {
        let c = self.db();
        let in_language: Vec<String> = character_rows(&c)?.into_iter().map(|c| c.source_name).collect();
        let mut v = store::with_people(&c, character_rows(&c)?)?;
        v.retain(|c| in_language.contains(&c.source_name) && !c.is_drafted("name"));
        for c in &mut v {
            if !notes || c.is_drafted("gender") {
                c.gender.clear();
            }
            if !notes || c.is_drafted("about") {
                c.about.clear();
            }
            c.drafted.clear();
            c.speech.clear();
            c.proof.clear();
            c.proof_line.clear();
        }
        Ok(v)
    }

    // ---------------------------------------------------------------- runs

    pub fn start_run(&self, p: &Profile) -> Result<i64> {
        let c = self.db();
        c.execute(
            "INSERT INTO run (started_at, profile, egress) VALUES (?,?,'{}')",
            params![now(), serde_json::to_string(p)?],
        )?;
        Ok(c.last_insert_rowid())
    }

    pub fn finish_run(&self, id: i64, egress: &serde_json::Value) -> Result<()> {
        self.db().execute(
            "UPDATE run SET finished_at = ?, egress = ? WHERE id = ?",
            params![now(), egress.to_string(), id],
        )?;
        Ok(())
    }

    pub fn runs(&self) -> Result<Vec<RunRecord>> {
        let c = self.db();
        let mut s = c.prepare("SELECT id, started_at, finished_at, profile, egress FROM run ORDER BY id DESC LIMIT 50")?;
        let v = s
            .query_map([], |r| {
                let p: String = r.get(3)?;
                let p: serde_json::Value = serde_json::from_str(&p).unwrap_or_default();
                Ok(RunRecord {
                    id: r.get(0)?,
                    started_at: r.get(1)?,
                    finished_at: r.get(2)?,
                    profile: p["name"].as_str().unwrap_or_default().into(),
                    egress: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(v)
    }
}

/// One language's own part of the characters: names, voices, and whether a
/// model wrote the name.
fn character_rows(c: &Connection) -> Result<Vec<Character>> {
    let mut s = c.prepare_cached("SELECT source_name, target_name, COALESCE(voice, ''), drafted FROM character ORDER BY id")?;
    let v = s
        .query_map([], |r| {
            Ok(Character {
                source_name: r.get(0)?,
                target_name: r.get(1)?,
                voice: r.get(2)?,
                drafted: if r.get(3)? { vec!["name".into()] } else { Vec::new() },
                ..Default::default()
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(v)
}

fn insert_character(c: &Connection, g: &Character) -> Result<()> {
    c.execute(
        "INSERT OR REPLACE INTO character (source_name, target_name, voice, drafted) VALUES (?,?,?,?)",
        params![g.source_name.trim(), g.target_name.trim(), g.voice.trim(), g.is_drafted("name")],
    )?;
    Ok(())
}

impl StoryProject for Project {
    fn conn(&self) -> MutexGuard<'_, Connection> {
        self.db()
    }

    fn logs(&self) -> PathBuf {
        self.dir.join("logs")
    }

    fn profile(&self) -> Result<Profile> {
        self.profile()
    }

    fn is_prose(&self) -> bool {
        false
    }

    fn people(&self) -> Result<Vec<Character>> {
        self.characters()
    }

    fn save_people(&self, people: &[Character]) -> Result<()> {
        let mut c = self.db();
        let t = c.transaction()?;
        let had: Vec<String> = character_rows(&t)?.into_iter().map(|c| c.source_name).collect();
        t.execute("DELETE FROM character", [])?;
        for g in people.iter().filter(|g| !g.source_name.trim().is_empty()) {
            // Someone this language has no name for stays out of its list.
            let named = !g.target_name.trim().is_empty() || !g.voice.trim().is_empty();
            if named || had.iter().any(|n| n == g.source_name.trim()) {
                insert_character(&t, g)?;
            }
        }
        store::save_people(&t, people)?;
        t.commit()?;
        Ok(())
    }

    fn units(&self) -> Result<Vec<story::Unit>> {
        let mut out = Vec::new();
        for p in self.pages()? {
            let lines = self
                .regions(p.id)?
                .into_iter()
                .enumerate()
                .filter(|(_, r)| !r.skip && r.kind != RegionKind::Sfx && !r.source_text.trim().is_empty())
                .map(|(i, r)| story::Line {
                    id: r.id,
                    source: r.source_text,
                    current: r.target_text,
                    edited: r.target_edited,
                    number: i + 1,
                })
                .collect();
            out.push(story::Unit { id: p.id, label: p.seq, lines });
        }
        Ok(out)
    }

    fn replace(&self, items: &[(i64, String)]) -> Result<Vec<i64>> {
        let mut pages = Vec::new();
        for p in self.pages()? {
            let here: Vec<i64> = self.regions(p.id)?.into_iter().map(|r| r.id).collect();
            let items: Vec<&(i64, String)> = items.iter().filter(|(id, _)| here.contains(id)).collect();
            if items.is_empty() {
                continue;
            }
            let label = if items.len() == 1 { "Use suggestion" } else { "Use suggestions" };
            self.edit(p.id, label, |v| {
                for (id, text) in items {
                    let r = v.iter_mut().find(|r| r.id == *id).context("The line no longer exists.")?;
                    r.target_text = text.trim().into();
                    r.target_edited = true;
                }
                Ok(())
            })?;
            pages.push(p.id);
        }
        ensure!(!pages.is_empty(), "The line no longer exists.");
        Ok(pages)
    }

    fn start_run(&self, p: &Profile) -> Result<i64> {
        self.start_run(p)
    }

    fn finish_run(&self, run: i64, egress: &serde_json::Value) -> Result<()> {
        self.finish_run(run, egress)
    }
}

fn save_output(c: &Connection, page: i64, stage: Stage, o: &Output) -> Result<()> {
    c.execute(
        "INSERT OR REPLACE INTO stage_output (page_id, stage, input_hash, model_id, status, error, finished_at)
         VALUES (?,?,?,?,?,?,?)",
        params![page, stage.as_str(), o.input_hash, o.model_id, o.status, o.error, o.finished_at],
    )?;
    Ok(())
}

fn clamp(b: &mut [i32; 4], p: &Page) -> Result<()> {
    let (w, h) = (p.width as i32, p.height as i32);
    let x1 = (b[0] + b[2]).clamp(0, w);
    let y1 = (b[1] + b[3]).clamp(0, h);
    let (x0, y0) = (b[0].clamp(0, w), b[1].clamp(0, h));
    if x1 - x0 < 4 || y1 - y0 < 4 {
        bail!("A region must be at least 4 pixels wide and tall, and on the page.");
    }
    *b = [x0, y0, x1 - x0, y1 - y0];
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> (tempfile::TempDir, Project, i64) {
        let d = tempfile::tempdir().unwrap();
        let p = Project::create(&d.path().join("ch1"), &Profile::default()).unwrap();
        let id = p.add_page("source/0001.png", None, (100, 100), "abc", None).unwrap();
        (d, p, id)
    }

    fn out() -> Output {
        Output { input_hash: "h".into(), model_id: "m".into(), status: "ok".into(), error: None, finished_at: now() }
    }

    #[test]
    fn edits_survive_a_rerun() {
        let (_d, p, id) = project();
        let r = Region { source_text: "古い".into(), ..Region::new(RegionKind::BubbleText, [1, 1, 20, 20]) };
        p.commit_detection(id, &[r], &out()).unwrap();
        p.edit(id, "Edit text", |v| {
            v[0].source_text = "直した".into();
            v[0].source_edited = true;
            Ok(())
        })
        .unwrap();
        let mut again = p.regions(id).unwrap();
        again[0].source_text = "機械".into();
        p.commit_text(id, Stage::Ocr, &again, &out()).unwrap();
        assert_eq!(p.regions(id).unwrap()[0].source_text, "直した");
    }

    #[test]
    fn undo_and_redo_restore_the_same_rows() {
        let (_d, p, id) = project();
        p.edit(id, "Add", |v| {
            v.push(Region::new(RegionKind::FreeText, [5, 5, 30, 30]));
            Ok(())
        })
        .unwrap();
        let first = p.regions(id).unwrap();
        p.edit(id, "Delete", |v| {
            v.clear();
            Ok(())
        })
        .unwrap();
        assert!(p.regions(id).unwrap().is_empty());
        assert_eq!(p.undo(false).unwrap().unwrap().1, "Delete");
        assert_eq!(p.regions(id).unwrap(), first);
        p.undo(true).unwrap();
        assert!(p.regions(id).unwrap().is_empty());
        assert!(p.undo(true).unwrap().is_none());
    }

    #[test]
    fn a_failed_edit_changes_nothing() {
        let (_d, p, id) = project();
        assert!(p
            .edit(id, "Bad", |v| {
                v.push(Region::new(RegionKind::FreeText, [500, 500, 30, 30]));
                Ok(())
            })
            .is_err());
        assert!(p.regions(id).unwrap().is_empty());
        assert_eq!(p.undo_state().unwrap(), (None, None));
    }

    #[test]
    fn each_language_keeps_its_own_translations_pages_and_glossary() {
        let (_d, p, id) = project();
        let r = Region { source_text: "田中".into(), ..Region::new(RegionKind::BubbleText, [1, 1, 20, 20]) };
        p.commit_detection(id, &[r], &out()).unwrap();
        let mut en = p.regions(id).unwrap();
        en[0].target_text = "Tanaka".into();
        p.commit_text(id, Stage::Translate, &en, &out()).unwrap();
        p.set_output(id, Stage::Typeset, &out()).unwrap();
        p.set_glossary(&[Term { source: "田中".into(), target: "Tanaka".into(), note: String::new() }]).unwrap();
        std::fs::write(p.dir().join("output/0001.png"), b"english page").unwrap();
        p.edit(id, "Edit", |v| {
            v[0].target_text = "Mr Tanaka".into();
            v[0].target_edited = true;
            Ok(())
        })
        .unwrap();

        // Spanish starts empty but keeps the romanized glossary; Chinese
        // keeps the terms with no translation.
        p.switch_language("es").unwrap();
        assert_eq!(p.profile().unwrap().target_lang, "es");
        let es = p.regions(id).unwrap();
        assert_eq!((es[0].source_text.as_str(), es[0].target_text.as_str(), es[0].target_edited), ("田中", "", false));
        assert!(p.output(id, Stage::Translate).unwrap().is_none() && p.output(id, Stage::Typeset).unwrap().is_none());
        assert!(p.output(id, Stage::Detect).unwrap().is_some());
        assert!(!p.dir().join("output/0001.png").exists());
        assert_eq!(p.glossary().unwrap()[0].target, "Tanaka");
        assert_eq!(p.undo_state().unwrap(), (None, None));
        p.switch_language("zh").unwrap();
        assert_eq!(p.glossary().unwrap()[0].target, "");
        assert_eq!(p.languages().unwrap(), ["zh", "en", "es"]);

        // English comes back exactly, with the user's edit.
        p.switch_language("en").unwrap();
        let back = p.regions(id).unwrap();
        assert_eq!((back[0].target_text.as_str(), back[0].target_edited), ("Mr Tanaka", true));
        assert!(p.output(id, Stage::Typeset).unwrap().is_some());
        assert_eq!(std::fs::read(p.dir().join("output/0001.png")).unwrap(), b"english page");
        assert_eq!(p.glossary().unwrap()[0].target, "Tanaka");

        p.remove_language("es").unwrap();
        assert_eq!(p.languages().unwrap(), ["en", "zh"]);
        assert!(p.remove_language("en").is_err());
        assert!(p.switch_language("../x").is_err() && p.profile().unwrap().target_lang == "en");
    }

    #[test]
    fn projects_from_before_the_story_check_open_unchanged() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("old");
        std::fs::create_dir_all(&dir).unwrap();
        let c = Connection::open(dir.join("project.db")).unwrap();
        for m in &MIGRATIONS[..4] {
            c.execute_batch(m).unwrap();
        }
        c.pragma_update(None, "user_version", 4).unwrap();
        c.execute_batch(
            r#"INSERT INTO character (source_name, target_name, voice) VALUES ('田中', 'Tanaka', 'gruff'), ('鈴木', 'Suzuki', NULL);
               INSERT INTO lang_list (lang, characters) VALUES ('es', '[{"source_name":"田中","target_name":"El Tanaka","voice":""}]');"#,
        )
        .unwrap();
        drop(c);
        let p = Project::open(&dir).unwrap();
        let who = |s: &str, t: &str, v: &str| Character { source_name: s.into(), target_name: t.into(), voice: v.into(), ..Default::default() };
        assert_eq!(p.characters().unwrap(), [who("田中", "Tanaka", "gruff"), who("鈴木", "Suzuki", "")]);
        assert_eq!(p.notes().unwrap(), story::Notes::default());
        assert!(p.suggestions().unwrap().is_empty());
        p.switch_language("es").unwrap();
        assert_eq!(p.characters().unwrap(), [who("田中", "El Tanaka", "")]);
    }

    #[test]
    fn gender_and_notes_belong_to_the_book_and_names_to_the_language() {
        let (_d, p, _) = project();
        let who = |s: &str, t: &str, g: &str| Character { source_name: s.into(), target_name: t.into(), gender: g.into(), ..Default::default() };
        p.set_characters(&[who("玲子", "Reiko", "woman")]).unwrap();
        p.edit_notes("A story.", "").unwrap();
        p.switch_language("zh").unwrap();
        assert_eq!(p.characters().unwrap(), [who("玲子", "", "woman")]);
        // Someone added here is known in English too, without a name there.
        p.set_characters(&[who("玲子", "玲子", "woman"), who("健", "健", "man")]).unwrap();
        p.switch_language("en").unwrap();
        assert_eq!(p.characters().unwrap(), [who("玲子", "Reiko", "woman"), who("健", "", "man")]);
        assert_eq!(p.hashed_characters(true).unwrap(), [who("玲子", "Reiko", "woman")], "no English page changes by it");
        assert_eq!(p.notes().unwrap().summary, "A story.");
        // Removing someone removes them from the book's notes.
        p.set_characters(&[who("玲子", "Reiko", "")]).unwrap();
        assert_eq!(p.characters().unwrap(), [who("玲子", "Reiko", "")]);
    }

    #[test]
    fn language_codes_are_checked() {
        for ok in ["en", "pt-br", "zh-hant", "fil"] {
            assert!(valid_lang(ok), "{ok}");
        }
        for bad in ["", "e", "EN", "en_", "../en", "en-", "english"] {
            assert!(!valid_lang(bad), "{bad}");
        }
    }

    #[test]
    fn reopening_keeps_data_and_schema_version() {
        let (d, p, _) = project();
        p.set_glossary(&[Term { source: " 田中 ".into(), target: "Tanaka".into(), note: String::new() }]).unwrap();
        drop(p);
        let p = Project::open(&d.path().join("ch1")).unwrap();
        assert_eq!(p.glossary().unwrap()[0].source, "田中");
        assert_eq!(p.pages().unwrap().len(), 1);
    }
}
