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
}

pub fn is_cjk(c: char) -> bool {
    matches!(c, '\u{2e80}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{ff00}'..='\u{ffef}' | '\u{20000}'..='\u{3ffff}')
}

pub fn no_line_start(c: char) -> bool {
    "、。，．,.!?！？)）]］}」』】〉》〕…‥ー～・:;：；ぁぃぅぇぉっゃゅょァィゥェォッャュョ々".contains(c)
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
        for m in ["!", "?", ",", "."] {
            s = s.replace(&format!(" {m}"), m);
        }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn tokens(text: &str, lang: &str, uppercase: bool) -> Vec<Token> {
    let s = normalize(text, lang);
    let s = if uppercase { s.to_uppercase() } else { s };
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
            out.push(Token { pieces: vec![], space: space && !out.is_empty(), glued });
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
    out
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
