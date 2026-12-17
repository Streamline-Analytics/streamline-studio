import React, { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import {
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  Download,
  FolderOpen,
  X,
  XCircle,
} from "lucide-react";
import {
  ConnectionProfile,
  DaxExportTableOutcome,
  DaxExportTableSpec,
  ModelSchema,
} from "../types";

interface Props {
  profile: ConnectionProfile;
  database: string;
  allConnections: ConnectionProfile[];
  preselectTable?: string;
  onToast: (msg: string) => void;
  onClose: () => void;
}

type ExportFormat = "csv" | "csv_bom" | "xlsx" | "parquet" | "sql";

const EXPORT_DIR_STORAGE_KEY = "streamline_dax_export_dir";

export const DaxExportModal: React.FC<Props> = ({
  profile,
  database,
  allConnections,
  preselectTable,
  onToast,
  onClose,
}) => {
  const [schema, setSchema] = useState<ModelSchema | null>(null);
  const [loading, setLoading] = useState(false);
  const [exporting, setExporting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [search, setSearch] = useState("");
  const [selectedTables, setSelectedTables] = useState<Record<string, boolean>>({});
  const [expandedTables, setExpandedTables] = useState<Record<string, boolean>>({});
  const [selectedColsByTable, setSelectedColsByTable] = useState<Record<string, string[]>>({});
  const [format, setFormat] = useState<ExportFormat>("csv_bom");
  const [outputDir, setOutputDir] = useState<string>(() => {
    try {
      return localStorage.getItem(EXPORT_DIR_STORAGE_KEY) || "";
    } catch {
      return "";
    }
  });
  const [maxRows, setMaxRows] = useState("500000");
  const mountedRef = useRef(true);

  const sqlTargets = useMemo(
    () => allConnections.filter((c) => c.engine === "fabric" || c.engine === "sql_server"),
    [allConnections]
  );
  const [targetSqlId, setTargetSqlId] = useState<string>(() => sqlTargets[0]?.id || "");
  const [targetSqlDb, setTargetSqlDb] = useState<string>(() => sqlTargets[0]?.database || "");
  const [targetSqlSchema, setTargetSqlSchema] = useState("dbo");
  const [outcomes, setOutcomes] = useState<DaxExportTableOutcome[] | null>(null);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    setLoading(true);
    setError(null);
    invoke<ModelSchema>("dax_schema", {
      profile,
      database: database || profile.database,
    })
      .then((s) => {
        if (!mountedRef.current) return;
        setSchema(s);
        const visible = s.tables.filter((t) => !t.is_private);
        if (preselectTable) {
          setSelectedTables({ [preselectTable]: true });
          setExpandedTables({ [preselectTable]: true });
        } else if (visible.length === 1) {
          setSelectedTables({ [visible[0].name]: true });
        }
      })
      .catch((e) => {
        if (mountedRef.current) setError(String(e));
      })
      .finally(() => {
        if (mountedRef.current) setLoading(false);
      });
  }, [profile, database, preselectTable]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const tables = useMemo(() => {
    if (!schema) return [];
    const q = search.trim().toLowerCase();
    return schema.tables
      .filter((t) => !t.is_private)
      .filter((t) => !q || t.name.toLowerCase().includes(q));
  }, [schema, search]);

  const colsForTable = (tableName: string) =>
    (schema?.columns || []).filter(
      (c) => c.table_name.toLowerCase() === tableName.toLowerCase() && !c.name.startsWith("RowNumber-")
    );

  const selectedCount = useMemo(
    () => Object.values(selectedTables).filter(Boolean).length,
    [selectedTables]
  );

  const toggleTable = (name: string) => {
    setSelectedTables((prev) => {
      const nextChecked = !prev[name];
      if (nextChecked) {
        const allCols = colsForTable(name).map((c) => c.name);
        setSelectedColsByTable((colsPrev) =>
          colsPrev[name] && colsPrev[name].length === 0 ? { ...colsPrev, [name]: allCols } : colsPrev
        );
      }
      return { ...prev, [name]: nextChecked };
    });
  };

  const toggleColumn = (tableName: string, colName: string) => {
    const allCols = colsForTable(tableName).map((c) => c.name);
    const current = selectedColsByTable[tableName] ?? allCols;
    const next = current.includes(colName)
      ? current.filter((c) => c !== colName)
      : [...current, colName];
    setSelectedColsByTable((prev) => ({ ...prev, [tableName]: next }));
    setSelectedTables((prev) => ({ ...prev, [tableName]: next.length > 0 }));
  };

  const setAllTableColumns = (tableName: string, pickAll: boolean) => {
    const allCols = colsForTable(tableName).map((c) => c.name);
    setSelectedColsByTable((prev) => ({ ...prev, [tableName]: pickAll ? allCols : [] }));
    setSelectedTables((prev) => ({ ...prev, [tableName]: pickAll }));
  };

  const handleBrowseFolder = async () => {
    const chosen = await open({ directory: true, multiple: false });
    if (chosen && typeof chosen === "string") {
      setOutputDir(chosen);
      try {
        localStorage.setItem(EXPORT_DIR_STORAGE_KEY, chosen);
      } catch {
        // ignore quota
      }
    }
  };

  const handleExport = async () => {
    const chosenTables = Object.entries(selectedTables)
      .filter(([, checked]) => checked)
      .map(([name]) => name);
    if (chosenTables.length === 0) {
      setError("Select at least one table to export.");
      return;
    }

    // Reject any checked table whose column selection was explicitly emptied
    for (const tName of chosenTables) {
      const customCols = selectedColsByTable[tName];
      if (customCols && customCols.length === 0) {
        setError(`Table '${tName}' has 0 columns selected. Select at least one column or uncheck the table.`);
        return;
      }
    }

    const trimmedCap = maxRows.trim();
    const parsedCap = trimmedCap === "" ? null : Number(trimmedCap);
    if (parsedCap !== null && (!Number.isFinite(parsedCap) || Math.floor(parsedCap) < 1)) {
      setError("Row Cap / Table must be a positive whole number (or leave blank for default 500,000).");
      return;
    }

    if (format !== "sql" && !outputDir.trim()) {
      setError("Choose an output folder first.");
      return;
    }
    const sqlConn = format === "sql" ? sqlTargets.find((c) => c.id === targetSqlId) || null : null;
    if (format === "sql" && !sqlConn) {
      setError("Select a SQL Server or Microsoft Fabric target connection.");
      return;
    }

    if (format !== "sql") {
      try {
        localStorage.setItem(EXPORT_DIR_STORAGE_KEY, outputDir.trim());
      } catch {
        // ignore
      }
    }

    const specs: DaxExportTableSpec[] = chosenTables.map((tName) => {
      const allCols = colsForTable(tName).map((c) => c.name);
      const customCols = selectedColsByTable[tName];
      const cols =
        customCols && customCols.length > 0 && customCols.length < allCols.length ? customCols : [];
      return { table_name: tName, columns: cols, target_table_name: null };
    });

    setExporting(true);
    setError(null);
    setOutcomes(null);
    try {
      const res = await invoke<DaxExportTableOutcome[]>("dax_export_data", {
        profile,
        database: database || profile.database,
        tables: specs,
        format,
        outputDir: format === "sql" ? null : outputDir.trim(),
        targetSqlProfile: sqlConn,
        targetSqlDatabase: format === "sql" ? targetSqlDb.trim() || sqlConn?.database || null : null,
        targetSqlSchema: format === "sql" ? targetSqlSchema.trim() || "dbo" : null,
        maxRowsPerTable: parsedCap !== null ? Math.floor(parsedCap) : null,
        confirmWrite: format === "sql",
      });
      if (!mountedRef.current) return;
      setOutcomes(res);
      const okCount = res.filter((r) => !r.error).length;
      const totalRows = res.reduce((acc, r) => acc + r.rows_exported, 0);
      onToast(`Exported ${okCount}/${res.length} table(s) (${totalRows.toLocaleString()} rows).`);
    } catch (e) {
      if (mountedRef.current) setError(String(e));
    } finally {
      if (mountedRef.current) setExporting(false);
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
        style={{
          width: "min(920px, 94vw)",
          height: "min(720px, 90vh)",
          maxWidth: "96vw",
          display: "flex",
          flexDirection: "column",
          overflow: "hidden",
        }}
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", marginBottom: 10 }}>
          <h3 style={{ margin: 0, display: "flex", alignItems: "center", gap: 8 }}>
            <span className="badge badge-power_bi">DAX</span>
            <Download size={16} />
            <span>Export Semantic Model Data — {database || profile.database}</span>
          </h3>
          <button className="btn btn-ghost" onClick={onClose} title="Close (Esc)">
            <X size={15} />
          </button>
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

        {/* Destination Settings */}
        <div
          style={{
            display: "grid",
            gridTemplateColumns: "210px minmax(0, 1fr) 125px",
            gap: 10,
            padding: 10,
            borderRadius: 6,
            border: "1px solid var(--border)",
            background: "var(--bg-surface)",
            marginBottom: 10,
          }}
        >
          <div style={{ minWidth: 0 }}>
            <label style={{ display: "block", fontSize: 11, fontWeight: 700, marginBottom: 4 }}>
              Export Format
            </label>
            <select
              className="select-input"
              style={{ width: "100%" }}
              value={format}
              onChange={(e) => {
                setFormat(e.target.value as ExportFormat);
                setError(null);
                setOutcomes(null);
              }}
            >
              <option value="csv_bom">CSV (UTF-8 BOM — Excel)</option>
              <option value="csv">CSV (UTF-8)</option>
              <option value="xlsx">Excel (.xlsx)</option>
              <option value="parquet">Apache Parquet (.parquet)</option>
              <option value="sql">SQL Server / Fabric Table</option>
            </select>
          </div>

          {format !== "sql" ? (
            <div style={{ minWidth: 0 }}>
              <label style={{ display: "block", fontSize: 11, fontWeight: 700, marginBottom: 4 }}>
                Output Folder
              </label>
              <div style={{ display: "flex", gap: 6 }}>
                <input
                  className="text-input"
                  style={{ flex: 1, minWidth: 0 }}
                  placeholder="Choose folder for exported files..."
                  value={outputDir}
                  onChange={(e) => setOutputDir(e.target.value)}
                />
                <button className="btn" onClick={() => void handleBrowseFolder()}>
                  <FolderOpen size={13} /> Browse
                </button>
              </div>
            </div>
          ) : (
            <div style={{ display: "grid", gridTemplateColumns: "minmax(0, 1.4fr) minmax(0, 1fr) 84px", gap: 6, minWidth: 0 }}>
              <div style={{ minWidth: 0 }}>
                <label style={{ display: "block", fontSize: 11, fontWeight: 700, marginBottom: 4 }}>
                  Target SQL / Fabric Connection
                </label>
                <select
                  className="select-input"
                  style={{ width: "100%" }}
                  value={targetSqlId}
                  onChange={(e) => {
                    setTargetSqlId(e.target.value);
                    const c = sqlTargets.find((x) => x.id === e.target.value);
                    if (c) setTargetSqlDb(c.database || "");
                  }}
                >
                  {sqlTargets.length === 0 && <option value="">No SQL/Fabric connections saved</option>}
                  {sqlTargets.map((c) => (
                    <option key={c.id} value={c.id}>
                      [{c.engine === "fabric" ? "FABRIC" : "SQL"}] {c.name}
                    </option>
                  ))}
                </select>
              </div>
              <div style={{ minWidth: 0 }}>
                <label style={{ display: "block", fontSize: 11, fontWeight: 700, marginBottom: 4 }}>
                  Database
                </label>
                <input
                  className="text-input"
                  style={{ width: "100%" }}
                  value={targetSqlDb}
                  onChange={(e) => setTargetSqlDb(e.target.value)}
                  placeholder="Target DB"
                />
              </div>
              <div style={{ minWidth: 0 }}>
                <label style={{ display: "block", fontSize: 11, fontWeight: 700, marginBottom: 4 }}>
                  Schema
                </label>
                <input
                  className="text-input"
                  style={{ width: "100%" }}
                  value={targetSqlSchema}
                  onChange={(e) => setTargetSqlSchema(e.target.value)}
                  placeholder="dbo"
                />
              </div>
            </div>
          )}

          <div style={{ minWidth: 0 }}>
            <label style={{ display: "block", fontSize: 11, fontWeight: 700, marginBottom: 4 }}>
              Row Cap / Table
            </label>
            <input
              type="number"
              min={1}
              step={1000}
              className="text-input"
              style={{ width: "100%" }}
              value={maxRows}
              onChange={(e) => setMaxRows(e.target.value)}
              placeholder="500000"
            />
          </div>
        </div>

        {/* Table & Column Picker */}
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 8,
            marginBottom: 6,
            flexWrap: "wrap",
          }}
        >
          <input
            className="text-input"
            style={{ width: 260 }}
            placeholder="Filter tables..."
            value={search}
            onChange={(e) => setSearch(e.target.value)}
          />
          <div style={{ display: "flex", gap: 6, fontSize: 12, alignItems: "center" }}>
            <span style={{ color: "var(--text-secondary)" }}>
              Selected: <strong>{selectedCount}</strong> table(s)
            </span>
            <button
              className="btn"
              style={{ height: 24, fontSize: 11 }}
              onClick={() => {
                setSelectedTables((prev) => {
                  const next = { ...prev };
                  tables.forEach((t) => {
                    next[t.name] = true;
                  });
                  return next;
                });
                setSelectedColsByTable((colsPrev) => {
                  let changed = false;
                  const nextCols = { ...colsPrev };
                  tables.forEach((t) => {
                    if (nextCols[t.name] && nextCols[t.name].length === 0) {
                      nextCols[t.name] = colsForTable(t.name).map((c) => c.name);
                      changed = true;
                    }
                  });
                  return changed ? nextCols : colsPrev;
                });
              }}
            >
              Select Visible
            </button>
            <button
              className="btn"
              style={{ height: 24, fontSize: 11 }}
              onClick={() => setSelectedTables({})}
            >
              Clear All
            </button>
          </div>
        </div>

        <div
          style={{
            flex: 1,
            overflow: "auto",
            border: "1px solid var(--border)",
            borderRadius: 6,
            padding: 6,
            background: "var(--bg-surface)",
          }}
        >
          {loading ? (
            <div style={{ padding: 14, fontSize: 12, color: "var(--text-muted)" }}>
              Loading Semantic Model tables &amp; columns...
            </div>
          ) : tables.length === 0 ? (
            <div style={{ padding: 14, fontSize: 12, color: "var(--text-muted)" }}>
              No matching tables found.
            </div>
          ) : (
            tables.map((t) => {
              const cols = colsForTable(t.name);
              const isChecked = !!selectedTables[t.name];
              const isOpen = !!expandedTables[t.name];
              const pickedCols = selectedColsByTable[t.name] ?? cols.map((c) => c.name);
              return (
                <div key={t.name} style={{ borderBottom: "1px solid var(--border)", padding: "5px 4px" }}>
                  <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                    <button
                      className="btn btn-ghost"
                      style={{ height: 20, width: 20, padding: 0, justifyContent: "center" }}
                      onClick={() => setExpandedTables((prev) => ({ ...prev, [t.name]: !prev[t.name] }))}
                      title="Expand to pick specific columns"
                    >
                      {isOpen ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                    </button>
                    <label style={{ display: "flex", alignItems: "center", gap: 6, cursor: "pointer", flex: 1 }}>
                      <input
                        type="checkbox"
                        checked={isChecked}
                        onChange={() => toggleTable(t.name)}
                      />
                      <span style={{ fontWeight: 600, fontSize: 12.5 }}>{t.name}</span>
                    </label>
                    <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
                      {pickedCols.length}/{cols.length} cols
                    </span>
                  </div>
                  {isOpen && cols.length > 0 && (
                    <div style={{ padding: "6px 0 4px 32px" }}>
                      <div style={{ display: "flex", gap: 6, marginBottom: 6 }}>
                        <button
                          className="mini-btn"
                          onClick={() => setAllTableColumns(t.name, true)}
                        >
                          All cols
                        </button>
                        <button
                          className="mini-btn"
                          onClick={() => setAllTableColumns(t.name, false)}
                        >
                          None
                        </button>
                      </div>
                      <div style={{ display: "flex", flexWrap: "wrap", gap: "6px 12px" }}>
                        {cols.map((c) => (
                          <label
                            key={c.name}
                            style={{
                              display: "inline-flex",
                              alignItems: "center",
                              gap: 4,
                              fontSize: 11.5,
                              cursor: "pointer",
                            }}
                          >
                            <input
                              type="checkbox"
                              checked={pickedCols.includes(c.name)}
                              onChange={() => toggleColumn(t.name, c.name)}
                            />
                            <span>{c.name}</span>
                          </label>
                        ))}
                      </div>
                    </div>
                  )}
                </div>
              );
            })
          )}
        </div>

        {/* Export Results Summary */}
        {outcomes && (
          <div
            style={{
              marginTop: 10,
              maxHeight: 150,
              overflow: "auto",
              border: "1px solid var(--border)",
              borderRadius: 6,
            }}
          >
            <table className="data-grid" style={{ width: "100%" }}>
              <thead>
                <tr>
                  <th>Status</th>
                  <th>Table</th>
                  <th>Rows</th>
                  <th>Elapsed</th>
                  <th>Destination / Error</th>
                </tr>
              </thead>
              <tbody>
                {outcomes.map((o) => (
                  <tr key={o.table_name}>
                    <td>
                      {o.error ? (
                        <XCircle size={13} color="var(--accent-red)" />
                      ) : (
                        <CheckCircle2 size={13} color="var(--accent-green)" />
                      )}
                    </td>
                    <td style={{ fontWeight: 600 }}>{o.table_name}</td>
                    <td>{o.rows_exported.toLocaleString()}</td>
                    <td>{o.elapsed_ms} ms</td>
                    <td style={{ color: o.error ? "var(--accent-red)" : undefined }}>
                      {o.error || o.destination}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}

        <div className="modal-footer" style={{ marginTop: 10 }}>
          <button className="btn btn-ghost" onClick={onClose}>
            Close
          </button>
          <button
            className="btn btn-primary"
            disabled={exporting || selectedCount === 0}
            onClick={() => void handleExport()}
          >
            <Download size={13} /> {exporting ? "Exporting..." : `Export ${selectedCount} Table(s)`}
          </button>
        </div>
      </div>
    </div>
  );
};
