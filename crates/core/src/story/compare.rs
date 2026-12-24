//! The rule that decides which lines the story check shows. It is a plain
//! function, so it can be changed and tested without a model: changing it
//! needs no new replies, since the second versions are kept.

use std::collections::BTreeMap;

use super::{Brief, Second};

/// Target languages the rule works for.
pub fn supports(target_lang: &str) -> bool {
    target_lang.split('-').next() == Some("en")
}

/// Why a line deserves a look, or `None` if it seems fine.
///
/// A line is flagged only if both versions contain personal pronouns and
/// they are about different persons. The speaker, `second.about` and the notes
/// are there for a better rule; this one does not need them.
pub fn compare(now: &str, second: &Second, _brief: &Brief, target_lang: &str) -> Option<String> {
    if !supports(target_lang) {
        return None;
    }
    let (a, b) = (persons(now), persons(&second.text));
    if a.is_empty() || b.is_empty() || a.keys().eq(b.keys()) {
        return None;
    }
    let only = |x: &BTreeMap<Person, String>, y: &BTreeMap<Person, String>| {
        let v: Vec<String> =
            x.iter().filter(|(p, _)| !y.contains_key(p)).map(|(_, w)| format!("\u{201c}{w}\u{201d}")).collect();
        v.join(" and ")
    };
    let (gone, new) = (only(&a, &b), only(&b, &a));
    Some(match (gone.is_empty(), new.is_empty()) {
        (false, false) => format!("This line says {gone}; the second translation says {new} instead."),
        (false, true) => format!("This line says {gone}; the second translation does not."),
        _ => format!("The second translation says {new}; this line does not."),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Person {
    I,
    You,
    He,
    She,
    They,
    We,
}

/// The persons an English line's pronouns stand for, each with the first
/// word that shows it.
fn persons(text: &str) -> BTreeMap<Person, String> {
    let mut found = BTreeMap::new();
    let text = text.replace('\u{2019}', "'");
    for word in text.split(|c: char| !c.is_alphabetic() && c != '\'') {
        let word = word.trim_matches('\'').to_lowercase();
        // I'm, she'll, they've.
        let stem = word.split('\'').next().unwrap_or_default();
        let person = match stem {
            "i" | "me" | "my" | "mine" | "myself" => Person::I,
            "you" | "your" | "yours" | "yourself" | "yourselves" => Person::You,
            "he" | "him" | "his" | "himself" => Person::He,
            "she" | "her" | "hers" | "herself" => Person::She,
            "they" | "them" | "their" | "theirs" | "themselves" | "themself" => Person::They,
            "we" | "us" | "our" | "ours" | "ourselves" => Person::We,
            _ => continue,
        };
        found.entry(person).or_insert_with(|| if stem == "i" { "I".into() } else { stem.to_string() });
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flag(now: &str, second: &str) -> Option<String> {
        compare(now, &Second { text: second.into(), ..Default::default() }, &Brief::default(), "en")
    }

    #[test]
    fn different_persons_are_flagged_in_plain_words() {
        assert_eq!(
            flag("That's his fiancee!", "That's her fiance!").unwrap(),
            "This line says \u{201c}his\u{201d}; the second translation says \u{201c}her\u{201d} instead."
        );
        assert_eq!(
            flag("I told him.", "I told you about him.").unwrap(),
            "The second translation says \u{201c}you\u{201d}; this line does not."
        );
        assert_eq!(
            flag("He hurt himself for us.", "He got hurt.").unwrap(),
            "This line says \u{201c}us\u{201d}; the second translation does not."
        );
    }

    #[test]
    fn the_same_persons_in_other_words_are_fine() {
        assert_eq!(flag("I'll do it myself.", "Let me handle that."), None);
        assert_eq!(flag("SHE\u{2019}S GONE!", "Her? Gone."), None);
        assert_eq!(flag("You two, by yourselves?", "Is it just you?"), None);
        assert_eq!(flag("Th-they're here", "It's them!"), None);
    }

    #[test]
    fn a_version_without_pronouns_says_nothing() {
        assert_eq!(flag("Let's go!", "He's leaving!"), None);
        assert_eq!(flag("He's leaving!", "Off to school."), None);
        // Words that only contain a pronoun.
        assert_eq!(flag("The theme here is unusual.", "She knows."), None);
        assert_eq!(flag("", "She knows."), None);
    }

    #[test]
    fn other_target_languages_are_left_alone() {
        let s = Second { text: "she".into(), ..Default::default() };
        assert!(compare("he", &s, &Brief::default(), "en").is_some());
        assert_eq!(compare("he", &s, &Brief::default(), "de"), None);
        assert!(supports("en-us") && !supports("es") && !supports(""));
    }
}
