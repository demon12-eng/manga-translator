import { useEffect, useState } from "react";
import { api, message, type Character, type Term } from "./api";

export default function GlossaryPanel({
  busy,
  canSuggest = true,
  onError,
  onChanged,
}: {
  busy: boolean;
  canSuggest?: boolean;
  onError: (e: unknown) => void;
  onChanged: () => void;
}) {
  const [terms, setTerms] = useState<Term[]>([]);
  const [people, setPeople] = useState<Character[]>([]);
  const [suggested, setSuggested] = useState<Term[] | null>(null);
  const [asking, setAsking] = useState(false);
  const [dirty, setDirty] = useState(false);

  useEffect(() => {
    Promise.all([api.glossary(), api.characters()])
      .then(([t, c]) => {
        setTerms(t);
        setPeople(c);
      })
      .catch(onError);
  }, []);

  async function saveAll(t = terms, c = people) {
    try {
      await api.setGlossary(t.filter((x) => x.source.trim() && x.target.trim()));
      await api.setCharacters(c.filter((x) => x.source_name.trim() && x.target_name.trim()));
      setDirty(false);
      onChanged();
    } catch (e) {
      onError(e);
    }
  }

  async function suggest() {
    setAsking(true);
    try {
      const known = new Set(terms.map((t) => t.source));
      setSuggested((await api.suggestTerms()).filter((t) => !known.has(t.source)));
    } catch (e) {
      onError(message(e));
    } finally {
      setAsking(false);
    }
  }

  const editTerm = (i: number, patch: Partial<Term>) => {
    setTerms(terms.map((t, k) => (k === i ? { ...t, ...patch } : t)));
    setDirty(true);
  };
  const editPerson = (i: number, patch: Partial<Character>) => {
    setPeople(people.map((t, k) => (k === i ? { ...t, ...patch } : t)));
    setDirty(true);
  };

  return (
    <>
      <p className="muted small" style={{ margin: 0 }}>
        Every request includes the terms that occur on its page. Changing a term marks only those pages out of date.
      </p>
      <div className="row">
        <h3 className="grow">Terms</h3>
        {canSuggest && (
          <button disabled={busy || asking} onClick={suggest} title="Ask the model for names that recur in this book">
            {asking ? "Asking…" : "Suggest"}
          </button>
        )}
        <button
          onClick={() => {
            setTerms([...terms, { source: "", target: "", note: "" }]);
            setDirty(true);
          }}
        >
          Add
        </button>
      </div>
      {terms.map((t, i) => (
        <div key={i} className="row">
          <input type="text" lang="ja" placeholder="日本語" style={{ width: 96 }} value={t.source} onChange={(e) => editTerm(i, { source: e.target.value })} />
          <input type="text" placeholder="Translation" className="grow" value={t.target} onChange={(e) => editTerm(i, { target: e.target.value })} />
          <button
            className="link danger"
            onClick={() => {
              const next = terms.filter((_, k) => k !== i);
              setTerms(next);
              saveAll(next, people);
            }}
          >
            ✕
          </button>
        </div>
      ))}
      {suggested && (
        <div className="card" style={{ padding: 10 }}>
          <div className="row">
            <h3 className="grow">Suggested</h3>
            <button className="link" onClick={() => setSuggested(null)}>
              Close
            </button>
          </div>
          {suggested.length === 0 && <span className="muted small">Nothing new.</span>}
          {suggested.map((t) => (
            <div key={t.source} className="row">
              <span className="grow">
                {t.source} → {t.target} {t.note && <span className="muted small">({t.note})</span>}
              </span>
              <button
                onClick={() => {
                  const next = [...terms, t];
                  setTerms(next);
                  setSuggested(suggested.filter((x) => x !== t));
                  saveAll(next, people);
                }}
              >
                Add
              </button>
            </div>
          ))}
        </div>
      )}

      <div className="row" style={{ marginTop: 8 }}>
        <h3 className="grow">Characters</h3>
        <button
          onClick={() => {
            setPeople([...people, { source_name: "", target_name: "", voice: "" }]);
            setDirty(true);
          }}
        >
          Add
        </button>
      </div>
      {people.map((c, i) => (
        <div key={i} className="col" style={{ gap: 4, paddingBottom: 6, borderBottom: "1px solid var(--line)" }}>
          <div className="row">
            <input type="text" lang="ja" placeholder="名前" style={{ width: 96 }} value={c.source_name} onChange={(e) => editPerson(i, { source_name: e.target.value })} />
            <input type="text" placeholder="Name" className="grow" value={c.target_name} onChange={(e) => editPerson(i, { target_name: e.target.value })} />
            <button
              className="link danger"
              onClick={() => {
                const next = people.filter((_, k) => k !== i);
                setPeople(next);
                saveAll(terms, next);
              }}
            >
              ✕
            </button>
          </div>
          <input type="text" placeholder="How they talk, e.g. gruff, formal, says 'ore'" value={c.voice} onChange={(e) => editPerson(i, { voice: e.target.value })} />
        </div>
      ))}
      {dirty && (
        <div className="row">
          <button className="primary" onClick={() => saveAll()}>
            Save glossary
          </button>
          <span className="muted small">Pages that use a changed term will be retranslated on the next run.</span>
        </div>
      )}
    </>
  );
}
