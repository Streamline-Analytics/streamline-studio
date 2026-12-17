import React, { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { save } from "@tauri-apps/plugin-dialog";
import { AlertTriangle, Copy, Download, RefreshCw, X } from "lucide-react";
import { ConnectionProfile, VertiPaqReport } from "../types";

interface Props {
  profile: ConnectionProfile;
  database: string;
  onClose: () => void;
  onToast: (msg: string) => void;
}

function fmtMb(bytes: number): string {
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${bytes} B`;
}

export const VertiPaqModal: React.FC<Props> = ({ profile, database, onClose, onToast }) => {
  const [report, setReport] = useState<VertiPaqReport | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [tab, setTab] = useState<"tables" | "columns" | "relationships" | "diagnostics">("tables");
  const [search, setSearch] = useState("");
  const [withDataStats, setWithDataStats] = useState(false);

  const loadReport = async (exportPath?: string) => {
    setLoading(true);
    setError(null);
    try {
      const rep = await invoke<VertiPaqReport>("dax_vertipaq", {
        profile,
        database: database || profile.database,
        withDataStats,
        exportVpaxPath: exportPath ?? null,
      });
      setReport(rep);
      if (exportPath) {
        onToast(`Exported .vpax archive to ${exportPath}`);
      }
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    loadReport();
  }, []);

  const filteredTables = useMemo(() => {
    if (!report) return [];
    const q = search.trim().toLowerCase();
    return q
      ? report.tables.filter((t) => t.table_name.toLowerCase().includes(q))
      : report.tables;
  }, [report, search]);

  const filteredColumns = useMemo(() => {
    if (!report) return [];
    const q = search.trim().toLowerCase();
    return q
      ? report.columns.filter(
          (c) =>
            c.table_name.toLowerCase().includes(q) ||
            c.column_name.toLowerCase().includes(q) ||
            c.data_type.toLowerCase().includes(q)
        )
      : report.columns;
  }, [report, search]);

  const copyCurrentTab = async () => {
    if (!report) return;
    let lines: string[] = [];
    if (tab === "tables") {
      lines = [
        "Table\tRows\tColumns\tData\tDictionary\tHierarchy\tTotal\t% Model\tRI Violations",
        ...filteredTables.map(
          (t) =>
            `${t.table_name}\t${t.row_count}\t${t.columns_count}\t${t.data_size_bytes}\t${t.dictionary_size_bytes}\t${t.hierarchy_size_bytes}\t${t.total_size_bytes}\t${t.pct_of_model}%\t${t.ri_violations}`
        ),
      ];
    } else if (tab === "columns") {
      lines = [
        "Table\tColumn\tType\tEncoding\tCardinality\tData\tDictionary\tHierarchy\tTotal\t% Table\t% Model\tIsAvailableInMDX",
        ...filteredColumns.map(
          (c) =>
            `${c.table_name}\t${c.column_name}\t${c.data_type}\t${c.encoding}\t${c.cardinality}\t${c.data_size_bytes}\t${c.dictionary_size_bytes}\t${c.hierarchy_size_bytes}\t${c.total_size_bytes}\t${c.pct_of_table}%\t${c.pct_of_model}%\t${c.is_available_in_mdx}`
        ),
      ];
    } else if (tab === "relationships") {
      lines = [
        "From\tTo\tActive\tCrossFilter\tFromCard\tToCard\tMissingKeys",
        ...report.relationships.map(
          (r) =>
            `${r.from_table}[${r.from_column}]\t${r.to_table}[${r.to_column}]\t${r.is_active}\t${r.cross_filtering}\t${r.from_cardinality}\t${r.to_cardinality}\t${r.missing_keys}`
        ),
      ];
    } else {
      lines = [
        "Severity\tCategory\tObject\tMessage\tRecommendation",
        ...report.diagnostics.map(
          (d) => `${d.severity}\t${d.category}\t${d.object}\t${d.message}\t${d.recommendation}`
        ),
      ];
    }
    await navigator.clipboard.writeText(lines.join("\n"));
    onToast(`Copied ${lines.length - 1} rows to clipboard (TSV).`);
  };

  const handleExportVpax = async () => {
    const dest = await save({
      defaultPath: `${(database || profile.database || "model").replace(/\s+/g, "_")}.vpax`,
      filters: [{ name: "VertiPaq Analyzer Archive", extensions: ["vpax"] }],
    });
    if (dest) {
      await loadReport(dest);
    }
  };

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div
        className="modal-card"
        style={{ width: "min(1080px, 94vw)", maxHeight: "88vh", display: "flex", flexDirection: "column" }}
        onClick={(e) => e.stopPropagation()}
      >
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", marginBottom: 12 }}>
          <div>
            <h3 style={{ margin: 0 }}>VertiPaq Analyzer — {database || profile.database || profile.name}</h3>
            {report && (
              <div style={{ fontSize: 12, color: "var(--text-secondary)", marginTop: 2 }}>
                Collected in {report.summary.collection_ms} ms ({report.summary.dmv_only ? "DMV-only fast scan" : "DMV + RI data stats"})
              </div>
            )}
          </div>
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <label style={{ fontSize: 12, display: "flex", alignItems: "center", gap: 5 }}>
              <input
                type="checkbox"
                checked={withDataStats}
                onChange={(e) => setWithDataStats(e.target.checked)}
              />
              Include RI Data Stats
            </label>
            <button className="btn" onClick={() => loadReport()} disabled={loading}>
              <RefreshCw size={13} /> {loading ? "Scanning..." : "Refresh"}
            </button>
            <button className="btn" onClick={copyCurrentTab} disabled={!report} title="Copy active table to clipboard (TSV)">
              <Copy size={13} /> Copy TSV
            </button>
            <button className="btn btn-primary" onClick={handleExportVpax} disabled={loading}>
              <Download size={13} /> Export .vpax
            </button>
            <button className="btn" onClick={onClose}>
              <X size={14} />
            </button>
          </div>
        </div>

        {error && (
          <div style={{ padding: 12, borderRadius: 6, background: "rgba(239,68,68,0.12)", color: "#ef4444", marginBottom: 10 }}>
            {error}
          </div>
        )}

        {report && (
          <>
            <div style={{ display: "grid", gridTemplateColumns: "repeat(5, 1fr)", gap: 8, marginBottom: 12 }}>
              <div className="plan-card" style={{ padding: 10 }}>
                <div style={{ fontSize: 11, color: "var(--text-muted)" }}>Total Model Size</div>
                <div style={{ fontSize: 18, fontWeight: 700, color: "#eab308" }}>
                  {fmtMb(report.summary.total_size_bytes)}
                </div>
              </div>
              <div className="plan-card" style={{ padding: 10 }}>
                <div style={{ fontSize: 11, color: "var(--text-muted)" }}>Tables / Columns</div>
                <div style={{ fontSize: 16, fontWeight: 700 }}>
                  {report.summary.table_count} / {report.summary.column_count}
                </div>
              </div>
              <div className="plan-card" style={{ padding: 10 }}>
                <div style={{ fontSize: 11, color: "var(--text-muted)" }}>Measures</div>
                <div style={{ fontSize: 16, fontWeight: 700 }}>{report.summary.measure_count}</div>
              </div>
              <div className="plan-card" style={{ padding: 10 }}>
                <div style={{ fontSize: 11, color: "var(--text-muted)" }}>Max Table Rows</div>
                <div style={{ fontSize: 16, fontWeight: 700 }}>
                  {report.summary.max_table_rows.toLocaleString()}
                </div>
              </div>
              <div className="plan-card" style={{ padding: 10 }}>
                <div style={{ fontSize: 11, color: "var(--text-muted)" }}>Diagnostics</div>
                <div
                  style={{
                    fontSize: 16,
                    fontWeight: 700,
                    color: report.diagnostics.length > 0 ? "#f59e0b" : "var(--accent-green)",
                  }}
                >
                  {report.diagnostics.length} findings
                </div>
              </div>
            </div>

            <div style={{ display: "flex", alignItems: "center", gap: 6, marginBottom: 8 }}>
              {(["tables", "columns", "relationships", "diagnostics"] as const).map((t) => (
                <button
                  key={t}
                  className={`output-tab ${tab === t ? "active" : ""}`}
                  onClick={() => setTab(t)}
                >
                  {t === "tables" && `Tables (${report.tables.length})`}
                  {t === "columns" && `Columns (${report.columns.length})`}
                  {t === "relationships" && `Relationships (${report.relationships.length})`}
                  {t === "diagnostics" && `Diagnostics (${report.diagnostics.length})`}
                </button>
              ))}
              <input
                className="text-input"
                style={{ marginLeft: "auto", width: 220, height: 28 }}
                placeholder="Filter table or column..."
                value={search}
                onChange={(e) => setSearch(e.target.value)}
              />
            </div>

            <div style={{ flex: 1, overflow: "auto", border: "1px solid var(--border)", borderRadius: 6 }}>
              {tab === "tables" && (
                <table className="data-grid" style={{ width: "100%" }}>
                  <thead>
                    <tr>
                      <th>Table</th>
                      <th>Rows</th>
                      <th>Cols</th>
                      <th>Data</th>
                      <th>Dictionary</th>
                      <th>Hierarchy</th>
                      <th>Total Size</th>
                      <th>% Model</th>
                    </tr>
                  </thead>
                  <tbody>
                    {filteredTables.map((t) => (
                      <tr key={t.table_name}>
                        <td style={{ fontWeight: 600 }}>{t.table_name}</td>
                        <td>{t.row_count.toLocaleString()}</td>
                        <td>{t.columns_count}</td>
                        <td>{fmtMb(t.data_size_bytes)}</td>
                        <td>{fmtMb(t.dictionary_size_bytes)}</td>
                        <td>{fmtMb(t.hierarchy_size_bytes)}</td>
                        <td style={{ fontWeight: 700 }}>{fmtMb(t.total_size_bytes)}</td>
                        <td>{t.pct_of_model.toFixed(1)}%</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}

              {tab === "columns" && (
                <table className="data-grid" style={{ width: "100%" }}>
                  <thead>
                    <tr>
                      <th>Table</th>
                      <th>Column</th>
                      <th>Type</th>
                      <th>Encoding</th>
                      <th>Cardinality</th>
                      <th>Data</th>
                      <th>Dict</th>
                      <th>Hier</th>
                      <th>Total</th>
                      <th>% Model</th>
                    </tr>
                  </thead>
                  <tbody>
                    {filteredColumns.slice(0, 500).map((c) => (
                      <tr key={`${c.table_name}.${c.column_name}`}>
                        <td>{c.table_name}</td>
                        <td style={{ fontWeight: 600 }}>{c.column_name}</td>
                        <td>{c.data_type}</td>
                        <td>{c.encoding}</td>
                        <td>{c.cardinality.toLocaleString()}</td>
                        <td>{fmtMb(c.data_size_bytes)}</td>
                        <td>{fmtMb(c.dictionary_size_bytes)}</td>
                        <td>{fmtMb(c.hierarchy_size_bytes)}</td>
                        <td style={{ fontWeight: 700 }}>{fmtMb(c.total_size_bytes)}</td>
                        <td>{c.pct_of_model.toFixed(1)}%</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}

              {tab === "relationships" && (
                <table className="data-grid" style={{ width: "100%" }}>
                  <thead>
                    <tr>
                      <th>From (Many)</th>
                      <th>To (One)</th>
                      <th>Active</th>
                      <th>Cross-Filter</th>
                      <th>From Card</th>
                      <th>To Card</th>
                      <th>Missing Keys</th>
                    </tr>
                  </thead>
                  <tbody>
                    {report.relationships.map((r) => (
                      <tr key={r.name}>
                        <td>{r.from_table}[{r.from_column}]</td>
                        <td>{r.to_table}[{r.to_column}]</td>
                        <td>{r.is_active ? "Yes" : "Inactive"}</td>
                        <td style={{ color: r.cross_filtering === "BothDirections" ? "#f59e0b" : undefined }}>
                          {r.cross_filtering}
                        </td>
                        <td>{r.from_cardinality.toLocaleString()}</td>
                        <td>{r.to_cardinality.toLocaleString()}</td>
                        <td style={{ color: r.missing_keys > 0 ? "#ef4444" : undefined }}>{r.missing_keys}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}

              {tab === "diagnostics" && (
                <div style={{ padding: 12, display: "flex", flexDirection: "column", gap: 8 }}>
                  {report.diagnostics.length === 0 && (
                    <div style={{ color: "var(--accent-green)" }}>No major VertiPaq bloat issues detected.</div>
                  )}
                  {report.diagnostics.map((d, idx) => (
                    <div
                      key={idx}
                      style={{
                        padding: 10,
                        borderRadius: 6,
                        border: "1px solid var(--border)",
                        background: d.severity === "high" ? "rgba(239,68,68,0.08)" : "rgba(245,158,11,0.08)",
                      }}
                    >
                      <div style={{ display: "flex", alignItems: "center", gap: 6, fontWeight: 700, fontSize: 13 }}>
                        <AlertTriangle size={14} color={d.severity === "high" ? "#ef4444" : "#f59e0b"} />
                        <span>[{d.severity.toUpperCase()}] {d.category}: {d.object}</span>
                      </div>
                      <div style={{ fontSize: 12, marginTop: 4 }}>{d.message}</div>
                      <div style={{ fontSize: 12, marginTop: 4, color: "var(--text-secondary)" }}>
                        <strong>Fix:</strong> {d.recommendation}
                      </div>
                    </div>
                  ))}
                </div>
              )}
            </div>
          </>
        )}
      </div>
    </div>
  );
};
