import React, { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { GitCompare, Play, FileCode2, X } from "lucide-react";
import { ConnectionProfile, DiffReport } from "../types";

interface Props {
  connections: ConnectionProfile[];
  defaultConnId?: string | null;
  defaultDb?: string;
  onOpenSql: (title: string, sql: string) => void;
  onClose: () => void;
}

export const DiffModal: React.FC<Props> = ({
  connections,
  defaultConnId,
  defaultDb = "",
  onOpenSql,
  onClose,
}) => {
  const firstId = defaultConnId || connections[0]?.id || "";
  const [srcConnId, setSrcConnId] = useState(firstId);
  const [srcDb, setSrcDb] = useState(defaultDb || connections[0]?.database || "");
  const [srcSchema, setSrcSchema] = useState("dbo");
  const [srcTable, setSrcTable] = useState("");

  const [tgtConnId, setTgtConnId] = useState(firstId);
  const [tgtDb, setTgtDb] = useState(defaultDb || connections[0]?.database || "");
  const [tgtSchema, setTgtSchema] = useState("dbo");
  const [tgtTable, setTgtTable] = useState("");

  const [keyCols, setKeyCols] = useState("");
  const [sampleLimit, setSampleLimit] = useState(2000);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [report, setReport] = useState<DiffReport | null>(null);

  const runDiff = async () => {
    const srcProfile = connections.find((c) => c.id === srcConnId);
    const tgtProfile = connections.find((c) => c.id === tgtConnId);
    if (!srcProfile || !tgtProfile) {
      setError("Select both Source and Target connections.");
      return;
    }
    if (!srcTable.trim() || !tgtTable.trim()) {
      setError("Enter both Source and Target table/view names.");
      return;
    }
    setBusy(true);
    setError(null);
    setReport(null);
    try {
      const res = await invoke<DiffReport>("compare_tables", {
        req: {
          source: {
            profile: srcProfile,
            database: srcDb.trim(),
            schema: srcSchema.trim() || "dbo",
            table: srcTable.trim(),
          },
          target: {
            profile: tgtProfile,
            database: tgtDb.trim(),
            schema: tgtSchema.trim() || "dbo",
            table: tgtTable.trim(),
          },
          key_columns: keyCols
            .split(",")
            .map((s) => s.trim())
            .filter(Boolean),
          sample_limit: sampleLimit,
        },
      });
      setReport(res);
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
              <GitCompare size={16} color="var(--accent-fabric)" /> Cross-Engine Schema &amp; Data Diff
            </h3>
            <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2 }}>
              Compare any two tables or views across environments or clouds (e.g. Fabric vs Athena, Bronze vs Silver, Postgres vs DuckDB)
            </div>
          </div>
          <button className="btn btn-ghost" style={{ padding: "0 6px" }} onClick={onClose}>
            <X size={15} />
          </button>
        </div>

        <div className="diff-sides">
          <div className="diff-side-box">
            <div className="settings-section-title" style={{ marginBottom: 6 }}>Source</div>
            <div className="form-grid">
              <div className="form-field full">
                <label>Connection</label>
                <select className="select-input" value={srcConnId} onChange={(e) => {
                  const id = e.target.value;
                  setSrcConnId(id);
                  const c = connections.find((x) => x.id === id);
                  if (c) setSrcDb(c.database || "");
                }}>
                  {connections.map((c) => (
                    <option key={c.id} value={c.id}>[{c.engine.toUpperCase()}] {c.name}</option>
                  ))}
                </select>
              </div>
              <div className="form-field">
                <label>Database / Dataset</label>
                <input className="text-input" value={srcDb} onChange={(e) => setSrcDb(e.target.value)} />
              </div>
              <div className="form-field">
                <label>Schema</label>
                <input className="text-input" value={srcSchema} onChange={(e) => setSrcSchema(e.target.value)} placeholder="dbo / public / main" />
              </div>
              <div className="form-field full">
                <label>Table / View Name</label>
                <input className="text-input" value={srcTable} onChange={(e) => setSrcTable(e.target.value)} placeholder="fact_orders" />
              </div>
            </div>
          </div>

          <div className="diff-side-box">
            <div className="settings-section-title" style={{ marginBottom: 6 }}>Target</div>
            <div className="form-grid">
              <div className="form-field full">
                <label>Connection</label>
                <select className="select-input" value={tgtConnId} onChange={(e) => {
                  const id = e.target.value;
                  setTgtConnId(id);
                  const c = connections.find((x) => x.id === id);
                  if (c) setTgtDb(c.database || "");
                }}>
                  {connections.map((c) => (
                    <option key={c.id} value={c.id}>[{c.engine.toUpperCase()}] {c.name}</option>
                  ))}
                </select>
              </div>
              <div className="form-field">
                <label>Database / Dataset</label>
                <input className="text-input" value={tgtDb} onChange={(e) => setTgtDb(e.target.value)} />
              </div>
              <div className="form-field">
                <label>Schema</label>
                <input className="text-input" value={tgtSchema} onChange={(e) => setTgtSchema(e.target.value)} placeholder="dbo / public / main" />
              </div>
              <div className="form-field full">
                <label>Table / View Name</label>
                <input className="text-input" value={tgtTable} onChange={(e) => setTgtTable(e.target.value)} placeholder="fact_orders" />
              </div>
            </div>
          </div>
        </div>

        <div className="form-grid" style={{ marginTop: 10 }}>
          <div className="form-field">
            <label>Key Column(s) for Row Diff (comma-separated, auto-detects PK if blank)</label>
            <input className="text-input" placeholder="e.g. id or customer_id, order_date" value={keyCols} onChange={(e) => setKeyCols(e.target.value)} />
          </div>
          <div className="form-field">
            <label>Sample Row Limit</label>
            <select className="select-input" value={sampleLimit} onChange={(e) => setSampleLimit(Number(e.target.value))}>
              <option value={500}>500 rows</option>
              <option value={2000}>2,000 rows</option>
              <option value={5000}>5,000 rows</option>
              <option value={10000}>10,000 rows</option>
            </select>
          </div>
        </div>

        {error && <div className="msg-error" style={{ marginTop: 10, fontSize: 12 }}>{error}</div>}

        {report && (
          <div style={{ marginTop: 14, display: "flex", flexDirection: "column", gap: 12 }}>
            <div className="diff-summary-bar">
              <span>Source Rows: <strong>{report.source_row_count.toLocaleString()}</strong></span>
              <span>Target Rows: <strong>{report.target_row_count.toLocaleString()}</strong></span>
              <span style={{ color: "var(--accent-green)" }}>Matched: <strong>{report.matched_rows.toLocaleString()}</strong></span>
              <span style={{ color: "var(--accent-warn)" }}>Changed Cells: <strong>{report.changed_cells.length}</strong></span>
              <span>Only in Source: <strong>{report.only_in_source_keys.length}</strong></span>
              <span>Only in Target: <strong>{report.only_in_target_keys.length}</strong></span>
            </div>

            <div>
              <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", marginBottom: 6 }}>
                <div className="settings-section-title" style={{ margin: 0 }}>Schema Diff ({report.schema_diffs.length} columns)</div>
                <button
                  className="btn"
                  style={{ height: 24, fontSize: 11 }}
                  onClick={() => {
                    onOpenSql(`Migration_${tgtTable}.sql`, report.migration_sql);
                    onClose();
                  }}
                >
                  <FileCode2 size={12} /> Open Migration SQL
                </button>
              </div>
              <div style={{ maxHeight: 190, overflow: "auto", border: "1px solid var(--border)", borderRadius: 6 }}>
                <table className="data-grid">
                  <thead>
                    <tr>
                      <th>Column</th>
                      <th>Status</th>
                      <th>Source Type</th>
                      <th>Target Type</th>
                    </tr>
                  </thead>
                  <tbody>
                    {report.schema_diffs.map((d) => (
                      <tr key={d.column}>
                        <td>{d.column}</td>
                        <td>
                          <span className={`diff-pill diff-${d.status}`}>{d.status.toUpperCase()}</span>
                        </td>
                        <td>{d.source_type ?? "—"}</td>
                        <td>{d.target_type ?? "—"}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </div>

            {report.changed_cells.length > 0 && (
              <div>
                <div className="settings-section-title" style={{ marginBottom: 6 }}>
                  Cell Differences (Key: {report.key_columns_used.join(", ")})
                </div>
                <div style={{ maxHeight: 170, overflow: "auto", border: "1px solid var(--border)", borderRadius: 6 }}>
                  <table className="data-grid">
                    <thead>
                      <tr>
                        <th>Key</th>
                        <th>Column</th>
                        <th>Source Value</th>
                        <th>Target Value</th>
                      </tr>
                    </thead>
                    <tbody>
                      {report.changed_cells.slice(0, 100).map((c, i) => (
                        <tr key={i}>
                          <td>{c.key}</td>
                          <td>{c.column}</td>
                          <td style={{ color: "var(--accent-green)" }}>{c.source_val ?? "NULL"}</td>
                          <td style={{ color: "var(--accent-red)" }}>{c.target_val ?? "NULL"}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </div>
            )}
          </div>
        )}

        <div className="modal-footer">
          <button className="btn btn-ghost" onClick={onClose}>Close</button>
          <button className="btn btn-primary" onClick={() => void runDiff()} disabled={busy}>
            <Play size={12} fill="currentColor" /> {busy ? "Comparing..." : "Run Schema & Data Diff"}
          </button>
        </div>
      </div>
    </div>
  );
};
