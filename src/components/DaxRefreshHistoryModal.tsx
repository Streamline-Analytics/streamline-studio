import React, { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { AlertCircle, CheckCircle2, Clock, Globe, History, Play, RefreshCw, X } from "lucide-react";
import { ConnectionProfile, RefreshHistoryEntry } from "../types";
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
  onClose: () => void;
  onToast: (msg: string) => void;
}

function fmtDuration(secs: number | null): string {
  if (secs == null) return "—";
  if (secs < 60) return `${secs}s`;
  const m = Math.floor(secs / 60);
  const s = secs % 60;
  return `${m}m ${s}s`;
}

export const DaxRefreshHistoryModal: React.FC<Props> = ({
  profile,
  database,
  onClose,
  onToast,
}) => {
  const [entries, setEntries] = useState<RefreshHistoryEntry[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [expandedIdx, setExpandedIdx] = useState<number | null>(null);
  const [confirmTrigger, setConfirmTrigger] = useState(false);
  const [triggering, setTriggering] = useState(false);
  const [timeMode, setTimeMode] = useState<TimeDisplayMode>(() => getStoredTimeDisplayMode());
  const localTzShort = getLocalTimeZoneShort();
  const toggleTimeMode = () => {
    const next: TimeDisplayMode = timeMode === "local" ? "utc" : "local";
    setTimeMode(next);
    setStoredTimeDisplayMode(next);
  };
  const mountedRef = useRef(true);
  const reqSeqRef = useRef(0);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        if (e.defaultPrevented) return;
        e.preventDefault();
        if (confirmTrigger) {
          setConfirmTrigger(false);
        } else {
          onClose();
        }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose, confirmTrigger]);

  const loadHistory = async () => {
    const seq = ++reqSeqRef.current;
    setLoading(true);
    setError(null);
    setEntries([]);
    setExpandedIdx(null);
    setConfirmTrigger(false);
    try {
      const list = await invoke<RefreshHistoryEntry[]>("dax_refresh_history", {
        profile,
        database: database || profile.database,
        top: 20,
      });
      if (!mountedRef.current || seq !== reqSeqRef.current) return;
      setEntries(list);
    } catch (e) {
      if (!mountedRef.current || seq !== reqSeqRef.current) return;
      setError(String(e));
    } finally {
      if (mountedRef.current && seq === reqSeqRef.current) setLoading(false);
    }
  };

  useEffect(() => {
    void loadHistory();
  }, [profile.id, profile.tenant_id, profile.username, profile.warehouse, profile.catalog, profile.database, database]);

  const triggerRefresh = async () => {
    setTriggering(true);
    try {
      const msg = await invoke<string>("dax_refresh", {
        profile,
        database: database || profile.database,
        refreshType: "automatic",
        tables: [],
        confirmWrite: true,
      });
      if (!mountedRef.current) return;
      onToast(msg);
      setConfirmTrigger(false);
      await loadHistory();
    } catch (e) {
      if (!mountedRef.current) return;
      onToast(`Refresh failed: ${String(e)}`);
    } finally {
      if (mountedRef.current) setTriggering(false);
    }
  };

  const statusColor = (status: string) => {
    const s = status.toLowerCase();
    if (s === "completed") return "var(--accent-green)";
    if (s === "failed") return "var(--accent-red)";
    if (s === "unknown") return "var(--accent-warn)";
    return "var(--text-secondary)";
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
        role="dialog"
        aria-modal="true"
        aria-label="Semantic Model Refresh History"
        style={{ width: "min(980px, 92vw)", maxHeight: "min(740px, 88vh)", padding: 0, display: "flex", flexDirection: "column" }}
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="modal-header" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12, flexShrink: 0, padding: "14px 18px", borderBottom: "1px solid var(--border)" }}>
          <div style={{ display: "flex", alignItems: "center", gap: 8, minWidth: 0, whiteSpace: "nowrap" }}>
            <History size={16} style={{ color: "var(--accent-sql)" }} />
            <span style={{ fontWeight: 700, fontSize: 13.5 }}>Semantic Model Refresh History</span>
            <span className="badge badge-power_bi" title={database || profile.database || profile.name}
              style={{ minWidth: 0, display: "block", overflow: "hidden", textOverflow: "ellipsis" }}>
              {database || profile.database || profile.name}
            </span>
          </div>
          <div style={{ display: "flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
            <button
              className="btn"
              onClick={toggleTimeMode}
              title={`Switch between PC local time (${localTzShort}) and UTC`}
            >
              <Globe size={12} /> {timeMode === "local" ? `Local (${localTzShort})` : "UTC"}
            </button>
            <button className="btn" onClick={() => void loadHistory()} disabled={loading || triggering}>
              <RefreshCw size={12} className={loading ? "spin" : ""} /> Reload
            </button>
            <button
              className="btn btn-primary"
              disabled={triggering || loading || Boolean(error) || confirmTrigger}
              onClick={() => setConfirmTrigger(true)}
            >
              <Play size={12} /> Trigger Refresh
            </button>
            <button className="btn btn-ghost" onClick={onClose} style={{ padding: "0 6px" }} aria-label="Close">
              <X size={15} />
            </button>
          </div>
        </div>

        <div className="modal-body" aria-busy={loading} style={{ minHeight: 0, overflow: "auto", padding: "14px 18px", display: "flex", flexDirection: "column", gap: 12 }}>
          {confirmTrigger && (
            <div
              style={{
                padding: "10px 14px",
                borderRadius: 8,
                border: "1px solid var(--accent-warn)",
                background: "color-mix(in srgb, var(--accent-warn) 10%, transparent)",
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 12,
                fontSize: 12.5,
              }}
            >
              <span>
                Trigger an <strong>automatic</strong> dataset refresh on{" "}
                <strong>{database || profile.database}</strong>? This consumes capacity resources.
              </span>
              <div style={{ display: "flex", gap: 6 }}>
                <button className="btn" onClick={() => setConfirmTrigger(false)} disabled={triggering}>
                  Cancel
                </button>
                <button className="btn btn-primary" onClick={() => void triggerRefresh()} disabled={triggering}>
                  {triggering ? "Starting..." : "Confirm Refresh"}
                </button>
              </div>
            </div>
          )}

          {loading ? (
            <div style={{ padding: 32, textAlign: "center", color: "var(--text-secondary)" }}>
              Loading last 20 refreshes from Power BI REST API...
            </div>
          ) : error ? (
            <div role="alert" style={{ padding: "12px 14px", borderRadius: 8, background: "color-mix(in srgb, var(--accent-red) 8%, transparent)", border: "1px solid var(--accent-red)", color: "var(--text-primary)", fontSize: 12.5, lineHeight: 1.55, overflowWrap: "anywhere" }}>
              <div style={{ display: "flex", alignItems: "center", gap: 6, marginBottom: 4 }}>
                <AlertCircle size={15} color="var(--accent-red)" />
                <strong>Refresh history unavailable</strong>
              </div>
              {error}
            </div>
          ) : entries.length === 0 ? (
            <div style={{ padding: 32, textAlign: "center", color: "var(--text-secondary)" }}>
              No refresh history entries returned for this semantic model.
            </div>
          ) : (
            <div style={{ border: "1px solid var(--border)", borderRadius: 8, overflowX: "auto", flexShrink: 0 }}>
              <table className="data-grid data-grid-wrap-cells" style={{ width: "100%", borderCollapse: "collapse", fontSize: 12 }}>
                <thead>
                  <tr style={{ background: "var(--bg-elevated)" }}>
                    <th style={{ textAlign: "left", padding: "8px 10px", borderBottom: "1px solid var(--border)", whiteSpace: "nowrap" }}>Status</th>
                    <th style={{ textAlign: "left", padding: "8px 10px", borderBottom: "1px solid var(--border)", whiteSpace: "nowrap" }}>Type</th>
                    <th style={{ textAlign: "left", padding: "8px 10px", borderBottom: "1px solid var(--border)", whiteSpace: "nowrap" }}>
                      Start Time ({timeMode === "local" ? localTzShort : "UTC"})
                    </th>
                    <th style={{ textAlign: "right", padding: "8px 10px", borderBottom: "1px solid var(--border)", whiteSpace: "nowrap" }}>Duration</th>
                    <th style={{ textAlign: "left", padding: "8px 10px", borderBottom: "1px solid var(--border)", whiteSpace: "nowrap" }}>Request ID / Error</th>
                  </tr>
                </thead>
                <tbody>
                  {entries.map((item, idx) => {
                    const color = statusColor(item.status);
                    const hasDetail = Boolean(item.service_exception_json);
                    const expanded = expandedIdx === idx;
                    return (
                      <React.Fragment key={`${item.request_id}-${idx}`}>
                        <tr
                          style={{
                            borderBottom: "1px solid var(--grid-border)",
                            cursor: hasDetail ? "pointer" : "default",
                          }}
                          onClick={() => hasDetail && setExpandedIdx(expanded ? null : idx)}
                        >
                          <td style={{ padding: "8px 10px", whiteSpace: "nowrap", wordBreak: "normal" }}>
                            <span
                              style={{
                                display: "inline-flex",
                                alignItems: "center",
                                gap: 4,
                                padding: "2px 8px",
                                borderRadius: 999,
                                fontSize: 11,
                                fontWeight: 700,
                                whiteSpace: "nowrap",
                                wordBreak: "normal",
                                color,
                                border: `1px solid ${color}`,
                              }}
                            >
                              {item.status === "Completed" ? (
                                <CheckCircle2 size={11} />
                              ) : item.status === "Failed" ? (
                                <AlertCircle size={11} />
                              ) : (
                                <Clock size={11} />
                              )}
                              {item.status === "Unknown" ? "In Progress" : item.status}
                            </span>
                          </td>
                          <td style={{ padding: "8px 10px", color: "var(--text-secondary)", whiteSpace: "nowrap", wordBreak: "normal" }}>
                            {item.refresh_type}
                          </td>
                          {(() => {
                            const ts = formatTimestamp(item.start_time, timeMode);
                            return (
                              <td
                                style={{ padding: "8px 10px", fontFamily: "var(--font-mono)", fontSize: 11.5, whiteSpace: "nowrap", wordBreak: "normal" }}
                                title={ts.tooltip}
                              >
                                {ts.display}
                              </td>
                            );
                          })()}
                          <td style={{ padding: "8px 10px", textAlign: "right", fontFamily: "var(--font-mono)", whiteSpace: "nowrap", wordBreak: "normal" }}>
                            {fmtDuration(item.duration_secs)}
                          </td>
                          <td style={{ padding: "8px 10px" }}>
                            {item.error_message ? (
                              <span style={{ color: "var(--accent-red)" }}>
                                {item.error_message}
                                {hasDetail ? (expanded ? " (hide)" : " (click for JSON)") : ""}
                              </span>
                            ) : (
                              <span style={{ fontFamily: "var(--font-mono)", fontSize: 11, color: "var(--text-muted)" }}>
                                {item.request_id || item.id || "—"}
                              </span>
                            )}
                          </td>
                        </tr>
                        {expanded && item.service_exception_json && (
                          <tr>
                            <td colSpan={5} style={{ padding: 10, background: "var(--bg-elevated)", borderBottom: "1px solid var(--border)" }}>
                              <pre
                                style={{
                                  margin: 0,
                                  fontFamily: "var(--font-mono)",
                                  fontSize: 11,
                                  whiteSpace: "pre-wrap",
                                  color: "var(--accent-red)",
                                  maxHeight: 200,
                                  overflow: "auto",
                                }}
                              >
                                {item.service_exception_json}
                              </pre>
                            </td>
                          </tr>
                        )}
                      </React.Fragment>
                    );
                  })}
                </tbody>
              </table>
            </div>
          )}
        </div>
      </div>
    </div>
  );
};
