import React, { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Layers, Plus, Trash2, Play, X } from "lucide-react";
import { ConnectionProfile, QueryResultPayload } from "../types";

interface SourceRow {
  id: string;
  alias: string;
  connId: string;
  database: string;
  sql: string;
  maxRows: number;
}

interface Props {
  connections: ConnectionProfile[];
  onResult: (title: string, sql: string, payload: QueryResultPayload) => void;
  onClose: () => void;
}

export const FederationModal: React.FC<Props> = ({ connections, onResult, onClose }) => {
  const c0 = connections[0];
  const c1 = connections[1] || connections[0];
  const [sources, setSources] = useState<SourceRow[]>([
    {
      id: "s1",
      alias: "src_a",
      connId: c0?.id || "",
      database: c0?.database || "",
      sql: "SELECT 1 AS id, 'Alpha' AS label",
      maxRows: 10000,
    },
    {
      id: "s2",
      alias: "src_b",
      connId: c1?.id || "",
      database: c1?.database || "",
      sql: "SELECT 1 AS id, 250.0 AS amount",
      maxRows: 10000,
    },
  ]);
  const [fedSql, setFedSql] = useState(
    "SELECT a.*, b.amount\nFROM src_a a\nLEFT JOIN src_b b ON a.id = b.id\nLIMIT 500;"
  );
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const updateSrc = (id: string, patch: Partial<SourceRow>) => {
    setSources((prev) => prev.map((s) => (s.id === id ? { ...s, ...patch } : s)));
  };

  const addSource = () => {
    const idx = sources.length + 1;
    setSources((prev) => [
      ...prev,
      {
        id: `s-${Date.now()}`,
        alias: `src_${idx}`,
        connId: connections[0]?.id || "",
        database: connections[0]?.database || "",
        sql: "SELECT 1 AS id",
        maxRows: 10000,
      },
    ]);
  };

  const runFederation = async () => {
    setBusy(true);
    setError(null);
    try {
      const resolved = sources.map((s) => {
        const profile = connections.find((c) => c.id === s.connId);
        if (!profile) throw new Error(`Select a connection for source '${s.alias}'`);
        return {
          alias: s.alias.trim(),
          profile,
          database: s.database.trim(),
          sql: s.sql,
          max_rows: s.maxRows,
        };
      });
      const payload = await invoke<QueryResultPayload>("run_federated_query", {
        req: {
          sources: resolved,
          federated_sql: fedSql,
          max_rows: 25000,
        },
      });
      onResult("Federated_DuckDB.sql", fedSql, payload);
      onClose();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal wide-modal" onClick={(e) => e.stopPropagation()}>
        <div className="settings-header" style={{ marginBottom: 12 }}>
          <div>
            <h3 style={{ margin: 0, display: "flex", alignItems: "center", gap: 8 }}>
              <Layers size={16} color="var(--accent-duckdb)" /> Cross-Engine Federation (Embedded DuckDB)
            </h3>
            <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2 }}>
              Pull queries from any of your 12 engines and JOIN them locally inside embedded DuckDB in milliseconds
            </div>
          </div>
          <button className="btn btn-ghost" style={{ padding: "0 6px" }} onClick={onClose}>
            <X size={15} />
          </button>
        </div>

        <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          {sources.map((s) => (
            <div key={s.id} className="diff-side-box">
              <div style={{ display: "flex", alignItems: "center", gap: 8, marginBottom: 8 }}>
                <input
                  className="text-input"
                  style={{ width: 130, fontFamily: "var(--font-mono)" }}
                  value={s.alias}
                  onChange={(e) => updateSrc(s.id, { alias: e.target.value })}
                  placeholder="alias"
                  title="Virtual DuckDB table name"
                />
                <select
                  className="select-input"
                  style={{ flex: 1 }}
                  value={s.connId}
                  onChange={(e) => {
                    const c = connections.find((x) => x.id === e.target.value);
                    updateSrc(s.id, { connId: e.target.value, database: c?.database || "" });
                  }}
                >
                  {connections.map((c) => (
                    <option key={c.id} value={c.id}>[{c.engine.toUpperCase()}] {c.name}</option>
                  ))}
                </select>
                <input
                  className="text-input"
                  style={{ width: 150 }}
                  value={s.database}
                  onChange={(e) => updateSrc(s.id, { database: e.target.value })}
                  placeholder="Database"
                />
                {sources.length > 1 && (
                  <button
                    className="btn btn-ghost"
                    style={{ padding: "0 6px" }}
                    onClick={() => setSources((prev) => prev.filter((x) => x.id !== s.id))}
                  >
                    <Trash2 size={13} />
                  </button>
                )}
              </div>
              <textarea
                className="ai-textarea"
                rows={2}
                style={{ fontFamily: "var(--font-mono)", fontSize: 11 }}
                value={s.sql}
                onChange={(e) => updateSrc(s.id, { sql: e.target.value })}
              />
            </div>
          ))}

          <div>
            <button className="btn" style={{ height: 26 }} onClick={addSource}>
              <Plus size={12} /> Add Source Table / Query
            </button>
          </div>

          <div className="form-field full">
            <label>DuckDB Federated SQL (references aliases above: {sources.map((s) => s.alias).join(", ")})</label>
            <textarea
              className="ai-textarea"
              rows={5}
              style={{ fontFamily: "var(--font-mono)", fontSize: 12 }}
              value={fedSql}
              onChange={(e) => setFedSql(e.target.value)}
            />
          </div>
        </div>

        {error && <div className="msg-error" style={{ marginTop: 10, fontSize: 12 }}>{error}</div>}

        <div className="modal-footer">
          <button className="btn btn-ghost" onClick={onClose}>Close</button>
          <button className="btn btn-primary" onClick={() => void runFederation()} disabled={busy}>
            <Play size={12} fill="currentColor" /> {busy ? "Running Federation..." : "Execute Cross-Engine Join"}
          </button>
        </div>
      </div>
    </div>
  );
};
