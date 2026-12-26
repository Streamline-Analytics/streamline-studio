import { shortcut } from "../utils/shortcuts";
import React, { useMemo, useState } from "react";
import { Clock, Globe, Play, Plus, Trash2, X } from "lucide-react";
import { QueryHistoryEntry } from "../types";
import {
  formatTimestamp,
  getLocalTimeZoneShort,
  getStoredTimeDisplayMode,
  setStoredTimeDisplayMode,
  TimeDisplayMode,
} from "../utils/dateTime";

interface Props {
  entries: QueryHistoryEntry[];
  onLoadCurrent: (entry: QueryHistoryEntry) => void;
  onOpenNewTab: (entry: QueryHistoryEntry) => void;
  onClear: () => void;
  onClose: () => void;
}

export const HistoryModal: React.FC<Props> = ({
  entries,
  onLoadCurrent,
  onOpenNewTab,
  onClear,
  onClose,
}) => {
  const [filter, setFilter] = useState("");
  const [timeMode, setTimeMode] = useState<TimeDisplayMode>(() => getStoredTimeDisplayMode());
  const localTzShort = getLocalTimeZoneShort();
  const toggleTimeMode = () => {
    const next: TimeDisplayMode = timeMode === "local" ? "utc" : "local";
    setTimeMode(next);
    setStoredTimeDisplayMode(next);
  };

  const filtered = useMemo(() => {
    const q = filter.trim().toLowerCase();
    if (!q) return entries;
    return entries.filter(
      (e) =>
        e.sql.toLowerCase().includes(q) ||
        e.connectionName.toLowerCase().includes(q) ||
        e.database.toLowerCase().includes(q)
    );
  }, [entries, filter]);

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal wide-modal" onClick={(e) => e.stopPropagation()}>
        <div className="settings-header">
          <div>
            <h3 style={{ margin: 0, display: "flex", alignItems: "center", gap: 8 }}>
              <Clock size={16} /> Query History
            </h3>
            <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2 }}>
              Last {entries.length} executed queries ({shortcut("⌘H")})
            </div>
          </div>
          <div style={{ display: "flex", gap: 6, alignItems: "center" }}>
            <input
              className="text-input"
              style={{ width: 220 }}
              placeholder="Search SQL, connection, DB..."
              value={filter}
              onChange={(e) => setFilter(e.target.value)}
              autoFocus
            />
            <button
              className="btn btn-ghost"
              onClick={toggleTimeMode}
              title={`Switch between PC local time (${localTzShort}) and UTC`}
            >
              <Globe size={12} /> {timeMode === "local" ? localTzShort : "UTC"}
            </button>
            {entries.length > 0 && (
              <button className="btn btn-ghost" onClick={onClear} title="Clear all history">
                <Trash2 size={13} /> Clear
              </button>
            )}
            <button className="btn btn-ghost" style={{ padding: "0 6px" }} onClick={onClose}>
              <X size={15} />
            </button>
          </div>
        </div>

        <div className="history-list">
          {filtered.length === 0 ? (
            <div style={{ padding: 24, textAlign: "center", color: "var(--text-muted)" }}>
              {entries.length === 0 ? "No queries executed yet." : "No matching history entries."}
            </div>
          ) : (
            filtered.map((item) => (
              <div key={item.id} className="history-card">
                <div className="history-meta">
                  <span className={`badge badge-${item.engine}`}>
                    {item.engine === "sql_server"
                      ? "SQL"
                      : item.engine === "databricks"
                      ? "DBX"
                      : item.engine === "snowflake"
                      ? "SNOW"
                      : item.engine}
                  </span>
                  <strong>{item.connectionName}</strong>
                  {item.database && <span style={{ color: "var(--text-muted)" }}>· {item.database}</span>}
                  <span style={{ color: item.status === "error" ? "var(--accent-red)" : "var(--accent-green)", fontWeight: 600 }}>
                    {item.status === "error" ? "Error" : `${item.rowCount.toLocaleString()} rows`}
                  </span>
                  <span style={{ color: "var(--text-muted)", fontFamily: "var(--font-mono)" }}>
                    {(item.durationMs / 1000).toFixed(2)}s
                  </span>
                  {(() => {
                    const ts = formatTimestamp(item.timestamp, timeMode);
                    return (
                      <span
                        style={{ marginLeft: "auto", color: "var(--text-muted)", fontSize: 11 }}
                        title={ts.tooltip}
                      >
                        {ts.display}
                      </span>
                    );
                  })()}
                </div>
                <pre className="history-sql">{item.sql}</pre>
                <div className="history-actions">
                  <button
                    className="btn"
                    style={{ height: 24, padding: "0 8px" }}
                    onClick={() => {
                      onLoadCurrent(item);
                      onClose();
                    }}
                  >
                    <Play size={11} /> Load in Current Tab
                  </button>
                  <button
                    className="btn"
                    style={{ height: 24, padding: "0 8px" }}
                    onClick={() => {
                      onOpenNewTab(item);
                      onClose();
                    }}
                  >
                    <Plus size={11} /> Open in New Tab
                  </button>
                </div>
              </div>
            ))
          )}
        </div>
      </div>
    </div>
  );
};
