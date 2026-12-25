import { useCallback, useEffect, useRef, useState, type KeyboardEvent } from "react";
import { listen } from "@tauri-apps/api/event";
import { ask, open } from "@tauri-apps/plugin-dialog";
import {
  api,
  downloadPrompt,
  message,
  size,
  type Character,
  type Gender,
  type ModelView,
  type StoryEvent,
  type StoryState,
  type Suggestion,
} from "./api";
import People from "./People";

interface Progress {
  text: string;
  done: number;
  total: number;
  /** When the check began, and what is left going by the pace so far. */
  since?: number;
  left?: string;
}

/** Pages done before their pace says something. */
const PACE = 3;

export interface CheckOptions {
  units?: number[] | null;
  again?: boolean;
  notes_only?: boolean;
  /** Started by the app after a translation, so a refused download is not asked about again. */
  auto?: boolean;
}

/** What a project calls its parts: a comic's pages, or runs of a novel's paragraphs. */
export interface Words {
  unit: string;
  place: string;
  line: string;
}
export const COMIC: Words = { unit: "page", place: "page", line: "line" };
export const NOVEL: Words = { unit: "part", place: "chapter", line: "paragraph" };

let refused = false;
/** The check is offered once per start of the app, until the user chooses. */
let offered = false;

/** The story check of the open project: its suggestions, and running it. */
export function useStory({ unit, place }: Words, onError: (e: unknown) => void) {
  const [items, setItems] = useState<Suggestion[]>([]);
  const [state, setState] = useState<StoryState | null>(null);
  const [checking, setChecking] = useState(false);
  const [progress, setProgress] = useState<Progress | null>(null);
  const [result, setResult] = useState("");

  const reload = useCallback(async () => {
    const [i, s] = await Promise.all([api.storySuggestions(), api.storyState()]);
    setItems(i);
    setState(s);
    return s;
  }, []);

  useEffect(() => {
    const un = listen<StoryEvent>("story", ({ payload: e }) => {
      if (e.type === "notes")
        setProgress({ text: `Reading the story, step ${e.done + 1} of ${e.total} (${e.place})`, done: 0, total: 0 });
      else if (e.type === "started") setProgress({ text: `Story check (${e.place})`, done: 0, total: e.total, since: Date.now() });
      else {
        setProgress((p) => {
          if (!p) return p;
          const spent = (Date.now() - (p.since ?? Date.now())) / 60000;
          const left = e.done >= PACE && e.done < e.total ? minutes((spent / e.done) * (e.total - e.done)) : undefined;
          return { ...p, done: e.done, total: e.total, left };
        });
        api.storySuggestions().then(setItems).catch(onError);
      }
    });
    const load = listen<{ file: string; done: number; total: number }>("download", ({ payload: d }) =>
      setProgress((p) => (p ? { text: `Downloading ${size(d.done)} of ${size(d.total)}`, done: d.done, total: d.total } : p)),
    );
    return () => {
      un.then((f) => f());
      load.then((f) => f());
    };
  }, []);

  /** Asks about each missing model with its licence, then downloads them. */
  async function download(ids: string[]): Promise<boolean> {
    const all = await api.models();
    const missing = ids.map((id) => all.find((m) => m.id === id)).filter((m): m is ModelView => !!m);
    if (missing.length < ids.length) throw `${ids.join(", ")} cannot be downloaded. Choose another model for the story check.`;
    for (const m of missing) {
      const ok = await ask(downloadPrompt(m), { title: "Download a model", kind: "info", okLabel: "Download" });
      if (!ok) return false;
    }
    for (const m of missing) {
      setProgress({ text: `Downloading ${m.name}`, done: 0, total: m.size });
      await api.downloadModel(m.id);
    }
    return true;
  }

  /** Runs the check; the caller keeps other jobs away meanwhile. */
  async function check({ auto, ...req }: CheckOptions = {}) {
    setResult("");
    setChecking(true);
    try {
      const s = await api.storyState();
      if (s.missing.length) {
        if (auto && refused) return;
        if (!(await download(s.missing))) {
          refused = true;
          setResult("Nothing was downloaded, so the check did not run.");
          return;
        }
        setProgress(null);
      }
      const r = await api.checkStory(req);
      const parts: string[] = [];
      if (r.cancelled) parts.push(`Stopped. What was checked is kept; check again to carry on.`);
      else if (req.notes_only) parts.push(r.drafted ? "Notes drafted. Look them over, then check the story." : "");
      else if (!r.checked && !r.failed.length) parts.push("Nothing has changed since the last check.");
      else parts.push(`Checked ${r.checked} ${unit}${r.checked === 1 ? "" : "s"}.`);
      if (r.notes_error) parts.push(`The story notes could not be drafted (${r.notes_error}).`);
      if (r.missed) parts.push(`${r.missed} line${r.missed === 1 ? "" : "s"} got no usable answer.`);
      if (r.failed.length)
        parts.push(`${r.failed.length} failed: ${r.failed.slice(0, 3).map(([n, e]) => `${place} ${n}: ${e}`).join("; ")}`);
      setResult(parts.filter(Boolean).join(" "));
    } catch (e) {
      // Stopping a download arrives as an error.
      if (/cancel/i.test(message(e))) setResult("Stopped.");
      else onError(e);
    } finally {
      setChecking(false);
      setProgress(null);
      await reload().catch(onError);
    }
  }

  /** What a finished translation is followed by, going by the user's choice. */
  async function next(mayAsk: boolean): Promise<"check" | "ask" | null> {
    const [{ story_check }, s] = await Promise.all([api.appSettings(), api.storyState()]);
    if (s.unavailable || !s.due) return null;
    if (story_check === "always") return "check";
    if (story_check !== "ask" || !mayAsk || offered) return null;
    offered = true;
    return "ask";
  }

  return { items, state, checking, progress, result, reload, check, next };
}

export type Story = ReturnType<typeof useStory>;

export default function StoryPanel({
  story,
  busy,
  words,
  onCheck,
  onShow,
  onUse,
  onNotes,
  onError,
}: {
  story: Story;
  /** Another job is running. */
  busy: boolean;
  words: Words;
  onCheck: (o: CheckOptions) => void;
  onShow: (s: Suggestion) => void;
  onUse: (items: [number, string][]) => Promise<void>;
  /** Notes or characters were saved. */
  onNotes: () => void;
  onError: (e: unknown) => void;
}) {
  const { unit } = words;
  const { items, state, checking, progress, result } = story;
  const [current, setCurrent] = useState<number | null>(null);
  const cards = useRef<Record<number, HTMLDivElement | null>>({});
  // Where the focus goes once the line it was on has left the list.
  const next = useRef<number | null>(null);
  useEffect(() => {
    if (next.current == null) return;
    const s = items[Math.min(next.current, items.length - 1)];
    next.current = null;
    if (s) cards.current[s.line]?.focus();
  }, [items]);

  async function act(i: number, what: () => Promise<void>) {
    try {
      next.current = i;
      await what();
    } catch (e) {
      next.current = null;
      onError(e);
    }
  }
  const use = (i: number, text: string) => act(i, () => onUse([[items[i].line, text]]));
  const keep = (i: number) =>
    act(i, async () => {
      await api.keepLine(items[i].line);
      await story.reload();
    });
  const settle = async (who: [string, Gender][]) => {
    try {
      await api.settlePeople(who);
      await story.reload();
    } catch (e) {
      onError(e);
    }
  };
  const move = (i: number) => items[i] && cards.current[items[i].line]?.focus();

  const recommended = items.filter((s) => s.recommended);
  const units = (n: number) => `${n} ${unit}${n === 1 ? "" : "s"}`;
  if (!state) return null;
  return (
    <>
      {state.unavailable ? (
        <span className="muted">{state.unavailable}</span>
      ) : (
        <>
          <p className="muted small" style={{ margin: 0 }}>
            A second model reads the story and lists the lines where it may be about someone else, for you to choose.
            {!state.source_lang.startsWith("ja") && " It was tested for Japanese; other languages are experimental."}
          </p>
          {/* Until the model has read the story there is nothing to confirm. */}
          {state.notes.drafted_at && <Cast people={state.people} lang={state.source_lang} onSettle={settle} />}
          {checking ? (
            <div className="col" style={{ gap: 6 }} aria-live="polite">
              <div className="row">
                <span className="grow">
                  {progress?.text ?? "Starting…"}
                  {progress && progress.total > 0 && !progress.text.startsWith("Downloading")
                    ? `: ${progress.done} of ${units(progress.total)}`
                    : "…"}
                  {progress?.left && <span className="muted"> · {progress.left} left</span>}
                </span>
                <button className="danger" onClick={() => api.cancel()}>
                  Stop
                </button>
              </div>
              <div className="progress">
                <div style={{ width: `${(100 * (progress?.done ?? 0)) / Math.max(1, progress?.total ?? 1)}%` }} />
              </div>
            </div>
          ) : (
            <div className="row wrap">
              {state.due > 0 || !state.total ? (
                <button className="primary" disabled={busy || !state.total} onClick={() => onCheck({})}>
                  {state.total ? `Check ${units(state.due)}` : "Check the story"}
                </button>
              ) : (
                <span className="ok-text grow">Every translated {unit} is checked.</span>
              )}
              {state.total > 0 && state.due < state.total && (
                <button disabled={busy} title="Ask the second model about every line again" onClick={() => onCheck({ again: true })}>
                  Check all again
                </button>
              )}
              {!state.total && <span className="muted small">Translate something first.</span>}
              {state.due > 0 && (
                <span className="muted small">
                  {state.lines} line{state.lines === 1 ? "" : "s"}, {time(state.lines)} on a laptop graphics card with 8 GB
                </span>
              )}
            </div>
          )}
          {result && !checking && <span className="small">{result}</span>}
        </>
      )}

      <Notes state={state} busy={busy || checking} onDraft={() => onCheck({ notes_only: true })} onSaved={onNotes} onError={onError} />

      {items.length > 0 && (
        <div className="row">
          <h3 className="grow">{items.length} to look at</h3>
          {recommended.length > 0 && (
            <button onClick={() => act(0, () => onUse(recommended.map((s) => [s.line, s.suggested])))}>
              Use all recommended ({recommended.length})
            </button>
          )}
        </div>
      )}
      {items.map((s, i) => (
        <Card
          key={s.line}
          s={s}
          lang={state.source_lang}
          words={words}
          on={current === s.line}
          reachable={current === s.line || (i === 0 && !items.some((x) => x.line === current))}
          card={(el) => {
            cards.current[s.line] = el;
          }}
          onFocus={() => {
            if (current !== s.line) {
              setCurrent(s.line);
              onShow(s);
            }
          }}
          onShow={() => onShow(s)}
          onUse={(text) => use(i, text)}
          onKeep={() => keep(i)}
          onMove={(by) => move(i + by)}
        />
      ))}
      {items.length > 0 && (
        <span className="muted small">
          <kbd>↑</kbd> <kbd>↓</kbd> next line, <kbd>1</kbd> to <kbd>4</kbd> choose a version, <kbd>K</kbd> keep the line, <kbd>E</kbd> edit.
        </span>
      )}
    </>
  );
}

/** Measured: 5 to 10 minutes per 100 lines; the slower pace, so nobody waits longer than told. */
function time(lines: number) {
  return `up to ${minutes(lines / 10)}`;
}

function minutes(n: number) {
  const m = Math.max(1, Math.round(n));
  if (m >= 90) return `about ${Math.round(m / 60)} hours`;
  return m === 1 ? "about a minute" : `about ${m} minutes`;
}

const settled = (c: Character) => !!c.gender && (!c.drafted?.includes("gender") || !!c.proof);
const CALLED: [Gender, string][] = [
  ["man", "He"],
  ["woman", "She"],
  ["unknown", "Neither or unknown"],
];

/**
 * Who is a woman or a man: the model's guesses first, then what it found a word
 * for, which can be about someone else. The check does not wait for the answer.
 */
function Cast({ people, lang, onSettle }: { people: Character[]; lang: string; onSettle: (who: [string, Gender][]) => void }) {
  const open = people.filter((c) => !settled(c));
  const found = people.filter((c) => settled(c) && c.proof && c.drafted?.includes("gender"));
  if (!open.length && !found.length) return null;
  const shown = (c: Character): Gender => (c.gender === "man" || c.gender === "woman" ? c.gender : "unknown");
  const row = (c: Character) => (
    <div key={c.source_name} className="who">
      <div>
        <strong>{c.target_name || c.source_name}</strong>{" "}
        {c.target_name && (
          <span className="muted small" lang={lang}>
            {c.source_name}
          </span>
        )}
      </div>
      {c.about && (
        <span className="muted small about" title={c.about}>
          {c.about}
        </span>
      )}
      <div className="row wrap" role="group" aria-label={`${c.target_name || c.source_name} is`}>
        {CALLED.map(([g, n]) => (
          <button key={g} className={c.gender && shown(c) === g ? "on" : ""} aria-pressed={!!c.gender && shown(c) === g} onClick={() => onSettle([[c.source_name, g]])}>
            {n}
          </button>
        ))}
      </div>
      {c.proof && (
        <span className="muted small">
          because of “<span lang={lang}>{c.proof}</span>” in <span lang={lang}>{c.proof_line}</span>
        </span>
      )}
    </div>
  );
  return (
    <div className="cast">
      <h3>Who is who?</h3>
      <span className="small">
        {open.length + found.length === 1 ? "1 person needs" : `${open.length + found.length} people need`} a quick look: this
        makes the suggestions better.
      </span>
      {open.map(row)}
      {found.length > 0 && (
        <>
          <span className="small">
            {open.length > 0 ? "For the rest, a" : "A"} word in the text shows it. Is it about them?
          </span>
          {found.map(row)}
        </>
      )}
      <button className="primary" onClick={() => onSettle([...open, ...found].map((c) => [c.source_name, shown(c)]))}>
        Looks right
      </button>
    </div>
  );
}

function Card({
  s,
  lang,
  words,
  on,
  reachable,
  card,
  onFocus,
  onShow,
  onUse,
  onKeep,
  onMove,
}: {
  s: Suggestion;
  /** The language of the original. */
  lang: string;
  words: Words;
  on: boolean;
  /** The one card Tab stops at; the arrows go to the others. */
  reachable: boolean;
  card: (el: HTMLDivElement | null) => void;
  onFocus: () => void;
  onShow: () => void;
  onUse: (text: string) => void;
  onKeep: () => void;
  onMove: (by: number) => void;
}) {
  const versions = [s.suggested, ...s.others];
  const [text, setText] = useState<string | null>(null);
  const own = useRef<HTMLDivElement | null>(null);
  const done = () => {
    setText(null);
    own.current?.focus();
  };
  function key(e: KeyboardEvent) {
    if (e.ctrlKey || e.metaKey) return;
    // Letters and arrows mean something else to the rest of the editor.
    e.stopPropagation();
    if (e.target !== e.currentTarget) return;
    const act: Record<string, () => void> = {
      ArrowDown: () => onMove(1),
      ArrowUp: () => onMove(-1),
      e: () => setText(s.suggested),
      k: onKeep,
    };
    versions.forEach((t, i) => (act[i + 1] = () => onUse(t)));
    const f = act[e.key.length === 1 ? e.key.toLowerCase() : e.key];
    if (f) {
      e.preventDefault();
      f();
    }
  }
  const to = s.listener && !/^(nobody|none)$/i.test(s.listener) ? `, to ${s.listener}` : "";
  return (
    <div
      ref={(el) => {
        own.current = el;
        card(el);
      }}
      className={`suggestion ${on ? "on" : ""}`}
      tabIndex={reachable ? 0 : -1}
      role="group"
      aria-label={`${words.place} ${s.label}, ${words.line} ${s.number}`}
      onFocus={onFocus}
      onClick={onShow}
      onKeyDown={key}
    >
      <div className="row small muted">
        <span className="grow">
          {words.place[0].toUpperCase() + words.place.slice(1)} {s.label} · {words.line} {s.number}
        </span>
        {s.recommended && <span className="badge local">Recommended</span>}
      </div>
      <span className="muted" lang={lang} style={{ whiteSpace: "pre-wrap" }}>
        {s.source}
      </span>
      <span className="small muted">
        {s.reason}
        {s.speaker && ` Speaking: ${s.speaker}${to}.`}
      </span>
      {text == null ? (
        <div className="versions" role="group" aria-label="Who is this about?">
          <strong>Who is this about?</strong>
          {versions.map((t, i) => (
            <button key={t} title="Use this version" onClick={() => onUse(t)}>
              <kbd>{i + 1}</kbd>
              <span>{t}</span>
            </button>
          ))}
          <button title="Keep the line as it is and do not ask again" onClick={onKeep}>
            <kbd>K</kbd>
            <span>
              {s.now} <span className="muted small">(as it is now)</span>
            </span>
          </button>
          <button className="link" onClick={() => setText(s.suggested)}>
            Write it differently…
          </button>
        </div>
      ) : (
        <>
          <textarea
            rows={3}
            autoFocus
            aria-label="Your translation"
            value={text}
            onChange={(e) => setText(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Escape") done();
              if (e.key === "Enter" && (e.ctrlKey || e.metaKey) && text.trim()) onUse(text);
            }}
          />
          <div className="row">
            <button className="primary" disabled={!text.trim()} onClick={() => onUse(text)}>
              Use
            </button>
            <button onClick={done}>Cancel</button>
          </div>
        </>
      )}
    </div>
  );
}

/** Summary, synopsis and characters: what the second model knows about the story. */
function Notes({
  state,
  busy,
  onDraft,
  onSaved,
  onError,
}: {
  state: StoryState;
  busy: boolean;
  onDraft: () => void;
  onSaved: () => void;
  onError: (e: unknown) => void;
}) {
  const n = state.notes;
  const [summary, setSummary] = useState(n.summary);
  const [synopsis, setSynopsis] = useState(n.synopsis);
  const [people, setPeople] = useState<Character[]>(state.people);
  const [dirty, setDirty] = useState(false);
  const typed = useRef(false);
  typed.current = dirty;

  // A draft arrived, or the project changed. What is being typed is kept.
  useEffect(() => {
    if (typed.current) return;
    setSummary(n.summary);
    setSynopsis(n.synopsis);
    setPeople(state.people);
  }, [n]);

  async function save(who = people) {
    try {
      await api.setStoryNotes(summary, synopsis);
      await api.setCharacters(who.filter((c) => c.source_name.trim()));
      setDirty(false);
      typed.current = false;
      onSaved();
      return true;
    } catch (e) {
      onError(e);
      return false;
    }
  }
  async function load() {
    const f = await open({ title: "Choose a synopsis", filters: [{ name: "Text", extensions: ["txt"] }] });
    if (typeof f !== "string") return;
    try {
      setSynopsis(await api.readSynopsis(f));
      setDirty(true);
    } catch (e) {
      onError(e);
    }
  }
  const known = [n.summary && "summary", people.length && `${people.length} character${people.length === 1 ? "" : "s"}`].filter(Boolean);
  return (
    <details className="notes">
      <summary>
        Story notes <span className="muted small">{known.length ? known.join(", ") : "written on the first check"}</span>
      </summary>
      <div className="col" style={{ marginTop: 8 }}>
        <span className="muted small">
          The second model reads these. It drafts them itself on the first check; what you write or correct is never
          replaced.
        </span>
        <h3>Summary</h3>
        <textarea
          rows={4}
          aria-label="Summary"
          placeholder="What happens, and how the main people are related"
          value={summary}
          onChange={(e) => {
            setSummary(e.target.value);
            setDirty(true);
          }}
        />
        {n.summary_drafted && summary === n.summary && <span className="muted small">Drafted by the model.</span>}
        <div className="row">
          <h3 className="grow">Synopsis (optional)</h3>
          <button onClick={load}>Load .txt…</button>
        </div>
        <textarea
          rows={3}
          aria-label="Synopsis"
          placeholder="Paste a description of the story, from a shop or a wiki for example"
          value={synopsis}
          onChange={(e) => {
            setSynopsis(e.target.value);
            setDirty(true);
          }}
        />
        <People
          people={people}
          lang={state.source_lang}
          onEdit={(p) => {
            setPeople(p);
            setDirty(true);
          }}
          onRemove={(p) => {
            setPeople(p);
            save(p);
          }}
        />
        <div className="row wrap">
          <button className={dirty ? "primary" : ""} disabled={!dirty} onClick={() => save()}>
            Save notes
          </button>
          <button
            disabled={busy}
            title="Let the model read the text and fill in what you have not written yourself"
            onClick={async () => {
              if (!dirty || (await save())) onDraft();
            }}
          >
            {n.drafted_at ? "Draft again" : "Draft notes now"}
          </button>
        </div>
      </div>
    </details>
  );
}

/** Asked once after a finished translation, while the app-wide choice is still open. */
export function StoryQuestion({ onClose, onError }: { onClose: (check: boolean) => void; onError: (e: unknown) => void }) {
  async function onAnswer(choice: "always" | "never" | null) {
    try {
      if (choice) await api.setAppSettings({ ...(await api.appSettings()), story_check: choice });
    } catch (e) {
      onError(e);
    }
    onClose(choice === "always");
  }
  const [cost, setCost] = useState("");
  useEffect(() => {
    Promise.all([api.storyState(), api.models()])
      .then(([s, all]) => {
        const need = all.filter((m) => s.missing.includes(m.id));
        const bytes = need.reduce((a, m) => a + m.size, 0);
        const what = need.length ? `One download first: ${size(bytes)} (${need.map((m) => m.name).join(", ")}). ` : "Nothing to download. ";
        setCost(`${what}It runs on this computer and takes 5 to 10 minutes per 100 lines on a laptop graphics card with 8 GB.`);
      })
      .catch(() => {});
  }, []);
  return (
    <div className="modal-back" onKeyDown={(e) => e.key === "Escape" && onAnswer(null)}>
      <div className="card modal" role="dialog" aria-labelledby="story-question">
        <h2 id="story-question">Check the story too?</h2>
        <p style={{ margin: 0, lineHeight: 1.5 }}>
          A second model can read the story and point out lines that may be about someone else, such as “his” where it
          could be “her”. You choose for each line; nothing is changed by itself.
        </p>
        <span className="muted">{cost}</span>
        <div className="row" style={{ justifyContent: "flex-end" }}>
          <span className="muted small grow">You can change this in Settings.</span>
          <button onClick={() => onAnswer("never")}>Never</button>
          <button autoFocus onClick={() => onAnswer(null)}>
            Not now
          </button>
          <button className="primary" onClick={() => onAnswer("always")}>
            Always check
          </button>
        </div>
      </div>
    </div>
  );
}
