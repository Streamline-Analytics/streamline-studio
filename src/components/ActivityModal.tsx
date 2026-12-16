import React, { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Activity, RefreshCw, Skull, X } from "lucide-react";
import { ActiveSessionItem, ConnectionProfile } from "../types";

interface Props {
  profile: ConnectionProfile;
  database: string;
  onClose: () => void;
  onToast: (msg: string) => void;
}

export const ActivityModal: React.FC<Props> = ({ profile, database, onClose, onToast }) => {
  const [sessions, setSessions] = useState<ActiveSessionItem[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [autoRefresh, setAutoRefresh] = useState(false);
  const [onlyActive, setOnlyActive] = useState(false);

  const load = useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const items = await invoke<ActiveSessionItem[]>("list_activity", {
        profile,
        database: database || profile.database || null,
      });
      setSessions(items);
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  }, [profile, database]);

  useEffect(() => {
    void load();
  }, [load]);

  useEffect(() => {
    if (!autoRefresh) return;
    const t = setInterval(() => void load(), 5000);
    return () => clearInterval(t);
  }, [autoRefresh, load]);

  const isMssql = profile.engine === "sql_server" || profile.engine === "fabric";

  const handleKill = async (id: string) => {
    const verb = isMssql ? `Terminate session SPID ${id}` : `Cancel query ${id}`;
    if (!window.confirm(`${verb} on ${profile.name}?`)) return;
    try {
      const msg = await invoke<string>("kill_session", { profile, sessionId: id });
      onToast(msg);
      await load();
    } catch (e) {
      onToast(`Cancel failed: ${e}`);
    }
  };

  const canTerminateRow = (s: ActiveSessionItem): boolean => {
    if (isMssql) return Number(s.session_id) >= 50;
    const st = s.status.toUpperCase();
    return st === "RUNNING" || st === "QUEUED" || st === "PENDING" || st === "RESUMING_WAREHOUSE";
  };

  const visible = onlyActive
    ? sessions.filter((s) => {
        const st = s.status.toLowerCase();
        return st !== "sleeping" && st !== "succeeded" && st !== "finished" && st !== "success" && st !== "failed" && st !== "cancelled" && st !== "canceled";
      })
    : sessions;

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal wide-modal" onClick={(e) => e.stopPropagation()}>
        <div className="settings-header">
          <div>
            <h3 style={{ margin: 0, display: "flex", alignItems: "center", gap: 8 }}>
              <Activity size={16} /> Activity Monitor — {profile.name}
            </h3>
            <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2 }}>
              Live sessions, running queries, waits, and blocking locks
            </div>
          </div>
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <label style={{ display: "flex", alignItems: "center", gap: 5, fontSize: 12, cursor: "pointer" }}>
              <input
                type="checkbox"
                checked={onlyActive}
                onChange={(e) => setOnlyActive(e.target.checked)}
              />
              Active only
            </label>
            <label style={{ display: "flex", alignItems: "center", gap: 5, fontSize: 12, cursor: "pointer" }}>
              <input
                type="checkbox"
                checked={autoRefresh}
                onChange={(e) => setAutoRefresh(e.target.checked)}
              />
              Auto (5s)
            </label>
            <button className="btn" onClick={() => void load()} disabled={loading}>
              <RefreshCw size={12} /> {loading ? "Loading..." : "Refresh"}
            </button>
            <button className="btn btn-ghost" style={{ padding: "0 6px" }} onClick={onClose}>
              <X size={15} />
            </button>
          </div>
        </div>

        {error ? (
          <div
            style={{
              padding: 14,
              borderRadius: 8,
              background: "rgba(248, 113, 113, 0.1)",
              border: "1px solid rgba(248, 113, 113, 0.35)",
              color: "var(--accent-red)",
              fontSize: 12,
              fontFamily: "var(--font-mono)",
            }}
          >
            {error}
          </div>
        ) : (
          <div className="grid-wrap" style={{ maxHeight: "58vh", border: "1px solid var(--border)", borderRadius: 8 }}>
            <table className="data-grid">
              <thead>
                <tr>
                  <th>{isMssql ? "SPID" : "Query ID"}</th>
                  <th>Status</th>
                  <th>{profile.engine === "athena" ? "Workgroup" : "User / Login"}</th>
                  <th>{profile.engine === "databricks" ? "Warehouse" : "Database"}</th>
                  <th>Type / Cmd</th>
                  <th>{isMssql ? "Wait" : "Stats"}</th>
                  {isMssql && <th>Blocked By</th>}
                  <th>{isMssql ? "CPU (ms)" : "Engine (ms)"}</th>
                  <th>Elapsed (ms)</th>
                  <th>SQL Text</th>
                  <th>Action</th>
                </tr>
              </thead>
              <tbody>
                {visible.length === 0 ? (
                  <tr>
                    <td colSpan={isMssql ? 11 : 10} style={{ textAlign: "center", padding: 16, color: "var(--text-muted)" }}>
                      {loading ? "Querying live activity..." : "No matching sessions or queries."}
                    </td>
                  </tr>
                ) : (
                  visible.map((s, idx) => (
                    <tr key={`${s.session_id}-${idx}`}>
                      <td style={{ fontWeight: 700, maxWidth: 160 }} title={s.session_id}>{s.session_id}</td>
                      <td>
                        <span
                          style={{
                            color:
                              ["running", "succeeded", "finished", "success"].includes(s.status.toLowerCase())
                                ? "var(--accent-green)"
                                : ["suspended", "queued", "pending"].includes(s.status.toLowerCase())
                                ? "var(--accent-warn)"
                                : ["failed", "cancelled", "canceled"].includes(s.status.toLowerCase())
                                ? "var(--accent-red)"
                                : "var(--text-secondary)",
                            fontWeight: 600,
                          }}
                        >
                          {s.status}
                        </span>
                      </td>
                      <td>{s.login_name}</td>
                      <td>{s.database_name}</td>
                      <td>{s.command}</td>
                      <td>{s.wait_type}</td>
                      {isMssql && (
                        <td style={{ color: s.blocking_session_id ? "var(--accent-red)" : undefined, fontWeight: s.blocking_session_id ? 700 : undefined }}>
                          {s.blocking_session_id || "-"}
                        </td>
                      )}
                      <td>{s.cpu_ms.toLocaleString()}</td>
                      <td>{s.elapsed_ms.toLocaleString()}</td>
                      <td title={s.sql_text} style={{ maxWidth: 280 }}>
                        {s.sql_text || <span className="null-pill">idle</span>}
                      </td>
                      <td>
                        {canTerminateRow(s) ? (
                          <button
                            className="mini-btn"
                            style={{ color: "var(--accent-red)", borderColor: "rgba(248,113,113,0.4)" }}
                            title={isMssql ? `KILL ${s.session_id}` : `Cancel ${s.session_id}`}
                            onClick={() => void handleKill(s.session_id)}
                          >
                            <Skull size={11} /> {isMssql ? "Kill" : "Cancel"}
                          </button>
                        ) : (
                          <span style={{ color: "var(--text-muted)" }}>—</span>
                        )}
                      </td>
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </div>
  );
};
