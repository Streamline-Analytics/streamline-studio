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

  const handleKill = async (spid: string) => {
    if (!window.confirm(`Terminate session SPID ${spid} on ${profile.name}?`)) return;
    try {
      const msg = await invoke<string>("kill_session", { profile, sessionId: spid });
      onToast(msg);
      await load();
    } catch (e) {
      onToast(`Kill failed: ${e}`);
    }
  };

  const canKill = profile.engine === "sql_server" || profile.engine === "fabric";
  const visible = onlyActive
    ? sessions.filter((s) => s.status.toLowerCase() !== "sleeping" || s.sql_text.length > 0)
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
                  <th>ID / SPID</th>
                  <th>Status</th>
                  <th>Login</th>
                  <th>Database</th>
                  <th>Command</th>
                  <th>Wait</th>
                  <th>Blocked By</th>
                  <th>CPU (ms)</th>
                  <th>Elapsed (ms)</th>
                  <th>SQL Text</th>
                  {canKill && <th>Action</th>}
                </tr>
              </thead>
              <tbody>
                {visible.length === 0 ? (
                  <tr>
                    <td colSpan={canKill ? 11 : 10} style={{ textAlign: "center", padding: 16, color: "var(--text-muted)" }}>
                      {loading ? "Querying live sessions..." : "No active sessions returned."}
                    </td>
                  </tr>
                ) : (
                  visible.map((s, idx) => (
                    <tr key={`${s.session_id}-${idx}`}>
                      <td style={{ fontWeight: 700 }}>{s.session_id}</td>
                      <td>
                        <span
                          style={{
                            color:
                              s.status.toLowerCase() === "running" || s.status.toLowerCase() === "success"
                                ? "var(--accent-green)"
                                : s.status.toLowerCase() === "suspended"
                                ? "var(--accent-warn)"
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
                      <td style={{ color: s.blocking_session_id ? "var(--accent-red)" : undefined, fontWeight: s.blocking_session_id ? 700 : undefined }}>
                        {s.blocking_session_id || "-"}
                      </td>
                      <td>{s.cpu_ms.toLocaleString()}</td>
                      <td>{s.elapsed_ms.toLocaleString()}</td>
                      <td title={s.sql_text} style={{ maxWidth: 280 }}>
                        {s.sql_text || <span className="null-pill">idle</span>}
                      </td>
                      {canKill && (
                        <td>
                          {Number(s.session_id) >= 50 && (
                            <button
                              className="mini-btn"
                              style={{ color: "var(--accent-red)", borderColor: "rgba(248,113,113,0.4)" }}
                              title={`KILL ${s.session_id}`}
                              onClick={() => void handleKill(s.session_id)}
                            >
                              <Skull size={11} /> Kill
                            </button>
                          )}
                        </td>
                      )}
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
