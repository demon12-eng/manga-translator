//! Story notes: the second model reads the whole text, writes who is in it and
//! what happens, and then looks for proof of who is a woman or a man. A gender
//! counts as settled only if the proof is a word that really is in the text or
//! the synopsis, or if the user says so.

use mt_backends::{translate::Character, Result};
use serde::{Deserialize, Serialize};

use super::{
    ask::{Asker, Shape},
    check::{flat, label, listing, Story},
    Brief, Draft, Notes, Unit,
};

/// Characters read at a time, so that the notes so far and the reply still fit.
const PART: usize = 5500;
const TOKENS: u32 = 1800;
const SYNOPSIS: usize = 3000;

/// Japanese words that show a gender, in the notes' own evidence.
const SHOWS_GENDER: &[&str] = &[
    "娘", "嬢", "王子", "王女", "姫", "妹", "姉", "兄", "弟", "母", "父", "息子", "女", "男", "少年", "婆", "爺", "妃", "夫", "妻", "彼",
    "殿下", "乙女",
];
const FEMALE: &[&str] = &["母", "姉", "妹", "娘", "妻", "奥さん", "女", "姫", "嬢", "婆", "ばあ"];
/// 彼 is one as well, but not in 彼女.
const MALE: &[&str] = &["父", "兄", "弟", "息子", "夫", "王子", "男", "爺", "じい", "親父", "おやじ"];

const FEMALE_EN: &[&str] = &[
    "woman", "women", "girl", "lady", "sister", "daughter", "mother", "mom", "mum", "wife", "aunt", "niece", "grandmother",
    "granddaughter", "queen", "princess", "empress", "duchess", "countess", "heroine", "girlfriend", "fiancée", "bride",
    "widow", "actress", "goddess", "witch", "maid", "schoolgirl", "villainess", "female",
];
const MALE_EN: &[&str] = &[
    "man", "men", "boy", "gentleman", "brother", "son", "father", "dad", "husband", "uncle", "nephew", "grandfather",
    "grandson", "king", "prince", "emperor", "duke", "count", "boyfriend", "fiancé", "groom", "widower", "actor", "god",
    "schoolboy", "male",
];
const SHE: &[&str] = &["she", "her", "hers", "herself"];
const HE: &[&str] = &["he", "him", "his", "himself"];

/// The notes in the form the model writes them, and reads them back.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Written {
    characters: Vec<Who>,
    summary: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Who {
    ja: String,
    en: String,
    gender_evidence: String,
    gender: String,
    speech: String,
    relations: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Answers {
    characters: Vec<Answer>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Answer {
    name: String,
    also_called: String,
    proof: String,
    gender: String,
}

/// The word that proves a gender, and the line it is in.
type Proof = (String, String);

/// The first `n` characters.
fn clip(s: &str, n: usize) -> String {
    s.trim().chars().take(n).collect()
}

fn is_japanese(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{4e00}'..='\u{9fff}')
}

/// Runs of Japanese in `s` that are in the text.
fn quoted_japanese<'a>(s: &'a str, text: &str) -> Vec<&'a str> {
    s.split(|c: char| !is_japanese(c)).filter(|w| !w.is_empty() && text.contains(w)).collect()
}

fn has(s: &str, words: &[&str]) -> bool {
    words.iter().any(|w| s.contains(w))
}

/// The line a quoted word is in, with its number: the one named before the
/// quote, or else the first. The model may have quoted a word about someone
/// else, so the user gets to see it.
fn line_of(word: &str, proof: &str, lines: &[(String, String)]) -> String {
    let before = proof.split(word).next().unwrap_or_default();
    let named = before.split(|c: char| !(c.is_ascii_digit() || c == '.')).filter(|s| !s.is_empty()).next_back();
    let holds = |l: &&(String, String)| l.1.contains(word);
    let line = lines.iter().filter(holds).find(|l| Some(l.0.as_str()) == named).or_else(|| lines.iter().find(holds));
    line.map(|(n, t)| clip(&format!("{n} {t}"), 120)).unwrap_or_default()
}

/// The word in `proof` that proves a woman (or a man) going by the Japanese text.
fn proof_in_text(proof: &str, woman: bool, text: &str) -> Option<String> {
    // "Our son", said by a parent, says nothing about the parent.
    let proof = proof.replace("うちの息子", "").replace("うちの娘", "");
    let he = |w: &str| w.split("彼").skip(1).any(|rest| !rest.starts_with('女'));
    quoted_japanese(&proof, text)
        .into_iter()
        .find(|w| if woman { has(w, FEMALE) } else { has(w, MALE) || he(w) })
        .map(|w| clip(w, 20))
}

fn words(s: &str) -> impl Iterator<Item = String> + '_ {
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(|w| w.to_lowercase())
}

/// The same for a synopsis in English: one of the quotes stands in it, near
/// the person's name, and has a word for one gender only. "His sister" is
/// about a woman: a pronoun counts only where there is no such noun.
fn proof_in_synopsis(proof: &str, woman: bool, who: &Who, synopsis: &str) -> Option<Proof> {
    let written: Vec<&str> = synopsis.split_inclusive(['.', '!', '?', '\n']).filter(|s| !s.trim().is_empty()).collect();
    let sentences: Vec<String> = written.iter().map(|s| s.to_lowercase()).collect();
    let names: Vec<String> = words(&who.en).filter(|w| w.chars().count() > 2).chain([who.ja.trim().to_lowercase()]).collect();
    let named = |s: &str| names.iter().any(|n| !n.is_empty() && s.contains(n.as_str()));
    proof.split(['"', '“', '”', '「', '」']).skip(1).step_by(2).find_map(|quote| {
        let quote = quote.trim();
        let q = quote.to_lowercase();
        let i = sentences.iter().position(|s| !q.is_empty() && s.contains(q.trim_end_matches(['.', '!', '?', ','])))?;
        if !named(&sentences[i]) && !i.checked_sub(1).is_some_and(|k| named(&sentences[k])) {
            return None;
        }
        let holds = |list: &[&str]| words(&q).any(|w| list.contains(&w.as_str()));
        let (noun_f, noun_m) = (holds(FEMALE_EN), holds(MALE_EN));
        let (f, m) = if noun_f || noun_m { (noun_f, noun_m) } else { (holds(SHE), holds(HE)) };
        ((f, m) == (woman, !woman)).then(|| (clip(quote, 40), clip(written[i], 120)))
    })
}

/// The text in parts of at most [`PART`] characters, whole units each.
fn parts(units: &[Unit], prose: bool, room: usize) -> Vec<String> {
    let mut out: Vec<(String, usize)> = Vec::new();
    for u in units {
        let t = format!("{} {}\n{}", if prose { "Chapter" } else { "Page" }, u.label, listing(u));
        let n = t.chars().count();
        match out.last_mut().filter(|(_, size)| size + n <= room) {
            Some((text, size)) => {
                text.push('\n');
                text.push_str(&t);
                *size += n;
            }
            None => out.push((t, n)),
        }
    }
    out.into_iter().map(|p| p.0).collect()
}

fn gender(s: &str) -> &'static str {
    match s {
        "female" => "woman",
        "male" => "man",
        _ => "unknown",
    }
}

/// What the user wrote guides the draft; an earlier draft does not.
fn known(b: &Brief) -> Option<Written> {
    let characters: Vec<Who> = b
        .characters
        .iter()
        .filter(|c| !c.is_drafted("name"))
        .map(|c| {
            let own = |field: &str, v: &str| if c.is_drafted(field) { String::new() } else { v.to_string() };
            let gender = match own("gender", &c.gender).as_str() {
                "woman" => "female",
                "man" => "male",
                _ => "unknown",
            };
            Who {
                ja: c.source_name.clone(),
                en: c.target_name.clone(),
                gender_evidence: if gender == "unknown" { "none" } else { "from the translator" }.into(),
                gender: gender.into(),
                speech: c.voice.clone(),
                relations: own("about", &c.about),
            }
        })
        .collect();
    let summary = if b.notes.summary_drafted { String::new() } else { b.notes.summary.clone() };
    (!characters.is_empty() || !summary.trim().is_empty()).then_some(Written { characters, summary })
}

/// The answer about character `k`: by name, or by position if none is missing.
fn answer_for<'a>(answers: &'a [Answer], who: &Who, k: usize, asked: usize) -> Option<&'a Answer> {
    let bare = |s: &str| s.replace(' ', "");
    let short = |a: &Answer| bare(a.name.split(" (").next().unwrap_or_default());
    // The same name first: a short name can be part of someone else's.
    let same = answers.iter().find(|a| !who.ja.is_empty() && (bare(&a.name) == bare(&who.ja) || short(a) == bare(&who.ja)));
    let by_name = same.or_else(|| answers.iter().find(|a| {
        let short = short(a);
        !who.ja.is_empty() && !short.is_empty() && (a.name.contains(&who.ja) || bare(&who.ja).contains(&short))
    }));
    by_name.or_else(|| answers.get(k).filter(|_| answers.len() == asked))
}

/// Reads the text of the whole book. `None` if no reply was of any use. `on`
/// gets how many requests are done, and how many there will be at most.
pub async fn draft_notes(ask: &Asker<'_>, story: &Story<'_>, on: &(dyn Fn(usize, usize) + Send + Sync)) -> Result<Option<Draft>> {
    let synopsis = clip(&story.brief.notes.synopsis, SYNOPSIS);
    let japanese = story.source_lang == "ja";
    let room = PART - synopsis.chars().count() / 2;
    let texts = parts(story.units, story.brief.prose, room);
    // The words that prove a gender are Japanese ones. In other languages only
    // the synopsis can, so one look is enough.
    let looks = if japanese { texts.len() } else { usize::from(!synopsis.is_empty()) };
    let total = texts.len() + looks;

    let shape = [
        (
            "characters",
            Shape::List(vec![
                ("ja", Shape::Text),
                ("en", Shape::Text),
                ("gender_evidence", Shape::Text),
                ("gender", Shape::OneOf(vec!["female", "male", "unknown"])),
                ("speech", Shape::Text),
                ("relations", Shape::Text),
            ]),
        ),
        ("summary", Shape::Text),
    ];
    let system = story.system(&story.prompts.story_notes);
    let mut notes = known(story.brief);
    let mut read = false;
    for (i, text) in texts.iter().enumerate() {
        on(i, total);
        let mut user = String::new();
        if !synopsis.is_empty() {
            user.push_str(&format!("Synopsis, written by someone who knows the story:\n{synopsis}\n\n"));
        }
        if let Some(n) = &notes {
            let so_far = serde_json::to_string(n).unwrap_or_default();
            user.push_str("Notes so far, from the pages before these. Return them complete, corrected and extended:\n");
            user.push_str(&so_far);
            user.push_str("\n\n");
        }
        user.push_str(text);
        if let Some(n) = ask.json::<Written>(&system, user, &shape, TOKENS).await? {
            notes = Some(n);
            read = true;
        }
    }
    let Some(mut notes) = notes.filter(|_| read) else { return Ok(None) };
    notes.characters.retain(|c| !c.ja.trim().is_empty());

    let mut all: String = story.units.iter().flat_map(|u| &u.lines).map(|l| l.source.replace('\n', " ")).collect();
    all.push_str(&synopsis);
    let lines: Vec<(String, String)> =
        story.units.iter().flat_map(|u| u.lines.iter().map(|l| (label(u, l), flat(&l.source)))).collect();
    let mut settled: Vec<Option<(&'static str, Proof)>> = vec![None; notes.characters.len()];
    // Whoever the user has already decided about needs no proof.
    let decided = |c: &Who| {
        story.brief.characters.iter().any(|k| !k.is_drafted("gender") && !k.gender.is_empty() && same_name(&k.source_name, &c.ja))
    };
    let shape = [(
        "characters",
        Shape::List(vec![
            ("name", Shape::Text),
            ("also_called", Shape::Text),
            ("proof", Shape::Text),
            ("gender", Shape::OneOf(vec!["female", "male", "unknown"])),
        ]),
    )];
    let system = story.system(&story.prompts.story_gender);
    for (i, text) in texts.iter().take(looks).enumerate() {
        let open: Vec<usize> =
            (0..settled.len()).filter(|k| settled[*k].is_none() && !decided(&notes.characters[*k])).collect();
        if open.is_empty() {
            break;
        }
        on(texts.len() + i, total);
        let mut user = String::new();
        if !synopsis.is_empty() {
            user.push_str(&format!(
                "Synopsis, written by someone who knows the story. A word in it that fits only one gender, such as \"she\" or \"his sister\", is proof too; quote it with the words around it:\n{synopsis}\n\n"
            ));
        }
        let people: Vec<String> =
            open.iter().map(|k| &notes.characters[*k]).map(|c| format!("{} ({}): {}", c.ja, c.en, c.relations)).collect();
        user.push_str(&format!("Chapter:\n{text}\n\nCharacters:\n{}", people.join("\n")));
        let answers = ask.json::<Answers>(&system, user, &shape, TOKENS).await?.unwrap_or_default().characters;
        for (n, k) in open.iter().enumerate() {
            let who = &notes.characters[*k];
            let Some(a) = answer_for(&answers, who, n, open.len()).filter(|a| a.gender != "unknown") else { continue };
            let woman = a.gender == "female";
            let in_text = japanese.then(|| proof_in_text(&a.proof, woman, &all)).flatten().map(|w| {
                let line = line_of(&w, &a.proof, &lines);
                (w, line)
            });
            if let Some(proof) = in_text.or_else(|| proof_in_synopsis(&a.proof, woman, who, &synopsis)) {
                settled[*k] = Some((gender(&a.gender), proof));
            }
        }
    }

    let characters = notes
        .characters
        .iter()
        .zip(settled)
        .map(|(c, s)| {
            // The notes' own evidence, if it really stands in the text.
            let shown = || {
                let w = quoted_japanese(&c.gender_evidence, &all).into_iter().find(|w| has(w, SHOWS_GENDER))?;
                (japanese && gender(&c.gender) != "unknown")
                    .then(|| (gender(&c.gender), (clip(w, 20), line_of(w, &c.gender_evidence, &lines))))
            };
            let (gender, (proof, proof_line)) = s.or_else(shown).unwrap_or((gender(&c.gender), Proof::default()));
            Character {
                source_name: clip(&c.ja, 60),
                target_name: clip(&c.en, 60),
                gender: gender.into(),
                proof,
                proof_line,
                about: clip(&c.relations, 400),
                speech: clip(&c.speech, 300),
                ..Default::default()
            }
        })
        .collect();
    Ok(Some(Draft { summary: clip(&notes.summary, 2000), characters }))
}

fn same_name(a: &str, b: &str) -> bool {
    !a.trim().is_empty() && a.trim().to_lowercase() == b.trim().to_lowercase()
}

fn same_person(a: &Character, b: &Character) -> bool {
    same_name(&a.source_name, &b.source_name) || same_name(&a.target_name, &b.target_name)
}

/// Fills in what is empty and replaces what an earlier draft wrote. What the
/// user entered or edited stays, and so does every name already there.
pub fn merge(notes: &Notes, characters: &[Character], draft: &Draft, at: String) -> (Notes, Vec<Character>) {
    let mut notes = Notes { drafted_at: at, ..notes.clone() };
    if !draft.summary.is_empty() && (notes.summary.trim().is_empty() || notes.summary_drafted) {
        notes.summary = draft.summary.clone();
        notes.summary_drafted = true;
    }
    // Someone only an earlier draft knew may have been a wrong guess.
    let untouched = |c: &Character| {
        let model = |field: &str, v: &str| v.is_empty() || c.is_drafted(field);
        c.is_drafted("name") && c.voice.is_empty() && model("gender", &c.gender) && model("about", &c.about)
    };
    let mut people: Vec<Character> =
        characters.iter().filter(|c| !untouched(c) || draft.characters.iter().any(|d| same_person(c, d))).cloned().collect();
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
        let news = !d.gender.is_empty() && (d.gender != "unknown" || c.gender.is_empty()) && (c.proof.is_empty() || !d.proof.is_empty());
        if news && (c.gender.is_empty() || c.is_drafted("gender")) {
            c.gender = d.gender.clone();
            c.proof = d.proof.clone();
            c.proof_line = d.proof_line.clone();
            mark(c, "gender");
        }
        if !d.about.is_empty() && (c.about.is_empty() || c.is_drafted("about")) {
            c.about = d.about.clone();
            mark(c, "about");
        }
        if !d.speech.is_empty() {
            c.speech = d.speech.clone();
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
        (c.drafted, c.proof, c.proof_line, c.speech) = Default::default();
        if let Some(o) = before {
            let same = |a: &str, b: &str| a.trim() == b.trim();
            c.drafted = o.drafted.clone();
            c.drafted.retain(|f| match f.as_str() {
                "name" => same(&o.target_name, &c.target_name) && same(&o.voice, &c.voice),
                "gender" => same(&o.gender, &c.gender),
                _ => same(&o.about, &c.about),
            });
            if same(&o.gender, &c.gender) {
                c.proof = o.proof.clone();
                c.proof_line = o.proof_line.clone();
            }
            c.speech = o.speech.clone();
        }
    }
    new
}

#[cfg(test)]
mod tests {
    use super::*;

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
                Character { proof: "兄さん".into(), speech: "gruff".into(), ..who("健", "Ken", "man", "a stranger") },
                who("猫", "Neko", "unknown", ""),
            ],
        };
        let user = Notes { summary: "Mine.".into(), ..Default::default() };
        let (n, c) = merge(&user, &mine, &draft, "t1".into());
        assert_eq!((n.summary.as_str(), n.summary_drafted, n.drafted_at.as_str()), ("Mine.", false, "t1"));
        assert_eq!((c[0].target_name.as_str(), c[0].gender.as_str(), c[0].about.as_str()), ("Reiko", "woman", "a student"));
        assert_eq!(c[0].drafted, ["about"]);
        assert_eq!((c[1].gender.as_str(), c[1].about.as_str(), c[1].speech.as_str()), ("man", "her brother", "gruff"));
        assert_eq!(c[2].drafted, ["name", "gender"]);
        assert_eq!(c.iter().map(Character::is_settled).collect::<Vec<_>>(), [true, true, false]);

        // A second draft may correct the first, but not what the user has
        // changed since, and a guess does not replace a proven gender.
        let mut edited = c.clone();
        edited[0].about = "a teacher".into();
        let edited = keep_marks(&c, &edited);
        assert!(edited[0].drafted.is_empty());
        assert_eq!((edited[1].drafted.as_slice(), edited[1].proof.as_str()), (&["gender".to_string()][..], "兄さん"));
        let again = Draft { characters: vec![who("玲子", "R", "man", "x"), who("健", "Ken", "woman", "x")], ..draft };
        let (n, c) = merge(&Notes::default(), &edited, &again, "t2".into());
        assert_eq!((n.summary.as_str(), n.summary_drafted), ("A story.", true));
        assert_eq!((c[0].gender.as_str(), c[0].about.as_str()), ("woman", "a teacher"));
        assert_eq!((c[1].gender.as_str(), c[1].about.as_str()), ("man", "her brother"));
        assert_eq!(c.len(), 2, "the cat was only the first draft's");
        // The user changes a proven gender: the proof goes with it.
        let mut wrong = c.clone();
        wrong[1].gender = "woman".into();
        let c = keep_marks(&c, &wrong);
        assert!(c[1].is_settled() && c[1].proof.is_empty() && c[1].drafted.is_empty());
    }

    #[test]
    fn a_gender_is_proven_only_by_a_word_in_the_text() {
        let text = "うちの息子がね姉さんは彼女と来た彼は王子だ";
        for (proof, woman, want) in [
            ("1.2 姉さん (about Rei)", true, Some("姉さん")),
            ("1.2 姉さん", false, None),
            // Not in the text, however likely it sounds.
            ("3.1 お嬢様", true, None),
            // A parent's words about a child.
            ("1.1 うちの息子", false, None),
            ("彼女", false, None),
            ("彼女", true, Some("彼女")),
            ("4.4 彼は", false, Some("彼は")),
            ("none", true, None),
        ] {
            assert_eq!(proof_in_text(proof, woman, text).as_deref(), want, "{proof}");
        }
    }

    #[test]
    fn a_synopsis_proves_a_gender_near_the_name() {
        let synopsis = "Rei Oak wakes up in a novel. She must save his sister Mia! The weather is bad. Ken follows her.";
        let rei = Who { ja: "レイ".into(), en: "Rei Oak".into(), ..Default::default() };
        let mia = Who { ja: "ミア".into(), en: "Mia".into(), ..Default::default() };
        let ken = Who { ja: "健".into(), en: "Ken".into(), ..Default::default() };
        for (who, proof, woman, want) in [
            (&rei, "\"She must save\" (about Rei)", true, Some("She must save")),
            (&rei, "\"She must save\"", false, None),
            // The noun counts, not the pronoun before it.
            (&mia, "“his sister Mia”", true, Some("his sister Mia")),
            (&mia, "“his sister Mia”", false, None),
            (&mia, "\"her sister\"", true, None),
            // Not in a sentence near the name.
            (&ken, "\"She must save\"", true, None),
            (&rei, "She must save", true, None),
        ] {
            let found = proof_in_synopsis(proof, woman, who, synopsis);
            assert_eq!(found.as_ref().map(|p| p.0.as_str()), want, "{proof} {woman}");
            assert!(found.is_none_or(|p| p.1.contains(&p.0)));
        }
    }

    #[test]
    fn a_proof_is_shown_with_its_line() {
        let lines = [("1.2", "姉さんだ"), ("3.1", "ただいま"), ("12.4", "ねえ、姉さん")].map(|(n, t)| (n.to_string(), t.to_string()));
        for (proof, want) in [
            ("12.4 姉さん (about Rei)", "12.4 ねえ、姉さん"),
            // A line that does not have the word, or none.
            ("3.1 姉さん", "1.2 姉さんだ"),
            ("姉さん", "1.2 姉さんだ"),
        ] {
            assert_eq!(line_of("姉さん", proof, &lines), want);
        }
        assert_eq!(line_of("兄さん", "兄さん", &lines), "");
    }

    #[test]
    fn answers_are_matched_by_name_and_else_by_position() {
        let a = |name: &str, gender: &str| Answer { name: name.into(), gender: gender.into(), ..Default::default() };
        let w = |ja: &str| Who { ja: ja.into(), ..Default::default() };
        let v = [a("健 (Ken)", "male"), a("オーク玲子", "female"), a("the shopkeeper", "male")];
        assert_eq!(answer_for(&v, &w("玲子"), 0, 3).unwrap().gender, "female");
        assert_eq!(answer_for(&v, &w("健 (父)"), 1, 3).unwrap().gender, "male");
        assert_eq!(answer_for(&v, &w("店主"), 2, 3).unwrap().name, "the shopkeeper");
        assert_eq!(answer_for(&v, &w("店主"), 2, 4), None);
        // "Rei" is part of the first name, but someone else.
        let v = [a("レイナ", "female"), a("レイ (Rei)", "male")];
        assert_eq!(answer_for(&v, &w("レイ"), 0, 2).unwrap().gender, "male");
    }
}
