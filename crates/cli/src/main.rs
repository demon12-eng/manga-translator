//! `mtl`: the same pipeline as the desktop app, for scripts and batch jobs.

use std::{
    io::{IsTerminal, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{Arc, Mutex},
};

mod batch;

use anyhow::{bail, ensure, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use indicatif::{ProgressBar, ProgressStyle};
use mt_backends::secrets::is_reference;
use mt_core::{
    export::{self, Format},
    import,
    runner::Status,
    novel::Novel,
    story::{StoryEvent, StoryOptions, StoryProject, StorySummary, Suggestion},
    Character, Engine, Event, Profile, ProfileStore, Project, RunOptions, Stage, Term,
};
use mt_models::{home_dir, Kind};
use tokio_util::sync::CancellationToken;

#[derive(Parser)]
#[command(name = "mtl", version, about = "Translates manga on your own computer.")]
struct Cli {
    /// More detail about what happens.
    #[arg(short, long, global = true)]
    verbose: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Translate a chapter: images, a folder, CBZ, CBR, PDF, EPUB or an existing project.
    Run {
        input: PathBuf,
        /// Profile name or a .toml file. Defaults to the project's own.
        #[arg(short, long)]
        profile: Option<String>,
        /// Where to create the project. Defaults to "<name> project" beside the input.
        #[arg(long)]
        project: Option<PathBuf>,
        /// Redo this stage and everything after it.
        #[arg(long)]
        from: Option<Stage>,
        /// Stop after this stage.
        #[arg(long)]
        until: Option<Stage>,
        /// Page numbers such as 1-5,8.
        #[arg(long)]
        pages: Option<String>,
        /// Also export the result.
        #[arg(short, long)]
        export: Option<Fmt>,
        /// Export target. Defaults to a name beside the project.
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Export one folder or file per chapter, as they were imported.
        #[arg(long, requires = "export")]
        by_chapter: bool,
        /// Only find, read and erase the text, for translating by hand. Kept
        /// for the project; `--translate` turns translation on again.
        #[arg(long)]
        clean_only: bool,
        /// Translate a project that was made with `--clean-only`.
        #[arg(long, conflicts_with = "clean_only")]
        translate: bool,
        /// Download missing models without asking.
        #[arg(short, long)]
        yes: bool,
    },
    /// Translate, check and export several series as a YAML file says.
    /// `mtl batch series.yaml --example` writes a file to start from.
    Batch {
        #[arg(required_unless_present = "example")]
        file: Option<PathBuf>,
        /// Only check the file and show what would happen.
        #[arg(long)]
        check: bool,
        /// Only this series, by its name. Can be given more than once.
        #[arg(long, value_name = "NAME")]
        only: Vec<String>,
        /// Write an example to the file, or print it if no file is named.
        #[arg(long, conflicts_with_all = ["check", "only"])]
        example: bool,
        /// Download missing models without asking.
        #[arg(short, long)]
        yes: bool,
    },
    /// List the chapters pages were imported from, or find them again.
    Chapters {
        project: PathBuf,
        /// The folder or files the pages came from, for projects made by an
        /// older version. Nothing is translated again.
        #[arg(long, value_name = "FOLDER")]
        find: Vec<PathBuf>,
    },
    /// Create a project, or add pages to one, without running it.
    Import {
        project: PathBuf,
        #[arg(required = true)]
        inputs: Vec<PathBuf>,
        #[arg(short, long)]
        profile: Option<String>,
    },
    /// Write the finished pages or the script.
    Export {
        project: PathBuf,
        #[arg(short, long, default_value = "cbz")]
        format: Fmt,
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Replace existing files.
        #[arg(long)]
        force: bool,
        /// Shrink pages to fit a screen, e.g. 1264x1680 for a Kobo Libra.
        #[arg(long, value_name = "WIDTHxHEIGHT")]
        fit: Option<String>,
        /// Shades of grey only, for e-ink screens.
        #[arg(long)]
        grey: bool,
        /// Pages to export: all, translated, or numbers such as "2,4,6,10-12".
        #[arg(long, default_value = "all")]
        pages: String,
        /// The cleaned art without any lettering.
        #[arg(long)]
        cleaned: bool,
        /// JPEG quality, 1 to 100.
        #[arg(long, default_value_t = 92)]
        quality: u8,
        /// One folder of pictures, or one file, per chapter, as they were
        /// imported. The target is then a folder.
        #[arg(long)]
        by_chapter: bool,
    },
    /// Show which pages are done and what needs a look.
    Status { project: PathBuf },
    /// Check who is speaking and who is meant with a second model, and print
    /// the lines worth a look. Nothing is changed without `--apply`.
    Story {
        project: PathBuf,
        /// Only draft the story notes (again) and print them.
        #[arg(long)]
        notes: bool,
        /// Page numbers such as 1-5,8; in a novel, chapter numbers.
        #[arg(long)]
        pages: Option<String>,
        /// Say who is a woman or a man, such as `Reiko=she` or `健=he`; also
        /// `unknown`. Can be given more than once.
        #[arg(long, value_name = "NAME=she|he|unknown")]
        who: Vec<String>,
        /// Also check pages that have not changed since they were checked.
        #[arg(long)]
        again: bool,
        /// Use the suggestions marked as recommended.
        #[arg(long, conflicts_with = "notes")]
        apply: bool,
        /// Print the suggestions as JSON.
        #[arg(long, conflicts_with = "notes")]
        json: bool,
        /// Download missing models without asking.
        #[arg(short, long)]
        yes: bool,
    },
    /// List, add or find glossary terms.
    Glossary {
        project: PathBuf,
        #[command(subcommand)]
        cmd: GlossaryCmd,
    },
    /// Manage downloaded models.
    Models {
        #[command(subcommand)]
        cmd: ModelsCmd,
    },
    /// List profiles, or print one as TOML.
    Profiles { name: Option<String> },
    /// Manage API keys in the system keychain.
    Keys {
        #[command(subcommand)]
        cmd: KeysCmd,
    },
    /// List the fonts that can be used for lettering.
    Fonts,
}

#[derive(Subcommand)]
enum GlossaryCmd {
    List,
    Add { source: String, target: String, note: Option<String> },
    Remove { source: String },
    /// Print recurring names with suggested translations.
    Suggest,
}

#[derive(Subcommand)]
enum ModelsCmd {
    List {
        /// One JSON object per line: id, kind, size, installed, licence.
        #[arg(long)]
        json: bool,
    },
    Download {
        #[arg(required = true)]
        ids: Vec<String>,
        #[arg(short, long)]
        yes: bool,
    },
    /// Re-check files against the registry. Checks everything present by default.
    Verify { ids: Vec<String> },
    Delete {
        id: String,
        #[arg(short, long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
enum KeysCmd {
    /// Ask for a key and store it, e.g. `mtl keys set anthropic`.
    Set { name: String },
    Check { name: String },
    Delete { name: String },
}

#[derive(Clone, Copy, ValueEnum)]
enum Fmt {
    Png,
    Jpg,
    Webp,
    Cbz,
    Pdf,
    Epub,
    Json,
    Txt,
}

impl From<Fmt> for Format {
    fn from(f: Fmt) -> Self {
        match f {
            Fmt::Png => Self::Png,
            Fmt::Jpg => Self::Jpg,
            Fmt::Webp => Self::Webp,
            Fmt::Cbz => Self::Cbz,
            Fmt::Pdf => Self::Pdf,
            Fmt::Epub => Self::Epub,
            Fmt::Json => Self::Json,
            Fmt::Txt => Self::Txt,
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let level = if cli.verbose { "info" } else { "warn" };
    let filter = tracing_subscriber::EnvFilter::try_from_env("MTL_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(format!("{level},ort=error,fontdb=error")));
    tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).with_ansi(std::io::stderr().is_terminal()).without_time().init();

    let cancel = CancellationToken::new();
    let c = cancel.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            eprintln!("\nStopping after the current page. Press Ctrl+C again to stop at once.");
            c.cancel();
            if tokio::signal::ctrl_c().await.is_ok() {
                mt_backends::llama_server::stop_all();
                std::process::exit(130);
            }
        }
    });
    match go(cli.cmd, cancel).await {
        Ok(code) => code,
        Err(e) => {
            eprintln!("Error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

async fn go(cmd: Cmd, cancel: CancellationToken) -> Result<ExitCode> {
    let home = home_dir();
    let engine = Arc::new(Engine::new(home.clone())?);
    let profiles = ProfileStore::new(&home);
    match cmd {
        Cmd::Run { input, profile, project, from, until, pages, export, out, by_chapter, clean_only, translate, yes } => {
            let profile = profile.map(|n| profiles.find(&n)).transpose()?;
            let p = open_or_create(&engine, &input, project, profile.as_ref(), &cancel)?;
            let p = Arc::new(p);
            let mut prof = p.profile()?;
            if clean_only || translate {
                prof.translate.enabled = translate;
                p.set_profile(&prof)?;
            }
            let missing = engine.missing(&prof)?;
            if !missing.is_empty() {
                println!("\"{}\" needs files that are not downloaded yet.", prof.name);
                download(&engine, &missing, yes, &cancel).await?;
            }
            println!("Profile: {}", prof.name);
            match prof.translate.remote_host()? {
                _ if !prof.translate.enabled => println!("Nothing is translated: the text is erased, and lines you typed are lettered."),
                Some(h) => println!(
                    "Translation sends the recognised text{} to {h}. Everything else stays on this computer.",
                    if prof.translate.include_page_image { " and the page images" } else { "" }
                ),
                None => println!("Everything runs on this computer."),
            }
            let pages = pages.map(|s| page_ids(&p, &s)).transpose()?;
            let opt = RunOptions { pages, from, until, letter_only: false };
            let s = engine.run(p.clone(), opt, cancel.clone(), progress()).await?;
            for (page, stage, e) in &s.failed {
                eprintln!("Page {page}, {}: {e}", stage.as_str());
            }
            if s.cancelled {
                println!("Stopped. Run the same command again to continue.");
                return Ok(ExitCode::from(130));
            }
            if s.done == 0 && s.failed.is_empty() {
                println!("Everything is up to date.");
            }
            for (host, bytes) in s.egress.as_object().into_iter().flatten() {
                if host.starts_with("127.") || host.starts_with("localhost") {
                    continue;
                }
                println!("Sent {bytes} bytes to {host}.");
            }
            print_review(&p)?;
            println!("Project: {}", p.dir().display());
            if let Some(f) = export {
                write_export(&p, f, out, true, &export::Options { by_chapter, ..Default::default() })?;
            }
            Ok(if s.failed.is_empty() { ExitCode::SUCCESS } else { ExitCode::from(2) })
        }
        Cmd::Batch { example: true, file, .. } => {
            match file {
                None => print!("{}", batch::EXAMPLE),
                Some(f) => {
                    use std::io::Write;
                    let mut o = std::fs::File::create_new(&f).with_context(|| format!("{} was not written", f.display()))?;
                    o.write_all(batch::EXAMPLE.as_bytes())?;
                    println!("Wrote {0}. Change it, then run `mtl batch \"{0}\" --check`.", f.display());
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Batch { file, check, only, yes, .. } => {
            let file = file.context("Name the YAML file.")?;
            batch::run(&engine, &profiles, &file, &only, check, yes, cancel).await
        }
        Cmd::Chapters { project, find } => {
            let p = Project::open(&project)?;
            if !find.is_empty() {
                let n = import::find_chapters(&p, &find, engine.pdfium().as_deref(), &cancel, &mut |_| {})?;
                println!("Found {n} of {} pages.", p.pages()?.len());
            }
            let pages = p.pages()?;
            for g in pages.chunk_by(|a, b| a.chapter == b.chapter) {
                let name = g[0].chapter.as_deref().unwrap_or("(no chapter)");
                println!("{:>5}-{:<5} {name}", g[0].seq, g[g.len() - 1].seq);
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Import { project, inputs, profile } => {
            let profile = profile.map(|n| profiles.find(&n)).transpose()?;
            let p = if project.join("project.db").is_file() {
                let p = Project::open(&project)?;
                if let Some(x) = &profile {
                    p.set_profile(x)?;
                }
                p
            } else {
                Project::create(&project, &profile.unwrap_or_else(default_profile))?
            };
            add_pages(&engine, &p, &inputs, &cancel)?;
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Export { project, format, out, force, fit, grey, quality, pages, cleaned, by_chapter } => {
            let fit = fit.as_deref().map(parse_fit).transpose()?;
            let opts = export::Options { fit, grey, quality, pages: export::Pages::parse(&pages), cleaned, by_chapter };
            write_export(&Project::open(&project)?, format, out, force, &opts)?;
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Status { project } => {
            let p = Project::open(&project)?;
            let prof = p.profile()?;
            println!("{} · {}", p.name(), prof.name);
            println!("page  detect  ocr  translate  inpaint  typeset");
            let seq: std::collections::HashMap<i64, i64> = p.pages()?.into_iter().map(|x| (x.id, x.seq)).collect();
            for (id, s) in engine.status(&p, &prof)? {
                let m = s.map(|s| match s {
                    Status::None => "-",
                    Status::Ok => "ok",
                    Status::Stale => "old",
                    Status::Failed => "FAIL",
                });
                println!("{:>4}  {:<6}  {:<3}  {:<9}  {:<7}  {}", seq[&id], m[0], m[1], m[2], m[3], m[4]);
            }
            print_review(&p)?;
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Story { project, notes, pages, who, again, apply, json, yes } => {
            let comic = if Novel::is_novel(&project) { None } else { Some(Arc::new(Project::open(&project)?)) };
            let p: Arc<dyn StoryProject> = match &comic {
                Some(c) => c.clone(),
                None => Arc::new(Novel::open(&project)?),
            };
            if !who.is_empty() {
                p.settle(&genders(&p.people()?, &who)?)?;
            }
            let numbers: Vec<(i64, i64)> = p.units()?.iter().map(|u| (u.label, u.id)).collect();
            let units = pages.map(|s| pick(&numbers, &s)).transpose()?;
            let opt = StoryOptions { units, again, notes_only: notes };
            let (code, used) = story(&engine, &*p, opt, yes, apply, json, cancel.clone()).await?;
            if let Some(c) = comic.filter(|_| used) {
                let opt = RunOptions { letter_only: true, ..Default::default() };
                engine.run(c, opt, cancel, progress()).await?;
            }
            Ok(code)
        }
        Cmd::Glossary { project, cmd } => {
            let p = Project::open(&project)?;
            let mut g = p.glossary()?;
            match cmd {
                GlossaryCmd::List => g.iter().for_each(print_term),
                GlossaryCmd::Add { source, target, note } => {
                    g.retain(|t| t.source != source);
                    g.push(Term { source, target, note: note.unwrap_or_default() });
                    p.set_glossary(&g)?;
                }
                GlossaryCmd::Remove { source } => {
                    let n = g.len();
                    g.retain(|t| t.source != source);
                    ensure!(g.len() < n, "`{source}` is not in the glossary.");
                    p.set_glossary(&g)?;
                }
                GlossaryCmd::Suggest => {
                    let t = engine.suggest_terms(&p, cancel).await?;
                    t.iter().for_each(print_term);
                    println!("{} suggestions. Add one with: mtl glossary <project> add <source> <target>", t.len());
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Models { cmd } => models(&engine, cmd, &cancel).await,
        Cmd::Profiles { name: Some(n) } => {
            print!("{}", profiles.find(&n)?.to_toml());
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Profiles { name: None } => {
            for p in profiles.list() {
                let place = p.translate.remote_host()?.unwrap_or_else(|| "local".into());
                println!("{:<32} {} → {}  {} ({place})", p.name, p.source_lang, p.target_lang, p.translate.model);
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Keys { cmd } => {
            let full = |n: String| if is_reference(&n) { n } else { format!("keychain:manga-translator/{n}") };
            match cmd {
                KeysCmd::Set { name } => {
                    let r = full(name);
                    if r.starts_with("file:") {
                        println!("Warning: this stores the key unencrypted in {}.", home.join("keys.plaintext.json").display());
                    }
                    let key = rpassword::prompt_password(format!("Key for {r} (not shown): "))?;
                    ensure!(!key.trim().is_empty(), "No key was entered.");
                    engine.secrets.set(&r, &key)?;
                    println!("Stored. Use api_key_ref = \"{r}\" in a profile.");
                }
                KeysCmd::Check { name } => {
                    let r = full(name);
                    let found = engine.secrets.exists(&r);
                    println!("{r}: {}", if found { "stored" } else { "not stored" });
                    return Ok(if found { ExitCode::SUCCESS } else { ExitCode::FAILURE });
                }
                KeysCmd::Delete { name } => engine.secrets.set(&full(name), "")?,
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::Fonts => {
            engine.fonts().iter().for_each(|f| println!("{f}"));
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// How the story notes keep she, he or unknown.
fn gender_of(s: &str) -> Result<&'static str> {
    Ok(match s.trim().to_lowercase().as_str() {
        "she" => "woman",
        "he" => "man",
        "unknown" => "unknown",
        _ => bail!("`{s}` is not she, he or unknown."),
    })
}

/// Reads `NAME=she|he|unknown`; the name can be the original or the translated one.
fn genders(people: &[Character], who: &[String]) -> Result<Vec<(String, String)>> {
    who.iter()
        .map(|w| {
            let (name, gender) = w.split_once('=').context("Write it as NAME=she, NAME=he or NAME=unknown.")?;
            let gender = gender_of(gender)?;
            let name = name.trim();
            let c = people
                .iter()
                .find(|c| c.source_name == name || c.target_name.eq_ignore_ascii_case(name))
                .with_context(|| format!("Nobody in the story notes is called `{name}`."))?;
            Ok((c.source_name.clone(), gender.into()))
        })
        .collect()
}

/// Runs the check with its progress on standard error.
async fn check_story(engine: &Engine, p: &dyn StoryProject, opt: StoryOptions, cancel: CancellationToken) -> Result<StorySummary> {
    let part = if p.is_prose() { "parts" } else { "pages" };
    let on = |e: StoryEvent| match e {
        StoryEvent::Notes { place, done, total } => eprintln!("Reading the story on {place}: {}/{total}", done + 1),
        StoryEvent::Started { total, place } => eprintln!("Checking {total} {part} on {place}"),
        StoryEvent::UnitDone { done, total, error, .. } => {
            eprintln!("{done}/{total}{}", if error.is_some() { " failed" } else { "" })
        }
    };
    let s = engine.check_story(p, opt, &on, cancel).await?;
    if let Some(e) = &s.notes_error {
        eprintln!("The story notes could not be drafted: {e}");
    }
    Ok(s)
}

fn suggestion(x: &Suggestion, place: &str) -> String {
    let mut s = format!("{place} {}, line {}: {}\n  now:       {}\n", x.label, x.number, x.source, x.now);
    s.push_str(&format!("  suggested: {}{}\n", x.suggested, if x.recommended { "  [recommended]" } else { "" }));
    x.others.iter().for_each(|o| s.push_str(&format!("  or:        {o}\n")));
    s.push_str(&format!("  why:       {}\n", x.reason));
    if !x.speaker.is_empty() {
        s.push_str(&format!("  speaker:   {}, to {}\n", x.speaker, x.listener));
    }
    s
}

/// Also says whether lines were changed.
async fn story(
    engine: &Engine,
    p: &dyn StoryProject,
    opt: StoryOptions,
    yes: bool,
    apply: bool,
    as_json: bool,
    cancel: CancellationToken,
) -> Result<(ExitCode, bool)> {
    let missing = engine.missing_for_story(&p.profile()?)?;
    if !missing.is_empty() {
        println!("The story check needs files that are not downloaded yet.");
        download(engine, &missing, yes, &cancel).await?;
    }
    let notes_only = opt.notes_only;
    let (part, place) = if p.is_prose() { ("parts", "Chapter") } else { ("pages", "Page") };
    let s = check_story(engine, p, opt, cancel).await?;
    if notes_only || (s.drafted && !as_json) {
        println!("Story: {}", p.notes()?.summary);
        for c in p.people()? {
            let mark = match (c.is_settled(), c.proof.as_str()) {
                (false, _) => "  [a guess: settle it with --who]".to_string(),
                (true, "") => String::new(),
                (true, proof) => format!("  [proven by {proof}, in {}]", c.proof_line),
            };
            println!("  {} = {}  {}{mark}", c.source_name, c.target_name, c.details());
        }
        println!();
    }
    if notes_only {
        return Ok((if s.cancelled { ExitCode::from(130) } else { ExitCode::SUCCESS }, false));
    }
    let v = p.suggestions()?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        v.iter().for_each(|x| print!("{}", suggestion(x, place)));
    }
    let used: Vec<(i64, String)> =
        v.iter().filter(|x| apply && x.recommended && !s.cancelled).map(|x| (x.line, x.suggested.clone())).collect();
    if !used.is_empty() {
        p.use_suggestions(&used)?;
        eprintln!("{} recommended suggestions were used.", used.len());
    }
    // With --json, standard output is only the JSON.
    let say = |t: String| if as_json { eprintln!("{t}") } else { println!("{t}") };
    say(format!("{} suggestions. {} {part} checked in this run.", v.len(), s.checked));
    if s.missed > 0 {
        say(format!("{} lines got no usable answer.", s.missed));
    }
    for (n, e) in &s.failed {
        eprintln!("{place} {n}: {e}");
    }
    if s.cancelled {
        say("Stopped. Run the same command again to continue.".into());
        return Ok((ExitCode::from(130), false));
    }
    Ok((if s.failed.is_empty() { ExitCode::SUCCESS } else { ExitCode::from(2) }, !used.is_empty()))
}

fn parse_fit(s: &str) -> Result<(u32, u32)> {
    let (w, h) = s.split_once(['x', 'X']).with_context(|| format!("`{s}` is not WIDTHxHEIGHT, such as 1264x1680"))?;
    Ok((w.trim().parse()?, h.trim().parse()?))
}

fn default_profile() -> Profile {
    ProfileStore::starters().remove(0)
}

fn print_term(t: &Term) {
    println!("{} = {}{}", t.source, t.target, if t.note.is_empty() { String::new() } else { format!("  ({})", t.note) });
}

fn print_review(p: &Project) -> Result<()> {
    let prof = p.profile()?;
    for pg in p.pages()? {
        if p.output(pg.id, Stage::Typeset)?.is_none() {
            continue;
        }
        for r in p.regions(pg.id)? {
            for i in r.issues(&prof) {
                println!("Check page {}, region {}: {i}", pg.seq, r.seq);
            }
        }
    }
    Ok(())
}

fn open_or_create(
    engine: &Engine,
    input: &Path,
    project: Option<PathBuf>,
    profile: Option<&Profile>,
    cancel: &CancellationToken,
) -> Result<Project> {
    ensure!(input.exists(), "{} does not exist.", input.display());
    let dir = if input.join("project.db").is_file() {
        ensure!(project.is_none(), "{} is already a project; leave out --project.", input.display());
        input.to_path_buf()
    } else {
        let full = input.canonicalize()?;
        let stem = if full.is_dir() { full.file_name() } else { full.file_stem() }.context("input name")?;
        project.unwrap_or_else(|| input.with_file_name(format!("{} project", stem.to_string_lossy())))
    };
    if dir.join("project.db").is_file() {
        let p = Project::open(&dir)?;
        if let Some(x) = profile {
            p.set_profile(x)?;
        }
        // An earlier import may have been cut short before any page was saved.
        if p.pages()?.is_empty() && input != dir {
            add_pages(engine, &p, &[input.into()], cancel)?;
        }
        return Ok(p);
    }
    let p = Project::create(&dir, &profile.cloned().unwrap_or_else(default_profile))?;
    add_pages(engine, &p, &[input.into()], cancel)?;
    Ok(p)
}

fn add_pages(engine: &Engine, p: &Project, inputs: &[PathBuf], cancel: &CancellationToken) -> Result<()> {
    let bar = spinner();
    let r = import::import(p, inputs, engine.pdfium().as_deref(), cancel, &mut |n| {
        bar.set_message(format!("Importing: {n} pages"));
        bar.tick();
    });
    bar.finish_and_clear();
    let r = r?;
    r.warnings.iter().for_each(|w| eprintln!("{w}"));
    println!("Imported {} pages into {}", r.pages, p.dir().display());
    Ok(())
}

fn write_export(p: &Project, f: Fmt, out: Option<PathBuf>, force: bool, opts: &export::Options) -> Result<()> {
    let format = Format::from(f);
    let ext = format!("{format:?}").to_lowercase();
    let out = out.unwrap_or_else(|| {
        let what = export::what(p, opts).unwrap_or("translated");
        let base = format!("{} {what}", p.name().trim_end_matches(" project"));
        p.dir().with_file_name(if format.is_folder() || opts.by_chapter { base } else { format!("{base}.{ext}") })
    });
    let taken = if out.is_dir() { out.read_dir()?.next().is_some() } else { out.exists() };
    ensure!(force || !taken, "{} already exists. Use --force to replace it.", out.display());
    let r = export::export_with(p, format, &out, opts, &mut |_| {})?;
    if !r.originals.is_empty() {
        let l: Vec<String> = r.originals.iter().map(i64::to_string).collect();
        eprintln!("Not finished yet, exported as they were: pages {}", l.join(", "));
    }
    let parts = if r.chapters > 0 { format!(" in {} chapters", r.chapters) } else { String::new() };
    println!("Exported {} pages{parts} to {}", r.pages, r.path.display());
    Ok(())
}

fn page_ids(p: &Project, spec: &str) -> Result<Vec<i64>> {
    let ids = pick(&p.pages()?.iter().map(|x| (x.seq, x.id)).collect::<Vec<_>>(), spec)?;
    ensure!(!ids.is_empty(), "The project has no pages in {spec}.");
    Ok(ids)
}

/// IDs whose number is in a list such as "1-5,8".
fn pick(all: &[(i64, i64)], spec: &str) -> Result<Vec<i64>> {
    let mut want = Vec::new();
    for part in spec.split(',') {
        let (a, b) = part.split_once('-').unwrap_or((part, part));
        let n = |s: &str| s.trim().parse::<i64>().with_context(|| format!("`{part}` is not a page number"));
        want.push(n(a)?..=n(b)?);
    }
    Ok(all.iter().filter(|(n, _)| want.iter().any(|w| w.contains(n))).map(|(_, id)| *id).collect())
}

fn spinner() -> ProgressBar {
    ProgressBar::new_spinner().with_style(ProgressStyle::with_template("{spinner} {msg}").unwrap())
}

fn progress() -> Arc<dyn Fn(Event) + Send + Sync> {
    // Stages can overlap, so each has its own bar.
    let multi = indicatif::MultiProgress::new();
    let bars: Mutex<std::collections::HashMap<Stage, ProgressBar>> = Mutex::default();
    let plain = !std::io::stderr().is_terminal();
    Arc::new(move |e| {
        let mut bars = bars.lock().unwrap();
        match e {
            Event::StageStarted { stage, total, place } => {
                if plain {
                    eprintln!("{}: {total} pages on {place}", stage.as_str());
                    return;
                }
                let style = ProgressStyle::with_template("{prefix:>9} {bar:30} {pos}/{len} {elapsed} {msg}").unwrap();
                let b = multi.add(ProgressBar::new(total as u64).with_style(style).with_prefix(stage.as_str()));
                b.set_message(place);
                b.tick();
                bars.insert(stage, b);
            }
            Event::PageDone { stage, done, total, error, .. } => match bars.get(&stage) {
                Some(b) => b.set_position(done as u64),
                None => eprintln!("{} {done}/{total}{}", stage.as_str(), if error.is_some() { " failed" } else { "" }),
            },
            Event::StageFinished { stage } => {
                if let Some(b) = bars.get(&stage) {
                    b.finish();
                }
            }
            Event::Finished { .. } => bars.values().filter(|b| !b.is_finished()).for_each(|b| b.abandon()),
        }
    })
}

fn size(b: u64) -> String {
    if b >= 1 << 30 {
        format!("{:.1} GB", b as f64 / (1u64 << 30) as f64)
    } else {
        format!("{:.0} MB", (b as f64 / (1u64 << 20) as f64).max(1.0))
    }
}

async fn download(engine: &Engine, ids: &[String], yes: bool, cancel: &CancellationToken) -> Result<()> {
    let store = &engine.store;
    let mut total = 0;
    for id in ids {
        let e = store.entry(id)?;
        total += e.size();
        println!("\n{} ({})", e.name, size(e.size()));
        println!("  licence: {}  {}", e.license, e.license_url);
        if !e.note.is_empty() {
            println!("  {}", e.note);
        }
        for f in &e.files {
            println!("  {} from {}, {}", f.name(), f.host(), size(f.size_bytes));
        }
    }
    if !yes {
        ensure!(std::io::stdin().is_terminal(), "Add --yes to download without a question.");
        print!("\nDownload {} in total? [y/N] ", size(total));
        std::io::stdout().flush()?;
        let mut s = String::new();
        std::io::stdin().read_line(&mut s)?;
        ensure!(matches!(s.trim().to_lowercase().as_str(), "y" | "yes"), "Nothing was downloaded.");
    }
    for id in ids {
        let style = ProgressStyle::with_template("{msg:40} {bar:30} {bytes}/{total_bytes} {eta}").unwrap();
        let bar = ProgressBar::new(0).with_style(style);
        store
            .download(id, cancel, |p| {
                bar.set_message(p.file.clone());
                bar.set_length(p.total);
                bar.set_position(p.done);
            })
            .await?;
        bar.finish_and_clear();
        println!("{id}: downloaded and checked");
    }
    Ok(())
}

async fn models(engine: &Engine, cmd: ModelsCmd, cancel: &CancellationToken) -> Result<ExitCode> {
    let store = &engine.store;
    match cmd {
        ModelsCmd::List { json: true } => {
            for e in store.entries() {
                let o = serde_json::json!({
                    "id": e.id, "kind": kind(e.stage), "size": e.size(),
                    "installed": store.is_installed(&e.id), "bundled": store.is_bundled(&e.id), "license": e.license,
                });
                println!("{o}");
            }
        }
        ModelsCmd::List { json: false } => {
            for e in store.entries() {
                let mark = if store.is_installed(&e.id) { "installed" } else { "" };
                println!("{:<32} {:<10} {:>8}  {:<9}  {}", e.id, kind(e.stage), size(e.size()), mark, e.license);
            }
            println!("\nFolder: {}", engine.home.join("models").display());
        }
        ModelsCmd::Download { ids, yes } => download(engine, &ids, yes, cancel).await?,
        ModelsCmd::Verify { ids } => {
            let ids: Vec<String> = if ids.is_empty() {
                store.entries().iter().filter(|e| store.dir(&e.id).is_dir()).map(|e| e.id.clone()).collect()
            } else {
                ids
            };
            let mut bad = 0;
            for id in ids {
                match store.verify(&id) {
                    Ok(()) => println!("{id}: OK"),
                    Err(e) => {
                        bad += 1;
                        println!("{id}: FAILED: {e:#}");
                    }
                }
            }
            if bad > 0 {
                return Ok(ExitCode::FAILURE);
            }
        }
        ModelsCmd::Delete { id, yes } => {
            let e = store.entry(&id)?;
            if !yes {
                bail!("This deletes {} ({}). Add --yes to confirm.", e.name, size(e.size()));
            }
            store.delete(&id)?;
            println!("Deleted {id}.");
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn kind(k: Kind) -> &'static str {
    match k {
        Kind::Detect => "detect",
        Kind::TextMask => "text mask",
        Kind::Ocr => "ocr",
        Kind::Translate => "translate",
        Kind::Inpaint => "inpaint",
        Kind::Review => "review",
        Kind::Runtime => "runtime",
    }
}
