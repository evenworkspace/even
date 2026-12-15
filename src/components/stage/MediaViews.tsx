// Images, audio, and video. A local path is read through the home-only
// ea_stage_read_media call; a remote http(s) url loads as is. A click on an
// image on the stage opens the lightbox: click to zoom, drag to pan.

import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
} from "react";
import { createPortal } from "react-dom";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { isRemoteMedia, localMediaPath, type StageImage, type StageImageOne } from "@/lib/stage";
import { stageReadMedia } from "@/lib/stageApi";
import { ZOOM_MAX, ZOOM_STEP, clampPan, fitSize, formatDuration, mediaName, zoomAt, type View } from "@/lib/stageView";
import { cn } from "@/lib/utils";

/** The element the lightbox covers: the stage panel. */
export const LightboxHost = createContext<HTMLElement | null>(null);

const cache = new Map<string, string>();

/** A url the page can load for src, or failed. Local reads are cached for the session. */
export function useMediaUrl(src: string): { url: string | null; failed: boolean } {
  const remote = !src || isRemoteMedia(src);
  const [state, setState] = useState<{ url: string | null; failed: boolean }>(() =>
    remote ? { url: src || null, failed: !src } : { url: cache.get(src) ?? null, failed: false },
  );
  useEffect(() => {
    if (!src) {
      setState({ url: null, failed: true });
      return;
    }
    if (isRemoteMedia(src)) {
      setState({ url: src, failed: false });
      return;
    }
    const hit = cache.get(src);
    if (hit) {
      setState({ url: hit, failed: false });
      return;
    }
    const path = localMediaPath(src);
    if (!path) {
      setState({ url: null, failed: true });
      return;
    }
    let dead = false;
    setState({ url: null, failed: false });
    void stageReadMedia(path)
      .then((r) => {
        const url = `data:${r.mime};base64,${r.base64}`;
        if (cache.size > 40) cache.clear();
        cache.set(src, url);
        if (!dead) setState({ url, failed: false });
      })
      .catch(() => {
        if (!dead) setState({ url: null, failed: true });
      });
    return () => {
      dead = true;
    };
  }, [src]);
  return state;
}

/** One image from src, or a quiet placeholder while it loads or if it cannot. */
export function StageImg({
  src,
  alt,
  className,
  onClick,
  title,
}: {
  src: string;
  alt: string;
  className?: string;
  onClick?: () => void;
  title?: string;
}) {
  const { url, failed } = useMediaUrl(src);
  const [broken, setBroken] = useState(false);
  if (failed || broken || !url) {
    return (
      <div
        role="img"
        aria-label={alt || "Image"}
        title={failed || broken ? "Can't show this image" : undefined}
        className={cn("flex items-center justify-center bg-muted text-muted-foreground", className)}
      >
        <Icon icon={Icons.image} size={16} className={cn(!(failed || broken) && "animate-pulse motion-reduce:animate-none")} />
      </div>
    );
  }
  const img = (
    <img
      src={url}
      alt={alt}
      draggable={false}
      loading="lazy"
      referrerPolicy="no-referrer"
      onError={() => setBroken(true)}
      className={className}
    />
  );
  if (!onClick) return img;
  return (
    <button type="button" onClick={onClick} title={title} className="block cursor-zoom-in rounded-md outline-none focus-visible:ring-2 focus-visible:ring-ring/50">
      {img}
    </button>
  );
}

/** A single image or a gallery. Inline, a click opens it on the stage (onOpen).
 *  On the stage, a click opens the lightbox. */
export function ImageView({
  image,
  tall,
  onOpen,
  openLabel = "Open on the stage",
}: {
  image: StageImage;
  tall?: boolean;
  onOpen?: () => void;
  /** Hover text for a click on the image in the chat. */
  openLabel?: string;
}) {
  const [index, setIndex] = useState(0);
  const [zoom, setZoom] = useState<number | null>(null);
  const images = image.images;
  const shown = images[Math.min(index, images.length - 1)];
  const many = images.length > 1;
  const open = () => (tall ? setZoom(index) : onOpen?.());
  return (
    <figure className="m-0 min-w-0">
      <StageImg
        src={shown.src}
        alt={shown.alt}
        onClick={open}
        title={tall ? "Zoom" : openLabel}
        className={cn(
          "rounded-md border border-border object-contain",
          tall ? "max-h-[60vh] w-auto max-w-full" : "max-h-[320px] w-auto max-w-full",
          "min-h-24 min-w-24",
        )}
      />
      {(shown.caption || many) && (
        <figcaption className="mt-1.5 flex items-baseline gap-2 text-[12.5px] text-muted-foreground">
          <span className="min-w-0 flex-1">{shown.caption}</span>
          {many && <span className="shrink-0 tabular-nums">{`${index + 1} of ${images.length}`}</span>}
        </figcaption>
      )}
      {many && (
        <div className="mt-2 flex gap-1.5 overflow-x-auto pb-1" role="listbox" aria-label="Images">
          {images.map((im, i) => (
            <button
              key={`${im.src}-${i}`}
              type="button"
              role="option"
              aria-selected={i === index}
              aria-label={im.alt || `Image ${i + 1}`}
              onClick={() => setIndex(i)}
              onKeyDown={(e) => {
                if (e.key === "ArrowRight") setIndex((n) => Math.min(images.length - 1, n + 1));
                if (e.key === "ArrowLeft") setIndex((n) => Math.max(0, n - 1));
              }}
              className={cn(
                "shrink-0 overflow-hidden rounded-md border transition-opacity outline-none focus-visible:ring-2 focus-visible:ring-ring/50",
                i === index ? "border-foreground/60" : "border-border opacity-60 hover:opacity-100",
              )}
            >
              <StageImg src={im.src} alt="" className="h-12 w-16 object-cover" />
            </button>
          ))}
        </div>
      )}
      {zoom !== null && <Lightbox images={images} start={zoom} onClose={() => setZoom(null)} onIndex={setIndex} />}
    </figure>
  );
}

function Lightbox({
  images,
  start,
  onClose,
  onIndex,
}: {
  images: StageImageOne[];
  start: number;
  onClose: () => void;
  onIndex: (i: number) => void;
}) {
  const host = useContext(LightboxHost);
  const [index, setIndex] = useState(start);
  const [view, setView] = useState<View>({ scale: 1, x: 0, y: 0 });
  const [natural, setNatural] = useState({ w: 0, h: 0 });
  const [frame, setFrame] = useState({ w: 0, h: 0 });
  const [panning, setPanning] = useState(false);
  const frameRef = useRef<HTMLDivElement>(null);
  const drag = useRef<{ x: number; y: number; vx: number; vy: number; moved: boolean } | null>(null);
  const im = images[index];
  const { url } = useMediaUrl(im.src);
  const fitted = fitSize(natural, frame);

  const go = useCallback(
    (i: number) => {
      const next = Math.max(0, Math.min(images.length - 1, i));
      setIndex(next);
      onIndex(next);
      setView({ scale: 1, x: 0, y: 0 });
    },
    [images.length, onIndex],
  );

  useEffect(() => {
    const el = frameRef.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setFrame({ w: el.clientWidth, h: el.clientHeight }));
    ro.observe(el);
    setFrame({ w: el.clientWidth, h: el.clientHeight });
    return () => ro.disconnect();
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        onClose();
      } else if (e.key === "ArrowRight") go(index + 1);
      else if (e.key === "ArrowLeft") go(index - 1);
      else if (e.key === "+" || e.key === "=") setView((v) => clampPan(zoomAt(v, v.scale * 1.5, 0, 0), fitted, frame));
      else if (e.key === "-") setView((v) => clampPan(zoomAt(v, v.scale / 1.5, 0, 0), fitted, frame));
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [index, go, onClose, fitted, frame]);

  const local = (e: { clientX: number; clientY: number }) => {
    const r = frameRef.current!.getBoundingClientRect();
    return { x: e.clientX - r.left - r.width / 2, y: e.clientY - r.top - r.height / 2 };
  };

  const onDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    drag.current = { x: e.clientX, y: e.clientY, vx: view.x, vy: view.y, moved: false };
  };
  const onMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    if (!d) return;
    const dx = e.clientX - d.x;
    const dy = e.clientY - d.y;
    if (Math.abs(dx) + Math.abs(dy) > 3) d.moved = true;
    if (d.moved && !panning) setPanning(true);
    if (view.scale > 1 && d.moved) setView((v) => clampPan({ ...v, x: d.vx + dx, y: d.vy + dy }, fitted, frame));
  };
  const onUp = (e: ReactPointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    drag.current = null;
    setPanning(false);
    if (!d || d.moved) return;
    const p = local(e);
    setView((v) => (v.scale > 1 ? { scale: 1, x: 0, y: 0 } : clampPan(zoomAt(v, ZOOM_STEP, p.x, p.y), fitted, frame)));
  };

  const body = (
    <div
      role="dialog"
      aria-modal="true"
      aria-label={im.alt || "Image"}
      className={cn(
        "z-30 flex flex-col bg-background/95 backdrop-blur-sm animate-in fade-in duration-150 motion-reduce:animate-none",
        host ? "absolute inset-0" : "fixed inset-0",
      )}
    >
      <div className="flex h-11 shrink-0 items-center gap-1 border-b border-border px-2">
        <div className="min-w-0 flex-1 truncate px-1 text-[13px] text-muted-foreground">
          {im.caption || im.alt}
          {images.length > 1 && <span className="ml-2 tabular-nums">{`${index + 1} of ${images.length}`}</span>}
        </div>
        {images.length > 1 && (
          <>
            <LbButton label="Previous" icon={Icons.back} disabled={index === 0} onClick={() => go(index - 1)} />
            <LbButton label="Next" icon={Icons.forward} disabled={index === images.length - 1} onClick={() => go(index + 1)} />
          </>
        )}
        <LbButton
          label="Zoom out"
          icon={Icons.fontMinus}
          disabled={view.scale <= 1}
          onClick={() => setView((v) => clampPan(zoomAt(v, v.scale / 1.5, 0, 0), fitted, frame))}
        />
        <span className="w-10 text-center text-[12px] tabular-nums text-muted-foreground">{`${Math.round(view.scale * 100)}%`}</span>
        <LbButton
          label="Zoom in"
          icon={Icons.fontPlus}
          disabled={view.scale >= ZOOM_MAX}
          onClick={() => setView((v) => clampPan(zoomAt(v, v.scale * 1.5, 0, 0), fitted, frame))}
        />
        <LbButton label="Close" icon={Icons.close} onClick={onClose} />
      </div>
      <div
        ref={frameRef}
        className={cn(
          "relative min-h-0 flex-1 touch-none select-none overflow-hidden",
          view.scale > 1 ? "cursor-grab active:cursor-grabbing" : "cursor-zoom-in",
        )}
        onPointerDown={onDown}
        onPointerMove={onMove}
        onPointerUp={onUp}
        onPointerCancel={() => {
          drag.current = null;
          setPanning(false);
        }}
        onWheel={(e) => {
          const p = local(e);
          const k = Math.exp(-e.deltaY / 300);
          setView((v) => clampPan(zoomAt(v, v.scale * k, p.x, p.y), fitted, frame));
        }}
      >
        {url && (
          <img
            src={url}
            alt={im.alt}
            draggable={false}
            referrerPolicy="no-referrer"
            onLoad={(e) => setNatural({ w: e.currentTarget.naturalWidth, h: e.currentTarget.naturalHeight })}
            className="absolute left-1/2 top-1/2 max-w-none motion-reduce:!transition-none"
            style={{
              width: fitted.w || undefined,
              height: fitted.h || undefined,
              transform: `translate(-50%, -50%) translate(${view.x}px, ${view.y}px) scale(${view.scale})`,
              transition: panning ? "none" : "transform 120ms ease-out",
              opacity: natural.w ? 1 : 0,
            }}
          />
        )}
      </div>
    </div>
  );
  return host ? createPortal(body, host) : createPortal(body, document.body);
}

function LbButton({
  label,
  icon,
  onClick,
  disabled,
}: {
  label: string;
  icon: (typeof Icons)[keyof typeof Icons];
  onClick: () => void;
  disabled?: boolean;
}) {
  return (
    <Button
      variant="ghost"
      size="icon-sm"
      aria-label={label}
      title={label}
      disabled={disabled}
      onClick={onClick}
      className="shrink-0 text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-35"
    >
      <Icon icon={icon} size={14} />
    </Button>
  );
}

/** A native player with a title line: the item title (or file name) and its length. */
export function PlayerView({ kind, src, title, tall }: { kind: "audio" | "video"; src: string; title: string; tall?: boolean }) {
  const { url, failed } = useMediaUrl(src);
  const [duration, setDuration] = useState("");
  const name = title || mediaName(src);
  const head = (
    <div className="mb-1.5 flex items-baseline gap-2 text-[12.5px]">
      <Icon icon={kind === "audio" ? Icons.volume : Icons.play} size={13} className="shrink-0 self-center text-muted-foreground" />
      <span className="min-w-0 flex-1 truncate text-foreground">{name}</span>
      {duration && <span className="shrink-0 tabular-nums text-muted-foreground">{duration}</span>}
    </div>
  );
  const onMeta = (e: { currentTarget: HTMLMediaElement }) => setDuration(formatDuration(e.currentTarget.duration));
  if (failed) {
    return (
      <div>
        {head}
        <p className="text-[13px] text-muted-foreground">Can't play this file.</p>
      </div>
    );
  }
  if (!url) {
    return (
      <div>
        {head}
        <p className="text-[13px] text-muted-foreground">Loading…</p>
      </div>
    );
  }
  return (
    <div className="min-w-0">
      {head}
      {kind === "audio" ? (
        <audio controls src={url} onLoadedMetadata={onMeta} className="w-full dark:[color-scheme:dark]" />
      ) : (
        <video
          controls
          src={url}
          onLoadedMetadata={onMeta}
          className={cn("w-full rounded-md bg-muted", tall ? "max-h-[70vh]" : "max-h-[420px]")}
        />
      )}
    </div>
  );
}
