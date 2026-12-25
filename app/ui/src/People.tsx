import type { Character, Gender } from "./api";

const GENDERS: [Gender, string][] = [
  ["", "Gender not set"],
  ["woman", "Woman"],
  ["man", "Man"],
  ["other", "Other"],
  ["unknown", "Not known"],
];

/** The characters of a book, edited in place. Used beside the glossary and with the story notes. */
export default function People({
  people,
  lang = "ja",
  onEdit,
  onRemove,
}: {
  people: Character[];
  /** The language of the original names. */
  lang?: string;
  onEdit: (next: Character[]) => void;
  onRemove: (next: Character[]) => void;
}) {
  const edit = (i: number, patch: Partial<Character>) => onEdit(people.map((c, k) => (k === i ? { ...c, ...patch } : c)));
  return (
    <>
      <div className="row" style={{ marginTop: 8 }}>
        <h3 className="grow">Characters</h3>
        <button onClick={() => onEdit([...people, { source_name: "", target_name: "", voice: "", gender: "", about: "" }])}>
          Add
        </button>
      </div>
      {people.map((c, i) => (
        <div key={i} className="col" style={{ gap: 4, paddingBottom: 6, borderBottom: "1px solid var(--line)" }}>
          <div className="row">
            <input type="text" lang={lang} placeholder={lang === "ja" ? "名前" : "Original"} aria-label="Name in the original" style={{ width: 96 }} value={c.source_name} onChange={(e) => edit(i, { source_name: e.target.value })} />
            <input type="text" placeholder="Name" aria-label="Name in the translation" className="grow" value={c.target_name} onChange={(e) => edit(i, { target_name: e.target.value })} />
            <button className="link danger" aria-label="Remove this character" onClick={() => onRemove(people.filter((_, k) => k !== i))}>
              ✕
            </button>
          </div>
          <div className="row">
            <select aria-label="Gender" value={c.gender ?? ""} onChange={(e) => edit(i, { gender: e.target.value as Gender })}>
              {GENDERS.map(([v, n]) => (
                <option key={v} value={v}>
                  {n}
                </option>
              ))}
            </select>
            <input type="text" className="grow" placeholder="Who they are, e.g. Reiko's brother" value={c.about ?? ""} onChange={(e) => edit(i, { about: e.target.value })} />
          </div>
          <input type="text" placeholder={c.speech || "How they talk, e.g. gruff, formal, says 'ore'"} title={c.speech} value={c.voice} onChange={(e) => edit(i, { voice: e.target.value })} />
          {!!c.drafted?.length && (
            <span className="muted small">
              Drafted by the model ({c.drafted.map((f) => (f === "about" ? "who they are" : f)).join(", ")}). Correct it if it is wrong.
              {c.proof && c.drafted.includes("gender") && ` The gender comes from “${c.proof}” (${c.proof_line}).`}
            </span>
          )}
        </div>
      ))}
    </>
  );
}
