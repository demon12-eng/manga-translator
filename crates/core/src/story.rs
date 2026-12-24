//! The optional story check. The translator often gets who is meant wrong
//! where the original leaves it out. A second model translates the same lines
//! without seeing the first translation, [`compare`] picks the lines
//! where the two disagree, and the user decides. Nothing here changes a
//! translation by itself.
//!
//! - Prompts: `prompts/story-notes.user.md`, `prompts/story-check.*.md`.
//! - The rule: `story/compare.rs`.
//! - Tables and what a project must offer: `story/store.rs`.
//! - The run: `story/run.rs`.

pub mod compare;
pub mod run;
pub mod store;

use std::collections::BTreeMap;

use async_trait::async_trait;
use mt_backends::{
    chat::{Chat, ChatRequest, Msg},
    translate::{accept, fill, honorifics_rule, language_name, parse_object, Character, Prompts, Term, TranslateRequest},
    BackendError, Result,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::profile::{Honorifics, Profile};

pub use compare::{compare, supports};
pub use run::{StoryEvent, StoryOptions, StoryState, StorySummary};
pub use store::{StoryProject, Suggestion};

/// One line of text: a speech bubble or a paragraph.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Line {
    pub id: i64,
    pub source: String,
    /// The current translation; empty if there is none.
    pub current: String,
    /// Typed by the user, so it is never checked.
    pub edited: bool,
    /// Position in its unit as the user sees it, from 1.
    pub number: usize,
}

impl Line {
    pub fn is_checked(&self) -> bool {
        !self.edited && !self.current.trim().is_empty()
    }
}

/// Lines that are asked about together: a page, or some paragraphs of a chapter.
#[derive(Debug, Clone, Default)]
pub struct Unit {
    pub id: i64,
    /// Page or chapter number, for the user.
    pub label: i64,
    pub lines: Vec<Line>,
}

/// What the user or a model wrote about the story. It belongs to the book, not
/// to a target language.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Notes {
    pub summary: String,
    /// Pasted by the user; read when the notes are drafted.
    pub synopsis: String,
    /// The summary is a model's and the user has not touched it.
    pub summary_drafted: bool,
    /// When notes were last drafted; empty if never.
    pub drafted_at: String,
}

/// Notes as a model wrote them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Draft {
    pub summary: String,
    pub characters: Vec<Character>,
}

/// What a request carries besides the lines.
#[derive(Debug, Clone, Default)]
pub struct Brief {
    pub notes: Notes,
    pub characters: Vec<Character>,
    pub glossary: Vec<Term>,
    /// A novel rather than a comic.
    pub prose: bool,
}

/// The second model's version of one line.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Second {
    pub speaker: String,
    pub about: String,
    pub text: String,
}

/// A line [`compare`] picked, as a judge sees it.
pub struct Flagged<'a> {
    pub line: &'a Line,
    pub second: &'a Second,
    pub reason: &'a str,
    pub brief: &'a Brief,
}

/// What a judge makes of a flagged line.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Verdict {
    /// Offered under "Use all recommended".
    pub recommended: bool,
    /// Better wording than the second version's.
    pub fixed: Option<String>,
}

/// An optional look at each flagged line by the model that is already loaded.
/// None ships yet; set [`StoryOptions::judge`] to use one.
#[async_trait]
pub trait Judge: Send + Sync {
    async fn judge(&self, chat: &dyn Chat, flagged: &Flagged<'_>) -> Result<Verdict>;
}

/// The first `n` characters.
fn clip(s: &str, n: usize) -> String {
    s.trim().chars().take(n).collect()
}

fn or_none(s: String) -> String {
    if s.trim().is_empty() { "(none)".into() } else { s }
}

fn kind(prose: bool) -> &'static str {
    if prose { "novel" } else { "comic" }
}

fn character_list(characters: &[Character]) -> String {
    let v: Vec<String> = characters
        .iter()
        .map(|c| {
            let name = if c.target_name.trim().is_empty() { "?" } else { c.target_name.trim() };
            let details = c.details();
            let sep = if details.is_empty() { "" } else { ": " };
            format!("- {} = {name}{sep}{details}", c.source_name)
        })
        .collect();
    or_none(v.join("\n"))
}

// ----------------------------------------------------------------- the notes

const DRAFT_TOKENS: u32 = 2048;
const MAX_PEOPLE: usize = 40;

/// Reads the text (and the synopsis) and writes notes about it. Text longer
/// than the model's context is read in parts, each with the notes so far.
pub async fn draft_notes(chat: &dyn Chat, prompts: &Prompts, p: &Profile, texts: &[&str], known: &Brief) -> Result<Draft> {
    // What the user wrote guides the draft; an earlier draft does not.
    let mut draft = Draft {
        summary: if known.notes.summary_drafted { String::new() } else { known.notes.summary.clone() },
        characters: known
            .characters
            .iter()
            .filter(|c| !c.is_drafted("name"))
            .map(|c| Character {
                gender: if c.is_drafted("gender") { String::new() } else { c.gender.clone() },
                about: if c.is_drafted("about") { String::new() } else { c.about.clone() },
                ..c.clone()
            })
            .collect(),
    };
    let synopsis = clip(&known.notes.synopsis, 3000);
    // About one token a character for Japanese, Chinese and Korean, a third of one otherwise.
    let per_token = if matches!(p.source_lang.split('-').next(), Some("ja" | "zh" | "ko")) { 1 } else { 3 };
    let room = p.review.context_tokens.saturating_sub(DRAFT_TOKENS + 2500).max(1000) as usize * per_token;
    let room = room.saturating_sub(synopsis.chars().count()).max(1000);
    for part in parts(texts, room) {
        let people: Vec<Value> = draft
            .characters
            .iter()
            .map(|c| json!({"name": c.source_name, "translated": c.target_name, "gender": c.gender, "about": c.about}))
            .collect();
        let so_far = json!({"summary": draft.summary, "characters": people}).to_string();
        let text = fill(
            &prompts.story_notes,
            &[
                ("source_lang", language_name(&p.source_lang)),
                ("target_lang", language_name(&p.target_lang)),
                ("kind", kind(known.prose)),
                ("synopsis", &or_none(synopsis.clone())),
                ("notes", &so_far),
                ("text", &part),
            ],
        );
        let req = ChatRequest {
            messages: vec![Msg::user(text)],
            schema: Some(notes_schema()),
            max_tokens: DRAFT_TOKENS,
            temperature: Some(p.review.temperature),
            ..Default::default()
        };
        let mut reply = chat.complete(&req).await.and_then(|r| parse_notes(&r));
        if let Err(BackendError::BadReply(m)) = &reply {
            tracing::warn!("unusable story notes, asking again: {m}");
            reply = chat.complete(&req).await.and_then(|r| parse_notes(&r));
        }
        absorb(&mut draft, reply?);
    }
    Ok(draft)
}

/// Joins lines into parts of at most `room` characters.
fn parts(texts: &[&str], room: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut size = 0;
    for t in texts.iter().map(|t| clip(&t.replace('\n', " "), room)).filter(|t| !t.is_empty()) {
        let n = t.chars().count() + 1;
        match out.last_mut().filter(|_| size + n <= room) {
            Some(last) => {
                last.push('\n');
                last.push_str(&t);
                size += n;
            }
            None => {
                out.push(t);
                size = n;
            }
        }
    }
    out
}

fn notes_schema() -> Value {
    let text = || json!({"type": "string"});
    let who = json!({
        "type": "object",
        "properties": {"name": text(), "translated": text(),
                       "gender": {"type": "string", "enum": ["woman", "man", "other", "unknown"]}, "about": text()},
        "required": ["name", "translated", "gender", "about"], "additionalProperties": false});
    json!({
        "type": "object",
        "properties": {"summary": text(), "characters": {"type": "array", "items": who}},
        "required": ["summary", "characters"], "additionalProperties": false})
}

fn gender(s: &str) -> &'static str {
    match s.trim().to_lowercase().as_str() {
        "woman" | "female" | "girl" | "f" => "woman",
        "man" | "male" | "boy" | "m" => "man",
        "other" | "nonbinary" | "non-binary" => "other",
        _ => "unknown",
    }
}

fn parse_notes(reply: &str) -> Result<Draft> {
    let o = parse_object(reply)?;
    let text = |v: &Value, k: &str, n: usize| clip(v[k].as_str().unwrap_or_default(), n);
    let characters: Vec<Character> = o
        .get("characters")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|c| Character {
            source_name: text(c, "name", 60),
            target_name: text(c, "translated", 60),
            gender: gender(c["gender"].as_str().unwrap_or_default()).into(),
            about: text(c, "about", 200),
            ..Default::default()
        })
        .filter(|c| !c.source_name.is_empty())
        .collect();
    let summary = o.get("summary").and_then(Value::as_str).map(|s| clip(s, 2000)).unwrap_or_default();
    if summary.is_empty() && characters.is_empty() {
        return Err(BackendError::BadReply("the notes are empty".into()));
    }
    Ok(Draft { summary, characters })
}

fn same_person(a: &Character, b: &Character) -> bool {
    let name = |s: &str| s.trim().to_lowercase();
    name(&a.source_name) == name(&b.source_name)
        || (!a.target_name.trim().is_empty() && name(&a.target_name) == name(&b.target_name))
}

/// Adds what a later part of the text showed to the notes so far.
fn absorb(draft: &mut Draft, more: Draft) {
    if !more.summary.is_empty() {
        draft.summary = more.summary;
    }
    for c in more.characters {
        match draft.characters.iter().position(|k| same_person(k, &c)) {
            Some(i) => {
                let k = &mut draft.characters[i];
                if !c.gender.is_empty() && (c.gender != "unknown" || k.gender.is_empty()) {
                    k.gender = c.gender;
                }
                if !c.about.is_empty() {
                    k.about = c.about;
                }
            }
            None if draft.characters.len() < MAX_PEOPLE => draft.characters.push(c),
            None => {}
        }
    }
}

/// Fills in what is empty and replaces what an earlier draft wrote. What the
/// user entered or edited stays, and so does every name already there.
pub fn merge(notes: &Notes, characters: &[Character], draft: &Draft, at: String) -> (Notes, Vec<Character>) {
    let mut notes = Notes { drafted_at: at, ..notes.clone() };
    if !draft.summary.is_empty() && (notes.summary.trim().is_empty() || notes.summary_drafted) {
        notes.summary = draft.summary.clone();
        notes.summary_drafted = true;
    }
    let mut people = characters.to_vec();
    let mark = |c: &mut Character, field: &str| {
        if !c.is_drafted(field) {
            c.drafted.push(field.into());
        }
    };
    for d in &draft.characters {
        let Some(c) = people.iter_mut().find(|c| same_person(c, d)) else {
            let mut c = Character { voice: String::new(), drafted: Vec::new(), ..d.clone() };
            for (field, value) in [("name", &d.target_name), ("gender", &d.gender), ("about", &d.about)] {
                if !value.is_empty() {
                    mark(&mut c, field);
                }
            }
            people.push(c);
            continue;
        };
        let news = !d.gender.is_empty() && (d.gender != "unknown" || c.gender.is_empty());
        if news && (c.gender.is_empty() || c.is_drafted("gender")) {
            c.gender = d.gender.clone();
            mark(c, "gender");
        }
        if !d.about.is_empty() && (c.about.is_empty() || c.is_drafted("about")) {
            c.about = d.about.clone();
            mark(c, "about");
        }
    }
    (notes, people)
}

/// Marks for a list the user saved: a field that differs from what was there
/// is the user's now.
pub fn keep_marks(old: &[Character], new: &[Character]) -> Vec<Character> {
    let mut new = new.to_vec();
    for c in &mut new {
        let before = old.iter().find(|o| o.source_name.trim() == c.source_name.trim());
        c.drafted = before.map(|o| o.drafted.clone()).unwrap_or_default();
        if let Some(o) = before {
            let same = |a: &str, b: &str| a.trim() == b.trim();
            c.drafted.retain(|f| match f.as_str() {
                "name" => same(&o.target_name, &c.target_name) && same(&o.voice, &c.voice),
                "gender" => same(&o.gender, &c.gender),
                _ => same(&o.about, &c.about),
            });
        }
    }
    new
}

// ------------------------------------------------------------ second version

/// Lines of the units before and after that a request shows.
pub const AROUND: usize = 40;

/// Translates the lines of one unit without the current translation: it gets
/// only IDs and original text, so there is no way to show it. Asks again once
/// for lines the first reply left out. An error means no line came back.
pub async fn second_opinion(
    chat: &dyn Chat,
    prompts: &Prompts,
    p: &Profile,
    brief: &Brief,
    before: &[&str],
    lines: &[(i64, &str)],
    after: &[&str],
) -> Result<BTreeMap<i64, Second>> {
    // The synopsis stands in for a summary that is not there yet.
    let story = if brief.notes.summary.trim().is_empty() { &brief.notes.synopsis } else { &brief.notes.summary };
    let glossary: Vec<String> = brief
        .glossary
        .iter()
        .filter(|t| !t.target.trim().is_empty() && lines.iter().any(|(_, s)| s.contains(&t.source)))
        .map(|t| format!("- {} = {}", t.source, t.target))
        .collect();
    let system = fill(
        &prompts.story_check_system,
        &[
            ("kind", kind(brief.prose)),
            ("source_lang", language_name(&p.source_lang)),
            ("target_lang", language_name(&p.target_lang)),
            ("honorifics", honorifics_rule(&p.source_lang, p.style.honorifics == Honorifics::Keep)),
            ("summary", &or_none(clip(story, 2000))),
            ("characters", &character_list(&brief.characters)),
            ("glossary", &or_none(glossary.join("\n"))),
        ],
    );
    let flat = |s: &str| s.replace(['\r', '\n'], " ");
    let around = |v: &[&str]| or_none(v.iter().map(|s| flat(s)).collect::<Vec<_>>().join("\n"));
    // Short numbers are easier to copy than database IDs.
    let numbered: Vec<String> =
        lines.iter().enumerate().map(|(i, (_, s))| json!({"id": i + 1, "text": flat(s)}).to_string()).collect();
    let user = fill(
        &prompts.story_check_user,
        &[("before", &around(before)), ("lines", &numbered.join("\n")), ("after", &around(after))],
    );
    let chars: usize = lines.iter().map(|(_, s)| s.chars().count()).sum();
    let req = ChatRequest {
        system: Some(system),
        messages: vec![Msg::user(user)],
        max_tokens: (chars as u32 * 4 + lines.len() as u32 * 80 + 512).min(8192),
        temperature: Some(p.review.temperature),
        ..Default::default()
    };
    let cleaning = TranslateRequest {
        source_lang: p.source_lang.clone(),
        target_lang: p.target_lang.clone(),
        prose: brief.prose,
        ..Default::default()
    };
    let mut out = BTreeMap::new();
    let mut last = BackendError::BadReply("no line came back in the form asked for".into());
    for _ in 0..2 {
        match chat.complete(&req).await {
            Ok(reply) => {
                for (n, s) in parse_lines(&reply) {
                    let Some((id, _)) = n.checked_sub(1).and_then(|i| lines.get(i)) else { continue };
                    if let Some(text) = accept(&cleaning, &s.text) {
                        out.entry(*id).or_insert(Second { text, ..s });
                    }
                }
            }
            Err(e @ BackendError::BadReply(_)) => last = e,
            Err(e) => return Err(e),
        }
        if out.len() == lines.len() {
            break;
        }
    }
    if out.is_empty() { Err(last) } else { Ok(out) }
}

/// Finds `{"id": …, "en": …}` objects anywhere in a reply: one per line, in a
/// list, inside another object, in a code fence or after some thinking.
fn parse_lines(reply: &str) -> Vec<(usize, Second)> {
    fn take(v: &Value, out: &mut Vec<(usize, Second)>) {
        match v {
            Value::Array(a) => a.iter().for_each(|x| take(x, out)),
            Value::Object(o) => {
                let id = o.get("id").and_then(|i| i.as_u64().or_else(|| i.as_str()?.trim().parse().ok()));
                let text = |k: &str| o.get(k).and_then(Value::as_str).unwrap_or_default().trim().to_string();
                match id {
                    Some(id) => out.push((id as usize, Second { speaker: text("speaker"), about: text("about"), text: text("en") })),
                    None => o.values().for_each(|x| take(x, out)),
                }
            }
            _ => {}
        }
    }
    let mut rest = reply.rfind("</think>").map_or(reply, |i| &reply[i + 8..]);
    let mut out = Vec::new();
    while let Some(i) = rest.find('{') {
        rest = &rest[i..];
        let mut one = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
        match one.next() {
            Some(Ok(v)) => {
                take(&v, &mut out);
                rest = &rest[one.byte_offset()..];
            }
            _ => rest = &rest[1..],
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use mt_backends::chat::Egress;

    use super::*;

    struct Fake {
        replies: Mutex<Vec<&'static str>>,
        seen: Mutex<Vec<ChatRequest>>,
    }

    fn fake(replies: &[&'static str]) -> Fake {
        Fake { replies: Mutex::new(replies.to_vec()), seen: Mutex::default() }
    }

    #[async_trait]
    impl Chat for Fake {
        fn egress(&self) -> Egress {
            Egress::Local
        }
        async fn complete(&self, r: &ChatRequest) -> Result<String> {
            self.seen.lock().unwrap().push(r.clone());
            Ok(self.replies.lock().unwrap().remove(0).to_string())
        }
    }

    fn who(source: &str, target: &str, gender: &str, about: &str) -> Character {
        Character {
            source_name: source.into(),
            target_name: target.into(),
            gender: gender.into(),
            about: about.into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_draft_never_replaces_what_the_user_wrote() {
        let mine = [who("玲子", "Reiko", "woman", ""), who("健", "Ken", "", "her brother")];
        let draft = Draft {
            summary: "A story.".into(),
            characters: vec![
                who("玲子", "Leiko", "man", "a student"),
                who("健", "Ken", "man", "a stranger"),
                who("猫", "Neko", "unknown", ""),
            ],
        };
        let user = Notes { summary: "Mine.".into(), ..Default::default() };
        let (n, c) = merge(&user, &mine, &draft, "t1".into());
        assert_eq!((n.summary.as_str(), n.summary_drafted, n.drafted_at.as_str()), ("Mine.", false, "t1"));
        assert_eq!((c[0].target_name.as_str(), c[0].gender.as_str(), c[0].about.as_str()), ("Reiko", "woman", "a student"));
        assert_eq!(c[0].drafted, ["about"]);
        assert_eq!((c[1].gender.as_str(), c[1].about.as_str()), ("man", "her brother"));
        assert_eq!(c[2].drafted, ["name", "gender"]);

        // A second draft may correct the first, but not what the user has
        // changed since.
        let mut edited = c.clone();
        edited[0].about = "a teacher".into();
        let edited = keep_marks(&c, &edited);
        assert!(edited[0].drafted.is_empty());
        assert_eq!(edited[1].drafted, ["gender"]);
        let again = Draft { characters: vec![who("玲子", "R", "man", "x"), who("健", "Ken", "woman", "x")], ..draft };
        let (n, c) = merge(&Notes::default(), &edited, &again, "t2".into());
        assert_eq!((n.summary.as_str(), n.summary_drafted), ("A story.", true));
        assert_eq!((c[0].gender.as_str(), c[0].about.as_str()), ("woman", "a teacher"));
        assert_eq!((c[1].gender.as_str(), c[1].about.as_str()), ("woman", "her brother"));
    }

    #[tokio::test]
    async fn long_text_is_read_in_parts_that_build_on_each_other() {
        let mut p = Profile::default();
        p.review.context_tokens = 4096; // room for 1000 characters
        let line = "あ".repeat(400);
        let chat = fake(&[
            "sorry",
            r#"{"summary": "One.", "characters": [{"name": "玲子", "translated": "Reiko", "gender": "female", "about": "a girl"}]}"#,
            r#"```json
            {"summary": "Two.", "characters": [{"name": "玲子", "translated": "Reiko", "gender": "unknown", "about": ""},
            {"name": "健", "translated": "Ken", "gender": "man", "about": "her brother"}]}
            ```"#,
        ]);
        let d = draft_notes(&chat, &Prompts::load(None), &p, &[&line, &line, &line], &Brief::default()).await.unwrap();
        assert_eq!(d.summary, "Two.");
        assert_eq!((d.characters[0].gender.as_str(), d.characters[0].about.as_str()), ("woman", "a girl"));
        assert_eq!(d.characters[1].target_name, "Ken");
        let seen = chat.seen.lock().unwrap();
        assert_eq!(seen.len(), 3, "one retry, then the second part");
        assert!(seen[2].messages[0].text.contains("One."));
    }

    #[tokio::test]
    async fn replies_are_read_tolerantly_and_missing_lines_asked_once_more() {
        let chat = fake(&[
            "Here you go:\n```\n{\"id\": 1, \"speaker\": \"Ken\", \"about\": \"Reiko\", \"en\": \"She left.\"},\n{\"id\": 2, \"en\": \n```",
            "{\"lines\": [{\"id\": \"2\", \"speaker\": \"Reiko\", \"about\": \"\", \"en\": \"I'm back.\"}, {\"id\": 9, \"en\": \"made up\"}, {\"id\": 1, \"en\": \"later\"}]}",
        ]);
        let brief = Brief {
            notes: Notes { summary: "Two siblings.".into(), ..Default::default() },
            characters: vec![who("玲子", "Reiko", "woman", "Ken's sister")],
            ..Default::default()
        };
        let lines = [(70, "出て行った"), (71, "ただいま")];
        let r = second_opinion(&chat, &Prompts::load(None), &Profile::default(), &brief, &["前"], &lines, &["後"]).await.unwrap();
        assert_eq!(r[&70], Second { speaker: "Ken".into(), about: "Reiko".into(), text: "She left.".into() });
        assert_eq!(r[&71].text, "I'm back.");
        assert_eq!(r.len(), 2);
        let seen = chat.seen.lock().unwrap();
        let system = seen[0].system.as_ref().unwrap();
        assert!(system.contains("Two siblings.") && system.contains("- 玲子 = Reiko: woman; Ken's sister"), "{system}");
        assert!(!system.contains("{{") && !seen[0].messages[0].text.contains("{{"));

        let chat = fake(&["no", "still no"]);
        let e = second_opinion(&chat, &Prompts::load(None), &Profile::default(), &brief, &[], &lines, &[]).await;
        assert!(matches!(e, Err(BackendError::BadReply(_))));
    }
}
