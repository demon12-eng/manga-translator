import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { ask, open, save } from "@tauri-apps/plugin-dialog";
import {
  api,
  FILES,
  langName,
  message,
  NOVEL_FILES,
  novelImage,
  type Block,
  type Chapter,
  type NovelEvent,
  type NovelFormat,
  type Profile,
  type ProjectInfo,
} from "./api";
import GlossaryPanel from "./GlossaryPanel";
import { LanguagesDialog, ProfileDialog } from "./Editor";
import StoryPanel, { NOVEL, StoryQuestion, useStory } from "./StoryPanel";

/** Novels and light novels: chapters on the left, paragraphs and their translations in the middle. */
export default function NovelEditor({
  project,
  onClose,
  onSettings,
  onProfile,
}: {
  project: ProjectInfo;
  onClose: () => void;
  onSettings: () => void;
  onProfile: (p: Profile) => void;
}) {
  const [chapters, setChapters] = useState<Chapter[]>([]);
  const [chapterId, setChapterId] = useState<number | null>(null);
  const [blocks, setBlocks] = useState<Block[]>([]);
  const [langs, setLangs] = useState<string[]>([]);
  const [running, setRunning] = useState(false);
  const [progress, setProgress] = useState<{ done: number; total: number; place: string } | null>(null);
  const [status, setStatus] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [dialog, setDialog] = useState<"export" | "profile" | "languages" | "story" | null>(null);
  const [side, setSide] = useState<"glossary" | "story" | null>(null);
  /** The paragraph a suggestion is about. */
  const [marked, setMarked] = useState<number | null>(null);
  const [review, setReview] = useState<string | null>(null);
  const [missing, setMissing] = useState<string[]>([]);
  const stopAll = useRef(false);
  const chapterRef = useRef(chapterId);
  chapterRef.current = chapterId;
  const fail = (e: unknown) => setError(message(e));
  const profile = project.profile;
  const story = useStory(NOVEL, fail);
  const busy = running || story.checking;

  const loadChapters = useCallback(async () => {
    const c = await api.novelChapters();
    setChapters(c);
    setChapterId((cur) => (cur != null && c.some((x) => x.id === cur) ? cur : (c[0]?.id ?? null)));
    return c;
  }, []);
  const loadBlocks = useCallback(async (id: number | null) => {
    setBlocks(id == null ? [] : await api.novelBlocks(id));
  }, []);

  useEffect(() => {
    loadChapters().catch(fail);
    story.reload().catch(fail);
    api.languages().then(setLangs).catch(fail);
    api
      .plan(profile)
      .then((p) => {
        setMissing(p.missing.filter((m) => m === profile.translate.model || m.startsWith("llama-server")));
        setReview(p.review);
      })
      .catch(fail);
  }, [profile]);
  useEffect(() => {
    loadBlocks(chapterId).catch(fail);
  }, [chapterId, profile.target_lang]);

  useEffect(() => {
    let timer: number | undefined;
    const unScan = listen<[number, number | null]>("scan", ({ payload: [done, total] }) =>
      setStatus(`Reading page ${Math.min(done + 1, total ?? done + 1)}${total ? ` of ${total}` : ""}…`),
    );
    const un = listen<NovelEvent>("novel", ({ payload: e }) => {
      if (e.type === "started") setProgress({ done: 0, total: e.total, place: e.place });
      else {
        setProgress((p) => (p ? { ...p, done: e.done, total: e.total } : p));
        clearTimeout(timer);
        timer = window.setTimeout(() => {
          loadChapters().catch(fail);
          if (chapterRef.current === e.chapter) loadBlocks(e.chapter).catch(fail);
        }, 200);
      }
    });
    return () => {
      clearTimeout(timer);
      un.then((f) => f());
      unScan.then((f) => f());
    };
  }, []);

  /** Translates; true if it finished without being stopped. */
  async function translate(only: number[] | null, redo: boolean, prefix = ""): Promise<boolean> {
    setError(null);
    if (missing.length) {
      const ok = await ask(
        `The translation model is not downloaded yet:\n\n${missing.join("\n")}\n\nOpen Settings → Models to download it?`,
        { kind: "info", okLabel: "Open Settings" },
      );
      if (ok) onSettings();
      return false;
    }
    if (redo) {
      const ok = await ask("Translate this chapter again? Paragraphs you typed yourself are kept.", {
        kind: "warning",
        okLabel: "Translate again",
      });
      if (!ok) return false;
    }
    setRunning(true);
    setStatus(`${prefix}Starting…`);
    try {
      const s = await api.novelTranslate(only, redo);
      const hosts = Object.keys(s.egress ?? {}).filter((h) => !/^(127\.|localhost|\[::1\])/.test(h));
      setStatus(
        `${prefix}${s.cancelled ? "Stopped" : "Done"}. ${s.done} paragraphs translated.` +
          (s.missed ? ` ${s.missed} got no usable translation${s.error ? ` (${s.error})` : ""}; translate again to retry them.` : "") +
          (hosts.length ? ` Sent text to ${hosts.join(", ")}.` : ""),
      );
      return !s.cancelled;
    } catch (e) {
      fail(e);
      setStatus("");
      return false;
    } finally {
      setRunning(false);
      setProgress(null);
      await loadChapters().catch(fail);
      await loadBlocks(chapterRef.current).catch(fail);
      story.reload().catch(fail);
    }
  }

  /** Runs the story check, or offers it, if the user's choice says so. */
  async function afterTranslation(mayAsk: boolean) {
    try {
      const next = await story.next(mayAsk);
      if (next === "check") await checkStory({ auto: true });
      else if (next === "ask") setDialog("story");
    } catch (e) {
      fail(e);
    }
  }
  async function checkStory(o: Parameters<typeof story.check>[0]) {
    setError(null);
    setStatus("");
    await story.check(o);
  }

  async function switchTo(lang: string, quiet = false) {
    setError(null);
    try {
      onProfile((await api.switchLanguage(lang)).profile);
      if (!quiet) setStatus(`Showing ${langName(lang)}.`);
    } catch (e) {
      fail(e);
    }
  }

  async function translateInto(list: string[]) {
    const start = profile.target_lang;
    stopAll.current = false;
    for (const [i, l] of list.entries()) {
      if (stopAll.current) break;
      try {
        onProfile((await api.switchLanguage(l)).profile);
      } catch (e) {
        fail(e);
        break;
      }
      if (!(await translate(null, false, `${langName(l)} (${i + 1} of ${list.length}): `))) break;
      await afterTranslation(false);
    }
    await switchTo(start, true);
  }

  async function addFiles() {
    const r = await open({
      multiple: true,
      filters: [{ name: "Books and scanned pages", extensions: [...new Set([...NOVEL_FILES, ...FILES])] }],
    });
    if (!r) return;
    setStatus("Reading…");
    setRunning(true);
    try {
      const [n, warnings] = await api.novelAdd(Array.isArray(r) ? r : [r]);
      setStatus(`Added ${n} chapters.${warnings.length ? ` ${warnings.join(" ")}` : ""}`);
      loadChapters();
      story.reload().catch(fail);
    } catch (e) {
      if (/cancel/i.test(message(e))) setStatus("Stopped. Pages read so far are kept: add the same pages again to carry on.");
      else {
        fail(e);
        setStatus("");
      }
    } finally {
      setRunning(false);
    }
  }

  async function saveTarget(b: Block, text: string) {
    if (text === b.target) return;
    try {
      await api.novelSetTarget(b.id, text);
      setBlocks((bs) => bs.map((x) => (x.id === b.id ? { ...x, target: text, edited: text.trim() !== "" } : x)));
      loadChapters().catch(fail);
      story.reload().catch(fail);
    } catch (e) {
      fail(e);
    }
  }

  const chapter = chapters.find((c) => c.id === chapterId) ?? null;
  const done = chapters.reduce((a, c) => a + c.done, 0);
  const total = chapters.reduce((a, c) => a + c.texts, 0);
  const local = profile.local_only || (profile.translate.backend === "llama-server" && !review);
  const goesTo = [profile.translate.backend === "llama-server" ? null : profile.translate.backend, review];
  return (
    <>
      <div className="topbar">
        <button onClick={onClose} title="Back to projects">
          ←
        </button>
        <strong title={project.name}>{project.name}</strong>
        <span className={`badge ${local ? "local" : "remote"}`}>
          {local ? "Stays on this computer" : `Text goes to ${goesTo.filter(Boolean).join(" and ")}`}
        </span>
        <button className="link" onClick={() => setDialog("profile")}>
          {profile.name}
        </button>
        <select
          value={profile.target_lang}
          disabled={busy}
          title={`Translated from ${langName(profile.source_lang)}. Each language keeps its own translations.`}
          onChange={(e) => (e.target.value === "" ? setDialog("languages") : switchTo(e.target.value))}
        >
          {langs.map((l) => (
            <option key={l} value={l}>
              {langName(profile.source_lang)} → {langName(l)}
            </option>
          ))}
          <option value="">Languages…</option>
        </select>
        <span className="grow" />
        {busy ? (
          <button
            className="danger"
            onClick={() => {
              stopAll.current = true;
              api.cancel();
            }}
          >
            Stop
          </button>
        ) : (
          <>
            <button className="primary" disabled={!chapters.length} onClick={async () => (await translate(null, false)) && afterTranslation(true)}>
              Translate all
            </button>
            <select
              value=""
              disabled={!chapter}
              title="Translate only the chapter shown"
              onChange={(e) => e.target.value && translate([chapter!.id], e.target.value === "redo")}
            >
              <option value="">This chapter…</option>
              <option value="new">Translate what is left</option>
              <option value="redo" disabled={!chapter?.done}>
                Translate again
              </option>
            </select>
          </>
        )}
        <button disabled={!chapters.length} onClick={() => setDialog("export")}>
          Export
        </button>
        <button onClick={onSettings}>Settings</button>
      </div>
      <div className="editor novel" style={{ gridTemplateColumns: side ? "240px 1fr 360px" : "240px 1fr" }}>
        <div className="thumbs">
          <div className="row">
            <button className="grow" disabled={busy} onClick={addFiles} title="Add chapters from more files">
              Add files
            </button>
            <button className={`grow ${side === "glossary" ? "on" : ""}`} onClick={() => setSide((s) => (s === "glossary" ? null : "glossary"))}>
              Glossary
            </button>
          </div>
          <button className={side === "story" ? "on" : ""} onClick={() => setSide((s) => (s === "story" ? null : "story"))}>
            Story check
            {story.items.length > 0 && <span className="count">{story.items.length}</span>}
          </button>
          <span className="muted small">
            {done} of {total} paragraphs in {langName(profile.target_lang)}
          </span>
          {chapters.map((c) => (
            <div
              key={c.id}
              className={`list-item chapter ${c.id === chapterId ? "on" : ""}`}
              onClick={() => setChapterId(c.id)}
              title={c.title}
            >
              <span className="grow ellipsis">{c.title}</span>
              <span className={`small ${c.done === c.texts && c.texts ? "ok-text" : "muted"}`}>
                {c.texts ? Math.round((100 * c.done) / c.texts) : 100}%
              </span>
            </div>
          ))}
        </div>
        <div className="center">
          {progress && (
            <div style={{ padding: "6px 12px" }}>
              <div className="row small">
                <span className="grow">
                  Translating on {progress.place}: {progress.done} of {progress.total} paragraphs
                </span>
              </div>
              <div className="progress">
                <div style={{ width: `${(100 * progress.done) / Math.max(1, progress.total)}%` }} />
              </div>
            </div>
          )}
          <div className="paragraphs">
            {blocks.map((b) => (
              <Para key={`${b.id}-${profile.target_lang}`} b={b} running={running} marked={b.id === marked} onSave={(t) => saveTarget(b, t)} />
            ))}
            {!blocks.length && <span className="muted">No chapter selected.</span>}
          </div>
          <div className="status-line">
            {error ? <span style={{ color: "var(--fail)" }}>{error}</span> : story.checking ? (story.progress?.text ?? "Starting the story check") : status || story.result}
          </div>
        </div>
        {side && (
          <div className="side">
            <div className="side-body">
              {side === "glossary" ? (
                <GlossaryPanel busy={busy} canSuggest={false} onError={fail} onChanged={() => story.reload().catch(fail)} />
              ) : (
                <StoryPanel
                  story={story}
                  busy={running}
                  words={NOVEL}
                  onCheck={checkStory}
                  onShow={(s) => {
                    setMarked(s.line);
                    const c = chapters.find((x) => x.seq === s.label);
                    if (c) setChapterId(c.id);
                  }}
                  onUse={async (items) => {
                    await api.useSuggestions(items);
                    await Promise.all([loadChapters(), loadBlocks(chapterRef.current)]);
                    // Last, since the panel then moves on to the next paragraph.
                    await story.reload();
                  }}
                  onNotes={() => story.reload().catch(fail)}
                  onError={fail}
                />
              )}
            </div>
          </div>
        )}
      </div>
      {dialog === "story" && (
        <StoryQuestion
          onError={fail}
          onClose={(check) => {
            setDialog(null);
            if (check) checkStory({});
          }}
        />
      )}
      {dialog === "export" && (
        <NovelExport langs={langs} current={profile.target_lang} onClose={() => setDialog(null)} onDone={setStatus} />
      )}
      {dialog === "languages" && (
        <LanguagesDialog
          project={project}
          langs={langs}
          onClose={() => setDialog(null)}
          onTranslate={translateInto}
          onRemoved={() => api.languages().then(setLangs).catch(fail)}
        />
      )}
      {dialog === "profile" && (
        <ProfileDialog
          profile={profile}
          kind="novel"
          onClose={() => setDialog(null)}
          onSaved={(p) => {
            onProfile(p);
            setDialog(null);
          }}
        />
      )}
    </>
  );
}

/** One block: the original beside its translation, which can be edited. */
function Para({
  b,
  running,
  marked,
  onSave,
}: {
  b: Block;
  running: boolean;
  /** Shown because a suggestion is about it. */
  marked: boolean;
  onSave: (t: string) => void;
}) {
  const own = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (marked) own.current?.scrollIntoView({ block: "center" });
  }, [marked]);
  const [text, setText] = useState(b.target);
  useEffect(() => setText(b.target), [b.target]);
  if (b.kind === "hr") return <div className="para-break">* * *</div>;
  if (b.kind === "img")
    return (
      <div className="para-pic">
        <img src={novelImage(b.source)} alt="" />
      </div>
    );
  return (
    <div ref={own} className={`para ${b.kind === "h" ? "heading" : ""} ${marked ? "marked" : ""}`}>
      <div className="para-src">{b.source}</div>
      <textarea
        className={`para-tgt ${b.edited ? "edited" : ""}`}
        value={text}
        placeholder={running ? "…" : "Not translated yet"}
        rows={Math.max(2, Math.ceil(Math.max(text.length, b.source.length * 2) / 70))}
        onChange={(e) => setText(e.target.value)}
        onBlur={() => onSave(text)}
        title={b.edited ? "Typed by you: translating again keeps it" : undefined}
      />
    </div>
  );
}

const NOVEL_FORMATS: [NovelFormat, string][] = [
  ["epub", "EPUB e-book (Kobo, Apple Books, Kindle via Send to Kindle)"],
  ["docx", "Word document"],
  ["txt", "Plain text"],
  ["md", "Markdown"],
  ["html", "Web page (one file)"],
];

function NovelExport({
  langs,
  current,
  onClose,
  onDone,
}: {
  langs: string[];
  current: string;
  onClose: () => void;
  onDone: (s: string) => void;
}) {
  const [format, setFormat] = useState<NovelFormat>("epub");
  const [chosen, setChosen] = useState<string[]>([current]);
  const [bilingual, setBilingual] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  async function go() {
    setError(null);
    const dest = await save({ filters: [{ name: format.toUpperCase(), extensions: [format] }] });
    if (typeof dest !== "string") return;
    setBusy(true);
    try {
      const r = await api.novelExport(format, dest, chosen, bilingual);
      onDone(
        `Exported ${r
          .map(([l, x]) => `${langName(l)} to ${x.path}${x.untranslated ? ` (${x.untranslated} paragraphs not translated yet, left in the original)` : ""}`)
          .join("; ")}.`,
      );
      onClose();
    } catch (e) {
      setError(message(e));
    } finally {
      setBusy(false);
    }
  }
  return (
    <div className="modal-back" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="card modal">
        <h2>Export</h2>
        {NOVEL_FORMATS.map(([f, n]) => (
          <label key={f} className="check">
            <input type="radio" checked={format === f} onChange={() => setFormat(f)} />
            {n}
          </label>
        ))}
        <label className="check">
          <input type="checkbox" checked={bilingual} onChange={(e) => setBilingual(e.target.checked)} />
          Bilingual: each paragraph in the original, then its translation
        </label>
        {langs.length > 1 && (
          <>
            <h3 style={{ marginBottom: 0 }}>Languages</h3>
            {langs.map((l) => (
              <label key={l} className="check">
                <input
                  type="checkbox"
                  checked={chosen.includes(l)}
                  onChange={(e) => setChosen((c) => (e.target.checked ? [...c, l] : c.filter((x) => x !== l)))}
                />
                {langName(l)}
              </label>
            ))}
            {chosen.length > 1 && (
              <span className="muted small">Each language is saved as its own file, with the language code in its name.</span>
            )}
          </>
        )}
        {error && <div className="error">{error}</div>}
        <div className="row" style={{ justifyContent: "flex-end" }}>
          <button onClick={onClose}>Cancel</button>
          <button className="primary" disabled={busy || !chosen.length} onClick={go}>
            {busy ? "Exporting…" : "Choose where…"}
          </button>
        </div>
      </div>
    </div>
  );
}
