import React, { useCallback, useEffect, useRef, useState } from "react";

interface UseCanvasPanZoomOptions {
  canvasRef: React.RefObject<HTMLDivElement | null>;
  contentWidth: number;
  contentHeight: number;
  minZoom?: number;
  maxZoom?: number;
  initialZoom?: number;
  enabled?: boolean;
}

/**
 * Google Maps / Power BI Model View style canvas pan & zoom:
 * - Left-click drag anywhere to pan smoothly (4px threshold preserves node clicks & double-clicks).
 * - Mouse wheel / trackpad pinch zooms smoothly anchored at the cursor position.
 * - Horizontal trackpad swipe (|deltaX| > |deltaY|) or Shift+Scroll pans instead of zooming.
 */
export function useCanvasPanZoom({
  canvasRef,
  contentWidth,
  contentHeight,
  minZoom = 0.3,
  maxZoom = 2.5,
  initialZoom = 1,
  enabled = true,
}: UseCanvasPanZoomOptions) {
  const [zoom, setZoom] = useState(initialZoom);
  const [isPanning, setIsPanning] = useState(false);
  const zoomRef = useRef(zoom);
  zoomRef.current = zoom;

  const didDragRef = useRef(false);
  const panCleanupRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    return () => {
      panCleanupRef.current?.();
    };
  }, []);

  const zoomAtPoint = useCallback(
    (nextZoomRaw: number, clientX?: number, clientY?: number) => {
      const el = canvasRef.current;
      const oldZoom = zoomRef.current;
      const nextZoom = Math.min(maxZoom, Math.max(minZoom, Number(nextZoomRaw.toFixed(3))));
      if (Math.abs(nextZoom - oldZoom) < 0.001) return;

      if (!el) {
        setZoom(nextZoom);
        return;
      }

      const rect = el.getBoundingClientRect();
      const px = clientX != null ? clientX - rect.left : rect.width / 2;
      const py = clientY != null ? clientY - rect.top : rect.height / 2;

      const worldX = (el.scrollLeft + px) / oldZoom;
      const worldY = (el.scrollTop + py) / oldZoom;

      zoomRef.current = nextZoom;
      setZoom(nextZoom);

      requestAnimationFrame(() => {
        if (!canvasRef.current) return;
        canvasRef.current.scrollLeft = Math.max(0, worldX * nextZoom - px);
        canvasRef.current.scrollTop = Math.max(0, worldY * nextZoom - py);
      });
    },
    [canvasRef, maxZoom, minZoom]
  );

  const zoomIn = useCallback(() => {
    zoomAtPoint(zoomRef.current * 1.18);
  }, [zoomAtPoint]);

  const zoomOut = useCallback(() => {
    zoomAtPoint(zoomRef.current / 1.18);
  }, [zoomAtPoint]);

  const resetZoom = useCallback(() => {
    zoomAtPoint(1);
  }, [zoomAtPoint]);

  const fitToView = useCallback(
    (maxFit = 1.15) => {
      const el = canvasRef.current;
      if (!el || contentWidth <= 0) return;
      const availW = Math.max(420, el.clientWidth - 24);
      const availH = Math.max(300, el.clientHeight - 24);
      const fitW = availW / contentWidth;
      const fitH = contentHeight > 0 ? availH / contentHeight : fitW;
      // Fit primarily to width (so tall graphs remain legible) while respecting maxFit
      const target = Math.min(maxFit, Math.max(minZoom, Math.min(fitW, Math.max(fitH, fitW * 0.95))));
      const rounded = Number(target.toFixed(2));
      zoomRef.current = rounded;
      setZoom(rounded);
      requestAnimationFrame(() => {
        if (!canvasRef.current) return;
        canvasRef.current.scrollLeft = 0;
        canvasRef.current.scrollTop = 0;
      });
    },
    [canvasRef, contentWidth, contentHeight, minZoom]
  );

  // Non-passive wheel listener so scroll / pinch zooms smoothly without triggering browser page zoom
  useEffect(() => {
    const el = canvasRef.current;
    if (!el || !enabled) return;

    const onWheel = (e: WheelEvent) => {
      // Only zoom on trackpad pinch (ctrlKey) or Cmd/Ctrl + Scroll — let plain scroll/two-finger swipe scroll naturally!
      if (!e.ctrlKey && !e.metaKey) {
        return;
      }
      if (e.deltaY === 0) return;
      e.preventDefault();

      // Gentle exponential zoom: handles both notched mouse wheels and smooth Mac trackpad pinch
      const clampedDelta = Math.max(-120, Math.min(120, e.deltaY));
      const sensitivity = e.ctrlKey ? 0.01 : 0.0045;
      const factor = Math.exp(-clampedDelta * sensitivity);
      zoomAtPoint(zoomRef.current * factor, e.clientX, e.clientY);
    };

    el.addEventListener("wheel", onWheel, { passive: false });
    return () => {
      el.removeEventListener("wheel", onWheel);
    };
  }, [canvasRef, enabled, zoomAtPoint]);

  const onCanvasMouseDown = useCallback(
    (e: React.MouseEvent<HTMLDivElement>) => {
      if (!enabled) return;
      // Left mouse button (0) or middle mouse button (1)
      if (e.button !== 0 && e.button !== 1) return;
      // Don't hijack clicks on HUD buttons inside the canvas
      if ((e.target as HTMLElement).closest("button, input, select")) return;

      const el = canvasRef.current;
      if (!el) return;

      const startX = e.clientX;
      const startY = e.clientY;
      const startScrollLeft = el.scrollLeft;
      const startScrollTop = el.scrollTop;
      let dragged = false;

      const onMove = (ev: MouseEvent) => {
        const dx = ev.clientX - startX;
        const dy = ev.clientY - startY;
        if (!dragged && Math.hypot(dx, dy) > 4) {
          dragged = true;
          didDragRef.current = true;
          setIsPanning(true);
          document.body.style.userSelect = "none";
        }
        if (dragged) {
          el.scrollLeft = startScrollLeft - dx;
          el.scrollTop = startScrollTop - dy;
        }
      };

      const stop = () => {
        window.removeEventListener("mousemove", onMove);
        window.removeEventListener("mouseup", stop);
        document.body.style.userSelect = "";
        setIsPanning(false);
        panCleanupRef.current = null;
        if (dragged) {
          // Clear drag flag after the click event following mouseup has fired
          setTimeout(() => {
            didDragRef.current = false;
          }, 0);
        }
      };

      panCleanupRef.current?.();
      panCleanupRef.current = stop;
      window.addEventListener("mousemove", onMove);
      window.addEventListener("mouseup", stop);
    },
    [canvasRef, enabled]
  );

  /** Returns true if a pan drag just occurred and the click handler should ignore this click. */
  const consumeDidDrag = useCallback(() => {
    if (didDragRef.current) {
      didDragRef.current = false;
      return true;
    }
    return false;
  }, []);

  return {
    zoom,
    setZoom,
    isPanning,
    zoomIn,
    zoomOut,
    resetZoom,
    fitToView,
    onCanvasMouseDown,
    consumeDidDrag,
  };
}

/** Measure the scroll container in diagram coordinates, including modal and splitter resizes. */
export function useCanvasViewport(
  canvasRef: React.RefObject<HTMLDivElement | null>,
  zoom: number,
  enabled: boolean
) {
  const [viewport, setViewport] = useState({ left: 0, top: 0, width: 1400, height: 800 });
  useEffect(() => {
    const el = canvasRef.current;
    if (!enabled || !el) return;
    let frame = 0;
    const measure = () => {
      frame = 0;
      const scale = Math.max(0.01, zoom);
      setViewport({
        left: el.scrollLeft / scale,
        top: el.scrollTop / scale,
        width: el.clientWidth / scale,
        height: el.clientHeight / scale,
      });
    };
    const schedule = () => {
      if (!frame) frame = requestAnimationFrame(measure);
    };
    const observer = new ResizeObserver(schedule);
    observer.observe(el);
    el.addEventListener("scroll", schedule, { passive: true });
    measure();
    return () => {
      if (frame) cancelAnimationFrame(frame);
      observer.disconnect();
      el.removeEventListener("scroll", schedule);
    };
  }, [canvasRef, zoom, enabled]);
  return viewport;
}
