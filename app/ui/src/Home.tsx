import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { ask, open } from "@tauri-apps/plugin-dialog";
import icon from "./icon.png";
import {
  api,
  message,
  FILES,
  NOVEL_FILES,
  SOURCE_LANGS,
  TARGET_LANGS,
  translates,
  type Profile,
  type ProjectInfo,
  type Recent,
} from "./api";

type Mode = "comic" | "novel";
const ext = (p: string) => p.split(".").pop()?.toLowerCase() ?? "";

export default function Home({ onOpen, onSettings }: { onOpen: (p: ProjectInfo) => void; onSettings: () => void }) {
  const [recent, setRecent] = useState<Recent[]>([]);
  const [profiles, setProfiles] = useState<Profile[]>([]);
  const [inputs, setInputs] = useState<string[]>([]);
  const [dir, setDir] = useState("");
  const [profile, setProfile] = useState("");
  const [source, setSource] = useState("");
  const [target, setTarget] = useState("");
  /** Whether to translate, if the user chose here; otherwise the profile says. */
  const [translate, setTranslate] = useState<boolean | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [scanning, setScanning] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [over, setOver] = useState(false);
  const [info, setInfo] = useState<{ version: string; pdf: boolean } | null>(null);
  const [mode, setModeState] = useState<Mode | null>(() => (localStorage.getItem("mode") as Mode | null) ?? null);
  const modeRef = useRef(mode);
  const scanningRef = useRef(false);
  scanningRef.current = scanning;
  modeRef.current = mode;
  const setMode = (m: Mode) => {
    localStorage.setItem("mode", m);
    setModeState(m);
    setInputs([]);
    setSource("");
    setTarget("");
    setTranslate(null);
  };

  function forgetRecent(dir: string) {
    setRecent((v) => v.filter((r) => r.dir !== dir));
    api.forgetRecent(dir).catch((e) => setError(message(e)));
  }

  async function clearRecent() {
    const ok = await ask(
      `Clear the list of ${recent.length} recent projects?\n\nOnly the list is emptied. The projects stay in their folders, and "Open a project…" opens them again.`,
      { kind: "warning", okLabel: "Clear list" },
    );
    if (!ok) return;
    setRecent([]);
    api.clearRecent().catch((e) => setError(message(e)));
  }

  useEffect(() => {
    api.recent().then(setRecent).catch((e) => setError(message(e)));
    api.appInfo().then(setInfo).catch(() => {});
    api
      .profiles()
      .then((p) => {
        setProfiles(p);
        setProfile((cur) => cur || p[0]?.name || "");
      })
      .catch((e) => setError(message(e)));
    const unDrop = getCurrentWebview().onDragDropEvent((e) => {
      if (e.payload.type === "enter" || e.payload.type === "over") setOver(true);
      else if (e.payload.type === "leave") setOver(false);
      else if (e.payload.type === "drop") {
        setOver(false);
        choose(e.payload.paths);
      }
    });
    const unImport = listen<number>("import", (e) => setBusy(`Importing… ${e.payload} pages so far`));
    const unScan = listen<[number, number | null]>("scan", (e) => {
      const [done, total] = e.payload;
      setScanning(true);
      setBusy(`Reading page ${Math.min(done + 1, total ?? done + 1)}${total ? ` of ${total}` : ""}…`);
    });
    return () => {
      unDrop.then((f) => f());
      unImport.then((f) => f());
      unScan.then((f) => f());
    };
  }, []);

  async function choose(paths: string[]) {
    if (!paths.length) return;
    setError(null);
    // A dropped project folder opens instead of starting a new one.
    if (paths.length === 1) {
      try {
        onOpen(await api.openProject(paths[0]));
        return;
      } catch {
        /* not a project: treat it as pages */
      }
    }
    // Text files can only be novels. Pictures and archives are comics,
    // unless a novel is being made: then they are scanned book pages.
    const exts = paths.map(ext);
    if (exts.every((e) => NOVEL_FILES.includes(e) && e !== "epub")) setMode("novel");
    else if (modeRef.current !== "novel" && exts.some((e) => FILES.includes(e) && e !== "epub")) setMode("comic");
    else if (!modeRef.current) setMode("comic");
    setInputs(paths);
    setDir(await api.suggestDir(paths[0]));
  }

  async function pickFiles() {
    const r = await open({
      multiple: true,
      filters:
        mode === "novel"
          ? [{ name: "Books and scanned pages", extensions: [...new Set([...NOVEL_FILES, ...FILES])] }]
          : [{ name: "Manga pages", extensions: FILES }],
    });
    if (r) choose(Array.isArray(r) ? r : [r]);
  }

  async function pickFolder() {
    const r = await open({ directory: true });
    if (typeof r === "string") choose([r]);
  }

  async function openExisting() {
    const r = await open({ directory: true, title: "Open a project folder" });
    if (typeof r === "string") openDir(r);
  }

  async function openDir(d: string) {
    setError(null);
    try {
      onOpen(await api.openProject(d));
    } catch (e) {
      setError(message(e));
    }
  }

  async function create() {
    setError(null);
    setBusy("Importing…");
    try {
      if (mode === "novel") {
        const [p, warnings] = await api.createNovel(inputs, dir, profile, source || undefined, target || undefined);
        if (warnings.length) setError(warnings.join(" "));
        onOpen(p);
      } else {
        onOpen(await api.createProject(inputs, dir, profile, source || undefined, target || undefined, translate ?? undefined));
      }
    } catch (e) {
      const m = message(e);
      setError(
        scanningRef.current && /cancel/i.test(m)
          ? "Stopped. The pages read so far are kept: create the project again to carry on from there."
          : m,
      );
    } finally {
      setBusy(null);
      setScanning(false);
    }
  }

  const chosen = profiles.find((p) => p.name === profile);
  // Scanned pages need a text reader, which only some languages have.
  const scanned = mode === "novel" && inputs.some((p) => !NOVEL_FILES.includes(ext(p)));
  const sources = mode === "novel" && !scanned ? TARGET_LANGS : SOURCE_LANGS;
  const from = source || chosen?.source_lang || "ja";
  const into = target || chosen?.target_lang || "en";
  const translating = mode === "novel" || (translate ?? (!chosen || translates(chosen)));
  return (
    <>
      <div className="topbar">
        <img src={icon} alt="" width={26} height={26} style={{ borderRadius: 6 }} />
        <span className="brand">Manga Translator</span>
        <span className="grow" />
        <button onClick={onSettings}>Settings</button>
      </div>
      <div className="page">
        <div className="page-inner">
          <div className="card">
            <h2>What do you want to translate?</h2>
            <div className="modes">
              <button className={`mode ${mode === "comic" ? "on" : ""}`} onClick={() => setMode("comic")}>
                <strong>Manga and comics</strong>
                <span className="muted small">
                  Pages are read, cleaned and lettered in the new language, or only cleaned. Manga, manhwa, manhua, webtoons and comics.
                </span>
              </button>
              <button className={`mode ${mode === "novel" ? "on" : ""}`} onClick={() => setMode("novel")}>
                <strong>Novels and light novels</strong>
                <span className="muted small">
                  Books are translated paragraph by paragraph, and saved as EPUB, Word, text, Markdown or a web page.
                </span>
              </button>
            </div>
          </div>

          {mode && (
          <div className="card">
            <h2>{mode === "novel" ? "New book" : "New project"}</h2>
            {inputs.length === 0 ? (
              <div className={`drop ${over ? "over" : ""}`}>
                {mode === "novel" ? (
                  <>
                    <p style={{ marginTop: 0 }}>Drop a book, or scanned pages: pictures, a folder, a PDF or a CBZ</p>
                    <div className="row" style={{ justifyContent: "center" }}>
                      <button onClick={pickFiles}>Choose files…</button>
                      <button onClick={pickFolder}>Choose a folder…</button>
                    </div>
                    <p className="muted small" style={{ marginBottom: 0 }}>
                      EPUB, DOCX, TXT, Markdown, HTML; or page pictures (JPG, PNG, WebP, AVIF), PDF, CBZ, CBR, whose
                      text is read into paragraphs. Several files become one book, in the order chosen. Books with DRM
                      cannot be read.
                    </p>
                  </>
                ) : (
                  <>
                    <p style={{ marginTop: 0 }}>Drop pages, a folder, a PDF, a CBZ / CBR or an EPUB here</p>
                    <div className="row" style={{ justifyContent: "center" }}>
                      <button onClick={pickFiles}>Choose files…</button>
                      <button onClick={pickFolder}>Choose a folder…</button>
                    </div>
                    <p className="muted small" style={{ marginBottom: 0 }}>
                      JPG, PNG, WebP, AVIF, {info?.pdf === false ? "" : "PDF, "}CBZ, CBR, EPUB
                      {info?.pdf === false ? " (PDF needs PDFium: Settings → Models)" : ""}
                    </p>
                  </>
                )}
              </div>
            ) : (
              <div className="form">
                <span className="muted">{mode === "novel" ? "Book" : "Pages from"}</span>
                <div className="row">
                  <span className="grow" title={inputs.join("\n")}>
                    {inputs.length === 1 ? inputs[0] : `${inputs.length} items`}
                  </span>
                  <button onClick={() => setInputs([])} disabled={!!busy}>
                    Change
                  </button>
                </div>
                <span className="muted">Project folder</span>
                <div className="row">
                  <input className="grow" type="text" value={dir} onChange={(e) => setDir(e.target.value)} />
                  <button
                    disabled={!!busy}
                    onClick={async () => {
                      const r = await open({ directory: true, title: "Where to put the project" });
                      if (typeof r === "string") setDir(`${r}\\${dir.split(/[\\/]/).pop()}`);
                    }}
                  >
                    Browse…
                  </button>
                </div>
                <span className="muted">{mode === "novel" ? "The book is in" : "Pages are in"}</span>
                <div className="row">
                  <select
                    value={from}
                    onChange={(e) => {
                      setSource(e.target.value);
                      if (into === e.target.value) setTarget(e.target.value === "en" ? "ja" : "en");
                    }}
                  >
                    {sources.map(([v, n]) => (
                      <option key={v} value={v}>
                        {n}
                      </option>
                    ))}
                  </select>
                  <span className="muted">{translating ? "translate into" : "your own text is in"}</span>
                  <select value={into} onChange={(e) => setTarget(e.target.value)}>
                    {TARGET_LANGS.filter(([v]) => v !== from).map(([v, n]) => (
                      <option key={v} value={v}>
                        {n}
                      </option>
                    ))}
                  </select>
                </div>
                {translating && (
                  <>
                    <span />
                    <span className="muted small">More languages can be added later, from the editor.</span>
                  </>
                )}
                {mode === "comic" && (
                  <>
                    <span className="muted">Translate the text</span>
                    <label className="check">
                      <input type="checkbox" checked={translating} onChange={(e) => setTranslate(e.target.checked)} />
                      {translating
                        ? "Turn off to only clean the pages, if you translate yourself"
                        : "Off: the text is erased, and you get clean pages. No translation model is needed."}
                    </label>
                  </>
                )}
                <span className="muted">Profile</span>
                <div className="row">
                  <select className="grow" value={profile} onChange={(e) => setProfile(e.target.value)}>
                    {profiles.map((p) => (
                      <option key={p.name}>{p.name}</option>
                    ))}
                  </select>
                  {chosen && (
                    <span className={`badge ${chosen.local_only || !translating ? "local" : "remote"}`}>
                      {chosen.local_only || !translating ? "Stays on this computer" : `Text goes to ${chosen.translate.backend}`}
                    </span>
                  )}
                </div>
                {scanned && (
                  <>
                    <span />
                    <span className="muted small">
                      Scanned pages are read one at a time, which takes a few seconds a page (a long book can take an
                      hour). Pages already read are kept, so you can stop and carry on later.
                    </span>
                  </>
                )}
                <span />
                <div className="row">
                  <button className="primary" onClick={create} disabled={!!busy || !dir || !profile}>
                    Create project
                  </button>
                  {busy && <span className="muted">{busy}</span>}
                  {busy && scanning && <button onClick={() => api.cancel()}>Stop</button>}
                </div>
              </div>
            )}
            {error && <div className="error">{error}</div>}
          </div>
          )}

          <div className="card">
            <div className="row">
              <h2 className="grow">Recent projects</h2>
              {recent.length > 0 && (
                <button title="Empty this list. The projects themselves are not deleted." onClick={clearRecent}>
                  Clear list
                </button>
              )}
              <button onClick={openExisting}>Open a project…</button>
            </div>
            {recent.length === 0 && <span className="muted">None yet.</span>}
            {recent.map((r) => (
              <div key={r.dir} className="list-item" onClick={() => openDir(r.dir)}>
                <strong>{r.name}</strong>
                <span className="badge">{r.kind === "novel" ? "Book" : "Comic"}</span>
                <span className="muted small grow">{r.dir}</span>
                <button
                  className="forget"
                  title="Remove from this list. The project itself is not deleted."
                  aria-label={`Remove ${r.name} from recent projects`}
                  onClick={(e) => {
                    e.stopPropagation();
                    forgetRecent(r.dir);
                  }}
                >
                  ×
                </button>
              </div>
            ))}
          </div>
          {info && <span className="muted small">Version {info.version} · Built with PLaMo</span>}
        </div>
      </div>
    </>
  );
}
