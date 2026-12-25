//! Novels and light novels: chapters of text, translated paragraph by
//! paragraph. A novel project is a folder with `novel.db` and the book's
//! pictures; every target language keeps its own translations.

pub mod read;
pub mod scan;
pub mod write;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

use anyhow::{ensure, Context, Result};
use mt_backends::translate::{Character, Term};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::{
    profile::Profile,
    project::valid_lang,
    story::{
        self,
        store::{self, story_tables, StoryProject},
    },
    util,
};

pub const FILE: &str = "novel.db";

const MIGRATIONS: &[&str] = &[
    r#"
    CREATE TABLE setting (key TEXT PRIMARY KEY, value TEXT NOT NULL);
    CREATE TABLE chapter (id INTEGER PRIMARY KEY, seq INTEGER NOT NULL, title TEXT NOT NULL);
    CREATE TABLE block (
      id INTEGER PRIMARY KEY, chapter_id INTEGER NOT NULL REFERENCES chapter(id) ON DELETE CASCADE,
      seq INTEGER NOT NULL, kind TEXT NOT NULL CHECK (kind IN ('p','h','img','hr')), source TEXT NOT NULL);
    CREATE INDEX block_chapter ON block(chapter_id, seq);
    CREATE TABLE trans (
      block_id INTEGER NOT NULL REFERENCES block(id) ON DELETE CASCADE, lang TEXT NOT NULL,
      text TEXT NOT NULL, edited INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (block_id, lang));
    CREATE TABLE list (lang TEXT NOT NULL, kind TEXT NOT NULL, json TEXT NOT NULL, PRIMARY KEY (lang, kind));
"#,
    // 2: the story check.
    story_tables!(),
];

/// What a block of a chapter is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A paragraph.
    P,
    /// A heading.
    H,
    /// A picture; its source is the file name in `images/`.
    Img,
    /// A scene break.
    Hr,
}

impl Kind {
    fn code(self) -> &'static str {
        match self {
            Kind::P => "p",
            Kind::H => "h",
            Kind::Img => "img",
            Kind::Hr => "hr",
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "h" => Kind::H,
            "img" => Kind::Img,
            "hr" => Kind::Hr,
            _ => Kind::P,
        }
    }

    /// Text to translate.
    pub fn is_text(self) -> bool {
        matches!(self, Kind::P | Kind::H)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Chapter {
    pub id: i64,
    pub seq: i64,
    pub title: String,
    /// Blocks with text.
    pub texts: usize,
    /// Of those, translated into the shown language.
    pub done: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Block {
    pub id: i64,
    pub chapter_id: i64,
    pub seq: i64,
    pub kind: Kind,
    pub source: String,
    /// In the shown language; empty if not translated.
    pub target: String,
    pub edited: bool,
}

pub struct Novel {
    dir: PathBuf,
    conn: Mutex<Connection>,
}

impl Novel {
    pub fn is_novel(dir: &Path) -> bool {
        dir.join(FILE).is_file()
    }

    pub fn create(dir: &Path, profile: &Profile, title: &str) -> Result<Self> {
        ensure!(!dir.join(FILE).exists(), "{} already holds a project.", dir.display());
        std::fs::create_dir_all(dir.join("images"))?;
        std::fs::create_dir_all(dir.join("logs"))?;
        let n = Self::connect(dir)?;
        n.set_profile(profile)?;
        n.set("title", title)?;
        Ok(n)
    }

    pub fn open(dir: &Path) -> Result<Self> {
        ensure!(Self::is_novel(dir), "{} is not a novel project folder.", dir.display());
        Self::connect(dir)
    }

    fn connect(dir: &Path) -> Result<Self> {
        let mut c = Connection::open(dir.join(FILE))?;
        c.pragma_update(None, "journal_mode", "WAL")?;
        c.pragma_update(None, "foreign_keys", true)?;
        c.busy_timeout(std::time::Duration::from_secs(10))?;
        let have: i64 = c.pragma_query_value(None, "user_version", |r| r.get(0))?;
        ensure!(have as usize <= MIGRATIONS.len(), "This project was made by a newer version of the app.");
        for (i, m) in MIGRATIONS.iter().enumerate().skip(have as usize) {
            let t = c.transaction()?;
            t.execute_batch(m)?;
            t.pragma_update(None, "user_version", i as i64 + 1)?;
            t.commit()?;
        }
        Ok(Self { dir: dir.into(), conn: Mutex::new(c) })
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn name(&self) -> String {
        self.dir.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }

    fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.db().query_row("SELECT value FROM setting WHERE key = ?", [key], |r| r.get(0)).optional()?)
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        self.db().execute("INSERT OR REPLACE INTO setting (key, value) VALUES (?, ?)", [key, value])?;
        Ok(())
    }

    /// The book's title, as read from the first file imported.
    pub fn title(&self) -> Result<String> {
        Ok(self.get("title")?.filter(|t| !t.is_empty()).unwrap_or_else(|| self.name()))
    }

    pub fn profile(&self) -> Result<Profile> {
        self.get("profile")?.map_or_else(|| Ok(Profile::default()), |s| Profile::parse(&s))
    }

    /// Saves the settings. Changing the target language only changes which
    /// translations are shown: each language keeps its own.
    pub fn set_profile(&self, p: &Profile) -> Result<()> {
        // Cleaning without translating is for comics.
        let mut p = p.clone();
        p.translate.enabled = true;
        p.validate()?;
        self.set("profile", &p.to_toml())
    }

    pub fn switch_language(&self, lang: &str) -> Result<()> {
        ensure!(valid_lang(lang), "`{lang}` is not a language code.");
        let mut p = self.profile()?;
        p.target_lang = lang.to_string();
        self.set_profile(&p)
    }

    /// The shown language first, then every other one with translations.
    pub fn languages(&self) -> Result<Vec<String>> {
        let mut v = vec![self.profile()?.target_lang];
        let c = self.db();
        let mut s = c.prepare("SELECT DISTINCT lang FROM trans UNION SELECT lang FROM list ORDER BY 1")?;
        for l in s.query_map([], |r| r.get::<_, String>(0))? {
            let l = l?;
            if !v.contains(&l) {
                v.push(l);
            }
        }
        Ok(v)
    }

    pub fn remove_language(&self, lang: &str) -> Result<()> {
        ensure!(self.profile()?.target_lang != lang, "Open another language before removing this one.");
        let c = self.db();
        c.execute("DELETE FROM trans WHERE lang = ?", [lang])?;
        c.execute("DELETE FROM list WHERE lang = ?", [lang])?;
        store::forget_language(&c, lang)
    }

    /// Adds an imported book's chapters after the existing ones.
    pub fn add(&self, book: read::Book) -> Result<usize> {
        let mut c = self.db();
        let t = c.transaction()?;
        let mut seq: i64 = t.query_row("SELECT COALESCE(MAX(seq), 0) FROM chapter", [], |r| r.get(0))?;
        let mut names = HashMap::new();
        for (name, bytes) in &book.images {
            let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("bin").to_ascii_lowercase();
            let file = format!("{}.{ext}", &util::sha256(bytes)[..16]);
            let path = self.dir.join("images").join(&file);
            if !path.exists() {
                util::write_atomic(&path, bytes)?;
            }
            names.insert(name.clone(), file);
        }
        let n = book.chapters.len();
        for ch in book.chapters {
            seq += 1;
            t.execute("INSERT INTO chapter (seq, title) VALUES (?, ?)", params![seq, ch.title])?;
            let id = t.last_insert_rowid();
            for (i, (kind, text)) in ch.blocks.into_iter().enumerate() {
                let text = if kind == Kind::Img { names.get(&text).cloned().unwrap_or(text) } else { text };
                t.execute(
                    "INSERT INTO block (chapter_id, seq, kind, source) VALUES (?, ?, ?, ?)",
                    params![id, i as i64 + 1, kind.code(), text],
                )?;
            }
        }
        t.commit()?;
        drop(c);
        if self.get("title")?.is_none_or(|t| t.is_empty()) {
            if let Some(title) = book.title {
                self.set("title", &title)?;
            }
        }
        Ok(n)
    }

    pub fn chapters(&self) -> Result<Vec<Chapter>> {
        let lang = self.profile()?.target_lang;
        let c = self.db();
        let mut s = c.prepare(
            "SELECT c.id, c.seq, c.title,
                    (SELECT COUNT(*) FROM block b WHERE b.chapter_id = c.id AND b.kind IN ('p','h')),
                    (SELECT COUNT(*) FROM block b JOIN trans t ON t.block_id = b.id AND t.lang = ?1
                     WHERE b.chapter_id = c.id AND b.kind IN ('p','h') AND t.text != '')
             FROM chapter c ORDER BY c.seq",
        )?;
        let rows = s.query_map([&lang], |r| {
            Ok(Chapter {
                id: r.get(0)?,
                seq: r.get(1)?,
                title: r.get(2)?,
                texts: r.get::<_, i64>(3)? as usize,
                done: r.get::<_, i64>(4)? as usize,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// One chapter's blocks with their translations into `lang`, or every
    /// chapter's when `chapter` is `None`.
    pub fn blocks_in(&self, chapter: Option<i64>, lang: &str) -> Result<Vec<Block>> {
        let c = self.db();
        let mut s = c.prepare(
            "SELECT b.id, b.chapter_id, b.seq, b.kind, b.source, COALESCE(t.text, ''), COALESCE(t.edited, 0)
             FROM block b JOIN chapter c ON c.id = b.chapter_id
             LEFT JOIN trans t ON t.block_id = b.id AND t.lang = ?1
             WHERE ?2 IS NULL OR b.chapter_id = ?2 ORDER BY c.seq, b.seq",
        )?;
        let rows = s.query_map(params![lang, chapter], |r| {
            Ok(Block {
                id: r.get(0)?,
                chapter_id: r.get(1)?,
                seq: r.get(2)?,
                kind: Kind::parse(&r.get::<_, String>(3)?),
                source: r.get(4)?,
                target: r.get(5)?,
                edited: r.get::<_, i64>(6)? != 0,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn blocks(&self, chapter: i64) -> Result<Vec<Block>> {
        self.blocks_in(Some(chapter), &self.profile()?.target_lang)
    }

    /// A translation typed by the user, in the shown language. Empty text
    /// removes it.
    pub fn set_target(&self, block: i64, text: &str) -> Result<()> {
        let lang = self.profile()?.target_lang;
        let c = self.db();
        if text.trim().is_empty() {
            c.execute("DELETE FROM trans WHERE block_id = ? AND lang = ?", params![block, lang])?;
        } else {
            c.execute(
                "INSERT OR REPLACE INTO trans (block_id, lang, text, edited) VALUES (?, ?, ?, 1)",
                params![block, lang, text],
            )?;
        }
        Ok(())
    }

    /// Translations from a model. Ones the user typed are kept.
    pub fn save_translations(&self, lang: &str, items: &[(i64, String)]) -> Result<()> {
        let mut c = self.db();
        let t = c.transaction()?;
        for (id, text) in items {
            t.execute(
                "INSERT INTO trans (block_id, lang, text, edited) VALUES (?1, ?2, ?3, 0)
                 ON CONFLICT (block_id, lang) DO UPDATE SET text = ?3 WHERE edited = 0",
                params![id, lang, text],
            )?;
        }
        t.commit()?;
        Ok(())
    }

    fn list<T: serde::de::DeserializeOwned>(&self, kind: &str) -> Result<Vec<T>> {
        let lang = self.profile()?.target_lang;
        let s: Option<String> =
            self.db().query_row("SELECT json FROM list WHERE lang = ? AND kind = ?", [&lang, kind], |r| r.get(0)).optional()?;
        Ok(match s {
            Some(s) => serde_json::from_str(&s)?,
            None => self.list_from_other(kind)?,
        })
    }

    /// A language without its own list starts from another's names, with
    /// the translations left to fill in.
    fn list_from_other<T: serde::de::DeserializeOwned>(&self, kind: &str) -> Result<Vec<T>> {
        let s: Option<String> =
            self.db().query_row("SELECT json FROM list WHERE kind = ? LIMIT 1", [kind], |r| r.get(0)).optional()?;
        let Some(s) = s else { return Ok(Vec::new()) };
        let mut v: Vec<serde_json::Value> = serde_json::from_str(&s)?;
        for x in &mut v {
            if let Some(o) = x.as_object_mut() {
                o.remove("drafted");
            }
            for k in ["target", "target_name"] {
                if let Some(f) = x.get_mut(k) {
                    *f = "".into();
                }
            }
        }
        Ok(serde_json::from_value(serde_json::Value::Array(v))?)
    }

    fn set_list<T: Serialize>(&self, kind: &str, v: &[T]) -> Result<()> {
        let lang = self.profile()?.target_lang;
        self.db().execute(
            "INSERT OR REPLACE INTO list (lang, kind, json) VALUES (?, ?, ?)",
            [&lang, kind, &serde_json::to_string(v)?],
        )?;
        Ok(())
    }

    pub fn glossary(&self) -> Result<Vec<Term>> {
        self.list("glossary")
    }

    pub fn set_glossary(&self, terms: &[Term]) -> Result<()> {
        self.set_list("glossary", terms)
    }

    /// The shown language's characters with what the book's notes say about
    /// them, then people that have no name in this language yet.
    pub fn characters(&self) -> Result<Vec<Character>> {
        let names = self.list("characters")?;
        store::with_people(&self.db(), names)
    }

    /// Saves the list as the user left it.
    pub fn set_characters(&self, c: &[Character]) -> Result<()> {
        self.save_people(&story::keep_marks(&self.characters()?, c))
    }

    pub fn image_path(&self, file: &str) -> Option<PathBuf> {
        let ok = !file.is_empty() && file.chars().all(|c| c.is_ascii_alphanumeric() || c == '.');
        ok.then(|| self.dir.join("images").join(file)).filter(|p| p.is_file())
    }
}

impl StoryProject for Novel {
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
        true
    }

    fn people(&self) -> Result<Vec<Character>> {
        self.characters()
    }

    fn save_people(&self, people: &[Character]) -> Result<()> {
        // A language's list holds names and voices; the rest is the book's.
        let had: Vec<Character> = self.list("characters")?;
        let names: Vec<Character> = people
            .iter()
            .filter(|c| {
                let named = !c.target_name.trim().is_empty() || !c.voice.trim().is_empty();
                named || had.iter().any(|h| h.source_name == c.source_name)
            })
            .map(|c| Character {
                gender: String::new(),
                about: String::new(),
                speech: String::new(),
                proof: String::new(),
                proof_line: String::new(),
                drafted: if c.is_drafted("name") { vec!["name".into()] } else { Vec::new() },
                ..c.clone()
            })
            .collect();
        self.set_list("characters", &names)?;
        store::save_people(&self.db(), people)
    }

    /// Runs of paragraphs within a chapter. Paragraphs never change, so the
    /// first one's ID names the run.
    fn units(&self) -> Result<Vec<story::Unit>> {
        let p = self.profile()?;
        let room = if matches!(p.source_lang.split('-').next(), Some("ja" | "zh" | "ko")) { 1200 } else { 3000 };
        let chapters: HashMap<i64, i64> = self.chapters()?.into_iter().map(|c| (c.id, c.seq)).collect();
        let mut out: Vec<story::Unit> = Vec::new();
        let (mut chapter, mut size, mut number) = (0, 0, 0);
        for b in self.blocks_in(None, &p.target_lang)? {
            if !b.kind.is_text() || b.source.trim().is_empty() {
                continue;
            }
            let n = b.source.chars().count();
            let new_chapter = b.chapter_id != chapter;
            if new_chapter {
                (chapter, number) = (b.chapter_id, 0);
            }
            if new_chapter || size + n > room || out.last().is_some_and(|u| u.lines.len() >= 25) {
                out.push(story::Unit { id: b.id, label: chapters[&b.chapter_id], lines: Vec::new() });
                size = 0;
            }
            size += n;
            number += 1;
            let line = story::Line { id: b.id, source: b.source, current: b.target, edited: b.edited, number };
            out.last_mut().expect("a unit was just added").lines.push(line);
        }
        Ok(out)
    }

    fn replace(&self, items: &[(i64, String)]) -> Result<Vec<i64>> {
        let units = self.units()?;
        let mut changed = Vec::new();
        for (id, text) in items {
            let unit = units.iter().find(|u| u.lines.iter().any(|l| l.id == *id)).context("The paragraph no longer exists.")?;
            self.set_target(*id, text.trim())?;
            if !changed.contains(&unit.id) {
                changed.push(unit.id);
            }
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn books_from_before_the_story_check_open_unchanged() {
        let d = tempfile::tempdir().unwrap();
        let c = Connection::open(d.path().join(FILE)).unwrap();
        c.execute_batch(MIGRATIONS[0]).unwrap();
        c.pragma_update(None, "user_version", 1).unwrap();
        c.execute_batch(r#"INSERT INTO list VALUES ('en', 'characters', '[{"source_name":"玲子","target_name":"Reiko","voice":"calm"}]')"#)
            .unwrap();
        drop(c);
        let n = Novel::open(d.path()).unwrap();
        let reiko = Character { source_name: "玲子".into(), target_name: "Reiko".into(), voice: "calm".into(), ..Default::default() };
        assert_eq!(n.characters().unwrap(), std::slice::from_ref(&reiko));
        // Gender belongs to the book, the name to the language.
        n.set_characters(&[Character { gender: "woman".into(), ..reiko }]).unwrap();
        n.switch_language("es").unwrap();
        let c = n.characters().unwrap();
        assert_eq!((c[0].target_name.as_str(), c[0].gender.as_str()), ("", "woman"));
    }

    #[test]
    fn a_book_is_checked_in_runs_of_paragraphs_within_a_chapter() {
        let d = tempfile::tempdir().unwrap();
        let n = Novel::create(d.path(), &Profile::default(), "").unwrap();
        let para = |k: usize| (Kind::P, "あ".repeat(k));
        let chapter = |blocks| read::Chapter { title: String::new(), blocks };
        let chapters = vec![chapter(vec![para(700), para(700), (Kind::Hr, String::new()), para(10)]), chapter(vec![para(5000)])];
        n.add(read::Book { title: None, chapters, images: vec![], warnings: vec![] }).unwrap();
        let shape: Vec<_> = n.units().unwrap().iter().map(|u| (u.label, u.lines.iter().map(|l| l.number).collect::<Vec<_>>())).collect();
        assert_eq!(shape, [(1, vec![1]), (1, vec![2, 3]), (2, vec![1])]);
    }

    fn book() -> read::Book {
        read::Book {
            title: Some("本".into()),
            chapters: vec![
                read::Chapter {
                    title: "第一章".into(),
                    blocks: vec![(Kind::H, "第一章".into()), (Kind::P, "こんにちは。".into()), (Kind::Img, "a.png".into())],
                },
                read::Chapter { title: "第二章".into(), blocks: vec![(Kind::P, "さようなら。".into())] },
            ],
            images: vec![("a.png".into(), vec![1, 2, 3])],
            warnings: vec![],
        }
    }

    #[test]
    fn translations_are_kept_per_language_and_edits_win() {
        let d = tempfile::tempdir().unwrap();
        let n = Novel::create(d.path(), &Profile::default(), "").unwrap();
        assert_eq!(n.add(book()).unwrap(), 2);
        assert_eq!(n.title().unwrap(), "本");
        let ch = n.chapters().unwrap();
        assert_eq!((ch[0].texts, ch[0].done), (2, 0));
        let b = n.blocks(ch[0].id).unwrap();
        assert!(n.image_path(&b[2].source).is_some());

        n.save_translations("en", &[(b[0].id, "Chapter One".into()), (b[1].id, "Hello.".into())]).unwrap();
        n.set_target(b[1].id, "Hi.").unwrap();
        n.save_translations("en", &[(b[1].id, "Hello again.".into())]).unwrap();
        assert_eq!(n.blocks(ch[0].id).unwrap()[1].target, "Hi.");
        assert_eq!(n.chapters().unwrap()[0].done, 2);

        n.set_glossary(&[Term { source: "本".into(), target: "Book".into(), note: String::new() }]).unwrap();
        n.switch_language("es").unwrap();
        assert_eq!(n.blocks(ch[0].id).unwrap()[1].target, "");
        assert_eq!(n.glossary().unwrap()[0].target, "", "names carry over, translations do not");
        assert_eq!(n.languages().unwrap(), ["es", "en"]);
        n.remove_language("en").unwrap();
        assert_eq!(n.languages().unwrap(), ["es"]);
    }
}
