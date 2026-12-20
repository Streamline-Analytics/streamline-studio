import React, { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Play, Sliders, X } from "lucide-react";
import { DaxParameterValue } from "../types";

interface Props {
  query: string;
  paramNames: string[];
  isSelection?: boolean;
  onRunBound: (boundDax: string) => void;
  onInsertBound?: (boundDax: string) => void;
  onClose: () => void;
}

const STORAGE_KEY = "streamline_dax_params_v1";

function loadSavedParams(): Record<string, { value: string; data_type: string }> {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    return raw ? JSON.parse(raw) : {};
  } catch {
    return {};
  }
}

export const DaxParamsModal: React.FC<Props> = ({
  query,
  paramNames,
  isSelection = false,
  onRunBound,
  onInsertBound,
  onClose,
}) => {
  const [rows, setRows] = useState<DaxParameterValue[]>(() => {
    const saved = loadSavedParams();
    return paramNames.map((name) => {
      const prev = saved[name.toLowerCase()];
      return {
        name,
        value: prev?.value ?? "",
        data_type: prev?.data_type ?? "string",
      };
    });
  });
  const [preview, setPreview] = useState<string>(query);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        if (e.defaultPrevented) return;
        const tag = (e.target as HTMLElement | null)?.tagName;
        if (tag === "SELECT") return;
        e.preventDefault();
        onClose();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  useEffect(() => {
    let active = true;
    const timer = setTimeout(async () => {
      try {
        const bound = await invoke<string>("dax_bind_params", {
          query,
          parameters: rows,
        });
        if (active) {
          setPreview(bound);
          setError(null);
        }
      } catch (e) {
        if (active) setError(String(e));
      }
    }, 120);
    return () => {
      active = false;
      clearTimeout(timer);
    };
  }, [query, rows]);

  const persistValues = (vals: DaxParameterValue[]) => {
    try {
      const saved = loadSavedParams();
      for (const v of vals) {
        saved[v.name.toLowerCase()] = { value: v.value, data_type: v.data_type };
      }
      localStorage.setItem(STORAGE_KEY, JSON.stringify(saved));
    } catch {
      // ignore storage quota errors
    }
  };

  const handleSubmit = async (mode: "run" | "insert") => {
    setBusy(true);
    setError(null);
    try {
      const bound = await invoke<string>("dax_bind_params", {
        query,
        parameters: rows,
      });
      persistValues(rows);
      if (mode === "run") {
        onRunBound(bound);
      } else if (onInsertBound) {
        onInsertBound(bound);
      }
      onClose();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        className="modal dax-select-text"
        style={{ width: "min(760px, 92vw)", maxHeight: "86vh", padding: 0, display: "flex", flexDirection: "column" }}
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="modal-header" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", padding: "14px 18px", borderBottom: "1px solid var(--border)" }}>
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <Sliders size={15} style={{ color: "var(--accent-sql)" }} />
            <span style={{ fontWeight: 700, fontSize: 13.5 }}>DAX Query Parameters (@param)</span>
            <span className="badge">{rows.length} parameter{rows.length === 1 ? "" : "s"}</span>
          </div>
          <button className="btn btn-ghost" onClick={onClose} style={{ padding: "0 6px" }} aria-label="Close">
            <X size={15} />
          </button>
        </div>

        <div className="modal-body" style={{ flex: 1, overflow: "auto", padding: "14px 18px", display: "flex", flexDirection: "column", gap: 12 }}>
          <div style={{ fontSize: 12, color: "var(--text-secondary)" }}>
            Bind values for Paginated Report / SSRS <code>@ParamName</code> tokens. Values are remembered locally per parameter name.
          </div>

          <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
            {rows.map((r, idx) => (
              <div
                key={r.name}
                style={{
                  display: "grid",
                  gridTemplateColumns: "150px 125px 1fr",
                  gap: 8,
                  alignItems: "center",
                }}
              >
                <span style={{ fontFamily: "var(--font-mono)", fontSize: 12.5, fontWeight: 600, color: "var(--accent-sql)" }}>
                  @{r.name}
                </span>
                <select
                  className="select-input"
                  value={r.data_type}
                  onChange={(e) =>
                    setRows((prev) =>
                      prev.map((item, i) => (i === idx ? { ...item, data_type: e.target.value } : item))
                    )
                  }
                >
                  <option value="string">String</option>
                  <option value="integer">Integer</option>
                  <option value="decimal">Decimal</option>
                  <option value="boolean">Boolean</option>
                  <option value="date">Date (YYYY-MM-DD)</option>
                  <option value="raw">Raw DAX / Table</option>
                </select>
                <input
                  className="text-input"
                  autoFocus={idx === 0}
                  value={r.value}
                  placeholder={
                    r.data_type === "date"
                      ? "2026-07-01"
                      : r.data_type === "boolean"
                      ? "true"
                      : r.data_type === "raw"
                      ? '{"APAC", "EMEA"}'
                      : "Enter value..."
                  }
                  onChange={(e) =>
                    setRows((prev) =>
                      prev.map((item, i) => (i === idx ? { ...item, value: e.target.value } : item))
                    )
                  }
                  onKeyDown={(e) => {
                    if (e.key === "Enter" && !e.shiftKey) {
                      e.preventDefault();
                      void handleSubmit("run");
                    }
                  }}
                />
              </div>
            ))}
          </div>

          {error && (
            <div style={{ padding: "8px 10px", borderRadius: 6, background: "rgba(248, 113, 113, 0.12)", border: "1px solid var(--accent-red)", color: "var(--accent-red)", fontSize: 12 }}>
              {error}
            </div>
          )}

          <div>
            <div style={{ fontSize: 11, fontWeight: 700, color: "var(--text-muted)", textTransform: "uppercase", marginBottom: 4 }}>
              Bound DAX Preview
            </div>
            <pre
              style={{
                margin: 0,
                padding: 10,
                borderRadius: 8,
                border: "1px solid var(--border)",
                background: "var(--bg-elevated)",
                fontFamily: "var(--font-mono)",
                fontSize: 11.5,
                maxHeight: 190,
                overflow: "auto",
                whiteSpace: "pre-wrap",
                color: "var(--text-primary)",
              }}
            >
              {preview}
            </pre>
          </div>
        </div>

        <div className="modal-footer" style={{ display: "flex", justifyContent: "flex-end", gap: 8, padding: "10px 14px", borderTop: "1px solid var(--border)" }}>
          <button className="btn" onClick={onClose}>
            Cancel
          </button>
          {onInsertBound && (
            <button className="btn" disabled={busy || !!error} onClick={() => void handleSubmit("insert")}>
              {isSelection ? "Replace Selection with Bound DAX" : "Insert Bound DAX"}
            </button>
          )}
          <button className="btn btn-primary" disabled={busy || !!error} onClick={() => void handleSubmit("run")}>
            <Play size={12} /> Run with Parameters
          </button>
        </div>
      </div>
    </div>
  );
};
