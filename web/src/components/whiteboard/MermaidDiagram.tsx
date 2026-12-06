import { useEffect, useId, useState } from "react";
import { AlertTriangle, Loader2 } from "lucide-react";

let mermaidQueue: Promise<void> = Promise.resolve();

function isLightTheme(): boolean {
  if (typeof document === "undefined") return false;
  return document.documentElement.dataset.theme === "daylight";
}

export function MermaidDiagram({
  code,
  className = "",
  onOpenSource,
  safeImage = false,
}: {
  code: string;
  className?: string;
  onOpenSource?: () => void;
  safeImage?: boolean;
}) {
  const reactId = useId().replace(/[^a-zA-Z0-9_-]/g, "");
  const [svg, setSvg] = useState<string>("");
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState<boolean>(true);
  const [themeNonce, setThemeNonce] = useState(0);

  useEffect(() => {
    if (typeof MutationObserver === "undefined") return;
    const observer = new MutationObserver(() => setThemeNonce((n) => n + 1));
    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["data-theme"],
    });
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    const trimmed = code.trim();
    if (!trimmed) {
      setSvg("");
      setError(null);
      setLoading(false);
      return;
    }

    let cancelled = false;
    setLoading(true);
    setError(null);

    mermaidQueue = mermaidQueue.then(async () => {
      if (cancelled) return;
      try {
        const mod = await import("mermaid");
        const mermaid = mod.default;
        mermaid.initialize({
          startOnLoad: false,
          securityLevel: "strict",
          theme: isLightTheme() ? "default" : "dark",
          flowchart: { htmlLabels: false },
          sequence: { mirrorActors: false },
        });
        const renderId = `mh_mmd_${reactId}_${Date.now().toString(36)}`;
        const result = await mermaid.render(renderId, trimmed);
        if (!cancelled) {
          setSvg(result.svg);
          setError(null);
        }
      } catch (err) {
        if (!cancelled) {
          setError(err instanceof Error ? err.message : "Could not render Mermaid diagram.");
          setSvg("");
        }
      } finally {
        if (!cancelled) setLoading(false);
      }
    });

    return () => {
      cancelled = true;
    };
  }, [code, reactId, themeNonce]);

  const [imageUrl, setImageUrl] = useState("");
  useEffect(() => {
    if (!svg || !safeImage) { setImageUrl(""); return; }
    const url = URL.createObjectURL(new Blob([svg], { type: "image/svg+xml" }));
    setImageUrl(url);
    return () => URL.revokeObjectURL(url);
  }, [safeImage, svg]);

  if (!code.trim()) {
    return (
      <div className={`flex h-full items-center justify-center p-3 text-xs text-ink-muted ${className}`}>
        <span>Empty diagram — click Source to write Mermaid syntax.</span>
      </div>
    );
  }

  if (loading && !svg) {
    return (
      <div className={`flex h-full items-center justify-center gap-2 p-3 text-xs text-ink-muted ${className}`}>
        <Loader2 className="h-3.5 w-3.5 animate-spin" />
        <span>Rendering diagram…</span>
      </div>
    );
  }

  if (error) {
    return (
      <div className={`space-y-2 rounded-lg border border-warn/30 bg-warn-soft p-2.5 text-xs text-ink-soft ${className}`}>
        <div className="flex items-start gap-1.5 text-warn">
          <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
          <span className="font-medium">Mermaid syntax error</span>
        </div>
        <p className="line-clamp-3 font-mono text-[11px] text-ink-muted">{error}</p>
        {onOpenSource && (
          <button
            type="button"
            onClick={onOpenSource}
            className="rounded border border-line bg-panel px-2 py-0.5 text-[11px] text-ink hover:bg-hover"
          >
            Edit source
          </button>
        )}
      </div>
    );
  }

  if (safeImage) {
    return imageUrl ? <img src={imageUrl} alt="Mermaid diagram" className={`mx-auto max-w-full p-2 ${className}`} /> : null;
  }

  return (
    <div
      className={`mh-mermaid-svg overflow-auto rounded-lg bg-inset/60 p-2 [&_svg]:mx-auto [&_svg]:h-auto [&_svg]:max-w-full ${className}`}
      dangerouslySetInnerHTML={{ __html: svg }}
    />
  );
}
