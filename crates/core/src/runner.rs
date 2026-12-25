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
    translate::{PromptStyle, Prompts, Term, Translator},
    vision::{ocr::MangaOcr, paddle::PaddleRec},
    BackendError,
};
use mt_models::Store;
use mt_typeset::Typesetter;
use serde::Serialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::{
    novel::Novel,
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
/// - Inpaint 3: a bubble is plain even if its box takes in outline and art.
/// - Typeset 2: line breaks follow docs/LETTERING.md, sizes follow the original.
/// - Typeset 3: only exclamations or huge lettering get the shout font.
/// - Typeset 4: joined bubbles are shared out, not lettered over each other.
const VERSIONS: [u32; 5] = [2, 2, 1, 3, 4];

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
    /// Only clean and letter, with the text as it is, even where it should be
    /// read or translated again. So an edit always shows at once.
    pub letter_only: bool,
}

/// Progress of a novel's translation.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum NovelEvent {
    Started { total: usize, place: String },
    Progress { done: usize, total: usize, chapter: i64 },
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct NovelSummary {
    /// Paragraphs translated.
    pub done: usize,
    /// Paragraphs the model gave no usable translation for.
    pub missed: usize,
    pub cancelled: bool,
    pub egress: serde_json::Value,
    /// The last error a request met, if any.
    pub error: Option<String>,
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
    pub(crate) busy: tokio::sync::Mutex<()>,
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
        if p.translate.enabled && p.translate.backend == TranslateBackend::LlamaServer {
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

    /// Reads scanned book pages (pictures, folders, PDFs, CBZ/CBR) into a
    /// book with the text reader for the profile's source language. `on` gets
    /// pages read so far and, where it is known up front, how many there are.
    /// Pages already read are kept, so a stopped import picks up again fast.
    pub fn read_scans(
        &self,
        p: &Profile,
        inputs: &[PathBuf],
        on: &mut dyn FnMut(usize, Option<usize>),
        cancel: &CancellationToken,
    ) -> Result<crate::novel::read::Book> {
        use crate::novel::scan::{picture_name, Assembler, Scanner};
        ensure!(
            crate::profile::SOURCE_LANGS.iter().any(|(l, _)| *l == p.source_lang),
            "Scanned pages in `{}` cannot be read yet. Supported: {}.",
            p.source_lang,
            crate::profile::SOURCE_LANGS.iter().map(|(l, _)| *l).collect::<Vec<_>>().join(", ")
        );
        let id = p.ocr_model();
        ensure!(
            self.store.is_installed(&id),
            "Reading scanned pages needs the text reader `{id}`. Download it in Settings → Models."
        );
        let dir = self.store.dir(&id);
        let reader = if dir.join("inference.yml").is_file() {
            stages::Reader::Paddle(PaddleRec::load(&dir, p.ocr.device)?, stages::script(&p.source_lang))
        } else {
            stages::Reader::Manga(MangaOcr::load(&dir, p.ocr.device)?)
        };
        let scanner = Scanner { reader: &reader, model: id, cache: self.home.join("cache").join("scans") };
        let spaced = stages::script(&p.source_lang) == mt_backends::vision::paddle::Script::Spaced;
        let mut asm = Assembler::new(spaced);
        let total = crate::import::count_pages(inputs);
        let mut warnings = Vec::new();
        let mut n = 0;
        on(0, total);
        crate::import::each_page(inputs, self.pdfium().as_deref(), cancel, &mut |name, bytes| {
            n += 1;
            match scanner.page(bytes) {
                Ok(t) => asm.push(n, &t, || (picture_name(n, name), bytes.to_vec())),
                Err(e) => {
                    let short = name.rsplit(['/', '\\']).next().unwrap_or(name);
                    warnings.push(format!("{short} was skipped: {e:#}"));
                }
            }
            on(n, total);
            Ok(())
        })?;
        let mut book = asm.finish();
        ensure!(book.chapters.iter().any(|c| c.blocks.iter().any(|(k, _)| k.is_text())), "No text was found on these pages.");
        book.title = inputs
            .first()
            .and_then(|i| if i.is_dir() { i.file_name() } else { i.file_stem() })
            .map(|s| s.to_string_lossy().into_owned());
        book.warnings = warnings;
        Ok(book)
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
                let style = translation::prompt_style(p, &self.store);
                json!([
                    r, used, book.characters(style), book.prompts.fingerprint(style),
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
                let mut v = json!([made_by(Stage::Inpaint)?, r, p.typeset, p.style.sfx, p.target_lang]);
                if !p.translate.enabled {
                    // Lines without text stay empty instead of showing the original.
                    v.as_array_mut().expect("just made").push(json!("cleaned"));
                }
                v
            }
        };
        Ok(digest(&json!([VERSIONS[stage as usize], v])))
    }

    fn extra(&self, project: &Project) -> Result<Extra> {
        Ok(Extra {
            glossary: project.glossary()?,
            names: serde_json::to_value(project.hashed_characters(false)?)?,
            notes: serde_json::to_value(project.hashed_characters(true)?)?,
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
                        let ready = stage.needs(profile.translate.enabled).iter().all(|n| s[*n as usize] == Status::Ok);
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
        profile.check_readable()?;
        profile.validate()?;
        let mut pages = project.pages()?;
        if let Some(ids) = &opt.pages {
            pages.retain(|p| ids.contains(&p.id));
        }
        ensure!(!pages.is_empty(), "There are no pages to run.");
        let mut forced: HashSet<Stage> = opt.from.into_iter().collect();
        for s in Stage::ALL {
            if s.needs(profile.translate.enabled).iter().any(|n| forced.contains(n)) {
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
        let result = self.stages(&c, last, opt.letter_only, &gate).await;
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

    async fn stages(self: &Arc<Self>, c: &Arc<Ctx>, last: Stage, letter_only: bool, gate: &Arc<NetGate>) -> Result<()> {
        if letter_only {
            self.local(c, Stage::Inpaint).await?;
            return self.local(c, Stage::Typeset).await;
        }
        self.local(c, Stage::Detect).await?;
        if last >= Stage::Ocr {
            self.local(c, Stage::Ocr).await?;
        }
        let translate = c.profile.translate.enabled;
        if translate && last >= Stage::Inpaint && c.profile.translate.remote_host()?.is_some() {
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
            if translate && last >= Stage::Translate {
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
            for n in stage.needs(c.profile.translate.enabled) {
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
        Session::open(profile, &self.store, &self.secrets, &self.home, &project.dir().join("logs"), gate.clone(), cancel, false).await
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

    // ---------------------------------------------------------------- novels

    /// Translates a novel's paragraphs into its shown language: those not
    /// translated yet, or with `redo` every one the user did not type.
    pub async fn translate_novel(
        &self,
        novel: &Novel,
        chapters: Option<Vec<i64>>,
        redo: bool,
        on: &(dyn Fn(NovelEvent) + Send + Sync),
        cancel: CancellationToken,
    ) -> Result<NovelSummary> {
        let _one = self.busy.lock().await;
        let p = novel.profile()?;
        let lang = p.target_lang.clone();
        let all = novel.blocks_in(None, &lang)?;
        let wanted_chapters: Vec<i64> = novel
            .chapters()?
            .into_iter()
            .map(|c| c.id)
            .filter(|id| chapters.as_ref().is_none_or(|v| v.contains(id)))
            .collect();
        // Requests of whole paragraphs, sized to the model's context.
        let cjk = matches!(p.source_lang.split('-').next(), Some("ja" | "zh" | "ko"));
        let budget = (p.translate.context_tokens as usize / if cjk { 6 } else { 3 }).clamp(400, if cjk { 1500 } else { 3000 });
        let mut batches: Vec<Vec<usize>> = Vec::new();
        for ch in &wanted_chapters {
            let mut cur: Vec<usize> = Vec::new();
            let mut size = 0;
            for (k, b) in all.iter().enumerate() {
                if b.chapter_id != *ch || !b.kind.is_text() || b.source.trim().is_empty() {
                    continue;
                }
                if !(b.target.is_empty() || (redo && !b.edited)) {
                    continue;
                }
                let n = b.source.chars().count();
                if !cur.is_empty() && (size + n > budget || cur.len() >= 40) {
                    batches.push(std::mem::take(&mut cur));
                    size = 0;
                }
                cur.push(k);
                size += n;
            }
            if !cur.is_empty() {
                batches.push(cur);
            }
        }
        let total: usize = batches.iter().map(Vec::len).sum();
        let mut summary = NovelSummary::default();
        if total == 0 {
            return Ok(summary);
        }
        ensure!(!cancel.is_cancelled(), "Cancelled");
        let gate = Arc::new(NetGate::for_run(p.local_only));
        let logs = novel.dir().join("logs");
        let mut session = Session::open(&p, &self.store, &self.secrets, &self.home, &logs, gate.clone(), &cancel, false).await?;
        on(NovelEvent::Started { total, place: session.place.clone() });
        let nonempty = |t: &&Term| !t.target.trim().is_empty();
        let glossary: Vec<Term> = novel.glossary()?.iter().filter(nonempty).cloned().collect();
        let characters: Vec<_> = novel.characters()?.into_iter().filter(|c| !c.target_name.trim().is_empty()).collect();
        // Translations so far, for context.
        let mut known: std::collections::HashMap<i64, String> =
            all.iter().filter(|b| !b.target.is_empty()).map(|b| (b.id, b.target.clone())).collect();
        let (mut processed, mut restarted, mut i) = (0, false, 0);
        let result: Result<()> = loop {
            let Some(batch) = batches.get(i) else { break Ok(()) };
            if cancel.is_cancelled() {
                summary.cancelled = true;
                break Ok(());
            }
            let first = batch[0];
            let context: Vec<(String, String)> = all[..first]
                .iter()
                .rev()
                .filter(|b| b.kind.is_text())
                .take(8)
                .filter_map(|b| known.get(&b.id).map(|t| (b.source.clone(), t.clone())))
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            let request = |ks: &[usize]| mt_backends::translate::TranslateRequest {
                source_lang: p.source_lang.clone(),
                target_lang: lang.clone(),
                lines: ks
                    .iter()
                    .map(|&k| mt_backends::translate::Line { id: all[k].id, text: all[k].source.clone(), is_sfx: false })
                    .collect(),
                glossary: glossary.clone(),
                characters: characters.clone(),
                context: context.clone(),
                page_jpegs: Vec::new(),
                keep_honorifics: p.style.honorifics == crate::profile::Honorifics::Keep,
                temperature: p.translate.temperature,
                prose: true,
            };
            let tr = session.translator();
            match tr.translate(&request(batch)).await {
                Ok(mut got) => {
                    // Paragraphs a reply left out are asked once more on their own.
                    let missing: Vec<usize> = batch.iter().copied().filter(|&k| !got.contains_key(&all[k].id)).collect();
                    if !missing.is_empty() && missing.len() < batch.len() && !cancel.is_cancelled() {
                        if let Ok(more) = tr.translate(&request(&missing)).await {
                            got.extend(more);
                        }
                    }
                    let items: Vec<(i64, String)> = got.into_iter().collect();
                    novel.save_translations(&lang, &items)?;
                    summary.done += items.len();
                    summary.missed += batch.len() - items.len();
                    known.extend(items);
                }
                Err(e) => {
                    if cancel.is_cancelled() {
                        summary.cancelled = true;
                        break Ok(());
                    }
                    if matches!(e, BackendError::Connect { .. }) && !restarted && session.crashed() {
                        restarted = true;
                        tracing::warn!("llama-server stopped; restarting it once");
                        if let Err(e) = session.restart().await {
                            break Err(e);
                        }
                        continue;
                    }
                    if e.is_fatal() {
                        break Err(e.into());
                    }
                    summary.missed += batch.len();
                    summary.error = Some(e.to_string());
                }
            }
            processed += batch.len();
            on(NovelEvent::Progress { done: processed, total, chapter: all[first].chapter_id });
            i += 1;
        };
        session.close().await;
        summary.egress = json!(gate.egress());
        result.map(|_| summary)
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
    /// Characters without and with what the story notes say about them.
    names: serde_json::Value,
    notes: serde_json::Value,
    prompts: Prompts,
}

impl Extra {
    /// Only the general prompt mentions gender and who someone is.
    fn characters(&self, style: PromptStyle) -> &serde_json::Value {
        if style == PromptStyle::Json { &self.notes } else { &self.names }
    }
}

#[cfg(test)]
mod tests {
    use mt_backends::translate::Character;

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

    /// The hash 0.1.3 stored for this page. If it changes, every page people
    /// have translated is marked out of date.
    #[test]
    fn pages_translated_by_earlier_versions_stay_current() {
        let (_d, e, p, prof, id) = setup();
        let tanaka = Character { source_name: "田中".into(), target_name: "Tanaka".into(), voice: "gruff".into(), ..Default::default() };
        p.set_characters(&[tanaka]).unwrap();
        let hash = e.input_hash(&p, &prof, &p.page(id).unwrap(), Stage::Translate, &e.extra(&p).unwrap()).unwrap();
        assert_eq!(hash, "b9e97d8780d3e6a737736fce5147db80f39dd701ebd014b4bbac9dc902b73889");
        // The general prompt's hash covers its text too, so only the
        // characters' part of it is compared.
        assert_eq!(
            e.extra(&p).unwrap().characters(PromptStyle::Json).to_string(),
            r#"[{"source_name":"田中","target_name":"Tanaka","voice":"gruff"}]"#
        );
    }

    #[test]
    fn story_notes_mark_pages_stale_only_where_the_prompt_uses_them() {
        use crate::story::{merge, Draft, Notes, StoryProject};
        let (_d, e, p, prof, id) = setup();
        let mut json = prof.clone();
        json.translate.prompt_style = Some(PromptStyle::Json);
        let hash = |prof: &Profile| {
            e.input_hash(&p, prof, &p.page(id).unwrap(), Stage::Translate, &e.extra(&p).unwrap()).unwrap()
        };
        let (plamo_before, json_before) = (hash(&prof), hash(&json));
        // Notes a model drafted, with a new person in them.
        let who = Character { source_name: "田中".into(), target_name: "Tanaka".into(), gender: "man".into(), about: "a cook".into(), ..Default::default() };
        let draft = Draft { summary: "S".into(), characters: vec![who.clone()] };
        let (notes, people) = merge(&Notes::default(), &[], &draft, now());
        p.save_notes(&notes).unwrap();
        p.save_people(&people).unwrap();
        assert_eq!((hash(&prof), hash(&json)), (plamo_before, json_before));
        assert_eq!(p.characters().unwrap()[0].gender, "man");
        // Saving the list untouched changes nothing either.
        p.set_characters(&p.characters().unwrap()).unwrap();
        assert_eq!(status(&e, &p, &prof), [OK; 5]);

        // A name the user typed goes into every prompt; a gender only into
        // the general one.
        p.set_characters(&[Character { source_name: "田中".into(), target_name: "Mr Tanaka".into(), ..Default::default() }]).unwrap();
        assert_eq!(status(&e, &p, &prof)[2], OLD);
        let (plamo, general) = (hash(&prof), hash(&json));
        p.set_characters(&[Character { target_name: "Mr Tanaka".into(), ..who }]).unwrap();
        assert_eq!(hash(&prof), plamo);
        assert_ne!(hash(&json), general);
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

    /// Two joined bubbles, lettered without any model.
    /// With translation off, a page is finished once it is cleaned: bubbles
    /// stay empty, and only lines typed by hand are lettered.
    #[tokio::test(flavor = "multi_thread")]
    async fn pages_can_be_cleaned_without_a_translation() {
        let d = tempfile::tempdir().unwrap();
        let e = Arc::new(Engine::new(d.path().join("home")).unwrap());
        let mut prof = Profile::default();
        assert!(!prof.to_toml().contains("enabled"), "older versions still read ordinary profiles");
        assert!(e.missing(&prof).unwrap().contains(&prof.translate.model));
        prof.translate.enabled = false;
        assert!(!Profile::parse(&prof.to_toml()).unwrap().translate.enabled);
        assert!(!e.missing(&prof).unwrap().iter().any(|m| *m == prof.translate.model || m.starts_with("llama")));

        let p = Arc::new(Project::create(&d.path().join("p"), &prof).unwrap());
        // A white page with two black bars for text.
        let (w, h) = (400u32, 600u32);
        let (mut img, mut mask) = (image::RgbImage::from_pixel(w, h, image::Rgb([255; 3])), image::GrayImage::new(w, h));
        for (x0, y0) in [(80, 100), (80, 400)] {
            for (x, y) in (x0..x0 + 40).flat_map(|x| (y0..y0 + 60).map(move |y| (x, y))) {
                img.put_pixel(x, y, image::Rgb([0; 3]));
                mask.put_pixel(x, y, image::Luma([255]));
            }
        }
        img.save(p.dir().join("source/0001.png")).unwrap();
        mask.save(p.dir().join("masks/0001.png")).unwrap();
        let id = p.add_page("source/0001.png", None, (w, h), "x", None).unwrap();
        let line = |bbox| Region { source_text: "いらないわ".into(), ..Region::new(RegionKind::FreeText, bbox) };
        let page = p.page(id).unwrap();
        let out = |stage| Output {
            input_hash: e.input_hash(&p, &prof, &page, stage, &e.extra(&p).unwrap()).unwrap(),
            model_id: "m".into(), status: "ok".into(), error: None, finished_at: now(),
        };
        p.commit_detection(id, &[line([70, 90, 60, 80]), line([70, 390, 60, 80])], &out(Stage::Detect)).unwrap();
        p.set_output(id, Stage::Ocr, &out(Stage::Ocr)).unwrap();
        let run = || async {
            let s = e.run(p.clone(), RunOptions::default(), CancellationToken::new(), Arc::new(|_| {})).await.unwrap();
            assert!(s.failed.is_empty(), "{:?}", s.failed);
            (s.done, image::open(p.dir().join("output/0001.png")).unwrap().into_luma8())
        };
        let dark = |i: &image::GrayImage, y: std::ops::Range<u32>| i.enumerate_pixels().filter(|(_, py, q)| y.contains(py) && q[0] < 128).count();

        let (done, clean) = run().await;
        assert_eq!((done, dark(&clean, 0..h)), (2, 0), "cleaned, and the original is not put back");
        let s = e.status(&p, &prof).unwrap()[0].1;
        assert_eq!(s, [Status::Ok, Status::Ok, Status::None, Status::Ok, Status::Ok]);
        assert!(p.regions(id).unwrap().iter().all(|r| r.issues(&prof).is_empty()));
        assert_eq!(run().await.0, 0, "nothing left to do");

        // A line typed by hand is lettered; the other stays empty.
        p.edit(id, "x", |v| {
            v[0].target_text = "My own words".into();
            Ok(())
        })
        .unwrap();
        let (_, typed) = run().await;
        assert!(dark(&typed, 0..300) > 0 && dark(&typed, 300..h) == 0);

        // Turned on again, the page is waiting for its translation.
        let mut on = prof.clone();
        on.translate.enabled = true;
        assert_eq!(e.status(&p, &on).unwrap()[0].1[4], Status::Stale);
    }

    #[tokio::test]
    async fn edits_are_lettered_at_once_and_joined_bubbles_shared_out() {
        let d = tempfile::tempdir().unwrap();
        let e = Arc::new(Engine::new(d.path().join("home")).unwrap());
        let p = Arc::new(Project::create(&d.path().join("p"), &Profile::default()).unwrap());
        let (w, h) = (700u32, 1000u32);
        let mut img = image::RgbImage::from_pixel(w, h, image::Rgb([110; 3]));
        let oval = |x: u32, y: u32, c: (f32, f32), r: f32| {
            ((x as f32 - c.0) / (90.0 + r)).powi(2) + ((y as f32 - c.1) / (120.0 + r)).powi(2) < 1.0
        };
        let (a, b) = ((300.0, 400.0), (420.0, 370.0));
        for (x, y, px) in img.enumerate_pixels_mut() {
            if oval(x, y, a, 0.0) || oval(x, y, b, 0.0) {
                *px = image::Rgb([255; 3]);
            } else if oval(x, y, a, 3.0) || oval(x, y, b, 3.0) {
                *px = image::Rgb([0; 3]);
            }
        }
        img.save(p.dir().join("source/0001.png")).unwrap();
        image::GrayImage::new(w, h).save(p.dir().join("masks/0001.png")).unwrap();
        let id = p.add_page("source/0001.png", None, (w, h), "x", None).unwrap();
        let line = |bbox, bubble, text: &str| Region {
            bubble: Some(bubble),
            source_text: "いらないわ".into(),
            target_text: text.into(),
            ..Region::new(RegionKind::BubbleText, bbox)
        };
        let out = |hash: &str| Output {
            input_hash: hash.into(), model_id: "m".into(), status: "ok".into(), error: None, finished_at: now(),
        };
        let regions = [
            line([265, 330, 70, 140], [210, 280, 180, 240], "Put away the food, I have no appetite."),
            line([400, 300, 50, 140], [330, 250, 180, 240], "I don't need it."),
        ];
        p.commit_detection(id, &regions, &out("d")).unwrap();
        p.set_output(id, Stage::Ocr, &out("o")).unwrap();
        p.set_output(id, Stage::Translate, &out("t")).unwrap();
        let letter = || async {
            let opt = RunOptions { letter_only: true, ..Default::default() };
            let s = e.run(p.clone(), opt, CancellationToken::new(), Arc::new(|_| {})).await.unwrap();
            assert!(s.failed.is_empty(), "{:?}", s.failed);
            p.regions(id).unwrap()
        };
        let auto = letter().await;
        let (f, g) = (auto[0].frame.unwrap(), auto[1].frame.unwrap());
        assert!(f[0] + f[2] <= g[0], "side by side: {f:?} {g:?}");
        assert!(auto.iter().all(|r| r.review.is_none()));

        // The box to read is moved, so the text is out of date; a new size
        // must show all the same.
        p.edit(id, "x", |v| {
            v[1].bbox[0] += 4;
            v[1].style.size_pt = Some(8.0);
            Ok(())
        })
        .unwrap();
        let small = letter().await;
        assert!(small[1].frame.unwrap()[3] < g[3], "{:?} is smaller than {g:?}", small[1].frame);
        assert_eq!(small[1].target_text, "I don't need it.");
        assert_eq!(p.output(id, Stage::Ocr).unwrap().unwrap().input_hash, "o", "nothing is read again");

        // Moved by the user: the lettering is there, at its size, and stays.
        let place = [30, 700, g[2], g[3]];
        p.edit(id, "x", |v| {
            v[1].style.size_pt = None;
            v[1].style.place = Some(place);
            Ok(())
        })
        .unwrap();
        for _ in 0..2 {
            let moved = letter().await;
            assert_eq!((moved[1].frame, moved[1].review.clone()), (Some(place), None));
        }
        let page = image::open(p.dir().join("output/0001.png")).unwrap().into_luma8();
        // White on the grey page, black in the bubble.
        let ink = |b: [i32; 4], paper: u8| {
            (b[1]..b[1] + b[3]).flat_map(|y| (b[0]..b[0] + b[2]).map(move |x| (x, y)))
                .filter(|&(x, y)| page.get_pixel(x as u32, y as u32)[0].abs_diff(paper) > 60)
                .count()
        };
        assert!(ink(place, 110) > 100 && ink(g, 255) == 0, "{} {}", ink(place, 110), ink(g, 255));
    }

    /// A chat server that "translates" by prefixing, and leaves out the first
    /// paragraph of the first request.
    fn fake_server() -> (String, crate::testing::Seen) {
        let first = Mutex::new(true);
        crate::testing::chat_server(move |v| {
            assert!(crate::testing::system(v).contains("novels"), "the prose prompt is used");
            let user = crate::testing::user(v);
            let list = &user[user.find("Paragraphs to translate:").unwrap()..];
            let regions: Vec<serde_json::Value> = serde_json::from_str(&list[list.find('[').unwrap()..]).unwrap();
            let skip = std::mem::take(&mut *first.lock().unwrap());
            let out: serde_json::Map<String, serde_json::Value> = regions
                .iter()
                .skip(usize::from(skip))
                .map(|r| (r["id"].as_str().unwrap().to_string(), format!("EN {}", r["text"].as_str().unwrap().chars().count()).into()))
                .collect();
            serde_json::Value::Object(out).to_string()
        })
    }

    #[tokio::test]
    async fn novels_are_translated_with_missing_paragraphs_asked_again() {
        use crate::novel::{read, Kind};
        let d = tempfile::tempdir().unwrap();
        let e = Engine::new(d.path().join("home")).unwrap();
        let (url, seen) = fake_server();
        let mut prof = Profile::default();
        prof.translate.backend = TranslateBackend::OpenaiCompat;
        prof.translate.base_url = Some(url);
        prof.translate.model = "test".into();
        let n = Novel::create(&d.path().join("n"), &prof, "").unwrap();
        n.add(read::Book {
            chapters: vec![read::Chapter {
                title: "一".into(),
                blocks: vec![(Kind::H, "第一章".into()), (Kind::P, "朝だ。".into()), (Kind::Img, "x".into()), (Kind::P, "夜だ。".into())],
            }],
            ..Default::default()
        })
        .unwrap();
        let events = Mutex::new(Vec::new());
        let s = e
            .translate_novel(&n, None, false, &|ev| events.lock().unwrap().push(format!("{ev:?}")), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!((s.done, s.missed, s.cancelled), (3, 0, false));
        assert_eq!(seen.lock().unwrap().len(), 2, "one request, and one for the paragraph it left out");
        let b = n.blocks_in(None, "en").unwrap();
        assert_eq!(b.iter().map(|b| b.target.as_str()).collect::<Vec<_>>(), ["EN 3", "EN 3", "", "EN 3"]);
        assert!(events.lock().unwrap().iter().any(|e| e.contains("Progress")));
        // Nothing left to do.
        let s = e.translate_novel(&n, None, false, &|_| {}, CancellationToken::new()).await.unwrap();
        assert_eq!(s.done, 0);
    }
}
