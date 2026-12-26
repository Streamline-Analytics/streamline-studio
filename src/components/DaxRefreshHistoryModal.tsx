import React, { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { AlertCircle, CheckCircle2, Clock, Globe, History, Play, RefreshCw, X } from "lucide-react";
import { ConnectionProfile, RefreshHistoryEntry } from "../types";
import {
  initialHistory, isRefreshing, refreshFailure, refreshKey, RefreshSession, type RefreshReceipt,
} from "../../vscode-extension/src/refreshHistory";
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
}) => {
  const [history, setHistory] = useState(initialHistory);
  const session = useRef<RefreshSession | null>(null);
  const { entries, loading, sending, error, notice, requestId, checking, canTrigger } = history;
  const selected = (item: RefreshHistoryEntry) =>
    !!requestId && item.request_id.toLowerCase() === requestId.toLowerCase();
  const failed = entries.some(item => selected(item) && item.status === "Failed");
  const [expandedId, setExpandedId] = useState<string | null>(null);
  const [confirmTrigger, setConfirmTrigger] = useState(false);
  const [timeMode, setTimeMode] = useState<TimeDisplayMode>(() => getStoredTimeDisplayMode());
  const localTzShort = getLocalTimeZoneShort();
  const toggleTimeMode = () => {
    const next: TimeDisplayMode = timeMode === "local" ? "utc" : "local";
    setTimeMode(next);
    setStoredTimeDisplayMode(next);
  };
  useEffect(() => {
    const model = database || profile.database;
    const target = { profile, database: model };
    const monitor = new RefreshSession(
      refreshKey(profile, model),
      () => invoke<RefreshHistoryEntry[]>("dax_refresh_history", { ...target, top: 20 }),
      () => invoke<RefreshReceipt>("dax_refresh", {
        ...target, refreshType: "standard", tables: [], confirmWrite: true,
      }),
      setHistory,
    );
    session.current = monitor;
    setConfirmTrigger(false);
    setExpandedId(null);
    void monitor.reload();
    return () => {
      monitor.dispose();
      session.current = null;
    };
  }, [profile, database]);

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

  const reload = () => {
    setConfirmTrigger(false);
    setExpandedId(null);
    void session.current?.reload();
  };

  const confirmRefresh = () => {
    if (!confirmTrigger || !canTrigger) return;
    setConfirmTrigger(false);
    setExpandedId(null);
    void session.current?.confirm();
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
            <button className="btn" onClick={reload} disabled={loading || sending} title="Check history without requesting a refresh">
              <RefreshCw size={12} className={loading ? "spin" : ""} /> Reload
            </button>
            <button
              className="btn btn-primary"
              disabled={!canTrigger || confirmTrigger}
              title={canTrigger ? "Request a standard Power BI refresh" : "Check the current refresh status before submitting another request"}
              onClick={() => setConfirmTrigger(true)}
            >
              <Play size={12} /> {sending ? "Requesting…" : "Trigger Refresh"}
            </button>
            <button className="btn btn-ghost" onClick={onClose} style={{ padding: "0 6px" }} aria-label="Close">
              <X size={15} />
            </button>
          </div>
        </div>

        <div className="modal-body" aria-busy={loading || sending} style={{ minHeight: 0, overflow: "auto", padding: "14px 18px", display: "flex", flexDirection: "column", gap: 12 }}>
          {notice && (
            <div role="status" className={failed ? "refresh-status refresh-failed" : "refresh-status"}>
              <span>{notice} {checking && "History updates automatically."}</span>
              {requestId && <code>Request ID {requestId}</code>}
            </div>
          )}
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
              <span style={{ overflowWrap: "anywhere" }}>
                Request an on-demand refresh of <strong>{database || profile.database}</strong> on{" "}
                <strong>{profile.name}</strong>? This uses Power BI capacity.
              </span>
              <div style={{ display: "flex", gap: 6, flexShrink: 0 }}>
                <button className="btn" onClick={() => setConfirmTrigger(false)}>
                  Cancel
                </button>
                <button className="btn btn-primary" onClick={confirmRefresh} disabled={!canTrigger}>
                  Confirm Refresh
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
                <strong>{history.submissionError ? "Refresh request unconfirmed" : "Refresh history unavailable"}</strong>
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
                    const failure = refreshFailure(item);
                    const hasDetail = Boolean(failure?.details || failure?.hint);
                    const rowId = item.request_id || item.id || item.start_time || String(idx);
                    const expanded = expandedId === rowId;
                    return (
                      <React.Fragment key={`${item.request_id}-${idx}`}>
                        <tr
                          style={{
                            borderBottom: "1px solid var(--grid-border)",
                            background: selected(item) ? `color-mix(in srgb, ${color} 9%, transparent)` : undefined,
                            cursor: hasDetail ? "pointer" : "default",
                          }}
                          onClick={() => hasDetail && setExpandedId(expanded ? null : rowId)}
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
                              {isRefreshing(item) ? "In Progress" : item.status}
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
                            {failure ? (
                              <div className="refresh-failure">
                                <span>{failure.summary}</span>
                                {hasDetail && (
                                  <button type="button" aria-expanded={expanded} aria-controls={expanded ? `refresh-detail-${idx}` : undefined}>
                                    {expanded ? "Hide details" : "Details"}
                                  </button>
                                )}
                              </div>
                            ) : (
                              <span style={{ fontFamily: "var(--font-mono)", fontSize: 11, color: "var(--text-muted)" }}>
                                {item.request_id || item.id || "—"}
                              </span>
                            )}
                          </td>
                        </tr>
                        {expanded && failure && hasDetail && (
                          <tr id={`refresh-detail-${idx}`}>
                            <td colSpan={5} style={{ padding: 10, background: "var(--bg-elevated)", borderBottom: "1px solid var(--border)" }}>
                              {failure.hint && <div className="refresh-hint">{failure.hint}</div>}
                              <pre className="refresh-detail">{failure.details}</pre>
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
