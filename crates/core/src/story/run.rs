//! Runs the story check: one model, unit after unit, each saved as it is done.

use std::{collections::BTreeMap, sync::Arc};

use anyhow::{ensure, Result};
use mt_backends::{
    chat::Chat,
    netgate::NetGate,
    translate::{Character, Prompts},
    BackendError,
};
use serde::Serialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::{
    ask::Asker,
    check::{label, listing, Story},
    notes::{draft_notes, merge},
    store::{Record, StoryProject},
    verdict::RECOMMEND,
    Brief, Unit,
};
use crate::{
    profile::{Profile, TranslateBackend},
    translation::Session,
    util::{now, sha256},
    Engine,
};

/// Raised when units have to be checked again, because the rules or the
/// requests changed. Replies to requests that stay the same are still used.
const VERSION: u32 = 1;

pub const NOT_YET: &str = "The story check works for English translations only, for now.";

#[derive(Clone, Default)]
pub struct StoryOptions {
    /// Unit IDs; `None` means all.
    pub units: Option<Vec<i64>>,
    /// Ask again about units whose text and notes have not changed.
    pub again: bool,
    /// Only draft the story notes, even if there are some.
    pub notes_only: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum StoryEvent {
    /// The model reads the text to write the notes: how many parts it has
    /// read, and how many there are at most.
    Notes { place: String, done: usize, total: usize },
    Started { total: usize, place: String },
    UnitDone { unit: i64, done: usize, total: usize, error: Option<String> },
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct StorySummary {
    /// Units checked in this run.
    pub checked: usize,
    /// Suggestions waiting for the user.
    pub open: usize,
    /// Page or chapter number and what went wrong.
    pub failed: Vec<(i64, String)>,
    /// Lines the model gave no usable answer for.
    pub missed: usize,
    /// Notes were drafted in this run.
    pub drafted: bool,
    pub notes_error: Option<String>,
    pub cancelled: bool,
    pub egress: serde_json::Value,
}

/// What the app shows before a check.
#[derive(Debug, Clone, Serialize)]
pub struct StoryState {
    /// Why it cannot run for this project, if it cannot.
    pub unavailable: Option<String>,
    pub source_lang: String,
    pub notes: super::Notes,
    pub people: Vec<Character>,
    /// Units with something to check, and those of them not checked yet or
    /// changed since.
    pub total: usize,
    pub due: usize,
    /// Lines in the units that are due.
    pub lines: usize,
    /// Registry IDs to download first.
    pub missing: Vec<String>,
}

/// The check so far knows the words of English only.
pub fn supports(target_lang: &str) -> bool {
    target_lang.split('-').next() == Some("en")
}

fn brief(b: &dyn StoryProject) -> Result<Brief> {
    Ok(Brief { notes: b.notes()?, characters: b.people()?, prose: b.is_prose() })
}

/// The units with text.
fn units(b: &dyn StoryProject) -> Result<Vec<Unit>> {
    let mut v = b.units()?;
    v.retain(|u| !u.lines.is_empty());
    Ok(v)
}

/// What stays the same for a whole run.
struct Run<'a> {
    b: &'a dyn StoryProject,
    p: &'a Profile,
    prompts: &'a Prompts,
    /// The model and its server.
    model: String,
}

impl<'a> Run<'a> {
    fn new(b: &'a dyn StoryProject, p: &'a Profile, prompts: &'a Prompts) -> Self {
        let r = &p.review;
        Self { b, p, prompts, model: json!([r.backend, r.model, r.base_url]).to_string() }
    }

    fn story<'s>(&'s self, brief: &'s Brief, units: &'s [Unit]) -> Story<'s> {
        Story { prompts: self.prompts, source_lang: &self.p.source_lang, brief, units }
    }

    /// The record a new check of unit `i` will leave, or `None` if the unit is
    /// up to date.
    fn due(&self, story: &Story<'_>, i: usize) -> Result<Option<Record>> {
        let unit = &story.units[i];
        let now: BTreeMap<i64, String> =
            unit.lines.iter().filter(|l| l.is_checked()).map(|l| (l.id, l.current.clone())).collect();
        if now.is_empty() {
            return Ok(None);
        }
        let near = |k: Option<usize>| k.and_then(|k| story.units.get(k)).map(listing);
        let ids: Vec<String> = unit.lines.iter().map(|l| label(unit, l)).collect();
        let t = self.prompts;
        let inputs = json!([
            VERSION, RECOMMEND, story.source_lang, story.brief.prose, ids, near(i.checked_sub(1)), near(Some(i)), near(Some(i + 1)),
            story.notes_with(|_| ""), t.story_choose, t.story_judge, t.story_fix, self.model
        ]);
        let hash = sha256(inputs.to_string().as_bytes());
        let people: Vec<_> =
            story.brief.characters.iter().map(|c| json!([c.source_name, c.gender, c.is_settled()])).collect();
        let people = sha256(json!(people).to_string().as_bytes());
        // Lines the user has changed since do not matter; new ones do.
        let same = |r: &Record| r.hash == hash && now.iter().all(|(id, t)| r.asked.get(id) == Some(t));
        let old = self.b.checked(unit.id, &self.p.target_lang)?.filter(same);
        if old.as_ref().is_some_and(|r| !r.gendered || r.people == people) {
            return Ok(None);
        }
        // The same lines as before, so that the replies to them can be used.
        Ok(Some(Record { hash, people, gendered: false, asked: old.map(|r| r.asked).unwrap_or(now) }))
    }

    /// Checks unit `i` if it is due, and returns how many lines got no answer.
    /// Without `chat`, kept replies must do.
    async fn check(
        &self,
        chat: Option<&dyn Chat>,
        brief: &Brief,
        all: &[Unit],
        i: usize,
    ) -> mt_backends::Result<Option<usize>> {
        let story = self.story(brief, all);
        let unit = all[i].id;
        let Some(mut record) = self.due(&story, i)? else { return Ok(None) };
        let lang = &self.p.target_lang;
        let ask = Asker { chat, project: self.b, unit, lang, hash: &record.hash, model: &self.model };
        let done = story.check(&ask, i, &record.asked).await?;
        record.gendered = done.gendered;
        // The user may have edited or used lines while the model worked.
        let fresh = match chat {
            Some(_) => units(self.b)?.into_iter().find(|u| u.id == unit),
            None => Some(all[i].clone()),
        };
        if let Some(fresh) = fresh {
            self.b.save_check(&fresh, lang, &record, &done.found)?;
        }
        Ok(Some(done.missed))
    }

    /// Checks what can be checked without the model, and returns how many
    /// units that were and the units left over.
    async fn from_kept(&self, chosen: &[i64]) -> Result<(usize, Vec<i64>)> {
        let (brief, all) = (brief(self.b)?, units(self.b)?);
        let (mut done, mut left) = (0, Vec::new());
        for i in (0..all.len()).filter(|i| chosen.contains(&all[*i].id)) {
            match self.check(None, &brief, &all, i).await {
                Ok(r) => done += usize::from(r.is_some()),
                Err(_) => left.push(all[i].id),
            }
        }
        Ok((done, left))
    }

    /// Asks about one unit, going by what is in the project now.
    async fn check_now(&self, chat: &dyn Chat, unit: i64) -> mt_backends::Result<Option<usize>> {
        let (brief, all) = (brief(self.b)?, units(self.b)?);
        match all.iter().position(|u| u.id == unit) {
            Some(i) => self.check(Some(chat), &brief, &all, i).await,
            None => Ok(None),
        }
    }

    async fn draft(&self, session: &Session, on: &(dyn Fn(StoryEvent) + Send + Sync), s: &mut StorySummary) -> Result<()> {
        let (brief, all) = (brief(self.b)?, units(self.b)?);
        let tr = session.translator();
        let lang = &self.p.target_lang;
        let ask = Asker { chat: Some(tr.chat()), project: self.b, unit: 0, lang, hash: "notes", model: &self.model };
        let part = |done, total| on(StoryEvent::Notes { place: session.place.clone(), done, total });
        match draft_notes(&ask, &self.story(&brief, &all), &part).await {
            Ok(Some(d)) => {
                // Read again: the user may have typed notes meanwhile.
                let (notes, people) = merge(&self.b.notes()?, &self.b.people()?, &d, now());
                self.b.save_notes(&notes)?;
                self.b.save_people(&people)?;
                // They were kept in case of a stop only.
                self.b.forget_checks(&[0], lang)?;
                s.drafted = true;
            }
            // The check still works without notes; they are tried again next time.
            Ok(None) => s.notes_error = Some("the model gave no usable answer".into()),
            Err(e @ BackendError::Http { .. }) => s.notes_error = Some(e.to_string()),
            Err(e) => return Err(e.into()),
        }
        Ok(())
    }

    async fn ask(
        &self,
        due: &[i64],
        session: &mut Session,
        on: &(dyn Fn(StoryEvent) + Send + Sync),
        cancel: &CancellationToken,
        s: &mut StorySummary,
    ) -> Result<()> {
        if due.is_empty() {
            return Ok(());
        }
        let total = due.len();
        on(StoryEvent::Started { total, place: session.place.clone() });
        let mut restarted = false;
        for (done, &unit) in due.iter().enumerate() {
            let reply = loop {
                ensure!(!cancel.is_cancelled(), "Cancelled");
                let tr = session.translator();
                match self.check_now(tr.chat(), unit).await {
                    Err(BackendError::Connect { .. }) if !restarted && session.crashed() => {
                        restarted = true;
                        tracing::warn!("llama-server stopped; restarting it once");
                        session.restart().await?;
                    }
                    r => break r,
                }
            };
            let error = match reply {
                Ok(missed) => {
                    s.missed += missed.unwrap_or(0);
                    s.checked += 1;
                    None
                }
                Err(e) if e.is_fatal() || matches!(e, BackendError::Connect { .. }) => return Err(e.into()),
                Err(e) => {
                    let label = units(self.b)?.iter().find(|u| u.id == unit).map_or(0, |u| u.label);
                    s.failed.push((label, e.to_string()));
                    Some(e.to_string())
                }
            };
            on(StoryEvent::UnitDone { unit, done: done + 1, total, error });
        }
        Ok(())
    }
}

impl Engine {
    /// Registry IDs the story check needs that are not installed.
    pub fn missing_for_story(&self, p: &Profile) -> Result<Vec<String>> {
        if p.review.backend != TranslateBackend::LlamaServer {
            return Ok(Vec::new());
        }
        let need = [p.review.model.clone(), self.store.runtime("llama-server")?.id.clone()];
        Ok(need
            .into_iter()
            .filter(|id| !std::path::Path::new(id).is_absolute() && !self.store.is_installed(id))
            .collect())
    }

    pub fn story_state(&self, b: &dyn StoryProject) -> Result<StoryState> {
        let p = b.profile()?;
        let prompts = Prompts::load(Some(&self.home.join("prompts")));
        let run = Run::new(b, &p, &prompts);
        let (brief, all) = (brief(b)?, units(b)?);
        let story = run.story(&brief, &all);
        let (mut total, mut due, mut lines) = (0, 0, 0);
        for (i, u) in all.iter().enumerate() {
            let n = u.lines.iter().filter(|l| l.is_checked()).count();
            total += usize::from(n > 0);
            if run.due(&story, i)?.is_some() {
                due += 1;
                lines += n;
            }
        }
        Ok(StoryState {
            unavailable: (!supports(&p.target_lang)).then(|| NOT_YET.into()),
            missing: self.missing_for_story(&p)?,
            source_lang: p.source_lang.clone(),
            people: brief.characters,
            notes: brief.notes,
            total,
            due,
            lines,
        })
    }

    /// Applies what the user said about the characters to the units checked
    /// already, as far as that needs no new replies. Does nothing while
    /// another job runs; the next check does the same.
    pub async fn refresh_story(&self, b: &dyn StoryProject) -> Result<()> {
        let Ok(_one) = self.busy.try_lock() else { return Ok(()) };
        let p = b.profile()?;
        if !supports(&p.target_lang) {
            return Ok(());
        }
        let prompts = Prompts::load(Some(&self.home.join("prompts")));
        let mut checked = Vec::new();
        for u in units(b)? {
            if b.checked(u.id, &p.target_lang)?.is_some() {
                checked.push(u.id);
            }
        }
        Run::new(b, &p, &prompts).from_kept(&checked).await?;
        Ok(())
    }

    /// Checks the units that changed since they were last checked. The first
    /// run drafts the story notes.
    pub async fn check_story(
        &self,
        b: &dyn StoryProject,
        opt: StoryOptions,
        on: &(dyn Fn(StoryEvent) + Send + Sync),
        cancel: CancellationToken,
    ) -> Result<StorySummary> {
        // The translator's server is closed by the job that holds this lock,
        // so two language models are never in memory together.
        let _one = self.busy.lock().await;
        let p = b.profile()?;
        p.validate()?;
        ensure!(opt.notes_only || supports(&p.target_lang), NOT_YET);
        let all = units(b)?;
        ensure!(!all.is_empty(), "There is no text yet. Translate some pages first.");
        let chosen: Vec<i64> = all
            .iter()
            .filter(|u| !opt.notes_only && u.lines.iter().any(|l| l.is_checked()))
            .map(|u| u.id)
            .filter(|id| opt.units.as_ref().is_none_or(|v| v.contains(id)))
            .collect();
        ensure!(opt.notes_only || !chosen.is_empty(), "There are no translated lines to check.");
        if opt.again {
            b.forget_checks(&chosen, &p.target_lang)?;
        }

        let prompts = Prompts::load(Some(&self.home.join("prompts")));
        let run = Run::new(b, &p, &prompts);
        let mut s = StorySummary::default();
        let draft = opt.notes_only || b.notes()?.drafted_at.is_empty();
        let mut due = Vec::new();
        if !draft {
            (s.checked, due) = run.from_kept(&chosen).await?;
        }
        if draft || !due.is_empty() {
            let gate = Arc::new(NetGate::for_run(p.local_only));
            let id = b.start_run(&p.for_review())?;
            let result: Result<()> = async {
                let mut session = Session::open(
                    &p.for_review(), &self.store, &self.secrets, &self.home, &b.logs(), gate.clone(), &cancel, true,
                )
                .await?;
                let r: Result<()> = async {
                    if draft {
                        run.draft(&session, on, &mut s).await?;
                        (s.checked, due) = run.from_kept(&chosen).await?;
                    }
                    run.ask(&due, &mut session, on, &cancel, &mut s).await
                }
                .await;
                session.close().await;
                r
            }
            .await;
            s.egress = json!(gate.egress());
            b.finish_run(id, &s.egress)?;
            s.cancelled = cancel.is_cancelled();
            if !s.cancelled {
                result?;
            }
            // Someone's gender may have been confirmed while the model worked.
            run.from_kept(&chosen).await?;
        }
        s.open = b.suggestions()?.len();
        Ok(s)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use serde_json::Value;

    use super::*;
    use crate::{
        project::{Output, Project, Region, RegionKind, Stage},
        testing::{chat_server, raw_server, system, user, Seen},
    };

    struct Setup {
        _dir: tempfile::TempDir,
        engine: Engine,
        project: Project,
        pages: Vec<i64>,
        seen: Seen,
    }

    /// Which of the five requests this is.
    fn step(v: &Value) -> &'static str {
        let s = system(v);
        [
            ("write story notes", "notes"),
            ("settle one question", "gender"),
            ("open choices in brackets", "choose"),
            ("You check one line", "judge"),
            ("You correct one line", "fix"),
        ]
        .iter()
        .find(|(text, _)| s.contains(text))
        .map(|x| x.1)
        .unwrap()
    }

    fn after<'a>(text: &'a str, mark: &str) -> &'a str {
        text.split_once(mark).unwrap().1
    }

    /// A model that thinks every "his" and "her" is about Reiko. `proof` is
    /// what it says about her gender.
    fn reply_with(v: &Value, proof: &str, gender: &str) -> String {
        let text = user(v);
        match step(v) {
            "notes" => json!({
                "characters": [{"ja": "玲子", "en": "Reiko", "gender_evidence": "none", "gender": gender,
                                "speech": "calm", "relations": "engaged to Akira."}],
                "summary": "Reiko is engaged to Akira."})
            .to_string(),
            "gender" => {
                json!({"characters": [{"name": "玲子 (Reiko)", "also_called": "", "proof": proof, "gender": gender}]}).to_string()
            }
            "choose" => {
                let lines: Vec<&str> = after(text, "to complete:\n").lines().collect();
                let done = |l: &[&str]| {
                    let id = l[0].split(' ').next().unwrap();
                    let mut open = l[1].trim_start();
                    let mut out = String::new();
                    while let Some((before, rest)) = open.split_once('[') {
                        let (options, rest) = rest.split_once(']').unwrap();
                        let pick = options.split('/').find(|w| w.eq_ignore_ascii_case("her")).unwrap_or("I");
                        out.push_str(before);
                        out.push_str(pick);
                        open = rest;
                    }
                    format!("{id} | Reiko > nobody | {out}{open}")
                };
                lines.chunks(2).map(done).collect::<Vec<_>>().join("\n")
            }
            "judge" => {
                let letter = after(text, "Line to check").lines().find(|l| l.to_lowercase().contains(" her ")).unwrap().split(':').next().unwrap();
                json!({"speaker": "Reiko", "reason": "It is Reiko's.", "who": "Reiko", "choice": letter}).to_string()
            }
            _ => json!({"en": after(text, "With only that swapped: ")}).to_string(),
        }
    }

    fn reply(v: &Value) -> String {
        reply_with(v, "\"彼女の人\"", "female")
    }

    fn setup(answer: impl Fn(&Value) -> String + Send + 'static) -> Setup {
        open_on(chat_server(answer))
    }

    /// Three translated pages. On each, "his" is wrong, "her" is fine, and a
    /// third line names nobody.
    fn open_on((url, seen): (String, Seen)) -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::new(dir.path().join("home")).unwrap();
        let mut p = Profile::default();
        p.review.backend = TranslateBackend::OpenaiCompat;
        p.review.base_url = Some(url);
        p.review.model = "test".into();
        let project = Project::create(&dir.path().join("p"), &p).unwrap();
        let out = Output { input_hash: "h".into(), model_id: "m".into(), status: "ok".into(), error: None, finished_at: now() };
        let mut pages = Vec::new();
        for n in 1..=3 {
            let id = project.add_page(&format!("source/000{n}.png"), None, (100, 100), "x", None).unwrap();
            let r = |source: &str, target: &str, y| Region {
                source_text: format!("{source}{n}"),
                target_text: target.into(),
                ..Region::new(RegionKind::BubbleText, [1, y, 20, 20])
            };
            let rows =
                [r("婚約者だ", "That's his ring.", 1), r("彼女の人", "Not her ring.", 30), r("行こう", "Off to town.", 60)];
            project.commit_detection(id, &rows, &out).unwrap();
            project.set_output(id, Stage::Translate, &out).unwrap();
            pages.push(id);
        }
        Setup { _dir: dir, engine, project, pages, seen }
    }

    impl Setup {
        async fn check(&self, opt: StoryOptions) -> StorySummary {
            self.engine.check_story(&self.project, opt, &|_| {}, CancellationToken::new()).await.unwrap()
        }
        /// The requests since the last call.
        fn asked(&self) -> String {
            let seen = std::mem::take(&mut *self.seen.lock().unwrap());
            seen.iter().map(step).collect::<Vec<_>>().join(" ")
        }
        fn open(&self) -> Vec<(i64, String, bool)> {
            self.project.suggestions().unwrap().into_iter().map(|s| (s.label, s.suggested, s.recommended)).collect()
        }
        fn pages(&self) -> Vec<i64> {
            self.open().iter().map(|x| x.0).collect()
        }
        fn due(&self) -> usize {
            self.engine.story_state(&self.project).unwrap().due
        }
        fn edit(&self, page: usize, line: usize, f: impl Fn(&mut Region)) {
            self.project.edit(self.pages[page], "x", |v| { f(&mut v[line]); Ok(()) }).unwrap();
        }
    }

    const PAGE: &str = "choose choose judge judge fix";

    #[tokio::test]
    async fn a_check_drafts_notes_and_suggests_lines() {
        let s = setup(reply);
        let state = s.engine.story_state(&s.project).unwrap();
        assert_eq!((state.due, state.lines), (3, 9));
        let events = Mutex::new(Vec::new());
        let on = |e: StoryEvent| events.lock().unwrap().push(serde_json::to_value(e).unwrap());
        let sum = s.engine.check_story(&s.project, StoryOptions::default(), &on, CancellationToken::new()).await.unwrap();
        assert_eq!((sum.checked, sum.open, sum.missed, sum.failed.len(), sum.drafted), (3, 3, 0, 0, true));
        let types: Vec<String> = events.lock().unwrap().iter().map(|e| e["type"].as_str().unwrap().into()).collect();
        assert_eq!(types, ["notes", "notes", "started", "unit-done", "unit-done", "unit-done"]);

        let seen = s.seen.lock().unwrap().clone();
        assert_eq!(s.asked(), format!("notes gender {PAGE} {PAGE} {PAGE}"));
        let first = &seen[7];
        assert_eq!((first["temperature"].as_f64(), first["top_logprobs"].as_i64()), (Some(0.0), Some(20)));
        assert_eq!(first["chat_template_kwargs"]["enable_thinking"], false);
        let grammar = first["grammar"].as_str().unwrap();
        assert!(grammar.starts_with(r#"root ::= "2.1 | " nm " > " nm " | " "That's " ("my" | "your" | "his""#), "{grammar}");
        let text = user(first);
        assert!(text.contains("Reiko (玲子) - she/her. engaged to Akira. Speech: calm\nStory: Reiko is engaged to Akira."), "{text}");
        assert!(text.contains("Previous page:\n1.1 婚約者だ1") && text.contains("Next page:\n3.1 婚約者だ3"));
        // Which word stood there is not said.
        assert!(text.contains("2.1 婚約者だ2\n   That's [my/your/his/her/its/our/their] ring.") && !text.contains("his ring"));
        assert!(user(&seen[8]).contains("[their/our/its/her/his/your/my]"), "the second time in reverse");

        let v = s.project.suggestions().unwrap();
        assert_eq!((v[0].label, v[0].number, v[0].source.as_str(), v[0].now.as_str()), (1, 1, "婚約者だ1", "That's his ring."));
        assert_eq!((v[0].suggested.as_str(), v[0].reason.as_str()), ("That's her ring.", "It is Reiko's."));
        assert_eq!((v[0].speaker.as_str(), v[0].listener.as_str(), v[0].recommended), ("Reiko", "nobody", RECOMMEND));
        let c = &s.project.characters().unwrap()[0];
        assert_eq!((c.drafted.join(" "), c.gender.as_str(), c.proof.as_str()), ("name gender about".into(), "woman", "彼女の人"));
        assert_eq!(c.proof_line, "1.2 彼女の人1");
        assert_eq!(s.project.regions(s.pages[0]).unwrap()[0].target_text, "That's his ring.", "nothing is replaced");
    }

    #[tokio::test]
    async fn a_guessed_gender_is_only_worth_a_look_until_the_user_settles_it() {
        let s = setup(|v| reply_with(v, "none", "female"));
        s.check(StoryOptions::default()).await;
        assert_eq!(s.open()[0], (1, "That's her ring.".into(), false));
        s.asked();
        // Confirmed: the kept replies are enough.
        let settle = |g: &str| s.project.settle(&[("玲子".into(), g.into())]).unwrap();
        settle("woman");
        assert_eq!(s.due(), 3);
        s.engine.refresh_story(&s.project).await.unwrap();
        assert_eq!((s.due(), s.asked().as_str()), (0, ""));
        assert_eq!(s.open()[0], (1, "That's her ring.".into(), RECOMMEND));
        // A page about nobody in particular stays as it is.
        s.edit(0, 0, |r| r.target_text = "A ring.".into());
        s.edit(0, 1, |r| r.target_text = "Another ring.".into());
        s.check(StoryOptions::default()).await;
        assert_eq!(s.asked(), "", "nothing to choose on page 1 now");
        // Someone else after all: the other pages are asked about anew.
        settle("man");
        s.engine.refresh_story(&s.project).await.unwrap();
        assert_eq!(s.due(), 2);
        s.check(StoryOptions::default()).await;
        assert!(s.asked().starts_with("choose choose"));
        assert!(!s.open().iter().any(|x| x.2), "the notes say he: {:?}", s.open());
        // And back again, for which the replies are still there.
        settle("woman");
        s.engine.refresh_story(&s.project).await.unwrap();
        assert_eq!((s.due(), s.asked().as_str(), s.pages()), (0, "", vec![2, 3]));
        assert!(s.project.settle(&[("誰".into(), "man".into())]).is_err());
    }

    #[tokio::test]
    async fn only_changed_pages_are_asked_about_again() {
        let s = setup(reply);
        s.check(StoryOptions::default()).await;
        s.asked();
        let sum = s.check(StoryOptions::default()).await;
        assert_eq!((s.asked().as_str(), sum.checked, sum.open), ("", 0, 3));
        // A new translation is checked, the user's own is not.
        s.edit(0, 1, |r| r.target_text = "My ring?".into());
        assert_eq!(s.due(), 1);
        assert_eq!(s.check(StoryOptions::default()).await.checked, 1);
        assert_eq!(s.asked(), PAGE, "what was asked about the first line is kept");
        s.edit(0, 1, |r| { r.target_text = "Our ring?".into(); r.target_edited = true });
        assert_eq!(s.due(), 0);
        // The original of page 3 changed: page 2 shows it as well.
        s.edit(2, 0, |r| r.source_text = "違う".into());
        assert_eq!(s.due(), 2);
        s.check(StoryOptions::default()).await;
        s.asked();
        s.check(StoryOptions { again: true, units: Some(vec![s.pages[1]]), ..Default::default() }).await;
        assert_eq!(s.asked(), PAGE);
        // Notes are part of every page's inputs.
        s.project.edit_notes("Something else.", "").unwrap();
        assert_eq!(s.due(), 3);
        assert!(!s.check(StoryOptions::default()).await.drafted);
    }

    #[tokio::test]
    async fn suggestions_follow_their_line_and_the_users_choice() {
        let s = setup(reply);
        // A line the user typed is never checked.
        s.edit(0, 0, |r| { r.target_text = "Look, his ring.".into(); r.target_edited = true });
        s.check(StoryOptions::default()).await;
        assert_eq!(s.pages(), [2, 3]);

        // Used, edited first by the user: an ordinary edit that can be undone.
        let line = s.project.suggestions().unwrap()[0].line;
        assert_eq!(s.project.use_suggestions(&[(line, "Her ring!".into())]).unwrap(), [s.pages[1]]);
        let r = &s.project.regions(s.pages[1]).unwrap()[0];
        assert_eq!((r.target_text.as_str(), r.target_edited), ("Her ring!", true));
        assert_eq!((s.pages(), s.due()), (vec![3], 0));
        assert_eq!(s.project.undo(false).unwrap().unwrap().1, "Use suggestion");
        assert_eq!(s.pages(), [2, 3], "undone, so it is open again");

        // Kept: gone for good, even when everything is checked again.
        s.project.keep(line).unwrap();
        s.check(StoryOptions { again: true, ..Default::default() }).await;
        assert_eq!(s.pages(), [3]);
        // Hidden while the line reads differently.
        s.edit(2, 0, |r| r.target_text = "Off we go.".into());
        assert!(s.open().is_empty());
        s.project.undo(false).unwrap();
        assert_eq!(s.open().len(), 1);
        // Every language has its own.
        s.project.switch_language("es").unwrap();
        assert!(s.open().is_empty());
        let e = s.engine.check_story(&s.project, StoryOptions::default(), &|_| {}, CancellationToken::new()).await;
        assert_eq!(e.unwrap_err().to_string(), NOT_YET);
        s.project.switch_language("en").unwrap();
        assert_eq!(s.open().len(), 1);
        assert!(s.project.use_suggestions(&[(line, " ".into())]).is_err());
    }

    #[tokio::test]
    async fn stopping_is_prompt_and_the_next_run_carries_on() {
        let cancel = CancellationToken::new();
        let (c, n) = (cancel.clone(), Mutex::new(0));
        let s = setup(move |v| {
            let mut n = n.lock().unwrap();
            *n += 1;
            if *n == 10 {
                // The user presses Stop in the middle of page 2.
                c.cancel();
                std::thread::sleep(std::time::Duration::from_secs(3));
            }
            reply(v)
        });
        let t = std::time::Instant::now();
        let sum = s.engine.check_story(&s.project, StoryOptions::default(), &|_| {}, cancel).await.unwrap();
        assert!(sum.cancelled && t.elapsed().as_secs() < 3, "{:?}", t.elapsed());
        assert_eq!((sum.checked, sum.open), (1, 1));
        s.asked();
        // As after closing the app: the project is opened again.
        let project = Project::open(s.project.dir()).unwrap();
        let sum = s.engine.check_story(&project, StoryOptions::default(), &|_| {}, CancellationToken::new()).await.unwrap();
        assert_eq!((sum.checked, sum.open), (2, 3));
        assert_eq!(s.asked(), format!("judge judge fix {PAGE}"), "both choices on page 2 were kept");
    }

    #[tokio::test]
    async fn a_page_that_fails_is_reported_and_the_rest_goes_on() {
        let s = open_on(raw_server(|v| {
            if step(v) == "choose" && user(v).contains("2.1 婚約者だ2\n   ") {
                return (400, json!({"error": {"message": "the request exceeds the available context size"}}));
            }
            let text = reply(v);
            let words: Vec<Value> = text
                .split_inclusive(' ')
                .map(|w| json!({"token": w, "top_logprobs": [{"token": w, "logprob": -0.01}]}))
                .collect();
            (200, json!({"choices": [{"message": {"content": text}, "logprobs": {"content": words}}]}))
        }));
        let sum = s.check(StoryOptions::default()).await;
        assert_eq!((sum.checked, sum.failed.len(), sum.failed[0].0), (2, 1, 2));
        assert_eq!((s.pages(), s.due()), (vec![1, 3], 1));
    }

    #[tokio::test]
    async fn a_server_that_cannot_run_the_check_is_named_as_the_reason() {
        let ok = |v: &Value| json!({"choices": [{"message": {"content": reply(v)}}]});
        let refuses = |_: &Value| (400, json!({"error": {"message": "Unrecognized key: grammar"}}));
        let no_logprobs = move |v: &Value| (200, ok(v));
        // Free text instead of the lines asked for.
        let ignores = move |v: &Value| {
            let mut r = ok(v);
            if step(v) == "choose" {
                r["choices"][0]["logprobs"]["content"] = json!([{"token": "Sure!", "top_logprobs": [{"token": "Sure!", "logprob": 0.0}]}]);
            }
            (200, r)
        };
        for server in [raw_server(refuses), raw_server(no_logprobs), raw_server(ignores)] {
            let s = open_on(server);
            let e = s.engine.check_story(&s.project, StoryOptions::default(), &|_| {}, CancellationToken::new()).await;
            let e = e.unwrap_err().to_string();
            assert!(e.starts_with("This server cannot run the story check") && e.contains("llama.cpp"), "{e}");
            assert!(s.open().is_empty());
        }
    }

    #[tokio::test]
    async fn the_story_check_stays_on_this_computer() {
        let s = setup(reply);
        let mut p = s.project.profile().unwrap();
        p.local_only = false;
        p.review.base_url = Some("http://192.0.2.1:9/v1".into());
        assert!(s.project.set_profile(&p).unwrap_err().to_string().contains("this computer"));
        assert!(s.engine.story_state(&s.project).unwrap().missing.is_empty());
        let default = Profile::default();
        assert!(s.engine.missing_for_story(&default).unwrap().contains(&default.review.model));
    }

    #[tokio::test]
    async fn novels_are_checked_too() {
        use crate::novel::{read, Kind, Novel};
        let s = setup(reply);
        let dir = tempfile::tempdir().unwrap();
        let n = Novel::create(dir.path(), &s.project.profile().unwrap(), "").unwrap();
        let blocks = vec![(Kind::P, "婚約者だ".to_string()), (Kind::P, "彼女の人".to_string())];
        let chapters = vec![read::Chapter { title: "一".into(), blocks }];
        n.add(read::Book { title: None, chapters, images: vec![], warnings: vec![] }).unwrap();
        let ids: Vec<i64> = n.units().unwrap()[0].lines.iter().map(|l| l.id).collect();
        n.save_translations("en", &[(ids[0], "That’s his ring.".into()), (ids[1], "Off to town.".into())]).unwrap();
        let sum = s.engine.check_story(&n, StoryOptions::default(), &|_| {}, CancellationToken::new()).await.unwrap();
        assert_eq!((sum.checked, sum.open, sum.drafted), (1, 1, true));
        let seen = s.seen.lock().unwrap().clone();
        assert!(system(&seen[2]).contains("novel lines") && user(&seen[2]).contains("Lines of this part to complete"));
        assert_eq!((n.characters().unwrap()[0].gender.as_str(), n.characters().unwrap()[0].speech.as_str()), ("woman", "calm"));
        let v = n.suggestions().unwrap();
        assert_eq!((v[0].line, v[0].suggested.as_str()), (ids[0], "That’s her ring."));
        n.use_suggestions(&[(ids[0], "Her ring.".into())]).unwrap();
        let b = n.blocks(n.chapters().unwrap()[0].id).unwrap();
        assert_eq!((b[0].target.as_str(), b[0].edited), ("Her ring.", true));
        assert!(n.suggestions().unwrap().is_empty());
    }

    #[tokio::test]
    async fn notes_alone_can_be_drafted_again() {
        let s = setup(reply);
        let sum = s.check(StoryOptions { notes_only: true, ..Default::default() }).await;
        assert_eq!((sum.drafted, sum.checked, s.asked().as_str()), (true, 0, "notes gender"));
        s.project.edit_notes("Mine.", "She is Reiko.").unwrap();
        s.check(StoryOptions { notes_only: true, ..Default::default() }).await;
        let n = s.project.notes().unwrap();
        assert_eq!((n.summary.as_str(), n.synopsis.as_str()), ("Mine.", "She is Reiko."));
        let seen = s.seen.lock().unwrap();
        let first = user(&seen[0]);
        assert!(first.contains("She is Reiko.") && first.contains("Notes so far") && first.contains(r#""summary":"Mine.""#), "{first}");
        assert!(user(&seen[1]).contains("Characters:\n玲子 (Reiko): engaged to Akira."));
    }
}
