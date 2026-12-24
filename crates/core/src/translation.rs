//! Opening a translation backend, and turning pages into requests for it.

use std::{collections::HashMap, io::Write, path::Path, sync::Arc, time::Duration};

use anyhow::{Context, Result};
use image::imageops;
use mt_backends::{
    chat::{Anthropic, Chat, Egress, ExchangeLog, Gemini, OpenAiCompat, Wire},
    llama_server::{check_memory, LlamaServer, ServerConfig},
    netgate::NetGate,
    secrets::SecretStore,
    translate::{Character, Line, LlmTranslator, PromptStyle, Prompts, Term, TranslateRequest, Translator},
};
use mt_models::Store;
use tokio_util::sync::CancellationToken;

use crate::{
    profile::{Honorifics, Profile, SfxPolicy, TranslateBackend},
    project::{Page, Project, Region, RegionKind},
    util,
};

/// Earlier lines sent per page of context.
const CONTEXT_LINES: usize = 12;

pub fn prompt_style(p: &Profile, store: &Store) -> PromptStyle {
    if let Some(s) = p.translate.prompt_style {
        return s;
    }
    if let Ok(e) = store.entry(&p.translate.model) {
        return e.prompt_style;
    }
    // The user's own file, or a model served by Ollama or LM Studio.
    let m = p.translate.model.to_lowercase();
    if m.contains("plamo") && m.contains("translate") {
        PromptStyle::Plamo
    } else if m.contains("hy-mt") || m.contains("hunyuan-mt") {
        PromptStyle::HyMt2
    } else {
        PromptStyle::Json
    }
}

/// A translator and, for the bundled backend, the server behind it.
pub struct Session {
    translator: Arc<LlmTranslator>,
    server: Option<LlamaServer>,
    gate: Arc<NetGate>,
    cancel: CancellationToken,
    build: Box<dyn Fn(&str) -> Result<LlmTranslator> + Send + Sync>,
    /// Where it runs, for the user.
    pub place: String,
}

impl Session {
    pub async fn open(
        profile: &Profile,
        store: &Store,
        secrets: &SecretStore,
        home: &Path,
        logs: &Path,
        gate: Arc<NetGate>,
        cancel: &CancellationToken,
        no_thinking: bool,
    ) -> Result<Self> {
        let t = profile.translate.clone();
        let style = prompt_style(profile, store);
        let prompts = Prompts::load(Some(&home.join("prompts")));
        let mut wire = Wire::new(gate.clone());
        wire.cancel = cancel.clone();
        wire.log = Some(request_log(logs)?);
        if let (Some(r), false) = (&t.api_key_ref, t.backend == TranslateBackend::LlamaServer) {
            wire.key = Some(secrets.get(r)?);
        }
        let remote = profile.translate.remote_host()?;
        if remote.is_some() {
            wire.timeout = Duration::from_secs(300);
        }
        let model = t.model.clone();
        let images = t.include_page_image;
        let build = move |base: &str| -> Result<LlmTranslator> {
            let base = (!base.is_empty()).then_some(base);
            let chat: Box<dyn Chat> = match t.backend {
                TranslateBackend::LlamaServer | TranslateBackend::OpenaiCompat => Box::new(OpenAiCompat::new(
                    wire.clone(),
                    base.context("no server address")?,
                    &model,
                    images,
                )?),
                TranslateBackend::Anthropic => Box::new(Anthropic::new(wire.clone(), base, &model, images)?),
                TranslateBackend::Gemini => Box::new(Gemini::new(wire.clone(), base, &model, images)?),
            };
            Ok(LlmTranslator::new(chat, style, prompts.clone()))
        };
        let t = &profile.translate;
        if t.backend != TranslateBackend::LlamaServer {
            let translator = Arc::new(build(t.base_url.as_deref().unwrap_or_default())?);
            let place = remote.unwrap_or_else(|| "a server on this computer".into());
            return Ok(Self { translator, server: None, gate, cancel: cancel.clone(), build: Box::new(build), place });
        }
        let file = store.model_file(&t.model, "gguf")?;
        let exe = store.runtime_file(
            &store.runtime("llama-server")?.id,
            if cfg!(windows) { "llama-server.exe" } else { "llama-server" },
        )?;
        let need = match store.entry(&t.model) {
            Ok(e) => e.min_memory_gb,
            Err(_) => file.metadata()?.len() as f32 / (1u64 << 30) as f32 * 1.15 + 0.5,
        };
        let place = check_memory(&exe, need, t.use_gpu).await?;
        let cfg = ServerConfig {
            exe,
            model: file,
            context: t.context_tokens,
            use_gpu: t.use_gpu,
            no_thinking,
            log_file: Some(logs.join("llama-server.log")),
        };
        let server = LlamaServer::start(cfg, &gate, cancel).await?;
        let translator = Arc::new(build(&server.base_url())?);
        Ok(Self { translator, server: Some(server), gate, cancel: cancel.clone(), build: Box::new(build), place })
    }

    pub fn translator(&self) -> Arc<LlmTranslator> {
        self.translator.clone()
    }

    pub fn is_local(&self) -> bool {
        self.translator.egress() == Egress::Local
    }

    /// True if the bundled server has died.
    pub fn crashed(&mut self) -> bool {
        self.server.as_mut().is_some_and(|s| !s.is_alive())
    }

    pub async fn restart(&mut self) -> Result<()> {
        if let Some(old) = &mut self.server {
            let cfg = old.config().clone();
            old.stop().await;
            let s = LlamaServer::start(cfg, &self.gate, &self.cancel).await?;
            self.translator = Arc::new((self.build)(&s.base_url())?);
            self.server = Some(s);
        }
        Ok(())
    }

    pub async fn close(mut self) {
        if let Some(s) = &mut self.server {
            s.stop().await;
        }
    }
}

/// One JSON object per line. Keys are already masked by the client.
fn request_log(dir: &Path) -> Result<ExchangeLog> {
    std::fs::create_dir_all(dir)?;
    let name = format!("translate-{}.jsonl", util::now().replace(':', ""));
    let f = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(name))?;
    let f = std::sync::Mutex::new(f);
    Ok(Arc::new(move |x| {
        let response = serde_json::from_str(&x.response).unwrap_or(serde_json::Value::String(x.response));
        let l = serde_json::json!({"time": util::now(), "url": x.url, "status": x.status,
                                   "request": x.request, "response": response});
        if let Ok(mut f) = f.lock() {
            let _ = writeln!(f, "{l}");
        }
    }))
}

/// Everything about a project that a request carries.
pub struct Book {
    pub glossary: Vec<Term>,
    pub characters: Vec<Character>,
    pub pages: Vec<Page>,
    pub regions: HashMap<i64, Vec<Region>>,
}

impl Book {
    pub fn load(p: &Project) -> Result<Self> {
        let pages = p.pages()?;
        let mut regions = HashMap::new();
        for pg in &pages {
            regions.insert(pg.id, p.regions(pg.id)?);
        }
        // Entries without a translation yet (a new language) are not sent.
        let glossary = p.glossary()?.into_iter().filter(|g| !g.target.trim().is_empty()).collect();
        let characters = p.characters()?.into_iter().filter(|c| !c.target_name.trim().is_empty()).collect();
        Ok(Self { glossary, characters, pages, regions })
    }

    fn of(&self, page: i64) -> &[Region] {
        self.regions.get(&page).map(Vec::as_slice).unwrap_or_default()
    }
}

pub fn wanted(r: &Region, sfx: SfxPolicy) -> bool {
    !r.skip && !r.target_edited && !r.source_text.is_empty() && (r.kind != RegionKind::Sfx || sfx != SfxPolicy::Leave)
}

fn line(r: &Region) -> Line {
    Line { id: r.id, text: r.source_text.clone(), is_sfx: r.kind == RegionKind::Sfx }
}

/// Builds the request for a run of consecutive pages.
pub fn request(project: &Project, profile: &Profile, book: &Book, group: &[i64]) -> Result<TranslateRequest> {
    let t = &profile.translate;
    let first = book.pages.iter().position(|p| group.contains(&p.id)).unwrap_or(0);
    let spoken = |r: &&Region| !r.skip && r.kind != RegionKind::Sfx && !r.source_text.is_empty();
    let pair = |r: &Region| (r.source_text.clone(), r.target_text.clone());
    let mut context = Vec::new();
    for p in &book.pages[first.saturating_sub(t.context_pages as usize)..first] {
        let mut v: Vec<_> = book.of(p.id).iter().filter(spoken).filter(|r| !r.target_text.is_empty()).map(pair).collect();
        context.append(&mut v.split_off(v.len().saturating_sub(CONTEXT_LINES)));
    }
    let (mut lines, mut page_jpegs) = (Vec::new(), Vec::new());
    for id in group {
        let regions = book.of(*id);
        // Lines the user translated are not asked again but still guide the model.
        context.extend(regions.iter().filter(|r| r.target_edited && !r.target_text.is_empty()).map(pair));
        lines.extend(regions.iter().filter(|r| wanted(r, profile.style.sfx)).map(line));
        if t.include_page_image {
            let page = book.pages.iter().find(|p| p.id == *id).context("page")?;
            let img = util::load_rgb(&project.page_image(page))?;
            let k = (1568.0 / img.width().max(img.height()) as f32).min(1.0);
            let (w, h) = ((img.width() as f32 * k) as u32, (img.height() as f32 * k) as u32);
            let small = imageops::resize(&img, w.max(1), h.max(1), imageops::FilterType::Triangle);
            page_jpegs.push(util::jpeg(&small, 85)?);
        }
    }
    Ok(TranslateRequest {
        source_lang: profile.source_lang.clone(),
        target_lang: profile.target_lang.clone(),
        lines,
        glossary: book.glossary.clone(),
        characters: book.characters.clone(),
        context,
        page_jpegs,
        keep_honorifics: profile.style.honorifics == Honorifics::Keep,
        temperature: t.temperature,
        prose: false,
    })
}

/// A request for one region, with the rest of its page as context.
pub fn single_request(project: &Project, profile: &Profile, book: &Book, page: i64, region: i64) -> Result<TranslateRequest> {
    let mut req = request(project, profile, book, &[page])?;
    let regions = book.of(page);
    let r = regions.iter().find(|r| r.id == region).context("The region no longer exists.")?;
    anyhow::ensure!(!r.source_text.is_empty(), "This region has no source text to translate.");
    req.context = regions
        .iter()
        .filter(|o| o.id != region && !o.skip && o.kind != RegionKind::Sfx && !o.target_text.is_empty())
        .map(|o| (o.source_text.clone(), o.target_text.clone()))
        .collect();
    req.lines = vec![line(r)];
    Ok(req)
}

/// Names that recur, found without a model: words before an honorific, and
/// katakana words used more than once.
pub fn recurring_names(texts: &[&str], known: &[Term]) -> Vec<String> {
    const TITLES: &[&str] = &["さん", "くん", "君", "ちゃん", "様", "さま", "先輩", "先生", "殿"];
    let kata = |c: char| matches!(c, '\u{30a1}'..='\u{30fa}' | 'ー');
    let kanji = |c: char| matches!(c, '\u{4e00}'..='\u{9fff}' | '々');
    let mut count: HashMap<String, (usize, bool)> = HashMap::new();
    for t in texts {
        let c: Vec<char> = t.chars().collect();
        let mut i = 0;
        while i < c.len() {
            let class: &dyn Fn(char) -> bool = if kata(c[i]) {
                &kata
            } else if kanji(c[i]) {
                &kanji
            } else {
                i += 1;
                continue;
            };
            let mut end = i + c[i..].iter().take_while(|x| class(**x)).count();
            let rest: String = c[end..].iter().take(3).collect();
            let mut word: String = c[i..end].iter().collect();
            let mut titled = TITLES.iter().any(|t| rest.starts_with(t));
            // 田中先生: the title is written in the same script as the name.
            for t in TITLES {
                if let Some(w) = word.strip_suffix(t).filter(|w| !w.is_empty()) {
                    (word, titled) = (w.to_string(), true);
                    break;
                }
            }
            let n = word.chars().count();
            let is_kata = word.chars().all(kata);
            if (titled && n <= 8) || (is_kata && (3..=10).contains(&n)) {
                let e = count.entry(word).or_default();
                e.0 += 1;
                e.1 |= titled;
            }
            end = end.max(i + 1);
            i = end;
        }
    }
    let mut v: Vec<(String, usize)> = count
        .into_iter()
        .filter(|(w, (n, titled))| (*titled || *n >= 2) && !known.iter().any(|k| k.source == *w))
        .map(|(w, (n, _))| (w, n))
        .collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    v.into_iter().take(30).map(|(w, _)| w).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_found_by_title_or_repetition() {
        let t = ["田中さん、おはよう", "ジョンはどこだ", "ジョン！田中先生が呼んでる", "今日は学校だ", "テスト中"];
        assert_eq!(recurring_names(&t, &[]), ["ジョン", "田中"]);
        let known = [Term { source: "田中".into(), target: "Tanaka".into(), note: String::new() }];
        assert_eq!(recurring_names(&t, &known), ["ジョン"]);
    }
}
