import { ChevronLeft, ChevronRight, Clipboard, Download, ExternalLink, Maximize, Minus, Plus, X } from "lucide-react";
import { useLayoutEffect, useRef, useState, type PointerEvent } from "react";
import { ModalDialog } from "../modals/ModalDialog";
import { Button } from "./Button";
import { IconButton } from "./IconButton";
import { downloadFile } from "./FileDownload";
import { canCopyImage, copyImage } from "./imageClipboard";
import type { ViewerImage } from "./InlineImage";

type Point = { x: number; y: number };
const origin: Point = { x: 0, y: 0 };
const distance = (a: Point, b: Point) => Math.hypot(a.x - b.x, a.y - b.y);

export function ImageViewer({ images, startIndex, onClose }: { images: readonly ViewerImage[]; startIndex: number; onClose: () => void }) {
  const [index, setIndex] = useState(startIndex);
  const [zoom, setZoom] = useState(1);
  const [offset, setOffset] = useState(origin);
  const [natural, setNatural] = useState({ width: 0, height: 0 });
  const [viewport, setViewport] = useState({ width: 0, height: 0 });
  const image = images[index];
  const stage = useRef<HTMLDivElement>(null);
  const closeButton = useRef<HTMLButtonElement>(null);
  const pointers = useRef(new Map<number, Point>());
  const gestureStart = useRef<Point | null>(null);
  const lastTap = useRef(0);
  useLayoutEffect(() => {
    const view = stage.current;
    if (!view) return;
    const measure = () => setViewport({ width: view.clientWidth, height: view.clientHeight });
    const observer = new ResizeObserver(measure);
    observer.observe(view);
    measure();
    return () => observer.disconnect();
  }, []);
  const reset = () => { setZoom(1); setOffset(origin); };
  const changeImage = (next: number) => {
    if (next === index || images.length < 2) return;
    setIndex((next + images.length) % images.length);
    setNatural({ width: 0, height: 0 });
    reset();
  };
  const fitScale = natural.width ? Math.min(1, viewport.width / natural.width, viewport.height / natural.height) : 1;
  const zoomAt = (factor: number, point?: Point) => {
    const next = Math.min(8, Math.max(0.25, factor));
    const rect = stage.current?.getBoundingClientRect();
    if (point && rect) {
      const local = { x: point.x - rect.left - rect.width / 2, y: point.y - rect.top - rect.height / 2 };
      const ratio = next / zoom;
      setOffset(current => ({ x: local.x + (current.x - local.x) * ratio, y: local.y + (current.y - local.y) * ratio }));
    }
    setZoom(next);
  };
  const actual = () => zoomAt(1 / (fitScale || 1));
  const toggle = () => zoom === 1 ? actual() : reset();
  const move = (event: PointerEvent<HTMLDivElement>) => {
    const prior = pointers.current.get(event.pointerId);
    if (!prior) return;
    const point = { x: event.clientX, y: event.clientY };
    pointers.current.set(event.pointerId, point);
    if (pointers.current.size === 2) {
      const other = [...pointers.current].find(([id]) => id !== event.pointerId)?.[1];
      if (other) zoomAt(zoom * distance(point, other) / Math.max(1, distance(prior, other)),
        { x: (point.x + other.x) / 2, y: (point.y + other.y) / 2 });
    } else if (zoom !== 1) setOffset(current => ({ x: current.x + point.x - prior.x, y: current.y + point.y - prior.y }));
  };
  return <ModalDialog label="Image viewer" className="image-viewer flex flex-col bg-app" initialFocus={closeButton} onClose={onClose} onKeyDown={event => {
      if (event.key === "ArrowLeft") { event.preventDefault(); changeImage(index - 1); }
      if (event.key === "ArrowRight") { event.preventDefault(); changeImage(index + 1); }
    }}>
    <div className="flex min-h-0 flex-1 flex-col" onClickCapture={event => {
      if (event.target instanceof Element) event.target.closest<HTMLElement>("button, a[href]")?.focus({ preventScroll: true });
    }}>
      <header className="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-2 p-3 sm:grid-cols-[minmax(0,1fr)_auto_auto]">
        <div className="min-w-0 text-sm"><span className="break-all">{image.name}</span>
          {natural.width > 0 && <p className="text-xs text-ink-muted">{natural.width} × {natural.height}{image.bytes ? ` · ${Math.ceil(image.bytes / 1024)} KB` : ""}</p>}</div>
        <div className="col-span-2 flex flex-wrap items-center gap-2 sm:col-span-1 sm:col-start-2 sm:row-start-1" role="toolbar" aria-label="Image controls">
          <div className="flex items-center gap-1">
            <IconButton size="sm" className="pointer-coarse:min-h-11 pointer-coarse:min-w-11" icon={Minus} label="Zoom out" onClick={() => zoomAt(zoom / 1.25)} />
            <Button size="sm" variant="ghost" className="pointer-coarse:min-h-11 pointer-coarse:min-w-11" tooltip="Actual size" onClick={actual}>{Math.round(fitScale * zoom * 100) || 100}%</Button>
            <IconButton size="sm" className="pointer-coarse:min-h-11 pointer-coarse:min-w-11" icon={Plus} label="Zoom in" onClick={() => zoomAt(zoom * 1.25)} />
            <IconButton size="sm" className="pointer-coarse:min-h-11 pointer-coarse:min-w-11" icon={Maximize} label="Fit image" onClick={reset} />
          </div>
          <div className="flex items-center gap-1 sm:border-l sm:border-line sm:pl-2">
            <IconButton size="sm" className="pointer-coarse:min-h-11 pointer-coarse:min-w-11" icon={Clipboard} label="Copy image" disabled={!canCopyImage()} onClick={() => copyImage(image.src)} />
            <IconButton size="sm" className="pointer-coarse:min-h-11 pointer-coarse:min-w-11" icon={Download} label="Download image" onClick={() => downloadFile(image.src, image.name)} />
            <IconButton size="sm" className="pointer-coarse:min-h-11 pointer-coarse:min-w-11" icon={ExternalLink} label="Open image in new tab" onClick={() => window.open(image.src, "_blank", "noopener,noreferrer")} />
          </div>
        </div>
        <div className="col-start-2 row-start-1 sm:col-start-3 sm:border-l sm:border-line sm:pl-2">
          <IconButton size="sm" className="pointer-coarse:min-h-11 pointer-coarse:min-w-11" ref={closeButton} icon={X} label="Close image viewer" onClick={onClose} />
        </div>
      </header>
      <div ref={stage} className="grid min-h-0 flex-1 touch-none select-none place-items-center overflow-hidden"
        onWheel={event => zoomAt(zoom * Math.exp(-event.deltaY / 400), { x: event.clientX, y: event.clientY })}
        onDoubleClick={toggle}
        onPointerDown={event => {
          event.currentTarget.setPointerCapture(event.pointerId);
          const point = { x: event.clientX, y: event.clientY };
          gestureStart.current = pointers.current.size === 0 ? point : null;
          pointers.current.set(event.pointerId, point);
        }} onPointerMove={move} onPointerCancel={() => { pointers.current.clear(); gestureStart.current = null; }}
        onPointerUp={event => {
          pointers.current.delete(event.pointerId);
          const start = gestureStart.current;
          gestureStart.current = null;
          if (!start || event.pointerType !== "touch") return;
          const dx = event.clientX - start.x, dy = event.clientY - start.y;
          if (zoom === 1 && dy > 75 && dy > Math.abs(dx)) onClose();
          else if (zoom === 1 && Math.abs(dx) > 60 && Math.abs(dx) > Math.abs(dy)) changeImage(index + (dx < 0 ? 1 : -1));
          else if (Math.abs(dx) + Math.abs(dy) < 12) {
            const now = performance.now();
            if (now - lastTap.current < 300) { toggle(); lastTap.current = 0; } else lastTap.current = now;
          }
        }}>
        <img key={image.src} alt={image.name} src={image.src} draggable={false} referrerPolicy="no-referrer"
          onLoad={event => setNatural({ width: event.currentTarget.naturalWidth, height: event.currentTarget.naturalHeight })}
          className="pointer-events-none max-h-full max-w-full object-contain" style={{ width: natural.width ? natural.width * fitScale : undefined,
            height: natural.height ? natural.height * fitScale : undefined, transform: `translate(${offset.x}px, ${offset.y}px) scale(${zoom})` }} />
      </div>
      {images.length > 1 && <footer className="flex items-center justify-center gap-2 p-2">
        <IconButton icon={ChevronLeft} label="Previous image" onClick={() => changeImage(index - 1)} />
        <span className="shrink-0 text-xs" aria-live="polite">{index + 1} / {images.length}</span>
        <div className="flex max-w-[65%] gap-1 overflow-x-auto">
          {images.map((item, itemIndex) => <button key={item.src + itemIndex} type="button" aria-label={`Show ${item.name}`} aria-pressed={index === itemIndex}
            className="shrink-0 rounded-md border p-0.5 aria-pressed:border-brand" onClick={() => changeImage(itemIndex)}>
            <img src={item.preview ?? item.src} alt="" className="h-9 w-12 rounded-sm object-contain" />
          </button>)}
        </div>
        <IconButton icon={ChevronRight} label="Next image" onClick={() => changeImage(index + 1)} />
      </footer>}
    </div>
  </ModalDialog>;
}
