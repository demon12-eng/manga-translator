//! Runs the pipeline stage by stage across pages, doing only what is out of date.

use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use anyhow::{bail, ensure, Context, Result};
use futures_util::{stream, StreamExt};
use mt_backends::{
    netgate::NetGate,
    onnx::{OnnxModel, VisionModel},
    secrets::SecretStore,
    translate::{Prompts, Term, Translator},
    vision::{ocr::MangaOcr, paddle::PaddleRec},
    BackendError,
};
use mt_models::Store;
use mt_typeset::Typesetter;
use serde::Serialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::{
    profile::{Profile, SfxPolicy, TranslateBackend},
    project::{Output, Page, Project, RegionKind, Stage},
    stages,
    translation::{self, Book, Session},
    util::{now, sha256},
};

/// Raised when a stage's code changes what it produces, so old results go
/// stale. Order: detect, OCR, translate, inpaint, typeset.
/// - Detect 2: columns of one block of text are joined.
/// - OCR 2: long lines are read in pieces; kana lettered like dialogue is speech.
/// - Inpaint 2: marks are erased whole or not at all.
/// - Typeset 2: line breaks follow docs/LETTERING.md, sizes follow the original.
/// - Typeset 3: only exclamations or huge lettering get the shout font.
const VERSIONS: [u32; 5] = [2, 2, 1, 2, 3];

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Event {
    StageStarted { stage: Stage, total: usize, place: String },
    PageDone { stage: Stage, page: i64, done: usize, total: usize, error: Option<String> },
    StageFinished { stage: Stage },
    Finished { failed: usize, cancelled: bool },
}

pub type Listener = Arc<dyn Fn(Event) + Send + Sync>;

#[derive(Debug, Clone, Default)]
pub struct RunOptions {
    /// Page IDs; `None` means all.
    pub pages: Option<Vec<i64>>,
    /// Redo this stage and everything that depends on it, even if current.
    pub from: Option<Stage>,
    /// Stop after this stage.
    pub until: Option<Stage>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Summary {
    /// Page results written, over all stages.
    pub done: usize,
    /// Page number, stage and message.
    pub failed: Vec<(i64, Stage, String)>,
    pub cancelled: bool,
    pub egress: serde_json::Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    None,
    Ok,
    Stale,
    Failed,
}

pub struct Engine {
    pub home: PathBuf,
    pub store: Store,
    pub secrets: SecretStore,
    typesetter: Mutex<Option<Typesetter>>,
    /// One heavy job at a time, whatever the UI asks for.
    busy: tokio::sync::Mutex<()>,
}

struct Ctx {
    project: Arc<Project>,
    profile: Profile,
    pages: Vec<Page>,
    cancel: CancellationToken,
    on: Listener,
    forced: HashSet<Stage>,
    summary: Mutex<Summary>,
}

impl Ctx {
    fn report(&self, stage: Stage, page: &Page, done: usize, total: usize, r: Result<(), String>) {
        let mut s = self.summary.lock().unwrap();
        match &r {
            Ok(()) => s.done += 1,
            Err(e) => s.failed.push((page.seq, stage, e.clone())),
        }
        drop(s);
        (self.on)(Event::PageDone { stage, page: page.id, done, total, error: r.err() });
    }
}

fn digest(v: &serde_json::Value) -> String {
    sha256(v.to_string().as_bytes())
}

impl Engine {
    pub fn new(home: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&home)?;
        Ok(Self {
            store: Store::new(home.join("models"))?,
            secrets: SecretStore::new(&home),
            typesetter: Mutex::new(None),
            busy: tokio::sync::Mutex::new(()),
            home,
        })
    }

    /// The typesetter scans the system's fonts, so it is made on first use.
    fn with_typesetter<T>(&self, f: impl FnOnce(&mut Typesetter) -> T) -> T {
        let mut t = self.typesetter.lock().unwrap_or_else(|e| e.into_inner());
        f(t.get_or_insert_with(|| Typesetter::new(Some(&self.home.join("fonts")))))
    }

    pub fn fonts(&self) -> Vec<String> {
        self.with_typesetter(|t| t.families())
    }

    /// Registry IDs this profile needs that are not installed.
    pub fn missing(&self, p: &Profile) -> Result<Vec<String>> {
        let ocr = p.ocr_model();
        let mut need = vec![&p.detect.model, &p.detect.mask_model, &ocr, &p.inpaint.model];
        let runtime;
        if p.translate.backend == TranslateBackend::LlamaServer {
            need.push(&p.translate.model);
            runtime = self.store.runtime("llama-server")?.id.clone();
            need.push(&runtime);
        }
        Ok(need
            .into_iter()
            .filter(|id| !std::path::Path::new(id).is_absolute() && !self.store.is_installed(id))
            .cloned()
            .collect())
    }

    pub fn pdfium(&self) -> Option<PathBuf> {
        let name = match std::env::consts::OS {
            "windows" => "pdfium.dll",
            "macos" => "libpdfium.dylib",
            _ => "libpdfium.so",
        };
        self.store.runtime("pdfium").and_then(|e| self.store.runtime_file(&e.id, name)).ok()
    }

    // -------------------------------------------------------- invalidation

    fn model_id(p: &Profile, stage: Stage) -> String {
        match stage {
            Stage::Detect => p.detect.model.clone(),
            Stage::Ocr => p.ocr_model(),
            Stage::Translate => p.translate.model.clone(),
            Stage::Inpaint => p.inpaint.model.clone(),
            Stage::Typeset => "layout".into(),
        }
    }

    /// Hash of everything that decides a stage's result for a page. A saved
    /// result is current exactly while its hash still matches.
    fn input_hash(&self, project: &Project, p: &Profile, page: &Page, stage: Stage, book: &Extra) -> Result<String> {
        let regions = project.regions(page.id)?;
        let made_by = |s: Stage| -> Result<String> {
            Ok(project.output(page.id, s)?.map(|o| o.input_hash).unwrap_or_default())
        };
        let v = match stage {
            Stage::Detect => json!([page.sha256, p.detect, p.reading_order]),
            Stage::Ocr => {
                let r: Vec<_> = regions
                    .iter()
                    .map(|r| json!([r.id, r.bbox, r.kind == RegionKind::BubbleText]))
                    .collect();
                json!([page.sha256, p.ocr_model(), r])
            }
            Stage::Translate => {
                let r: Vec<_> = regions
                    .iter()
                    .map(|r| json!([r.id, r.source_text, r.kind, r.skip]))
                    .collect();
                // A new glossary entry concerns only the pages that use it.
                let used: Vec<&Term> =
                    book.glossary.iter().filter(|t| regions.iter().any(|r| r.source_text.contains(&t.source))).collect();
                let t = &p.translate;
                json!([
                    r, used, book.characters, book.prompts.fingerprint(translation::prompt_style(p, &self.store)),
                    p.style.honorifics, p.style.sfx == SfxPolicy::Leave,
                    p.source_lang, p.target_lang, t.backend, t.model, t.base_url, t.prompt_style, t.temperature,
                    t.include_page_image, t.context_pages, t.pages_per_request
                ])
            }
            Stage::Inpaint => {
                let r: Vec<_> =
                    regions.iter().filter(|r| stages::erased(r, p.style.sfx)).map(|r| r.bbox).collect();
                let mask = if page.mask_edited {
                    sha256(&std::fs::read(project.file("masks", page)).unwrap_or_default())
                } else {
                    made_by(Stage::Detect)?
                };
                json!([page.sha256, r, mask, p.inpaint.model, p.inpaint.mask_dilate_px])
            }
            Stage::Typeset => {
                let r: Vec<_> = regions
                    .iter()
                    // The original text's length sets how loud a line is lettered.
                    .map(|r| json!([r.bbox, r.bubble, r.kind, r.skip, r.target_text, r.source_text, r.style]))
                    .collect();
                json!([made_by(Stage::Inpaint)?, r, p.typeset, p.style.sfx, p.target_lang])
            }
        };
        Ok(digest(&json!([VERSIONS[stage as usize], v])))
    }

    fn extra(&self, project: &Project) -> Result<Extra> {
        let characters = project.characters()?;
        Ok(Extra {
            glossary: project.glossary()?,
            characters: serde_json::to_value(characters)?,
            prompts: Prompts::load(Some(&self.home.join("prompts"))),
        })
    }

    /// Status of every stage for every page, for the dots in the editor.
    pub fn status(&self, project: &Project, profile: &Profile) -> Result<Vec<(i64, [Status; 5])>> {
        let extra = self.extra(project)?;
        let mut all = Vec::new();
        for page in project.pages()? {
            let mut s = [Status::None; 5];
            for stage in Stage::ALL {
                s[stage as usize] = match project.output(page.id, stage)? {
                    None => Status::None,
                    Some(o) if o.status == "failed" => Status::Failed,
                    Some(o) => {
                        let ready = stage.needs().iter().all(|n| s[*n as usize] == Status::Ok);
                        let same = o.input_hash == self.input_hash(project, profile, &page, stage, &extra)?;
                        if ready && same && o.status == "ok" { Status::Ok } else { Status::Stale }
                    }
                };
            }
            all.push((page.id, s));
        }
        Ok(all)
    }

    // ----------------------------------------------------------------- run

    pub async fn run(
        self: &Arc<Self>,
        project: Arc<Project>,
        opt: RunOptions,
        cancel: CancellationToken,
        on: Listener,
    ) -> Result<Summary> {
        let _one = self.busy.lock().await;
        let profile = project.profile()?;
        profile.validate()?;
        let mut pages = project.pages()?;
        if let Some(ids) = &opt.pages {
            pages.retain(|p| ids.contains(&p.id));
        }
        ensure!(!pages.is_empty(), "There are no pages to run.");
        let mut forced: HashSet<Stage> = opt.from.into_iter().collect();
        for s in Stage::ALL {
            if s.needs().iter().any(|n| forced.contains(n)) {
                forced.insert(s);
            }
        }
        let gate = Arc::new(NetGate::for_run(profile.local_only));
        let run = project.start_run(&profile)?;
        let c = Arc::new(Ctx {
            project: project.clone(),
            profile,
            pages,
            cancel: cancel.clone(),
            on,
            forced,
            summary: Mutex::default(),
        });
        let last = opt.until.unwrap_or(Stage::Typeset);
        let result = self.stages(&c, last, &gate).await;
        let egress = json!(gate.egress());
        project.finish_run(run, &egress)?;
        let mut s = std::mem::take(&mut *c.summary.lock().unwrap());
        s.egress = egress;
        s.cancelled = cancel.is_cancelled();
        (c.on)(Event::Finished { failed: s.failed.len(), cancelled: s.cancelled });
        match result {
            Err(_) if s.cancelled => Ok(s),
            Err(e) => Err(e),
            Ok(()) => Ok(s),
        }
    }

    async fn stages(self: &Arc<Self>, c: &Arc<Ctx>, last: Stage, gate: &Arc<NetGate>) -> Result<()> {
        self.local(c, Stage::Detect).await?;
        if last >= Stage::Ocr {
            self.local(c, Stage::Ocr).await?;
        }
        if last >= Stage::Inpaint && c.profile.translate.remote_host()?.is_some() {
            // A cloud translation leaves the GPU free, so erase text meanwhile.
            let (me, c2) = (self.clone(), c.clone());
            let side = tokio::spawn(async move { me.local(&c2, Stage::Inpaint).await });
            let t = self.translate(c, gate).await;
            if t.is_err() {
                c.cancel.cancel();
            }
            let side = side.await.context("the inpainting task stopped")?;
            t?;
            side?;
        } else {
            if last >= Stage::Translate {
                self.translate(c, gate).await?;
            }
            if last >= Stage::Inpaint {
                self.local(c, Stage::Inpaint).await?;
            }
        }
        if last >= Stage::Typeset {
            self.local(c, Stage::Typeset).await?;
        }
        Ok(())
    }

    /// Pages whose result for `stage` is missing or out of date, with the
    /// hash the new result will carry.
    fn work(&self, c: &Ctx, stage: Stage) -> Result<Vec<(Page, String)>> {
        let extra = self.extra(&c.project)?;
        let mut v = Vec::new();
        for page in &c.pages {
            // Earlier stages may have changed the page's row.
            let page = c.project.page(page.id)?;
            let mut ready = true;
            for n in stage.needs() {
                ready &= c.project.output(page.id, *n)?.is_some_and(|o| o.status == "ok");
            }
            if !ready {
                continue;
            }
            let hash = self.input_hash(&c.project, &c.profile, &page, stage, &extra)?;
            let current =
                c.project.output(page.id, stage)?.is_some_and(|o| o.status == "ok" && o.input_hash == hash);
            if !current || c.forced.contains(&stage) {
                v.push((page, hash));
            }
        }
        Ok(v)
    }

    /// Detection, OCR, inpainting and typesetting: one model, page after page.
    async fn local(self: &Arc<Self>, c: &Arc<Ctx>, stage: Stage) -> Result<()> {
        let (me, c) = (self.clone(), c.clone());
        // These stages keep a processor core or the GPU busy, so they get their own thread.
        tokio::task::spawn_blocking(move || me.local_blocking(&c, stage)).await.context("a stage stopped unexpectedly")?
    }

    fn local_blocking(&self, c: &Ctx, stage: Stage) -> Result<()> {
        let work = self.work(c, stage)?;
        if work.is_empty() {
            return Ok(());
        }
        ensure!(!c.cancel.is_cancelled(), "Cancelled");
        let (p, total) = (&c.profile, work.len());
        let model_id = Self::model_id(p, stage);
        let open = |id: &str, device| -> Result<OnnxModel> {
            OnnxModel::open(self.store.model_file(id, "onnx")?, device).with_context(|| id.to_string())
        };
        let mut place = "This computer".to_string();
        let mut vision: Vec<OnnxModel> = Vec::new();
        let mut reader = None;
        match stage {
            Stage::Detect => {
                vision.push(open(&p.detect.model, p.detect.device)?);
                vision.push(open(&p.detect.mask_model, p.detect.device)?);
                if let Some(d) = vision[0].device() {
                    place = format!("This computer ({d:?})");
                }
            }
            Stage::Ocr => {
                let id = p.ocr_model();
                self.store.model_file(&id, "onnx")?;
                let dir = self.store.dir(&id);
                reader = Some(if dir.join("inference.yml").is_file() {
                    stages::Reader::Paddle(PaddleRec::load(&dir, p.ocr.device)?, stages::script(&p.source_lang))
                } else {
                    stages::Reader::Manga(MangaOcr::load(&dir, p.ocr.device)?)
                });
            }
            _ => {}
        }
        (c.on)(Event::StageStarted { stage, total, place });
        let lama: std::cell::OnceCell<OnnxModel> = Default::default();
        for (i, (page, hash)) in work.into_iter().enumerate() {
            ensure!(!c.cancel.is_cancelled(), "Cancelled");
            let ok = || Output {
                input_hash: hash.clone(),
                model_id: model_id.clone(),
                status: "ok".into(),
                error: None,
                finished_at: now(),
            };
            let one = || -> Result<()> {
                match stage {
                    Stage::Detect => {
                        let r = stages::detect(&c.project, &page, &vision[0], &vision[1], p)?;
                        c.project.commit_detection(page.id, &r, &ok())
                    }
                    Stage::Ocr => {
                        let r = stages::ocr(&c.project, &page, reader.as_ref().expect("loaded above"))?;
                        c.project.commit_text(page.id, stage, &r, &ok())
                    }
                    Stage::Inpaint => {
                        stages::inpaint(&c.project, &page, p, &mut || {
                            if lama.get().is_none() {
                                let _ = lama.set(open(&p.inpaint.model, p.inpaint.device)?);
                            }
                            Ok(lama.get().expect("just set") as &dyn VisionModel)
                        })?;
                        c.project.set_output(page.id, stage, &ok())
                    }
                    Stage::Typeset => {
                        let r = self.with_typesetter(|t| stages::typeset(&c.project, &page, p, t))?;
                        c.project.commit_text(page.id, stage, &r, &ok())
                    }
                    Stage::Translate => unreachable!("handled by `translate`"),
                }
            };
            let r = one().map_err(|e| format!("{e:#}"));
            if let Err(e) = &r {
                c.project.set_output(page.id, stage, &Output { status: "failed".into(), error: Some(e.clone()), ..ok() })?;
            }
            c.report(stage, &page, i + 1, total, r);
        }
        (c.on)(Event::StageFinished { stage });
        Ok(())
    }

    async fn open_session(&self, profile: &Profile, project: &Project, gate: &Arc<NetGate>, cancel: &CancellationToken) -> Result<Session> {
        Session::open(profile, &self.store, &self.secrets, &self.home, &project.dir().join("logs"), gate.clone(), cancel).await
    }

    async fn translate(&self, c: &Ctx, gate: &Arc<NetGate>) -> Result<()> {
        let stage = Stage::Translate;
        let work = self.work(c, stage)?;
        let p = &c.profile;
        // Pages without any text to translate are finished without a model.
        let mut todo = Vec::new();
        for (page, hash) in work {
            if c.project.regions(page.id)?.iter().any(|r| translation::wanted(r, p.style.sfx)) {
                todo.push((page, hash));
            } else {
                let _ = self.save_translation(c, &page, &hash, Ok(&Default::default()))?;
            }
        }
        if todo.is_empty() {
            return Ok(());
        }
        ensure!(!c.cancel.is_cancelled(), "Cancelled");
        let mut session = self.open_session(p, &c.project, gate, &c.cancel).await?;
        let total = todo.len();
        (c.on)(Event::StageStarted { stage, total, place: session.place.clone() });
        let at_once = if session.is_local() { 1 } else { p.translate.concurrency as usize };
        let groups: Vec<&[(Page, String)]> = todo.chunks(p.translate.pages_per_request as usize).collect();
        let mut done = 0;
        let mut restarted = false;
        let mut result = Ok(());
        let mut next = 0;
        // Batches let a crashed server be restarted between requests.
        'all: while next < groups.len() {
            let (start, batch) = (next, if at_once == 1 { 1 } else { groups.len() });
            let tr = session.translator();
            // Owned data only, so the future can move between threads.
            let jobs: Vec<(usize, Vec<i64>)> =
                (start..start + batch).map(|g| (g, groups[g].iter().map(|(p, _)| p.id).collect())).collect();
            let (project, profile) = (c.project.clone(), Arc::new(p.clone()));
            let replies = stream::iter(jobs.into_iter().map(move |(g, ids)| {
                let (tr, project, profile) = (tr.clone(), project.clone(), profile.clone());
                async move {
                    // Loaded now, so earlier pages' finished lines serve as context.
                    let req = Book::load(&project).and_then(|b| translation::request(&project, &profile, &b, &ids));
                    let r = match req {
                        Ok(r) => tr.translate(&r).await,
                        Err(e) => Err(e.into()),
                    };
                    (g, r)
                }
            }))
            .buffer_unordered(at_once);
            tokio::pin!(replies);
            let mut again = false;
            while let Some((g, r)) = replies.next().await {
                if let Err(e) = &r {
                    if matches!(e, BackendError::Connect { .. }) && !restarted && session.crashed() {
                        again = true;
                        break;
                    }
                    if e.is_fatal() {
                        result = Err(r.unwrap_err().into());
                        break 'all;
                    }
                }
                for (page, hash) in groups[g] {
                    let r = r.as_ref().map_err(|e| e.to_string());
                    let saved = self.save_translation(c, page, hash, r)?;
                    done += 1;
                    c.report(stage, page, done, total, saved);
                }
            }
            if again {
                restarted = true;
                tracing::warn!("llama-server stopped; restarting it once");
                if let Err(e) = session.restart().await {
                    result = Err(e);
                    break;
                }
                continue;
            }
            next += batch;
        }
        session.close().await;
        if result.is_ok() {
            (c.on)(Event::StageFinished { stage });
        }
        result
    }

    /// Returns the page's outcome; the outer error is a database problem.
    fn save_translation(
        &self,
        c: &Ctx,
        page: &Page,
        hash: &str,
        reply: Result<&std::collections::BTreeMap<i64, String>, String>,
    ) -> Result<Result<(), String>> {
        let mut regions = c.project.regions(page.id)?;
        let wanted: Vec<i64> =
            regions.iter().filter(|r| translation::wanted(r, c.profile.style.sfx)).map(|r| r.id).collect();
        let outcome = match reply {
            Ok(m) if !wanted.is_empty() && !wanted.iter().any(|id| m.contains_key(id)) => {
                Err("The model returned no usable translation for this page.".to_string())
            }
            Ok(m) => {
                for r in &mut regions {
                    r.target_text = m.get(&r.id).cloned().unwrap_or_default();
                    r.review = None;
                }
                Ok(())
            }
            Err(e) => Err(e),
        };
        let out = Output {
            input_hash: hash.into(),
            model_id: Self::model_id(&c.profile, Stage::Translate),
            status: if outcome.is_ok() { "ok" } else { "failed" }.into(),
            error: outcome.clone().err(),
            finished_at: now(),
        };
        if outcome.is_ok() {
            c.project.commit_text(page.id, Stage::Translate, &regions, &out)?;
        } else {
            c.project.set_output(page.id, Stage::Translate, &out)?;
        }
        Ok(outcome)
    }

    // ------------------------------------------------------ single requests

    /// Translates one region again and stores it as an undoable edit.
    pub async fn retranslate(&self, project: &Project, page: i64, region: i64, cancel: CancellationToken) -> Result<String> {
        let _one = self.busy.lock().await;
        let profile = project.profile()?;
        let req = translation::single_request(project, &profile, &Book::load(project)?, page, region)?;
        let gate = Arc::new(NetGate::for_run(profile.local_only));
        let run = project.start_run(&profile)?;
        let reply = match self.open_session(&profile, project, &gate, &cancel).await {
            Ok(s) => {
                let r = s.translator().translate(&req).await;
                s.close().await;
                r.map_err(Into::into)
            }
            Err(e) => Err(e),
        };
        project.finish_run(run, &json!(gate.egress()))?;
        let Some(text) = reply?.remove(&region) else { bail!("The model returned no usable translation.") };
        project.edit(page, "Retranslate", |v| {
            let r = v.iter_mut().find(|r| r.id == region).context("The region no longer exists.")?;
            r.target_text = text.clone();
            r.target_edited = false;
            Ok(())
        })?;
        Ok(text)
    }

    /// Names worth adding to the glossary, with suggested translations.
    pub async fn suggest_terms(&self, project: &Project, cancel: CancellationToken) -> Result<Vec<Term>> {
        let _one = self.busy.lock().await;
        let profile = project.profile()?;
        let book = Book::load(project)?;
        let known = &book.glossary;
        let texts: Vec<&str> = book
            .pages
            .iter()
            .flat_map(|p| &book.regions[&p.id])
            .map(|r| r.source_text.as_str())
            .filter(|t| !t.is_empty())
            .take(600)
            .collect();
        ensure!(!texts.is_empty(), "Run OCR first, so there is text to look through.");
        let found = translation::recurring_names(&texts, known);
        let ids = [book.pages[0].id];
        let mut req = translation::request(project, &profile, &book, &ids)?;
        let as_lines = |v: &[&str]| {
            v.iter()
                .enumerate()
                .map(|(i, t)| mt_backends::translate::Line { id: i as i64 + 1, text: t.to_string(), is_sfx: false })
                .collect::<Vec<_>>()
        };
        req.lines = as_lines(&texts);
        req.context.clear();
        req.page_jpegs.clear();
        let gate = Arc::new(NetGate::for_run(profile.local_only));
        let run = project.start_run(&profile)?;
        let result: Result<Vec<Term>> = async {
            let s = self.open_session(&profile, project, &gate, &cancel).await?;
            let tr = s.translator();
            let mut terms = tr.suggest_terms(&req).await.map_err(anyhow::Error::from);
            // Translation-only models cannot list names, but can translate them.
            if terms.as_ref().is_ok_and(Vec::is_empty) && !found.is_empty() {
                req.lines = as_lines(&found.iter().map(String::as_str).collect::<Vec<_>>());
                terms = tr.translate(&req).await.map_err(Into::into).map(|m| {
                    m.into_iter()
                        .map(|(i, t)| Term {
                            source: found[i as usize - 1].clone(),
                            target: t.trim_end_matches(['.', '!']).to_string(),
                            note: String::new(),
                        })
                        .collect()
                });
            }
            s.close().await;
            terms
        }
        .await;
        project.finish_run(run, &json!(gate.egress()))?;
        Ok(result?.into_iter().filter(|t| !known.iter().any(|k| k.source == t.source)).collect())
    }
}

struct Extra {
    glossary: Vec<Term>,
    characters: serde_json::Value,
    prompts: Prompts,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{Region, RegionKind};

    fn setup() -> (tempfile::TempDir, Arc<Engine>, Project, Profile, i64) {
        let d = tempfile::tempdir().unwrap();
        let e = Arc::new(Engine::new(d.path().join("home")).unwrap());
        let prof = Profile::default();
        let p = Project::create(&d.path().join("p"), &prof).unwrap();
        let id = p.add_page("source/0001.png", None, (200, 200), "abc", None).unwrap();
        // Pretend every stage has run.
        let mut r = Region::new(RegionKind::BubbleText, [10, 10, 50, 50]);
        r.source_text = "田中が来た".into();
        r.target_text = "Tanaka's here".into();
        let out = |h: String| Output {
            input_hash: h,
            model_id: String::new(),
            status: "ok".into(),
            error: None,
            finished_at: now(),
        };
        p.commit_detection(id, &[r], &out(String::new())).unwrap();
        for s in Stage::ALL {
            let h = e.input_hash(&p, &prof, &p.page(id).unwrap(), s, &e.extra(&p).unwrap()).unwrap();
            p.set_output(id, s, &out(h)).unwrap();
        }
        (d, e, p, prof, id)
    }

    const OK: Status = Status::Ok;
    const OLD: Status = Status::Stale;

    fn status(e: &Engine, p: &Project, prof: &Profile) -> [Status; 5] {
        e.status(p, prof).unwrap()[0].1
    }

    #[test]
    fn edits_mark_only_what_follows_as_stale() {
        let (_d, e, p, prof, id) = setup();
        assert_eq!(status(&e, &p, &prof), [OK; 5]);
        // A corrected OCR line.
        p.edit(id, "x", |v| {
            v[0].source_text = "田中は来ない".into();
            v[0].source_edited = true;
            Ok(())
        })
        .unwrap();
        let s = status(&e, &p, &prof);
        assert_eq!(s, [OK, OK, OLD, OK, OLD]);
        p.undo(false).unwrap();
        assert_eq!(status(&e, &p, &prof), [OK; 5], "undo brings the old results back");
        // A corrected translation.
        p.edit(id, "x", |v| {
            v[0].target_text = "Tanaka has come".into();
            v[0].target_edited = true;
            Ok(())
        })
        .unwrap();
        assert_eq!(status(&e, &p, &prof), [OK, OK, OK, OK, OLD]);
    }

    #[test]
    fn settings_mark_the_right_stages_stale() {
        let (_d, e, p, prof, _) = setup();
        let with = |f: &dyn Fn(&mut Profile)| {
            let mut q = prof.clone();
            f(&mut q);
            status(&e, &p, &q)
        };
        assert_eq!(with(&|q| q.translate.model = "other".into()), [OK, OK, OLD, OK, OLD]);
        assert_eq!(with(&|q| q.typeset.font = "Bangers".into()), [OK, OK, OK, OK, OLD]);
        assert_eq!(with(&|q| q.inpaint.mask_dilate_px = 9), [OK, OK, OK, OLD, OLD]);
        let term = |s: &str| Term { source: s.into(), target: "T".into(), note: String::new() };
        p.set_glossary(&[term("鈴木")]).unwrap();
        assert_eq!(status(&e, &p, &prof), [OK; 5], "a term the page does not use");
        p.set_glossary(&[term("田中")]).unwrap();
        assert_eq!(status(&e, &p, &prof)[2], OLD);
    }
}
