import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { ask } from "@tauri-apps/plugin-dialog";
import { api, downloadPrompt, message, size, type ModelView, type Profile, type StoryChoice } from "./api";
import ProfileForm from "./ProfileForm";

type Tab = "profiles" | "story" | "keys" | "models" | "about";

export default function Settings({ onBack }: { onBack: () => void }) {
  const [tab, setTab] = useState<Tab>("profiles");
  return (
    <>
      <div className="topbar">
        <button onClick={onBack}>← Back</button>
        <span className="brand">Settings</span>
      </div>
      <div className="page">
        <div className="page-inner">
          <div className="tabs">
            {(["profiles", "story", "keys", "models", "about"] as Tab[]).map((t) => (
              <button key={t} className={tab === t ? "on" : ""} onClick={() => setTab(t)}>
                {{ profiles: "Profiles", story: "Story check", keys: "API keys", models: "Models", about: "About" }[t]}
              </button>
            ))}
          </div>
          {tab === "profiles" && <Profiles />}
          {tab === "story" && <StoryCheck />}
          {tab === "keys" && <Keys />}
          {tab === "models" && <Models />}
          {tab === "about" && <About />}
        </div>
      </div>
    </>
  );
}

function Profiles() {
  const [list, setList] = useState<Profile[]>([]);
  const [starters, setStarters] = useState<string[]>([]);
  const [edit, setEdit] = useState<Profile | null>(null);
  const [original, setOriginal] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);

  const load = () =>
    Promise.all([api.profiles(), api.starterNames()])
      .then(([p, s]) => {
        setList(p);
        setStarters(s);
      })
      .catch((e) => setError(message(e)));
  useEffect(() => {
    load();
  }, []);

  async function save() {
    if (!edit) return;
    setError(null);
    try {
      if (starters.includes(edit.name) && edit.name === original) {
        throw "Starter profiles cannot be changed. Give this one a new name.";
      }
      await api.saveProfile(edit);
      if (original && original !== edit.name && !starters.includes(original)) await api.deleteProfile(original);
      setOriginal(edit.name);
      setSaved(true);
      setTimeout(() => setSaved(false), 1500);
      load();
    } catch (e) {
      setError(message(e));
    }
  }

  async function remove(name: string) {
    if (!(await ask(`Delete the profile "${name}"? Projects that use it keep their own copy.`, { kind: "warning" })))
      return;
    try {
      await api.deleteProfile(name);
      if (edit?.name === name) setEdit(null);
      load();
    } catch (e) {
      setError(message(e));
    }
  }

  return (
    <div className="row" style={{ alignItems: "flex-start", gap: 16 }}>
      <div className="card" style={{ width: 280, flex: "none" }}>
        <h3>Profiles</h3>
        {list.map((p) => (
          <div
            key={p.name}
            className="list-item"
            style={edit?.name === p.name ? { background: "var(--panel-2)" } : undefined}
            onClick={() => {
              setEdit(structuredClone(p));
              setOriginal(p.name);
              setError(null);
            }}
          >
            <span className="grow">{p.name}</span>
            {starters.includes(p.name) ? (
              <span className="muted small">starter</span>
            ) : (
              <button
                className="link danger"
                onClick={(e) => {
                  e.stopPropagation();
                  remove(p.name);
                }}
              >
                Delete
              </button>
            )}
          </div>
        ))}
      </div>
      <div className="card grow">
        {!edit ? (
          <span className="muted">Choose a profile to see or change it. Starter profiles can be copied under a new name.</span>
        ) : (
          <>
            <ProfileForm value={edit} onChange={setEdit} />
            <div className="row">
              <button className="primary" onClick={save}>
                Save
              </button>
              <button
                onClick={() => {
                  setEdit({ ...edit, name: `${edit.name} (copy)` });
                  setOriginal(null);
                }}
              >
                Copy as new
              </button>
              {saved && <span className="muted">Saved</span>}
            </div>
          </>
        )}
        {error && <div className="error">{error}</div>}
      </div>
    </div>
  );
}

const CHOICES: [StoryChoice, string, string][] = [
  ["ask", "Ask me", "A question after a finished translation, until you choose."],
  ["always", "Always check", "Runs by itself after Translate all, for what changed."],
  ["never", "Never", "Only when you press the button in the editor's Story check tab."],
];

function StoryCheck() {
  const [choice, setChoice] = useState<StoryChoice | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    api
      .appSettings()
      .then((s) => setChoice(s.story_check))
      .catch((e) => setError(message(e)));
  }, []);
  async function choose(story_check: StoryChoice) {
    try {
      await api.setAppSettings({ ...(await api.appSettings()), story_check });
      setChoice(story_check);
    } catch (e) {
      setError(message(e));
    }
  }
  return (
    <div className="card">
      <p className="muted" style={{ margin: 0 }}>
        The original often leaves out who is meant, and the translation then guesses. In the story check a second model
        reads the story and lists the lines that seem to name the wrong person, such as “his” where it should be “her”.
        You decide about each one. It always runs on this computer, works for translations into English, and needs its own
        model (6.5 GB, asked before downloading). On a laptop graphics card with 8 GB it takes about 5 minutes per 100
        lines. It was tested with Japanese; other languages are experimental.
      </p>
      {CHOICES.map(([v, name, what]) => (
        <label key={v} className="check">
          <input type="radio" name="story-check" checked={choice === v} disabled={choice == null} onChange={() => choose(v)} />
          <span>
            {name} <span className="muted small">{what}</span>
          </span>
        </label>
      ))}
      <span className="muted small">Which model it uses is part of each profile.</span>
      {error && <div className="error">{error}</div>}
    </div>
  );
}

const KNOWN_KEYS = ["anthropic", "gemini", "openai"];

function Keys() {
  const [refs, setRefs] = useState<string[]>([]);
  const [have, setHave] = useState<Record<string, boolean>>({});
  const [typed, setTyped] = useState<Record<string, string>>({});
  const [name, setName] = useState("");
  const [error, setError] = useState<string | null>(null);

  async function load() {
    const fromProfiles = (await api.profiles())
      .map((p) => p.translate.api_key_ref)
      .filter((r): r is string => !!r);
    const all = [...new Set([...KNOWN_KEYS.map((k) => `keychain:manga-translator/${k}`), ...fromProfiles, ...refs])];
    setRefs(all);
    const h: Record<string, boolean> = {};
    for (const r of all) h[r] = await api.keyExists(r).catch(() => false);
    setHave(h);
  }
  useEffect(() => {
    load().catch((e) => setError(message(e)));
  }, []);

  async function store(r: string, value: string) {
    setError(null);
    try {
      await api.setKey(r, value);
      setTyped((t) => ({ ...t, [r]: "" }));
      await load();
    } catch (e) {
      setError(message(e));
    }
  }

  return (
    <div className="card">
      <p className="muted" style={{ margin: 0 }}>
        Keys are kept in the system's keychain. Profiles only name the key they use, for example{" "}
        <code>keychain:manga-translator/anthropic</code>. A key is sent only to its own provider, and only when a
        profile that uses it runs.
      </p>
      <table className="grid">
        <thead>
          <tr>
            <th>Key</th>
            <th>Stored</th>
            <th style={{ width: "45%" }}>Set a new value</th>
          </tr>
        </thead>
        <tbody>
          {refs.map((r) => (
            <tr key={r}>
              <td>
                <code>{r}</code>
              </td>
              <td>{have[r] ? "Yes" : <span className="muted">No</span>}</td>
              <td>
                <div className="row">
                  <input
                    className="grow"
                    type="password"
                    autoComplete="off"
                    placeholder="Paste the key"
                    value={typed[r] ?? ""}
                    onChange={(e) => setTyped({ ...typed, [r]: e.target.value })}
                  />
                  <button disabled={!typed[r]} onClick={() => store(r, typed[r].trim())}>
                    Save
                  </button>
                  {have[r] && (
                    <button className="danger" onClick={() => store(r, "")}>
                      Remove
                    </button>
                  )}
                </div>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      <div className="row">
        <span className="muted">Another key, named</span>
        <input type="text" placeholder="e.g. openrouter" value={name} onChange={(e) => setName(e.target.value)} />
        <button
          disabled={!/^[a-z0-9_.-]+$/i.test(name)}
          onClick={() => {
            setRefs([...refs, `keychain:manga-translator/${name}`]);
            setName("");
          }}
        >
          Add
        </button>
      </div>
      {error && <div className="error">{error}</div>}
    </div>
  );
}

interface Progress {
  id: string;
  file: string;
  done: number;
  total: number;
}

function Models() {
  const [models, setModels] = useState<ModelView[]>([]);
  const [progress, setProgress] = useState<Progress | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = () => api.models().then(setModels).catch((e) => setError(message(e)));
  useEffect(() => {
    load();
    const un = listen<Progress>("download", (e) => setProgress(e.payload));
    return () => {
      un.then((f) => f());
    };
  }, []);

  async function act(m: ModelView, what: "download" | "verify" | "delete") {
    setError(null);
    setNote(null);
    if (what === "download") {
      const ok = await ask(
        downloadPrompt(m),
        { title: "Download a model", kind: "info", okLabel: "Download" },
      );
      if (!ok) return;
    }
    if (what === "delete" && !(await ask(`Delete ${m.name} (${size(m.size)}) from this computer?`, { kind: "warning" })))
      return;
    setBusy(m.id);
    try {
      if (what === "download") await api.downloadModel(m.id);
      if (what === "verify") {
        await api.verifyModel(m.id);
        setNote(`${m.name}: every file matches its pinned hash and passed inspection.`);
      }
      if (what === "delete") await api.deleteModel(m.id);
    } catch (e) {
      setError(message(e));
    } finally {
      setBusy(null);
      setProgress(null);
      load();
    }
  }

  return (
    <div className="card">
      <table className="grid">
        <thead>
          <tr>
            <th>Model</th>
            <th>Stage</th>
            <th>Size</th>
            <th>Licence</th>
            <th />
          </tr>
        </thead>
        <tbody>
          {models.map((m) => (
            <tr key={m.id}>
              <td>
                <div>{m.name}</div>
                {m.note && <div className="muted small">{m.note}</div>}
                {busy === m.id && progress && (
                  <div className="col" style={{ gap: 3, marginTop: 4 }}>
                    <div className="progress">
                      <div style={{ width: `${(100 * progress.done) / Math.max(1, progress.total)}%` }} />
                    </div>
                    <span className="muted small">
                      {progress.file}: {size(progress.done)} of {size(progress.total)}
                    </span>
                  </div>
                )}
              </td>
              <td className="muted">{m.stage}</td>
              <td className="muted">{size(m.size)}</td>
              <td className="small">{m.license}</td>
              <td>
                <div className="row" style={{ justifyContent: "flex-end" }}>
                  {m.installed ? (
                    <>
                      <button disabled={!!busy} onClick={() => act(m, "verify")}>
                        Verify
                      </button>
                      <button className="danger" disabled={!!busy} onClick={() => act(m, "delete")}>
                        Delete
                      </button>
                    </>
                  ) : busy === m.id ? (
                    <button onClick={() => api.cancel()}>Cancel</button>
                  ) : (
                    <button disabled={!!busy} onClick={() => act(m, "download")}>
                      Download
                    </button>
                  )}
                </div>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      {note && <div className="muted">{note}</div>}
      {error && <div className="error">{error}</div>}
    </div>
  );
}

function About() {
  const [info, setInfo] = useState<{ version: string; home: string; pdf: boolean } | null>(null);
  const [fonts, setFonts] = useState<string[]>([]);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    api.appInfo().then(setInfo);
    api.fonts().then(setFonts);
  }, []);
  const link = (page: Parameters<typeof api.openPage>[0], text: string) => (
    <button className="link" onClick={() => api.openPage(page).catch((e) => setError(message(e)))}>
      {text}
    </button>
  );
  return (
    <div className="col" style={{ gap: 16 }}>
      <div className="card">
        <h2 style={{ margin: 0 }}>Ori's Manga Translator</h2>
        <span className="muted">
          Version {info?.version}. Translates comics and novels on your own computer. Free and open source (Apache 2.0),
          by Orian Apps. Built with PLaMo.
        </span>
        <div className="form">
          <span className="muted">Source code</span>
          <span>{link("source", "github.com/demon12-eng/manga-translator")}</span>
          <span className="muted">More</span>
          <span className="row wrap" style={{ gap: 16 }}>
            {link("releases", "Releases")}
            {link("issues", "Report a problem")}
            {link("privacy", "Privacy policy")}
            {link("licences", "Licences")}
          </span>
        </div>
        {error && <span className="error">{error}</span>}
      </div>
      <div className="card">
        <h3>Good to know</h3>
        <ul className="plain-list">
          <li>
            <strong>Speed depends on your computer.</strong> The models run on your own graphics card, processor and
            memory, so the same page can take seconds on one computer and minutes on another. Larger models are slower,
            and a model that does not fit your graphics memory runs partly or fully on the processor.
          </li>
          <li>
            <strong>Translations are made by a machine and can be wrong.</strong> Names, jokes and who is speaking are
            the usual mistakes. Read the result through before you share it.
          </li>
          <li>
            <strong>Models have their own licences,</strong> and some do not allow commercial use. The app shows the
            licence before each download.
          </li>
          <li>Translate only works you own or have the right to translate.</li>
          <li>The app comes as it is, without any warranty.</li>
        </ul>
      </div>
      <div className="card">
        <h3>This computer</h3>
        <div className="form">
          <span className="muted">Data folder</span>
          <code>{info?.home}</code>
          <span className="muted">PDF import and export</span>
          <span>{info?.pdf ? "Available" : "Needs PDFium (Models tab)"}</span>
          <span className="muted">Lettering fonts</span>
          <span className="small">{fonts.join(", ")}</span>
        </div>
        <p className="muted small" style={{ margin: 0 }}>
          No telemetry, no update checks. Network access happens only for downloads you confirm and, with a cloud
          profile, for translation requests to the provider you chose. Extra fonts can be put in the data folder's fonts
          folder.
        </p>
      </div>
    </div>
  );
}
