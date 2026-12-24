//! Runs the story check: one model, unit after unit, each saved as it is done.

use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
};

use anyhow::{ensure, Result};
use mt_backends::{
    netgate::NetGate,
    translate::{Character, Prompts},
    BackendError,
};
use serde::Serialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::{
    compare, draft_notes, merge, second_opinion,
    store::{Finding, StoryProject},
    supports, Brief, Flagged, Judge, Second, Unit, AROUND,
};
use crate::{
    profile::{Profile, TranslateBackend},
    translation::Session,
    util::{now, sha256},
    Engine,
};

/// Raised when the second version is asked for differently, so units are
/// checked again. The rule is not part of it: it runs on kept replies.
const VERSION: u32 = 1;

pub const NOT_YET: &str = "The story check works for English translations only, for now.";

#[derive(Clone, Default)]
pub struct StoryOptions {
    /// Unit IDs; `None` means all.
    pub units: Option<Vec<i64>>,
    /// Ask again for units whose text and notes have not changed.
    pub again: bool,
    /// Only draft the story notes, even if there are some.
    pub notes_only: bool,
    /// A look at each flagged line by the loaded model. Off by default.
    pub judge: Option<Arc<dyn Judge>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum StoryEvent {
    /// The model is ready and reads the text to write the notes.
    Notes { place: String },
    Started { total: usize, place: String },
    UnitDone { unit: i64, done: usize, total: usize, error: Option<String> },
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct StorySummary {
    /// Units asked about in this run.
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
    pub notes: super::Notes,
    /// Units with something to check, and those of them not checked yet or
    /// changed since.
    pub total: usize,
    pub due: usize,
    /// Registry IDs to download first.
    pub missing: Vec<String>,
    /// The host text goes to, if it leaves this computer.
    pub host: Option<String>,
}

fn brief(b: &dyn StoryProject) -> Result<Brief> {
    Ok(Brief { notes: b.notes()?, characters: b.people()?, glossary: b.terms()?, prose: b.is_prose() })
}

/// The lines before and after a unit, as the request shows them.
fn around(units: &[Unit], i: usize) -> (Vec<&str>, Vec<&str>) {
    let before = i.checked_sub(1).and_then(|k| units.get(k)).map(|u| u.lines.as_slice()).unwrap_or_default();
    let after = units.get(i + 1).map(|u| u.lines.as_slice()).unwrap_or_default();
    (
        before[before.len().saturating_sub(AROUND)..].iter().map(|l| l.source.as_str()).collect(),
        after.iter().take(AROUND).map(|l| l.source.as_str()).collect(),
    )
}

/// Everything that decides the second version of a unit. The current
/// translation is not part of it: the model never sees it, and the comparison
/// is made anew each time.
fn unit_hash(p: &Profile, prompts: &Prompts, b: &Brief, units: &[Unit], i: usize) -> String {
    let lines: Vec<_> = units[i].lines.iter().map(|l| json!([l.id, l.source])).collect();
    let people: Vec<_> =
        b.characters.iter().map(|c: &Character| json!([c.source_name, c.target_name, c.details()])).collect();
    let terms: Vec<_> = b
        .glossary
        .iter()
        .filter(|t| units[i].lines.iter().any(|l| l.source.contains(&t.source)))
        .map(|t| json!([t.source, t.target]))
        .collect();
    let story = if b.notes.summary.trim().is_empty() { &b.notes.synopsis } else { &b.notes.summary };
    let r = &p.review;
    let v = json!([
        VERSION, lines, around(units, i), story, people, terms, prompts.story_check_system, prompts.story_check_user,
        p.source_lang, p.target_lang, p.style.honorifics, r.backend, r.model, r.base_url, r.temperature
    ]);
    sha256(v.to_string().as_bytes())
}

/// Lines where the two versions disagree.
fn findings(unit: &Unit, second: &BTreeMap<i64, Second>, brief: &Brief, lang: &str) -> BTreeMap<i64, Finding> {
    unit.lines
        .iter()
        .filter(|l| l.is_checked())
        .filter_map(|l| {
            let s = second.get(&l.id)?;
            let reason = compare(&l.current, s, brief, lang)?;
            let (speaker, about) = (s.speaker.clone(), s.about.clone());
            Some((l.id, Finding { suggested: s.text.clone(), reason, speaker, about, recommended: false }))
        })
        .collect()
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
        let (brief, units) = (brief(b)?, b.units()?);
        let (mut total, mut due) = (0, 0);
        for i in 0..units.len() {
            if units[i].lines.iter().any(|l| l.is_checked()) {
                total += 1;
                let hash = unit_hash(&p, &prompts, &brief, &units, i);
                due += usize::from(b.checked(units[i].id, &p.target_lang)?.is_none_or(|(h, _)| h != hash));
            }
        }
        Ok(StoryState {
            unavailable: (!supports(&p.target_lang)).then(|| NOT_YET.into()),
            total,
            due,
            missing: self.missing_for_story(&p)?,
            host: p.for_review().translate.remote_host()?,
            notes: brief.notes,
        })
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
        let units = b.units()?;
        ensure!(units.iter().any(|u| !u.lines.is_empty()), "There is no text yet. Translate some pages first.");
        let prompts = Prompts::load(Some(&self.home.join("prompts")));
        let chosen: Vec<usize> = (0..units.len())
            .filter(|&i| !opt.notes_only && units[i].lines.iter().any(|l| l.is_checked()))
            .filter(|&i| opt.units.as_ref().is_none_or(|v| v.contains(&units[i].id)))
            .collect();
        ensure!(opt.notes_only || !chosen.is_empty(), "There are no translated lines to check.");

        let mut s = StorySummary::default();
        let draft = opt.notes_only || b.notes()?.drafted_at.is_empty();
        let mut now_brief = brief(b)?;
        // Units still up to date are only compared again, which needs no model.
        let split = |brief: &Brief| -> Result<Vec<(usize, String)>> {
            let mut due = Vec::new();
            for &i in &chosen {
                let hash = unit_hash(&p, &prompts, brief, &units, i);
                match b.checked(units[i].id, &p.target_lang)? {
                    Some((h, second)) if h == hash && !opt.again => {
                        let found = findings(&units[i], &second, brief, &p.target_lang);
                        b.save_check(&units[i], &p.target_lang, &hash, &second, &found, false)?;
                    }
                    _ => due.push((i, hash)),
                }
            }
            Ok(due)
        };
        let mut due = if draft { Vec::new() } else { split(&now_brief)? };
        if draft || !due.is_empty() {
            let gate = Arc::new(NetGate::for_run(p.local_only));
            let run = b.start_run(&p.for_review())?;
            let result: Result<()> = async {
                let mut session = Session::open(
                    &p.for_review(), &self.store, &self.secrets, &self.home, &b.logs(), gate.clone(), &cancel, true,
                )
                .await?;
                let r: Result<()> = async {
                    if draft {
                        on(StoryEvent::Notes { place: session.place.clone() });
                        self.draft(b, &p, &prompts, &units, &now_brief, &session, &mut s).await?;
                        now_brief = brief(b)?;
                        due = split(&now_brief)?;
                    }
                    self.ask(b, &p, &prompts, &units, &due, &now_brief, &mut session, &opt, on, &cancel, &mut s).await
                }
                .await;
                session.close().await;
                r
            }
            .await;
            s.egress = json!(gate.egress());
            b.finish_run(run, &s.egress)?;
            s.cancelled = cancel.is_cancelled();
            if !s.cancelled {
                result?;
            }
        }
        s.open = b.suggestions()?.len();
        Ok(s)
    }

    async fn draft(
        &self,
        b: &dyn StoryProject,
        p: &Profile,
        prompts: &Prompts,
        units: &[Unit],
        known: &Brief,
        session: &Session,
        s: &mut StorySummary,
    ) -> Result<()> {
        let texts: Vec<&str> = units.iter().flat_map(|u| &u.lines).map(|l| l.source.as_str()).collect();
        match draft_notes(session.translator().chat(), prompts, p, &texts, known).await {
            Ok(d) => {
                // Read again: the user may have typed notes meanwhile.
                let (notes, people) = merge(&b.notes()?, &b.people()?, &d, now());
                b.save_notes(&notes)?;
                b.save_people(&people)?;
                s.drafted = true;
            }
            // The check still works without notes; they are tried again next time.
            Err(e @ (BackendError::BadReply(_) | BackendError::Refused(_))) => s.notes_error = Some(e.to_string()),
            Err(e) => return Err(e.into()),
        }
        Ok(())
    }

    async fn ask(
        &self,
        b: &dyn StoryProject,
        p: &Profile,
        prompts: &Prompts,
        units: &[Unit],
        due: &[(usize, String)],
        brief: &Brief,
        session: &mut Session,
        opt: &StoryOptions,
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
        for (done, (i, hash)) in due.iter().enumerate() {
            let unit = &units[*i];
            let (before, after) = around(units, *i);
            let lines: Vec<(i64, &str)> = unit.lines.iter().map(|l| (l.id, l.source.as_str())).collect();
            let reply = loop {
                ensure!(!cancel.is_cancelled(), "Cancelled");
                let tr = session.translator();
                match second_opinion(tr.chat(), prompts, p, brief, &before, &lines, &after).await {
                    Err(BackendError::Connect { .. }) if !restarted && session.crashed() => {
                        restarted = true;
                        tracing::warn!("llama-server stopped; restarting it once");
                        session.restart().await?;
                    }
                    r => break r,
                }
            };
            let error = match reply {
                Ok(second) => {
                    // The user may have edited or used lines while the model worked.
                    let fresh = b.units()?.into_iter().find(|u| u.id == unit.id).unwrap_or_default();
                    let mut found = findings(&fresh, &second, brief, &p.target_lang);
                    if let Some(j) = &opt.judge {
                        self.judge(j.as_ref(), session, &fresh, &second, brief, &mut found).await?;
                    }
                    let unit = Unit { id: unit.id, ..fresh };
                    b.save_check(&unit, &p.target_lang, hash, &second, &found, true)?;
                    let asked: HashSet<i64> = unit.lines.iter().filter(|l| l.is_checked()).map(|l| l.id).collect();
                    s.missed += asked.iter().filter(|id| !second.contains_key(id)).count();
                    s.checked += 1;
                    None
                }
                Err(e) if e.is_fatal() || matches!(e, BackendError::Connect { .. }) => return Err(e.into()),
                Err(e) => {
                    s.failed.push((unit.label, e.to_string()));
                    Some(e.to_string())
                }
            };
            on(StoryEvent::UnitDone { unit: unit.id, done: done + 1, total, error });
        }
        Ok(())
    }

    /// A judge that gives no answer leaves the finding as it was.
    async fn judge(
        &self,
        judge: &dyn Judge,
        session: &Session,
        unit: &Unit,
        second: &BTreeMap<i64, Second>,
        brief: &Brief,
        found: &mut BTreeMap<i64, Finding>,
    ) -> Result<()> {
        let tr = session.translator();
        for (id, f) in found.iter_mut() {
            let Some((line, second)) = unit.lines.iter().find(|l| l.id == *id).zip(second.get(id)) else { continue };
            match judge.judge(tr.chat(), &Flagged { line, second, reason: &f.reason, brief }).await {
                Ok(v) => {
                    f.recommended = v.recommended;
                    f.suggested = v.fixed.filter(|t| !t.trim().is_empty()).unwrap_or(std::mem::take(&mut f.suggested));
                }
                Err(e) if e.is_fatal() => return Err(e.into()),
                Err(e) => tracing::warn!("no verdict on a flagged line: {e}"),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use mt_backends::chat::Chat;

    use super::*;
    use crate::{
        project::{Output, Project, Region, RegionKind, Stage},
        story::Verdict,
        testing::{chat_server, system, user, Seen},
    };

    const NOTES: &str = r#"{"summary": "Reiko is engaged to Akira.", "characters": [
        {"name": "玲子", "translated": "Reiko", "gender": "woman", "about": "the heroine"}]}"#;

    struct Setup {
        _dir: tempfile::TempDir,
        engine: Engine,
        project: Project,
        pages: Vec<i64>,
        seen: Seen,
    }

    fn reply(v: &serde_json::Value) -> String {
        if user(v).contains("Write short notes") {
            return NOTES.into();
        }
        // Every line is "about her".
        let text = user(v);
        let list = text.split("Lines to translate:").nth(1).unwrap().split("Text after").next().unwrap();
        list.lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .map(|l| json!({"id": l["id"], "speaker": "Reiko", "about": "her fiance", "en": "That's her fiance."}).to_string() + "\n")
            .collect()
    }

    /// Three translated pages. On each, "his" is wrong, "her" is fine, and a
    /// third line has no pronoun.
    fn setup(answer: impl Fn(&serde_json::Value) -> String + Send + 'static) -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::new(dir.path().join("home")).unwrap();
        let (url, seen) = chat_server(answer);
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
            let rows = [
                r("婚約者だ", "SECRET That's his fiancee.", 1),
                r("彼女の人", "SECRET It's her fiance.", 30),
                r("行こう", "SECRET Let's go.", 60),
            ];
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
        fn asked(&self) -> usize {
            std::mem::take(&mut *self.seen.lock().unwrap()).len()
        }
        fn open(&self) -> Vec<(i64, String)> {
            self.project.suggestions().unwrap().into_iter().map(|s| (s.label, s.now)).collect()
        }
        fn edit(&self, page: usize, line: usize, f: impl Fn(&mut Region)) {
            self.project.edit(self.pages[page], "x", |v| { f(&mut v[line]); Ok(()) }).unwrap();
        }
    }

    #[tokio::test]
    async fn a_check_drafts_notes_and_suggests_lines_without_showing_the_translation() {
        let s = setup(reply);
        assert_eq!(s.engine.story_state(&s.project).unwrap().due, 3);
        let events = Mutex::new(Vec::new());
        let on = |e: StoryEvent| events.lock().unwrap().push(serde_json::to_value(e).unwrap());
        let sum = s.engine.check_story(&s.project, StoryOptions::default(), &on, CancellationToken::new()).await.unwrap();
        assert_eq!((sum.checked, sum.open, sum.missed, sum.failed.len(), sum.drafted), (3, 3, 0, 0, true));
        let types: Vec<String> = events.lock().unwrap().iter().map(|e| e["type"].as_str().unwrap().into()).collect();
        assert_eq!(types, ["notes", "started", "unit-done", "unit-done", "unit-done"]);

        let seen = s.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 4, "notes, then one request per page");
        assert!(!json!(seen).to_string().contains("SECRET"), "the translation is never shown");
        assert!(system(&seen[2]).contains("Reiko is engaged to Akira.") && system(&seen[2]).contains("woman; the heroine"));
        let text = user(&seen[2]);
        let (before, rest) = text.split_once("Lines to translate:").unwrap();
        assert!(before.contains("婚約者だ1") && rest.contains("婚約者だ2") && rest.contains("婚約者だ3"));

        let v = s.project.suggestions().unwrap();
        assert_eq!((v[0].label, v[0].number, v[0].source.as_str()), (1, 1, "婚約者だ1"));
        assert_eq!((v[0].suggested.as_str(), v[0].speaker.as_str(), v[0].recommended), ("That's her fiance.", "Reiko", false));
        assert_eq!(s.project.characters().unwrap()[0].drafted, ["name", "gender", "about"]);
        assert_eq!(s.project.regions(s.pages[0]).unwrap()[0].target_text, "SECRET That's his fiancee.", "nothing is replaced");
    }

    #[tokio::test]
    async fn only_changed_pages_are_asked_about_again() {
        let s = setup(reply);
        s.check(StoryOptions::default()).await;
        assert_eq!(s.asked(), 4);
        let sum = s.check(StoryOptions::default()).await;
        assert_eq!((s.asked(), sum.checked, sum.open), (0, 0, 3));
        // A new translation is compared with the version already there.
        s.edit(0, 1, |r| r.target_text = "It's their fiance.".into());
        assert_eq!(s.open().len(), 3);
        assert_eq!((s.check(StoryOptions::default()).await.open, s.asked()), (4, 0));
        // The original of page 3 changed: page 2 shows it as context.
        s.edit(2, 0, |r| r.source_text = "違う".into());
        assert_eq!(s.engine.story_state(&s.project).unwrap().due, 2);
        s.check(StoryOptions::default()).await;
        assert_eq!(s.asked(), 2);
        s.check(StoryOptions { again: true, units: Some(vec![s.pages[1]]), ..Default::default() }).await;
        assert_eq!(s.asked(), 1);
        // Notes are part of every page's inputs.
        s.project.edit_notes("Something else.", "").unwrap();
        assert_eq!(s.engine.story_state(&s.project).unwrap().due, 3);
        assert_eq!(s.check(StoryOptions::default()).await.drafted, false);
    }

    #[tokio::test]
    async fn suggestions_follow_their_line_and_the_users_choice() {
        let s = setup(reply);
        // A line the user typed is never checked.
        s.edit(0, 0, |r| { r.target_text = "Look, his fiancee.".into(); r.target_edited = true });
        s.check(StoryOptions::default()).await;
        assert_eq!(s.open().iter().map(|x| x.0).collect::<Vec<_>>(), [2, 3]);

        // Used, edited first by the user: an ordinary edit that can be undone.
        let line = s.project.suggestions().unwrap()[0].line;
        assert_eq!(s.project.use_suggestions(&[(line, "Her fiance!".into())]).unwrap(), [s.pages[1]]);
        let r = &s.project.regions(s.pages[1]).unwrap()[0];
        assert_eq!((r.target_text.as_str(), r.target_edited), ("Her fiance!", true));
        assert_eq!(s.open().iter().map(|x| x.0).collect::<Vec<_>>(), [3]);
        assert_eq!(s.project.undo(false).unwrap().unwrap().1, "Use suggestion");
        assert_eq!(s.open().iter().map(|x| x.0).collect::<Vec<_>>(), [2, 3], "undone, so it is open again");

        // Kept: gone for good, even when everything is checked again.
        s.project.keep(line).unwrap();
        s.check(StoryOptions { again: true, ..Default::default() }).await;
        assert_eq!(s.open().iter().map(|x| x.0).collect::<Vec<_>>(), [3]);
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
            if *n == 3 {
                // The user presses Stop while page 2 is being answered.
                c.cancel();
                std::thread::sleep(std::time::Duration::from_secs(3));
            }
            reply(v)
        });
        let t = std::time::Instant::now();
        let sum = s.engine.check_story(&s.project, StoryOptions::default(), &|_| {}, cancel).await.unwrap();
        assert!(sum.cancelled && t.elapsed().as_secs() < 2, "{:?}", t.elapsed());
        assert_eq!((sum.checked, sum.open), (1, 1));
        s.asked();
        // As after closing the app: the project is opened again.
        let project = Project::open(s.project.dir()).unwrap();
        let sum = s.engine.check_story(&project, StoryOptions::default(), &|_| {}, CancellationToken::new()).await.unwrap();
        assert_eq!((sum.checked, sum.open, s.asked()), (2, 3, 2));
    }

    #[tokio::test]
    async fn a_page_that_fails_is_reported_and_the_rest_goes_on() {
        let s = setup(|v| {
            let text = user(v);
            let lines = text.split("Lines to translate:").nth(1).unwrap_or_default().split("Text after").next().unwrap();
            if lines.contains("婚約者だ2") { "I cannot do that.".into() } else { reply(v) }
        });
        let sum = s.check(StoryOptions::default()).await;
        assert_eq!((sum.checked, sum.failed.len(), sum.failed[0].0), (2, 1, 2));
        assert_eq!(s.asked(), 5, "asked twice about page 2");
        assert_eq!(s.engine.story_state(&s.project).unwrap().due, 1);
    }

    #[tokio::test]
    async fn local_only_covers_the_story_check() {
        let s = setup(reply);
        let mut p = s.project.profile().unwrap();
        p.review.base_url = Some("http://192.0.2.1:9/v1".into());
        assert!(s.project.set_profile(&p).unwrap_err().to_string().contains("Local-only"));
        let state = s.engine.story_state(&s.project).unwrap();
        assert_eq!((state.host, state.missing.len()), (None, 0));
        let default = Profile::default();
        assert!(s.engine.missing_for_story(&default).unwrap().contains(&default.review.model));
    }

    #[tokio::test]
    async fn a_judge_can_recommend_and_reword() {
        struct Yes;
        #[async_trait::async_trait]
        impl Judge for Yes {
            async fn judge(&self, _: &dyn Chat, f: &Flagged<'_>) -> mt_backends::Result<Verdict> {
                let first = f.line.source.ends_with('1');
                Ok(Verdict { recommended: first, fixed: first.then(|| "He's her fiance!".into()) })
            }
        }
        let s = setup(reply);
        s.check(StoryOptions { judge: Some(Arc::new(Yes)), ..Default::default() }).await;
        let v = s.project.suggestions().unwrap();
        assert_eq!((v[0].recommended, v[0].suggested.as_str()), (true, "He's her fiance!"));
        assert_eq!((v[1].recommended, v[1].suggested.as_str()), (false, "That's her fiance."));
        // Comparing again without the model keeps the verdict.
        s.check(StoryOptions::default()).await;
        assert!(s.project.suggestions().unwrap()[0].recommended);
    }

    #[tokio::test]
    async fn novels_are_checked_too() {
        use crate::novel::{read, Kind, Novel};
        let s = setup(reply);
        let dir = tempfile::tempdir().unwrap();
        let n = Novel::create(dir.path(), &s.project.profile().unwrap(), "").unwrap();
        let blocks = vec![(Kind::P, "婚約者だ".to_string()), (Kind::P, "帰ろう".to_string())];
        let chapters = vec![read::Chapter { title: "一".into(), blocks }];
        n.add(read::Book { title: None, chapters, images: vec![], warnings: vec![] }).unwrap();
        let ids: Vec<i64> = n.units().unwrap()[0].lines.iter().map(|l| l.id).collect();
        n.save_translations("en", &[(ids[0], "SECRET his fiancee.".into()), (ids[1], "SECRET Let's go.".into())]).unwrap();
        let sum = s.engine.check_story(&n, StoryOptions::default(), &|_| {}, CancellationToken::new()).await.unwrap();
        assert_eq!((sum.checked, sum.open, sum.drafted), (1, 1, true));
        assert!(!json!(*s.seen.lock().unwrap()).to_string().contains("SECRET"));
        assert_eq!(n.characters().unwrap()[0].gender, "woman");
        assert_eq!(n.suggestions().unwrap()[0].line, ids[0]);
        n.use_suggestions(&[(ids[0], "Her fiance.".into())]).unwrap();
        let b = n.blocks(n.chapters().unwrap()[0].id).unwrap();
        assert_eq!((b[0].target.as_str(), b[0].edited), ("Her fiance.", true));
        assert!(n.suggestions().unwrap().is_empty());
    }

    #[tokio::test]
    async fn notes_alone_can_be_drafted_again() {
        let s = setup(reply);
        let sum = s.check(StoryOptions { notes_only: true, ..Default::default() }).await;
        assert_eq!((sum.drafted, sum.checked, s.asked()), (true, 0, 1));
        s.project.edit_notes("Mine.", "A synopsis.").unwrap();
        s.check(StoryOptions { notes_only: true, ..Default::default() }).await;
        let n = s.project.notes().unwrap();
        assert_eq!((n.summary.as_str(), n.synopsis.as_str()), ("Mine.", "A synopsis."));
        assert!(user(&s.seen.lock().unwrap()[0]).contains("A synopsis."));
    }
}
