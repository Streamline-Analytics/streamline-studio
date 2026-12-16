import React, { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { ConnectionProfile, ImportColumnSpec, ImportPreview } from "../types";

interface Props {
  profile: ConnectionProfile;
  database: string;
  onClose: () => void;
  onImported: (msg: string) => void;
}

export const ImportModal: React.FC<Props> = ({ profile, database, onClose, onImported }) => {
  const [preview, setPreview] = useState<ImportPreview | null>(null);
  const [schema, setSchema] = useState("dbo");
  const [table, setTable] = useState("");
  const [columns, setColumns] = useState<ImportColumnSpec[]>([]);
  const [createTable, setCreateTable] = useState(true);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const pickFile = async () => {
    setError(null);
    try {
      const selected = await open({
        multiple: false,
        filters: [{ name: "Data Files", extensions: ["csv", "xlsx", "xls"] }],
      });
      if (!selected || typeof selected !== "string") return;
      setLoading(true);
      const prev = await invoke<ImportPreview>("preview_import", { path: selected });
      setPreview(prev);
      setTable(prev.suggested_table);
      setColumns(prev.columns);
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  };

  const runBulkImport = async () => {
    if (!preview || !table.trim()) return;
    setLoading(true);
    setError(null);
    try {
      const count = await invoke<number>("run_import", {
        profile,
        database: database || profile.database,
        schema: schema.trim() || "dbo",
        table: table.trim(),
        filePath: preview.file_path,
        columns,
        createTable,
      });
      onImported(`Imported ${count.toLocaleString()} rows into [${schema}].[${table}]`);
      onClose();
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  };

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal" style={{ width: 640 }} onClick={(e) => e.stopPropagation()}>
        <h3>Import CSV / Excel into {profile.name}</h3>
        <p style={{ margin: "0 0 12px 0", color: "var(--text-secondary)", fontSize: 12 }}>
          Streams directly into SQL Server via native Rust TDS bulk insert with automatic schema inference.
        </p>

        <div style={{ display: "flex", gap: 8, marginBottom: 14 }}>
          <button className="btn btn-primary" onClick={pickFile} disabled={loading}>
            {preview ? "Choose Different File..." : "Choose CSV / Excel File..."}
          </button>
          {preview && (
            <span style={{ fontSize: 12, color: "var(--text-secondary)", alignSelf: "center" }}>
              {preview.total_rows.toLocaleString()} rows × {preview.columns.length} cols
            </span>
          )}
        </div>

        {preview && (
          <>
            <div className="form-grid" style={{ marginBottom: 12 }}>
              <div className="form-field">
                <label>Target Schema</label>
                <input className="text-input" value={schema} onChange={(e) => setSchema(e.target.value)} />
              </div>
              <div className="form-field">
                <label>Target Table</label>
                <input className="text-input" value={table} onChange={(e) => setTable(e.target.value)} />
              </div>
            </div>

            <div style={{ marginBottom: 10, display: "flex", alignItems: "center", gap: 8 }}>
              <input
                id="create-tbl"
                type="checkbox"
                checked={createTable}
                onChange={(e) => setCreateTable(e.target.checked)}
              />
              <label htmlFor="create-tbl" style={{ fontSize: 12 }}>
                Create table automatically if it doesn&apos;t exist
              </label>
            </div>

            <div style={{ maxHeight: 220, overflow: "auto", border: "1px solid var(--border)", borderRadius: 6 }}>
              <table className="data-grid" style={{ width: "100%" }}>
                <thead>
                  <tr>
                    <th>Column Name</th>
                    <th>Inferred SQL Type</th>
                  </tr>
                </thead>
                <tbody>
                  {columns.map((c, idx) => (
                    <tr key={idx}>
                      <td>{c.name}</td>
                      <td>
                        <input
                          className="text-input"
                          style={{ height: 24, width: 170 }}
                          value={c.inferred_sql_type}
                          onChange={(e) => {
                            const next = [...columns];
                            next[idx] = { ...next[idx], inferred_sql_type: e.target.value };
                            setColumns(next);
                          }}
                        />
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </>
        )}

        {error && (
          <div style={{ marginTop: 10, color: "var(--accent-red)", fontFamily: "var(--font-mono)", fontSize: 12 }}>
            {error}
          </div>
        )}

        <div className="modal-footer">
          <div />
          <div style={{ display: "flex", gap: 8 }}>
            <button className="btn btn-ghost" onClick={onClose}>Cancel</button>
            <button
              className="btn btn-primary"
              disabled={!preview || loading}
              onClick={runBulkImport}
            >
              {loading ? "Importing..." : "Start Bulk Import"}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
};
