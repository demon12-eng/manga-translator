//! Text clean-up and the rules for where a line may break.

#[derive(Debug, Clone, PartialEq)]
pub struct Piece {
    pub text: String,
    /// Stressed with *asterisks* in the translation.
    pub strong: bool,
}

/// The smallest unit that stays on one line.
#[derive(Debug, Clone)]
pub struct Token {
    pub pieces: Vec<Piece>,
    /// A space goes before it unless it starts a line.
    pub space: bool,
    /// Must not start a line.
    pub glued: bool,
    /// Part of a word split at a syllable: a line that ends here gets a hyphen.
    pub hyph: bool,
}

pub fn is_cjk(c: char) -> bool {
    matches!(c, '\u{2e80}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{ff00}'..='\u{ffef}' | '\u{20000}'..='\u{3ffff}')
}

pub fn no_line_start(c: char) -> bool {
    "、。，．,.!?！？)）]］}」』】〉》〕…‥ー～〜~・:;：；ぁぃぅぇぉっゃゅょァィゥェォッャュョ々".contains(c)
}

fn no_line_end(c: char) -> bool {
    "(（[［{「『【〈《〔".contains(c)
}

/// Comic lettering conventions: three dots, a double dash for an interrupted
/// line, plain spaces.
pub fn normalize(s: &str, lang: &str) -> String {
    let cjk = matches!(lang.split('-').next(), Some("ja" | "zh"));
    let mut s = s.replace(['\r', '\n', '\t', '\u{3000}'], " ");
    if !cjk {
        s = s.replace("……", "...").replace('…', "...").replace(['—', '―'], "--").replace(" -- ", "--");
        while s.contains("....") {
            s = s.replace("....", "...");
        }
        while s.contains("---") {
            s = s.replace("---", "--");
        }
        for m in ["!", "?", ",", ".", "~"] {
            s = s.replace(&format!(" {m}"), m);
        }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn tokens(text: &str, lang: &str, uppercase: bool) -> Vec<Token> {
    let s = normalize(text, lang);
    let mut out: Vec<Token> = Vec::new();
    let mut strong = false;
    let mut space = false;
    let mut open = false; // the previous character must stay with the next
    let mut fresh = true; // the next character starts a token
    let balanced = s.matches('*').count() % 2 == 0;
    let mut last = ' ';
    for c in s.chars() {
        if c == '*' && balanced {
            strong = !strong;
            continue;
        }
        if c == ' ' {
            space = true;
            fresh = true;
            last = c;
            continue;
        }
        // CJK may break between any two characters, Latin only at spaces and
        // after a dash or hyphen.
        let after_dash = last == '-' && c != '-' && out.last().is_some_and(|t| len(t) > 2);
        let new = (fresh || is_cjk(c) || is_cjk(last) || after_dash) && !open;
        if new || out.is_empty() {
            let glued = !space && no_line_start(c) && !out.is_empty();
            out.push(Token { pieces: vec![], space: space && !out.is_empty(), glued, hyph: false });
        }
        let t = out.last_mut().unwrap();
        match t.pieces.last_mut() {
            Some(p) if p.strong == strong => p.text.push(c),
            _ => t.pieces.push(Piece { text: c.to_string(), strong }),
        }
        open = no_line_end(c);
        fresh = false;
        space = false;
        last = c;
    }
    // Before capitals, so names can still be told from other words.
    let mut out = syllables(out, lang);
    if uppercase {
        for p in out.iter_mut().flat_map(|t| &mut t.pieces) {
            p.text = p.text.to_uppercase();
        }
    }
    out
}

fn hyphenation(lang: &str) -> Option<hypher::Lang> {
    use hypher::Lang::*;
    Some(match lang.split('-').next()? {
        "en" => English,
        "es" => Spanish,
        "fr" => French,
        "de" => German,
        "it" => Italian,
        "pl" => Polish,
        "pt" => Portuguese,
        "ru" => Russian,
        _ => return None,
    })
}

/// Splits long words into syllables, so a narrow bubble can break one with a
/// hyphen the way letterers do. Layout only uses these breaks when it has to.
/// Names (capitalised mid-sentence), contractions and short words stay
/// whole, and the first and last parts keep at least three letters.
fn syllables(toks: Vec<Token>, lang: &str) -> Vec<Token> {
    let Some(l) = hyphenation(lang) else { return toks };
    let mut out = Vec::with_capacity(toks.len());
    let mut opening = true;
    for t in toks {
        let starts = std::mem::replace(
            &mut opening,
            t.pieces.last().is_some_and(|p| p.text.ends_with(['.', '!', '?'])),
        );
        let [p] = t.pieces.as_slice() else {
            out.push(t);
            continue;
        };
        // Leading marks ("…", quotes) stay with the first part.
        let lead = p.text.char_indices().find(|(_, c)| c.is_alphanumeric()).map_or(p.text.len(), |(i, _)| i);
        let (head, rest) = p.text.split_at(lead);
        let letters = rest.chars().take_while(|c| c.is_alphabetic()).count();
        let cut = rest.char_indices().nth(letters).map_or(rest.len(), |(i, _)| i);
        let (word, tail) = rest.split_at(cut);
        let mut caps = word.chars().filter(|c| c.is_uppercase());
        let name = word.chars().next().is_some_and(char::is_uppercase) && (!starts || caps.nth(1).is_some());
        // Capitals of a few letters (German sharp s) change the length.
        let same = word.to_uppercase().chars().count() == letters;
        if letters < 7 || name || !same || tail.chars().any(char::is_alphanumeric) {
            out.push(t);
            continue;
        }
        let parts: Vec<&str> = hypher::hyphenate_bounded(word, l, 3, 3).collect();
        if parts.len() < 2 {
            out.push(t);
            continue;
        }
        let strong = p.strong;
        for (k, part) in parts.iter().enumerate() {
            let last = k + 1 == parts.len();
            let text = match (k, last) {
                (0, true) => format!("{head}{part}{tail}"),
                (0, false) => format!("{head}{part}"),
                (_, true) => format!("{part}{tail}"),
                _ => part.to_string(),
            };
            out.push(Token {
                pieces: vec![Piece { text, strong }],
                space: k == 0 && t.space,
                glued: k == 0 && t.glued,
                hyph: !last,
            });
        }
    }
    out
}

/// Extra cost for ending a line after this token: negative where a reader
/// pauses anyway, positive where the sentence pulls on to the next line.
pub fn break_cost(t: &Token, lang: &str) -> f32 {
    if t.hyph {
        return 0.25;
    }
    let s: String = t.pieces.iter().map(|p| p.text.as_str()).collect();
    if s.ends_with("--") || [".", "!", "?", "~"].iter().any(|e| s.ends_with(e)) {
        return -0.10;
    }
    if [",", ";", ":"].iter().any(|e| s.ends_with(e)) {
        return -0.05;
    }
    const WEAK: &[&str] = &[
        "a", "an", "the", "to", "of", "in", "on", "at", "by", "for", "with", "from", "into", "my", "your", "his",
        "her", "its", "our", "their", "and", "or", "but", "i",
    ];
    if lang.split('-').next() == Some("en") && WEAK.contains(&s.to_lowercase().as_str()) {
        return 0.06;
    }
    0.0
}

/// In comic lettering only the pronoun "I" has crossbars. Comic Neue's capital
/// always has them, but its lowercase L is the plain stroke at capital height.
pub fn plain_i(pieces: &[Piece]) -> Vec<Piece> {
    let all: Vec<char> = pieces.iter().flat_map(|p| p.text.chars()).collect();
    let letter = |i: Option<usize>| i.and_then(|i| all.get(i)).is_some_and(|c| c.is_alphabetic());
    let mut k = 0usize;
    pieces
        .iter()
        .map(|p| {
            let text = p
                .text
                .chars()
                .map(|c| {
                    let inside = letter(k.checked_sub(1)) || letter(Some(k + 1));
                    k += 1;
                    if c == 'I' && inside { 'l' } else { c }
                })
                .collect();
            Piece { text, strong: p.strong }
        })
        .collect()
}

fn len(t: &Token) -> usize {
    t.pieces.iter().map(|p| p.text.chars().count()).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(s: &str, lang: &str) -> Vec<String> {
        tokens(s, lang, false).iter().map(|t| t.pieces.iter().map(|p| p.text.as_str()).collect()).collect()
    }

    #[test]
    fn english_breaks_at_spaces_and_dashes() {
        assert_eq!(flat("Wait… you — what ?!", "en"), ["Wait...", "you--", "what?!"]);
        assert_eq!(flat("Tanaka-san", "en"), ["Tanaka-", "san"]);
    }

    #[test]
    fn long_words_split_at_syllables_but_names_do_not() {
        let t = tokens("Dedicated to Yamamoto, isn't it?", "en", true);
        let f: Vec<(String, bool)> = t.iter().map(|t| (t.pieces[0].text.clone(), t.hyph)).collect();
        let word: Vec<&str> = f.iter().take_while(|(_, h)| *h).map(|(s, _)| s.as_str()).collect();
        assert!(word.len() >= 1 && word[0].len() >= 3, "{f:?}");
        assert_eq!(format!("{}{}", word.concat(), f[word.len()].0), "DEDICATED");
        assert!(f[word.len()].0.len() >= 3, "{f:?}");
        assert!(f.iter().any(|(s, h)| s == "YAMAMOTO," && !h), "{f:?}");
        assert!(f.iter().any(|(s, h)| s == "ISN'T" && !h), "{f:?}");
        assert_eq!(flat("Dedicated", "ja"), ["Dedicated"]);
    }

    #[test]
    fn a_word_after_an_ellipsis_can_still_split() {
        let t = flat("…Delicious.", "en");
        assert!(t.len() >= 2, "{t:?}");
        assert!(t[0].starts_with("..."));
        assert!(t.last().unwrap().ends_with('.'));
    }

    #[test]
    fn a_tilde_stays_with_its_word() {
        assert_eq!(flat("Then I guess we're okay ~", "en").last().unwrap(), "okay~");
    }

    #[test]
    fn only_the_pronoun_keeps_its_crossbars() {
        let p = |s: &str, strong| Piece { text: s.into(), strong };
        assert_eq!(plain_i(&[p("I THINK I'M ", false), p("IN", true)]), [p("I THlNK I'M ", false), p("lN", true)]);
    }

    #[test]
    fn stress_marks_become_strong_pieces() {
        let t = tokens("I *really* mean*t* it", "en", true);
        assert_eq!(t[1].pieces, [Piece { text: "REALLY".into(), strong: true }]);
        assert_eq!(t[2].pieces.len(), 2);
        // A lone asterisk is text.
        assert_eq!(flat("5 * 3", "en"), ["5", "*", "3"]);
    }

    #[test]
    fn japanese_keeps_closing_marks_with_the_line_before() {
        let t = tokens("はい。「うん」", "ja", false);
        let full: Vec<String> = t.iter().map(|t| t.pieces[0].text.clone()).collect();
        assert_eq!(full, ["は", "い", "。", "「う", "ん", "」"]);
        assert!(t[2].glued && t[5].glued && !t[3].glued);
    }
}
