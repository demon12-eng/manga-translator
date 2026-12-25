//! The rules of the story check: which open words are worth a second look,
//! and what comes of the answers. Pure functions, meant to be tuned.

use std::collections::BTreeMap;

use super::words::{
    Form,
    Person::{self, *},
};

/// Whether any suggestion is recommended. Without it there is no badge and no
/// "Use all recommended": every one of them is only worth a look.
pub const RECOMMEND: bool = true;

/// Both passes must be this sure before "it" becomes a person, or "master"
/// becomes "mistress".
const SURE: f32 = 0.95;

/// The rule after the two passes: does a word that names `old` need a judge?
/// Each pass gives the person it chose and how likely that was.
pub fn doubtful(old: Person, passes: [(Person, f32); 2]) -> bool {
    let speakers = |p: Person| matches!(p, I | You | We);
    let new: Vec<(Person, f32)> = passes.into_iter().filter(|(p, _)| *p != old).collect();
    if new.is_empty() {
        return false;
    }
    // "Our" for "your", or "we" for "I", says nearly the same.
    if new.iter().all(|(p, _)| (old == We || *p == We) && speakers(old) && speakers(*p)) {
        return false;
    }
    // Someone who is spoken to is not "it".
    if speakers(old) && new.iter().all(|(p, _)| *p == It) {
        return false;
    }
    // "It" is usually right.
    if old == It {
        return new.len() == 2 && new[0].0 == new[1].0 && new.iter().all(|(_, p)| *p >= SURE);
    }
    true
}

/// Everything known about one doubtful word.
#[derive(Debug, Clone)]
pub struct Case<'a> {
    /// Whom the current translation names.
    pub old: Person,
    pub form: Form,
    /// What the two passes chose, and how likely that was.
    pub passes: [(Person, f32); 2],
    /// What the judge chose each time, with he and she put right by the notes;
    /// `None` if there was no usable answer.
    pub judged: [Option<Person>; 2],
    /// He or she, if both times the judge named the same person from the notes
    /// and that person's gender is settled.
    pub settled: Option<Person>,
    /// The word for each person.
    pub words: &'a BTreeMap<Person, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Recommend,
    /// Shown, but not recommended.
    Check,
    /// Not shown.
    Dismissed,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    pub status: Status,
    /// Who should be named.
    pub best: Person,
    /// Words for other people it could be, likeliest first, at most two.
    pub others: Vec<String>,
}

pub fn verdict(c: &Case) -> Verdict {
    let [(a, pa), (b, pb)] = c.passes;
    let [j1, j2] = c.judged;
    let votes: Vec<Person> = [Some(a), Some(b), j1, j2].into_iter().flatten().collect();
    let mut voted: Vec<Person> = Vec::new();
    for v in &votes {
        if !voted.contains(v) {
            voted.push(*v);
        }
    }
    let count = |p: Person| votes.iter().filter(|v| **v == p).count();
    let new: Vec<Person> = voted
        .iter()
        .copied()
        .filter(|p| *p != c.old && !(matches!(c.old, I | You | We) && *p == It))
        .collect();

    let (mut status, best) = if c.form.is_title() {
        let agreed = a == b && a != c.old && pa.min(pb) >= SURE;
        (if agreed { Status::Recommend } else { Status::Check }, if a != c.old { a } else { b })
    } else if new.is_empty() {
        (Status::Dismissed, c.old)
    } else if let Some(j) = j1.filter(|j| j1 == j2 && new.contains(j)) {
        // "Our" includes the other person, and "it" is usually right.
        let weak = c.old == We || j == We || c.old == It;
        (if weak { Status::Check } else { Status::Recommend }, j)
    } else {
        // The first of those with the most votes.
        let most = new.iter().map(|p| count(*p)).max().unwrap_or(0);
        let best = new.iter().copied().find(|p| count(*p) == most).unwrap_or(c.old);
        (if most >= 2 && j1 != j2 { Status::Check } else { Status::Dismissed }, best)
    };

    // Recommended only if all four answers mean the same third person, by name
    // and with a settled gender, or a thing. I, you, we and they never are.
    let certain = votes.len() == 4
        && if best == It {
            votes.iter().all(|v| *v == It)
        } else {
            best.is_gendered() && c.settled == Some(best) && votes.iter().all(|v| v.is_gendered())
        };
    if status == Status::Recommend && !certain {
        status = Status::Check;
    }

    let word = |p: &Person| c.words.get(p).cloned();
    let mut others: Vec<String> =
        voted.iter().filter(|p| **p != c.old && **p != best && **p != It).filter_map(word).collect();
    if best.is_gendered() && c.settled.is_none() {
        if let Some(w) = word(if best == He { &She } else { &He }).filter(|w| !others.contains(w)) {
            others.insert(0, w);
        }
    }
    others.truncate(2);
    Verdict { status, best, others }
}

/// The verdict on a whole line, from those on its doubtful words with the
/// person each will name. All that are not dismissed are changed together, so
/// one that is only worth a look makes the line so.
pub fn line_status(current: &str, words: &[(Status, Person)]) -> Status {
    let mut left = words.iter().filter(|w| w.0 != Status::Dismissed).peekable();
    if left.peek().is_none() {
        return Status::Dismissed;
    }
    // "His wife" cannot become "her wife" by the pronoun alone.
    let couple = current.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|w| matches!(w, "wife" | "husband"));
    if RECOMMEND && left.all(|(s, p)| *s == Status::Recommend && !(couple && p.is_gendered())) {
        Status::Recommend
    } else {
        Status::Check
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::story::words::{mask, person, slots, variants};

    #[test]
    fn small_differences_are_not_worth_a_judge() {
        for (old, a, b, want) in [
            (He, (He, 1.0), (He, 1.0), false),
            (He, (She, 0.4), (He, 0.9), true),
            (He, (It, 0.9), (He, 0.9), true),
            (You, (We, 1.0), (We, 1.0), false),
            (We, (I, 1.0), (You, 1.0), false),
            (We, (I, 1.0), (She, 1.0), true),
            (We, (They, 1.0), (We, 1.0), true),
            (I, (It, 1.0), (It, 1.0), false),
            (I, (It, 1.0), (He, 1.0), true),
            (It, (She, 0.99), (She, 0.96), true),
            (It, (She, 0.99), (She, 0.9), false),
            (It, (She, 0.99), (He, 0.99), false),
            (It, (She, 0.99), (It, 0.99), false),
        ] {
            assert_eq!(doubtful(old, [a, b]), want, "{old:?} {a:?} {b:?}");
        }
    }

    /// A verdict on the first open word of a line.
    fn rule(line: &str, passes: [(Person, f32); 2], judged: [Option<Person>; 2], settled: Option<Person>) -> (Status, Person, String) {
        let m = mask(line);
        let (j, form, word) = slots(&m).next().unwrap();
        let old = person(word).unwrap();
        let v = verdict(&Case { old, form, passes, judged, settled, words: &variants(&m, j) });
        (v.status, v.best, v.others.join(" "))
    }

    #[test]
    fn verdicts() {
        use Status::*;
        let p = |a, b| [(a, 0.99), (b, 0.99)];
        let hat = "Find his hat";
        let (he, she) = (Some(He), Some(She));
        for (line, passes, judged, settled, want) in [
            // All four mean the same woman, who is known to be one.
            (hat, p(She, She), [she, she], she, (Recommend, She, "")),
            // "He" for her is a slip about the same person.
            (hat, p(She, He), [she, she], she, (Recommend, She, "")),
            // One of them means someone else.
            (hat, p(She, I), [she, she], she, (Check, She, "my")),
            // I, you, we and they are never certain enough.
            (hat, p(I, I), [Some(I), Some(I)], None, (Check, I, "")),
            (hat, p(I, She), [Some(I), Some(I)], None, (Check, I, "her")),
            (hat, p(They, They), [Some(They), Some(They)], None, (Check, They, "")),
            // A thing, if all say so.
            (hat, p(It, It), [Some(It), Some(It)], None, (Recommend, It, "")),
            (hat, p(It, He), [Some(It), Some(It)], None, (Check, It, "")),
            // He or she on a guess, with the other one offered first.
            (hat, p(They, She), [she, she], None, (Check, She, "his their")),
            ("Find my hat", p(He, He), [he, he], None, (Check, He, "her")),
            // The judge finds the line right.
            (hat, p(She, She), [he, he], he, (Dismissed, She, "")),
            (hat, p(She, He), [he, he], he, (Dismissed, She, "")),
            // It cannot decide: two votes are needed.
            (hat, p(I, I), [Some(I), he], None, (Check, I, "")),
            (hat, p(I, He), [Some(They), he], None, (Dismissed, I, "their")),
            (hat, p(I, I), [None, he], None, (Check, I, "")),
            (hat, p(I, I), [None, None], None, (Dismissed, I, "")),
            // "Our" is close to "your", and "it" is usually right.
            ("Find your hat", p(We, She), [Some(We), Some(We)], None, (Check, We, "her")),
            ("Find our hat", p(She, She), [she, she], she, (Check, She, "")),
            ("Find its hat", p(She, She), [she, she], she, (Check, She, "")),
            // A person does not become a thing.
            ("Find my hat", p(It, He), [Some(It), Some(It)], None, (Dismissed, He, "her")),
            // Titles go by the two passes, and by the notes.
            ("Yes, master", p(She, She), [she, she], she, (Recommend, She, "")),
            ("Yes, master", p(She, She), [he, he], he, (Check, She, "")),
            ("Yes, master", p(She, She), [she, she], None, (Check, She, "master")),
            ("Yes, master", [(She, 0.99), (She, 0.7)], [she, she], she, (Check, She, "")),
            ("Yes, master", p(He, She), [she, she], she, (Check, She, "")),
        ] {
            let want = (want.0, want.1, want.2.to_string());
            assert_eq!(rule(line, passes, judged, settled), want, "{line} {passes:?} {judged:?} {settled:?}");
        }
    }

    #[test]
    fn a_line_is_recommended_only_as_a_whole() {
        use Status::*;
        let good = if RECOMMEND { Recommend } else { Check };
        let table: &[(&str, &[(Status, Person)], Status)] = &[
            ("Find his hat", &[(Recommend, She)], good),
            ("Find his hat", &[(Dismissed, She)], Dismissed),
            ("Find his hat", &[], Dismissed),
            ("He lost his hat", &[(Recommend, She), (Check, She)], Check),
            ("He lost his hat", &[(Recommend, She), (Dismissed, I)], good),
            ("His wife's hat", &[(Recommend, She)], Check),
            ("Give it to my husband", &[(Recommend, He)], Check),
            ("Him and his wife", &[(Recommend, It)], good),
            ("His housewife", &[(Recommend, She)], good),
        ];
        for (line, words, want) in table {
            assert_eq!(line_status(line, words), *want, "{line} {words:?}");
        }
    }
}
