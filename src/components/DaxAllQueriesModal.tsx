import React, { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Copy, ExternalLink, Globe, Play, Radio, Square, Trash2, X, Zap } from "lucide-react";
import { AllQueriesEvent, ConnectionProfile } from "../types";
import {
  formatTimestamp,
  getLocalTimeZoneShort,
  getStoredTimeDisplayMode,
  setStoredTimeDisplayMode,
  TimeDisplayMode,
} from "../utils/dateTime";

interface Props {
  profile: ConnectionProfile;
  database: string;
  onOpenInTab: (query: string, title?: string) => void;
  onToast: (msg: string) => void;
  onClose: () => void;
}

export const DaxAllQueriesModal: React.FC<Props> = ({
  profile,
  database,
  onOpenInTab,
  onToast,
  onClose,
}) => {
  const [events, setEvents] = useState<AllQueriesEvent[]>([]);
  const [capturing, setCapturing] = useState(false);
  const [elapsedSec, setElapsedSec] = useState(0);
  const [durationSecs, setDurationSecs] = useState(30);
  const [filterToModel, setFilterToModel] = useState(true);
  const [clearCacheOnStart, setClearCacheOnStart] = useState(false);
  const [search, setSearch] = useState("");
  const [selectedIdx, setSelectedIdx] = useState<number>(0);
  const [error, setError] = useState<string | null>(null);
  const [pinging, setPinging] = useState(false);
  const [timeMode, setTimeMode] = useState<TimeDisplayMode>(() => getStoredTimeDisplayMode());
  const localTzShort = getLocalTimeZoneShort();
  const toggleTimeMode = () => {
    const next: TimeDisplayMode = timeMode === "local" ? "utc" : "local";
    setTimeMode(next);
    setStoredTimeDisplayMode(next);
  };
  const mountedRef = useRef(true);
  const capturingRef = useRef(false);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (capturingRef.current) {
        void invoke("dax_all_queries_stop");
      }
    };
  }, []);

  useEffect(() => {
    if (!capturing) return;
    setElapsedSec(0);
    const id = setInterval(() => setElapsedSec((s) => s + 1), 1000);
    return () => clearInterval(id);
  }, [capturing]);

  const stopCapture = async (silent = false) => {
    try {
      await invoke<boolean>("dax_all_queries_stop");
      if (!silent && mountedRef.current) {
        onToast("Stopping trace and collecting captured queries...");
      }
    } catch {
      // ignore
    }
  };

  const handleClose = () => {
    if (capturingRef.current) {
      void stopCapture(true);
    }
    onClose();
  };

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        handleClose();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const sendTestPing = async () => {
    setPinging(true);
    try {
      await invoke("execute_query", {
        tabId: `trace-ping-${Date.now()}`,
        profile,
        database: database || profile.database || null,
        sql: 'EVALUATE\nROW("StreamlineTracePing", 1)',
        maxRows: 10,
        estimatedPlan: false,
        actualPlan: false,
      });
      if (mountedRef.current) {
        onToast("Sent test DAX query on separate session — click Stop to inspect captured events.");
      }
    } catch (e) {
      if (mountedRef.current) {
        onToast(`Test ping failed: ${String(e)}`);
      }
    } finally {
      if (mountedRef.current) setPinging(false);
    }
  };

  const startCapture = async () => {
    capturingRef.current = true;
    setCapturing(true);
    setError(null);
    try {
      const captured = await invoke<AllQueriesEvent[]>("dax_all_queries_capture", {
        profile,
        database: database || profile.database,
        durationSecs,
        maxEvents: 300,
        filterToModel,
        clearCacheOnStart,
      });
      if (!mountedRef.current) return;
      setEvents((prev) => [...captured, ...prev]);
      setSelectedIdx(0);
      onToast(
        captured.length > 0
          ? `Captured ${captured.length} live query event(s).`
          : "Trace window finished — 0 external queries captured."
      );
    } catch (e) {
      if (!mountedRef.current) return;
      setError(String(e));
    } finally {
      capturingRef.current = false;
      if (mountedRef.current) {
        setCapturing(false);
      }
    }
  };

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return events;
    return events.filter(
      (ev) =>
        ev.query_text.toLowerCase().includes(q) ||
        ev.user.toLowerCase().includes(q) ||
        ev.application.toLowerCase().includes(q) ||
        ev.database_name.toLowerCase().includes(q) ||
        ev.event_subclass.toLowerCase().includes(q)
    );
  }, [events, search]);

  const effectiveIdx = selectedIdx < filtered.length ? selectedIdx : 0;
  const activeEvent = filtered[effectiveIdx] ?? null;

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) handleClose();
      }}
    >
      <div
        className="modal dax-select-text"
        style={{
          width: "min(1220px, 95vw)",
          height: "min(780px, 90vh)",
          maxWidth: "96vw",
          display: "flex",
          flexDirection: "column",
          overflow: "hidden",
        }}
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 10,
            flexWrap: "wrap",
            marginBottom: 10,
          }}
        >
          <div>
            <h3 style={{ margin: 0, display: "flex", alignItems: "center", gap: 8 }}>
              <span className="badge badge-power_bi">DAX</span>
              <Radio size={16} color={capturing ? "var(--accent-red)" : "var(--accent-power_bi)"} />
              <span>All Queries Live Trace — {database || profile.database}</span>
            </h3>
            <div style={{ fontSize: 11.5, color: "var(--text-secondary)", marginTop: 2 }}>
              Captures live DAX / MDX queries executed by Power BI visuals, Excel, or other users over XMLA.
            </div>
          </div>
          <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
            <select
              className="select-input"
              style={{ height: 28 }}
              value={durationSecs}
              disabled={capturing}
              onChange={(e) => setDurationSecs(Number(e.target.value))}
            >
              <option value={10}>10 sec window</option>
              <option value={30}>30 sec window</option>
              <option value={60}>60 sec window</option>
              <option value={90}>90 sec window</option>
            </select>
            <label style={{ fontSize: 12, display: "flex", alignItems: "center", gap: 5, cursor: "pointer" }}>
              <input
                type="checkbox"
                checked={filterToModel}
                disabled={capturing}
                onChange={(e) => setFilterToModel(e.target.checked)}
              />
              Filter to current model
            </label>
            <label
              style={{ fontSize: 12, display: "flex", alignItems: "center", gap: 5, cursor: "pointer" }}
              title="Evicts the model's server FE/SE query cache (<ClearCache>) before tracing for cold-cache timings. Safe for Dev/Test; leave unchecked on busy Production models (affects all users)."
            >
              <input
                type="checkbox"
                checked={clearCacheOnStart}
                disabled={capturing}
                onChange={(e) => setClearCacheOnStart(e.target.checked)}
              />
              Clear cache on start
            </label>
            {!capturing ? (
              <button className="btn btn-primary" onClick={() => void startCapture()}>
                <Play size={13} fill="currentColor" /> Start Trace
              </button>
            ) : (
              <>
                <button
                  className="btn"
                  disabled={pinging}
                  onClick={() => void sendTestPing()}
                  title="Execute a lightweight DAX query on a separate session to verify live trace capture"
                >
                  <Zap size={12} /> {pinging ? "Pinging..." : "Test Ping"}
                </button>
                <button className="btn btn-danger" onClick={() => void stopCapture()}>
                  <Square size={12} fill="currentColor" /> Stop ({elapsedSec}s / {durationSecs}s)
                </button>
              </>
            )}
            <button
              className="btn"
              onClick={toggleTimeMode}
              title={`Switch between PC local time (${localTzShort}) and UTC`}
            >
              <Globe size={12} /> {timeMode === "local" ? localTzShort : "UTC"}
            </button>
            <button
              className="btn"
              disabled={events.length === 0}
              onClick={() => {
                setEvents([]);
                setSelectedIdx(0);
              }}
              title="Clear captured queries"
            >
              <Trash2 size={13} /> Clear
            </button>
            <button className="btn btn-ghost" onClick={handleClose} title="Close (Esc)">
              <X size={15} />
            </button>
          </div>
        </div>

        {error && (
          <div
            style={{
              padding: "8px 10px",
              borderRadius: 6,
              background: "rgba(239, 68, 68, 0.12)",
              border: "1px solid rgba(239, 68, 68, 0.35)",
              color: "var(--accent-red)",
              fontSize: 12,
              marginBottom: 8,
            }}
          >
            {error}
          </div>
        )}

        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, marginBottom: 8, flexWrap: "wrap" }}>
          <input
            className="text-input"
            style={{ width: 320, maxWidth: "100%" }}
            placeholder="Filter by query text, user, application, database..."
            value={search}
            onChange={(e) => {
              setSearch(e.target.value);
              setSelectedIdx(0);
            }}
          />
          <span style={{ fontSize: 12, color: "var(--text-secondary)" }}>
            {capturing
              ? `${clearCacheOnStart ? "Model cache cleared · " : ""}Listening on XMLA trace (${elapsedSec}s elapsed)... Interact with a visual or click Test Ping, then Stop.`
              : `${filtered.length} query event(s)`}
          </span>
        </div>

        <div
          style={{
            display: "grid",
            gridTemplateRows: "minmax(0, 1.15fr) minmax(0, 0.85fr)",
            gap: 10,
            flex: 1,
            minHeight: 0,
            overflow: "hidden",
          }}
        >
          <div
            className="grid-wrap"
            style={{ overflow: "auto", border: "1px solid var(--border)", borderRadius: 6 }}
          >
            <table className="data-grid" style={{ width: "100%" }}>
              <thead>
                <tr>
                  <th>Start Time ({timeMode === "local" ? localTzShort : "UTC"})</th>
                  <th>Duration</th>
                  <th>CPU</th>
                  <th>Type</th>
                  <th>User</th>
                  <th>Application</th>
                  <th>Model</th>
                  <th>Query Preview</th>
                </tr>
              </thead>
              <tbody>
                {filtered.length === 0 ? (
                  <tr>
                    <td colSpan={8} style={{ textAlign: "center", color: "var(--text-muted)", padding: 24 }}>
                      {capturing
                        ? "Capturing live XMLA queries... Click Stop anytime to view collected events immediately."
                        : events.length > 0
                        ? "No captured queries match your filter."
                        : "Click Start Trace, interact with a Power BI visual or report, then click Stop to inspect every DAX query."}
                    </td>
                  </tr>
                ) : (
                  filtered.map((ev, idx) => (
                    <tr
                      key={`${ev.start_time}-${idx}`}
                      className={idx === effectiveIdx ? "row-selected" : undefined}
                      onClick={() => setSelectedIdx(idx)}
                      style={{ cursor: "pointer" }}
                    >
                      {(() => {
                        const ts = formatTimestamp(ev.start_time, timeMode);
                        return (
                          <td style={{ whiteSpace: "nowrap" }} title={ts.tooltip}>
                            {ts.display}
                          </td>
                        );
                      })()}
                      <td style={{ fontWeight: 600, whiteSpace: "nowrap" }}>{ev.duration_ms} ms</td>
                      <td style={{ whiteSpace: "nowrap" }}>{ev.cpu_ms} ms</td>
                      <td style={{ whiteSpace: "nowrap" }}>{ev.event_subclass || ev.event_class}</td>
                      <td>{ev.user || "—"}</td>
                      <td>{ev.application || "—"}</td>
                      <td>{ev.database_name || "—"}</td>
                      <td
                        style={{
                          maxWidth: 380,
                          overflow: "hidden",
                          textOverflow: "ellipsis",
                          whiteSpace: "nowrap",
                          fontFamily: "var(--font-mono)",
                          fontSize: 11.5,
                        }}
                      >
                        {ev.query_text.replace(/\s+/g, " ").slice(0, 160)}
                      </td>
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </div>

          <div
            style={{
              display: "flex",
              flexDirection: "column",
              border: "1px solid var(--border)",
              borderRadius: 6,
              padding: 10,
              overflow: "hidden",
              background: "var(--bg-surface)",
            }}
          >
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", marginBottom: 6 }}>
              <strong style={{ fontSize: 12 }}>
                {activeEvent
                  ? `Selected Query — ${activeEvent.duration_ms} ms (${activeEvent.application || activeEvent.user || "XMLA"})`
                  : "Selected Query Text"}
              </strong>
              {activeEvent && (
                <div style={{ display: "flex", gap: 6 }}>
                  <button
                    className="btn"
                    style={{ height: 24, fontSize: 11 }}
                    onClick={async () => {
                      try {
                        await navigator.clipboard.writeText(activeEvent.query_text);
                        onToast("Copied selected query to clipboard.");
                      } catch (e) {
                        onToast(`Clipboard copy failed: ${String(e)}`);
                      }
                    }}
                  >
                    <Copy size={11} /> Copy Query
                  </button>
                  <button
                    className="btn btn-primary"
                    style={{ height: 24, fontSize: 11 }}
                    onClick={() => {
                      if (capturingRef.current) {
                        void stopCapture(true);
                      }
                      onOpenInTab(activeEvent.query_text, "Traced_Query.dax");
                      onClose();
                    }}
                  >
                    <ExternalLink size={11} /> Open in New Tab
                  </button>
                </div>
              )}
            </div>
            <pre className="dax-pre" style={{ flex: 1, margin: 0, overflow: "auto" }}>
              {activeEvent ? activeEvent.query_text : "Select a captured query row above to inspect or copy it."}
            </pre>
          </div>
        </div>
      </div>
    </div>
  );
};
