//! The rules of the story check: which open words are worth a second look,
//! and what comes of the answers. Pure functions, meant to be tuned.

use std::collections::BTreeMap;

use super::words::{
    Form,
    Person::{self, *},
};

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
    /// Both times the judge named the same person, whose gender is settled.
    pub sure: bool,
    /// The word for each person.
    pub words: &'a BTreeMap<Person, String>,
    /// Whom the line's other subject words name.
    pub subjects: &'a [Person],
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

    // He or she is never recommended on a guess.
    if status == Status::Recommend && (best.is_gendered() || c.form.is_title()) && !c.sure {
        status = Status::Check;
    }
    // "I ... me" in one line is never right.
    let object = c.words.get(&best).is_some_and(|w| Form::Object.words().contains(&w.as_str()));
    if status == Status::Recommend && matches!(best, I | You) && object && c.subjects.contains(&best) {
        status = Status::Check;
    }

    let word = |p: &Person| c.words.get(p).cloned();
    let mut others: Vec<String> =
        voted.iter().filter(|p| **p != c.old && **p != best && **p != It).filter_map(word).collect();
    if best.is_gendered() && !c.sure {
        if let Some(w) = word(if best == He { &She } else { &He }).filter(|w| !others.contains(w)) {
            others.insert(0, w);
        }
    }
    others.truncate(2);
    Verdict { status, best, others }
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
    fn rule(line: &str, passes: [(Person, f32); 2], judged: [Option<Person>; 2], sure: bool, subjects: &[Person]) -> (Status, Person, String) {
        let m = mask(line);
        let (j, form, word) = slots(&m).next().unwrap();
        let old = person(word).unwrap();
        let v = verdict(&Case { old, form, passes, judged, sure, words: &variants(&m, j), subjects });
        (v.status, v.best, v.others.join(" "))
    }

    #[test]
    fn verdicts() {
        use Status::*;
        let p = |a, b| [(a, 0.99), (b, 0.99)];
        let hat = "Find his hat";
        for (line, passes, judged, sure, want) in [
            // The judge agrees with itself.
            (hat, p(She, She), [Some(She), Some(She)], true, (Recommend, She, "")),
            (hat, p(She, He), [Some(She), Some(She)], true, (Recommend, She, "")),
            (hat, p(I, I), [Some(I), Some(I)], false, (Recommend, I, "")),
            (hat, p(I, She), [Some(I), Some(I)], false, (Recommend, I, "her")),
            // He or she on a guess, with the other one offered first.
            (hat, p(They, She), [Some(She), Some(She)], false, (Check, She, "his their")),
            ("Find my hat", p(He, He), [Some(He), Some(He)], false, (Check, He, "her")),
            // The judge finds the line right.
            (hat, p(She, She), [Some(He), Some(He)], true, (Dismissed, She, "")),
            (hat, p(She, He), [Some(He), Some(He)], true, (Dismissed, She, "")),
            // It cannot decide: two votes are needed.
            (hat, p(I, I), [Some(I), Some(He)], false, (Check, I, "")),
            (hat, p(I, He), [Some(They), Some(He)], false, (Dismissed, I, "their")),
            (hat, p(I, I), [None, Some(He)], false, (Check, I, "")),
            (hat, p(I, I), [None, None], false, (Dismissed, I, "")),
            // "Our" is close to "your", and "it" is usually right.
            ("Find your hat", p(We, She), [Some(We), Some(We)], true, (Check, We, "her")),
            ("Find our hat", p(I, They), [Some(They), Some(They)], true, (Check, They, "my")),
            ("Find its hat", p(I, I), [Some(I), Some(I)], true, (Check, I, "")),
            // A person does not become a thing.
            ("Find my hat", p(It, He), [Some(It), Some(It)], true, (Dismissed, He, "")),
            // Titles go by the two passes.
            ("Yes, master", p(She, She), [Some(He), Some(He)], true, (Recommend, She, "")),
            ("Yes, master", p(She, She), [Some(She), Some(She)], false, (Check, She, "master")),
            ("Yes, master", [(She, 0.99), (She, 0.7)], [Some(She), Some(She)], true, (Check, She, "")),
            ("Yes, master", p(He, She), [Some(She), Some(She)], true, (Check, She, "")),
        ] {
            let want = (want.0, want.1, want.2.to_string());
            assert_eq!(rule(line, passes, judged, sure, &[]), want, "{line} {passes:?} {judged:?} {sure}");
        }
        // "I saw me" and "You saw you" are never recommended.
        let me = [Some(I), Some(I)];
        assert_eq!(rule("Tell him", p(I, I), me, false, &[]).0, Recommend);
        assert_eq!(rule("Tell him", p(I, I), me, false, &[I]).0, Check);
        assert_eq!(rule("Tell him", p(You, You), [Some(You), Some(You)], false, &[You]).0, Check);
        assert_eq!(rule("Find his hat", p(I, I), me, false, &[I]).0, Recommend);
    }
}
