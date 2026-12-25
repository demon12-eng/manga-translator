//! Turns a page of regions into requests for whichever model is configured,
//! and maps the replies back to region IDs.

use std::{collections::BTreeMap, path::Path};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::{
    chat::{Chat, ChatRequest, Egress, Msg},
    BackendError, Result,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Term {
    pub source: String,
    pub target: String,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Character {
    pub source_name: String,
    pub target_name: String,
    #[serde(default)]
    pub voice: String,
    // The fields below are left out while empty, so a character without them
    // is stored and hashed exactly as before they existed.
    /// "woman", "man", "other", "unknown", or empty if not set.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub gender: String,
    /// Who they are, in a few words.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub about: String,
    /// How a model says they talk. `voice`, which the user writes, goes first.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub speech: String,
    /// The word in the text or the synopsis that proves a drafted gender.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub proof: String,
    /// The line it is in, with its number.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub proof_line: String,
    /// Which of "name", "gender" and "about" a model filled in and the user
    /// has not touched.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drafted: Vec<String>,
}

impl Character {
    pub fn is_drafted(&self, field: &str) -> bool {
        self.drafted.iter().any(|f| f == field)
    }

    /// The user chose the gender, or a word in the text proves it.
    pub fn is_settled(&self) -> bool {
        !self.gender.trim().is_empty() && (!self.is_drafted("gender") || !self.proof.is_empty())
    }

    /// Gender, who they are and how they talk, for a prompt.
    pub fn details(&self) -> String {
        let gender = match self.gender.trim() {
            "unknown" => "gender not known",
            "other" => "neither a woman nor a man",
            g => g,
        };
        let v: Vec<&str> = [gender, self.about.trim(), self.voice.trim()].into_iter().filter(|s| !s.is_empty()).collect();
        v.join("; ")
    }
}

#[derive(Debug, Clone)]
pub struct Line {
    pub id: i64,
    pub text: String,
    pub is_sfx: bool,
}

#[derive(Debug, Clone, Default)]
pub struct TranslateRequest {
    pub source_lang: String,
    pub target_lang: String,
    /// In reading order.
    pub lines: Vec<Line>,
    pub glossary: Vec<Term>,
    pub characters: Vec<Character>,
    /// Source and translation of earlier lines.
    pub context: Vec<(String, String)>,
    pub page_jpegs: Vec<Vec<u8>>,
    pub keep_honorifics: bool,
    pub temperature: f32,
    /// Paragraphs of a novel rather than comic lettering.
    pub prose: bool,
}

pub type TranslateResponse = BTreeMap<i64, String>;

#[async_trait]
pub trait Translator: Send + Sync {
    fn egress(&self) -> Egress;
    async fn translate(&self, req: &TranslateRequest) -> Result<TranslateResponse>;
    /// Recurring names, for the glossary panel. Empty if the model cannot do it.
    async fn suggest_terms(&self, req: &TranslateRequest) -> Result<Vec<Term>>;
}

/// How a model expects to be asked. Translation-only models do not follow the
/// general instruction prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PromptStyle {
    /// Any instruction-following model.
    #[default]
    Json,
    /// Tencent Hy-MT2: its documented structured-data prompt.
    HyMt2,
    /// PLaMo Translate: one line per request, earlier lines as chat history.
    Plamo,
}

/// Editable templates. A file in the user's `prompts` folder replaces the
/// built-in text of the same name.
#[derive(Debug, Clone)]
pub struct Prompts {
    pub system: String,
    pub user: String,
    pub hy_mt2: String,
    pub suggest: String,
    pub novel_system: String,
    pub novel_user: String,
    /// Story check, in the order they are used.
    pub story_notes: String,
    pub story_gender: String,
    pub story_choose: String,
    pub story_judge: String,
    pub story_fix: String,
}

impl Prompts {
    pub fn load(dir: Option<&Path>) -> Self {
        let get = |name: &str, default: &str| {
            dir.and_then(|d| std::fs::read_to_string(d.join(name)).ok())
                .unwrap_or_else(|| default.to_string())
        };
        Self {
            system: get("translate.system.md", include_str!("../../../prompts/translate.system.md")),
            user: get("translate.user.md", include_str!("../../../prompts/translate.user.md")),
            hy_mt2: get("hy-mt2.user.md", include_str!("../../../prompts/hy-mt2.user.md")),
            suggest: get("suggest-terms.user.md", include_str!("../../../prompts/suggest-terms.user.md")),
            novel_system: get("novel.system.md", include_str!("../../../prompts/novel.system.md")),
            novel_user: get("novel.user.md", include_str!("../../../prompts/novel.user.md")),
            story_notes: get("story-notes.system.md", include_str!("../../../prompts/story-notes.system.md")),
            story_gender: get("story-gender.system.md", include_str!("../../../prompts/story-gender.system.md")),
            story_choose: get("story-choose.system.md", include_str!("../../../prompts/story-choose.system.md")),
            story_judge: get("story-judge.system.md", include_str!("../../../prompts/story-judge.system.md")),
            story_fix: get("story-fix.system.md", include_str!("../../../prompts/story-fix.system.md")),
        }
    }

    /// Changes when a template this prompt style uses changes, so an edit
    /// marks only the translations it affects as stale. PLaMo uses none.
    pub fn fingerprint(&self, style: PromptStyle) -> String {
        match style {
            PromptStyle::Json => format!("{}\0{}", self.system, self.user),
            PromptStyle::HyMt2 => self.hy_mt2.clone(),
            PromptStyle::Plamo => String::new(),
        }
    }
}

/// Fills `{{name}}` slots in one pass, so inserted text is never re-expanded.
pub fn fill(tpl: &str, vars: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(tpl.len());
    let mut rest = tpl;
    while let Some(i) = rest.find("{{") {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(j) = rest.find("}}") else { break };
        match vars.iter().find(|(k, _)| *k == &rest[2..j]) {
            Some((_, v)) => out.push_str(v),
            None => out.push_str(&rest[..j + 2]),
        }
        rest = &rest[j + 2..];
    }
    out.push_str(rest);
    out
}

pub fn language_name(code: &str) -> &str {
    match code {
        "ja" => "Japanese",
        "en" => "English",
        "zh" | "zh-hans" => "Simplified Chinese",
        "zh-hant" => "Traditional Chinese",
        "ko" => "Korean",
        "es" => "Spanish",
        "fr" => "French",
        "de" => "German",
        "it" => "Italian",
        "pt" => "Portuguese",
        "ru" => "Russian",
        "id" => "Indonesian",
        "vi" => "Vietnamese",
        "pl" => "Polish",
        "nl" => "Dutch",
        "uk" => "Ukrainian",
        "th" => "Thai",
        "tr" => "Turkish",
        "ar" => "Arabic",
        "hi" => "Hindi",
        "sv" => "Swedish",
        "cs" => "Czech",
        "hu" => "Hungarian",
        "ro" => "Romanian",
        "el" => "Greek",
        "he" => "Hebrew",
        "fil" => "Filipino",
        "ms" => "Malay",
        c => c,
    }
}

/// The prompt's rule on forms of address, for the source language.
fn honorifics_rule(source: &str, keep: bool) -> &'static str {
    match (source.split('-').next().unwrap_or_default(), keep) {
        ("ja", true) => "Keep Japanese honorifics such as -san, -kun and senpai.",
        ("ja", false) => "Do not keep Japanese honorifics; express the relationship in natural wording.",
        ("ko", true) => "Keep Korean forms of address such as -ssi, hyung, oppa, unnie and sunbae, romanised.",
        ("ko", false) => "Do not keep Korean forms of address; express the relationship in natural wording.",
        ("zh", true) => "Keep Chinese forms of address such as -ge, -jie, shixiong and shifu, romanised.",
        ("zh", false) => "Do not keep Chinese forms of address; express the relationship in natural wording.",
        _ => "Translate forms of address the way readers of the target language expect.",
    }
}

fn has_kana(s: &str) -> bool {
    s.chars().any(|c| matches!(c, '\u{3041}'..='\u{30fa}'))
}

/// True if a reply is plainly still in the source language: Japanese kana,
/// Korean Hangul, or Chinese characters when the target writes none.
fn still_in_source(source: &str, target: &str, s: &str) -> bool {
    let lang = |c: &str| c.split('-').next().unwrap_or_default().to_string();
    let (src, tgt) = (lang(source), lang(target));
    if src == tgt {
        return false;
    }
    match src.as_str() {
        "ja" => has_kana(s),
        "ko" => s.chars().any(|c| matches!(c, '\u{ac00}'..='\u{d7a3}')),
        "zh" => tgt != "ja" && s.chars().any(|c| matches!(c, '\u{4e00}'..='\u{9fff}')),
        _ => false,
    }
}

/// Cleans one translated line; `None` if it is empty or still in the source language.
fn accept(req: &TranslateRequest, s: &str) -> Option<String> {
    if req.prose {
        // Book dialogue keeps its quotation marks.
        let s = s.trim();
        return (!s.is_empty() && !still_in_source(&req.source_lang, &req.target_lang, s)).then(|| s.to_string());
    }
    let s = s.trim().trim_matches(|c| "「」『』".contains(c)).trim();
    let s = s
        .strip_prefix('"')
        .and_then(|x| x.strip_suffix('"'))
        .filter(|x| !x.contains('"'))
        .unwrap_or(s);
    let untranslated = still_in_source(&req.source_lang, &req.target_lang, s);
    (!s.is_empty() && !untranslated).then(|| s.to_string())
}

/// Finds the JSON object in a reply that may be wrapped in prose or a code fence.
pub fn parse_object(reply: &str) -> Result<Map<String, Value>> {
    let bad = |e: String| BackendError::BadReply(format!("expected a JSON object: {e}"));
    let body = reply.rfind("</think>").map_or(reply, |i| &reply[i + 8..]);
    match (body.find('{'), body.rfind('}')) {
        (Some(a), Some(b)) if a < b => serde_json::from_str(&body[a..=b]).map_err(|e| bad(e.to_string())),
        _ => Err(bad("none found".into())),
    }
}

pub struct LlmTranslator {
    chat: Box<dyn Chat>,
    style: PromptStyle,
    prompts: Prompts,
}

impl LlmTranslator {
    pub fn new(chat: Box<dyn Chat>, style: PromptStyle, prompts: Prompts) -> Self {
        Self { chat, style, prompts }
    }

    /// The model itself, for requests that are not translations.
    pub fn chat(&self) -> &dyn Chat {
        &*self.chat
    }

    fn schema(lines: &[Line]) -> Value {
        let props: Map<String, Value> =
            lines.iter().map(|l| (l.id.to_string(), json!({"type": "string"}))).collect();
        let required: Vec<String> = lines.iter().map(|l| l.id.to_string()).collect();
        json!({"type": "object", "properties": props, "required": required, "additionalProperties": false})
    }

    fn page_request(&self, req: &TranslateRequest, lines: &[Line]) -> ChatRequest {
        let target = language_name(&req.target_lang);
        let chars: usize = lines.iter().map(|l| l.text.chars().count()).sum();
        let base = ChatRequest {
            schema: Some(Self::schema(lines)),
            max_tokens: (chars as u32 * 4 + lines.len() as u32 * 24 + 256).min(8192),
            temperature: Some(req.temperature),
            ..Default::default()
        };
        if self.style == PromptStyle::HyMt2 {
            let data: Map<String, Value> =
                lines.iter().map(|l| (l.id.to_string(), json!(l.text))).collect();
            let text = fill(
                &self.prompts.hy_mt2,
                &[
                    ("terms", &hy_terms(req)),
                    ("background", &background(req)),
                    ("target_lang", target),
                    ("regions", &serde_json::to_string_pretty(&data).unwrap()),
                ],
            );
            let text = if req.prose {
                text.replace("lines of comic dialogue in reading order", "consecutive paragraphs of a novel")
            } else {
                text
            };
            return ChatRequest { messages: vec![Msg::user(text)], ..base };
        }
        let list = |v: Vec<String>| if v.is_empty() { "(none)".to_string() } else { v.join("\n") };
        let note = |s: &str| if s.trim().is_empty() { String::new() } else { format!(" ({})", s.trim()) };
        let glossary =
            list(req.glossary.iter().map(|t| format!("- {} = {}{}", t.source, t.target, note(&t.note))).collect());
        let characters = list(
            req.characters
                .iter()
                .map(|c| format!("- {} = {}{}", c.source_name, c.target_name, note(&c.details())))
                .collect(),
        );
        let context = list(req.context.iter().map(|(s, t)| format!("{s} => {t}")).collect());
        let regions: Vec<Value> = lines
            .iter()
            .map(|l| {
                let kind = if l.is_sfx { "sound effect" } else { "text" };
                json!({"id": l.id.to_string(), "kind": kind, "text": l.text})
            })
            .collect();
        let honorifics = honorifics_rule(&req.source_lang, req.keep_honorifics);
        let (system_tpl, user_tpl) = if req.prose {
            (&self.prompts.novel_system, &self.prompts.novel_user)
        } else {
            (&self.prompts.system, &self.prompts.user)
        };
        let system = fill(
            system_tpl,
            &[
                ("source_lang", language_name(&req.source_lang)),
                ("target_lang", target),
                ("honorifics", honorifics),
                ("sfx", "For a sound effect, give a short equivalent sound word in the target language."),
                ("glossary", &glossary),
                ("characters", &characters),
            ],
        );
        let mut m = Msg::user(fill(
            user_tpl,
            &[("context", &context), ("regions", &serde_json::to_string_pretty(&regions).unwrap())],
        ));
        m.jpegs = req.page_jpegs.clone();
        ChatRequest { system: Some(system), messages: vec![m], ..base }
    }

    fn collect(req: &TranslateRequest, reply: &str, out: &mut TranslateResponse) -> Result<()> {
        for (k, v) in parse_object(reply)? {
            let (Ok(id), Some(s)) = (k.trim().parse::<i64>(), v.as_str()) else { continue };
            if req.lines.iter().any(|l| l.id == id) {
                if let Some(s) = accept(req, s) {
                    out.insert(id, s);
                }
            }
        }
        Ok(())
    }

    /// One request, one retry for whatever is missing, then line by line.
    async fn by_page(&self, req: &TranslateRequest) -> Result<TranslateResponse> {
        let mut out = TranslateResponse::new();
        for attempt in 0..2 {
            let todo: Vec<Line> =
                req.lines.iter().filter(|l| !out.contains_key(&l.id)).cloned().collect();
            if todo.is_empty() {
                return Ok(out);
            }
            let r = match self.chat.complete(&self.page_request(req, &todo)).await {
                Ok(reply) => Self::collect(req, &reply, &mut out),
                Err(e) => Err(e),
            };
            match r {
                Err(BackendError::BadReply(m)) => tracing::warn!(attempt, "unusable reply: {m}"),
                r => r?,
            }
        }
        let mut last = None;
        for l in &req.lines {
            if out.contains_key(&l.id) {
                continue;
            }
            match self.single(req, l).await {
                Ok(t) => {
                    out.insert(l.id, t);
                }
                Err(e) if e.is_fatal() => return Err(e),
                Err(e) => last = Some(e),
            }
        }
        match last {
            Some(e) if out.is_empty() => Err(e),
            _ => Ok(out),
        }
    }

    async fn single(&self, req: &TranslateRequest, line: &Line) -> Result<String> {
        let chat = if self.style == PromptStyle::HyMt2 {
            let text = format!(
                "{}Translate the following text into {}. Note that you must **ONLY output the translated result without any additional explanation**:\n\n{}",
                hy_terms(req),
                language_name(&req.target_lang),
                line.text
            );
            ChatRequest {
                messages: vec![Msg::user(text)],
                max_tokens: 512,
                temperature: Some(req.temperature),
                ..Default::default()
            }
        } else {
            self.page_request(req, std::slice::from_ref(line))
        };
        let reply = self.chat.complete(&chat).await?;
        let text = parse_object(&reply)
            .ok()
            .and_then(|o| o.values().find_map(|v| v.as_str().map(String::from)))
            .unwrap_or(reply);
        accept(req, &text).ok_or_else(|| no_translation(line))
    }

    async fn plamo_line(
        &self,
        req: &TranslateRequest,
        line: &Line,
        history: &[(String, String)],
    ) -> Result<String> {
        // The chat template reserves these sequences.
        let clean = |s: &str| s.replace("<|plamo:", "").replace("=>", "→").replace(['\r', '\n'], " ");
        let mut system =
            format!("[plamo-translate]\ntarget_lang={}\nsource_lang={}", req.target_lang, req.source_lang);
        for (s, t) in names_in(req, std::slice::from_ref(line)) {
            system.push_str(&format!("\nglossary={} => {}", clean(s), clean(t)));
        }
        let mut messages = Vec::new();
        for (s, t) in history {
            messages.push(Msg::user(clean(s)));
            messages.push(Msg::assistant(clean(t)));
        }
        messages.push(Msg::user(clean(&line.text)));
        let mut chat = ChatRequest {
            system: Some(system),
            messages,
            schema: None,
            max_tokens: (line.text.chars().count() as u32 * 4 + 64).min(1024),
            temperature: Some(0.0),
            stop: vec!["<|plamo:tag|>".into(), "<|plamo:bos|>".into()],
            ..Default::default()
        };
        match self.chat.complete(&chat).await {
            Ok(r) => {
                if let Some(t) = accept(req, &r) {
                    return Ok(t);
                }
            }
            Err(BackendError::BadReply(_)) => {}
            Err(e) => return Err(e),
        }
        // A poor earlier line can pull the model off course, so drop the history.
        chat.messages.drain(..chat.messages.len() - 1);
        let reply = self.chat.complete(&chat).await?;
        accept(req, &reply).ok_or_else(|| no_translation(line))
    }
}

fn no_translation(l: &Line) -> BackendError {
    BackendError::BadReply(format!("no translation for “{}”", l.text))
}

/// Glossary terms and character names that occur in `lines`. Unused ones cost
/// tokens and can leak into a small model's output.
fn names_in<'a>(req: &'a TranslateRequest, lines: &[Line]) -> Vec<(&'a str, &'a str)> {
    // A name the app drafted is a guess, too weak for a model that must obey it.
    let characters = req
        .characters
        .iter()
        .filter(|c| !c.is_drafted("name"))
        .map(|c| (c.source_name.trim(), c.target_name.trim()));
    req.glossary
        .iter()
        .map(|t| (t.source.trim(), t.target.trim()))
        .chain(characters)
        .filter(|(s, t)| !s.is_empty() && !t.is_empty() && lines.iter().any(|l| l.text.contains(s)))
        .collect()
}

fn hy_terms(req: &TranslateRequest) -> String {
    let t: Vec<String> =
        names_in(req, &req.lines).iter().map(|(s, t)| format!("{s} translates to {t}")).collect();
    if t.is_empty() {
        return String::new();
    }
    format!("Reference the following translations:\n{}\n\n", t.join("\n"))
}

fn background(req: &TranslateRequest) -> String {
    if req.context.is_empty() {
        return String::new();
    }
    let l: Vec<&str> = req.context.iter().map(|(_, t)| t.as_str()).collect();
    format!("[Background Information]\nThe conversation so far:\n{}\n\n", l.join("\n"))
}

/// Earlier pages first, then this page's finished lines, newest 12.
fn plamo_history(req: &TranslateRequest, line: &Line, done: &TranslateResponse) -> Vec<(String, String)> {
    let mut h = req.context.clone();
    h.extend(
        req.lines
            .iter()
            .take_while(|l| l.id != line.id)
            .filter(|l| !l.is_sfx)
            .filter_map(|l| done.get(&l.id).map(|t| (l.text.clone(), t.clone()))),
    );
    h.split_off(h.len().saturating_sub(12))
}

#[async_trait]
impl Translator for LlmTranslator {
    fn egress(&self) -> Egress {
        self.chat.egress()
    }

    async fn translate(&self, req: &TranslateRequest) -> Result<TranslateResponse> {
        if req.lines.is_empty() {
            return Ok(TranslateResponse::new());
        }
        if self.style != PromptStyle::Plamo {
            return self.by_page(req).await;
        }
        let mut out = TranslateResponse::new();
        for l in &req.lines {
            match self.plamo_line(req, l, &plamo_history(req, l, &out)).await {
                Ok(t) => {
                    out.insert(l.id, t);
                }
                Err(BackendError::BadReply(m)) => tracing::warn!("{m}"),
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    async fn suggest_terms(&self, req: &TranslateRequest) -> Result<Vec<Term>> {
        if self.style != PromptStyle::Json {
            return Ok(vec![]);
        }
        let text: Vec<&str> = req.lines.iter().map(|l| l.text.as_str()).collect();
        let prompt = fill(
            &self.prompts.suggest,
            &[
                ("source_lang", language_name(&req.source_lang)),
                ("target_lang", language_name(&req.target_lang)),
                ("regions", &text.join("\n")),
            ],
        );
        let chat = ChatRequest {
            messages: vec![Msg::user(prompt)],
            max_tokens: 2048,
            temperature: Some(req.temperature),
            ..Default::default()
        };
        Ok(parse_object(&self.chat.complete(&chat).await?)?
            .into_iter()
            .filter_map(|(k, v)| Some(Term { source: k, target: v.as_str()?.to_string(), note: String::new() }))
            .filter(|t| text.iter().any(|l| l.contains(&t.source)))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    type Seen = Arc<Mutex<Vec<ChatRequest>>>;

    /// Replays canned replies and records what was asked.
    struct Fake {
        replies: Mutex<Vec<String>>,
        seen: Seen,
    }

    #[async_trait]
    impl Chat for Fake {
        fn egress(&self) -> Egress {
            Egress::Local
        }
        async fn complete(&self, r: &ChatRequest) -> Result<String> {
            self.seen.lock().unwrap().push(r.clone());
            let mut q = self.replies.lock().unwrap();
            if q.is_empty() {
                return Err(BackendError::BadReply("no more replies".into()));
            }
            Ok(q.remove(0))
        }
    }

    fn tr(style: PromptStyle, replies: &[&str]) -> (LlmTranslator, Seen) {
        let seen = Seen::default();
        let f = Fake { replies: Mutex::new(replies.iter().map(|s| s.to_string()).collect()), seen: seen.clone() };
        (LlmTranslator::new(Box::new(f), style, Prompts::load(None)), seen)
    }

    fn req(lines: &[(i64, &str)]) -> TranslateRequest {
        TranslateRequest {
            source_lang: "ja".into(),
            target_lang: "en".into(),
            lines: lines.iter().map(|(id, t)| Line { id: *id, text: t.to_string(), is_sfx: false }).collect(),
            glossary: vec![Term { source: "田中".into(), target: "Tanaka".into(), note: String::new() }],
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn maps_json_back_to_ids_even_inside_a_code_fence() {
        let (t, seen) =
            tr(PromptStyle::Json, &["```json\n{\"7\": \"Hi, Tanaka!\", \"9\": \"Bye\", \"99\": \"made up\"}\n```"]);
        let out = t.translate(&req(&[(7, "やあ田中"), (9, "じゃあ")])).await.unwrap();
        assert_eq!(out, BTreeMap::from([(7, "Hi, Tanaka!".into()), (9, "Bye".into())]));
        assert!(seen.lock().unwrap()[0].system.as_ref().unwrap().contains("田中 = Tanaka"));
    }

    #[tokio::test]
    async fn retries_only_missing_lines_then_goes_one_by_one() {
        let (t, seen) =
            tr(PromptStyle::Json, &["not json", "{\"1\": \"One\", \"2\": \"まだ日本語\"}", "{\"2\": \"Two\"}"]);
        let out = t.translate(&req(&[(1, "いち"), (2, "に")])).await.unwrap();
        assert_eq!(out, BTreeMap::from([(1, "One".into()), (2, "Two".into())]));
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        assert!(!seen[2].messages[0].text.contains("いち"));
    }

    #[tokio::test]
    async fn plamo_sends_history_and_only_matching_terms() {
        let (t, seen) = tr(PromptStyle::Plamo, &["Good morning, Tanaka!", "You're early."]);
        let out = t.translate(&req(&[(1, "おはよう、田中さん！"), (2, "早いね")])).await.unwrap();
        assert_eq!(out[&2], "You're early.");
        let s = seen.lock().unwrap();
        assert!(s[0].system.as_ref().unwrap().contains("glossary=田中 => Tanaka"));
        assert!(!s[1].system.as_ref().unwrap().contains("glossary"));
        assert_eq!(s[1].messages.len(), 3);
        assert_eq!(s[1].messages[1].text, "Good morning, Tanaka!");
    }

    #[tokio::test]
    async fn gender_and_who_they_are_reach_the_general_prompt_when_set() {
        let who = |gender: &str, about: &str| Character {
            source_name: "玲子".into(),
            target_name: "Reiko".into(),
            voice: "formal".into(),
            gender: gender.into(),
            about: about.into(),
            ..Default::default()
        };
        for (c, want) in [
            (who("", ""), "- 玲子 = Reiko (formal)\n"),
            (who("woman", "a duke's daughter"), "- 玲子 = Reiko (woman; a duke's daughter; formal)\n"),
            (who("unknown", ""), "- 玲子 = Reiko (gender not known; formal)\n"),
        ] {
            let (t, seen) = tr(PromptStyle::Json, &["{\"1\": \"Hi\"}"]);
            t.translate(&TranslateRequest { characters: vec![c], ..req(&[(1, "やあ")]) }).await.unwrap();
            let s = seen.lock().unwrap()[0].system.clone().unwrap();
            assert!(s.contains(want), "{s}");
        }
        // Without the new fields a character is stored as it always was.
        assert_eq!(
            serde_json::to_string(&who("", "")).unwrap(),
            r#"{"source_name":"玲子","target_name":"Reiko","voice":"formal"}"#
        );
    }

    #[tokio::test]
    async fn a_drafted_name_is_not_forced_on_plamo() {
        let c = Character { source_name: "田中".into(), target_name: "Tanaka".into(), ..Default::default() };
        let drafted = Character { source_name: "母".into(), target_name: "Mei".into(), drafted: vec!["name".into()], ..Default::default() };
        let (t, seen) = tr(PromptStyle::Plamo, &["Tanaka, it's Mom."]);
        let r = TranslateRequest { glossary: vec![], characters: vec![c, drafted], ..req(&[(1, "田中、母さんよ")]) };
        t.translate(&r).await.unwrap();
        let s = seen.lock().unwrap()[0].system.clone().unwrap();
        assert!(s.contains("田中 => Tanaka") && !s.contains("Mei"));
    }

    #[test]
    fn template_text_is_not_expanded_twice() {
        assert_eq!(fill("{{a}} {{b}} {{zz}}", &[("a", "{{b}}"), ("b", "x")]), "{{b}} x {{zz}}");
    }
}
