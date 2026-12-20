import { useEffect, useRef, useState } from "react";
import { api, type Kind, type PageInfo, type Region, type RegionStyle } from "./api";

const KINDS: Record<Kind, string> = { bubble_text: "Bubble", free_text: "Free text", sfx: "Sound effect" };

export default function RegionPanel({
  page,
  regions,
  selected,
  busy,
  onSelect,
  onCommit,
  onRetranslate,
}: {
  page: PageInfo;
  regions: Region[];
  selected: number | null;
  busy: boolean;
  onSelect: (id: number | null) => void;
  onCommit: (next: Region[], label: string) => unknown;
  onRetranslate: (id: number) => void;
}) {
  const [fonts, setFonts] = useState<string[]>([]);
  const [dragging, setDragging] = useState<number | null>(null);
  const [over, setOver] = useState<number | null>(null);
  const rows = useRef<Record<number, HTMLDivElement | null>>({});
  useEffect(() => {
    api.fonts().then(setFonts);
  }, []);
  useEffect(() => {
    if (selected != null) rows.current[selected]?.scrollIntoView({ block: "nearest" });
  }, [selected]);

  const change = (id: number, patch: Partial<Region>, label: string) =>
    onCommit(
      regions.map((r) => (r.id === id ? { ...r, ...patch } : r)),
      label,
    );
  const style = (r: Region, patch: Partial<RegionStyle>) => change(r.id, { style: { ...r.style, ...patch } }, "Change style");
  const move = (from: number, to: number) => {
    if (from === to) return;
    const next = [...regions];
    const [r] = next.splice(from, 1);
    next.splice(to, 0, r);
    onCommit(next, "Change reading order");
  };

  const errors = page.errors.filter(Boolean);
  return (
    <>
      {errors.length > 0 && (
        <div className="error small">
          {errors.map((e, i) => (
            <div key={i}>{e}</div>
          ))}
        </div>
      )}
      {regions.length === 0 && (
        <span className="muted">
          {page.status[0] === "none"
            ? "Run this page to find its text, or draw a box with New box."
            : "No text was found. Draw a box with New box to add some."}
        </span>
      )}
      {regions.map((r, i) => {
        const on = r.id === selected;
        return (
          <div
            key={r.id}
            ref={(el) => {
              rows.current[r.id] = el;
            }}
            className={`region-row ${on ? "on" : ""} ${over === i && dragging != null ? "drag-over" : ""}`}
            onClick={() => onSelect(r.id)}
            draggable={!on}
            onDragStart={() => setDragging(i)}
            onDragOver={(e) => {
              e.preventDefault();
              setOver(i);
            }}
            onDragEnd={() => {
              setDragging(null);
              setOver(null);
            }}
            onDrop={() => {
              if (dragging != null) move(dragging, i);
              setDragging(null);
              setOver(null);
            }}
          >
            <span className={`num ${r.kind}`} title="Drag to change the reading order">
              {i + 1}
            </span>
            <div className="col grow" style={{ gap: 4, opacity: r.skip ? 0.5 : 1 }}>
              {!on ? (
                <>
                  <span className="small muted" style={{ whiteSpace: "pre-wrap" }}>
                    {r.source_text || "(no text read)"}
                  </span>
                  <span style={{ whiteSpace: "pre-wrap" }}>{r.skip ? "(left as is)" : r.target_text || "—"}</span>
                </>
              ) : (
                <Details
                  r={r}
                  fonts={fonts}
                  busy={busy}
                  onChange={(patch, label) => change(r.id, patch, label)}
                  onStyle={(patch) => style(r, patch)}
                  onDelete={() =>
                    onCommit(
                      regions.filter((x) => x.id !== r.id),
                      "Delete region",
                    )
                  }
                  onRetranslate={() => onRetranslate(r.id)}
                />
              )}
              {r.issues?.map((s) => (
                <span key={s} className="issue">
                  ⚑ {s}
                </span>
              ))}
            </div>
          </div>
        );
      })}
    </>
  );
}

function Details({
  r,
  fonts,
  busy,
  onChange,
  onStyle,
  onDelete,
  onRetranslate,
}: {
  r: Region;
  fonts: string[];
  busy: boolean;
  onChange: (patch: Partial<Region>, label: string) => void;
  onStyle: (patch: Partial<RegionStyle>) => void;
  onDelete: () => void;
  onRetranslate: () => void;
}) {
  const [source, setSource] = useState(r.source_text);
  const [target, setTarget] = useState(r.target_text);
  useEffect(() => setSource(r.source_text), [r.source_text]);
  useEffect(() => setTarget(r.target_text), [r.target_text]);
  const s = r.style;
  return (
    <div className="col" style={{ gap: 6 }} onClick={(e) => e.stopPropagation()}>
      <span className="small muted">
        Japanese{r.ocr_conf != null ? ` · read with ${Math.round(r.ocr_conf * 100)}% confidence` : ""}
        {r.source_edited ? " · edited" : ""}
      </span>
      <textarea
        rows={2}
        lang="ja"
        value={source}
        onChange={(e) => setSource(e.target.value)}
        onBlur={() => source !== r.source_text && onChange({ source_text: source }, "Edit Japanese")}
      />
      <span className="small muted">Translation{r.target_edited ? " · edited" : ""}</span>
      <textarea
        rows={3}
        value={target}
        autoFocus
        onChange={(e) => setTarget(e.target.value)}
        onBlur={() => target !== r.target_text && onChange({ target_text: target }, "Edit translation")}
        onKeyDown={(e) => {
          if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) (e.target as HTMLTextAreaElement).blur();
        }}
      />
      <span className="small muted">
        <kbd>Ctrl</kbd>+<kbd>Enter</kbd> saves; <code>*word*</code> stresses a word.
      </span>
      <div className="row wrap">
        <select value={r.kind} onChange={(e) => onChange({ kind: e.target.value as Kind }, "Change kind")}>
          {Object.entries(KINDS).map(([k, n]) => (
            <option key={k} value={k}>
              {n}
            </option>
          ))}
        </select>
        <label className="check small">
          <input type="checkbox" checked={r.skip} onChange={(e) => onChange({ skip: e.target.checked }, "Skip region")} />
          Leave as is
        </label>
        <span className="grow" />
        <button disabled={busy || !r.source_text} onClick={onRetranslate} title="Ask the model again for this line">
          Retranslate
        </button>
        <button className="danger" onClick={onDelete}>
          Delete
        </button>
      </div>
      <div className="row wrap">
        <select value={s.font ?? ""} onChange={(e) => onStyle({ font: e.target.value || null })}>
          <option value="">Profile font</option>
          {fonts.map((f) => (
            <option key={f}>{f}</option>
          ))}
        </select>
        <input
          type="number"
          min={4}
          max={96}
          placeholder="auto pt"
          style={{ width: 74 }}
          value={s.size_pt ?? ""}
          onChange={(e) => onStyle({ size_pt: e.target.value ? Number(e.target.value) : null })}
        />
        <select
          value={s.align ?? ""}
          onChange={(e) => onStyle({ align: (e.target.value || null) as RegionStyle["align"] })}
        >
          <option value="">Centred</option>
          <option value="left">Left</option>
          <option value="right">Right</option>
        </select>
        <button className={s.bold ? "on" : ""} onClick={() => onStyle({ bold: s.bold ? null : true })}>
          <b>B</b>
        </button>
        <button className={s.italic ? "on" : ""} onClick={() => onStyle({ italic: s.italic ? null : true })}>
          <i>I</i>
        </button>
        <input
          type="color"
          title="Text colour"
          value={rgbHex(s.color) ?? "#000000"}
          onChange={(e) => onStyle({ color: hexRgb(e.target.value) })}
        />
        {s.color && (
          <button className="link small" onClick={() => onStyle({ color: null })}>
            auto colour
          </button>
        )}
      </div>
    </div>
  );
}

function rgbHex(c?: [number, number, number] | null): string | null {
  return c ? `#${c.map((v) => v.toString(16).padStart(2, "0")).join("")}` : null;
}
function hexRgb(h: string): [number, number, number] {
  return [1, 3, 5].map((i) => parseInt(h.slice(i, i + 2), 16)) as [number, number, number];
}
