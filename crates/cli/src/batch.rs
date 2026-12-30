//! `mtl batch`: translates several series the way a YAML file says.

use std::collections::{BTreeMap, HashSet};

use mt_core::{
    novel::{self, write::Format as BookFormat},
    profile::ReadingOrder,
    runner::NovelEvent,
    story,
};
use serde::{de::DeserializeOwned, Deserialize, Deserializer};
use serde_json::{Map, Value};

use super::*;

pub const EXAMPLE: &str = include_str!("../batch-example.yaml");

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    defaults: Option<Map<String, Value>>,
    series: Vec<Map<String, Value>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    #[default]
    Comic,
    Novel,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
enum Check {
    #[default]
    Off,
    Report,
    Apply,
}

impl<'de> Deserialize<'de> for Check {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match Value::deserialize(d)? {
            Value::Bool(false) => Ok(Check::Off),
            Value::Bool(true) => Ok(Check::Report),
            Value::String(s) if ["off", "no"].contains(&s.as_str()) => Ok(Check::Off),
            Value::String(s) if ["report", "on", "yes"].contains(&s.as_str()) => Ok(Check::Report),
            Value::String(s) if s == "apply" => Ok(Check::Apply),
            v => Err(serde::de::Error::custom(format!("story_check is {v}, but it can be off, report or apply"))),
        }
    }
}

/// The same word in every language, or one per language code.
#[derive(Debug, Clone, PartialEq)]
enum Word {
    All(String),
    Per(BTreeMap<String, String>),
}

impl<'de> Deserialize<'de> for Word {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match Value::deserialize(d)? {
            Value::String(s) => Ok(Word::All(s)),
            v @ Value::Object(_) => serde_json::from_value(v).map(Word::Per).map_err(serde::de::Error::custom),
            v => Err(serde::de::Error::custom(format!("{v} is not a word. Put numbers in quotes."))),
        }
    }
}

impl Word {
    fn into_lang(&self, lang: &str) -> Option<&str> {
        match self {
            Word::All(s) => Some(s),
            Word::Per(m) => m.get(lang).map(String::as_str),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Person {
    name: Option<Word>,
    is: Option<String>,
    voice: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Export {
    #[serde(deserialize_with = "one_or_more")]
    format: Vec<String>,
    /// Left out: when the pages come from more than one chapter.
    by_chapter: Option<bool>,
    pages: String,
    lettering: bool,
    fit: Option<String>,
    grey: bool,
    quality: u8,
    bilingual: bool,
}

impl Default for Export {
    fn default() -> Self {
        Self {
            format: Vec::new(),
            by_chapter: None,
            pages: "all".into(),
            lettering: true,
            fit: None,
            grey: false,
            quality: 92,
            bilingual: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Job {
    #[serde(deserialize_with = "one_or_more")]
    input: Vec<PathBuf>,
    name: Option<String>,
    kind: Kind,
    project: Option<PathBuf>,
    out: Option<PathBuf>,
    profile: Option<String>,
    from: Option<String>,
    #[serde(deserialize_with = "one_or_more")]
    to: Vec<String>,
    translate: bool,
    story_check: Check,
    glossary: BTreeMap<String, Word>,
    characters: BTreeMap<String, Person>,
    synopsis: Option<String>,
    export: Option<Export>,
}

impl Default for Job {
    fn default() -> Self {
        Self {
            input: Vec::new(),
            name: None,
            kind: Kind::Comic,
            project: None,
            out: None,
            profile: None,
            from: None,
            to: Vec::new(),
            translate: true,
            story_check: Check::Off,
            glossary: BTreeMap::new(),
            characters: BTreeMap::new(),
            synopsis: None,
            export: None,
        }
    }
}

/// Takes `en` as well as `[en, es]`.
fn one_or_more<'de, D: Deserializer<'de>, T: DeserializeOwned>(d: D) -> Result<Vec<T>, D::Error> {
    let v = match Value::deserialize(d)? {
        Value::Array(v) => v,
        Value::Null => Vec::new(),
        v => vec![v],
    };
    v.into_iter().map(|x| serde_json::from_value(x).map_err(serde::de::Error::custom)).collect()
}

/// `over` on top of `base`: groups are combined, anything else is replaced.
fn merge(base: &Map<String, Value>, over: &Map<String, Value>) -> Map<String, Value> {
    let mut out = base.clone();
    for (k, v) in over {
        let v = match (out.get(k), v) {
            // A word for one language replaces a word for all of them.
            (Some(Value::Object(a)), Value::Object(b)) => Value::Object(merge(a, b)),
            _ => v.clone(),
        };
        out.insert(k.clone(), v);
    }
    // `export:` with nothing after it means none, also if the defaults have one.
    out.retain(|_, v| !v.is_null());
    out
}

/// One series, checked and ready to run.
struct Series {
    name: String,
    job: Job,
    dir: PathBuf,
    /// The input is a project already, so nothing is imported.
    is_project: bool,
    profile: Profile,
    langs: Vec<String>,
    out: PathBuf,
}

fn read_file(text: &str, base: &Path, profiles: &ProfileStore) -> Result<Vec<Series>> {
    // Notepad can put a byte order mark first.
    let file: File = serde_saphyr::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| anyhow::anyhow!("{e}"))?;
    ensure!(!file.series.is_empty(), "The file lists no series.");
    let defaults = file.defaults.unwrap_or_default();
    let mut out: Vec<Series> = Vec::new();
    for (i, s) in file.series.iter().enumerate() {
        let label = match s.get("name").or(s.get("input")) {
            Some(Value::String(n)) => format!("Series {} ({n})", i + 1),
            _ => format!("Series {}", i + 1),
        };
        let job: Job = serde_json::from_value(Value::Object(merge(&defaults, s))).with_context(|| label.clone())?;
        let s = Series::new(job, base, profiles).with_context(|| label.clone())?;
        if let Some(o) = out.iter().find(|o| o.dir == s.dir) {
            bail!("{label} would use the same project folder as {}: {}. Give one of them another `name`.", o.name, s.dir.display());
        }
        out.push(s);
    }
    Ok(out)
}

impl Series {
    fn new(mut job: Job, base: &Path, profiles: &ProfileStore) -> Result<Self> {
        ensure!(!job.input.is_empty(), "`input` is missing: the folder or file with the pages.");
        for p in &mut job.input {
            *p = plain(&base.join(&*p));
            ensure!(p.exists(), "{} does not exist.", p.display());
        }
        let first = job.input[0].canonicalize()?;
        let own = if first.is_dir() { first.file_name() } else { first.file_stem() }.context("input name")?.to_string_lossy().into_owned();
        let is_project = job.input.len() == 1 && (first.join("project.db").is_file() || Novel::is_novel(&first));
        let name = job.name.clone().unwrap_or_else(|| own.trim_end_matches(" project").into());
        let file_name = export::safe_name(&name);
        ensure!(!file_name.is_empty(), "`{name}` cannot be used as a name.");
        let beside = job.input[0].parent().unwrap_or(base).to_path_buf();
        let dir = match (&job.project, is_project) {
            (Some(_), true) => bail!("{} is a project already; leave out `project`.", job.input[0].display()),
            (Some(p), false) => plain(&base.join(p)),
            (None, true) => job.input[0].clone(),
            (None, false) => beside.join(format!("{file_name} project")),
        };
        let comic = dir.join("project.db").is_file();
        let novel = Novel::is_novel(&dir);
        ensure!(!(novel && job.kind == Kind::Comic), "{} is a novel. Add `kind: novel`.", dir.display());
        ensure!(!(comic && !novel && job.kind == Kind::Novel), "{} is a comic. Leave out `kind: novel`.", dir.display());
        if job.kind == Kind::Novel {
            ensure!(job.translate, "`translate: false` is for comics: a novel has no pictures to clean.");
        }

        // The profile: the named one, or the project's own, or the first starter.
        let current = match job.kind {
            Kind::Comic if comic => Some(Project::open(&dir)?.profile()?),
            Kind::Novel if novel => Some(Novel::open(&dir)?.profile()?),
            _ => None,
        };
        let mut p = match (&job.profile, current) {
            (Some(n), _) if n.ends_with(".toml") => profiles.find(&base.join(n).to_string_lossy())?,
            (Some(n), _) => profiles.find(n)?,
            (None, Some(c)) => c,
            (None, None) => default_profile(),
        };
        if let Some(l) = job.from.as_ref().filter(|l| **l != p.source_lang) {
            p.reading_order = match l.as_str() {
                "ja" | "zh-hant" => ReadingOrder::RightToLeft,
                _ => ReadingOrder::LeftToRight,
            };
            p.source_lang = l.clone();
        }
        let mut langs = job.to.clone();
        if langs.is_empty() {
            langs.push(p.target_lang.clone());
        }
        let mut seen = HashSet::new();
        langs.retain(|l| seen.insert(l.clone()));
        if let Some(l) = langs.iter().find(|l| !mt_core::project::valid_lang(l)) {
            bail!("`{l}` is not a language code such as en, es or pt-br.");
        }
        p.target_lang = langs[0].clone();
        if job.kind == Kind::Comic {
            p.translate.enabled = job.translate;
            if !job.translate {
                // Cleaned pages are the same in every language.
                langs.truncate(1);
                job.story_check = Check::Off;
            }
            p.check_readable()?;
        }
        p.validate()?;

        for (n, who) in &job.characters {
            ensure!(who.name.is_some() || who.is.is_some() || who.voice.is_some(), "Say something about {n}: name, is or voice.");
            who.is.as_deref().map(gender_of).transpose().with_context(|| n.clone())?;
        }
        if let Some(e) = &mut job.export {
            if e.format.is_empty() {
                e.format.push(if job.kind == Kind::Comic { "cbz" } else { "epub" }.into());
            }
            for f in &e.format {
                match job.kind {
                    Kind::Comic => drop(parse::<Format>(f)?),
                    Kind::Novel => drop(parse::<BookFormat>(f)?),
                }
            }
            e.options()?;
        }
        let out = job.out.as_ref().map_or(beside, |o| plain(&base.join(o)));
        if let Some(i) = job.input.iter().find(|i| !is_project && i.is_dir() && dir.starts_with(i)) {
            bail!("`project` is inside {}. Choose a folder outside the input.", i.display());
        }
        // Results inside the input would be read as new chapters next time.
        if let Some(i) = job.input.iter().find(|i| !is_project && i.is_dir() && out.starts_with(i)) {
            bail!("`out` is inside {}. Choose a folder outside the input.", i.display());
        }
        Ok(Self { name: file_name, dir, is_project, profile: p, langs, out, job })
    }

    /// Models this series needs that are not here yet.
    fn missing(&self, engine: &Engine) -> Result<Vec<String>> {
        let mut m = engine.missing(&self.profile)?;
        let pages = |p: &PathBuf| !novel::read::is_book(p);
        if self.job.kind == Kind::Novel {
            let reads = !self.is_project && self.job.input.iter().any(pages);
            let (model, ocr) = (&self.profile.translate.model, self.profile.ocr_model());
            m.retain(|id| id == model || id.starts_with("llama-server") || (reads && *id == ocr));
        }
        if self.checks_story() {
            m.extend(engine.missing_for_story(&self.profile)?);
        }
        let pdf = |p: &Path| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
        let has_pdf = |p: &PathBuf| pdf(p) || std::fs::read_dir(p).is_ok_and(|d| d.flatten().any(|e| pdf(&e.path())));
        if !self.is_project && engine.pdfium().is_none() && self.job.input.iter().any(has_pdf) {
            m.push(engine.store.runtime("pdfium")?.id.clone());
        }
        Ok(m)
    }

    fn checks_story(&self) -> bool {
        self.job.story_check != Check::Off && self.langs.iter().any(|l| story::run::supports(l))
    }

    /// Name of a result, without extension: it says the language if there are several.
    fn result(&self, what: &str, lang: &str) -> String {
        if self.langs.len() > 1 { format!("{} {what} ({lang})", self.name) } else { format!("{} {what}", self.name) }
    }

    fn describe(&self) {
        let p = &self.profile;
        println!("{}", self.name);
        self.job.input.iter().for_each(|i| println!("  input:       {}", i.display()));
        let state = if self.dir.join("project.db").is_file() || Novel::is_novel(&self.dir) { "continues" } else { "new" };
        println!("  project:     {} ({state})", self.dir.display());
        println!("  profile:     {}", p.name);
        if p.translate.enabled {
            println!("  translates:  {} → {} with {}", p.source_lang, self.langs.join(", "), p.translate.model);
            if let Ok(Some(h)) = p.translate.remote_host() {
                println!("               sends the text{} to {h}", if p.translate.include_page_image { " and the page images" } else { "" });
            }
        } else {
            println!("  translates:  nothing, only cleans the pages");
        }
        match self.job.story_check {
            Check::Off => {}
            c if self.checks_story() => println!(
                "  story check: {} (English only)",
                if c == Check::Apply { "uses recommended changes, reports the others" } else { "reports suggestions" }
            ),
            _ => println!("  story check: skipped, since it works for English only"),
        }
        match &self.job.export {
            Some(e) => println!("  exports:     {} to {}", e.format.join(", "), self.out.display()),
            None => println!("  exports:     nothing (no `export` section)"),
        }
    }
}

impl Export {
    fn options(&self) -> Result<export::Options> {
        ensure!((1..=100).contains(&self.quality), "`quality` goes from 1 to 100.");
        let pages = export::Pages::parse(&self.pages);
        if let export::Pages::Range(r) = &pages {
            // The last page is not known yet, but mistakes in writing are.
            export::parse_range(r, i64::MAX / 2)?;
        }
        Ok(export::Options {
            fit: self.fit.as_deref().map(parse_fit).transpose()?,
            grey: self.grey,
            quality: self.quality,
            pages,
            cleaned: !self.lettering,
            by_chapter: self.by_chapter.unwrap_or(false),
        })
    }
}

/// The full path without `.` and `..`, also if it does not exist yet.
fn plain(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in std::path::absolute(p).unwrap_or(p.into()).components() {
        match c {
            std::path::Component::ParentDir => drop(out.pop()),
            std::path::Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

fn parse<T: DeserializeOwned>(format: &str) -> Result<T> {
    serde_json::from_value(Value::String(format.to_lowercase())).with_context(|| format!("`{format}` cannot be exported"))
}

/// Puts the file's glossary into the open language. Terms added elsewhere stay.
fn glossary(have: Vec<Term>, want: &BTreeMap<String, Word>, lang: &str) -> Option<Vec<Term>> {
    let mut g = have.clone();
    for (source, w) in want {
        let Some(target) = w.into_lang(lang) else { continue };
        match g.iter_mut().find(|t| t.source == *source) {
            Some(t) => t.target = target.into(),
            None => g.push(Term { source: source.clone(), target: target.into(), note: String::new() }),
        }
    }
    (g != have).then_some(g)
}

/// Puts the file's characters and synopsis into the project.
fn story_facts(p: &dyn StoryProject, job: &Job, lang: &str) -> Result<()> {
    let have = p.people()?;
    let mut v = have.clone();
    for (source, who) in &job.characters {
        let i = v.iter().position(|c| c.source_name == *source).unwrap_or_else(|| {
            v.push(Character { source_name: source.clone(), ..Default::default() });
            v.len() - 1
        });
        let c = &mut v[i];
        if let Some(n) = who.name.as_ref().and_then(|w| w.into_lang(lang)) {
            c.target_name = n.into();
            c.drafted.retain(|f| f != "name");
        }
        if let Some(x) = &who.voice {
            c.voice = x.clone();
        }
        if let Some(g) = who.is.as_deref().map(gender_of).transpose()? {
            if c.gender != g {
                c.proof.clear();
                c.proof_line.clear();
            }
            c.gender = g.into();
            c.drafted.retain(|f| f != "gender");
        }
    }
    if v != have {
        p.save_people(&v)?;
    }
    if let Some(s) = &job.synopsis {
        let n = p.notes()?;
        if n.synopsis.trim() != s.trim() {
            p.edit_notes(&n.summary, s)?;
        }
    }
    Ok(())
}

#[derive(Default)]
struct Done {
    lines: Vec<String>,
    problems: usize,
    cancelled: bool,
}

struct Batch<'a> {
    engine: &'a Arc<Engine>,
    cancel: CancellationToken,
}

impl Batch<'_> {
    async fn series(&self, s: &Series) -> Result<Done> {
        std::fs::create_dir_all(&s.out)?;
        match s.job.kind {
            Kind::Comic => self.comic(s).await,
            Kind::Novel => self.novel(s).await,
        }
    }

    async fn comic(&self, s: &Series) -> Result<Done> {
        let mut d = Done::default();
        let p = if s.dir.join("project.db").is_file() {
            let p = Project::open(&s.dir)?;
            if p.profile()? != s.profile {
                p.set_profile(&s.profile)?;
            }
            p
        } else {
            let used = s.dir.is_dir() && s.dir.read_dir()?.next().is_some();
            ensure!(!used, "{} is not empty. Choose another `project` folder.", s.dir.display());
            Project::create(&s.dir, &s.profile)?
        };
        let p = Arc::new(p);
        if !s.is_project {
            let bar = spinner();
            let r = import::import_new(&p, &s.job.input, self.engine.pdfium().as_deref(), &self.cancel, &mut |n| {
                bar.set_message(format!("Importing: {n} new pages"));
                bar.tick();
            });
            bar.finish_and_clear();
            if self.cancel.is_cancelled() {
                d.cancelled = true;
                return Ok(d);
            }
            let r = r?;
            r.warnings.iter().for_each(|w| eprintln!("{w}"));
            if r.pages > 0 {
                d.lines.push(format!("{} new pages imported", r.pages));
            }
        }
        for lang in &s.langs {
            p.switch_language(lang)?;
            if let Some(g) = glossary(p.glossary()?, &s.job.glossary, lang) {
                p.set_glossary(&g)?;
            }
            story_facts(&*p, &s.job, lang)?;
            if s.langs.len() > 1 {
                println!("Language: {lang}");
            }
            let r = self.engine.run(p.clone(), RunOptions::default(), self.cancel.clone(), progress()).await?;
            for (page, stage, e) in &r.failed {
                eprintln!("Page {page}, {}: {e}", stage.as_str());
            }
            if !r.failed.is_empty() {
                d.problems += r.failed.len();
                d.lines.push(format!("{lang}: {} page steps failed", r.failed.len()));
            }
            if r.cancelled {
                d.cancelled = true;
                return Ok(d);
            }
            if self.story(s, &*p, lang, &mut d).await? {
                let opt = RunOptions { letter_only: true, ..Default::default() };
                let r = self.engine.run(p.clone(), opt, self.cancel.clone(), progress()).await?;
                d.problems += r.failed.len();
                d.cancelled |= r.cancelled;
            }
            if d.cancelled {
                return Ok(d);
            }
            let Some(e) = &s.job.export else { continue };
            let mut opts = e.options()?;
            let chapters: HashSet<_> = p.pages()?.into_iter().map(|pg| pg.chapter).collect();
            opts.by_chapter = e.by_chapter.unwrap_or(chapters.len() > 1) && chapters.iter().any(Option::is_some);
            let base = s.result(export::what(&p, &opts)?, lang);
            for f in &e.format {
                let f: Format = parse(f)?;
                let to = s.out.join(if opts.by_chapter || f.is_folder() { base.clone() } else { format!("{base}.{}", f.ext()) });
                let r = export::export_with(&p, f, &to, &opts, &mut |_| {})?;
                let parts = if r.chapters > 0 { format!(" in {} chapters", r.chapters) } else { String::new() };
                d.lines.push(format!("{} pages{parts} exported to {}", r.pages, r.path.display()));
                if !r.originals.is_empty() {
                    d.lines.push(format!("{} of them are not finished and were exported as they were", r.originals.len()));
                }
            }
        }
        // The app opens the project in the first language.
        p.switch_language(&s.langs[0])?;
        Ok(d)
    }

    async fn novel(&self, s: &Series) -> Result<Done> {
        let mut d = Done::default();
        let n = if Novel::is_novel(&s.dir) {
            let n = Novel::open(&s.dir)?;
            if n.profile()? != s.profile {
                n.set_profile(&s.profile)?;
            }
            n
        } else {
            let used = s.dir.is_dir() && s.dir.read_dir()?.next().is_some();
            ensure!(!used, "{} is not empty. Choose another `project` folder.", s.dir.display());
            let books = self.books(s)?;
            if self.cancel.is_cancelled() {
                d.cancelled = true;
                return Ok(d);
            }
            let n = Novel::create(&s.dir, &s.profile, "")?;
            let r = books.into_iter().try_for_each(|b| {
                b.warnings.iter().for_each(|w| eprintln!("{w}"));
                n.add(b).map(|_| ())
            });
            if let Err(e) = r {
                // Only the folder made just now, so the next run starts clean.
                drop(n);
                let _ = std::fs::remove_dir_all(&s.dir);
                return Err(e);
            }
            n
        };
        for lang in &s.langs {
            n.switch_language(lang)?;
            if let Some(g) = glossary(n.glossary()?, &s.job.glossary, lang) {
                n.set_glossary(&g)?;
            }
            story_facts(&n, &s.job, lang)?;
            let on = |e: NovelEvent| match e {
                NovelEvent::Started { total, place } => eprintln!("Translating {total} paragraphs into {lang} on {place}"),
                NovelEvent::Progress { done, total, .. } => eprintln!("{done}/{total}"),
            };
            let r = self.engine.translate_novel(&n, None, false, &on, self.cancel.clone()).await?;
            if r.cancelled {
                d.cancelled = true;
                return Ok(d);
            }
            if let Some(e) = &r.error {
                eprintln!("{e}");
            }
            if r.missed > 0 || r.error.is_some() {
                d.problems += r.missed.max(1);
                d.lines.push(format!("{lang}: {} paragraphs could not be translated", r.missed));
            }
            self.story(s, &n, lang, &mut d).await?;
            if d.cancelled {
                return Ok(d);
            }
            let Some(e) = &s.job.export else { continue };
            for f in &e.format {
                let f: BookFormat = parse(f)?;
                let to = s.out.join(format!("{}.{}", s.result("translated", lang), f.extension()));
                let r = novel::write::export(&n, f, &to, lang, e.bilingual)?;
                d.lines.push(format!("{} chapters exported to {}", r.chapters, r.path.display()));
            }
        }
        n.switch_language(&s.langs[0])?;
        Ok(d)
    }

    /// Books as they are, scanned pages with the text reader.
    fn books(&self, s: &Series) -> Result<Vec<novel::read::Book>> {
        let mut out = Vec::new();
        let mut scans: Vec<PathBuf> = Vec::new();
        let scan = |scans: &mut Vec<PathBuf>, out: &mut Vec<novel::read::Book>| -> Result<()> {
            if !scans.is_empty() {
                let bar = spinner();
                let b = self.engine.read_scans(
                    &s.profile,
                    scans,
                    &mut |n, _| {
                        bar.set_message(format!("Reading page {n}"));
                        bar.tick();
                    },
                    &self.cancel,
                );
                bar.finish_and_clear();
                out.push(b?);
                scans.clear();
            }
            Ok(())
        };
        for p in &s.job.input {
            match novel::read::is_book(p).then(|| novel::read::read(p)) {
                Some(Ok(b)) => {
                    scan(&mut scans, &mut out)?;
                    out.push(b);
                }
                // An EPUB of page pictures is read like scans.
                Some(Err(e)) if !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("epub")) => return Err(e),
                _ => scans.push(p.clone()),
            }
        }
        scan(&mut scans, &mut out)?;
        Ok(out)
    }

    /// Runs the story check as asked. True if lines were changed.
    async fn story(&self, s: &Series, p: &dyn StoryProject, lang: &str, d: &mut Done) -> Result<bool> {
        if s.job.story_check == Check::Off || !story::run::supports(lang) {
            return Ok(false);
        }
        let r = check_story(self.engine, p, StoryOptions::default(), self.cancel.clone()).await?;
        if r.cancelled {
            d.cancelled = true;
            return Ok(false);
        }
        for (n, e) in &r.failed {
            eprintln!("Story check, {n}: {e}");
        }
        d.problems += r.failed.len();
        let all = p.suggestions()?;
        let (used, open): (Vec<_>, Vec<_>) = all.into_iter().partition(|x| s.job.story_check == Check::Apply && x.recommended);
        if !used.is_empty() {
            p.use_suggestions(&used.iter().map(|x| (x.line, x.suggested.clone())).collect::<Vec<_>>())?;
        }
        let place = if p.is_prose() { "Chapter" } else { "Page" };
        if !used.is_empty() {
            // Added to what is there: the only record of the lines as they were.
            let to = s.out.join(format!("{}.txt", s.result("story changes", lang)));
            let text: String = used.iter().map(|x| suggestion(x, place)).collect();
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&to)?;
            std::io::Write::write_all(&mut f, text.as_bytes())?;
            d.lines.push(format!("story check: {} lines changed, listed in {}", used.len(), to.display()));
        }
        let to = s.out.join(format!("{}.txt", s.result("story check", lang)));
        let mut text = format!("{}: {} lines worth a look. Some of them are fine as they are.\n\n", s.name, open.len());
        open.iter().for_each(|x| text.push_str(&suggestion(x, place)));
        std::fs::write(&to, text)?;
        d.lines.push(format!("story check: {} lines worth a look, in {}", open.len(), to.display()));
        Ok(!used.is_empty())
    }
}

pub async fn run(
    engine: &Arc<Engine>,
    profiles: &ProfileStore,
    file: &Path,
    only: &[String],
    check: bool,
    yes: bool,
    cancel: CancellationToken,
) -> Result<ExitCode> {
    let text = std::fs::read_to_string(file).with_context(|| file.display().to_string())?;
    let base = std::path::absolute(file)?.parent().context("folder of the file")?.to_path_buf();
    let mut all = read_file(&text, &base, profiles).with_context(|| file.display().to_string())?;
    if let Some(n) = only.iter().find(|n| !all.iter().any(|s| s.name.eq_ignore_ascii_case(n))) {
        bail!("No series in the file is called `{n}`.");
    }
    all.retain(|s| only.is_empty() || only.iter().any(|n| s.name.eq_ignore_ascii_case(n)));

    let mut missing: Vec<String> = Vec::new();
    for s in &all {
        for m in s.missing(engine)? {
            if !missing.contains(&m) {
                missing.push(m);
            }
        }
    }
    if check {
        for s in &all {
            s.describe();
            println!();
        }
        if missing.is_empty() {
            println!("The file is fine and every model is here.");
        } else {
            println!("The file is fine. Models to download first: {}", missing.join(", "));
        }
        return Ok(ExitCode::SUCCESS);
    }
    if !missing.is_empty() {
        println!("These series need files that are not downloaded yet.");
        download(engine, &missing, yes, &cancel).await?;
    }

    let b = Batch { engine, cancel: cancel.clone() };
    let mut results: Vec<(String, Result<Done>)> = Vec::new();
    for (i, s) in all.iter().enumerate() {
        println!("\n[{}/{}] {}", i + 1, all.len(), s.name);
        if let Some(h) = s.profile.translate.remote_host()?.filter(|_| s.profile.translate.enabled) {
            println!("Sends the text{} to {h}.", if s.profile.translate.include_page_image { " and the page images" } else { "" });
        }
        // One series that fails does not stop the others.
        let r = b.series(s).await;
        if let Err(e) = &r {
            eprintln!("Error: {e:#}");
        }
        results.push((s.name.clone(), r));
        if cancel.is_cancelled() {
            break;
        }
    }

    println!("\nSummary");
    let mut bad = 0;
    for (name, r) in &results {
        match r {
            Ok(d) => {
                bad += usize::from(d.problems > 0);
                let state = if d.cancelled { "stopped" } else if d.problems > 0 { "done, with problems" } else { "done" };
                println!("{name}: {state}");
                d.lines.iter().for_each(|l| println!("  {l}"));
            }
            Err(e) => {
                bad += 1;
                println!("{name}: FAILED: {e:#}");
            }
        }
    }
    if cancel.is_cancelled() {
        println!("Stopped. Run the same command again to continue.");
        return Ok(ExitCode::from(130));
    }
    Ok(if bad == 0 { ExitCode::SUCCESS } else { ExitCode::from(2) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, ProfileStore) {
        let d = tempfile::tempdir().unwrap();
        for n in ["Series A/Ch 1", "Series B"] {
            std::fs::create_dir_all(d.path().join(n)).unwrap();
        }
        std::fs::write(d.path().join("Novel C.epub"), "x").unwrap();
        let p = ProfileStore::new(d.path());
        (d, p)
    }

    fn read(text: &str) -> Result<Vec<Series>> {
        let (d, p) = setup();
        read_file(text, d.path(), &p)
    }

    fn fails(text: &str) -> String {
        format!("{:#}", read(text).err().expect("this file should be refused"))
    }

    #[test]
    fn the_example_file_is_valid_and_says_what_it_means() {
        let v = read(&format!("\u{feff}{EXAMPLE}")).unwrap();
        assert_eq!(v.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Series A", "Series B", "Novel C"]);
        assert_eq!((v[0].job.story_check, v[1].job.story_check), (Check::Report, Check::Off));
        assert!(v[0].profile.translate.enabled && !v[1].profile.translate.enabled);
        assert_eq!(v[0].job.glossary["王都"].into_lang("es"), Some("Capital Real"));
        // `export` is combined with the defaults, not replaced.
        let b = v[1].job.export.as_ref().unwrap();
        assert_eq!((b.format.as_slice(), b.by_chapter, b.lettering), (["png".to_string()].as_slice(), Some(true), false));
        assert_eq!(v[2].job.kind, Kind::Novel);
        assert_eq!(v[2].job.export.as_ref().unwrap().format, ["epub", "docx"]);
    }

    #[test]
    fn mistakes_are_named() {
        assert!(fails("series:\n  - input: ./Series A\n    storycheck: on\n").contains("storycheck"));
        assert!(fails("serie:\n  - input: ./Series A\n").contains("serie"));
        assert!(fails("series:\n  - input: ./Nowhere\n").contains("Nowhere"));
        assert!(fails("series:\n  - input: ./Series A\n    export: { format: gif }\n").contains("gif"));
        assert!(fails("series:\n  - input: ./Series A\n    to: english please\n").contains("english please"));
        assert!(fails("series:\n  - input: ./Series A\n    characters: { 健: { is: him } }\n").contains("him"));
        assert!(fails("series:\n  - input: ./Series A\n    export: { pages: 5-x }\n").contains("5-x"));
        // The second would overwrite the first's project.
        assert!(fails("series:\n  - input: ./Series A\n  - input: ./Series B\n    name: Series A\n").contains("same project"));
        // Results inside the series would come back as chapters.
        assert!(fails("series:\n  - input: ./Series A\n    out: ./Series A/out\n").contains("outside the input"));
        assert!(fails("series:\n  - input: ./Series A\n    out: ./x/../Series A/out\n").contains("outside the input"));
    }

    #[test]
    fn one_language_or_several() {
        let v = read("defaults: { to: [en, es, en] }\nseries:\n  - input: ./Series A\n  - input: ./Series B\n    to: de\n").unwrap();
        assert_eq!((v[0].langs.as_slice(), v[1].langs.as_slice()), (["en", "es"].map(String::from).as_slice(), ["de".to_string()].as_slice()));
        assert_eq!((v[0].result("translated", "es"), v[1].result("translated", "de")), ("Series A translated (es)".into(), "Series B translated".into()));
    }

    #[test]
    fn words_of_the_file_join_the_ones_already_there() {
        let t = |s: &str, t: &str| Term { source: s.into(), target: t.into(), note: "n".into() };
        let want = BTreeMap::from([("a".to_string(), Word::All("A".into())), ("b".to_string(), Word::Per([("es".to_string(), "B".to_string())].into()))]);
        let g = glossary(vec![t("a", "old"), t("c", "C")], &want, "en").unwrap();
        assert_eq!(g, [t("a", "A"), t("c", "C")]);
        assert_eq!(glossary(g, &want, "en"), None);
    }
}
