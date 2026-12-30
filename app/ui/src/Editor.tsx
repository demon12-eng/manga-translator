import { useCallback, useEffect, useMemo, useRef, useState, type MouseEvent } from "react";
import { listen } from "@tauri-apps/api/event";
import { ask, open, save } from "@tauri-apps/plugin-dialog";
import {
  api,
  langName,
  message,
  TARGET_LANGS,
  pageImage,
  projectFile,
  STAGE_NAMES,
  STAGES,
  translates,
  type ExportFormat,
  type ExportOptions,
  type ExportPages,
  type PageInfo,
  type Plan,
  type Profile,
  type ProjectInfo,
  type Region,
  type RunEvent,
  type Stage,
} from "./api";
import PageCanvas, { type CanvasHandle, type Tool } from "./PageCanvas";
import RegionPanel from "./RegionPanel";
import GlossaryPanel from "./GlossaryPanel";
import ProfileForm from "./ProfileForm";
import Reader from "./Reader";
import StoryPanel, { COMIC, StoryQuestion, useStory, type CheckOptions } from "./StoryPanel";

type Layer = "original" | "clean" | "output";
interface Progress {
  stage: Stage;
  done: number;
  total: number;
  place: string;
}

export default function Editor({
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
  /** Off when the pages are only cleaned, for people who translate themselves. */
  const on = translates(project.profile);
  const steps = on ? STAGES : STAGES.filter((s) => s !== "translate");
  const [pages, setPages] = useState<PageInfo[]>([]);
  const [pageId, setPageId] = useState<number | null>(null);
  // Pages picked with Ctrl or Shift, in page order; the shown page is always one of them.
  const [picked, setPicked] = useState<number[]>([]);
  const anchor = useRef<number | null>(null);
  const [regions, setRegions] = useState<Region[]>([]);
  const [selected, setSelected] = useState<number | null>(null);
  const [layer, setLayer] = useState<Layer | null>(null);
  const [tool, setTool] = useState<Tool>("select");
  const [brush, setBrush] = useState(18);
  const [showBoxes, setShowBoxes] = useState(true);
  const [showMask, setShowMask] = useState(false);
  const [side, setSide] = useState<"regions" | "glossary" | "story">("regions");
  const [progress, setProgress] = useState<Progress | null>(null);
  const [running, setRunning] = useState(false);
  const [status, setStatus] = useState<string>("");
  const [error, setError] = useState<string | null>(null);
  const [undo, setUndo] = useState<{ undo: string | null; redo: string | null }>({ undo: null, redo: null });
  const [plan, setPlan] = useState<Plan | null>(null);
  const [dialog, setDialog] = useState<"export" | "profile" | "languages" | "story" | null>(null);
  const [langs, setLangs] = useState<string[]>([]);
  const [reading, setReading] = useState(false);
  const stopAll = useRef(false);
  const canvas = useRef<CanvasHandle>(null);
  const page = pages.find((p) => p.id === pageId) ?? null;
  const pageRef = useRef(page);
  pageRef.current = page;

  const loadPages = useCallback(async () => {
    const p = await api.pages();
    setPages(p);
    setPageId((cur) => cur ?? p[0]?.id ?? null);
    setPicked((cur) => cur.filter((id) => p.some((x) => x.id === id)));
    return p;
  }, []);
  const loadRegions = useCallback(async (id: number | null) => {
    const r = id == null ? [] : await api.regions(id);
    setRegions(r);
    return r;
  }, []);
  const loadUndo = useCallback(() => api.undoState().then(setUndo), []);
  const fail = (e: unknown) => setError(message(e));
  const story = useStory(COMIC, fail);
  const busy = running || story.checking;
  // Set at once, unlike state, so two jobs never start together.
  const job = useRef(false);
  /** Pages edited while a job ran, lettered when it ends. */
  const later = useRef(new Set<number>());
  /** The box to select once its page is shown. */
  const wanted = useRef<number | null>(null);

  useEffect(() => {
    loadPages().catch(fail);
    story.reload().catch(fail);
    loadUndo().catch(fail);
    api.plan(project.profile).then(setPlan).catch(fail);
    api.languages().then(setLangs).catch(fail);
  }, [project.profile]);
  useEffect(() => {
    setSelected(wanted.current);
    wanted.current = null;
    loadRegions(pageId).catch(fail);
  }, [pageId]);

  // Progress from runs, imports and the like.
  useEffect(() => {
    let timer: number | undefined;
    const refresh = () => {
      clearTimeout(timer);
      timer = window.setTimeout(() => {
        loadPages().catch(fail);
        if (pageRef.current) loadRegions(pageRef.current.id).catch(fail);
      }, 250);
    };
    const un = listen<RunEvent>("run", ({ payload: e }) => {
      if (e.type === "stage-started") setProgress({ stage: e.stage, done: 0, total: e.total, place: e.place });
      else if (e.type === "page-done") {
        setProgress((p) => (p ? { ...p, done: e.done, total: e.total } : p));
        refresh();
      } else if (e.type === "finished") {
        setProgress(null);
        refresh();
      }
    });
    return () => {
      clearTimeout(timer);
      un.then((f) => f());
    };
  }, []);

  /** The pages "This page" acts on: the picked ones, or the one shown. */
  const chosen = useMemo(() => {
    const ids = picked.length ? picked : pageId != null ? [pageId] : [];
    return pages.filter((p) => ids.includes(p.id)).map((p) => p.id);
  }, [picked, pageId, pages]);
  const seqs = useMemo(
    () => ranges(pages.filter((p) => chosen.includes(p.id)).map((p) => p.seq)),
    [chosen, pages],
  );

  /** Click shows a page; Ctrl adds or removes it, Shift picks every page from the last one clicked. */
  function pick(id: number, e: MouseEvent) {
    const multi = e.ctrlKey || e.metaKey;
    if (e.shiftKey && anchor.current != null) {
      const a = pages.findIndex((p) => p.id === anchor.current);
      const b = pages.findIndex((p) => p.id === id);
      if (a >= 0 && b >= 0) {
        const run = pages.slice(Math.min(a, b), Math.max(a, b) + 1).map((p) => p.id);
        setPicked((cur) => (multi ? [...new Set([...cur, ...run])] : run));
        setPageId(id);
        return;
      }
    }
    anchor.current = id;
    if (multi) {
      const cur = chosen;
      if (cur.includes(id)) {
        if (cur.length === 1) return;
        const rest = cur.filter((x) => x !== id);
        setPicked(rest);
        if (id === pageId) setPageId(rest[rest.length - 1]);
      } else {
        setPicked([...cur, id]);
        setPageId(id);
      }
      return;
    }
    setPicked([]);
    setPageId(id);
  }

  /** "some:translate" redoes translation for the chosen pages, "all:translate" for every page. */
  async function redo(choice: string) {
    const [scope, stage] = choice.split(":") as ["some" | "all", Stage];
    if (!stage) return;
    if (scope === "all") {
      const ok = await ask(
        `Redo on all ${pages.length} pages: ${redoes(stage, on).toLowerCase()}?\n\nResults already there are replaced. Your own edits (text, boxes, painted masks) are kept.`,
        { kind: "warning", okLabel: "Redo" },
      );
      if (!ok) return;
    }
    await run({ pages: scope === "all" ? null : chosen, from: stage });
  }

  /** Runs the pipeline; true if it finished without being stopped. */
  async function run(
    opts: { pages?: number[] | null; from?: Stage | null; until?: Stage | null; letter_only?: boolean } = {},
    prefix = "",
  ): Promise<boolean> {
    setError(null);
    // Lettering an edit must not ask for the translation model.
    const p = opts.letter_only ? null : await api.plan(project.profile).catch(() => null);
    if (p?.missing.length) {
      const ok = await ask(
        `This profile needs models that are not downloaded yet:\n\n${p.missing.join("\n")}\n\nOpen Settings → Models to download them?`,
        { kind: "info", okLabel: "Open Settings" },
      );
      if (ok) onSettings();
      return false;
    }
    job.current = true;
    setRunning(true);
    setStatus(`${prefix}Starting…`);
    try {
      const s = await api.run(opts);
      const failed = s.failed.length
        ? ` ${s.failed.length} failed: ${s.failed
            .slice(0, 3)
            .map(([n, st, m]) => `page ${n} ${STAGE_NAMES[st]}: ${m}`)
            .join("; ")}`
        : "";
      const hosts = Object.keys(s.egress ?? {}).filter((h) => !/^(127\.|localhost|\[::1\])/.test(h));
      setStatus(
        `${prefix}${s.cancelled ? "Stopped" : "Done"}. ${s.done} page steps.${failed}${hosts.length ? ` Sent text to ${hosts.join(", ")}.` : ""}`,
      );
      return !s.cancelled;
    } catch (e) {
      fail(e);
      setStatus("");
      return false;
    } finally {
      job.current = false;
      setRunning(false);
      setProgress(null);
      await loadPages().catch(fail);
      if (pageRef.current) loadRegions(pageRef.current.id).catch(fail);
      story.reload().catch(fail);
      letter([]);
    }
  }

  /** Letters pages again after an edit, or once the running job ends. */
  function letter(ids: number[]) {
    ids.forEach((id) => later.current.add(id));
    if (job.current || !later.current.size) return;
    const pages = [...later.current];
    later.current.clear();
    run({ pages, letter_only: true });
  }

  async function translateAll() {
    if ((await run()) && on) await afterTranslation(true);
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

  async function checkStory(o: CheckOptions) {
    if (job.current) return;
    job.current = true;
    setError(null);
    setStatus("");
    try {
      await story.check(o);
    } finally {
      job.current = false;
      letter([]);
    }
  }

  /** Puts suggestions in place like edits: undo works and the pages are lettered again. */
  async function applySuggestions(items: [number, string][]) {
    const changed = await api.useSuggestions(items);
    const [fresh] = await Promise.all([loadPages(), loadUndo(), loadRegions(pageRef.current?.id ?? null)]);
    // Last, since the panel then moves on to the next line, maybe on another page.
    await story.reload();
    letter(fresh.filter((p) => changed.includes(p.id) && toLetter(p)).map((p) => p.id));
  }

  /** Saves regions and letters the page again. Returns the saved regions. */
  async function commit(next: Region[], label: string): Promise<Region[] | null> {
    if (!page) return null;
    setRegions(next);
    try {
      await api.editRegions(page.id, label, next);
      return await afterEdit(page.id);
    } catch (e) {
      fail(e);
      loadRegions(page.id).catch(fail);
      return null;
    }
  }

  /** Reloads after an edit and letters the page again, so the edit shows at once. */
  async function afterEdit(id: number) {
    await loadUndo();
    const [fresh, saved] = await Promise.all([loadPages(), loadRegions(id)]);
    story.reload().catch(fail);
    const pg = fresh.find((p) => p.id === id);
    if (pg && toLetter(pg)) letter([id]);
    return saved;
  }

  async function doUndo(redo: boolean) {
    try {
      const r = await api.undo(redo);
      await loadUndo();
      if (r) {
        setStatus(`${redo ? "Redid" : "Undid"}: ${r[1]}`);
        setPageId(r[0]);
        await afterEdit(r[0]);
      }
    } catch (e) {
      fail(e);
    }
  }

  // The page shown stays in view in the page list.
  useEffect(() => {
    document.querySelector(".thumb.on")?.scrollIntoView({ block: "nearest" });
  }, [pageId]);

  /** Shows the page `step` away from the one shown, if there is one. */
  function step(by: number) {
    const i = pages.findIndex((p) => p.id === pageId);
    const n = pages[i + by];
    if (n) {
      setPageId(n.id);
      setPicked([]);
      anchor.current = n.id;
    }
  }

  // Keyboard shortcuts, except while typing or choosing from a list.
  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      const typing =
        e.target instanceof HTMLInputElement ||
        e.target instanceof HTMLTextAreaElement ||
        e.target instanceof HTMLSelectElement;
      if (typing || reading || dialog) return;
      const mod = e.ctrlKey || e.metaKey;
      if (mod && e.key.toLowerCase() === "z") {
        e.preventDefault();
        doUndo(e.shiftKey);
      } else if (mod && e.key.toLowerCase() === "y") {
        e.preventDefault();
        doUndo(true);
      } else if ((e.key === "Delete" || e.key === "Backspace") && selected != null) {
        commit(
          regions.filter((r) => r.id !== selected),
          "Delete region",
        );
        setSelected(null);
      } else if (!mod && (e.key === "PageDown" || e.key === "ArrowDown")) {
        e.preventDefault();
        step(1);
      } else if (!mod && (e.key === "PageUp" || e.key === "ArrowUp")) {
        e.preventDefault();
        step(-1);
      } else if (!mod && (e.key === "ArrowLeft" || e.key === "ArrowRight")) {
        // ← and → follow the reading order: in a right-to-left manga, ← is the next page.
        e.preventDefault();
        const rtl = project.profile.reading_order === "right-to-left";
        step((e.key === "ArrowLeft") === rtl ? 1 : -1);
      } else if (!mod) {
        const t = { v: "select", r: "draw", b: "mask-add", e: "mask-erase" }[e.key] as Tool | undefined;
        if (t) setTool(t);
        if (e.key === "f") canvas.current?.fit();
        if (e.key === "Escape") setSelected(null);
      }
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  });

  const shownLayer: Layer = layer ?? (page && page.status[4] !== "none" ? "output" : "original");
  /** On the translated page a box holds the lettering; elsewhere, the text to read and erase. */
  const moves = (r: Region) => shownLayer === "output" && !r.skip && !!(r.style.place ?? r.frame);
  const boxOf = useCallback(
    (r: Region) => (shownLayer === "output" && !r.skip && (r.style.place ?? r.frame)) || r.bbox,
    [shownLayer],
  );
  // Pages lettered by an earlier version do not say where the lettering went.
  const relettered = useRef(new Set<number>());
  useEffect(() => {
    if (!page || relettered.current.has(page.id) || !toLetter(page)) return;
    if (regions.some((r) => r.page_id === page.id && r.target_text && !r.skip && !r.frame)) {
      relettered.current.add(page.id);
      letter([page.id]);
    }
  }, [page, regions]);
  const image = useMemo(() => {
    if (!page) return null;
    if (shownLayer === "output" && page.status[4] !== "none") return projectFile("output", page.seq, "png", page.version);
    if (shownLayer === "clean" && page.status[3] !== "none") return projectFile("clean", page.seq, "png", page.version);
    return pageImage(page);
  }, [page, shownLayer]);
  const mask = page && page.status[0] !== "none" ? projectFile("masks", page.seq, "png", page.version) : null;

  async function addPages() {
    const r = await open({
      multiple: true,
      filters: [{ name: "Manga pages", extensions: ["jpg", "jpeg", "png", "webp", "avif", "pdf", "cbz", "zip", "cbr", "rar", "epub"] }],
    });
    if (!r) return;
    setStatus("Importing…");
    try {
      const rep = await api.addPages(Array.isArray(r) ? r : [r]);
      setStatus(`Added ${rep.pages} pages.${rep.warnings.length ? ` ${rep.warnings.join(" ")}` : ""}`);
      loadPages();
    } catch (e) {
      fail(e);
    }
  }

  async function switchTo(lang: string, quiet = false) {
    setError(null);
    try {
      const info = await api.switchLanguage(lang);
      onProfile(info.profile);
      if (!quiet) setStatus(`Showing ${langName(lang)}.`);
    } catch (e) {
      fail(e);
    }
  }

  /** Translates into each language in turn, then comes back to the first. */
  async function translateInto(list: string[]) {
    const start = project.profile.target_lang;
    stopAll.current = false;
    for (const [i, l] of list.entries()) {
      if (stopAll.current) break;
      try {
        onProfile((await api.switchLanguage(l)).profile);
      } catch (e) {
        fail(e);
        break;
      }
      const ok = await run({}, `${langName(l)} (${i + 1} of ${list.length}): `);
      if (!ok) break;
      await afterTranslation(false);
    }
    await switchTo(start, true);
  }

  const local = !on || project.profile.local_only || project.profile.translate.backend === "llama-server";
  return (
    <>
      <div className="topbar">
        <button onClick={onClose} title="Back to projects">
          ←
        </button>
        <strong>{project.name}</strong>
        <span
          className={`badge ${local ? "local" : "remote"}`}
          title={plan?.sends_images ? "Text and page pictures are sent for translation" : undefined}
        >
          {local ? "Stays on this computer" : `Text goes to ${plan?.translate ?? project.profile.translate.backend}`}
        </span>
        <button className="link" onClick={() => setDialog("profile")}>
          {project.profile.name}
        </button>
        {on && (
          <select
            value={project.profile.target_lang}
            disabled={busy}
            title="The language shown and translated into. Each keeps its own translations and lettered pages."
            onChange={(e) => (e.target.value === "" ? setDialog("languages") : switchTo(e.target.value))}
          >
            {langs.map((l) => (
              <option key={l} value={l}>
                {langName(l)}
              </option>
            ))}
            <option value="">Languages…</option>
          </select>
        )}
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
            <button className="primary" disabled={!pages.length} onClick={translateAll}>
              {on ? "Translate all" : "Clean all"}
            </button>
            <button
              disabled={!page}
              title={chosen.length > 1 ? `Pages ${seqs}` : undefined}
              onClick={() => run({ pages: chosen })}
            >
              {chosen.length > 1 ? `These ${chosen.length} pages` : "This page"}
            </button>
            <select
              value=""
              disabled={!page}
              title="Redo one step, even where it is done, and the steps that use its result"
              onChange={(e) => redo(e.target.value)}
            >
              <option value="">Redo…</option>
              <optgroup label={chosen.length > 1 ? `These ${chosen.length} pages (${seqs})` : `This page (${page?.seq ?? ""})`}>
                {steps.map((s) => (
                  <option key={s} value={`some:${s}`}>
                    {redoes(s, on)}
                  </option>
                ))}
              </optgroup>
              <optgroup label={`All ${pages.length} pages`}>
                {steps.map((s) => (
                  <option key={s} value={`all:${s}`}>
                    {redoes(s, on)}
                  </option>
                ))}
              </optgroup>
            </select>
          </>
        )}
        <button disabled={busy} onClick={addPages}>
          Add pages
        </button>
        <button
          disabled={!pages.length}
          onClick={() => setReading(true)}
          title="Read the pages full screen, as a reader sees them"
        >
          Read
        </button>
        <button disabled={!pages.length} onClick={() => setDialog("export")}>
          Export
        </button>
        <button onClick={onSettings}>Settings</button>
      </div>
      <div className="editor">
        <div className="thumbs">
          {pages.map((p) => (
            <div
              key={p.id}
              className={`thumb ${p.id === pageId ? "on" : ""} ${chosen.length > 1 && chosen.includes(p.id) ? "picked" : ""}`}
              title="Ctrl+click to pick more pages, Shift+click to pick a run of pages"
              onClick={(e) => pick(p.id, e)}
            >
              <img
                loading="lazy"
                src={p.status[4] === "ok" ? projectFile("output", p.seq, "png", p.version) : pageImage(p)}
                alt={`Page ${p.seq}`}
              />
              <div className="dots" title={steps.map((s) => `${STAGE_NAMES[s]}: ${p.status[STAGES.indexOf(s)]}`).join("\n")}>
                <span className="small" style={{ marginRight: 4 }}>
                  {p.seq}
                </span>
                {steps.map((s) => (
                  <span key={s} className={`dot ${p.status[STAGES.indexOf(s)]}`} />
                ))}
                {p.issues > 0 && (
                  <span className="issue" style={{ marginLeft: "auto" }} title={`${p.issues} to check`}>
                    ⚑{p.issues}
                  </span>
                )}
              </div>
            </div>
          ))}
          {!pages.length && <span className="muted small">No pages.</span>}
        </div>
        <div className="center">
          <div className="toolbar">
            {(["original", "clean", "output"] as Layer[]).map((l) => (
              <button key={l} className={shownLayer === l ? "on" : ""} onClick={() => setLayer(l)}>
                {{ original: "Original", clean: "Cleaned", output: on ? "Translated" : "With your text" }[l]}
              </button>
            ))}
            <span style={{ width: 12 }} />
            {(
              [
                ["select", "Select", "V"],
                ["draw", "New box", "R"],
                ["mask-add", "Paint mask", "B"],
                ["mask-erase", "Erase mask", "E"],
              ] as [Tool, string, string][]
            ).map(([t, n, k]) => (
              <button key={t} className={tool === t ? "on" : ""} onClick={() => setTool(t)} title={`${n} (${k})`}>
                {n}
              </button>
            ))}
            {(tool === "mask-add" || tool === "mask-erase") && (
              <label className="row small">
                Brush
                <input type="range" min={3} max={80} value={brush} onChange={(e) => setBrush(Number(e.target.value))} />
              </label>
            )}
            <span className="grow" />
            <label className="check small">
              <input type="checkbox" checked={showBoxes} onChange={(e) => setShowBoxes(e.target.checked)} />
              Boxes
            </label>
            <label className="check small">
              <input type="checkbox" checked={showMask} onChange={(e) => setShowMask(e.target.checked)} />
              Mask
            </label>
            <button onClick={() => canvas.current?.zoom(1 / 1.25)} title="Zoom out">
              −
            </button>
            <button onClick={() => canvas.current?.fit()} title="Fit (F)">
              Fit
            </button>
            <button onClick={() => canvas.current?.zoom(1.25)} title="Zoom in">
              +
            </button>
            <span style={{ width: 8 }} />
            <button disabled={!undo.undo} onClick={() => doUndo(false)} title={undo.undo ? `Undo ${undo.undo} (Ctrl+Z)` : "Undo"}>
              Undo
            </button>
            <button disabled={!undo.redo} onClick={() => doUndo(true)} title={undo.redo ? `Redo ${undo.redo} (Ctrl+Y)` : "Redo"}>
              Redo
            </button>
          </div>
          {page ? (
            <PageCanvas
              handle={canvas}
              width={page.width}
              height={page.height}
              image={image}
              mask={mask}
              showMask={showMask}
              showBoxes={showBoxes}
              regions={regions}
              boxOf={boxOf}
              selected={selected}
              tool={tool}
              brush={brush}
              onSelect={(id) => {
                setSelected(id);
                if (id != null) setSide("regions");
              }}
              onBox={(id, bbox) =>
                commit(
                  regions.map((r) =>
                    r.id !== id ? r : moves(r) ? { ...r, style: { ...r.style, place: bbox } } : { ...r, bbox },
                  ),
                  regions.some((r) => r.id === id && moves(r)) ? "Move lettering" : "Move region",
                )
              }
              onCreate={(bbox) => {
                const r: Region = {
                  id: -Date.now(),
                  page_id: page.id,
                  seq: 0,
                  kind: "bubble_text",
                  bbox,
                  bubble: null,
                  direction: "v",
                  skip: false,
                  edited: true,
                  source_text: "",
                  ocr_conf: null,
                  target_text: "",
                  source_edited: false,
                  target_edited: false,
                  style: {},
                  review: null,
                  frame: null,
                };
                const old = new Set(regions.map((x) => x.id));
                setSelected(null);
                setTool("select");
                // The new box becomes the selection once it has its real ID.
                commit([...regions, r], "Add region").then((saved) => {
                  const added = saved?.find((x) => !old.has(x.id));
                  if (added) setSelected(added.id);
                });
              }}
              onMask={(png) =>
                api
                  .setMask(page.id, png)
                  .then(() => afterEdit(page.id))
                  .catch(fail)
              }
            />
          ) : (
            <div className="canvas-wrap" />
          )}
          <div className="status-line">
            {error ? (
              <span className="error" onClick={() => setError(null)} title="Click to dismiss">
                {error}
              </span>
            ) : progress ? (
              <div className="row">
                <span>
                  {STAGE_NAMES[progress.stage]}
                  {progress.place ? ` (${progress.place})` : ""}: {progress.done} of {progress.total}
                </span>
                <div className="progress grow">
                  <div style={{ width: `${(100 * progress.done) / Math.max(1, progress.total)}%` }} />
                </div>
              </div>
            ) : story.checking ? (
              <span>
                {story.progress?.text ?? "Starting the story check"}
                {story.progress?.total && !story.progress.text.startsWith("Downloading")
                  ? `: ${story.progress.done} of ${story.progress.total} pages`
                  : ""}
              </span>
            ) : (
              <span>{status || story.result}</span>
            )}
          </div>
        </div>
        <div className="side">
          <div className="tabs" style={{ padding: "0 8px" }}>
            <button className={side === "regions" || !on ? "on" : ""} onClick={() => setSide("regions")}>
              Text {page ? `· page ${page.seq}` : ""}
            </button>
            {on && (
              <>
                <button className={side === "glossary" ? "on" : ""} onClick={() => setSide("glossary")}>
                  Glossary & names
                </button>
                <button className={side === "story" ? "on" : ""} onClick={() => setSide("story")}>
                  Story check
                  {story.items.length > 0 && (
                    <span className="count" title={`${story.items.length} to look at`}>
                      {story.items.length}
                    </span>
                  )}
                </button>
              </>
            )}
          </div>
          <div className="side-body">
            {(side === "regions" || !on) && page && (
              <RegionPanel
                page={page}
                regions={regions}
                selected={selected}
                busy={busy}
                translate={on}
                onSelect={setSelected}
                onCommit={commit}
                onRetranslate={async (id) => {
                  setStatus("Translating one line…");
                  try {
                    await api.retranslate(page.id, id);
                    await loadRegions(page.id);
                    await loadUndo();
                    setStatus("New translation ready.");
                    letter([page.id]);
                  } catch (e) {
                    fail(e);
                    setStatus("");
                  }
                }}
              />
            )}
            {on && side === "glossary" && <GlossaryPanel busy={busy} onError={fail} onChanged={() => loadPages()} />}
            {on && side === "story" && (
              <StoryPanel
                story={story}
                busy={running}
                words={COMIC}
                onCheck={checkStory}
                onShow={(s) => {
                  if (s.unit === pageId) setSelected(s.line);
                  else {
                    wanted.current = s.line;
                    setPageId(s.unit);
                    setPicked([]);
                    anchor.current = s.unit;
                  }
                }}
                onUse={applySuggestions}
                onNotes={() => {
                  loadPages().catch(fail);
                  story.reload().catch(fail);
                }}
                onError={fail}
              />
            )}
          </div>
        </div>
      </div>
      {reading && (
        <Reader
          pages={pages}
          start={pageId}
          rtl={project.profile.reading_order === "right-to-left"}
          cleanOnly={!on}
          onClose={(id) => {
            setReading(false);
            if (id != null && id !== pageId) {
              setPageId(id);
              setPicked([]);
            }
          }}
        />
      )}
      {dialog === "export" && (
        <ExportDialog
          picked={chosen.length > 1 ? seqs : ""}
          langs={langs}
          current={project.profile.target_lang}
          translated={on}
          chapters={[...new Set(pages.map((p) => p.chapter ?? ""))]}
          onFound={loadPages}
          onClose={() => setDialog(null)}
          onDone={setStatus}
        />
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
      {dialog === "story" && (
        <StoryQuestion
          onError={fail}
          onClose={(check) => {
            setDialog(null);
            if (check) checkStory({});
          }}
        />
      )}
      {dialog === "profile" && (
        <ProfileDialog
          profile={project.profile}
          onClose={() => setDialog(null)}
          onSaved={(p) => {
            onProfile(p);
            setDialog(null);
            loadPages();
          }}
        />
      )}
    </>
  );
}

/** Screens to fit pages to, as width × height in pixels. */
const SCREENS: [string, [number, number] | null][] = [
  ["Original size", null],
  ["Kindle Paperwhite / Oasis", [1236, 1648]],
  ["Kindle Scribe", [1860, 2480]],
  ["Kobo Clara", [1072, 1448]],
  ["Kobo Libra", [1264, 1680]],
  ["Kobo Sage / Elipsa", [1440, 1920]],
  ["reMarkable", [1404, 1872]],
  ["Phone (1080 wide)", [1080, 2340]],
  ["Tablet (2048 × 2732)", [2048, 2732]],
];

const FORMATS: [ExportFormat, string][] = [
  ["cbz", "CBZ comic archive"],
  ["epub", "EPUB e-book (fixed layout, one page per screen)"],
  ["pdf", "PDF"],
  ["png", "Folder of PNG pictures"],
  ["jpg", "Folder of JPG pictures"],
  ["webp", "Folder of WebP pictures"],
  ["txt", "Script as text"],
  ["json", "Script as JSON"],
];

/** What redoing a step also redoes; nothing is translated when the pages are only cleaned. */
function redoes(s: Stage, translated: boolean): string {
  return translated ? REDO[s] : REDO[s].replace("translation, ", "");
}

/** What redoing each step also redoes: the steps that use its result. */
const REDO: Record<Stage, string> = {
  detect: "Detection, then everything after",
  ocr: "Reading the text, then translation, cleaning and lettering",
  translate: "Translation, then lettering",
  inpaint: "Cleaning, then lettering",
  typeset: "Lettering",
};

/** The page has been lettered before, and its cleaning or lettering is out of date. */
function toLetter(p: PageInfo): boolean {
  return p.status[4] !== "none" && p.status.slice(3).some((s) => s !== "ok");
}

/** Page numbers as short ranges: 1, 2, 3, 5 → "1-3, 5". */
function ranges(nums: number[]): string {
  const s = [...new Set(nums)].sort((a, b) => a - b);
  const out: string[] = [];
  for (let i = 0; i < s.length; ) {
    let j = i;
    while (j + 1 < s.length && s[j + 1] === s[j] + 1) j++;
    out.push(j > i ? `${s[i]}-${s[j]}` : `${s[i]}`);
    i = j + 1;
  }
  return out.join(", ");
}

type PageChoice = "all" | "translated" | "range";

function ExportDialog({
  picked,
  langs,
  current,
  translated,
  chapters,
  onFound,
  onClose,
  onDone,
}: {
  /** The pages picked in the editor, as ranges, if more than one. */
  picked: string;
  langs: string[];
  current: string;
  /** Off when the pages are only cleaned. */
  translated: boolean;
  /** The chapters pages were imported from; "" for pages without one. */
  chapters: string[];
  /** Chapters of an older project were found. */
  onFound: () => Promise<unknown>;
  onClose: () => void;
  onDone: (s: string) => void;
}) {
  const [format, setFormat] = useState<ExportFormat>("cbz");
  const [chosen, setChosen] = useState<string[]>([current]);
  const [screen, setScreen] = useState(0);
  const [grey, setGrey] = useState(false);
  const [which, setWhich] = useState<PageChoice>(picked ? "range" : "all");
  const [range, setRange] = useState(picked);
  const pages: ExportPages = which === "range" ? { range } : which;
  const pictures = format !== "txt" && format !== "json";
  const [clean, setClean] = useState(false);
  const [split, setSplit] = useState(true);
  const [finding, setFinding] = useState(false);
  const unknown = chapters.every((c) => !c);
  const byChapter = chapters.length > 1 && split;
  const folder = ["png", "jpg", "webp"].includes(format);
  const cleaned = pictures && clean;
  // Without lettering, the pages are the same in every language.
  const into = cleaned ? [current] : chosen;
  const word = translated && !cleaned ? "translated" : cleaned ? "cleaned" : "finished";
  const options: ExportOptions = pictures
    ? { fit: SCREENS[screen][1], grey, quality: 90, pages, cleaned, by_chapter: byChapter }
    : { fit: null, grey: false, quality: 90, pages, by_chapter: byChapter };
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  /** Projects imported by an older version do not know their chapters; the original folder tells. */
  async function find() {
    setError(null);
    const from = await open({ directory: true, title: "Choose the folder the pages were imported from" });
    if (typeof from !== "string") return;
    setFinding(true);
    try {
      await api.findChapters([from]);
      await onFound();
    } catch (e) {
      setError(message(e));
    } finally {
      setFinding(false);
    }
  }
  async function go() {
    setError(null);
    const dest = folder || byChapter
      ? await open({ directory: true, title: "Export into this folder" })
      : await save({ filters: [{ name: format.toUpperCase(), extensions: [format] }] });
    if (typeof dest !== "string") return;
    setBusy(true);
    try {
      if (into.length === 1 && into[0] === current) {
        const r = await api.exportProject(format, dest, options);
        onDone(
          `Exported ${r.pages} pages${r.chapters ? ` in ${r.chapters} chapters` : ""} to ${r.path}.${r.originals.length ? ` Pages ${ranges(r.originals)} are not ${word} yet and were exported as they are.` : ""}`,
        );
      } else {
        const all = await api.exportLanguages(format, dest, into, options);
        const parts = all.map(
          ([l, r]) => `${langName(l)}: ${r.path}${r.originals.length ? ` (${r.originals.length} pages untranslated)` : ""}`,
        );
        onDone(`Exported ${parts.join("; ")}.`);
      }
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
        {FORMATS.map(([f, n]) => (
          <label key={f} className="check">
            <input type="radio" checked={format === f} onChange={() => setFormat(f)} />
            {n}
          </label>
        ))}
        <div className="form">
          <span className="muted">Pages</span>
          <div className="col">
            <label className="check">
              <input type="radio" checked={which === "all"} onChange={() => setWhich("all")} />
              All pages
            </label>
            <label className="check">
              <input type="radio" checked={which === "translated"} onChange={() => setWhich("translated")} />
              {word[0].toUpperCase() + word.slice(1)} pages only
            </label>
            <label className="check">
              <input type="radio" checked={which === "range"} onChange={() => setWhich("range")} />
              <input
                type="text"
                placeholder="e.g. 1-5, 8, 11-13"
                value={range}
                onFocus={() => setWhich("range")}
                onChange={(e) => setRange(e.target.value)}
              />
            </label>
            {which !== "all" && (
              <span className="muted small">
                Files keep their page numbers{byChapter ? " within the chapter" : ""}, so pages 5 and 7 export as 0005 and
                0007.
              </span>
            )}
          </div>
          {chapters.length > 1 && (
            <>
              <span className="muted">Chapters</span>
              <div className="col">
                <label className="check">
                  <input type="checkbox" checked={split} onChange={(e) => setSplit(e.target.checked)} />
                  {folder ? "One folder per chapter" : "One file per chapter"}, as they were imported (
                  {chapters.filter(Boolean).length})
                </label>
                {split && (
                  <span className="muted small" title={chapters.filter(Boolean).join("\n")}>
                    {chapters.filter(Boolean).slice(0, 3).join(", ")}
                    {chapters.filter(Boolean).length > 3 ? ", …" : ""}. Pages count from 1 in each.
                  </span>
                )}
              </div>
            </>
          )}
          {unknown && (
            <>
              <span className="muted">Chapters</span>
              <div className="col">
                <div>
                  <button className="small" disabled={finding || busy} onClick={find}>
                    {finding ? "Looking…" : "Find chapters…"}
                  </button>
                </div>
                <span className="muted small">
                  To export each chapter separately, choose the folder these pages were imported from. Nothing is translated
                  again.
                </span>
              </div>
            </>
          )}
        </div>
        {pictures && (
          <div className="form">
            <span className="muted">Lettering</span>
            <label className="check">
              <input type="checkbox" checked={!clean} onChange={(e) => setClean(!e.target.checked)} />
              {clean
                ? "Off: only the cleaned art, to letter in another program"
                : translated
                  ? "Turn off to export the cleaned pages without text"
                  : "Includes lines you typed; turn off for empty bubbles"}
            </label>
            <span className="muted">Fit pages to</span>
            <select value={screen} onChange={(e) => setScreen(Number(e.target.value))}>
              {SCREENS.map(([n], i) => (
                <option key={n} value={i}>
                  {n}
                </option>
              ))}
            </select>
            <span className="muted">E-ink</span>
            <label className="check">
              <input type="checkbox" checked={grey} onChange={(e) => setGrey(e.target.checked)} />
              Shades of grey only (smaller files)
            </label>
          </div>
        )}
        {langs.length > 1 && translated && !cleaned && (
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
              <span className="muted small">
                Each language is saved separately: files get the language code in their name, folders get one folder per
                language.
              </span>
            )}
          </>
        )}
        {error && <div className="error">{error}</div>}
        <div className="row" style={{ justifyContent: "flex-end" }}>
          <button onClick={onClose}>Cancel</button>
          <button
            className="primary"
            disabled={busy || finding || !into.length || (which === "range" && !range.trim())}
            onClick={go}
          >
            {busy ? "Exporting…" : "Choose where…"}
          </button>
        </div>
      </div>
    </div>
  );
}

export function LanguagesDialog({
  project,
  langs,
  onClose,
  onTranslate,
  onRemoved,
}: {
  project: ProjectInfo;
  langs: string[];
  onClose: () => void;
  onTranslate: (langs: string[]) => void;
  onRemoved: () => void;
}) {
  const current = project.profile.target_lang;
  const [list, setList] = useState<string[]>(langs);
  const [checked, setChecked] = useState<string[]>([]);
  const [add, setAdd] = useState("");
  const [error, setError] = useState<string | null>(null);
  const others = TARGET_LANGS.filter(([c]) => !list.includes(c) && c !== project.profile.source_lang);
  async function remove(l: string) {
    // One added in this dialog has nothing saved yet.
    if (!langs.includes(l)) {
      setList((x) => x.filter((y) => y !== l));
      setChecked((x) => x.filter((y) => y !== l));
      return;
    }
    const ok = await ask(`Remove ${langName(l)} from this project? Its translations and lettered pages are deleted.`, {
      kind: "warning",
      okLabel: "Remove",
    });
    if (!ok) return;
    try {
      await api.removeLanguage(l);
      setList((x) => x.filter((y) => y !== l));
      setChecked((x) => x.filter((y) => y !== l));
      onRemoved();
    } catch (e) {
      setError(message(e));
    }
  }
  return (
    <div className="modal-back" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="card modal">
        <h2>Languages</h2>
        <p className="muted small" style={{ margin: 0 }}>
          {project.kind === "novel"
            ? "Each language keeps its own translations and glossary, so you can switch between them at any time."
            : "Detection, OCR and cleaning are shared. Each language keeps its own translations, glossary and lettered pages, so you can switch between them at any time."}
        </p>
        {list.map((l) => (
          <div key={l} className="row">
            <label className="check grow">
              <input
                type="checkbox"
                checked={checked.includes(l)}
                onChange={(e) => setChecked((c) => (e.target.checked ? [...c, l] : c.filter((x) => x !== l)))}
              />
              {langName(l)}
              {l === current && <span className="muted small"> (shown now)</span>}
            </label>
            {l !== current && <button onClick={() => remove(l)}>Remove</button>}
          </div>
        ))}
        <div className="row">
          <select className="grow" value={add} onChange={(e) => setAdd(e.target.value)}>
            <option value="">Add a language…</option>
            {others.map(([c, n]) => (
              <option key={c} value={c}>
                {n}
              </option>
            ))}
          </select>
          <button
            disabled={!add}
            onClick={() => {
              setList((x) => [...x, add]);
              setChecked((x) => [...x, add]);
              setAdd("");
            }}
          >
            Add
          </button>
        </div>
        {error && <div className="error">{error}</div>}
        <div className="row" style={{ justifyContent: "flex-end" }}>
          <button onClick={onClose}>Close</button>
          <button
            className="primary"
            disabled={!checked.length}
            onClick={() => {
              onClose();
              onTranslate(list.filter((l) => checked.includes(l)));
            }}
          >
            Translate {checked.length > 1 ? `into ${checked.length} languages` : "the checked language"}
          </button>
        </div>
      </div>
    </div>
  );
}

export function ProfileDialog({
  profile,
  kind: profile_kind = "comic",
  onClose,
  onSaved,
}: {
  profile: Profile;
  kind?: "comic" | "novel";
  onClose: () => void;
  onSaved: (p: Profile) => void;
}) {
  const [p, setP] = useState<Profile>(structuredClone(profile));
  const [all, setAll] = useState<Profile[]>([]);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    api.profiles().then(setAll);
  }, []);
  async function apply() {
    try {
      await api.setProjectProfile(p);
      onSaved(p);
    } catch (e) {
      setError(message(e));
    }
  }
  return (
    <div className="modal-back" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="card modal" style={{ width: "min(760px, 94vw)" }}>
        <div className="row">
          <h2 className="grow">This project's settings</h2>
          <select
            value=""
            onChange={(e) => {
              const n = all.find((x) => x.name === e.target.value);
              if (n) setP(structuredClone(n));
            }}
          >
            <option value="">Start from a profile…</option>
            {all.map((x) => (
              <option key={x.name}>{x.name}</option>
            ))}
          </select>
        </div>
        <p className="muted small" style={{ margin: 0 }}>
          Changes apply to this project only. Pages whose results depend on a changed setting are marked out of date.
        </p>
        <ProfileForm value={p} onChange={setP} novel={profile_kind === "novel"} />
        {error && <div className="error">{error}</div>}
        <div className="row" style={{ justifyContent: "flex-end" }}>
          <button onClick={onClose}>Cancel</button>
          <button className="primary" onClick={apply}>
            Apply
          </button>
        </div>
      </div>
    </div>
  );
}
