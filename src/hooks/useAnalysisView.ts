import { useEffect, useRef, useState, type MouseEvent } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";

export function useAnalysisView() {
  const surface = useRef<HTMLDivElement>(null);
  const [maximized, setMaximized] = useState(false);
  const toggleMaximize = () => setMaximized((v) => !v);
  useEffect(() => {
    if (!maximized) return;
    const restore = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.defaultPrevented || !surface.current?.getClientRects().length) return;
      if (document.querySelector(".modal-backdrop")) return;
      e.preventDefault();
      setMaximized(false);
    };
    window.addEventListener("keydown", restore);
    return () => window.removeEventListener("keydown", restore);
  }, [maximized]);

  const onHeaderMouseDown = (e: MouseEvent<HTMLElement>) => {
    if (e.button !== 0 || (e.target as Element).closest("button,input,select,label,a")) return;
    if (e.detail === 2) toggleMaximize();
    else if (maximized) void getCurrentWindow().startDragging();
  };

  return {
    surfaceProps: {
      ref: surface,
      className: "modal dax-select-text analysis-surface" + (maximized ? " expanded" : ""),
    },
    maximized,
    toggleMaximize,
    onHeaderMouseDown,
  };
}
