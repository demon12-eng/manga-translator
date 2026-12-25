//! What the story check keeps in a project's database. Comics and novels use
//! the same tables; a line is a region or a paragraph, a unit a page or a run
//! of paragraphs.

use std::{collections::BTreeMap, path::PathBuf, sync::MutexGuard};

use anyhow::{Context, Result};
use mt_backends::translate::Character;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

use super::{Notes, Unit};
use crate::{profile::Profile, util::now};

/// Part of a numbered migration, so never edit it once it has shipped.
/// `person` holds what is true of a character in every language.
macro_rules! story_tables {
    () => {
        r#"
    CREATE TABLE person (
      source_name TEXT PRIMARY KEY, gender TEXT NOT NULL DEFAULT '', about TEXT NOT NULL DEFAULT '',
      speech TEXT NOT NULL DEFAULT '', proof TEXT NOT NULL DEFAULT '', proof_line TEXT NOT NULL DEFAULT '',
      drafted TEXT NOT NULL DEFAULT '');
    CREATE TABLE story_check (
      unit INTEGER NOT NULL, lang TEXT NOT NULL, input_hash TEXT NOT NULL, people TEXT NOT NULL,
      gendered INTEGER NOT NULL, asked TEXT NOT NULL, finished_at TEXT NOT NULL, PRIMARY KEY (unit, lang));
    CREATE TABLE story_reply (
      key TEXT PRIMARY KEY, unit INTEGER NOT NULL, lang TEXT NOT NULL, input_hash TEXT NOT NULL, reply TEXT NOT NULL);
    CREATE TABLE suggestion (
      line INTEGER NOT NULL, lang TEXT NOT NULL, source TEXT NOT NULL, made_for TEXT NOT NULL,
      suggested TEXT NOT NULL, others TEXT NOT NULL DEFAULT '[]', reason TEXT NOT NULL, speaker TEXT NOT NULL,
      listener TEXT NOT NULL,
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
    /// The line with other people in it, at most three.
    pub others: Vec<String>,
    /// In the model's words.
    pub reason: String,
    pub speaker: String,
    pub listener: String,
    pub recommended: bool,
}

/// A line's finding, before it is stored.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Finding {
    pub suggested: String,
    pub others: Vec<String>,
    pub reason: String,
    pub speaker: String,
    pub listener: String,
    pub recommended: bool,
}

/// What a unit was checked with.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Record {
    /// Hash of all inputs except the two below.
    pub hash: String,
    /// Hash of who is a woman or a man, and whether that is settled.
    pub people: String,
    /// Whether that made a difference to the unit.
    pub gendered: bool,
    /// The translations that were checked, by line.
    pub asked: BTreeMap<i64, String>,
}

/// A project the story check can work on.
pub trait StoryProject: Send + Sync {
    /// The database, which has the tables above and a `setting` table.
    fn conn(&self) -> MutexGuard<'_, Connection>;
    fn logs(&self) -> PathBuf;
    fn profile(&self) -> Result<Profile>;
    /// A novel rather than a comic.
    fn is_prose(&self) -> bool;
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

    /// The user says who is a woman ("woman"), a man ("man") or neither, or not
    /// known ("unknown"). The names are those in the original.
    fn settle(&self, who: &[(String, String)]) -> Result<()> {
        let mut people = self.people()?;
        for (name, gender) in who {
            let gender = if gender.trim().is_empty() { "unknown" } else { gender.trim() };
            let c = people.iter_mut().find(|c| c.source_name == *name).context("That character is no longer in the notes.")?;
            if c.gender != gender {
                c.proof.clear();
                c.proof_line.clear();
            }
            c.gender = gender.into();
            c.drafted.retain(|f| f != "gender");
        }
        self.save_people(&people)
    }

    fn checked(&self, unit: i64, lang: &str) -> Result<Option<Record>> {
        let row: Option<(String, String, bool, String)> = self
            .conn()
            .query_row(
                "SELECT input_hash, people, gendered, asked FROM story_check WHERE unit = ? AND lang = ?",
                params![unit, lang],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        Ok(row.and_then(|(hash, people, gendered, asked)| {
            Some(Record { hash, people, gendered, asked: serde_json::from_str(&asked).ok()? })
        }))
    }

    /// Forgets that these units were checked, and every reply about them.
    /// Unit 0 stands for the notes.
    fn forget_checks(&self, units: &[i64], lang: &str) -> Result<()> {
        let mut c = self.conn();
        let t = c.transaction()?;
        for u in units {
            t.execute("DELETE FROM story_check WHERE unit = ? AND lang = ?", params![u, lang])?;
            t.execute("DELETE FROM story_reply WHERE unit = ? AND lang = ?", params![u, lang])?;
        }
        t.commit()?;
        Ok(())
    }

    /// A reply to the same request. It counts for the inputs `hash` from now
    /// on, so that a new rule does not lose it.
    fn kept_reply(&self, key: &str, hash: &str) -> Result<Option<String>> {
        let c = self.conn();
        c.execute("UPDATE story_reply SET input_hash = ?1 WHERE key = ?2 AND input_hash != ?1", [hash, key])?;
        Ok(c.query_row("SELECT reply FROM story_reply WHERE key = ?", [key], |r| r.get(0)).optional()?)
    }

    fn keep_reply(&self, key: &str, unit: i64, lang: &str, hash: &str, reply: &str) -> Result<()> {
        self.conn().execute(
            "INSERT OR REPLACE INTO story_reply (key, unit, lang, input_hash, reply) VALUES (?,?,?,?,?)",
            params![key, unit, lang, hash, reply],
        )?;
        Ok(())
    }

    /// Saves a unit's check and what it found in the lines the user has not
    /// changed since. Replies kept for other inputs are dropped; those for
    /// another set of genders stay, in case the user changes one back.
    fn save_check(&self, unit: &Unit, lang: &str, record: &Record, found: &BTreeMap<i64, Finding>) -> Result<()> {
        let mut c = self.conn();
        let t = c.transaction()?;
        t.execute(
            "INSERT OR REPLACE INTO story_check (unit, lang, input_hash, people, gendered, asked, finished_at)
             VALUES (?,?,?,?,?,?,?)",
            params![unit.id, lang, record.hash, record.people, record.gendered, serde_json::to_string(&record.asked)?, now()],
        )?;
        t.execute(
            "DELETE FROM story_reply WHERE unit = ? AND lang = ? AND input_hash != ?",
            params![unit.id, lang, record.hash],
        )?;
        for l in unit.lines.iter().filter(|l| l.is_checked() && record.asked.get(&l.id) == Some(&l.current)) {
            let same: Option<String> = t
                .query_row(
                    "SELECT status FROM suggestion WHERE line = ? AND lang = ? AND source = ? AND made_for = ?",
                    params![l.id, lang, l.source, l.current],
                    |r| r.get(0),
                )
                .optional()?;
            // A line the user chose to keep stays dismissed while it reads the same.
            if same.as_deref() == Some("kept") {
                continue;
            }
            t.execute("DELETE FROM suggestion WHERE line = ? AND lang = ?", params![l.id, lang])?;
            if let Some(f) = found.get(&l.id) {
                t.execute(
                    "INSERT INTO suggestion
                       (line, lang, source, made_for, suggested, others, reason, speaker, listener, recommended)
                     VALUES (?,?,?,?,?,?,?,?,?,?)",
                    params![
                        l.id, lang, l.source, l.current, f.suggested, serde_json::to_string(&f.others)?, f.reason,
                        f.speaker, f.listener, f.recommended
                    ],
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
            "SELECT line, source, made_for, suggested, others, reason, speaker, listener, recommended
             FROM suggestion WHERE lang = ? AND status != 'kept'",
        )?;
        let mut open: BTreeMap<i64, Suggestion> = s
            .query_map([lang], |r| {
                Ok(Suggestion {
                    line: r.get(0)?,
                    source: r.get(1)?,
                    now: r.get(2)?,
                    suggested: r.get(3)?,
                    others: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
                    reason: r.get(5)?,
                    speaker: r.get(6)?,
                    listener: r.get(7)?,
                    recommended: r.get(8)?,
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
    c.execute("DELETE FROM story_reply WHERE lang = ?", [lang])?;
    c.execute("DELETE FROM suggestion WHERE lang = ?", [lang])?;
    Ok(())
}

/// Adds what the book knows about its people to one language's characters,
/// and the people that language has no name for yet.
pub(crate) fn with_people(c: &Connection, mut characters: Vec<Character>) -> Result<Vec<Character>> {
    let mut s = c.prepare_cached("SELECT source_name, gender, about, speech, proof, proof_line, drafted FROM person ORDER BY rowid")?;
    let people = s.query_map([], |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?]))?;
    for p in people {
        let [name, gender, about, speech, proof, proof_line, drafted]: [String; 7] = p?;
        let i = characters.iter().position(|c| c.source_name == name).unwrap_or_else(|| {
            characters.push(Character { source_name: name, ..Default::default() });
            characters.len() - 1
        });
        let c = &mut characters[i];
        (c.gender, c.about, c.speech, c.proof, c.proof_line) = (gender, about, speech, proof, proof_line);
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
        if gender.is_empty() && about.is_empty() && p.speech.is_empty() && !p.target_name.trim().is_empty() {
            continue;
        }
        let drafted: Vec<&str> = p.drafted.iter().map(String::as_str).filter(|f| *f != "name").collect();
        c.execute(
            "INSERT OR REPLACE INTO person (source_name, gender, about, speech, proof, proof_line, drafted) VALUES (?,?,?,?,?,?,?)",
            params![p.source_name.trim(), gender, about, p.speech, p.proof, p.proof_line, drafted.join(" ")],
        )?;
    }
    Ok(())
}
