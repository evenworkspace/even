import { useEffect, useState } from "react";
import { Icon, Icons, type IconKind } from "@/components/icons";
import { api } from "@/lib/api";
import { cn } from "@/lib/utils";

// A site's real favicon, resolved by the backend (fetched from the site itself,
// no CORS, cached on disk) and shown as a data: URL — so it always works when the
// site has an icon. Falls back to a glyph while loading or if there's no icon.
//
// Results are cached per-host in-memory (shared across all instances) and
// in-flight requests are de-duped, so a list of many rows fires one fetch per host.
const cache = new Map<string, string | null>();
const inflight = new Map<string, Promise<string | null>>();

function hostKey(url: string): string {
  try {
    return new URL(/^[a-z]+:\/\//i.test(url) ? url : `https://${url}`).host;
  } catch {
    return url;
  }
}

export function Favicon({
  url,
  size = 14,
  className,
  fallback = Icons.globe,
}: {
  url: string;
  size?: number;
  className?: string;
  fallback?: IconKind;
}) {
  const key = hostKey(url);
  const [src, setSrc] = useState<string | null | undefined>(() =>
    cache.has(key) ? cache.get(key) : undefined
  );
  // The favicon service is the fallback when the backend can't resolve directly
  // (e.g. anti-bot sites that block server-side fetches). If even that errors,
  // we drop to the glyph.
  const [svcFailed, setSvcFailed] = useState(false);

  useEffect(() => {
    setSvcFailed(false);
    if (cache.has(key)) {
      setSrc(cache.get(key));
      return;
    }
    let alive = true;
    let p = inflight.get(key);
    if (!p) {
      p = api
        .favicon(url)
        .then((r) => {
          const v = r ?? null;
          cache.set(key, v);
          inflight.delete(key);
          return v;
        })
        .catch(() => {
          inflight.delete(key);
          return null;
        });
      inflight.set(key, p);
    }
    void p.then((v) => alive && setSrc(v));
    return () => {
      alive = false;
    };
  }, [key, url]);

  // 1) Backend resolved the site's real favicon (a data: URL).
  if (typeof src === "string" && src.length > 0) {
    return (
      <img
        src={src}
        alt=""
        className={cn("shrink-0 object-contain", className)}
        style={{ width: size, height: size }}
      />
    );
  }
  // 2) Backend gave up → the favicon service (it has icons for sites that block
  //    direct fetches). 200-with-a-globe never errors, which matches old behavior.
  if (src === null && !svcFailed && key.includes(".")) {
    return (
      <img
        src={`https://www.google.com/s2/favicons?sz=64&domain=${key}`}
        alt=""
        onError={() => setSvcFailed(true)}
        className={cn("shrink-0 object-contain", className)}
        style={{ width: size, height: size }}
      />
    );
  }
  // 3) Loading, or nothing worked → fallback glyph.
  return <Icon icon={fallback} size={size} className={cn("shrink-0", className)} />;
}
