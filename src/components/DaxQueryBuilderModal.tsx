import React, { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Blocks, Copy, Play, Plus, RefreshCw, Trash2, X } from "lucide-react";
import { ConnectionProfile, ModelSchema } from "../types";

interface Props {
  profile: ConnectionProfile;
  database: string;
  disableCommentsByDefault?: boolean;
  onInsertDax: (dax: string) => void;
  onRunDax: (dax: string) => void;
  onToast: (msg: string) => void;
  onClose: () => void;
}

interface ColumnRef {
  table: string;
  column: string;
  dataType: string;
}

interface MeasureRef {
  table: string;
  name: string;
}

type FilterOp = "=" | "<>" | ">" | ">=" | "<" | "<=" | "IN" | "CONTAINSSTRING";

interface FilterRule {
  id: string;
  table: string;
  column: string;
  dataType: string;
  op: FilterOp;
  value: string;
}

function quoteTable(t: string): string {
  return `'${t.replace(/'/g, "''")}'`;
}

function quoteCol(t: string, c: string): string {
  return `${quoteTable(t)}[${c.replace(/\]/g, "]]")}]`;
}

function quoteMeasure(m: string): string {
  return `[${m.replace(/\]/g, "]]")}]`;
}

function isNumericType(dt: string): boolean {
  const low = dt.toLowerCase();
  return (
    low.includes("int") ||
    low.includes("double") ||
    low.includes("decimal") ||
    low.includes("currency") ||
    low.includes("float")
  );
}

function formatDaxLiteral(val: string, dataType: string): string {
  const trimmed = val.trim();
  const low = dataType.toLowerCase();
  if (low.includes("date")) {
    const isoDate = trimmed.match(/^(\d{4})-(\d{1,2})-(\d{1,2})$/);
    if (isoDate) {
      return `DATE(${Number(isoDate[1])}, ${Number(isoDate[2])}, ${Number(isoDate[3])})`;
    }
    const isoDt = trimmed.match(/^(\d{4})-(\d{1,2})-(\d{1,2})[T ](\d{1,2}):(\d{1,2})(?::(\d{1,2}))?$/);
    if (isoDt) {
      return `DATE(${Number(isoDt[1])}, ${Number(isoDt[2])}, ${Number(isoDt[3])}) + TIME(${Number(isoDt[4])}, ${Number(isoDt[5])}, ${Number(isoDt[6] || 0)})`;
    }
    return `DATEVALUE("${trimmed.replace(/"/g, '""')}")`;
  }
  if (isNumericType(dataType) && /^-?\d+(\.\d+)?$/.test(trimmed)) {
    return trimmed;
  }
  if (low.includes("bool") && /^(true|false)$/i.test(trimmed)) {
    return trimmed.toUpperCase() + "()";
  }
  return `"${trimmed.replace(/"/g, '""')}"`;
}

export const DaxQueryBuilderModal: React.FC<Props> = ({
  profile,
  database,
  disableCommentsByDefault = false,
  onInsertDax,
  onRunDax,
  onToast,
  onClose,
}) => {
  const [schema, setSchema] = useState<ModelSchema | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [search, setSearch] = useState("");
  const [groupCols, setGroupCols] = useState<ColumnRef[]>([]);
  const [measures, setMeasures] = useState<MeasureRef[]>([]);
  const [filters, setFilters] = useState<FilterRule[]>([]);
  const [topN, setTopN] = useState<string>("500");
  const [includeComments, setIncludeComments] = useState(!disableCommentsByDefault);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const loadSchema = async () => {
    setLoading(true);
    setError(null);
    try {
      const s = await invoke<ModelSchema>("dax_schema", {
        profile,
        database: database || profile.database,
      });
      if (!mountedRef.current) return;
      setSchema(s);
    } catch (e) {
      if (!mountedRef.current) return;
      setError(String(e));
    } finally {
      if (mountedRef.current) {
        setLoading(false);
      }
    }
  };

  useEffect(() => {
    void loadSchema();
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const q = search.trim().toLowerCase();

  const visibleTables = useMemo(() => {
    if (!schema) return [];
    return schema.tables.filter((t) => !t.is_private);
  }, [schema]);

  const filteredByTable = useMemo(() => {
    if (!schema) return [];
    return visibleTables
      .map((t) => {
        const tMatch = !q || t.name.toLowerCase().includes(q);
        const cols = schema.columns.filter(
          (c) =>
            c.table_name.toLowerCase() === t.name.toLowerCase() &&
            !c.name.startsWith("RowNumber-") &&
            (tMatch || c.name.toLowerCase().includes(q))
        );
        const meas = schema.measures.filter(
          (m) =>
            m.table_name.toLowerCase() === t.name.toLowerCase() &&
            (tMatch || m.name.toLowerCase().includes(q))
        );
        return { table: t, cols, meas };
      })
      .filter((g) => g.cols.length > 0 || g.meas.length > 0);
  }, [schema, visibleTables, q]);

  const addGroupCol = (c: ColumnRef) => {
    setGroupCols((prev) =>
      prev.some(
        (x) =>
          x.table.toLowerCase() === c.table.toLowerCase() &&
          x.column.toLowerCase() === c.column.toLowerCase()
      )
        ? prev
        : [...prev, c]
    );
  };

  const addMeasure = (m: MeasureRef) => {
    setMeasures((prev) =>
      prev.some((x) => x.name.toLowerCase() === m.name.toLowerCase()) ? prev : [...prev, m]
    );
  };

  const addFilterForCol = (c: ColumnRef) => {
    setFilters((prev) => [
      ...prev,
      {
        id: `${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
        table: c.table,
        column: c.column,
        dataType: c.dataType,
        op: "=",
        value: "",
      },
    ]);
  };

  const parsedTopN = topN.trim() === "" ? null : Number(topN);
  const topNInvalid =
    parsedTopN !== null && (!Number.isFinite(parsedTopN) || Math.floor(parsedTopN) < 1);

  const generatedDax = useMemo(() => {
    if (groupCols.length === 0 && measures.length === 0) {
      return "-- Select columns and/or measures on the left to build a SUMMARIZECOLUMNS query.";
    }
    const filterVars: string[] = [];
    const filterVarNames: string[] = [];
    let filterSeq = 0;

    filters.forEach((f) => {
      if (!f.value.trim()) return;
      const colExpr = quoteCol(f.table, f.column);
      let expr = "";
      if (f.op === "IN") {
        const parts = f.value
          .split(",")
          .map((s) => s.trim())
          .filter(Boolean)
          .map((s) => formatDaxLiteral(s, f.dataType));
        if (parts.length === 0) return;
        expr = `TREATAS({ ${parts.join(", ")} }, ${colExpr})`;
      } else if (f.op === "CONTAINSSTRING") {
        const lit = `"${f.value.trim().replace(/"/g, '""')}"`;
        expr = `FILTER(KEEPFILTERS(VALUES(${colExpr})), CONTAINSSTRING(${colExpr}, ${lit}))`;
      } else {
        const lit = formatDaxLiteral(f.value, f.dataType);
        expr = `FILTER(KEEPFILTERS(VALUES(${colExpr})), ${colExpr} ${f.op} ${lit})`;
      }
      filterSeq += 1;
      const vName = `__DS0Filter${filterSeq}`;
      filterVars.push(`    VAR ${vName} = ${expr}`);
      filterVarNames.push(vName);
    });

    const args: string[] = [];
    for (const c of groupCols) {
      args.push(`        ${quoteCol(c.table, c.column)}`);
    }
    for (const fv of filterVarNames) {
      args.push(`        ${fv}`);
    }
    for (const m of measures) {
      args.push(`        "${m.name.replace(/"/g, '""')}", ${quoteMeasure(m.name)}`);
    }

    const coreExpr = `SUMMARIZECOLUMNS(\n${args.join(",\n")}\n    )`;
    const flooredTopN = parsedTopN !== null && Number.isFinite(parsedTopN) ? Math.floor(parsedTopN) : 0;
    const hasTopN = parsedTopN !== null && Number.isFinite(parsedTopN) && flooredTopN >= 1;
    const evalBody = hasTopN ? `TOPN(\n    ${flooredTopN},\n    ${coreExpr}\n)` : coreExpr;

    const lines: string[] = [];
    if (includeComments) {
      lines.push("/* START QUERY BUILDER */");
    }
    if (filterVars.length > 0) {
      lines.push("DEFINE");
      lines.push(...filterVars);
      lines.push("");
    }
    lines.push("EVALUATE");
    lines.push(evalBody);
    if (groupCols.length > 0) {
      lines.push(
        `ORDER BY\n    ${groupCols.map((c) => `${quoteCol(c.table, c.column)} ASC`).join(",\n    ")}`
      );
    }
    if (includeComments) {
      lines.push("/* END QUERY BUILDER */");
    }
    return lines.join("\n");
  }, [groupCols, measures, filters, parsedTopN, includeComments]);

  const canRun = (groupCols.length > 0 || measures.length > 0) && !topNInvalid;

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
          width: "min(1180px, 95vw)",
          height: "min(780px, 90vh)",
          maxWidth: "96vw",
          maxHeight: "94vh",
          display: "flex",
          flexDirection: "column",
          overflow: "hidden",
        }}
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", marginBottom: 10 }}>
          <h3 style={{ margin: 0, display: "flex", alignItems: "center", gap: 8 }}>
            <span className="badge badge-power_bi">DAX</span>
            <Blocks size={16} />
            <span>Visual DAX Query Builder — {database || profile.database}</span>
          </h3>
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <button className="btn" onClick={() => void loadSchema()} disabled={loading}>
              <RefreshCw size={12} /> Reload Schema
            </button>
            <button className="btn btn-ghost" onClick={onClose} title="Close (Esc)">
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

        <div
          style={{
            display: "grid",
            gridTemplateColumns: "330px minmax(0, 1fr)",
            gap: 12,
            flex: 1,
            minHeight: 0,
            overflow: "hidden",
          }}
        >
          {/* Left: Model Fields Browser */}
          <div
            style={{
              display: "flex",
              flexDirection: "column",
              border: "1px solid var(--border)",
              borderRadius: 6,
              overflow: "hidden",
              background: "var(--bg-surface)",
            }}
          >
            <div style={{ padding: 8, borderBottom: "1px solid var(--border)" }}>
              <input
                className="text-input"
                style={{ width: "100%" }}
                placeholder="Search tables, columns, measures..."
                value={search}
                onChange={(e) => setSearch(e.target.value)}
              />
            </div>
            <div style={{ flex: 1, overflow: "auto", padding: 6 }}>
              {loading && (
                <div style={{ padding: 12, fontSize: 12, color: "var(--text-muted)" }}>
                  Loading Semantic Model metadata...
                </div>
              )}
              {!loading && schema && filteredByTable.length === 0 && (
                <div style={{ padding: 12, fontSize: 12, color: "var(--text-muted)" }}>
                  No matching tables, columns, or measures.
                </div>
              )}
              {!loading &&
                filteredByTable.map(({ table, cols, meas }) => (
                  <div key={table.name} style={{ marginBottom: 10 }}>
                    <div
                      style={{
                        fontSize: 11.5,
                        fontWeight: 700,
                        color: "var(--accent-power_bi)",
                        padding: "3px 6px",
                        borderBottom: "1px solid var(--border)",
                      }}
                    >
                      {table.name}
                    </div>
                    {meas.map((m) => (
                      <div
                        key={`m:${m.name}`}
                        style={{
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                          padding: "3px 6px",
                          fontSize: 12,
                          gap: 6,
                        }}
                      >
                        <span
                          style={{
                            flex: 1,
                            minWidth: 0,
                            overflow: "hidden",
                            textOverflow: "ellipsis",
                            whiteSpace: "nowrap",
                            color: "var(--dax-fe)",
                            fontWeight: 500,
                          }}
                          title={`[${m.name}]`}
                        >
                          Σ [{m.name}]
                        </span>
                        <button
                          className="mini-btn"
                          onClick={() => addMeasure({ table: table.name, name: m.name })}
                          title="Add measure to query"
                        >
                          + Val
                        </button>
                      </div>
                    ))}
                    {cols.map((c) => (
                      <div
                        key={`c:${c.name}`}
                        style={{
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                          padding: "3px 6px",
                          fontSize: 12,
                          gap: 4,
                        }}
                      >
                        <span
                          style={{
                            flex: 1,
                            minWidth: 0,
                            overflow: "hidden",
                            textOverflow: "ellipsis",
                            whiteSpace: "nowrap",
                          }}
                          title={`${table.name}[${c.name}] (${c.data_type})`}
                        >
                          {c.name}
                        </span>
                        <div style={{ display: "flex", gap: 3, flexShrink: 0 }}>
                          <button
                            className="mini-btn"
                            onClick={() =>
                              addGroupCol({ table: table.name, column: c.name, dataType: c.data_type })
                            }
                            title="Group by this column"
                          >
                            + Col
                          </button>
                          <button
                            className="mini-btn"
                            onClick={() =>
                              addFilterForCol({ table: table.name, column: c.name, dataType: c.data_type })
                            }
                            title="Filter on this column"
                          >
                            + Flt
                          </button>
                        </div>
                      </div>
                    ))}
                  </div>
                ))}
            </div>
          </div>

          {/* Right: Builder Wells + Live DAX Preview */}
          <div style={{ display: "flex", flexDirection: "column", gap: 10, minHeight: 0, overflow: "hidden" }}>
            <div style={{ display: "grid", gridTemplateColumns: "minmax(0, 1fr) minmax(0, 1fr)", gap: 10 }}>
              <div
                style={{
                  border: "1px solid var(--border)",
                  borderRadius: 6,
                  padding: 8,
                  background: "var(--bg-surface)",
                  maxHeight: 112,
                  overflow: "auto",
                }}
              >
                <div style={{ fontSize: 11.5, fontWeight: 700, marginBottom: 6 }}>
                  Group By Columns ({groupCols.length})
                </div>
                <div style={{ display: "flex", flexWrap: "wrap", gap: 6, minHeight: 30 }}>
                  {groupCols.length === 0 ? (
                    <span style={{ fontSize: 11.5, color: "var(--text-muted)" }}>
                      Click &ldquo;+ Col&rdquo; on the left
                    </span>
                  ) : (
                    groupCols.map((c) => (
                      <span
                        key={`${c.table}.${c.column}`}
                        style={{
                          display: "inline-flex",
                          alignItems: "center",
                          gap: 5,
                          padding: "2px 8px",
                          borderRadius: 4,
                          fontSize: 11.5,
                          background: "var(--bg-elevated)",
                          border: "1px solid var(--border)",
                        }}
                      >
                        {c.table}[{c.column}]
                        <X
                          size={11}
                          style={{ cursor: "pointer" }}
                          onClick={() =>
                            setGroupCols((prev) =>
                              prev.filter((x) => !(x.table === c.table && x.column === c.column))
                            )
                          }
                        />
                      </span>
                    ))
                  )}
                </div>
              </div>

              <div
                style={{
                  border: "1px solid var(--border)",
                  borderRadius: 6,
                  padding: 8,
                  background: "var(--bg-surface)",
                  maxHeight: 112,
                  overflow: "auto",
                }}
              >
                <div style={{ fontSize: 11.5, fontWeight: 700, marginBottom: 6 }}>
                  Measures ({measures.length})
                </div>
                <div style={{ display: "flex", flexWrap: "wrap", gap: 6, minHeight: 30 }}>
                  {measures.length === 0 ? (
                    <span style={{ fontSize: 11.5, color: "var(--text-muted)" }}>
                      Click &ldquo;+ Val&rdquo; on the left
                    </span>
                  ) : (
                    measures.map((m) => (
                      <span
                        key={m.name}
                        style={{
                          display: "inline-flex",
                          alignItems: "center",
                          gap: 5,
                          padding: "2px 8px",
                          borderRadius: 4,
                          fontSize: 11.5,
                          background: "rgba(59, 130, 246, 0.14)",
                          border: "1px solid rgba(59, 130, 246, 0.35)",
                        }}
                      >
                        [{m.name}]
                        <X
                          size={11}
                          style={{ cursor: "pointer" }}
                          onClick={() => setMeasures((prev) => prev.filter((x) => x.name !== m.name))}
                        />
                      </span>
                    ))
                  )}
                </div>
              </div>
            </div>

            {/* Filters */}
            <div
              style={{
                border: "1px solid var(--border)",
                borderRadius: 6,
                padding: 8,
                background: "var(--bg-surface)",
                maxHeight: 145,
                overflow: "auto",
              }}
            >
              <div style={{ fontSize: 11.5, fontWeight: 700, marginBottom: 6 }}>
                Filters ({filters.length})
              </div>
              {filters.length === 0 ? (
                <div style={{ fontSize: 11.5, color: "var(--text-muted)" }}>
                  Optional — click &ldquo;+ Flt&rdquo; on any column to add a KEEPFILTERS / TREATAS predicate (dates accept YYYY-MM-DD).
                </div>
              ) : (
                <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                  {filters.map((f) => {
                    const isEmpty = !f.value.trim();
                    return (
                      <div key={f.id} style={{ display: "flex", alignItems: "center", gap: 6 }}>
                        <span
                          style={{
                            fontSize: 12,
                            minWidth: 130,
                            maxWidth: 200,
                            fontWeight: 500,
                            overflow: "hidden",
                            textOverflow: "ellipsis",
                            whiteSpace: "nowrap",
                          }}
                          title={`${f.table}[${f.column}] (${f.dataType})`}
                        >
                          {f.table}[{f.column}]
                        </span>
                        <select
                          className="select-input"
                          style={{ width: 135, height: 26 }}
                          value={f.op}
                          onChange={(e) =>
                            setFilters((prev) =>
                              prev.map((x) => (x.id === f.id ? { ...x, op: e.target.value as FilterOp } : x))
                            )
                          }
                        >
                          <option value="=">=</option>
                          <option value="<>">&lt;&gt;</option>
                          <option value=">">&gt;</option>
                          <option value=">=">&gt;=</option>
                          <option value="<">&lt;</option>
                          <option value="<=">&lt;=</option>
                          <option value="IN">IN (comma list)</option>
                          <option value="CONTAINSSTRING">CONTAINS</option>
                        </select>
                        <input
                          className="text-input"
                          style={{ flex: 1, height: 26, minWidth: 0 }}
                          placeholder={
                            f.op === "IN"
                              ? "Value1, Value2, ..."
                              : f.dataType.toLowerCase().includes("date")
                              ? "YYYY-MM-DD"
                              : "Filter value"
                          }
                          value={f.value}
                          onChange={(e) =>
                            setFilters((prev) =>
                              prev.map((x) => (x.id === f.id ? { ...x, value: e.target.value } : x))
                            )
                          }
                        />
                        {isEmpty && (
                          <span style={{ fontSize: 10.5, color: "var(--text-muted)", whiteSpace: "nowrap" }}>
                            (ignored)
                          </span>
                        )}
                        <button
                          className="btn btn-ghost"
                          style={{ height: 26, padding: "0 6px" }}
                          onClick={() => setFilters((prev) => prev.filter((x) => x.id !== f.id))}
                        >
                          <Trash2 size={12} />
                        </button>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>

            {/* Options bar */}
            <div style={{ display: "flex", alignItems: "center", gap: 14, flexWrap: "wrap", fontSize: 12 }}>
              <label style={{ display: "flex", alignItems: "center", gap: 6 }}>
                <span>TOPN Limit:</span>
                <input
                  type="number"
                  min={1}
                  step={1}
                  className="text-input"
                  style={{ width: 96, height: 26, borderColor: topNInvalid ? "var(--accent-red)" : undefined }}
                  placeholder="All"
                  value={topN}
                  onChange={(e) => setTopN(e.target.value)}
                />
                {topNInvalid && (
                  <span style={{ fontSize: 11, color: "var(--accent-red)" }}>Enter ≥ 1 or leave blank</span>
                )}
              </label>
              <label style={{ display: "flex", alignItems: "center", gap: 6, cursor: "pointer" }}>
                <input
                  type="checkbox"
                  checked={includeComments}
                  onChange={(e) => setIncludeComments(e.target.checked)}
                />
                Include /* START QUERY BUILDER */ comments
              </label>
              <button
                className="btn btn-ghost"
                style={{ marginLeft: "auto", height: 26, fontSize: 11.5 }}
                onClick={() => {
                  setGroupCols([]);
                  setMeasures([]);
                  setFilters([]);
                }}
              >
                Clear All
              </button>
            </div>

            {/* Generated DAX Preview */}
            <div style={{ flex: 1, display: "flex", flexDirection: "column", minHeight: 120 }}>
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: 4 }}>
                <strong style={{ fontSize: 12 }}>Generated DAX Preview</strong>
                <button
                  className="btn"
                  style={{ height: 24, fontSize: 11 }}
                  disabled={!canRun}
                  onClick={async () => {
                    try {
                      await navigator.clipboard.writeText(generatedDax);
                      onToast("Copied generated DAX to clipboard.");
                    } catch (e) {
                      onToast(`Clipboard copy failed: ${String(e)}`);
                    }
                  }}
                >
                  <Copy size={11} /> Copy DAX
                </button>
              </div>
              <pre className="dax-pre" style={{ flex: 1, margin: 0, overflow: "auto" }}>
                {generatedDax}
              </pre>
            </div>
          </div>
        </div>

        <div className="modal-footer" style={{ marginTop: 10 }}>
          <button className="btn btn-ghost" onClick={onClose}>
            Cancel
          </button>
          <div style={{ display: "flex", gap: 8 }}>
            <button
              className="btn"
              disabled={!canRun}
              onClick={() => {
                onInsertDax(generatedDax);
                onClose();
              }}
            >
              <Plus size={13} /> Insert into Editor
            </button>
            <button
              className="btn btn-primary"
              disabled={!canRun}
              onClick={() => {
                onRunDax(generatedDax);
                onClose();
              }}
            >
              <Play size={13} fill="currentColor" /> Run Query
            </button>
          </div>
        </div>
      </div>
    </div>
  );
};
