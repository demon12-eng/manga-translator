//! What the story check keeps in a project's database. Comics and novels use
//! the same tables; a line is a region or a paragraph, a unit a page or a run
//! of paragraphs.

use std::{collections::BTreeMap, path::PathBuf, sync::MutexGuard};

use anyhow::Result;
use mt_backends::translate::{Character, Term};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

use super::{Notes, Second, Unit};
use crate::{profile::Profile, util::now};

/// Part of a numbered migration, so never edit it once it has shipped.
/// `person` holds what is true of a character in every language.
macro_rules! story_tables {
    () => {
        r#"
    CREATE TABLE person (
      source_name TEXT PRIMARY KEY, gender TEXT NOT NULL DEFAULT '', about TEXT NOT NULL DEFAULT '',
      drafted TEXT NOT NULL DEFAULT '');
    CREATE TABLE story_check (
      unit INTEGER NOT NULL, lang TEXT NOT NULL, input_hash TEXT NOT NULL, reply TEXT NOT NULL,
      finished_at TEXT NOT NULL, PRIMARY KEY (unit, lang));
    CREATE TABLE suggestion (
      line INTEGER NOT NULL, lang TEXT NOT NULL, source TEXT NOT NULL, made_for TEXT NOT NULL,
      suggested TEXT NOT NULL, reason TEXT NOT NULL, speaker TEXT NOT NULL, about TEXT NOT NULL,
      recommended INTEGER NOT NULL DEFAULT 0,
      status TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open','kept','used')), PRIMARY KEY (line, lang));
    "#
    };
}
pub(crate) use story_tables;

/// A line the user should look at.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Suggestion {
    pub line: i64,
    pub unit: i64,
    /// Page or chapter number.
    pub label: i64,
    /// Position on the page or in the unit, from 1.
    pub number: usize,
    pub source: String,
    pub now: String,
    pub suggested: String,
    /// In plain words.
    pub reason: String,
    pub speaker: String,
    pub about: String,
    pub recommended: bool,
}

/// A line's finding, before it is stored.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Finding {
    pub suggested: String,
    pub reason: String,
    pub speaker: String,
    pub about: String,
    pub recommended: bool,
}

/// A project the story check can work on.
pub trait StoryProject: Send + Sync {
    /// The database, which has the tables above and a `setting` table.
    fn conn(&self) -> MutexGuard<'_, Connection>;
    fn logs(&self) -> PathBuf;
    fn profile(&self) -> Result<Profile>;
    /// A novel rather than a comic.
    fn is_prose(&self) -> bool;
    fn terms(&self) -> Result<Vec<Term>>;
    fn people(&self) -> Result<Vec<Character>>;
    /// Stores characters as they are, with their marks.
    fn save_people(&self, people: &[Character]) -> Result<()>;
    /// Every unit in reading order, with the translations of the open language.
    fn units(&self) -> Result<Vec<Unit>>;
    /// Replaces translations the way an edit by the user does. Returns the
    /// units that changed.
    fn replace(&self, items: &[(i64, String)]) -> Result<Vec<i64>>;

    fn start_run(&self, _p: &Profile) -> Result<i64> {
        Ok(0)
    }
    fn finish_run(&self, _run: i64, _egress: &serde_json::Value) -> Result<()> {
        Ok(())
    }

    fn notes(&self) -> Result<Notes> {
        let s: Option<String> =
            self.conn().query_row("SELECT value FROM setting WHERE key = 'story'", [], |r| r.get(0)).optional()?;
        Ok(s.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default())
    }

    fn save_notes(&self, n: &Notes) -> Result<()> {
        self.conn()
            .execute("INSERT OR REPLACE INTO setting (key, value) VALUES ('story', ?)", [serde_json::to_string(n)?])?;
        Ok(())
    }

    /// Notes typed by the user.
    fn edit_notes(&self, summary: &str, synopsis: &str) -> Result<()> {
        let mut n = self.notes()?;
        n.summary_drafted &= n.summary.trim() == summary.trim();
        n.summary = summary.trim().into();
        n.synopsis = synopsis.trim().into();
        self.save_notes(&n)
    }

    /// The inputs a unit was checked with, and the second version of its lines.
    fn checked(&self, unit: i64, lang: &str) -> Result<Option<(String, BTreeMap<i64, Second>)>> {
        let row: Option<(String, String)> = self
            .conn()
            .query_row("SELECT input_hash, reply FROM story_check WHERE unit = ? AND lang = ?", params![unit, lang], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        Ok(row.and_then(|(h, r)| Some((h, serde_json::from_str(&r).ok()?))))
    }

    /// Saves a unit's check: the second version, and what was found in the
    /// lines that were compared. With `fresh` off the second version is an old
    /// one, and suggestions already made from it stay as they are.
    fn save_check(
        &self,
        unit: &Unit,
        lang: &str,
        hash: &str,
        reply: &BTreeMap<i64, Second>,
        found: &BTreeMap<i64, Finding>,
        fresh: bool,
    ) -> Result<()> {
        let mut c = self.conn();
        let t = c.transaction()?;
        if fresh {
            t.execute(
                "INSERT OR REPLACE INTO story_check (unit, lang, input_hash, reply, finished_at) VALUES (?,?,?,?,?)",
                params![unit.id, lang, hash, serde_json::to_string(reply)?, now()],
            )?;
        }
        for l in unit.lines.iter().filter(|l| l.is_checked()) {
            let same: Option<String> = t
                .query_row(
                    "SELECT status FROM suggestion WHERE line = ? AND lang = ? AND source = ? AND made_for = ?",
                    params![l.id, lang, l.source, l.current],
                    |r| r.get(0),
                )
                .optional()?;
            let f = found.get(&l.id);
            // A line the user chose to keep stays dismissed while it reads the same.
            if same.as_deref() == Some("kept") || (same.is_some() && f.is_some() && !fresh) {
                continue;
            }
            t.execute("DELETE FROM suggestion WHERE line = ? AND lang = ?", params![l.id, lang])?;
            if let Some(f) = f {
                t.execute(
                    "INSERT INTO suggestion (line, lang, source, made_for, suggested, reason, speaker, about, recommended)
                     VALUES (?,?,?,?,?,?,?,?,?)",
                    params![l.id, lang, l.source, l.current, f.suggested, f.reason, f.speaker, f.about, f.recommended],
                )?;
            }
        }
        t.commit()?;
        Ok(())
    }

    /// Open suggestions in reading order: those whose line still has the text
    /// they were made for. One that was used comes back if the edit is undone.
    fn suggestions(&self) -> Result<Vec<Suggestion>> {
        let lang = self.profile()?.target_lang;
        let units = self.units()?;
        let c = self.conn();
        let mut s = c.prepare(
            "SELECT line, source, made_for, suggested, reason, speaker, about, recommended
             FROM suggestion WHERE lang = ? AND status != 'kept'",
        )?;
        let mut open: BTreeMap<i64, Suggestion> = s
            .query_map([lang], |r| {
                Ok(Suggestion {
                    line: r.get(0)?,
                    source: r.get(1)?,
                    now: r.get(2)?,
                    suggested: r.get(3)?,
                    reason: r.get(4)?,
                    speaker: r.get(5)?,
                    about: r.get(6)?,
                    recommended: r.get(7)?,
                    ..Default::default()
                })
            })?
            .map(|r| r.map(|s| (s.line, s)))
            .collect::<rusqlite::Result<_>>()?;
        let mut out = Vec::new();
        for u in &units {
            for l in u.lines.iter().filter(|l| l.is_checked()) {
                if let Some(s) = open.remove(&l.id).filter(|s| s.now == l.current && s.source == l.source) {
                    out.push(Suggestion { unit: u.id, label: u.label, number: l.number, ..s });
                }
            }
        }
        Ok(out)
    }

    /// Dismisses a suggestion for as long as its line reads the same.
    fn keep(&self, line: i64) -> Result<()> {
        let lang = self.profile()?.target_lang;
        self.conn().execute("UPDATE suggestion SET status = 'kept' WHERE line = ? AND lang = ?", params![line, lang])?;
        Ok(())
    }

    /// Puts suggestions, as they are or edited by the user, in place.
    fn use_suggestions(&self, items: &[(i64, String)]) -> Result<Vec<i64>> {
        anyhow::ensure!(items.iter().all(|(_, t)| !t.trim().is_empty()), "The suggestion is empty.");
        let lang = self.profile()?.target_lang;
        let units = self.replace(items)?;
        let c = self.conn();
        for (line, _) in items {
            c.execute("UPDATE suggestion SET status = 'used' WHERE line = ? AND lang = ?", params![line, lang])?;
        }
        Ok(units)
    }
}

/// Forgets a removed language.
pub(crate) fn forget_language(c: &Connection, lang: &str) -> Result<()> {
    c.execute("DELETE FROM story_check WHERE lang = ?", [lang])?;
    c.execute("DELETE FROM suggestion WHERE lang = ?", [lang])?;
    Ok(())
}

/// Adds what the book knows about its people to one language's characters,
/// and the people that language has no name for yet.
pub(crate) fn with_people(c: &Connection, mut characters: Vec<Character>) -> Result<Vec<Character>> {
    let mut s = c.prepare_cached("SELECT source_name, gender, about, drafted FROM person ORDER BY rowid")?;
    let people = s.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?))
    })?;
    for p in people {
        let (name, gender, about, drafted) = p?;
        let i = characters.iter().position(|c| c.source_name == name).unwrap_or_else(|| {
            characters.push(Character { source_name: name, ..Default::default() });
            characters.len() - 1
        });
        let c = &mut characters[i];
        (c.gender, c.about) = (gender, about);
        c.drafted.extend(drafted.split_whitespace().map(String::from));
    }
    Ok(characters)
}

/// Replaces the people with those in the list. Someone without a name in this
/// language is kept here even if nothing is known about them.
pub(crate) fn save_people(c: &Connection, characters: &[Character]) -> Result<()> {
    c.execute("DELETE FROM person", [])?;
    for p in characters.iter().filter(|p| !p.source_name.trim().is_empty()) {
        let (gender, about) = (p.gender.trim(), p.about.trim());
        if gender.is_empty() && about.is_empty() && !p.target_name.trim().is_empty() {
            continue;
        }
        let drafted: Vec<&str> = p.drafted.iter().map(String::as_str).filter(|f| *f != "name").collect();
        c.execute(
            "INSERT OR REPLACE INTO person (source_name, gender, about, drafted) VALUES (?,?,?,?)",
            params![p.source_name.trim(), gender, about, drafted.join(" ")],
        )?;
    }
    Ok(())
}
