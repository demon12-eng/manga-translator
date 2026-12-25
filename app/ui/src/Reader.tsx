import { useCallback, useEffect, useLayoutEffect, useRef, useState, type MouseEvent } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { pageImage, projectFile, type PageInfo } from "./api";

type View = "page" | "scroll";

/** The lettered page where there is one, else the original. */
export function readerImage(p: PageInfo): string {
  return p.status[4] !== "none" ? projectFile("output", p.seq, "png", p.version) : pageImage(p);
}

function label(p: PageInfo, cleanOnly: boolean): string {
  const done = cleanOnly ? "Cleaned" : "Translated";
  if (p.status[4] === "ok") return done;
  if (p.status[4] === "stale") return `${done} (out of date)`;
  return cleanOnly ? "Original: not cleaned yet" : "Original: not lettered yet";
}

async function fullScreen(on: boolean) {
  try {
    await getCurrentWindow().setFullscreen(on);
  } catch {
    // Not in the app's window (the UI opened in a browser): nothing to do.
  }
}

/**
 * Reader mode: the pages as a reader sees them, full screen.
 * "Page" shows one page at a time; "Scroll" shows them one under another,
 * as webtoons are read. Arrow keys turn pages; ← and → follow the reading
 * order, so in a right-to-left manga ← is the next page.
 */
export default function Reader({
  pages,
  start,
  rtl,
  cleanOnly,
  onClose,
}: {
  pages: PageInfo[];
  start: number | null;
  rtl: boolean;
  /** The project is not translated, only cleaned. */
  cleanOnly: boolean;
  onClose: (pageId: number | null) => void;
}) {
  const [i, setI] = useState(() => Math.max(0, pages.findIndex((p) => p.id === start)));
  const [view, setView] = useState<View>(() => (pages.some((p) => p.strip != null) ? "scroll" : "page"));
  const [full, setFull] = useState(true);
  const [hud, setHud] = useState(true);
  const [width, setWidth] = useState(900);
  const scroller = useRef<HTMLDivElement>(null);
  const imgs = useRef<(HTMLImageElement | null)[]>([]);
  const hideTimer = useRef<number | undefined>(undefined);
  const page = pages[i];
  const last = pages.length - 1;

  useEffect(() => {
    fullScreen(full);
  }, [full]);
  useEffect(() => () => void fullScreen(false), []);

  // The controls fade after a moment without the mouse moving.
  const wake = useCallback(() => {
    setHud(true);
    clearTimeout(hideTimer.current);
    hideTimer.current = window.setTimeout(() => setHud(false), 2500);
  }, []);
  useEffect(() => {
    wake();
    return () => clearTimeout(hideTimer.current);
  }, [wake]);

  const go = useCallback(
    (n: number) => {
      const to = Math.min(last, Math.max(0, n));
      setI(to);
      if (view === "scroll") imgs.current[to]?.scrollIntoView({ block: "start" });
    },
    [last, view],
  );
  const close = useCallback(() => onClose(pages[i]?.id ?? null), [onClose, pages, i]);

  // Switching views keeps the page you were on.
  useLayoutEffect(() => {
    if (view === "scroll") imgs.current[i]?.scrollIntoView({ block: "start" });
    // Only when the view changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [view]);

  // In scroll view, the page in the middle of the screen is the current one.
  function onScroll() {
    const s = scroller.current;
    if (!s) return;
    const mid = s.scrollTop + s.clientHeight / 2;
    let at = 0;
    imgs.current.forEach((img, n) => {
      if (img && img.offsetTop <= mid) at = n;
    });
    setI(at);
  }

  useEffect(() => {
    const key = (e: KeyboardEvent) => {
      if (e.ctrlKey || e.metaKey || e.altKey) return;
      const forward = rtl ? "ArrowLeft" : "ArrowRight";
      const back = rtl ? "ArrowRight" : "ArrowLeft";
      let handled = true;
      if (e.key === "Escape") close();
      else if (e.key === "f" || e.key === "F" || e.key === "F11") setFull((f) => !f);
      else if (e.key === "v" || e.key === "V") setView((v) => (v === "page" ? "scroll" : "page"));
      else if (e.key === "Home") go(0);
      else if (e.key === "End") go(last);
      else if (e.key === forward) go(i + 1);
      else if (e.key === back) go(i - 1);
      else if (view === "scroll" && (e.key === "+" || e.key === "=")) setWidth((w) => Math.min(2400, w + 100));
      else if (view === "scroll" && e.key === "-") setWidth((w) => Math.max(300, w - 100));
      else if (view === "page" && ["ArrowDown", "PageDown", " ", "Enter"].includes(e.key)) go(e.shiftKey ? i - 1 : i + 1);
      else if (view === "page" && ["ArrowUp", "PageUp", "Backspace"].includes(e.key)) go(i - 1);
      // In scroll view, ↑ ↓ Page Up/Down and Space scroll as usual.
      else handled = false;
      if (handled) {
        e.preventDefault();
        e.stopPropagation();
      }
    };
    // Capture, so the editor's own shortcuts don't act underneath.
    window.addEventListener("keydown", key, true);
    return () => window.removeEventListener("keydown", key, true);
  }, [rtl, i, last, view, go, close]);

  /** In page view, a click on the left or right third turns the page. */
  function clickPage(e: MouseEvent<HTMLDivElement>) {
    const x = e.clientX / e.currentTarget.clientWidth;
    if (x < 1 / 3) go(rtl ? i + 1 : i - 1);
    else if (x > 2 / 3) go(rtl ? i - 1 : i + 1);
    else setHud((h) => !h);
  }

  if (!page) return null;
  const leftLabel = rtl ? "Next page (←)" : "Previous page (←)";
  const rightLabel = rtl ? "Previous page (→)" : "Next page (→)";

  return (
    <div className={`reader ${hud ? "" : "quiet"}`} onMouseMove={wake}>
      {view === "page" ? (
        <div className="reader-page" onClick={clickPage}>
          <img key={page.id} src={readerImage(page)} alt={`Page ${page.seq}`} draggable={false} />
          {/* The next and previous pages load in the background. */}
          {[pages[i - 1], pages[i + 1]].map((p) => p && <img key={p.id} className="preload" src={readerImage(p)} alt="" />)}
        </div>
      ) : (
        <div className="reader-scroll" ref={scroller} onScroll={onScroll}>
          {pages.map((p, n) => {
            const joined = n > 0 && p.strip != null && p.strip === pages[n - 1].strip;
            return (
              <img
                key={p.id}
                ref={(el) => {
                  imgs.current[n] = el;
                }}
                src={readerImage(p)}
                alt={`Page ${p.seq}`}
                loading="lazy"
                width={p.width}
                height={p.height}
                style={{ width: `min(100%, ${width}px)`, marginTop: joined ? 0 : n ? 12 : 0 }}
                draggable={false}
              />
            );
          })}
        </div>
      )}

      <div className="reader-bar">
        <span>
          Page {page.seq} of {pages.length} · <span className={page.status[4] === "none" ? "muted" : ""}>{label(page, cleanOnly)}</span>
        </span>
        <span className="grow" />
        <button onClick={() => go(rtl ? i + 1 : i - 1)} disabled={rtl ? i >= last : i <= 0} title={leftLabel}>
          ‹
        </button>
        <button onClick={() => go(rtl ? i - 1 : i + 1)} disabled={rtl ? i <= 0 : i >= last} title={rightLabel}>
          ›
        </button>
        <button onClick={() => setView((v) => (v === "page" ? "scroll" : "page"))} title="Switch view (V)">
          {view === "page" ? "Scroll view" : "Page view"}
        </button>
        <button onClick={() => setFull((f) => !f)} title="Full screen (F)">
          {full ? "Leave full screen" : "Full screen"}
        </button>
        <button className="primary" onClick={close} title="Back to the editor (Esc)">
          Close
        </button>
      </div>
      <div className="reader-hint small">
        {view === "page"
          ? `${rtl ? "← next · → previous" : "→ next · ← previous"} · ↓ or Space next · ↑ previous · V scroll view · Esc close`
          : `↑ ↓ scroll · ${rtl ? "← next page · → previous" : "→ next page · ← previous"} · + − width · V page view · Esc close`}
      </div>
    </div>
  );
}
