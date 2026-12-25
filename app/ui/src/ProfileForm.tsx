import { open } from "@tauri-apps/plugin-dialog";
import { useEffect, useState } from "react";
import { api, SOURCE_LANGS, TARGET_LANGS, translates, type ModelView, type Profile } from "./api";

/** The model list's last choice, which asks for a file instead. */
const OWN_FILE = "\u0000own-file";
const PROMPTS: [string, string][] = [
  ["", "Automatic"],
  ["json", "General instructions (most chat models)"],
  ["hy-mt2", "Hy-MT2"],
  ["plamo", "PLaMo Translate"],
];
const fileName = (path: string) => path.split(/[\\/]/).pop() ?? path;

const BACKENDS: Record<Profile["translate"]["backend"], string> = {
  "llama-server": "Bundled llama.cpp (this computer)",
  "openai-compat": "OpenAI-compatible server (Ollama, LM Studio, OpenRouter…)",
  anthropic: "Anthropic (Claude)",
  gemini: "Google Gemini",
};
const DEVICES = ["auto", "directml", "cuda", "coreml", "cpu"];

/** Edits the settings people change most. Other fields keep their values. */
/** `novel` hides what only comics use: reading order, lettering, pages and models. */
export default function ProfileForm({
  value: p,
  onChange,
  novel = false,
}: {
  value: Profile;
  onChange: (p: Profile) => void;
  novel?: boolean;
}) {
  const [models, setModels] = useState<ModelView[]>([]);
  const [fonts, setFonts] = useState<string[]>([]);
  useEffect(() => {
    api.models().then(setModels);
    api.fonts().then(setFonts);
  }, []);
  const set = <K extends keyof Profile>(section: K, patch: Partial<Profile[K]>) =>
    onChange({ ...p, [section]: { ...(p[section] as object), ...patch } });
  const t = p.translate;
  const local = t.backend === "llama-server";
  const on = novel || translates(p);
  const translators = models.filter((m) => m.stage === "translate");
  const r = p.review;
  const reviewers = models.filter((m) => m.stage === "review");
  const num = (s: string) => (s === "" ? 0 : Number(s));

  return (
    <div className="form">
      <span className="muted">Name</span>
      <input type="text" value={p.name} onChange={(e) => onChange({ ...p, name: e.target.value })} />
      <span className="muted">Pages are in</span>
      <select value={p.source_lang} onChange={(e) => onChange({ ...p, source_lang: e.target.value })}>
        {SOURCE_LANGS.map(([v, n]) => (
          <option key={v} value={v}>
            {n}
          </option>
        ))}
      </select>
      <span className="muted">{on ? "Translate into" : "Your own text is in"}</span>
      <select value={p.target_lang} onChange={(e) => onChange({ ...p, target_lang: e.target.value })}>
        {TARGET_LANGS.filter(([v]) => v !== p.source_lang).map(([v, n]) => (
          <option key={v} value={v}>
            {n}
          </option>
        ))}
      </select>
      {!novel && (
        <>
          <span className="muted">Reading order</span>
          <select
            value={p.reading_order}
            onChange={(e) => onChange({ ...p, reading_order: e.target.value as Profile["reading_order"] })}
          >
            <option value="right-to-left">Right to left (manga)</option>
            <option value="left-to-right">Left to right</option>
          </select>
        </>
      )}
      <span className="muted">Keep everything local</span>
      <label className="check">
        <input
          type="checkbox"
          checked={p.local_only}
          onChange={(e) => onChange({ ...p, local_only: e.target.checked })}
        />
        Refuse any connection that leaves this computer during a run
      </label>

      <h3 className="span" style={{ marginTop: 8 }}>
        Translation
      </h3>
      {!novel && (
        <>
          <span className="muted">Translate the text</span>
          <label className="check">
            <input type="checkbox" checked={on} onChange={(e) => set("translate", { enabled: e.target.checked })} />
            {on
              ? "Turn off to only clean the pages, if you translate yourself"
              : "Off: the text is erased, and only lines you type are lettered"}
          </label>
        </>
      )}
      {on && (
        <>
      <span className="muted">Service</span>
      <select
        value={t.backend}
        onChange={(e) => {
          const backend = e.target.value as Profile["translate"]["backend"];
          const remote = backend !== "llama-server";
          onChange({
            ...p,
            local_only: remote ? false : p.local_only,
            translate: {
              ...t,
              backend,
              api_key_ref:
                backend === "anthropic" || backend === "gemini"
                  ? `keychain:manga-translator/${backend}`
                  : remote
                    ? t.api_key_ref
                    : null,
              concurrency: remote ? Math.max(t.concurrency, 2) : 1,
            },
          });
        }}
      >
        {Object.entries(BACKENDS).map(([v, n]) => (
          <option key={v} value={v}>
            {n}
          </option>
        ))}
      </select>
      <span className="muted">Model</span>
      {local ? (
        <select
          value={t.model}
          title={t.model}
          onChange={async (e) => {
            if (e.target.value !== OWN_FILE) {
              set("translate", { model: e.target.value });
              return;
            }
            const file = await open({
              title: "Choose a translation model",
              filters: [{ name: "GGUF model", extensions: ["gguf"] }],
            });
            if (typeof file === "string") set("translate", { model: file });
          }}
        >
          {!translators.some((m) => m.id === t.model) && <option value={t.model}>{fileName(t.model)}</option>}
          {translators.map((m) => (
            <option key={m.id} value={m.id}>
              {m.name} {m.installed ? "" : "(not downloaded)"}
            </option>
          ))}
          <option value={OWN_FILE}>Your own model file (.gguf)…</option>
        </select>
      ) : (
        <input type="text" value={t.model} onChange={(e) => set("translate", { model: e.target.value })} />
      )}
      {(local || t.backend === "openai-compat") && (
        <>
          <span className="muted" title="How the request is worded. Automatic goes by the model's name.">
            Prompt format
          </span>
          <select
            value={t.prompt_style ?? ""}
            onChange={(e) => set("translate", { prompt_style: e.target.value || null })}
          >
            {PROMPTS.map(([v, n]) => (
              <option key={v} value={v}>
                {n}
              </option>
            ))}
          </select>
        </>
      )}
      {t.backend === "openai-compat" && (
        <>
          <span className="muted">Server address</span>
          <input
            type="text"
            placeholder="http://127.0.0.1:11434/v1"
            value={t.base_url ?? ""}
            onChange={(e) => set("translate", { base_url: e.target.value || null })}
          />
        </>
      )}
      {!local && (
        <>
          <span className="muted">API key</span>
          <input
            type="text"
            placeholder="keychain:manga-translator/name (blank for none)"
            value={t.api_key_ref ?? ""}
            onChange={(e) => set("translate", { api_key_ref: e.target.value || null })}
          />
          <span className="muted">Send the page picture</span>
          <label className="check">
            <input
              type="checkbox"
              checked={t.include_page_image}
              onChange={(e) => set("translate", { include_page_image: e.target.checked })}
            />
            Lets the model see who is speaking; the picture leaves this computer
          </label>
          <span className="muted">Requests at once</span>
          <input
            type="number"
            min={1}
            max={8}
            value={t.concurrency}
            onChange={(e) => set("translate", { concurrency: Math.max(1, num(e.target.value)) })}
          />
        </>
      )}
      {local && (
        <>
          <span className="muted">Use the GPU</span>
          <label className="check">
            <input
              type="checkbox"
              checked={t.use_gpu}
              onChange={(e) => set("translate", { use_gpu: e.target.checked })}
            />
            Faster; needs enough graphics memory for the model
          </label>
        </>
      )}
      <span className="muted">Earlier pages as context</span>
      <input
        type="number"
        min={0}
        max={5}
        value={t.context_pages}
        onChange={(e) => set("translate", { context_pages: num(e.target.value) })}
      />
      <span className="muted">Honorifics</span>
      <select
        value={p.style.honorifics}
        onChange={(e) => set("style", { honorifics: e.target.value as Profile["style"]["honorifics"] })}
      >
        <option value="keep">Keep (-san, -kun, senpai)</option>
        <option value="adapt">Adapt to the target language</option>
      </select>
      <h3 className="span" style={{ marginTop: 8 }}>
        Story check (optional)
      </h3>
      <span className="muted" title="The second model that looks for the wrong person. Whether the check runs is chosen in Settings.">
        Service
      </span>
      <select value={r.backend} onChange={(e) => set("review", { backend: e.target.value as Profile["review"]["backend"] })}>
        <option value="llama-server">{BACKENDS["llama-server"]}</option>
        <option value="openai-compat">Your own llama.cpp server on this computer</option>
      </select>
      <span className="muted">Model</span>
      {r.backend === "llama-server" ? (
        <select
          value={r.model}
          title={r.model}
          onChange={async (e) => {
            if (e.target.value !== OWN_FILE) {
              set("review", { model: e.target.value });
              return;
            }
            const file = await open({
              title: "Choose a model for the story check",
              filters: [{ name: "GGUF model", extensions: ["gguf"] }],
            });
            if (typeof file === "string") set("review", { model: file });
          }}
        >
          {!reviewers.some((m) => m.id === r.model) && <option value={r.model}>{fileName(r.model)}</option>}
          {reviewers.map((m) => (
            <option key={m.id} value={m.id}>
              {m.name} {m.installed ? "" : "(not downloaded)"}
            </option>
          ))}
          <option value={OWN_FILE}>Your own model file (.gguf)…</option>
        </select>
      ) : (
        <input type="text" value={r.model} onChange={(e) => set("review", { model: e.target.value })} />
      )}
      {r.backend === "llama-server" ? (
        <>
          <span className="muted">Use the GPU</span>
          <label className="check">
            <input type="checkbox" checked={r.use_gpu} onChange={(e) => set("review", { use_gpu: e.target.checked })} />
            Much faster; the translation model is closed first
          </label>
        </>
      ) : (
        <>
          <span className="muted">Server address</span>
          <input
            type="text"
            placeholder="http://127.0.0.1:8080/v1"
            value={r.base_url ?? ""}
            onChange={(e) => set("review", { base_url: e.target.value || null })}
          />
        </>
      )}
        </>
      )}
      {!novel && (
        <>
      <h3 className="span" style={{ marginTop: 8 }}>
        Lettering
      </h3>
      <span className="muted">Sound effects</span>
      <select value={p.style.sfx} onChange={(e) => set("style", { sfx: e.target.value as Profile["style"]["sfx"] })}>
        <option value="leave">Leave the art alone</option>
        <option value="annotate">Small note beside the effect</option>
        <option value="replace">Replace with lettering</option>
      </select>
      <span className="muted" title="Speech bubbles">
        Dialogue font
      </span>
      <FontSelect fonts={fonts} value={p.typeset.font} onChange={(font) => set("typeset", { font })} />
      <span className="muted" title="Used where the original letters a line larger than the rest of the page">
        Shout font
      </span>
      <FontSelect
        fonts={fonts}
        value={p.typeset.shout_font}
        same="Same as dialogue"
        onChange={(shout_font) => set("typeset", { shout_font })}
      />
      <span className="muted">Sound-effect font</span>
      <FontSelect
        fonts={fonts}
        value={p.typeset.sfx_font}
        same="Same as dialogue"
        onChange={(sfx_font) => set("typeset", { sfx_font })}
      />
      <span className="muted" title="Narration boxes, text outside bubbles and notes beside sound effects">
        Box and side-text font
      </span>
      <FontSelect
        fonts={fonts}
        value={p.typeset.box_font}
        same="Same as dialogue"
        onChange={(box_font) => set("typeset", { box_font })}
      />
      <span className="muted">Style</span>
      <div className="row">
        <label className="check">
          <input
            type="checkbox"
            checked={p.typeset.uppercase}
            onChange={(e) => set("typeset", { uppercase: e.target.checked })}
          />
          All capitals
        </label>
        <label className="check">
          <input type="checkbox" checked={p.typeset.bold} onChange={(e) => set("typeset", { bold: e.target.checked })} />
          Bold
        </label>
      </div>
      <span className="muted">Size range (pt)</span>
      <div className="row">
        <input
          type="number"
          min={4}
          max={40}
          style={{ width: 80 }}
          value={p.typeset.min_size_pt}
          onChange={(e) => set("typeset", { min_size_pt: num(e.target.value) })}
        />
        <span className="muted">to</span>
        <input
          type="number"
          min={6}
          max={72}
          style={{ width: 80 }}
          value={p.typeset.max_size_pt}
          onChange={(e) => set("typeset", { max_size_pt: num(e.target.value) })}
        />
      </div>

      <h3 className="span" style={{ marginTop: 8 }}>
        Pages and models
      </h3>
      <span className="muted">Clean up scans</span>
      <div className="row">
        <label className="check">
          <input type="checkbox" checked={p.import.denoise} onChange={(e) => set("import", { denoise: e.target.checked })} />
          Remove specks
        </label>
        <label className="check">
          <input
            type="checkbox"
            checked={p.import.descreen}
            onChange={(e) => set("import", { descreen: e.target.checked })}
          />
          Soften print screen
        </label>
      </div>
      <span className="muted">Enlarge pages narrower than</span>
      <div className="row">
        <input
          type="number"
          min={0}
          step={100}
          style={{ width: 100 }}
          value={p.import.upscale_below_px}
          onChange={(e) => set("import", { upscale_below_px: num(e.target.value) })}
        />
        <span className="muted">pixels (0 = never)</span>
      </div>
      <span className="muted">Long webtoon strips</span>
      <select
        value={p.import.slice_long_strips}
        onChange={(e) => set("import", { slice_long_strips: e.target.value })}
      >
        <option value="auto">Cut into pages when very tall</option>
        <option value="on">Always cut</option>
        <option value="off">Never cut</option>
      </select>
      <span className="muted">Detection confidence</span>
      <input
        type="number"
        min={0.05}
        max={0.95}
        step={0.05}
        value={p.detect.threshold}
        onChange={(e) => set("detect", { threshold: num(e.target.value) })}
      />
      <span className="muted">Vision models run on</span>
      <select
        value={p.detect.device}
        onChange={(e) => {
          const device = e.target.value;
          onChange({
            ...p,
            detect: { ...p.detect, device },
            ocr: { ...p.ocr, device },
            inpaint: { ...p.inpaint, device },
          });
        }}
      >
        {DEVICES.map((d) => (
          <option key={d}>{d}</option>
        ))}
      </select>
        </>
      )}
    </div>
  );
}

/** A font list; `same` offers an empty value meaning the dialogue font. */
function FontSelect(props: { fonts: string[]; value: string; same?: string; onChange: (v: string) => void }) {
  const { fonts, value, same, onChange } = props;
  return (
    <select value={value} onChange={(e) => onChange(e.target.value)}>
      {same !== undefined && <option value="">{same}</option>}
      {value !== "" && !fonts.includes(value) && <option>{value}</option>}
      {fonts.map((f) => (
        <option key={f}>{f}</option>
      ))}
    </select>
  );
}
