import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open } from "@tauri-apps/plugin-dialog";
import { api, message, SOURCE_LANGS, TARGET_LANGS, type Profile, type ProjectInfo, type Recent } from "./api";

const FILES = ["jpg", "jpeg", "png", "webp", "avif", "pdf", "cbz", "zip", "cbr", "rar", "epub"];

export default function Home({ onOpen, onSettings }: { onOpen: (p: ProjectInfo) => void; onSettings: () => void }) {
  const [recent, setRecent] = useState<Recent[]>([]);
  const [profiles, setProfiles] = useState<Profile[]>([]);
  const [inputs, setInputs] = useState<string[]>([]);
  const [dir, setDir] = useState("");
  const [profile, setProfile] = useState("");
  const [source, setSource] = useState("");
  const [target, setTarget] = useState("");
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [over, setOver] = useState(false);
  const [info, setInfo] = useState<{ version: string; pdf: boolean } | null>(null);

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
    return () => {
      unDrop.then((f) => f());
      unImport.then((f) => f());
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
    setInputs(paths);
    setDir(await api.suggestDir(paths[0]));
  }

  async function pickFiles() {
    const r = await open({ multiple: true, filters: [{ name: "Manga pages", extensions: FILES }] });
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
      onOpen(await api.createProject(inputs, dir, profile, source || undefined, target || undefined));
    } catch (e) {
      setError(message(e));
    } finally {
      setBusy(null);
    }
  }

  const chosen = profiles.find((p) => p.name === profile);
  const from = source || chosen?.source_lang || "ja";
  const into = target || chosen?.target_lang || "en";
  return (
    <>
      <div className="topbar">
        <span className="brand">Manga Translator</span>
        <span className="grow" />
        <button onClick={onSettings}>Settings</button>
      </div>
      <div className="page">
        <div className="page-inner">
          <div className="card">
            <h2>New project</h2>
            {inputs.length === 0 ? (
              <div className={`drop ${over ? "over" : ""}`}>
                <p style={{ marginTop: 0 }}>Drop pages, a folder, a PDF, a CBZ / CBR or an EPUB here</p>
                <div className="row" style={{ justifyContent: "center" }}>
                  <button onClick={pickFiles}>Choose files…</button>
                  <button onClick={pickFolder}>Choose a folder…</button>
                </div>
                <p className="muted small" style={{ marginBottom: 0 }}>
                  JPG, PNG, WebP, AVIF, {info?.pdf === false ? "" : "PDF, "}CBZ, CBR, EPUB
                  {info?.pdf === false ? " (PDF needs PDFium: Settings → Models)" : ""}
                </p>
              </div>
            ) : (
              <div className="form">
                <span className="muted">Pages from</span>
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
                <span className="muted">Pages are in</span>
                <div className="row">
                  <select
                    value={from}
                    onChange={(e) => {
                      setSource(e.target.value);
                      if (into === e.target.value) setTarget(e.target.value === "en" ? "ja" : "en");
                    }}
                  >
                    {SOURCE_LANGS.map(([v, n]) => (
                      <option key={v} value={v}>
                        {n}
                      </option>
                    ))}
                  </select>
                  <span className="muted">translate into</span>
                  <select value={into} onChange={(e) => setTarget(e.target.value)}>
                    {TARGET_LANGS.filter(([v]) => v !== from).map(([v, n]) => (
                      <option key={v} value={v}>
                        {n}
                      </option>
                    ))}
                  </select>
                </div>
                <span />
                <span className="muted small">More languages can be added to the project later, from the editor.</span>
                <span className="muted">Profile</span>
                <div className="row">
                  <select className="grow" value={profile} onChange={(e) => setProfile(e.target.value)}>
                    {profiles.map((p) => (
                      <option key={p.name}>{p.name}</option>
                    ))}
                  </select>
                  {chosen && (
                    <span className={`badge ${chosen.local_only ? "local" : "remote"}`}>
                      {chosen.local_only ? "Stays on this computer" : `Text goes to ${chosen.translate.backend}`}
                    </span>
                  )}
                </div>
                <span />
                <div className="row">
                  <button className="primary" onClick={create} disabled={!!busy || !dir || !profile}>
                    Create project
                  </button>
                  {busy && <span className="muted">{busy}</span>}
                </div>
              </div>
            )}
            {error && <div className="error">{error}</div>}
          </div>

          <div className="card">
            <div className="row">
              <h2 className="grow">Recent projects</h2>
              <button onClick={openExisting}>Open a project…</button>
            </div>
            {recent.length === 0 && <span className="muted">None yet.</span>}
            {recent.map((r) => (
              <div key={r.dir} className="list-item" onClick={() => openDir(r.dir)}>
                <strong>{r.name}</strong>
                <span className="muted small grow">{r.dir}</span>
              </div>
            ))}
          </div>
          {info && <span className="muted small">Version {info.version}</span>}
        </div>
      </div>
    </>
  );
}
