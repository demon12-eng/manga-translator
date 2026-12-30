//! The desktop app: commands that connect the React front end to `mt-core`.

use std::{
    borrow::Cow,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use base64::Engine as _;
use mt_core::{
    export::{self, Format},
    import,
    novel::{self, Novel},
    runner::{NovelEvent, NovelSummary, Status},
    story::{Notes, StoryEvent, StoryOptions, StoryProject, StoryState, StorySummary, Suggestion},
    Character, Engine, Event, Profile, ProfileStore, Project, Region, RunOptions, Stage, Term,
};
use mt_models::{home_dir, Kind};
use serde::{Deserialize, Serialize};
use tauri::{
    http::{header, Request, Response, StatusCode},
    AppHandle, Emitter, Manager, State,
};
use tokio_util::sync::CancellationToken;

type Res<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn chain(e: anyhow::Error) -> String {
    format!("{e:#}")
}

struct App {
    engine: Arc<Engine>,
    project: Mutex<Option<Arc<Project>>>,
    /// The open novel; at most one of a comic or a novel is open.
    novel: Mutex<Option<Arc<Novel>>>,
    /// The job that Cancel stops: a run, import, download or request.
    cancel: Mutex<Option<CancellationToken>>,
}

impl App {
    fn project(&self) -> Res<Arc<Project>> {
        self.project.lock().unwrap().clone().ok_or_else(|| "No project is open.".into())
    }

    fn novel(&self) -> Option<Arc<Novel>> {
        self.novel.lock().unwrap().clone()
    }

    fn start_job(&self) -> Res<CancellationToken> {
        let mut c = self.cancel.lock().unwrap();
        if c.as_ref().is_some_and(|t| !t.is_cancelled()) {
            return Err("Another job is still running. Wait for it or cancel it.".into());
        }
        let t = CancellationToken::new();
        *c = Some(t.clone());
        Ok(t)
    }

    fn end_job(&self, _t: &CancellationToken) {
        // Only one job can hold the slot, so the finishing one owns it.
        *self.cancel.lock().unwrap() = None;
    }

    fn profiles(&self) -> ProfileStore {
        ProfileStore::new(&self.engine.home)
    }
}

/// Clears the job slot even if the job fails or panics.
struct Job<'a>(&'a App, CancellationToken);

impl Drop for Job<'_> {
    fn drop(&mut self) {
        self.0.end_job(&self.1);
    }
}

fn job(app: &App) -> Res<Job<'_>> {
    Ok(Job(app, app.start_job()?))
}

// ---------------------------------------------------------------- projects

#[derive(Serialize)]
struct ProjectInfo {
    dir: String,
    name: String,
    profile: Profile,
    /// "comic" or "novel".
    kind: &'static str,
}

#[derive(Serialize, Deserialize, Clone)]
struct Recent {
    dir: String,
    name: String,
    #[serde(default)]
    kind: String,
}

fn recent_file(home: &Path) -> PathBuf {
    home.join("recent.json")
}

fn remember(home: &Path, dir: &Path, name: String, kind: &str) {
    let f = recent_file(home);
    let mut v: Vec<Recent> =
        std::fs::read_to_string(&f).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    let dir = dir.to_string_lossy().into_owned();
    v.retain(|r| r.dir != dir);
    v.insert(0, Recent { dir, name, kind: kind.into() });
    v.truncate(20);
    let _ = std::fs::write(f, serde_json::to_string_pretty(&v).unwrap_or_default());
}

#[tauri::command]
fn recent(app: State<App>) -> Vec<Recent> {
    let v: Vec<Recent> = std::fs::read_to_string(recent_file(&app.engine.home))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    v.into_iter()
        .filter(|r| Path::new(&r.dir).join("project.db").is_file() || Novel::is_novel(Path::new(&r.dir)))
        .map(|mut r| {
            r.kind = if Novel::is_novel(Path::new(&r.dir)) { "novel".into() } else { "comic".into() };
            r
        })
        .collect()
}

/// Takes one project off the recent list (`Some(dir)`), or empties it (`None`).
/// Only the list changes: the project folders are left alone.
fn forget(home: &Path, dir: Option<&str>) -> std::io::Result<()> {
    let f = recent_file(home);
    match dir {
        None => match std::fs::remove_file(&f) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
        Some(dir) => {
            let mut v: Vec<Recent> =
                std::fs::read_to_string(&f).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
            v.retain(|r| r.dir != dir);
            std::fs::write(f, serde_json::to_string_pretty(&v).unwrap_or_default())
        }
    }
}

#[tauri::command]
fn forget_recent(app: State<App>, dir: String) -> Res<()> {
    forget(&app.engine.home, Some(&dir)).map_err(|e| e.to_string())
}

#[tauri::command]
fn clear_recent(app: State<App>) -> Res<()> {
    forget(&app.engine.home, None).map_err(|e| e.to_string())
}

/// Choices that hold for the whole app, in `settings.json` beside the recent list.
#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(default)]
struct AppSettings {
    story_check: StoryChoice,
}

/// Whether a finished translation is followed by the story check.
#[derive(Serialize, Deserialize, Clone, Copy, Default, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
enum StoryChoice {
    #[default]
    Ask,
    Always,
    Never,
}

fn settings_file(home: &Path) -> PathBuf {
    home.join("settings.json")
}

fn load_settings(home: &Path) -> AppSettings {
    std::fs::read_to_string(settings_file(home)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

#[tauri::command]
fn app_settings(app: State<App>) -> AppSettings {
    load_settings(&app.engine.home)
}

#[tauri::command]
fn set_app_settings(app: State<App>, settings: AppSettings) -> Res<()> {
    std::fs::write(settings_file(&app.engine.home), serde_json::to_string_pretty(&settings).map_err(err)?).map_err(err)
}

fn info(p: &Project) -> Res<ProjectInfo> {
    Ok(ProjectInfo {
        dir: p.dir().to_string_lossy().into(),
        name: p.name(),
        profile: p.profile().map_err(chain)?,
        kind: "comic",
    })
}

fn novel_info(n: &Novel) -> Res<ProjectInfo> {
    Ok(ProjectInfo {
        dir: n.dir().to_string_lossy().into(),
        name: n.title().map_err(chain)?,
        profile: n.profile().map_err(chain)?,
        kind: "novel",
    })
}

fn set_open(app: &App, p: Project) -> Res<ProjectInfo> {
    remember(&app.engine.home, p.dir(), p.name(), "comic");
    let i = info(&p)?;
    *app.novel.lock().unwrap() = None;
    *app.project.lock().unwrap() = Some(Arc::new(p));
    Ok(i)
}

fn set_open_novel(app: &App, n: Novel) -> Res<ProjectInfo> {
    let i = novel_info(&n)?;
    remember(&app.engine.home, n.dir(), i.name.clone(), "novel");
    *app.project.lock().unwrap() = None;
    *app.novel.lock().unwrap() = Some(Arc::new(n));
    Ok(i)
}

#[tauri::command]
fn open_project(app: State<App>, dir: String) -> Res<ProjectInfo> {
    let d = Path::new(&dir);
    if Novel::is_novel(d) {
        return set_open_novel(&app, Novel::open(d).map_err(chain)?);
    }
    set_open(&app, Project::open(d).map_err(chain)?)
}

#[tauri::command]
fn close_project(app: State<App>) {
    *app.project.lock().unwrap() = None;
    *app.novel.lock().unwrap() = None;
}

#[tauri::command]
async fn create_project(
    handle: AppHandle,
    app: State<'_, App>,
    inputs: Vec<String>,
    dir: String,
    profile: String,
    source: Option<String>,
    target: Option<String>,
    translate: Option<bool>,
) -> Res<ProjectInfo> {
    let mut profile = app.profiles().find(&profile).map_err(chain)?;
    if let Some(t) = translate {
        profile.translate.enabled = t;
    }
    if let Some(s) = source.filter(|s| *s != profile.source_lang) {
        // Japanese manga and Traditional Chinese comics read right to left;
        // the others mostly left to right.
        profile.reading_order = match s.as_str() {
            "ja" | "zh-hant" => mt_core::profile::ReadingOrder::RightToLeft,
            _ => mt_core::profile::ReadingOrder::LeftToRight,
        };
        profile.source_lang = s;
    }
    if let Some(t) = target {
        profile.target_lang = t;
    }
    profile.validate().map_err(chain)?;
    profile.check_readable().map_err(chain)?;
    let dir = PathBuf::from(dir);
    if dir.exists() && dir.read_dir().map_err(err)?.next().is_some() {
        return Err(format!("{} is not empty. Choose a new folder name.", dir.display()));
    }
    let j = job(&app)?;
    let cancel = j.1.clone();
    let pdfium = app.engine.pdfium();
    let inputs: Vec<PathBuf> = inputs.into_iter().map(PathBuf::from).collect();
    let d = dir.clone();
    let (p, report) = tauri::async_runtime::spawn_blocking(move || {
        let p = Project::create(&d, &profile)?;
        let r = import::import(&p, &inputs, pdfium.as_deref(), &cancel, &mut |n| {
            let _ = handle.emit("import", n);
        });
        match r {
            Ok(r) => Ok((p, r)),
            Err(e) => {
                drop(p);
                // Only the folder just made for this project is removed.
                let _ = std::fs::remove_dir_all(&d);
                Err(e)
            }
        }
    })
    .await
    .map_err(err)?
    .map_err(chain)?;
    drop(j);
    let _ = report;
    set_open(&app, p)
}

#[tauri::command]
async fn add_pages(handle: AppHandle, app: State<'_, App>, inputs: Vec<String>) -> Res<import::Report> {
    let p = app.project()?;
    let j = job(&app)?;
    let cancel = j.1.clone();
    let pdfium = app.engine.pdfium();
    let inputs: Vec<PathBuf> = inputs.into_iter().map(PathBuf::from).collect();
    tauri::async_runtime::spawn_blocking(move || {
        import::import(&p, &inputs, pdfium.as_deref(), &cancel, &mut |n| {
            let _ = handle.emit("import", n);
        })
    })
    .await
    .map_err(err)?
    .map_err(chain)
}

#[derive(Serialize)]
struct PageInfo {
    id: i64,
    seq: i64,
    width: u32,
    height: u32,
    strip: Option<i64>,
    mask_edited: bool,
    status: [Status; 5],
    errors: Vec<Option<String>>,
    /// Changes whenever a stage writes a new picture, to refresh the canvas.
    version: String,
    /// Path of the page picture, relative to the project.
    image: String,
    issues: usize,
    /// The folder or file the page was imported from.
    chapter: Option<String>,
}

#[tauri::command]
fn pages(app: State<App>) -> Res<Vec<PageInfo>> {
    let p = app.project()?;
    let prof = p.profile().map_err(chain)?;
    let status = app.engine.status(&p, &prof).map_err(chain)?;
    let mut out = Vec::new();
    for (pg, (_, s)) in p.pages().map_err(chain)?.into_iter().zip(status) {
        let mut version = prof.target_lang.clone();
        let mut errors = Vec::new();
        for st in Stage::ALL {
            let o = p.output(pg.id, st).map_err(chain)?;
            if let Some(o) = &o {
                version.push_str(&o.finished_at);
            }
            errors.push(o.and_then(|o| o.error));
        }
        let issues = if s[4] == Status::None {
            0
        } else {
            p.regions(pg.id).map_err(chain)?.iter().map(|r| r.issues(&prof).len()).sum()
        };
        out.push(PageInfo {
            id: pg.id,
            seq: pg.seq,
            width: pg.width,
            height: pg.height,
            strip: pg.strip,
            mask_edited: pg.mask_edited,
            status: s,
            errors,
            version: mt_core::util::sha256(version.as_bytes())[..12].to_string(),
            image: pg.prepared_path.clone().unwrap_or(pg.source_path.clone()).replace('\\', "/"),
            issues,
            chapter: pg.chapter.clone(),
        });
    }
    Ok(out)
}

#[derive(Serialize)]
struct RegionView {
    #[serde(flatten)]
    region: Region,
    issues: Vec<String>,
}

#[tauri::command]
fn regions(app: State<App>, page: i64) -> Res<Vec<RegionView>> {
    let p = app.project()?;
    let prof = p.profile().map_err(chain)?;
    Ok(p.regions(page)
        .map_err(chain)?
        .into_iter()
        .map(|r| RegionView { issues: r.issues(&prof), region: r })
        .collect())
}

/// Replaces a page's regions with the edited list, marking what the user changed.
#[tauri::command]
fn edit_regions(app: State<App>, page: i64, label: String, regions: Vec<Region>) -> Res<()> {
    let p = app.project()?;
    p.edit(page, &label, move |v| {
        let old = std::mem::take(v);
        for (i, mut r) in regions.into_iter().enumerate() {
            match old.iter().position(|o| o.id == r.id && r.id > 0) {
                Some(k) => {
                    let o = &old[k];
                    r.edited |= o.bbox != r.bbox || o.kind != r.kind || k != i;
                    r.source_edited |= o.source_text != r.source_text;
                    r.target_edited |= o.target_text != r.target_text;
                    // Bookkeeping the front end does not own.
                    r.ocr_conf = if r.source_edited { None } else { o.ocr_conf };
                    r.bubble = o.bubble;
                    r.frame = o.frame;
                }
                None => {
                    r.id = 0;
                    r.edited = true;
                    r.source_edited = !r.source_text.is_empty();
                    r.target_edited = !r.target_text.is_empty();
                }
            }
            r.page_id = page;
            v.push(r);
        }
        Ok(())
    })
    .map_err(chain)
}

#[tauri::command]
fn set_mask(app: State<App>, page: i64, png: String) -> Res<()> {
    let b64 = png.split_once(',').map_or(png.as_str(), |(_, b)| b);
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64).map_err(err)?;
    app.project()?.edit_mask(page, &bytes).map_err(chain)
}

#[derive(Serialize)]
struct UndoState {
    undo: Option<String>,
    redo: Option<String>,
}

#[tauri::command]
fn undo(app: State<App>, redo: bool) -> Res<Option<(i64, String)>> {
    app.project()?.undo(redo).map_err(chain)
}

#[tauri::command]
fn undo_state(app: State<App>) -> Res<UndoState> {
    let (undo, redo) = app.project()?.undo_state().map_err(chain)?;
    Ok(UndoState { undo, redo })
}

// --------------------------------------------------------------------- runs

#[derive(Deserialize)]
struct RunRequest {
    pages: Option<Vec<i64>>,
    from: Option<Stage>,
    until: Option<Stage>,
    #[serde(default)]
    letter_only: bool,
}

#[tauri::command]
async fn run_pipeline(handle: AppHandle, app: State<'_, App>, req: RunRequest) -> Res<mt_core::runner::Summary> {
    let p = app.project()?;
    let j = job(&app)?;
    let h = handle.clone();
    let on = Arc::new(move |e: Event| {
        let _ = h.emit("run", &e);
    });
    let opt = RunOptions { pages: req.pages, from: req.from, until: req.until, letter_only: req.letter_only };
    app.engine.run(p, opt, j.1.clone(), on).await.map_err(chain)
}

#[tauri::command]
fn cancel(app: State<App>) {
    if let Some(t) = app.cancel.lock().unwrap().as_ref() {
        t.cancel();
    }
}

#[tauri::command]
async fn retranslate(app: State<'_, App>, page: i64, region: i64) -> Res<String> {
    let p = app.project()?;
    let j = job(&app)?;
    app.engine.retranslate(&p, page, region, j.1.clone()).await.map_err(chain)
}

/// What the run bar shows for each stage before a run.
#[derive(Serialize)]
struct Plan {
    /// "This computer" or the host text is sent to.
    translate: String,
    sends_images: bool,
    missing: Vec<String>,
}

#[tauri::command]
fn plan(app: State<App>, profile: Profile) -> Res<Plan> {
    let host = if profile.translate.enabled { profile.translate.remote_host().map_err(chain)? } else { None };
    Ok(Plan {
        sends_images: host.is_some() && profile.translate.include_page_image,
        translate: host.unwrap_or_else(|| "This computer".into()),
        missing: app.engine.missing(&profile).map_err(chain)?,
    })
}

#[tauri::command]
fn set_project_profile(app: State<App>, profile: Profile) -> Res<()> {
    if let Some(n) = app.novel() {
        return n.set_profile(&profile).map_err(chain);
    }
    app.project()?.set_profile(&profile).map_err(chain)
}

// --------------------------------------------------------------- novels

/// Reads books into a new novel project. A folder made for it is removed
/// again if a book cannot be read.
#[tauri::command]
async fn create_novel(
    handle: AppHandle,
    app: State<'_, App>,
    inputs: Vec<String>,
    dir: String,
    profile: String,
    source: Option<String>,
    target: Option<String>,
) -> Res<(ProjectInfo, Vec<String>)> {
    let mut profile = app.profiles().find(&profile).map_err(chain)?;
    if let Some(s) = source {
        profile.source_lang = s;
    }
    if let Some(t) = target {
        profile.target_lang = t;
    }
    profile.validate().map_err(chain)?;
    let dir = PathBuf::from(dir);
    if dir.exists() && dir.read_dir().map_err(err)?.next().is_some() {
        return Err(format!("{} is not empty. Choose a new folder name.", dir.display()));
    }
    let j = job(&app)?;
    let d = dir.clone();
    let (engine, cancel) = (app.engine.clone(), j.1.clone());
    let (n, warnings) = tauri::async_runtime::spawn_blocking(move || {
        let books = read_books(&engine, &profile, &inputs, &handle, &cancel)?;
        let n = Novel::create(&d, &profile, "")?;
        let mut warnings = Vec::new();
        let r = books.into_iter().try_for_each(|mut b| {
            warnings.append(&mut b.warnings);
            n.add(b).map(|_| ())
        });
        match r {
            Ok(()) => Ok((n, warnings)),
            Err(e) => {
                drop(n);
                let _ = std::fs::remove_dir_all(&d);
                Err(e)
            }
        }
    })
    .await
    .map_err(err)?
    .map_err(chain)?;
    drop(j);
    Ok((set_open_novel(&app, n)?, warnings))
}

/// Reads novel inputs in order: books as they are, and scanned pages
/// (pictures, folders, PDFs, CBZ/CBR, picture-only EPUBs) with the text reader.
fn read_books(
    engine: &Engine,
    profile: &Profile,
    inputs: &[String],
    handle: &AppHandle,
    cancel: &CancellationToken,
) -> anyhow::Result<Vec<novel::read::Book>> {
    let mut books = Vec::new();
    let mut scans: Vec<PathBuf> = Vec::new();
    let read_scans = |scans: &mut Vec<PathBuf>, books: &mut Vec<novel::read::Book>| -> anyhow::Result<()> {
        if !scans.is_empty() {
            let b = engine.read_scans(profile, scans, &mut |done, total| {
                let _ = handle.emit("scan", (done, total));
            }, cancel)?;
            books.push(b);
            scans.clear();
        }
        Ok(())
    };
    for i in inputs {
        let p = PathBuf::from(i);
        if novel::read::is_book(&p) {
            match novel::read::read(&p) {
                Ok(b) => {
                    read_scans(&mut scans, &mut books)?;
                    books.push(b);
                }
                // An EPUB of page pictures is read like scans.
                Err(_) if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("epub")) => scans.push(p),
                Err(e) => return Err(e),
            }
        } else if import::is_supported(&p) {
            scans.push(p);
        } else {
            anyhow::bail!("{} is not a book or page this app reads.", p.display());
        }
    }
    read_scans(&mut scans, &mut books)?;
    Ok(books)
}

fn novel_open(app: &App) -> Res<Arc<Novel>> {
    app.novel().ok_or_else(|| "No novel is open.".into())
}

#[tauri::command]
async fn novel_add(handle: AppHandle, app: State<'_, App>, inputs: Vec<String>) -> Res<(usize, Vec<String>)> {
    let n = novel_open(&app)?;
    let j = job(&app)?;
    let (engine, cancel) = (app.engine.clone(), j.1.clone());
    tauri::async_runtime::spawn_blocking(move || {
        let (mut chapters, mut warnings) = (0, Vec::new());
        let profile = n.profile()?;
        for mut b in read_books(&engine, &profile, &inputs, &handle, &cancel)? {
            warnings.append(&mut b.warnings);
            chapters += n.add(b)?;
        }
        Ok((chapters, warnings))
    })
    .await
    .map_err(err)?
    .map_err(chain)
}

#[tauri::command]
fn novel_chapters(app: State<App>) -> Res<Vec<novel::Chapter>> {
    novel_open(&app)?.chapters().map_err(chain)
}

#[tauri::command]
fn novel_blocks(app: State<App>, chapter: i64) -> Res<Vec<novel::Block>> {
    novel_open(&app)?.blocks(chapter).map_err(chain)
}

#[tauri::command]
fn novel_set_target(app: State<App>, block: i64, text: String) -> Res<()> {
    novel_open(&app)?.set_target(block, &text).map_err(chain)
}

#[tauri::command]
async fn novel_translate(
    handle: AppHandle,
    app: State<'_, App>,
    chapters: Option<Vec<i64>>,
    redo: bool,
) -> Res<NovelSummary> {
    let n = novel_open(&app)?;
    let j = job(&app)?;
    let on = move |e: NovelEvent| {
        let _ = handle.emit("novel", e);
    };
    app.engine.translate_novel(&n, chapters, redo, &on, j.1.clone()).await.map_err(chain)
}

/// Exports each listed language; with several, files get the language
/// code before their extension.
#[tauri::command]
fn novel_export(
    app: State<App>,
    format: novel::write::Format,
    dest: String,
    langs: Vec<String>,
    bilingual: bool,
) -> Res<Vec<(String, novel::write::Report)>> {
    let n = novel_open(&app)?;
    let dest = PathBuf::from(dest);
    let mut out = Vec::new();
    for l in &langs {
        let path = if langs.len() == 1 {
            dest.clone()
        } else {
            let stem = dest.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "book".into());
            dest.with_file_name(format!("{stem}.{l}.{}", format.extension()))
        };
        out.push((l.clone(), novel::write::export(&n, format, &path, l, bilingual).map_err(chain)?));
    }
    Ok(out)
}

// ------------------------------------------------------------ languages

#[tauri::command]
fn languages(app: State<App>) -> Res<Vec<String>> {
    if let Some(n) = app.novel() {
        return n.languages().map_err(chain);
    }
    app.project()?.languages().map_err(chain)
}

/// Opens another target language. Its translations and lettered pages come
/// back as they were left; a new one starts from the cleaned pages.
#[tauri::command]
fn switch_language(app: State<App>, lang: String) -> Res<ProjectInfo> {
    if let Some(n) = app.novel() {
        let _j = job(&app).map_err(|_| "Wait for the translation to finish, or stop it, before switching language.".to_string())?;
        n.switch_language(&lang).map_err(chain)?;
        return novel_info(&n);
    }
    let p = app.project()?;
    let _j = job(&app).map_err(|_| "Wait for the current run to finish, or stop it, before switching language.".to_string())?;
    p.switch_language(&lang).map_err(chain)?;
    info(&p)
}

/// Exports every listed language: files get the language code before their
/// extension, folders get one folder per language.
#[tauri::command]
fn export_languages(
    app: State<App>,
    format: Format,
    dest: String,
    langs: Vec<String>,
    options: Option<export::Options>,
) -> Res<Vec<(String, export::Report)>> {
    let opts = options.unwrap_or_default();
    let p = app.project()?;
    let _j = job(&app)?;
    let start = p.profile().map_err(chain)?.target_lang;
    let mut dest = PathBuf::from(dest);
    if opts.by_chapter {
        dest.push(export::own_folder(&p, &opts).map_err(chain)?);
    }
    let mut out = Vec::new();
    let r = (|| -> anyhow::Result<()> {
        for l in &langs {
            p.switch_language(l)?;
            let path = if format.is_folder() || opts.by_chapter {
                dest.join(l)
            } else {
                let stem = dest.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "export".into());
                let ext = dest.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
                dest.with_file_name(format!("{stem}.{l}{ext}"))
            };
            out.push((l.clone(), export::export_with(&p, format, &path, &opts, &mut |_| {})?));
        }
        Ok(())
    })();
    let back = p.switch_language(&start);
    r.map_err(chain)?;
    back.map_err(chain)?;
    Ok(out)
}

#[tauri::command]
fn remove_language(app: State<App>, lang: String) -> Res<()> {
    if let Some(n) = app.novel() {
        return n.remove_language(&lang).map_err(chain);
    }
    app.project()?.remove_language(&lang).map_err(chain)
}

/// Notes the chapters of pages imported by an older version, by finding their
/// pictures in the folders or files they came from.
#[tauri::command]
async fn find_chapters(app: State<'_, App>, inputs: Vec<String>) -> Res<usize> {
    let p = app.project()?;
    let j = job(&app)?;
    let (cancel, pdfium) = (j.1.clone(), app.engine.pdfium());
    let inputs: Vec<PathBuf> = inputs.into_iter().map(PathBuf::from).collect();
    tauri::async_runtime::spawn_blocking(move || {
        import::find_chapters(&p, &inputs, pdfium.as_deref(), &cancel, &mut |_| {})
    })
    .await
    .map_err(err)?
    .map_err(chain)
}

#[tauri::command]
fn export_project(app: State<App>, format: Format, dest: String, options: Option<export::Options>) -> Res<export::Report> {
    let p = app.project()?;
    let opts = options.unwrap_or_default();
    let mut dest = PathBuf::from(dest);
    if opts.by_chapter {
        dest.push(export::own_folder(&p, &opts).map_err(chain)?);
    }
    export::export_with(&p, format, &dest, &opts, &mut |_| {}).map_err(chain)
}

// ------------------------------------------------- glossary and characters

#[tauri::command]
fn glossary(app: State<App>) -> Res<Vec<Term>> {
    if let Some(n) = app.novel() {
        return n.glossary().map_err(chain);
    }
    app.project()?.glossary().map_err(chain)
}

#[tauri::command]
fn set_glossary(app: State<App>, terms: Vec<Term>) -> Res<()> {
    if let Some(n) = app.novel() {
        return n.set_glossary(&terms).map_err(chain);
    }
    app.project()?.set_glossary(&terms).map_err(chain)
}

#[tauri::command]
fn characters(app: State<App>) -> Res<Vec<Character>> {
    if let Some(n) = app.novel() {
        return n.characters().map_err(chain);
    }
    app.project()?.characters().map_err(chain)
}

#[tauri::command]
fn set_characters(app: State<App>, characters: Vec<Character>) -> Res<()> {
    if let Some(n) = app.novel() {
        return n.set_characters(&characters).map_err(chain);
    }
    app.project()?.set_characters(&characters).map_err(chain)
}

#[tauri::command]
async fn suggest_terms(app: State<'_, App>) -> Res<Vec<Term>> {
    let p = app.project()?;
    let j = job(&app)?;
    app.engine.suggest_terms(&p, j.1.clone()).await.map_err(chain)
}

// -------------------------------------------------------------- story check

/// The open comic or novel, for the story check.
fn story_project(app: &App) -> Res<Arc<dyn StoryProject>> {
    Ok(match app.novel() {
        Some(n) => n,
        None => app.project()?,
    })
}

#[tauri::command]
fn story_state(app: State<App>) -> Res<StoryState> {
    app.engine.story_state(&*story_project(&app)?).map_err(chain)
}

#[tauri::command]
fn set_story_notes(app: State<App>, summary: String, synopsis: String) -> Res<Notes> {
    let p = story_project(&app)?;
    p.edit_notes(&summary, &synopsis).map_err(chain)?;
    p.notes().map_err(chain)
}

/// Saves whether characters are women or men, by their names in the original.
/// Suggestions that depend on it follow at once where the model has said
/// enough already.
#[tauri::command]
async fn settle_people(app: State<'_, App>, who: Vec<(String, String)>) -> Res<()> {
    let p = story_project(&app)?;
    p.settle(&who).map_err(chain)?;
    app.engine.refresh_story(&*p).await.map_err(chain)
}

#[derive(Deserialize)]
struct StoryRequest {
    #[serde(default)]
    units: Option<Vec<i64>>,
    #[serde(default)]
    again: bool,
    #[serde(default)]
    notes_only: bool,
}

#[tauri::command]
async fn check_story(handle: AppHandle, app: State<'_, App>, req: StoryRequest) -> Res<StorySummary> {
    let p = story_project(&app)?;
    let j = job(&app)?;
    let on = move |e: StoryEvent| {
        let _ = handle.emit("story", e);
    };
    let opt = StoryOptions { units: req.units, again: req.again, notes_only: req.notes_only };
    app.engine.check_story(&*p, opt, &on, j.1.clone()).await.map_err(chain)
}

#[tauri::command]
fn story_suggestions(app: State<App>) -> Res<Vec<Suggestion>> {
    story_project(&app)?.suggestions().map_err(chain)
}

/// Puts suggestions in place as edits by the user; returns the pages changed.
#[tauri::command]
fn use_suggestions(app: State<App>, items: Vec<(i64, String)>) -> Res<Vec<i64>> {
    story_project(&app)?.use_suggestions(&items).map_err(chain)
}

#[tauri::command]
fn keep_line(app: State<App>, line: i64) -> Res<()> {
    story_project(&app)?.keep(line).map_err(chain)
}

/// Text of a .txt file the user picked for the synopsis.
#[tauri::command]
fn read_synopsis(path: String) -> Res<String> {
    let p = Path::new(&path);
    if !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("txt")) {
        return Err("Choose a .txt file.".into());
    }
    if p.metadata().map_err(err)?.len() > 200_000 {
        return Err("That file is too long for a synopsis. A page or two is enough.".into());
    }
    Ok(novel::read::decode(&std::fs::read(p).map_err(err)?).trim().to_string())
}

// ----------------------------------------------------------------- settings

#[tauri::command]
fn profiles(app: State<App>) -> Vec<Profile> {
    app.profiles().list()
}

#[tauri::command]
fn starter_names() -> Vec<String> {
    ProfileStore::starters().into_iter().map(|p| p.name).collect()
}

#[tauri::command]
fn save_profile(app: State<App>, profile: Profile) -> Res<()> {
    app.profiles().save(&profile).map_err(chain)
}

#[tauri::command]
fn delete_profile(app: State<App>, name: String) -> Res<()> {
    app.profiles().delete(&name).map_err(chain)
}

#[tauri::command]
fn fonts(app: State<App>) -> Vec<String> {
    app.engine.fonts()
}

#[derive(Serialize)]
struct ModelView {
    id: String,
    name: String,
    stage: Kind,
    license: String,
    license_url: String,
    note: String,
    size: u64,
    min_memory_gb: f32,
    hosts: Vec<String>,
    installed: bool,
}

#[tauri::command]
fn models(app: State<App>) -> Vec<ModelView> {
    let s = &app.engine.store;
    s.entries()
        .iter()
        .map(|e| ModelView {
            id: e.id.clone(),
            name: e.name.clone(),
            stage: e.stage,
            license: e.license.clone(),
            license_url: e.license_url.clone(),
            note: e.note.clone(),
            size: e.size(),
            min_memory_gb: e.min_memory_gb,
            hosts: e.files.iter().map(|f| f.host().to_string()).collect(),
            installed: s.is_installed(&e.id),
        })
        .collect()
}

/// The front end shows the licence, host and size and asks before calling this.
#[tauri::command]
async fn download_model(handle: AppHandle, app: State<'_, App>, id: String) -> Res<()> {
    let j = job(&app)?;
    app.engine
        .store
        .download(&id, &j.1, |p| {
            let _ = handle.emit("download", &p);
        })
        .await
        .map_err(chain)
}

#[tauri::command]
fn verify_model(app: State<App>, id: String) -> Res<()> {
    app.engine.store.verify(&id).map_err(chain)
}

#[tauri::command]
fn delete_model(app: State<App>, id: String) -> Res<()> {
    app.engine.store.delete(&id).map_err(chain)
}

#[tauri::command]
fn key_exists(app: State<App>, reference: String) -> bool {
    app.engine.secrets.exists(&reference)
}

/// Stores a key typed by the user. An empty value deletes it.
#[tauri::command]
fn set_key(app: State<App>, reference: String, value: String) -> Res<()> {
    app.engine.secrets.set(&reference, &value).map_err(err)
}

#[derive(Serialize)]
struct AppInfo {
    version: &'static str,
    home: String,
    pdf: bool,
}

#[tauri::command]
fn app_info(app: State<App>) -> AppInfo {
    AppInfo {
        version: env!("CARGO_PKG_VERSION"),
        home: app.engine.home.to_string_lossy().into(),
        pdf: app.engine.pdfium().is_some(),
    }
}

const REPO: &str = "https://github.com/demon12-eng/manga-translator";

/// The app's own pages, by name, so the window cannot open any other address.
fn page_url(page: &str) -> Option<String> {
    Some(match page {
        "source" => REPO.into(),
        "releases" => format!("{REPO}/releases"),
        "issues" => format!("{REPO}/issues"),
        "privacy" => format!("{REPO}/blob/main/PRIVACY.md"),
        "licences" => format!("{REPO}/blob/main/THIRD_PARTY.md"),
        _ => return None,
    })
}

/// Opens one of the app's own pages in the user's browser.
#[tauri::command]
fn open_page(page: String) -> Res<()> {
    let url = page_url(&page).ok_or("There is no such page.")?;
    let mut c = if cfg!(windows) {
        let mut c = std::process::Command::new("rundll32.exe");
        c.arg("url.dll,FileProtocolHandler");
        c
    } else {
        std::process::Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" })
    };
    c.arg(&url).spawn().map(drop).map_err(|e| format!("The browser could not be opened ({e}). The address is {url}"))
}

/// A free folder name for a new project next to its first input.
#[tauri::command]
fn suggest_dir(input: String) -> String {
    let p = Path::new(&input);
    let parent = p.parent().unwrap_or(Path::new("."));
    let stem = if p.is_dir() { p.file_name() } else { p.file_stem() }.unwrap_or_default().to_string_lossy();
    let mut d = parent.join(format!("{stem} project"));
    let mut n = 2;
    while d.exists() {
        d = parent.join(format!("{stem} project {n}"));
        n += 1;
    }
    d.to_string_lossy().into()
}

// ------------------------------------------------------------ page pictures

/// Serves `mtl://localhost/<folder>/<file>` from the open project, and
/// nothing else: no other folder, no file outside it.
fn serve(app: &App, req: &Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let reply = |status: StatusCode, body: Vec<u8>, kind: &str| {
        Response::builder()
            .status(status)
            .header(header::CONTENT_TYPE, kind)
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            .header(header::CACHE_CONTROL, "no-store")
            .body(Cow::Owned(body))
            .unwrap()
    };
    let not_found = || reply(StatusCode::NOT_FOUND, vec![], "text/plain");
    let path = req.uri().path().trim_start_matches('/');
    if let (Some(n), Some(file)) = (app.novel(), path.strip_prefix("images/")) {
        let kind = match file.rsplit('.').next().unwrap_or("") {
            "png" => "image/png",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "svg" => "image/svg+xml",
            "avif" => "image/avif",
            _ => "image/jpeg",
        };
        return match n.image_path(file).and_then(|p| std::fs::read(p).ok()) {
            Some(b) => reply(StatusCode::OK, b, kind),
            None => not_found(),
        };
    }
    let Ok(project) = app.project() else { return not_found() };
    let Some((folder, file)) = path.split_once('/') else { return not_found() };
    let ok_folder = ["source", "prepared", "masks", "clean", "output"].contains(&folder);
    let (stem, ext) = file.rsplit_once('.').unwrap_or_default();
    let kind = match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "avif" => "image/avif",
        _ => "",
    };
    if !ok_folder || kind.is_empty() || stem.len() != 4 || !stem.bytes().all(|b| b.is_ascii_digit()) {
        return not_found();
    }
    match std::fs::read(project.dir().join(folder).join(file)) {
        Ok(b) => reply(StatusCode::OK, b, kind),
        Err(_) => not_found(),
    }
}

pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("MTL_LOG")
                .unwrap_or_else(|_| "warn,ort=error,fontdb=error".into()),
        )
        .try_init();
    let engine = match Engine::new(home_dir()) {
        Ok(e) => Arc::new(e),
        Err(e) => {
            eprintln!("The app could not start: {e:#}");
            std::process::exit(1);
        }
    };
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(App { engine, project: Mutex::default(), novel: Mutex::default(), cancel: Mutex::default() })
        .register_uri_scheme_protocol("mtl", |ctx, req| serve(&ctx.app_handle().state::<App>(), &req))
        .invoke_handler(tauri::generate_handler![
            recent,
            forget_recent,
            clear_recent,
            open_project,
            close_project,
            create_project,
            add_pages,
            pages,
            regions,
            edit_regions,
            set_mask,
            undo,
            undo_state,
            run_pipeline,
            cancel,
            retranslate,
            plan,
            set_project_profile,
            export_project,
            find_chapters,
            languages,
            switch_language,
            export_languages,
            create_novel,
            novel_add,
            novel_chapters,
            novel_blocks,
            novel_set_target,
            novel_translate,
            novel_export,
            remove_language,
            glossary,
            set_glossary,
            characters,
            set_characters,
            suggest_terms,
            app_settings,
            set_app_settings,
            story_state,
            set_story_notes,
            settle_people,
            check_story,
            story_suggestions,
            use_suggestions,
            keep_line,
            read_synopsis,
            profiles,
            starter_names,
            save_profile,
            delete_profile,
            fonts,
            models,
            download_model,
            verify_model,
            delete_model,
            key_exists,
            set_key,
            app_info,
            open_page,
            suggest_dir,
        ])
        .build(tauri::generate_context!())
        .expect("the app window could not open")
        .run(|_, event| {
            // Linux and macOS would leave a translation server running.
            if let tauri::RunEvent::Exit = event {
                mt_backends::llama_server::stop_all();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_apps_own_pages_can_be_opened() {
        for p in ["source", "releases", "issues", "privacy", "licences"] {
            assert!(page_url(p).unwrap().starts_with(REPO));
        }
        assert!(page_url("https://example.com").is_none() && page_url("").is_none());
    }

    #[test]
    fn the_story_check_asks_until_the_user_decides() {
        let home = std::env::temp_dir().join(format!("mtl-settings-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        assert_eq!(load_settings(&home).story_check, StoryChoice::Ask);
        std::fs::write(settings_file(&home), r#"{"story_check": "never", "from_later": 1}"#).unwrap();
        assert_eq!(load_settings(&home).story_check, StoryChoice::Never);
        std::fs::write(settings_file(&home), "damaged").unwrap();
        assert_eq!(load_settings(&home), AppSettings::default());
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_synopsis_comes_from_a_text_file_only() {
        let f = std::env::temp_dir().join(format!("mtl-synopsis-{}.txt", std::process::id()));
        std::fs::write(&f, "\u{feff} 玲子の話。\n").unwrap();
        assert_eq!(read_synopsis(f.to_string_lossy().into()).unwrap(), "玲子の話。");
        std::fs::remove_file(&f).unwrap();
        assert!(read_synopsis("notes.json".into()).is_err());
    }

    #[test]
    fn forget_takes_one_entry_or_clears_the_list() {
        let home = std::env::temp_dir().join(format!("mtl-recent-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        for d in ["a", "b", "c"] {
            remember(&home, Path::new(d), d.to_uppercase(), "comic");
        }
        forget(&home, Some("b")).unwrap();
        let v: Vec<Recent> = serde_json::from_str(&std::fs::read_to_string(recent_file(&home)).unwrap()).unwrap();
        assert_eq!(v.iter().map(|r| r.dir.as_str()).collect::<Vec<_>>(), ["c", "a"]);
        forget(&home, None).unwrap();
        assert!(!recent_file(&home).exists());
        forget(&home, None).unwrap(); // clearing an empty list is fine
        std::fs::remove_dir_all(&home).unwrap();
    }
}
