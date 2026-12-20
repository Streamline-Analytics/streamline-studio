import React, { useCallback, useEffect, useRef, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";

interface UseResizableModalOptions {
  defaultWidth: number;
  defaultHeight: number;
  minWidth?: number;
  minHeight?: number;
}

const IS_MAC =
  typeof navigator !== "undefined" && /mac/i.test(navigator.platform || navigator.userAgent);

export function useResizableModal({
  defaultWidth,
  defaultHeight,
  minWidth = 760,
  minHeight = 520,
}: UseResizableModalOptions) {
  const modalRef = useRef<HTMLDivElement | null>(null);
  const [maximized, setMaximized] = useState(false);
  const [customSize, setCustomSize] = useState<{ w: number; h: number } | null>(null);
  const cleanupRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    return () => {
      cleanupRef.current?.();
    };
  }, []);

  const toggleMaximize = useCallback(() => {
    setMaximized((prev) => !prev);
  }, []);

  const onHeaderMouseDown = useCallback(
    (e: React.MouseEvent<HTMLElement>) => {
      if (e.button !== 0) return;
      const target = e.target as HTMLElement | null;
      if (target?.closest("button, input, select, option, a")) return;
      if (e.detail === 2) {
        toggleMaximize();
        return;
      }
      // When maximized, the modal header acts as the native window titlebar so the OS window can still be dragged across screens.
      if (maximized) {
        try {
          void getCurrentWindow().startDragging();
        } catch {
          // Safe no-op in non-Tauri browser preview
        }
      }
    },
    [maximized, toggleMaximize]
  );

  const startResize = useCallback(
    (edge: "se" | "e" | "s") => (e: React.MouseEvent) => {
      e.preventDefault();
      e.stopPropagation();
      const el = modalRef.current;
      if (!el) return;
      const rect = el.getBoundingClientRect();
      const startX = e.clientX;
      const startY = e.clientY;
      const startW = rect.width;
      const startH = rect.height;

      if (maximized) {
        setMaximized(false);
      }

      const prevCursor = document.body.style.cursor;
      const prevSelect = document.body.style.userSelect;
      document.body.style.cursor =
        edge === "se" ? "nwse-resize" : edge === "e" ? "ew-resize" : "ns-resize";
      document.body.style.userSelect = "none";

      const onMove = (ev: MouseEvent) => {
        const maxW = Math.max(minWidth, window.innerWidth - 16);
        const maxH = Math.max(minHeight, window.innerHeight - 16);
        // Backdrop flex-centers the modal, so multiplying delta by 2 keeps the dragged edge glued to the cursor.
        const nextW =
          edge === "s"
            ? startW
            : Math.min(maxW, Math.max(minWidth, Math.round(startW + (ev.clientX - startX) * 2)));
        const nextH =
          edge === "e"
            ? startH
            : Math.min(maxH, Math.max(minHeight, Math.round(startH + (ev.clientY - startY) * 2)));
        setCustomSize({ w: nextW, h: nextH });
      };

      const stop = () => {
        window.removeEventListener("mousemove", onMove);
        window.removeEventListener("mouseup", stop);
        document.body.style.cursor = prevCursor;
        document.body.style.userSelect = prevSelect;
        cleanupRef.current = null;
      };

      cleanupRef.current?.();
      cleanupRef.current = stop;
      window.addEventListener("mousemove", onMove);
      window.addEventListener("mouseup", stop);
    },
    [maximized, minWidth, minHeight]
  );

  const modalStyle: React.CSSProperties = maximized
    ? {
        width: "100vw",
        height: "100vh",
        maxWidth: "100vw",
        maxHeight: "100vh",
        borderRadius: 0,
        border: "none",
        padding: 0,
        display: "flex",
        flexDirection: "column",
        position: "relative",
      }
    : {
        width: customSize ? `${customSize.w}px` : `min(${defaultWidth}px, 96vw)`,
        height: customSize ? `${customSize.h}px` : `min(${defaultHeight}px, 93vh)`,
        maxWidth: "98vw",
        maxHeight: "96vh",
        padding: 0,
        display: "flex",
        flexDirection: "column",
        position: "relative",
      };

  // Match .topbar's macOS Overlay titlebar clearance (height >= 44px, left >= 80px) when maximized so traffic lights align cleanly
  const headerChromeStyle: React.CSSProperties = maximized
    ? {
        minHeight: 44,
        padding: IS_MAC ? "8px 16px 8px 80px" : "10px 16px",
        userSelect: "none",
      }
    : {
        padding: "13px 18px",
      };

  return {
    modalRef,
    maximized,
    toggleMaximize,
    onHeaderMouseDown,
    startResize,
    modalStyle,
    headerChromeStyle,
  };
}
