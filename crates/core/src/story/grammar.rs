//! Makes the verb fit after another person was put in: "he have to" becomes
//! "he has to". Knows common words only; a line it is not sure about gives
//! `None`, and is then not offered.

use std::collections::BTreeMap;

use super::words::{
    is_object, person, text, Form,
    Person::{self, *},
    Piece,
};

/// Forms for "I", for he, she and it, and for the rest. Empty: there is none.
const AGREE: &[[&str; 3]] = &[
    ["am", "is", "are"],
    ["was", "was", "were"],
    ["have", "has", "have"],
    ["do", "does", "do"],
    ["don't", "doesn't", "don't"],
    ["haven't", "hasn't", "haven't"],
    ["wasn't", "wasn't", "weren't"],
    ["", "isn't", "aren't"],
];
/// The same for everyone, and can stand before the person in a question.
const HELPERS: &[&str] = &[
    "can", "could", "will", "would", "shall", "should", "may", "might", "must", "did", "had", "can't", "cannot",
    "couldn't", "won't", "wouldn't", "shouldn't", "mustn't", "didn't", "hadn't", "ain't",
];
/// Past forms that do not end in "ed". Some are present forms too.
const PAST: &[&str] = &[
    "ate", "became", "began", "bought", "broke", "brought", "built", "came", "caught", "chose", "cut", "drank", "drew", "drove",
    "fell", "felt", "fought", "forgave", "forgot", "found", "flew", "gave", "got", "grew", "heard", "held", "hid", "hit",
    "hurt", "kept", "knew", "left", "lent", "let", "lied", "lost", "made", "meant", "met", "paid", "put", "ran", "rode", "rose", "said", "sang",
    "sat", "saw", "sent", "set", "sold", "spent", "spoke", "stole", "stood", "swore", "taught", "thought", "threw", "told", "took",
    "went", "woke", "won", "wore", "wrote",
];
/// Verbs that get an "s" after he, she or it.
const VERBS: &[&str] = &[
    "accept", "agree", "ask", "become", "beg", "begin", "believe", "belong", "blame", "break", "breathe", "bring", "buy",
    "call", "care", "carry", "catch", "change", "cherish", "choose", "come", "cry", "dance", "deserve", "die", "dream",
    "drink", "eat", "enjoy", "exist", "expect", "fall", "fear", "feel", "fight", "find", "follow", "forget", "forgive",
    "get", "give", "go", "grow", "guess", "happen", "hate", "hear", "help", "hide", "hold", "hope", "keep", "kill", "know",
    "laugh", "learn", "leave", "lie", "like", "listen", "live", "look", "lose", "love", "make", "marry", "mean", "meet",
    "miss", "need", "obey", "owe", "own", "pay", "play", "plan", "pray", "promise", "protect", "reach", "realize",
    "recognize", "refuse", "regret", "remember", "return", "run", "save", "say", "see", "seem", "sell", "send", "serve",
    "show", "sing", "sit", "sleep", "smell", "smile", "sound", "speak", "stand", "start", "stay", "steal", "stop",
    "suffer", "suppose", "swear", "take", "talk", "taste", "teach", "tell", "thank", "think", "throw", "touch", "trust",
    "try", "turn", "understand", "use", "wait", "wake", "walk", "want", "watch", "wear", "win", "wish", "wonder", "work",
    "worry", "write",
];
/// Can stand between a person and the verb.
const ADVERBS: &[&str] = &[
    "actually", "almost", "already", "also", "always", "certainly", "definitely", "even", "ever", "finally", "honestly",
    "just", "never", "often", "only", "probably", "really", "simply", "sometimes", "still", "surely", "truly", "usually",
];
/// "Let you be": what follows is not the person's own verb form.
const CAUSES: &[&str] = &["let", "make", "made", "help", "helped", "see", "saw", "watch"];

/// The place in [`AGREE`].
fn column(p: Person) -> usize {
    match p {
        I => 0,
        He | She | It => 1,
        You | We | They => 2,
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '\''
}

/// The word `s` ends with, if only a space follows it, and where it starts.
fn last_word(s: &str) -> Option<(usize, &str)> {
    let t = s.trim_end();
    let at = t.rfind(|c: char| !is_word(c)).map_or(0, |i| i + t[i..].chars().next().map_or(1, char::len_utf8));
    (t.len() < s.len() && at < t.len()).then(|| (at, &t[at..]))
}

enum Next<'a> {
    /// The sentence is over.
    End,
    /// Where the next word is, adverbs left out.
    Word(usize, &'a str),
    /// A comma, a quote, or another open word.
    Other,
}

fn next_word(s: &str, last: bool) -> Next<'_> {
    let mut at = 0;
    // "You... have to": a pause, and the sentence goes on.
    let pause = s.trim_start_matches(['.', '…']);
    if s.starts_with("...") || s.starts_with('…') {
        at = s.len() - pause.len();
    }
    loop {
        at += s[at..].len() - s[at..].trim_start().len();
        let rest = &s[at..];
        let n = rest.find(|c: char| !is_word(c)).unwrap_or(rest.len());
        if n == 0 {
            let over = if rest.is_empty() { last } else { rest.starts_with(['.', '!', '?', '…']) };
            return if over { Next::End } else { Next::Other };
        }
        if !ADVERBS.contains(&rest[..n].to_lowercase().as_str()) {
            return Next::Word(at, &rest[..n]);
        }
        at += n;
    }
}

/// `new` with the capitals of `old`.
fn like(new: &str, old: &str) -> String {
    if old.len() > 1 && !old.contains(char::is_lowercase) {
        return new.to_uppercase();
    }
    let mut c = new.chars();
    match c.next() {
        Some(f) if old.starts_with(char::is_uppercase) => f.to_uppercase().chain(c).collect(),
        _ => new.into(),
    }
}

fn with_s(verb: &str) -> String {
    let y = verb.strip_suffix('y').filter(|r| !r.ends_with(['a', 'e', 'o', 'u']));
    match y {
        Some(r) => format!("{r}ies"),
        None if ["s", "x", "z", "ch", "sh", "o"].iter().any(|e| verb.ends_with(e)) => format!("{verb}es"),
        None => format!("{verb}s"),
    }
}

/// The verb form that was right for `old`, made right for `new`. A form that
/// did not fit `old` stays: it may belong to someone else. `None`: not a verb
/// known here, or without a form for `new`.
fn conjugate(verb: &str, old: Person, new: Person) -> Option<String> {
    let v = verb.to_lowercase();
    let (from, to) = (column(old), column(new));
    if AGREE.iter().any(|r| r.contains(&v.as_str())) {
        let row = AGREE.iter().find(|r| r[from] == v);
        let form = row.map_or(v.as_str(), |r| r[to]);
        return (!form.is_empty()).then(|| like(form, verb));
    }
    let third = (from == 1, to == 1);
    if VERBS.contains(&v.as_str()) {
        return Some(if third == (false, true) { like(&with_s(&v), verb) } else { verb.into() });
    }
    if let Some(plain) = VERBS.iter().find(|p| with_s(p) == v) {
        return Some(if third == (true, false) { like(plain, verb) } else { verb.into() });
    }
    let same = HELPERS.contains(&v.as_str()) || PAST.contains(&v.as_str()) || v.ends_with("ed") || v == "be";
    same.then(|| verb.into())
}

/// Up to the end of the sentence, and the sign it ends with.
fn sentence(s: &str) -> (&str, Option<char>) {
    let end = s.char_indices().find(|(i, c)| {
        let dot = *c == '.' && !s[i + 1..].starts_with('.') && !s[..*i].ends_with('.');
        dot || matches!(c, '!' | '?')
    });
    end.map_or((s, None), |(i, c)| (&s[..i], Some(c)))
}

/// "I eat and sleep": a second verb would have to change too.
fn second_verb(rest: &str, old: Person, new: Person) -> bool {
    let mut words = rest.split(|c: char| !is_word(c)).filter(|w| !w.is_empty()).map(str::to_lowercase);
    while let Some(w) = words.next() {
        if matches!(w.as_str(), "and" | "or" | "but" | "then") {
            let verb = words.find(|w| !ADVERBS.contains(&w.as_str()));
            if verb.is_some_and(|v| conjugate(&v, old, new).is_some_and(|c| c != v)) {
                return true;
            }
        }
    }
    false
}

/// The line with some words swapped and the verbs after them put right, or
/// `None` if that cannot be done safely.
pub fn agree(pieces: &[Piece], swaps: &BTreeMap<usize, String>) -> Option<String> {
    let mut out = pieces.to_vec();
    let mut swaps = swaps.clone();
    for (j, new) in swaps.clone() {
        let Some(Piece::Word(Form::Subject, was)) = pieces.get(j) else { continue };
        let (old, new_person) = (person(was)?, person(&new)?);
        let (Some(Piece::Text(before)), Some(Piece::Text(after))) = (out.get(j - 1), out.get(j + 1)) else { return None };
        let (before, after) = (before.clone(), after.clone());
        let next = next_word(&after, j + 2 == pieces.len());

        // "You" and "it" can be objects, and so can what replaces them.
        let either = matches!(old, You | It);
        let new_lower = new.to_lowercase();
        let only_object = !Form::Subject.words().iter().any(|w| w.to_lowercase() == new_lower);
        if only_object || (either && is_object(pieces, j)) {
            let causes = last_word(&before).is_some_and(|(_, w)| CAUSES.contains(&w.to_lowercase().as_str()));
            let own_verb = |w: &str| {
                let w = w.to_lowercase();
                HELPERS.contains(&w.as_str()) || AGREE.iter().any(|r| r.contains(&w.as_str()))
            };
            if matches!(next, Next::Word(_, w) if own_verb(w)) && !causes {
                return None;
            }
            continue;
        }

        let later = text(&pieces[j + 1..], &BTreeMap::new());
        let (rest, sign) = sentence(&later);
        let same = column(old) == column(new_person);

        // "Do you know?", "So am I."
        let helper = last_word(&before).filter(|(_, w)| {
            let w = w.to_lowercase();
            HELPERS.contains(&w.as_str()) || AGREE.iter().any(|r| r[column(old)] == w)
        });
        if let Some((at, w)) = helper.filter(|_| sign == Some('?') || matches!(next, Next::End)) {
            let fits = conjugate(w, old, new_person)?;
            let tail = &before[at + w.len()..];
            out[j - 1] = Piece::Text(format!("{}{fits}{tail}", &before[..at]));
        } else {
            match next {
                Next::Word(at, w) => match conjugate(w, old, new_person) {
                    Some(fits) if fits == w => {}
                    Some(fits) => {
                        // "He and I have" is about both.
                        let both = last_word(&before).is_some_and(|(_, w)| {
                            matches!(w.to_lowercase().as_str(), "and" | "or" | "nor")
                        });
                        if both || second_verb(rest, old, new_person) {
                            return None;
                        }
                        out[j + 1] = Piece::Text(format!("{}{fits}{}", &after[..at], &after[at + w.len()..]));
                    }
                    None if !same || either => return None,
                    None => {}
                },
                Next::End if either && before.contains(char::is_alphabetic) => return None,
                Next::End => {}
                Next::Other if !same || either => return None,
                Next::Other => {}
            }
        }

        // "I did it myself" becomes "he did it himself".
        for k in j + 1..pieces.len() {
            match &pieces[k] {
                Piece::Text(t) if t.contains(['.', '!', '?']) => break,
                Piece::Word(Form::Subject, w) if !matches!(person(w), Some(You | It)) => break,
                Piece::Word(Form::Reflexive, w) if person(w) == Some(old) && !swaps.contains_key(&k) => {
                    let i = Form::Subject.words().iter().position(|s| s.to_lowercase() == new_lower)?;
                    swaps.insert(k, Form::Reflexive.words()[i].into());
                }
                _ => {}
            }
        }
    }
    Some(text(&out, &swaps))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::story::words::{mask, slots};

    /// Swaps the first word that is `old`.
    fn swap(line: &str, old: &str, new: &str) -> Option<String> {
        let m = mask(line);
        let j = slots(&m).find(|s| s.2 == old).unwrap().0;
        agree(&m, &BTreeMap::from([(j, new.to_string())]))
    }

    #[test]
    fn the_verb_follows_the_person() {
        for (line, old, new, want) in [
            ("I have to go.", "I", "he", "He has to go."),
            ("He has to go.", "He", "I", "I have to go."),
            ("They don't know.", "They", "she", "She doesn't know."),
            ("She doesn't know.", "She", "we", "We don't know."),
            ("We were late.", "We", "I", "I was late."),
            ("I was late.", "I", "she", "She was late."),
            ("I am late.", "I", "you", "You are late."),
            ("You are late.", "You", "I", "I am late."),
            ("He isn't here", "He", "they", "They aren't here"),
            ("I never really want it", "I", "he", "He never really wants it"),
            ("He tries too hard", "He", "I", "I try too hard"),
            ("I try too hard", "I", "she", "She tries too hard"),
            ("They go home", "They", "he", "He goes home"),
            ("I... have to", "I", "she", "She... has to"),
            ("So I HAVE to", "I", "he", "So he HAS to"),
            // The same for everyone.
            ("I went home", "I", "he", "He went home"),
            ("He can wait", "He", "I", "I can wait"),
            ("We waited", "We", "she", "She waited"),
            ("I'm late", "I'm", "he's", "He's late"),
            ("I've lost", "I've", "she's", "She's lost"),
            ("Find his hat", "his", "my", "Find my hat"),
            ("Tell him I have it", "him", "her", "Tell her I have it"),
            // The verb is not the person's own.
            ("I wish he were here", "he", "I", "I wish I were here"),
            ("They insist he go", "he", "I", "They insist I go"),
            // Questions, and "so do I".
            ("Do you know him?", "you", "he", "Does he know him?"),
            ("What is he doing?", "he", "you", "What are you doing?"),
            ("Can he come?", "he", "you", "Can you come?"),
            ("So do I.", "I", "she", "So does she."),
            // A word for the same person goes along.
            ("I did it myself", "I", "he", "He did it himself"),
            ("I know he hurt himself", "I", "she", "She knows he hurt himself"),
            // Objects have no verb.
            ("Dad waited for you", "you", "her", "Dad waited for her"),
            ("Let it go", "it", "them", "Let them go"),
        ] {
            assert_eq!(swap(line, old, new).as_deref(), Some(want), "{line}");
        }
    }

    #[test]
    fn a_line_it_is_not_sure_about_is_not_offered() {
        for (line, old, new) in [
            // Not a verb known here.
            ("I mumble a lot", "I", "he"),
            ("He better go", "He", "I"),
            // Two verbs, or two people.
            ("I eat and sleep", "I", "he"),
            ("Ken and I have it", "I", "she"),
            ("I, the king, have it", "I", "he"),
            // "You" is an object here.
            ("Dad brought you along", "you", "she"),
            ("Dad brought you along", "you", "they"),
            ("Dad needs you!", "you", "she"),
            ("You idiot!", "You", "they"),
            // "You" is a subject here.
            ("I believe you have it", "you", "him"),
            // There is no such form.
            ("He isn't here", "He", "I"),
        ] {
            assert_eq!(swap(line, old, new), None, "{line}");
        }
    }

    #[test]
    fn several_words_can_change_at_once() {
        let m = mask("I think he knows it");
        let places: Vec<usize> = slots(&m).map(|s| s.0).collect();
        let swaps = BTreeMap::from([(places[0], "she".to_string()), (places[1], "I".to_string())]);
        assert_eq!(agree(&m, &swaps).as_deref(), Some("She thinks I know it"));
    }

    #[test]
    fn an_s_is_added_the_right_way() {
        for (verb, want) in [("go", "goes"), ("try", "tries"), ("play", "plays"), ("miss", "misses"), ("see", "sees")] {
            assert_eq!(with_s(verb), want);
        }
    }
}
