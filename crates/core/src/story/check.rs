//! Checks one unit. Every word of the translation that names a person is
//! opened, and the model fills it in from the original, twice, without being
//! told what stood there. Where it names someone else, it judges the versions
//! side by side, twice. The rules in `verdict.rs` decide what comes of it.

use std::collections::BTreeMap;

use mt_backends::{
    chat::{ChatRequest, Reply},
    translate::{fill, language_name, Character, Prompts},
    BackendError, Result,
};
use serde::{Deserialize, Serialize};

use super::{
    ask::{literal, request, Asker, Shape},
    store::Finding,
    verdict::{doubtful, verdict, Case, Status, Verdict},
    words::{cap, mask, options, person, repair, slots, text, variants, Form, Person, Piece},
    Brief, Line, Unit,
};
use crate::util::sha256;

/// Lines completed in one request.
const LINES: usize = 25;
/// Alternatives reported for a token, enough for every option.
const TOP: u32 = 20;

/// What every request about this book carries.
pub struct Story<'a> {
    pub prompts: &'a Prompts,
    pub source_lang: &'a str,
    pub brief: &'a Brief,
    /// Those with text only.
    pub units: &'a [Unit],
}

/// What a check of one unit found.
#[derive(Debug, Default)]
pub struct Checked {
    pub found: BTreeMap<i64, Finding>,
    /// "He", "she" and the like occur, so it matters who is a woman or a man.
    pub gendered: bool,
    /// Lines the model gave no usable answer for.
    pub missed: usize,
}

/// A line with something to choose.
struct Open<'a> {
    line: &'a Line,
    label: String,
    pieces: Vec<Piece>,
}

/// One pass's answer for a line.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Choice {
    speaker: String,
    listener: String,
    /// Place in the line, whom the word there names, and how likely that is.
    words: Vec<(usize, Person, f32)>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Judged {
    speaker: String,
    reason: String,
    who: String,
    choice: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Fixed {
    en: String,
}

pub fn kind(prose: bool, source_lang: &str) -> &'static str {
    match (prose, source_lang) {
        (true, _) => "novel",
        (_, "ja") => "manga",
        _ => "comic",
    }
}

pub fn flat(s: &str) -> String {
    s.replace("\r\n", "\n").replace(['\r', '\n'], " ")
}

/// How a line is called in a request, such as "12.3".
pub fn label(u: &Unit, l: &Line) -> String {
    format!("{}.{}", u.label, l.number)
}

/// The original text of a unit, one line each.
pub fn listing(u: &Unit) -> String {
    let v: Vec<String> = u.lines.iter().map(|l| format!("{} {}", label(u, l), flat(&l.source))).collect();
    v.join("\n")
}

fn name(c: &Character) -> &str {
    if c.target_name.trim().is_empty() { c.source_name.trim() } else { c.target_name.trim() }
}

impl Story<'_> {
    pub fn system(&self, template: &str) -> String {
        let kind = kind(self.brief.prose, self.source_lang);
        fill(template, &[("kind", kind), ("source_lang", language_name(self.source_lang))])
    }

    /// The story notes as the model reads them.
    pub fn notes(&self) -> String {
        self.notes_with(|c| match c.gender.as_str() {
            "woman" => "she/her",
            "man" => "he/him",
            _ => "gender unknown",
        })
    }

    pub fn notes_with(&self, gender: impl Fn(&Character) -> &'static str) -> String {
        let people: Vec<String> = self
            .brief
            .characters
            .iter()
            .map(|c| {
                let speech = if c.voice.trim().is_empty() { c.speech.trim() } else { c.voice.trim() };
                format!("{} ({}) - {}. {} Speech: {speech}", name(c), c.source_name.trim(), gender(c), c.about.trim())
            })
            .collect();
        // The synopsis stands in for a summary that is not there yet.
        let n = &self.brief.notes;
        let story = if n.summary.trim().is_empty() { &n.synopsis } else { &n.summary };
        let story: String = story.trim().chars().take(2000).collect();
        format!("Characters:\n{}\nStory: {story}", people.join("\n"))
    }

    fn around(&self, i: usize) -> [Option<&Unit>; 3] {
        [i.checked_sub(1).and_then(|k| self.units.get(k)), self.units.get(i), self.units.get(i + 1)]
    }

    fn part(&self) -> &'static str {
        if self.brief.prose { "part" } else { "page" }
    }

    /// The request that completes some lines of unit `i`. `reversed` lists the
    /// options the other way round.
    fn choose_request(&self, i: usize, lines: &[Open], reversed: bool) -> ChatRequest {
        let part = self.part();
        let [before, here, after] = self.around(i).map(|u| u.map_or("(none)".to_string(), listing));
        let mut grammar = Vec::new();
        let mut shown = Vec::new();
        for o in lines {
            let mut rule = vec![literal(&format!("{} | ", o.label)), "nm".into(), literal(" > "), "nm".into(), literal(" | ")];
            let mut open = String::new();
            for p in &o.pieces {
                match p {
                    Piece::Text(t) if t.is_empty() => {}
                    Piece::Text(t) => {
                        rule.push(literal(t));
                        open.push_str(t);
                    }
                    Piece::Word(f, w) => {
                        let mut v: Vec<String> = options(*f, w).into_iter().map(|x| cap(x, w)).collect();
                        rule.push(format!("({})", v.iter().map(|x| literal(x)).collect::<Vec<_>>().join(" | ")));
                        if reversed {
                            v.reverse();
                        }
                        open.push_str(&format!("[{}]", v.join("/")));
                    }
                }
            }
            grammar.push(rule.join(" "));
            shown.push(format!("{} {}\n   {open}", o.label, flat(&o.line.source)));
        }
        let user = format!(
            "Story notes:\n{}\n\nPrevious {part}:\n{before}\n\nThis {part}:\n{here}\n\nNext {part}:\n{after}\n\nLines of this {part} to complete:\n{}",
            self.notes(),
            shown.join("\n")
        );
        ChatRequest {
            grammar: Some(format!("root ::= {}\nnm ::= [^|>\\n]{{1,40}}", grammar.join(" \"\\n\" "))),
            top_logprobs: TOP,
            ..request(&self.system(&self.prompts.story_choose), user, 3000)
        }
    }

    /// One pass over the open words of a unit. Lines a reply cut short did not
    /// reach have no words.
    async fn choose(&self, ask: &Asker<'_>, i: usize, open: &[Open<'_>], reversed: bool) -> Result<Vec<Choice>> {
        let mut out = Vec::new();
        for part in open.chunks(LINES) {
            let req = self.choose_request(i, part, reversed);
            let read = |r: &Reply| {
                let v = read_choices(r, part);
                if v.is_empty() && !r.cut {
                    return Err(BackendError::Unsupported("a server that follows the grammar it is given".into()));
                }
                Ok(v)
            };
            let mut v: Vec<Choice> = ask.ask(&req, read).await?;
            v.resize(part.len(), Choice::default());
            out.extend(v);
        }
        Ok(out)
    }

    /// Shows one line once for every person the word at `slot` could name.
    async fn judge(
        &self,
        ask: &Asker<'_>,
        i: usize,
        o: &Open<'_>,
        slot: usize,
        words: &BTreeMap<Person, String>,
        reversed: bool,
    ) -> Result<Option<(Person, Judged)>> {
        // Always the same order, but another one for every line.
        let mut order: Vec<Person> = words.keys().copied().collect();
        order.sort_by_key(|p| sha256(format!("{}#{slot}{}", o.label, p.name()).as_bytes()));
        if reversed {
            order.reverse();
        }
        let letters = &["A", "B", "C", "D", "E", "F", "G", "H"][..order.len()];
        let versions: Vec<String> = letters
            .iter()
            .zip(&order)
            .map(|(a, p)| format!("{a}: {}", text(&o.pieces, &BTreeMap::from([(slot, words[p].clone())]))))
            .collect();
        let mut names: Vec<&str> = Vec::new();
        for n in self.brief.characters.iter().map(name).chain(["someone else", "a thing"]) {
            if !n.is_empty() && !names.contains(&n) {
                names.push(n);
            }
        }
        let scene: Vec<String> = self.around(i).into_iter().flatten().map(listing).collect();
        let user = format!(
            "Story notes:\n{}\n\nScene:\n{}\n\nLine to check: {} {}\n{}",
            self.notes(),
            scene.join("\n"),
            o.label,
            flat(&o.line.source),
            versions.join("\n")
        );
        let shape = [
            ("speaker", Shape::Text),
            ("reason", Shape::Text),
            ("who", Shape::OneOf(names)),
            ("choice", Shape::OneOf(letters.to_vec())),
        ];
        let j: Option<Judged> = ask.json(&self.system(&self.prompts.story_judge), user, &shape, 280).await?;
        Ok(j.and_then(|j| Some((order[letters.iter().position(|l| *l == j.choice)?], j))))
    }

    /// The model corrects only the grammar around the swapped words.
    async fn fix(&self, ask: &Asker<'_>, o: &Open<'_>, who: &Choice, swaps: &BTreeMap<usize, String>) -> Result<String> {
        let current = text(&o.pieces, &BTreeMap::new());
        let swapped = text(&o.pieces, swaps);
        let changes: Vec<String> = slots(&o.pieces)
            .filter_map(|(j, _, old)| Some(format!("\"{old}\" should be \"{}\"", swaps.get(&j)?)))
            .collect();
        let user = format!(
            "{}: {}\nSpeaker: {}, to {}\nCurrent line: {current}\nChange: {}\nWith only that swapped: {swapped}",
            language_name(self.source_lang),
            flat(&o.line.source),
            who.speaker,
            who.listener,
            changes.join("; ")
        );
        let r: Option<Fixed> = ask.json(&self.system(&self.prompts.story_fix), user, &[("en", Shape::Text)], 200).await?;
        let new: Vec<&str> = swaps.values().map(String::as_str).collect();
        Ok(repair(&current, &swapped, &r.unwrap_or_default().en, &new))
    }

    /// Checks the lines of unit `i` that are in `asked`, which has the text
    /// they were first asked about with.
    pub async fn check(&self, ask: &Asker<'_>, i: usize, asked: &BTreeMap<i64, String>) -> Result<Checked> {
        let unit = &self.units[i];
        let open: Vec<Open> = unit
            .lines
            .iter()
            .filter_map(|l| {
                let pieces = mask(asked.get(&l.id)?);
                (pieces.len() > 1).then(|| Open { line: l, label: label(unit, l), pieces })
            })
            .collect();
        let first = self.choose(ask, i, &open, false).await?;
        let second = self.choose(ask, i, &open, true).await?;
        let mut out = Checked::default();
        for (o, (a, b)) in open.iter().zip(first.iter().zip(&second)) {
            out.gendered |= slots(&o.pieces).any(|(_, _, w)| person(w).is_some_and(Person::is_gendered))
                || a.words.iter().chain(&b.words).any(|(_, p, _)| p.is_gendered());
            // The user may have changed the line since.
            if !o.line.is_checked() || asked.get(&o.line.id) != Some(&o.line.current) {
                continue;
            }
            if a.words.is_empty() || b.words.is_empty() {
                out.missed += 1;
                continue;
            }
            if let Some(f) = self.line(ask, i, o, a, b).await? {
                out.found.insert(o.line.id, f);
            }
        }
        Ok(out)
    }

    async fn line(&self, ask: &Asker<'_>, i: usize, o: &Open<'_>, a: &Choice, b: &Choice) -> Result<Option<Finding>> {
        let chosen = |c: &Choice, slot: usize| c.words.iter().find(|w| w.0 == slot).map(|w| (w.1, w.2));
        let mut rulings: Vec<(usize, &str, Verdict, String, String)> = Vec::new();
        for (slot, form, word) in slots(&o.pieces) {
            let (Some(old), Some(x), Some(y)) = (person(word), chosen(a, slot), chosen(b, slot)) else { continue };
            if !doubtful(old, [x, y]) {
                continue;
            }
            let words = variants(&o.pieces, slot);
            let mut judged = Vec::new();
            for reversed in [false, true] {
                judged.push(self.judge(ask, i, o, slot, &words, reversed).await?);
            }
            let known = |j: &Judged| self.brief.characters.iter().find(|c| name(c) == j.who && c.is_settled());
            // He or she comes from the notes, not from the letter.
            let votes = [0, 1].map(|k| {
                let (p, j) = judged[k].as_ref()?;
                let settled = known(j).and_then(|c| match c.gender.as_str() {
                    "woman" => Some(Person::She),
                    "man" => Some(Person::He),
                    _ => None,
                });
                Some(settled.filter(|s| p.is_gendered() && words.contains_key(s)).unwrap_or(*p))
            });
            let sure = match (&judged[0], &judged[1]) {
                (Some((_, x)), Some((_, y))) => {
                    x.who == y.who && known(x).is_some_and(|c| matches!(c.gender.as_str(), "woman" | "man"))
                }
                _ => false,
            };
            let subjects: Vec<Person> = slots(&o.pieces)
                .filter(|(j, f, _)| *j != slot && *f == Form::Subject)
                .filter_map(|(_, _, w)| person(w))
                .collect();
            let v = verdict(&Case { old, form, passes: [x, y], judged: votes, sure, words: &words, subjects: &subjects });
            let reason = |k: usize| judged[k].as_ref().map(|(_, j)| j.reason.trim().to_string()).unwrap_or_default();
            let why = (0..2)
                .find(|k| votes[*k].is_some_and(|p| p != old) && !reason(*k).is_empty())
                .map_or_else(|| reason(1), reason);
            let new = words.get(&v.best).cloned().unwrap_or_default();
            rulings.push((slot, word, v, new, why));
        }

        let status = |s: Status| rulings.iter().filter(move |r| r.2.status == s).collect::<Vec<_>>();
        let recommended = status(Status::Recommend);
        let used = if recommended.is_empty() { status(Status::Check) } else { recommended.clone() };
        if used.is_empty() {
            return Ok(None);
        }
        let swaps: BTreeMap<usize, String> = used.iter().map(|r| (r.0, r.3.clone())).collect();
        // The second pass may have got further than the first one.
        let who = if a.speaker.is_empty() { b } else { a };
        let suggested = self.fix(ask, o, who, &swaps).await?;
        let mut others: Vec<String> = Vec::new();
        for r in &used {
            for w in &r.2.others {
                let mut swaps = swaps.clone();
                swaps.insert(r.0, w.clone());
                let t = text(&o.pieces, &swaps);
                if t != suggested && t != text(&o.pieces, &BTreeMap::new()) && !others.contains(&t) {
                    others.push(t);
                }
            }
        }
        others.truncate(3);
        let mut reasons: Vec<String> = Vec::new();
        for r in &used {
            let why = if r.4.is_empty() { format!("“{}” may have to be “{}”.", r.1, r.3) } else { r.4.clone() };
            if !reasons.contains(&why) {
                reasons.push(why);
            }
        }
        // The check works with straight apostrophes.
        let curly = o.line.current.contains('’') && !o.line.current.contains('\'');
        let own = |s: String| if curly { s.replace('\'', "’") } else { s };
        Ok(Some(Finding {
            suggested: own(suggested),
            others: others.into_iter().map(own).collect(),
            reason: reasons.join(" "),
            speaker: who.speaker.clone(),
            listener: who.listener.clone(),
            recommended: !recommended.is_empty(),
        }))
    }
}

fn find(s: &[u8], what: &str, from: usize) -> Option<usize> {
    let what = what.as_bytes();
    s.get(from..)?.windows(what.len()).position(|w| w == what).map(|i| from + i)
}

/// Text up to the first of `|`, `>` and a line end.
fn field(s: &[u8], from: usize) -> Option<(String, usize)> {
    let n = s.get(from..)?.iter().position(|b| b"|>\n".contains(b))?;
    let t = String::from_utf8_lossy(&s[from..from + n]);
    // The space before the sign belongs to the sign.
    Some((t.strip_suffix(' ')?.trim().to_string(), from + n - 1))
}

/// Reads the completed lines, and from the tokens how likely each word was.
/// Shorter than `lines` if the reply was cut off.
fn read_choices(r: &Reply, lines: &[Open]) -> Vec<Choice> {
    let mut full: Vec<u8> = Vec::new();
    let mut starts = Vec::new();
    for t in &r.tokens {
        starts.push(full.len());
        full.extend(&t.bytes);
    }
    let mut out = Vec::new();
    let mut from = 0;
    for o in lines {
        let id = format!("{} | ", o.label);
        let Some((mut c, mut at)) = find(&full, &id, from).and_then(|i| {
            let (speaker, at) = field(&full, i + id.len())?;
            let at = at + full[at..].starts_with(b" > ").then_some(3)?;
            let (listener, at) = field(&full, at)?;
            let at = at + full[at..].starts_with(b" | ").then_some(3)?;
            Some((Choice { speaker, listener, words: Vec::new() }, at))
        }) else {
            break;
        };
        from = at;
        for (j, p) in o.pieces.iter().enumerate() {
            let (form, word) = match p {
                Piece::Text(t) if full[at..].starts_with(t.as_bytes()) => {
                    at += t.len();
                    continue;
                }
                Piece::Text(_) => break,
                Piece::Word(f, w) => (*f, w),
            };
            let next = match o.pieces.get(j + 1) {
                Some(Piece::Text(t)) => t.as_str(),
                _ => "",
            };
            let mut names = options(form, word);
            names.sort_by_key(|v| std::cmp::Reverse(v.len()));
            let chosen = names.iter().find(|v| {
                let end = at + v.len();
                full.get(at..end).is_some_and(|x| x.eq_ignore_ascii_case(v.as_bytes())) && full[end..].starts_with(next.as_bytes())
            });
            let Some((chosen, who)) = chosen.and_then(|v| Some((*v, person(v)?))) else { break };
            c.words.push((j, who, likelihood(r, &starts, &full, at, &options(form, word), who)));
            at += chosen.len();
        }
        out.push(c);
    }
    out
}

/// How likely `who` was where the word at `at` starts, among all options.
fn likelihood(r: &Reply, starts: &[usize], full: &[u8], at: usize, options: &[&str], who: Person) -> f32 {
    let Some(i) = starts.iter().rposition(|s| *s <= at) else { return 0.0 };
    // The token may start before the word, mostly with a space.
    let lead = String::from_utf8_lossy(&full[starts[i]..at]);
    let (mut all, mut ours) = (0.0, 0.0);
    for (token, logprob) in &r.tokens[i].top {
        let Some(t) = token.strip_prefix(&*lead).map(|t| t.trim().to_lowercase()).filter(|t| !t.is_empty()) else { continue };
        let whole = options.iter().find(|o| o.to_lowercase() == t);
        let Some(p) = whole.or_else(|| options.iter().find(|o| o.to_lowercase().starts_with(&t))).and_then(|o| person(o)) else {
            continue;
        };
        all += logprob.exp();
        if p == who {
            ours += logprob.exp();
        }
    }
    if all > 0.0 { ours / all } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use mt_backends::chat::Token;

    use super::*;

    fn token(text: &str, top: &[(&str, f32)]) -> Token {
        Token { bytes: text.into(), top: top.iter().map(|(t, p)| (t.to_string(), p.ln())).collect() }
    }

    #[test]
    fn choices_are_read_from_the_reply_and_its_tokens() {
        let lines: Vec<Line> = ["Dad brought you along…", "He's late", "We left"]
            .iter()
            .enumerate()
            .map(|(i, t)| Line { id: 70 + i as i64, number: i + 1, current: t.to_string(), ..Default::default() })
            .collect();
        let open: Vec<Open> =
            lines.iter().map(|l| Open { line: l, label: format!("4.{}", l.number), pieces: mask(&l.current) }).collect();
        let r = Reply {
            tokens: vec![
                token("4.1 | Rei", &[]),
                token(" > nobody | Dad brought", &[]),
                // A token with the space before the word, and a word in two tokens.
                token(" h", &[(" h", 0.6), (" you", 0.2), (" she", 0.1), ("he", 0.1), (" ", 0.05)]),
                token("er", &[("er", 1.0)]),
                token(" along", &[]),
                // One character in two tokens.
                Token { bytes: vec![0xe2, 0x80], top: vec![] },
                Token { bytes: vec![0xa6], top: vec![] },
                token("\n4.2 | Ken > Rei | ", &[]),
                token("She's", &[("She's", 0.9), ("He's", 0.1)]),
                token(" late\n4.3 | K", &[]),
            ],
            cut: true,
            ..Default::default()
        };
        let v = read_choices(&r, &open);
        assert_eq!(v.len(), 2, "the third line was cut off");
        assert_eq!((v[0].speaker.as_str(), v[0].listener.as_str()), ("Rei", "nobody"));
        let (slot, who, p) = v[0].words[0];
        // " h" could be "he" as well as "her"; the first option counts.
        assert_eq!((slot, who), (1, Person::She));
        assert!((p - 0.1 / 0.9).abs() < 1e-3, "{p}");
        assert_eq!((v[1].words[0].0, v[1].words[0].1), (1, Person::She));
        assert!((v[1].words[0].2 - 0.9).abs() < 1e-3);
    }
}
