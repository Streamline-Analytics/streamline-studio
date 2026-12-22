import React, { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open, save } from "@tauri-apps/plugin-dialog";
import { AlertTriangle, Camera, Copy, Download, FileSpreadsheet, FolderOpen, GitCompare, Globe, History, Info, Maximize2, Minimize2, RefreshCw, X } from "lucide-react";
import { ConnectionProfile, ModelDriftDiff, ModelDriftSnapshot, VertiPaqReport, VpaxDiffReport } from "../types";
import {
  formatTimestamp,
  getLocalTimeZoneShort,
  getStoredTimeDisplayMode,
  setStoredTimeDisplayMode,
  TimeDisplayMode,
} from "../utils/dateTime";

interface Props {
  profile?: ConnectionProfile | null;
  database?: string;
  initialVpaxPath?: string | null;
  onClose: () => void;
  onToast: (msg: string) => void;
}

function fmtMb(bytes: number): string {
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${bytes} B`;
}

function safeTsvCell(v: unknown): string {
  const s = String(v ?? "").replace(/[\t\r\n]+/g, " ");
  return /^[=+\-@]/.test(s) ? `'${s}` : s;
}

export const VertiPaqModal: React.FC<Props> = ({ profile, database, initialVpaxPath, onClose, onToast }) => {
  const [report, setReport] = useState<VertiPaqReport | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [importedFile, setImportedFile] = useState<string | null>(initialVpaxPath ?? null);
  const [tab, setTab] = useState<"tables" | "columns" | "relationships" | "diagnostics" | "diff" | "snapshots">("tables");
  const [diffReport, setDiffReport] = useState<VpaxDiffReport | null>(null);
  const [baselineLabel, setBaselineLabel] = useState<string | null>(null);
  const [snapshots, setSnapshots] = useState<ModelDriftSnapshot[]>([]);
  const [snapBeforeId, setSnapBeforeId] = useState<string>("");
  const [snapAfterId, setSnapAfterId] = useState<string>("");
  const [driftDiff, setDriftDiff] = useState<ModelDriftDiff | null>(null);
  const [snapBusy, setSnapBusy] = useState(false);
  const [timeMode, setTimeMode] = useState<TimeDisplayMode>(() => getStoredTimeDisplayMode());
  const localTzShort = getLocalTimeZoneShort();
  const toggleTimeMode = () => {
    const next: TimeDisplayMode = timeMode === "local" ? "utc" : "local";
    setTimeMode(next);
    setStoredTimeDisplayMode(next);
  };
  const [search, setSearch] = useState("");
  const [withDataStats, setWithDataStats] = useState(false);
  const [maximized, setMaximized] = useState(false);
  const [modalSize, setModalSize] = useState<{ w: number; h: number } | null>(null);
  const modalRef = useRef<HTMLDivElement | null>(null);
  const mountedRef = useRef(true);
  const reqSeqRef = useRef(0);
  const resizeCleanupRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      resizeCleanupRef.current?.();
      resizeCleanupRef.current = null;
    };
  }, []);

  const startResize = (e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    const rect = modalRef.current?.getBoundingClientRect();
    if (!rect) return;
    resizeCleanupRef.current?.();
    const startX = e.clientX;
    const startY = e.clientY;
    const startW = rect.width;
    const startH = rect.height;
    setMaximized(false);
    const onMove = (ev: MouseEvent) => {
      const nextW = Math.max(760, Math.min(window.innerWidth - 24, startW + (ev.clientX - startX) * 2));
      const nextH = Math.max(480, Math.min(window.innerHeight - 24, startH + (ev.clientY - startY) * 2));
      setModalSize({ w: nextW, h: nextH });
    };
    const cleanup = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", cleanup);
      resizeCleanupRef.current = null;
    };
    resizeCleanupRef.current = cleanup;
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", cleanup);
  };

  const loadReport = async (exportPath?: string, includeDataStats = withDataStats) => {
    if (!profile) return;
    const seq = ++reqSeqRef.current;
    setLoading(true);
    setError(null);
    setImportedFile(null);
    setDiffReport(null);
    setBaselineLabel(null);
    setTab((prev) => (prev === "diff" ? "tables" : prev));
    try {
      const rep = await invoke<VertiPaqReport>("dax_vertipaq", {
        profile,
        database: database || profile.database,
        withDataStats: includeDataStats,
        exportVpaxPath: exportPath ?? null,
      });
      if (!mountedRef.current || seq !== reqSeqRef.current) return;
      setReport(rep);
      if (exportPath) {
        onToast(`Exported .vpax archive to ${exportPath}`);
      }
    } catch (e) {
      if (!mountedRef.current || seq !== reqSeqRef.current) return;
      setError(String(e));
    } finally {
      if (mountedRef.current && seq === reqSeqRef.current) {
        setLoading(false);
      }
    }
  };

  const loadSnapshotsList = async () => {
    try {
      const targetModel = (report?.summary.model_name || database || "").trim();
      const rawList = await invoke<ModelDriftSnapshot[]>("dax_list_snapshots", {
        modelFilter: targetModel || null,
      });
      if (!mountedRef.current) return;
      const list = targetModel
        ? rawList.filter((s) => s.model_name.toLowerCase() === targetModel.toLowerCase())
        : rawList;
      setSnapshots(list);
      if (list.length >= 2) {
        setSnapAfterId((cur) => cur || list[0].id);
        setSnapBeforeId((cur) => cur || list[1].id);
      }
    } catch {
      // non-fatal
    }
  };

  const handleCaptureSnapshot = async () => {
    if (!profile) return;
    setSnapBusy(true);
    try {
      const snap = await invoke<ModelDriftSnapshot>("dax_save_snapshot", {
        profile,
        database: database || profile.database || null,
        tmdlPath: null,
      });
      if (!mountedRef.current) return;
      onToast(`Saved Model Drift Snapshot (${snap.id}).`);
      await loadSnapshotsList();
      setTab("snapshots");
    } catch (e) {
      onToast(`Snapshot failed: ${String(e)}`);
    } finally {
      if (mountedRef.current) setSnapBusy(false);
    }
  };

  const handleDiffSnapshots = async () => {
    if (!snapBeforeId || !snapAfterId) return;
    setSnapBusy(true);
    try {
      const diff = await invoke<ModelDriftDiff>("dax_diff_snapshots", {
        beforeId: snapBeforeId,
        afterId: snapAfterId,
      });
      if (!mountedRef.current) return;
      setDriftDiff(diff);
    } catch (e) {
      onToast(`Drift comparison failed: ${String(e)}`);
    } finally {
      if (mountedRef.current) setSnapBusy(false);
    }
  };

  const loadVpaxFile = async (vpaxPath: string) => {
    const seq = ++reqSeqRef.current;
    setLoading(true);
    setError(null);
    setDiffReport(null);
    setBaselineLabel(null);
    setTab((prev) => (prev === "diff" ? "tables" : prev));
    try {
      const rep = await invoke<VertiPaqReport>("dax_import_vpax", { path: vpaxPath });
      if (!mountedRef.current || seq !== reqSeqRef.current) return;
      setReport(rep);
      setImportedFile(vpaxPath);
      const base = vpaxPath.split(/[\\/]/).pop() || vpaxPath;
      onToast(`Opened ${base} (${rep.tables.length} tables, ${rep.columns.length} columns)`);
    } catch (e) {
      if (!mountedRef.current || seq !== reqSeqRef.current) return;
      setError(String(e));
    } finally {
      if (mountedRef.current && seq === reqSeqRef.current) {
        setLoading(false);
      }
    }
  };

  const handleOpenVpax = async () => {
    const selected = await open({
      multiple: false,
      filters: [{ name: "VertiPaq Analyzer Archive (.vpax)", extensions: ["vpax"] }],
    });
    if (selected && typeof selected === "string") {
      await loadVpaxFile(selected);
    }
  };

  useEffect(() => {
    if (initialVpaxPath) {
      void loadVpaxFile(initialVpaxPath);
    } else if (profile) {
      void loadReport();
    }
  }, [initialVpaxPath]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const q = search.trim().toLowerCase();

  const filteredTables = useMemo(() => {
    if (!report) return [];
    return q
      ? report.tables.filter((t) => t.table_name.toLowerCase().includes(q))
      : report.tables;
  }, [report, q]);

  const filteredColumns = useMemo(() => {
    if (!report) return [];
    return q
      ? report.columns.filter(
          (c) =>
            c.table_name.toLowerCase().includes(q) ||
            c.column_name.toLowerCase().includes(q) ||
            c.data_type.toLowerCase().includes(q) ||
            c.encoding.toLowerCase().includes(q)
        )
      : report.columns;
  }, [report, q]);

  const filteredRelationships = useMemo(() => {
    if (!report) return [];
    return q
      ? report.relationships.filter(
          (r) =>
            r.from_table.toLowerCase().includes(q) ||
            r.from_column.toLowerCase().includes(q) ||
            r.to_table.toLowerCase().includes(q) ||
            r.to_column.toLowerCase().includes(q) ||
            r.cross_filtering.toLowerCase().includes(q)
        )
      : report.relationships;
  }, [report, q]);

  const filteredDiagnostics = useMemo(() => {
    if (!report) return [];
    return q
      ? report.diagnostics.filter(
          (d) =>
            d.category.toLowerCase().includes(q) ||
            d.object.toLowerCase().includes(q) ||
            d.message.toLowerCase().includes(q) ||
            d.recommendation.toLowerCase().includes(q)
        )
      : report.diagnostics;
  }, [report, q]);

  const copyCurrentTab = async () => {
    if (!report) return;
    let lines: string[] = [];
    if (tab === "tables") {
      lines = [
        "Table\tRows\tColumns\tData\tDictionary\tHierarchy\tTotal\t% Model\tRI Violations",
        ...filteredTables.map(
          (t) =>
            `${safeTsvCell(t.table_name)}\t${t.row_count}\t${t.columns_count}\t${t.data_size_bytes}\t${t.dictionary_size_bytes}\t${t.hierarchy_size_bytes}\t${t.total_size_bytes}\t${t.pct_of_model}%\t${t.ri_violations}`
        ),
      ];
    } else if (tab === "columns") {
      lines = [
        "Table\tColumn\tType\tEncoding\tCardinality\tData\tDictionary\tHierarchy\tTotal\t% Table\t% Model\tIsAvailableInMDX",
        ...filteredColumns.map(
          (c) =>
            `${safeTsvCell(c.table_name)}\t${safeTsvCell(c.column_name)}\t${safeTsvCell(c.data_type)}\t${safeTsvCell(c.encoding)}\t${c.cardinality}\t${c.data_size_bytes}\t${c.dictionary_size_bytes}\t${c.hierarchy_size_bytes}\t${c.total_size_bytes}\t${c.pct_of_table}%\t${c.pct_of_model}%\t${c.is_available_in_mdx}`
        ),
      ];
    } else if (tab === "relationships") {
      lines = [
        "From\tTo\tActive\tCrossFilter\tFromCard\tToCard\tMissingKeys",
        ...filteredRelationships.map(
          (r) =>
            `${safeTsvCell(`${r.from_table}[${r.from_column}]`)}\t${safeTsvCell(`${r.to_table}[${r.to_column}]`)}\t${r.is_active}\t${safeTsvCell(r.cross_filtering)}\t${r.from_cardinality}\t${r.to_cardinality}\t${r.missing_keys}`
        ),
      ];
    } else if (tab === "diff" && diffReport) {
      lines = [
        "ObjectType\tObject\tStatus\tBeforeBytes\tAfterBytes\tDeltaBytes\tDetail",
        ...diffReport.tables
          .filter((t) => t.status !== "unchanged")
          .map(
            (t) =>
              `Table\t${safeTsvCell(t.table_name)}\t${safeTsvCell(t.status)}\t${t.before_bytes}\t${t.after_bytes}\t${t.bytes_delta}\trows ${t.rows_delta}`
          ),
        ...diffReport.columns
          .filter((c) => c.status !== "unchanged")
          .map(
            (c) =>
              `Column\t${safeTsvCell(`'${c.table_name}'[${c.column_name}]`)}\t${safeTsvCell(c.status)}\t${c.before_bytes}\t${c.after_bytes}\t${c.bytes_delta}\t${safeTsvCell(c.encoding_changed ? `${c.before_encoding}->${c.after_encoding}` : c.after_encoding)}`
          ),
      ];
    } else if (tab === "snapshots") {
      if (driftDiff) {
        lines = [
          "Kind\tTable\tObject\tStatus\tDetail",
          ...driftDiff.table_drifts.map(
            (t) =>
              `Table\t${safeTsvCell(t.table_name)}\t${safeTsvCell(t.table_name)}\t${safeTsvCell(t.status)}\t${t.bytes_delta} bytes / ${t.rows_delta} rows`
          ),
          ...driftDiff.schema_drifts.map(
            (s) =>
              `${safeTsvCell(s.object_type)}\t${safeTsvCell(s.table_name)}\t${safeTsvCell(s.name)}\t${safeTsvCell(s.status)}\t${safeTsvCell(s.detail)}`
          ),
        ];
      } else {
        lines = [
          "SnapshotID\tModel\tCapturedUTC\tSizeBytes\tTables\tMeasures\tRIViolations\tBPAScore",
          ...snapshots.map(
            (s) =>
              `${safeTsvCell(s.id)}\t${safeTsvCell(s.model_name)}\t${safeTsvCell(s.captured_at_utc)}\t${s.total_size_bytes}\t${s.table_count}\t${s.measure_count}\t${s.ri_violations}\t${s.bpa_health_score ?? ""}`
          ),
        ];
      }
    } else {
      lines = [
        "Severity\tCategory\tObject\tMessage\tRecommendation",
        ...filteredDiagnostics.map(
          (d) =>
            `${safeTsvCell(d.severity)}\t${safeTsvCell(d.category)}\t${safeTsvCell(d.object)}\t${safeTsvCell(d.message)}\t${safeTsvCell(d.recommendation)}`
        ),
      ];
    }
    try {
      await navigator.clipboard.writeText(lines.join("\n"));
      onToast(`Copied ${lines.length - 1} rows to clipboard (TSV).`);
    } catch (e) {
      onToast(`Clipboard copy failed: ${String(e)}`);
    }
  };

  const handleExportVpax = async () => {
    if (!profile) return;
    const safeBase = (database || profile.database || "model").replace(/[^a-zA-Z0-9._-]/g, "_");
    const dest = await save({
      defaultPath: `${safeBase}.vpax`,
      filters: [{ name: "VertiPaq Analyzer Archive", extensions: ["vpax"] }],
    });
    if (dest) {
      await loadReport(dest);
    }
  };

  const handleCompareVpax = async () => {
    if (!report) return;
    const selected = await open({
      multiple: false,
      title: "Select Baseline .vpax Archive (Before)",
      filters: [{ name: "VertiPaq Analyzer Archive (.vpax)", extensions: ["vpax"] }],
    });
    if (!selected || typeof selected !== "string") return;
    try {
      const diff = await invoke<VpaxDiffReport>("dax_diff_vpax", {
        beforePath: selected,
        afterPath: null,
        beforeReport: null,
        afterReport: report,
      });
      if (!mountedRef.current) return;
      setDiffReport(diff);
      const base = selected.split(/[\\/]/).pop() || selected;
      setBaselineLabel(base);
      setTab("diff");
      const sign = diff.summary.size_delta_bytes > 0 ? "+" : diff.summary.size_delta_bytes < 0 ? "-" : "";
      onToast(
        `Compared against ${base}: ${sign}${fmtMb(Math.abs(diff.summary.size_delta_bytes))} (${diff.summary.size_delta_pct >= 0 ? "+" : ""}${diff.summary.size_delta_pct}%)`
      );
    } catch (e) {
      onToast(`VPAX comparison failed: ${String(e)}`);
    }
  };

  const handleExportHtmlReport = async () => {
    if (!report) return;
    const safeBase = (report.summary.model_name || "model").replace(/[^a-zA-Z0-9._-]/g, "_");
    const dest = await save({
      defaultPath: `${safeBase}_health_report.html`,
      filters: [{ name: "HTML Client Health Report", extensions: ["html"] }],
    });
    if (!dest) return;
    try {
      await invoke<number>("dax_export_html_report", {
        report: {
          title: `Semantic Model Health Report — ${report.summary.model_name}`,
          model_name: report.summary.model_name,
          generated_at_utc: new Date().toISOString(),
          vertipaq: report,
          bpa: null,
          vpax_diff: diffReport,
        },
        outputPath: dest,
      });
      onToast(`Exported HTML Health Report to ${dest}`);
    } catch (e) {
      onToast(`HTML export failed: ${String(e)}`);
    }
  };

  const isRestMode = report && !report.summary.dmv_only && report.summary.total_size_bytes === 0;

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        ref={modalRef}
        className="modal dax-select-text"
        style={{
          position: "relative",
          width: maximized
            ? "97vw"
            : modalSize
            ? `${modalSize.w}px`
            : "min(1260px, 95vw)",
          height: maximized
            ? "94vh"
            : modalSize
            ? `${modalSize.h}px`
            : "min(820px, 90vh)",
          maxWidth: "98vw",
          maxHeight: "96vh",
          display: "flex",
          flexDirection: "column",
          overflow: "hidden",
        }}
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 10,
            flexWrap: "wrap",
            marginBottom: 12,
          }}
        >
          <div style={{ minWidth: 0 }}>
            <h3 style={{ margin: 0, display: "flex", alignItems: "center", gap: 8 }}>
              <span className="badge badge-power_bi">DAX</span>
              <span>
                VertiPaq Analyzer —{" "}
                {importedFile
                  ? report?.summary.model_name || importedFile.split(/[\\/]/).pop()
                  : database || profile?.database || profile?.name || "Offline .vpax"}
              </span>
            </h3>
            {report && (
              <div style={{ fontSize: 12, color: "var(--text-secondary)", marginTop: 3 }}>
                {importedFile ? (
                  <>
                    Offline archive: <strong>{importedFile.split(/[\\/]/).pop()}</strong> · Collected{" "}
                    {report.summary.collected_at_utc ? (
                      <span title={formatTimestamp(report.summary.collected_at_utc, timeMode).tooltip}>
                        {formatTimestamp(report.summary.collected_at_utc, timeMode).display}
                      </span>
                    ) : (
                      "from .vpax"
                    )}
                  </>
                ) : (
                  <>
                    Collected in {report.summary.collection_ms} ms (
                    {isRestMode
                      ? "Power BI REST INFO.VIEW.*() schema + rowcounts — XMLA capacity required for byte metrics"
                      : report.summary.dmv_only
                      ? "XMLA DMV-only fast scan"
                      : "XMLA DMV + RI data stats"}
                    )
                  </>
                )}
              </div>
            )}
          </div>
          <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
            {profile && (
              <>
                <label style={{ fontSize: 12, display: "flex", alignItems: "center", gap: 5, cursor: "pointer" }}>
                  <input
                    type="checkbox"
                    checked={withDataStats}
                    onChange={(e) => setWithDataStats(e.target.checked)}
                  />
                  Include RI Data Stats
                </label>
                <button className="btn" onClick={() => void loadReport()} disabled={loading}>
                  <RefreshCw size={13} /> {loading ? "Scanning..." : "Refresh"}
                </button>
              </>
            )}
            <button
              className="btn"
              onClick={() => void handleOpenVpax()}
              disabled={loading}
              title="Open an existing .vpax archive offline (Streamline Studio, DAX Studio, or Bravo)"
            >
              <FolderOpen size={13} /> Open .vpax
            </button>
            <button
              className="btn"
              onClick={() => void handleCompareVpax()}
              disabled={!report || loading}
              title="Compare current model against a baseline .vpax archive (Before vs. After Diff)"
            >
              <GitCompare size={13} /> Compare .vpax
            </button>
            <button
              className="btn"
              onClick={() => void handleExportHtmlReport()}
              disabled={!report || loading}
              title="Export self-contained print-to-PDF HTML Client Health Report"
            >
              <FileSpreadsheet size={13} /> HTML Report
            </button>
            <button
              className="btn"
              onClick={() => void copyCurrentTab()}
              disabled={!report}
              title="Copy active tab rows to clipboard (TSV)"
            >
              <Copy size={13} /> Copy TSV
            </button>
            {profile && !importedFile && (
              <>
                <button
                  className="btn"
                  onClick={() => void handleCaptureSnapshot()}
                  disabled={loading || snapBusy}
                  title="Capture a lightweight timestamped Model Memory & Schema Drift Snapshot"
                >
                  <Camera size={13} /> Save Snapshot
                </button>
                <button className="btn btn-primary" onClick={() => void handleExportVpax()} disabled={loading}>
                  <Download size={13} /> Export .vpax
                </button>
              </>
            )}
            <button
              className="btn btn-ghost"
              onClick={() => setMaximized((m) => !m)}
              title={maximized ? "Restore size" : "Maximize window"}
            >
              {maximized ? <Minimize2 size={14} /> : <Maximize2 size={14} />}
            </button>
            <button className="btn btn-ghost" onClick={onClose} title="Close (Esc)">
              <X size={15} />
            </button>
          </div>
        </div>

        {error && (
          <div
            style={{
              padding: "10px 12px",
              borderRadius: 6,
              background: "rgba(239, 68, 68, 0.12)",
              border: "1px solid rgba(239, 68, 68, 0.35)",
              color: "var(--accent-red)",
              fontSize: 12,
              marginBottom: 10,
            }}
          >
            {error}
          </div>
        )}

        {loading && !report && (
          <div
            style={{
              flex: 1,
              display: "flex",
              flexDirection: "column",
              alignItems: "center",
              justifyContent: "center",
              gap: 10,
              color: "var(--text-secondary)",
            }}
          >
            <RefreshCw size={22} />
            <div>Scanning Semantic Model metadata &amp; VertiPaq storage structures...</div>
          </div>
        )}

        {report && (
          <>
            {isRestMode && (
              <div
                style={{
                  padding: "8px 12px",
                  borderRadius: 6,
                  background: "rgba(56, 189, 248, 0.1)",
                  border: "1px solid rgba(56, 189, 248, 0.3)",
                  color: "var(--text-primary)",
                  fontSize: 12,
                  marginBottom: 10,
                  display: "flex",
                  alignItems: "flex-start",
                  gap: 8,
                }}
              >
                <Info size={15} color="var(--dax-fe)" style={{ flexShrink: 0, marginTop: 1 }} />
                <div>
                  <strong>Power BI REST Metadata Mode:</strong> Table row counts, columns, measures, relationships &amp; model diagnostics are live via <code>INFO.VIEW.*()</code> + <code>COUNTROWS</code>. Dictionary/segment byte sizes &amp; encoding require direct XMLA storage DMVs (use <strong>Entra Browser SSO</strong> on a Fabric/Premium capacity with XMLA enabled — see <em>Diagnostics</em> tab for details).
                </div>
              </div>
            )}
            <div className="vp-kpi-grid">
              <div className="vp-kpi-card">
                <div className="vp-kpi-label">Total Model Size</div>
                <div className="vp-kpi-val" style={{ color: "var(--accent-power_bi)" }}>
                  {isRestMode ? "XMLA req." : fmtMb(report.summary.total_size_bytes)}
                </div>
              </div>
              <div className="vp-kpi-card">
                <div className="vp-kpi-label">Tables / Columns</div>
                <div className="vp-kpi-val">
                  {report.summary.table_count.toLocaleString()} / {report.summary.column_count.toLocaleString()}
                </div>
              </div>
              <div className="vp-kpi-card">
                <div className="vp-kpi-label">Measures</div>
                <div className="vp-kpi-val">{report.summary.measure_count.toLocaleString()}</div>
              </div>
              <div className="vp-kpi-card">
                <div className="vp-kpi-label">Max Table Rows</div>
                <div className="vp-kpi-val">{report.summary.max_table_rows.toLocaleString()}</div>
              </div>
              <div className="vp-kpi-card">
                <div className="vp-kpi-label">Diagnostics</div>
                <div
                  className="vp-kpi-val"
                  style={{
                    color: report.diagnostics.some((d) =>
                      ["high", "medium", "warning", "error"].includes(d.severity.toLowerCase())
                    )
                      ? "var(--dax-warn)"
                      : "var(--accent-green)",
                  }}
                >
                  {report.diagnostics.length}{" "}
                  {report.diagnostics.length === 1 ? "finding" : "findings"}
                </div>
              </div>
            </div>

            <div style={{ display: "flex", alignItems: "center", gap: 6, marginBottom: 8, flexWrap: "wrap" }}>
              {(["tables", "columns", "relationships", "diagnostics"] as const).map((t) => (
                <button
                  key={t}
                  className={`output-tab ${tab === t ? "active" : ""}`}
                  onClick={() => setTab(t)}
                >
                  {t === "tables" && `Tables (${filteredTables.length})`}
                  {t === "columns" && `Columns (${filteredColumns.length})`}
                  {t === "relationships" && `Relationships (${filteredRelationships.length})`}
                  {t === "diagnostics" && `Diagnostics (${filteredDiagnostics.length})`}
                </button>
              ))}
              <button
                className={`output-tab ${tab === "snapshots" ? "active" : ""}`}
                onClick={() => {
                  setTab("snapshots");
                  void loadSnapshotsList();
                }}
              >
                <History size={11} style={{ marginRight: 4, verticalAlign: -1 }} />
                Drift Snapshots {snapshots.length > 0 ? `(${snapshots.length})` : ""}
              </button>
              {diffReport && (
                <button
                  className={`output-tab ${tab === "diff" ? "active" : ""}`}
                  onClick={() => setTab("diff")}
                >
                  Before/After Diff ({diffReport.summary.size_delta_pct >= 0 ? "+" : ""}{diffReport.summary.size_delta_pct}%)
                </button>
              )}
              <input
                className="text-input"
                style={{ marginLeft: "auto", width: 240, height: 28 }}
                placeholder="Filter tables, columns, diagnostics..."
                value={search}
                onChange={(e) => setSearch(e.target.value)}
              />
            </div>

            <div
              className="grid-wrap"
              style={{ flex: 1, minHeight: 0, overflow: "auto", border: "1px solid var(--border)", borderRadius: 6 }}
            >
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
                      <th>RI Violations</th>
                    </tr>
                  </thead>
                  <tbody>
                    {filteredTables.map((t) => (
                      <tr key={t.table_name}>
                        <td style={{ fontWeight: 600 }}>{t.table_name}</td>
                        <td>{t.row_count.toLocaleString()}</td>
                        <td>{t.columns_count}</td>
                        <td>{isRestMode ? "—" : fmtMb(t.data_size_bytes)}</td>
                        <td>{isRestMode ? "—" : fmtMb(t.dictionary_size_bytes)}</td>
                        <td>{isRestMode ? "—" : fmtMb(t.hierarchy_size_bytes)}</td>
                        <td style={{ fontWeight: 700 }}>{isRestMode ? "—" : fmtMb(t.total_size_bytes)}</td>
                        <td>
                          {isRestMode ? (
                            <span style={{ color: "var(--text-muted)" }}>—</span>
                          ) : (
                            <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                              <div
                                style={{
                                  width: 44,
                                  height: 6,
                                  borderRadius: 3,
                                  background: "var(--border)",
                                  overflow: "hidden",
                                  flexShrink: 0,
                                }}
                              >
                                <div
                                  style={{
                                    width: `${Math.min(100, Math.max(2, t.pct_of_model))}%`,
                                    height: "100%",
                                    background: "var(--accent-power_bi)",
                                  }}
                                />
                              </div>
                              <span>{t.pct_of_model.toFixed(1)}%</span>
                            </div>
                          )}
                        </td>
                        <td style={{ color: t.ri_violations > 0 ? "var(--accent-red)" : undefined }}>
                          {isRestMode ? "—" : t.ri_violations}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}

              {tab === "columns" && (
                <>
                  {filteredColumns.length > 500 && (
                    <div
                      style={{
                        padding: "6px 10px",
                        fontSize: 11,
                        color: "var(--text-secondary)",
                        background: "var(--bg-elevated)",
                        borderBottom: "1px solid var(--border)",
                      }}
                    >
                      Showing top 500 of {filteredColumns.length.toLocaleString()} columns (use filter or Copy TSV / Export .vpax for all columns).
                    </div>
                  )}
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
                          <td>{isRestMode ? "—" : c.encoding}</td>
                          <td>{isRestMode && c.cardinality === 0 ? "—" : c.cardinality.toLocaleString()}</td>
                          <td>{isRestMode ? "—" : fmtMb(c.data_size_bytes)}</td>
                          <td>{isRestMode ? "—" : fmtMb(c.dictionary_size_bytes)}</td>
                          <td>{isRestMode ? "—" : fmtMb(c.hierarchy_size_bytes)}</td>
                          <td style={{ fontWeight: 700 }}>{isRestMode ? "—" : fmtMb(c.total_size_bytes)}</td>
                          <td>
                            {isRestMode ? (
                              <span style={{ color: "var(--text-muted)" }}>—</span>
                            ) : (
                              <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                                <div
                                  style={{
                                    width: 40,
                                    height: 6,
                                    borderRadius: 3,
                                    background: "var(--border)",
                                    overflow: "hidden",
                                    flexShrink: 0,
                                  }}
                                >
                                  <div
                                    style={{
                                      width: `${Math.min(100, Math.max(2, c.pct_of_model))}%`,
                                      height: "100%",
                                      background: "var(--accent-power_bi)",
                                    }}
                                  />
                                </div>
                                <span>{c.pct_of_model.toFixed(1)}%</span>
                              </div>
                            )}
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </>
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
                    {filteredRelationships.map((r, idx) => (
                      <tr key={`${r.name || idx}-${r.from_table}-${r.from_column}-${r.to_table}-${r.to_column}`}>
                        <td>
                          {r.from_table}[{r.from_column}]
                        </td>
                        <td>
                          {r.to_table}[{r.to_column}]
                        </td>
                        <td>{r.is_active ? "Yes" : "Inactive"}</td>
                        <td
                          style={{
                            color: r.cross_filtering === "BothDirections" ? "var(--dax-warn)" : undefined,
                            fontWeight: r.cross_filtering === "BothDirections" ? 600 : undefined,
                          }}
                        >
                          {r.cross_filtering}
                        </td>
                        <td>{isRestMode && r.from_cardinality === 0 ? "—" : r.from_cardinality.toLocaleString()}</td>
                        <td>{isRestMode && r.to_cardinality === 0 ? "—" : r.to_cardinality.toLocaleString()}</td>
                        <td style={{ color: r.missing_keys > 0 ? "var(--accent-red)" : undefined }}>
                          {isRestMode && r.missing_keys === 0 ? "—" : r.missing_keys}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}

              {tab === "diagnostics" && (
                <div style={{ padding: 12, display: "flex", flexDirection: "column", gap: 8 }}>
                  {filteredDiagnostics.length === 0 && (
                    <div style={{ color: "var(--accent-green)" }}>No matching VertiPaq diagnostics found.</div>
                  )}
                  {filteredDiagnostics.map((d, idx) => {
                    const isHigh = d.severity === "high";
                    const isInfo = d.severity === "info";
                    return (
                      <div
                        key={idx}
                        style={{
                          padding: "10px 12px",
                          borderRadius: 6,
                          border: "1px solid var(--border)",
                          background: isHigh
                            ? "rgba(239, 68, 68, 0.08)"
                            : isInfo
                            ? "rgba(56, 189, 248, 0.08)"
                            : "rgba(245, 158, 11, 0.08)",
                        }}
                      >
                        <div style={{ display: "flex", alignItems: "center", gap: 6, fontWeight: 700, fontSize: 13 }}>
                          {isInfo ? (
                            <Info size={14} color="var(--dax-fe)" />
                          ) : (
                            <AlertTriangle
                              size={14}
                              color={isHigh ? "var(--accent-red)" : "var(--dax-warn)"}
                            />
                          )}
                          <span>
                            [{d.severity.toUpperCase()}] {d.category}: {d.object}
                          </span>
                        </div>
                        <div style={{ fontSize: 12, marginTop: 4 }}>{d.message}</div>
                        <div style={{ fontSize: 12, marginTop: 4, color: "var(--text-secondary)" }}>
                          <strong>Fix:</strong> {d.recommendation}
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}

              {tab === "diff" && diffReport && (
                <div style={{ padding: 14, display: "flex", flexDirection: "column", gap: 14 }}>
                  <div style={{ display: "grid", gridTemplateColumns: "repeat(4, minmax(0, 1fr))", gap: 10 }}>
                    <div className="vp-kpi-card">
                      <div className="vp-kpi-label">Size Delta vs. {baselineLabel || "Baseline"}</div>
                      <div
                        className="vp-kpi-val"
                        style={{
                          color: diffReport.summary.size_delta_bytes <= 0 ? "var(--accent-green)" : "var(--accent-red)",
                        }}
                      >
                        {diffReport.summary.size_delta_bytes > 0 ? "+" : diffReport.summary.size_delta_bytes < 0 ? "-" : ""}
                        {fmtMb(Math.abs(diffReport.summary.size_delta_bytes))} ({diffReport.summary.size_delta_pct >= 0 ? "+" : ""}
                        {diffReport.summary.size_delta_pct}%)
                      </div>
                    </div>
                    <div className="vp-kpi-card">
                      <div className="vp-kpi-label">Before → After</div>
                      <div className="vp-kpi-val" style={{ fontSize: 15 }}>
                        {fmtMb(diffReport.summary.before_size_bytes)} → {fmtMb(diffReport.summary.after_size_bytes)}
                      </div>
                    </div>
                    <div className="vp-kpi-card">
                      <div className="vp-kpi-label">Diagnostics Resolved / Added</div>
                      <div className="vp-kpi-val" style={{ fontSize: 16 }}>
                        <span style={{ color: "var(--accent-green)" }}>-{diffReport.summary.diagnostics_resolved}</span>
                        {" / "}
                        <span style={{ color: diffReport.summary.diagnostics_added > 0 ? "var(--accent-red)" : "var(--text-secondary)" }}>
                          +{diffReport.summary.diagnostics_added}
                        </span>
                      </div>
                    </div>
                    <div className="vp-kpi-card">
                      <div className="vp-kpi-label">Measures Changed</div>
                      <div className="vp-kpi-val">{diffReport.measures.length}</div>
                    </div>
                  </div>

                  <div>
                    <div style={{ fontWeight: 700, fontSize: 12, marginBottom: 6, color: "var(--text-secondary)" }}>
                      TABLE SIZE DELTAS
                    </div>
                    <table className="data-grid" style={{ width: "100%" }}>
                      <thead>
                        <tr>
                          <th>Table</th>
                          <th>Status</th>
                          <th>Before</th>
                          <th>After</th>
                          <th>Size Delta</th>
                          <th>Rows Delta</th>
                        </tr>
                      </thead>
                      <tbody>
                        {diffReport.tables
                          .filter((t) => t.status !== "unchanged" && (!q || t.table_name.toLowerCase().includes(q)))
                          .map((t) => (
                          <tr key={t.table_name}>
                            <td>{t.table_name}</td>
                            <td>{t.status}</td>
                            <td>{fmtMb(t.before_bytes)}</td>
                            <td>{fmtMb(t.after_bytes)}</td>
                            <td style={{ color: t.bytes_delta <= 0 ? "var(--accent-green)" : "var(--accent-red)", fontWeight: 600 }}>
                              {t.bytes_delta > 0 ? "+" : t.bytes_delta < 0 ? "-" : ""}
                              {fmtMb(Math.abs(t.bytes_delta))} ({t.bytes_delta_pct >= 0 ? "+" : ""}{t.bytes_delta_pct}%)
                            </td>
                            <td>{t.rows_delta >= 0 ? `+${t.rows_delta.toLocaleString()}` : t.rows_delta.toLocaleString()}</td>
                          </tr>
                        ))}
                        {diffReport.tables.filter((t) => t.status !== "unchanged" && (!q || t.table_name.toLowerCase().includes(q))).length === 0 && (
                          <tr>
                            <td colSpan={6} style={{ textAlign: "center", color: "var(--text-secondary)", padding: 12 }}>
                              No table changes match the current filter.
                            </td>
                          </tr>
                        )}
                      </tbody>
                    </table>
                  </div>

                  <div>
                    <div style={{ fontWeight: 700, fontSize: 12, marginBottom: 6, color: "var(--text-secondary)" }}>
                      TOP COLUMN DELTAS &amp; ENCODING CHANGES
                    </div>
                    <table className="data-grid" style={{ width: "100%" }}>
                      <thead>
                        <tr>
                          <th>Column</th>
                          <th>Status</th>
                          <th>Encoding</th>
                          <th>Before</th>
                          <th>After</th>
                          <th>Delta</th>
                          <th>Cardinality Delta</th>
                        </tr>
                      </thead>
                      <tbody>
                        {diffReport.columns
                          .filter(
                            (c) =>
                              c.status !== "unchanged" &&
                              (!q ||
                                c.table_name.toLowerCase().includes(q) ||
                                c.column_name.toLowerCase().includes(q) ||
                                c.after_encoding.toLowerCase().includes(q))
                          )
                          .slice(0, 40)
                          .map((c) => (
                          <tr key={`${c.table_name}.${c.column_name}`}>
                            <td style={{ fontFamily: "var(--font-mono)" }}>'{c.table_name}'[{c.column_name}]</td>
                            <td>{c.status}</td>
                            <td style={{ color: c.encoding_changed ? "var(--accent-warn)" : undefined }}>
                              {c.encoding_changed ? `${c.before_encoding} → ${c.after_encoding}` : c.after_encoding || c.before_encoding}
                            </td>
                            <td>{fmtMb(c.before_bytes)}</td>
                            <td>{fmtMb(c.after_bytes)}</td>
                            <td style={{ color: c.bytes_delta <= 0 ? "var(--accent-green)" : "var(--accent-red)", fontWeight: 600 }}>
                              {c.bytes_delta > 0 ? "+" : c.bytes_delta < 0 ? "-" : ""}
                              {fmtMb(Math.abs(c.bytes_delta))}
                            </td>
                            <td>{c.cardinality_delta >= 0 ? `+${c.cardinality_delta.toLocaleString()}` : c.cardinality_delta.toLocaleString()}</td>
                          </tr>
                        ))}
                        {diffReport.columns.filter(
                          (c) =>
                            c.status !== "unchanged" &&
                            (!q ||
                              c.table_name.toLowerCase().includes(q) ||
                              c.column_name.toLowerCase().includes(q) ||
                              c.after_encoding.toLowerCase().includes(q))
                        ).length === 0 && (
                          <tr>
                            <td colSpan={7} style={{ textAlign: "center", color: "var(--text-secondary)", padding: 12 }}>
                              No column deltas match the current filter.
                            </td>
                          </tr>
                        )}
                      </tbody>
                    </table>
                  </div>

                  {diffReport.measures.length > 0 && (
                    <div>
                      <div style={{ fontWeight: 700, fontSize: 12, marginBottom: 6, color: "var(--text-secondary)" }}>
                        MEASURE EXPRESSION CHANGES ({diffReport.measures.length})
                      </div>
                      <table className="data-grid data-grid-wrap-cells" style={{ width: "100%" }}>
                        <thead>
                          <tr>
                            <th>Measure</th>
                            <th>Status</th>
                            <th>Before</th>
                            <th>After</th>
                          </tr>
                        </thead>
                        <tbody>
                          {diffReport.measures
                            .filter(
                              (m) =>
                                !q ||
                                m.table_name.toLowerCase().includes(q) ||
                                m.measure_name.toLowerCase().includes(q)
                            )
                            .map((m) => (
                            <tr key={`${m.table_name}.${m.measure_name}`}>
                              <td style={{ fontFamily: "var(--font-mono)" }}>'{m.table_name}'[{m.measure_name}]</td>
                              <td>{m.status}</td>
                              <td style={{ fontFamily: "var(--font-mono)", fontSize: 11, whiteSpace: "pre-wrap" }}>{m.before_expression || "—"}</td>
                              <td style={{ fontFamily: "var(--font-mono)", fontSize: 11, whiteSpace: "pre-wrap" }}>{m.after_expression || "—"}</td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                    </div>
                  )}
                </div>
              )}

              {tab === "snapshots" && (
                <div style={{ display: "flex", flexDirection: "column", gap: 12, padding: 4 }}>
                  <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                    <select
                      className="select-input"
                      style={{ minWidth: 220 }}
                      value={snapBeforeId}
                      onChange={(e) => setSnapBeforeId(e.target.value)}
                    >
                      <option value="">Baseline Snapshot...</option>
                      {snapshots.map((s) => (
                        <option key={s.id} value={s.id}>
                          {formatTimestamp(s.captured_at_utc, timeMode).display} · {fmtMb(s.total_size_bytes)} (BPA {s.bpa_health_score ?? "—"})
                        </option>
                      ))}
                    </select>
                    <span style={{ color: "var(--text-muted)", fontWeight: 700 }}>→</span>
                    <select
                      className="select-input"
                      style={{ minWidth: 220 }}
                      value={snapAfterId}
                      onChange={(e) => setSnapAfterId(e.target.value)}
                    >
                      <option value="">Target Snapshot...</option>
                      {snapshots.map((s) => (
                        <option key={s.id} value={s.id}>
                          {formatTimestamp(s.captured_at_utc, timeMode).display} · {fmtMb(s.total_size_bytes)} (BPA {s.bpa_health_score ?? "—"})
                        </option>
                      ))}
                    </select>
                    <button
                      className="btn btn-primary"
                      disabled={!snapBeforeId || !snapAfterId || snapBusy}
                      onClick={() => void handleDiffSnapshots()}
                    >
                      <GitCompare size={12} /> Compare Drift
                    </button>
                    <button
                      className="btn"
                      onClick={toggleTimeMode}
                      title={`Switch between PC local time (${localTzShort}) and UTC`}
                    >
                      <Globe size={12} /> {timeMode === "local" ? `Local (${localTzShort})` : "UTC"}
                    </button>
                  </div>

                  {snapshots.length === 0 ? (
                    <div style={{ padding: 24, textAlign: "center", color: "var(--text-secondary)", fontSize: 12.5 }}>
                      No snapshots saved yet for this model. Click <strong>Save Snapshot</strong> above to capture a baseline for tracking memory growth and schema/DAX drift over time.
                    </div>
                  ) : driftDiff ? (
                    <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                      <div style={{ display: "flex", gap: 10, flexWrap: "wrap", fontSize: 12 }}>
                        <span className="badge">
                          Size Delta: {driftDiff.size_delta_bytes >= 0 ? "+" : "-"}
                          {fmtMb(Math.abs(driftDiff.size_delta_bytes))} ({driftDiff.size_delta_pct >= 0 ? "+" : ""}
                          {driftDiff.size_delta_pct.toFixed(1)}%)
                        </span>
                        {driftDiff.bpa_score_delta !== null && (
                          <span className="badge">
                            BPA Delta: {driftDiff.bpa_score_delta >= 0 ? "+" : ""}
                            {driftDiff.bpa_score_delta}
                          </span>
                        )}
                        <span className="badge">Table Changes: {driftDiff.table_drifts.length}</span>
                        <span className="badge">Schema / DAX Changes: {driftDiff.schema_drifts.length}</span>
                      </div>
                      {driftDiff.table_drifts.length > 0 && (
                        <table className="data-grid" style={{ width: "100%" }}>
                          <thead>
                            <tr>
                              <th>Table</th>
                              <th>Status</th>
                              <th>Before Size</th>
                              <th>After Size</th>
                              <th>Size Delta</th>
                              <th>Before Rows</th>
                              <th>After Rows</th>
                              <th>Rows Delta</th>
                            </tr>
                          </thead>
                          <tbody>
                            {driftDiff.table_drifts.map((t, i) => (
                              <tr key={`${t.table_name}-${i}`}>
                                <td style={{ fontFamily: "var(--font-mono)" }}>{t.table_name}</td>
                                <td>{t.status}</td>
                                <td>{fmtMb(t.before_bytes)}</td>
                                <td>{fmtMb(t.after_bytes)}</td>
                                <td
                                  style={{
                                    color:
                                      t.bytes_delta > 0
                                        ? "var(--accent-red)"
                                        : t.bytes_delta < 0
                                        ? "var(--accent-green)"
                                        : "var(--text-secondary)",
                                    fontWeight: 600,
                                  }}
                                >
                                  {t.bytes_delta >= 0 ? "+" : "-"}
                                  {fmtMb(Math.abs(t.bytes_delta))}
                                </td>
                                <td>{t.before_rows.toLocaleString()}</td>
                                <td>{t.after_rows.toLocaleString()}</td>
                                <td>
                                  {t.rows_delta >= 0 ? "+" : ""}
                                  {t.rows_delta.toLocaleString()}
                                </td>
                              </tr>
                            ))}
                          </tbody>
                        </table>
                      )}
                      {driftDiff.schema_drifts.length > 0 && (
                        <table className="data-grid" style={{ width: "100%" }}>
                          <thead>
                            <tr>
                              <th>Type</th>
                              <th>Table</th>
                              <th>Name</th>
                              <th>Status</th>
                              <th>Detail</th>
                            </tr>
                          </thead>
                          <tbody>
                            {driftDiff.schema_drifts.map((d, i) => (
                              <tr key={i}>
                                <td>{d.object_type}</td>
                                <td>{d.table_name}</td>
                                <td style={{ fontFamily: "var(--font-mono)" }}>{d.name}</td>
                                <td>{d.status}</td>
                                <td>{d.detail}</td>
                              </tr>
                            ))}
                          </tbody>
                        </table>
                      )}
                    </div>
                  ) : (
                    <table className="data-grid" style={{ width: "100%" }}>
                      <thead>
                        <tr>
                          <th>Captured ({timeMode === "local" ? localTzShort : "UTC"})</th>
                          <th>Model</th>
                          <th>Size</th>
                          <th>Tables / Cols / Measures</th>
                          <th>BPA Health</th>
                        </tr>
                      </thead>
                      <tbody>
                        {snapshots.map((s) => {
                          const ts = formatTimestamp(s.captured_at_utc, timeMode);
                          return (
                            <tr key={s.id}>
                              <td style={{ fontFamily: "var(--font-mono)", whiteSpace: "nowrap" }} title={ts.tooltip}>
                                {ts.display}
                              </td>
                              <td>{s.model_name}</td>
                              <td>{fmtMb(s.total_size_bytes)}</td>
                              <td>{s.table_count} / {s.column_count} / {s.measure_count}</td>
                              <td>{s.bpa_health_score !== null ? `${s.bpa_health_score}/100` : "—"}</td>
                            </tr>
                          );
                        })}
                      </tbody>
                    </table>
                  )}
                </div>
              )}
            </div>
          </>
        )}
        <div
          className="modal-resize-handle"
          onMouseDown={startResize}
          title="Drag to resize window"
        />
      </div>
    </div>
  );
};
