//! The words of an English line that name a person. [`mask`] opens each of
//! them as a choice, and [`text`] writes the line with other words in their
//! place. Pure functions; the lists and the exceptions are here.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// Who a word names, seen from the one speaking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Person {
    #[serde(rename = "1")]
    I,
    #[serde(rename = "2")]
    You,
    #[serde(rename = "m")]
    He,
    #[serde(rename = "f")]
    She,
    #[serde(rename = "n")]
    It,
    #[serde(rename = "1p")]
    We,
    #[serde(rename = "3p")]
    They,
}

use Person::*;

/// The order of the words in each list below.
const PERSONS: [Person; 7] = [I, You, He, She, It, We, They];

impl Person {
    pub fn is_gendered(self) -> bool {
        matches!(self, He | She)
    }

    pub fn name(self) -> &'static str {
        match self {
            I => "1",
            You => "2",
            He => "m",
            She => "f",
            It => "n",
            We => "1p",
            They => "3p",
        }
    }
}

/// The grammatical form of a word, which decides what it can be swapped with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    Subject,
    Object,
    Determiner,
    Possessive,
    Reflexive,
    Is,
    Has,
    Will,
    Would,
    /// Words with a male and a female form only.
    Master,
    Sir,
    Fiance,
    Mister,
}

use Form::*;

impl Form {
    /// Where a word is in two lists, the first form here counts.
    const ALL: [Form; 13] =
        [Subject, Object, Determiner, Possessive, Reflexive, Is, Has, Will, Would, Master, Sir, Fiance, Mister];

    pub fn words(self) -> &'static [&'static str] {
        match self {
            Subject => &["I", "you", "he", "she", "it", "we", "they"],
            Object => &["me", "you", "him", "her", "it", "us", "them"],
            Determiner => &["my", "your", "his", "her", "its", "our", "their"],
            Possessive => &["mine", "yours", "his", "hers", "its", "ours", "theirs"],
            Reflexive => &["myself", "yourself", "himself", "herself", "itself", "ourselves", "themselves"],
            Is => &["I'm", "you're", "he's", "she's", "it's", "we're", "they're"],
            Has => &["I've", "you've", "he's", "she's", "it's", "we've", "they've"],
            Will => &["I'll", "you'll", "he'll", "she'll", "it'll", "we'll", "they'll"],
            Would => &["I'd", "you'd", "he'd", "she'd", "it'd", "we'd", "they'd"],
            Master => &["master", "mistress"],
            Sir => &["sir", "ma'am"],
            Fiance => &["fiancé", "fiancée"],
            Mister => &["Mr.", "Ms."],
        }
    }

    /// Only a male and a female form.
    pub fn is_title(self) -> bool {
        self.words().len() == 2
    }

    fn persons(self) -> &'static [Person] {
        if self.is_title() { &[He, She] } else { &PERSONS }
    }
}

fn find(word: &str) -> Option<(Form, Person)> {
    let word = word.to_lowercase();
    Form::ALL.into_iter().find_map(|f| {
        let i = f.words().iter().position(|w| w.to_lowercase() == word)?;
        Some((f, f.persons()[i]))
    })
}

/// Who a word from the lists names.
pub fn person(word: &str) -> Option<Person> {
    find(word).map(|(_, p)| p)
}

/// A line in pieces: text at even places, open words at odd ones.
#[derive(Debug, Clone, PartialEq)]
pub enum Piece {
    Text(String),
    Word(Form, String),
}

/// After "her" and "his", these start something new, so the word stands alone.
const NOT_OWNED: &[&str] = &[
    "and", "or", "to", "for", "in", "at", "with", "from", "on", "as", "off", "out", "up", "down", "back", "away", "the",
    "a", "an", "this", "that", "so", "by", "here", "there", "now", "again", "when", "if", "because", "like", "too",
    "right", "before", "after", "then", "just", "over", "into", "get", "go", "be", "do", "of", "is", "was",
];
/// After "it", these mean that nothing in particular is named ("it is late").
const EMPTY_IT: &[&str] = &[
    "is", "was", "seems", "seemed", "really", "would", "will", "might", "may", "must", "could", "can", "has", "had",
    "looks", "appears", "turns", "isn't", "wasn't", "won't", "be", "to", "that",
];
/// After these, "you" and "it" are objects.
const BEFORE_OBJECT: &[&str] = &[
    "to", "for", "at", "with", "of", "from", "by", "on", "than", "tell", "told", "give", "gave", "let", "like", "off",
    "help", "make", "see", "saw", "kill", "love", "hate", "leave", "left", "take", "took", "cherish", "save", "saved",
    "protect", "trust", "believe", "follow", "watch", "meet", "met",
];

fn is_letter(c: char) -> bool {
    c.is_ascii_alphabetic() || c == 'é'
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Length in bytes of the word `s` starts with.
fn word_len(s: &str) -> usize {
    if s.starts_with("Mr.") || s.starts_with("Ms.") {
        return 3;
    }
    let n = s.find(|c: char| !is_letter(c)).unwrap_or(s.len());
    let Some(tail) = s[n..].strip_prefix('\'') else { return n };
    match tail.find(|c: char| !c.is_ascii_lowercase()).unwrap_or(tail.len()) {
        0 => n,
        m => n + 1 + m,
    }
}

/// True if `s` starts with one of `words` as a whole word.
fn starts_with_word(s: &str, words: &[&str]) -> bool {
    words.iter().any(|w| s.strip_prefix(*w).is_some_and(|r| !r.starts_with(is_word_char)))
}

/// True if `s` ends with one of `words` and then white space.
fn ends_with_word(s: &str, words: &[&str]) -> bool {
    let t = s.trim_end();
    t.len() < s.len() && words.iter().any(|w| t.strip_suffix(*w).is_some_and(|r| !r.ends_with(is_word_char)))
}

/// `her` and `his` before a noun: a letter follows, and not a word such as "and".
fn owns(after: &str) -> bool {
    let next = after.trim_start();
    next.len() < after.len()
        && next.starts_with(|c: char| c.is_ascii_alphabetic())
        && !starts_with_word(next, NOT_OWNED)
}

/// The form a word is opened in, or `None` if it stays as it is.
fn opened(word: &str, before: &str, after: &str) -> Option<Form> {
    let (form, _) = find(word)?;
    let w = word.to_lowercase();
    let w = w.as_str();
    let pre = before.to_lowercase();
    let post = after.to_lowercase();
    let next = post.trim_start();
    let empty_it =
        w == "it" && (post.starts_with('\'') || (next.len() < post.len() && starts_with_word(next, EMPTY_IT)));
    let you_see = w == "you"
        && [" see", " know"].iter().any(|v| {
            after.strip_prefix(v).is_some_and(|r| r.starts_with(['.', ',', '!', '?']))
        });
    let my_my = w == "my" && (post.starts_with(", my") || pre.ends_with("my, "));
    if matches!(w, "it's" | "it'll" | "it'd")
        || empty_it
        || pre.ends_with("thank ")
        || pre.ends_with("come to think of ")
        || (w == "it" && ends_with_word(&pre, &["make", "made"]))
        || you_see
        || my_my
    {
        return None;
    }
    Some(match w {
        "her" if !owns(after) => Object,
        "her" => Determiner,
        "his" if !owns(after) => Possessive,
        _ => form,
    })
}

/// Opens every word of a line that names a person.
pub fn mask(line: &str) -> Vec<Piece> {
    let s = line.replace('’', "'").replace("\r\n", "\n").replace(['\r', '\n'], " ");
    let (mut out, mut done, mut at, mut last) = (Vec::new(), 0, 0, ' ');
    while let Some(c) = s[at..].chars().next() {
        if !is_letter(c) || is_letter(last) || last == '\'' {
            last = c;
            at += c.len_utf8();
            continue;
        }
        let end = at + word_len(&s[at..]);
        if let Some(form) = opened(&s[at..end], &s[..at], &s[end..]) {
            out.push(Piece::Text(s[done..at].into()));
            out.push(Piece::Word(form, s[at..end].into()));
            done = end;
        }
        last = s[..end].chars().next_back().unwrap_or(' ');
        at = end;
    }
    out.push(Piece::Text(s[done..].into()));
    out
}

/// The open words: their places and what they are now.
pub fn slots(pieces: &[Piece]) -> impl Iterator<Item = (usize, Form, &str)> {
    pieces.iter().enumerate().filter_map(|(j, p)| match p {
        Piece::Word(f, w) => Some((j, *f, w.as_str())),
        Piece::Text(_) => None,
    })
}

/// What an open word can be. "You" and "it" can be subject or object.
pub fn options(form: Form, word: &str) -> Vec<&'static str> {
    let mut v = form.words().to_vec();
    if matches!(word.to_lowercase().as_str(), "you" | "it") {
        v = Subject.words().to_vec();
        v.extend(Object.words().iter().filter(|w| !Subject.words().contains(w)));
    }
    v
}

fn capital(w: &str) -> String {
    let mut c = w.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// "I", "I'm" and so on, whose capital says nothing about the place in the sentence.
fn always_capital(w: &str) -> bool {
    w.strip_prefix('I').is_some_and(|r| !r.starts_with(is_word_char))
}

/// `word` with the capital the old word had.
pub fn cap(word: &str, old: &str) -> String {
    if old.starts_with(char::is_uppercase) && !always_capital(old) { capital(word) } else { word.into() }
}

/// True if `s` ends where a new sentence starts. "Well... I" goes on.
fn at_start(s: &str) -> bool {
    let t = s.trim_end();
    !s.contains(|c: char| c.is_ascii_alphabetic()) || (t.ends_with(['.', '!', '?']) && !t.ends_with("..."))
}

/// The line, with the words at some places swapped.
pub fn text(pieces: &[Piece], swaps: &BTreeMap<usize, String>) -> String {
    let mut out = String::new();
    for (j, p) in pieces.iter().enumerate() {
        match (p, swaps.get(&j)) {
            (Piece::Text(t), _) => out.push_str(t),
            (Piece::Word(_, w), None) => out.push_str(w),
            (Piece::Word(_, old), Some(new)) => {
                let new = cap(new, old);
                let new = if old.starts_with('I') && at_start(&out) { capital(&new) } else { new };
                out.push_str(&new);
            }
        }
    }
    out
}

/// True if the word at `j` is an object going by what stands before it.
pub fn is_object(pieces: &[Piece], j: usize) -> bool {
    match j.checked_sub(1).and_then(|i| pieces.get(i)) {
        Some(Piece::Text(t)) => ends_with_word(&t.to_lowercase(), BEFORE_OBJECT),
        _ => false,
    }
}

/// The word at `j` once for every person it could name.
pub fn variants(pieces: &[Piece], j: usize) -> BTreeMap<Person, String> {
    let Some(Piece::Word(form, old)) = pieces.get(j) else { return BTreeMap::new() };
    let either = *form == Subject && matches!(old.to_lowercase().as_str(), "you" | "it");
    let form = if either && is_object(pieces, j) { Object } else { *form };
    let mut v: BTreeMap<Person, String> =
        form.persons().iter().zip(form.words()).map(|(p, w)| (*p, w.to_string())).collect();
    if let Some(p) = person(old) {
        v.insert(p, old.clone());
    }
    v
}

/// The words of a sentence in lower case.
fn split(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !(is_word_char(c) || c == '\''))
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect()
}

/// Every form of the words that name this person.
fn forms_of(p: Person) -> BTreeSet<String> {
    let i = PERSONS.iter().position(|x| *x == p).unwrap_or_default();
    Form::ALL.into_iter().filter(|f| !f.is_title()).map(|f| f.words()[i].to_lowercase()).collect()
}

/// The model's correction if it is a small one, or else the plain swap.
/// Another form of the same person counts: "brought she" becomes "brought her".
pub fn repair(current: &str, swapped: &str, reply: &str, new: &[&str]) -> String {
    let (a, b) = (split(swapped), split(reply));
    let names = |w: &str| {
        let forms = person(w).map(forms_of).unwrap_or_default();
        b.iter().any(|x| forms.contains(x) || *x == w.to_lowercase())
    };
    let small = !b.is_empty()
        && a.len().abs_diff(b.len()) <= 2
        && b.iter().filter(|w| !a.contains(w)).count() <= 2
        && new.iter().all(|w| names(w))
        && reply.trim() != current.trim();
    if small { reply.trim().into() } else { swapped.into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The open words in brackets, with a letter for their form.
    fn show(line: &str) -> String {
        mask(line)
            .iter()
            .map(|p| match p {
                Piece::Text(t) => t.clone(),
                Piece::Word(f, w) => {
                    let f = match f {
                        Subject => "s",
                        Object => "o",
                        Determiner => "d",
                        Possessive => "p",
                        Reflexive => "r",
                        Is => "is",
                        Has => "has",
                        Will => "will",
                        Would => "would",
                        _ => "t",
                    };
                    format!("[{w}:{f}]")
                }
            })
            .collect()
    }

    #[test]
    fn words_that_name_a_person_are_opened() {
        for (line, want) in [
            ("I lost her umbrella.", "[I:s] lost [her:d] umbrella."),
            ("I lost her!", "[I:s] lost [her:o]!"),
            ("Give her the umbrella", "Give [her:o] the umbrella"),
            ("I saw her and ran", "[I:s] saw [her:o] and ran"),
            ("We met her android", "[We:s] met [her:d] android"),
            ("The hat is his.", "The hat is [his:p]."),
            ("This is his hat", "This is [his:d] hat"),
            ("He’s late, she'll wait", "[He's:is] late, [she'll:will] wait"),
            ("You've lost it", "[You've:has] lost [it:s]"),
            ("I'd ask him myself", "[I'd:would] ask [him:o] [myself:r]"),
            ("Mr. Oak and Ms. Elm", "[Mr.:t] Oak and [Ms.:t] Elm"),
            ("Mrs. Oak's master", "Mrs. Oak's [master:t]"),
            ("My fiancé, sir", "[My:d] [fiancé:t], [sir:t]"),
            ("Her fiancée, ma'am", "[Her:d] [fiancée:t], [ma'am:t]"),
            ("The dog wags its tail", "The dog wags [its:d] tail"),
            ("Hers? Theirs?", "[Hers:p]? [Theirs:p]?"),
            ("The theme, item, sheer", "The theme, item, sheer"),
        ] {
            assert_eq!(show(line), want);
        }
    }

    #[test]
    fn set_phrases_stay_closed() {
        for line in [
            "Thank you for the tea",
            "It's raining",
            "It'll be fine",
            "it is late",
            "It wasn't so",
            "it seems so",
            "Can they make it?".strip_prefix("Can they ").unwrap(),
            "Nobody made it",
            "Come to think of it",
            "you see, trains",
            "you know?",
            "My, my",
            "don't 'im",
        ] {
            assert_eq!(show(line), line);
        }
        assert_eq!(show("You see trains, you know them"), "[You:s] see trains, [you:s] know [them:o]");
        assert_eq!(show("it itches"), "[it:s] itches");
        assert_eq!(show("Remake it"), "Remake [it:s]");
    }

    fn swap(line: &str, words: &[&str]) -> String {
        let m = mask(line);
        let places: Vec<usize> = slots(&m).map(|s| s.0).collect();
        text(&m, &places.into_iter().zip(words.iter().map(|w| w.to_string())).filter(|(_, w)| !w.is_empty()).collect())
    }

    #[test]
    fn swapped_words_keep_the_capitals_right() {
        let table: &[(&str, &[&str], &str)] = &[
            ("I can't stop.", &["she"], "She can't stop."),
            ("So I left. I ran.", &["he", "he"], "So he left. He ran."),
            ("Well... I left", &["she"], "Well... she left"),
            ("\"I'm cold\"", &["he's"], "\"He's cold\""),
            ("He left", &["I"], "I left"),
            ("Her hat", &["his"], "His hat"),
            ("It broke", &["they"], "They broke"),
            ("Mr. Oak", &["Ms."], "Ms. Oak"),
            ("Master, he is here", &["mistress", "she"], "Mistress, she is here"),
            ("Is that my fiancé?", &["her", "fiancée"], "Is that her fiancée?"),
            ("Is that my fiancé?", &["", ""], "Is that my fiancé?"),
        ];
        for (line, words, want) in table {
            assert_eq!(swap(line, words), *want);
        }
    }

    #[test]
    fn a_word_is_offered_in_its_own_form() {
        let all = |line: &str, n: usize| {
            let m = mask(line);
            let (j, f, w) = slots(&m).nth(n).unwrap();
            (options(f, w).join(" "), variants(&m, j).into_values().collect::<Vec<_>>().join(" "))
        };
        let either = "I you he she it we they me him her us them";
        assert_eq!(all("Dad brought you along", 0), (either.into(), "I you he she it we they".into()));
        assert_eq!(all("Dad waited for you", 0), (either.into(), "me you him her it us them".into()));
        let owners = "my your his her its our their";
        assert_eq!(all("Find his hat", 0), (owners.into(), owners.into()));
        assert_eq!(all("Yes, Mistress", 0), ("master mistress".into(), "master Mistress".into()));
        assert_eq!(person("Fiancée"), Some(She));
        assert_eq!(person("his"), Some(He));
        assert_eq!(person("table"), None);
    }

    #[test]
    fn only_a_small_correction_is_taken() {
        let now = "Dad brought you along";
        let swapped = "Dad brought she along";
        for (reply, want) in [
            // Another form of the same person.
            ("Dad brought her along", "Dad brought her along"),
            // The wrong person, nothing, or a new sentence.
            ("Dad brought him along", swapped),
            ("", swapped),
            ("Her father was the one who took her with him", swapped),
            (now, swapped),
        ] {
            assert_eq!(repair(now, swapped, reply, &["she"]), want, "{reply}");
        }
        // Nothing was changed, although "she" is there already.
        assert_eq!(repair("She told him", "She told her", "She told him", &["her"]), "She told her");
        assert_eq!(repair("I am here", "She am here", "She is here", &["she"]), "She is here");
        assert_eq!(repair("Mr. Oak is here", "Ms. Oak is here", "Ms. Oak is here!", &["Ms."]), "Ms. Oak is here");
    }
}
