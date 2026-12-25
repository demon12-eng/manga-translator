import { useEffect, useImperativeHandle, useLayoutEffect, useRef, useState, type Ref } from "react";
import Konva from "konva";
import { Group, Image as KImage, Layer, Rect, Stage, Text, Transformer } from "react-konva";
import type { Box, Region } from "./api";

export type Tool = "select" | "draw" | "mask-add" | "mask-erase";

export interface CanvasHandle {
  fit: () => void;
  zoom: (factor: number) => void;
}

const COLOURS: Record<Region["kind"], string> = {
  bubble_text: "#4a9eff",
  free_text: "#b07cff",
  sfx: "#ffb02e",
};

function useImage(src: string | null): HTMLImageElement | null {
  const [img, setImg] = useState<HTMLImageElement | null>(null);
  useEffect(() => {
    if (!src) return setImg(null);
    let live = true;
    const i = new window.Image();
    // Needed to read the mask's pixels back for saving.
    i.crossOrigin = "anonymous";
    i.onload = () => live && setImg(i);
    i.onerror = () => live && setImg(null);
    i.src = src;
    return () => {
      live = false;
    };
  }, [src]);
  return img;
}

interface Props {
  handle: Ref<CanvasHandle>;
  width: number;
  height: number;
  image: string | null;
  mask: string | null;
  showMask: boolean;
  showBoxes: boolean;
  regions: Region[];
  /** The box shown for a region: around the original text, or around its lettering. */
  boxOf: (r: Region) => Box;
  selected: number | null;
  tool: Tool;
  brush: number;
  onSelect: (id: number | null) => void;
  onBox: (id: number, box: Box) => void;
  onCreate: (box: Box) => void;
  onMask: (png: string) => void;
}

export default function PageCanvas(props: Props) {
  const { width: pw, height: ph, regions, selected, tool } = props;
  const wrap = useRef<HTMLDivElement>(null);
  const stage = useRef<Konva.Stage>(null);
  const tr = useRef<Konva.Transformer>(null);
  const maskNode = useRef<Konva.Image>(null);
  const [size, setSize] = useState({ w: 800, h: 600 });
  const [view, setView] = useState({ scale: 1, x: 0, y: 0 });
  const [draft, setDraft] = useState<Box | null>(null);
  const painting = useRef<{ last: [number, number] } | null>(null);
  const image = useImage(props.image);
  const maskImg = useImage(props.mask);
  // The mask is edited on a canvas: opaque red where there is lettering.
  const maskCanvas = useRef<HTMLCanvasElement | null>(null);
  const [maskReady, setMaskReady] = useState(0);

  useLayoutEffect(() => {
    const el = wrap.current!;
    const ro = new ResizeObserver(() => setSize({ w: el.clientWidth, h: el.clientHeight }));
    ro.observe(el);
    setSize({ w: el.clientWidth, h: el.clientHeight });
    return () => ro.disconnect();
  }, []);

  const fit = () => {
    const s = Math.min((size.w - 24) / pw, (size.h - 24) / ph);
    setView({ scale: s, x: (size.w - pw * s) / 2, y: (size.h - ph * s) / 2 });
  };
  useEffect(fit, [pw, ph, size.w, size.h]);

  const zoomAt = (factor: number, cx = size.w / 2, cy = size.h / 2) =>
    setView((v) => {
      const scale = Math.min(8, Math.max(0.05, v.scale * factor));
      const k = scale / v.scale;
      return { scale, x: cx - (cx - v.x) * k, y: cy - (cy - v.y) * k };
    });
  useImperativeHandle(props.handle, () => ({ fit, zoom: (f) => zoomAt(f) }));

  useEffect(() => {
    const c = document.createElement("canvas");
    c.width = pw;
    c.height = ph;
    if (maskImg) {
      const tmp = document.createElement("canvas");
      tmp.width = pw;
      tmp.height = ph;
      const t = tmp.getContext("2d")!;
      t.drawImage(maskImg, 0, 0, pw, ph);
      try {
        const src = t.getImageData(0, 0, pw, ph);
        const out = c.getContext("2d")!.createImageData(pw, ph);
        for (let i = 0; i < src.data.length; i += 4) {
          if (src.data[i] > 127) {
            out.data[i] = 255;
            out.data[i + 1] = 40;
            out.data[i + 2] = 40;
            out.data[i + 3] = 255;
          }
        }
        c.getContext("2d")!.putImageData(out, 0, 0);
      } catch {
        /* unreadable mask: start empty */
      }
    }
    maskCanvas.current = c;
    setMaskReady((n) => n + 1);
  }, [maskImg, pw, ph]);

  useEffect(() => {
    const t = tr.current;
    if (!t) return;
    const node = selected != null && tool === "select" ? stage.current?.findOne(`#r${selected}`) : null;
    t.nodes(node ? [node] : []);
    t.getLayer()?.batchDraw();
  }, [selected, regions, tool, props.boxOf]);

  const toPage = (): [number, number] | null => {
    const p = stage.current?.getPointerPosition();
    if (!p) return null;
    return [(p.x - view.x) / view.scale, (p.y - view.y) / view.scale];
  };
  /** Two corners in any order → a region box (x, y, width, height) on the page. */
  const toBox = (ax: number, ay: number, bx: number, by: number): Box => {
    const x0 = Math.max(0, Math.round(Math.min(ax, bx)));
    const y0 = Math.max(0, Math.round(Math.min(ay, by)));
    const x1 = Math.min(pw, Math.round(Math.max(ax, bx)));
    const y1 = Math.min(ph, Math.round(Math.max(ay, by)));
    return [x0, y0, x1 - x0, y1 - y0];
  };

  const paint = (from: [number, number], to: [number, number]) => {
    const ctx = maskCanvas.current?.getContext("2d");
    if (!ctx) return;
    ctx.globalCompositeOperation = tool === "mask-erase" ? "destination-out" : "source-over";
    ctx.strokeStyle = "rgb(255,40,40)";
    // The brush is measured on screen, so it feels the same at any zoom.
    ctx.lineWidth = props.brush / view.scale;
    ctx.lineCap = "round";
    ctx.beginPath();
    ctx.moveTo(...from);
    ctx.lineTo(...to);
    ctx.stroke();
    maskNode.current?.getLayer()?.batchDraw();
  };

  const saveMask = () => {
    const c = maskCanvas.current;
    if (!c) return;
    const ctx = c.getContext("2d")!;
    const src = ctx.getImageData(0, 0, pw, ph);
    const out = document.createElement("canvas");
    out.width = pw;
    out.height = ph;
    const o = out.getContext("2d")!;
    const d = o.createImageData(pw, ph);
    for (let i = 0; i < src.data.length; i += 4) {
      const v = src.data[i + 3] > 127 ? 255 : 0;
      d.data[i] = d.data[i + 1] = d.data[i + 2] = v;
      d.data[i + 3] = 255;
    }
    o.putImageData(d, 0, 0);
    props.onMask(out.toDataURL("image/png"));
  };

  const masking = tool === "mask-add" || tool === "mask-erase";
  const cursor = tool === "draw" ? "crosshair" : masking ? "cell" : "default";

  return (
    <div ref={wrap} className="canvas-wrap" style={{ cursor }}>
      <Stage
        ref={stage}
        width={size.w}
        height={size.h}
        x={view.x}
        y={view.y}
        scaleX={view.scale}
        scaleY={view.scale}
        draggable={tool === "select"}
        onDragEnd={(e) => {
          if (e.target === stage.current) setView((v) => ({ ...v, x: e.target.x(), y: e.target.y() }));
        }}
        onWheel={(e) => {
          e.evt.preventDefault();
          const p = stage.current!.getPointerPosition()!;
          if (e.evt.ctrlKey || e.evt.metaKey || !e.evt.shiftKey) zoomAt(e.evt.deltaY < 0 ? 1.15 : 1 / 1.15, p.x, p.y);
        }}
        onMouseDown={(e) => {
          const p = toPage();
          if (!p) return;
          if (tool === "draw") setDraft([p[0], p[1], p[0], p[1]]);
          else if (masking && e.evt.button === 0) {
            painting.current = { last: p };
            paint(p, p);
          } else if (e.target === stage.current || e.target.getClassName() === "Image") props.onSelect(null);
        }}
        onMouseMove={() => {
          const p = toPage();
          if (!p) return;
          if (draft) setDraft([draft[0], draft[1], p[0], p[1]]);
          else if (painting.current) {
            paint(painting.current.last, p);
            painting.current.last = p;
          }
        }}
        onMouseUp={() => {
          if (draft) {
            const b = toBox(...draft);
            setDraft(null);
            if (b[2] >= 8 && b[3] >= 8) props.onCreate(b);
          }
          if (painting.current) {
            painting.current = null;
            saveMask();
          }
        }}
      >
        <Layer listening={!masking}>
          <Rect width={pw} height={ph} fill="#fff" shadowBlur={16} shadowOpacity={0.5} listening={false} />
          {image && <KImage image={image} width={pw} height={ph} />}
        </Layer>
        <Layer listening={false} visible={props.showMask || masking}>
          {maskCanvas.current && (
            <KImage key={maskReady} ref={maskNode} image={maskCanvas.current} width={pw} height={ph} opacity={0.45} />
          )}
        </Layer>
        <Layer visible={props.showBoxes && !masking}>
          {regions.map((r, i) => {
            const [x0, y0, w, h] = props.boxOf(r);
            const c = COLOURS[r.kind];
            const on = r.id === selected;
            const label = 13 / view.scale;
            return (
              <Group key={r.id}>
                <Rect
                  id={`r${r.id}`}
                  x={x0}
                  y={y0}
                  width={w}
                  height={h}
                  stroke={c}
                  strokeWidth={(on ? 2.5 : 1.5) / view.scale}
                  dash={r.skip ? [6 / view.scale, 4 / view.scale] : undefined}
                  fill={on ? `${c}22` : r.issues?.length ? "#e5b23a18" : undefined}
                  draggable={tool === "select" && on}
                  onMouseDown={(e) => {
                    if (tool !== "select") return;
                    e.cancelBubble = true;
                    props.onSelect(r.id);
                  }}
                  onDragEnd={(e) => {
                    const n = e.target;
                    props.onBox(r.id, toBox(n.x(), n.y(), n.x() + n.width(), n.y() + n.height()));
                  }}
                  onTransformEnd={(e) => {
                    const n = e.target;
                    const nw = n.width() * n.scaleX();
                    const nh = n.height() * n.scaleY();
                    n.scale({ x: 1, y: 1 });
                    props.onBox(r.id, toBox(n.x(), n.y(), n.x() + nw, n.y() + nh));
                  }}
                />
                <Rect
                  x={x0 - label * 0.2}
                  y={y0 - label * 1.5}
                  width={label * (String(i + 1).length * 0.7 + 0.8)}
                  height={label * 1.4}
                  fill={c}
                  cornerRadius={label * 0.3}
                  listening={false}
                />
                <Text
                  x={x0 + label * 0.2}
                  y={y0 - label * 1.3}
                  text={String(i + 1)}
                  fontSize={label}
                  fontStyle="bold"
                  fill="#fff"
                  listening={false}
                />
              </Group>
            );
          })}
          <Transformer
            ref={tr}
            rotateEnabled={false}
            keepRatio={false}
            ignoreStroke
            anchorSize={8}
            borderStroke="#fff"
            anchorStroke="#e85040"
          />
        </Layer>
        <Layer listening={false}>
          {draft && (
            <Rect
              x={Math.min(draft[0], draft[2])}
              y={Math.min(draft[1], draft[3])}
              width={Math.abs(draft[2] - draft[0])}
              height={Math.abs(draft[3] - draft[1])}
              stroke="#e85040"
              dash={[6 / view.scale, 4 / view.scale]}
              strokeWidth={2 / view.scale}
            />
          )}
        </Layer>
      </Stage>
    </div>
  );
}
