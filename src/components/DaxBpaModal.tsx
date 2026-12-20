import React, { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open, save } from "@tauri-apps/plugin-dialog";
import {
  AlertCircle,
  AlertTriangle,
  Copy,
  Download,
  FileCode2,
  FolderOpen,
  Info,
  RefreshCw,
  ShieldCheck,
  X,
} from "lucide-react";
import { BpaReport, ConnectionProfile, TmdlBundle, VertiPaqReport } from "../types";

interface Props {
  profile?: ConnectionProfile | null;
  database?: string;
  initialTmdlPath?: string | null;
  initialVpaxPath?: string | null;
  onClose: () => void;
  onToast: (msg: string) => void;
  onOpenLineageFromTmdl?: (tmdlPath: string) => void;
}

const CATEGORIES = [
  "All",
  "Performance",
  "DAX Expressions",
  "Formatting & UX",
  "Maintenance",
  "Error Prevention",
];

function safeTsvCell(v: unknown): string {
  const s = String(v ?? "").replace(/[\t\r\n]+/g, " ");
  return /^[=+\-@]/.test(s) ? `'${s}` : s;
}

export const DaxBpaModal: React.FC<Props> = ({
  profile,
  database,
  initialTmdlPath,
  initialVpaxPath,
  onClose,
  onToast,
  onOpenLineageFromTmdl,
}) => {
  const [report, setReport] = useState<BpaReport | null>(null);
  const [cachedVertipaq, setCachedVertipaq] = useState<VertiPaqReport | null>(null);
  const [sourceLabel, setSourceLabel] = useState<string>("");
  const [activeTmdlPath, setActiveTmdlPath] = useState<string | null>(initialTmdlPath ?? null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [severityFilter, setSeverityFilter] = useState<"all" | "error" | "warning" | "info">("all");
  const [categoryFilter, setCategoryFilter] = useState<string>("All");
  const [search, setSearch] = useState("");
  const mountedRef = useRef(true);
  const reqSeqRef = useRef(0);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
      if (e.defaultPrevented) return;
      e.preventDefault();
      onClose();
    }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const runLive = async () => {
    if (!profile) return;
    const seq = ++reqSeqRef.current;
    setLoading(true);
    setError(null);
    setActiveTmdlPath(null);
    try {
      const rep = await invoke<BpaReport>("dax_bpa", {
        profile,
        database: database || profile.database,
        vpaxPath: null,
        tmdlPath: null,
        minSeverity: null,
      });
      if (!mountedRef.current || seq !== reqSeqRef.current) return;
      setReport(rep);
      setCachedVertipaq(null);
      setSourceLabel(`Live Model · ${database || profile.database || rep.model_name}`);
    } catch (e) {
      if (!mountedRef.current || seq !== reqSeqRef.current) return;
      setError(String(e));
    } finally {
      if (mountedRef.current && seq === reqSeqRef.current) setLoading(false);
    }
  };

  const runOnTmdl = async (tmdlPath: string) => {
    const seq = ++reqSeqRef.current;
    setLoading(true);
    setError(null);
    try {
      const bundle = await invoke<TmdlBundle>("dax_load_tmdl", { path: tmdlPath });
      if (!mountedRef.current || seq !== reqSeqRef.current) return;
      setReport(bundle.bpa);
      setCachedVertipaq(bundle.vertipaq);
      setActiveTmdlPath(tmdlPath);
      const base = tmdlPath.split(/[\\/]/).pop() || tmdlPath;
      setSourceLabel(`Offline PBIP / TMDL · ${base}`);
      onToast(`Scanned TMDL model '${bundle.bpa.model_name}' (${bundle.bpa.findings.length} findings).`);
    } catch (e) {
      if (!mountedRef.current || seq !== reqSeqRef.current) return;
      setError(String(e));
    } finally {
      if (mountedRef.current && seq === reqSeqRef.current) setLoading(false);
    }
  };

  const runOnVpax = async (vpaxPath: string) => {
    const seq = ++reqSeqRef.current;
    setLoading(true);
    setError(null);
    setActiveTmdlPath(null);
    try {
      const [rep, vp] = await Promise.all([
        invoke<BpaReport>("dax_bpa", {
          profile: null,
          database: null,
          vpaxPath,
          tmdlPath: null,
          minSeverity: null,
        }),
        invoke<VertiPaqReport>("dax_import_vpax", { path: vpaxPath }),
      ]);
      if (!mountedRef.current || seq !== reqSeqRef.current) return;
      setReport(rep);
      setCachedVertipaq(vp);
      const base = vpaxPath.split(/[\\/]/).pop() || vpaxPath;
      setSourceLabel(`Offline .vpax · ${base}`);
      onToast(`Analyzed ${base} (${rep.findings.length} BPA findings).`);
    } catch (e) {
      if (!mountedRef.current || seq !== reqSeqRef.current) return;
      setError(String(e));
    } finally {
      if (mountedRef.current && seq === reqSeqRef.current) setLoading(false);
    }
  };

  useEffect(() => {
    if (initialTmdlPath) {
      void runOnTmdl(initialTmdlPath);
    } else if (initialVpaxPath) {
      void runOnVpax(initialVpaxPath);
    } else if (profile) {
      void runLive();
    }
  }, [initialTmdlPath, initialVpaxPath]);

  const handleBrowseTmdl = async () => {
    const selected = await open({
      directory: true,
      multiple: false,
      title: "Select .SemanticModel or PBIP folder",
    });
    if (selected && typeof selected === "string") {
      await runOnTmdl(selected);
    }
  };

  const handleBrowseVpax = async () => {
    const selected = await open({
      multiple: false,
      filters: [{ name: "VertiPaq Analyzer Archive (.vpax)", extensions: ["vpax"] }],
    });
    if (selected && typeof selected === "string") {
      await runOnVpax(selected);
    }
  };

  const handleExportHtml = async () => {
    if (!report) return;
    const safeBase = (report.model_name || "model").replace(/[^a-zA-Z0-9._-]/g, "_");
    const dest = await save({
      defaultPath: `${safeBase}_bpa_health_report.html`,
      filters: [{ name: "HTML Audit Report", extensions: ["html"] }],
    });
    if (!dest) return;
    try {
      await invoke<number>("dax_export_html_report", {
        report: {
          title: `Semantic Model Health Report — ${report.model_name}`,
          model_name: report.model_name,
          generated_at_utc: new Date().toISOString(),
          vertipaq: cachedVertipaq,
          bpa: report,
          vpax_diff: null,
        },
        outputPath: dest,
      });
      onToast(`Exported HTML Health Report to ${dest}`);
    } catch (e) {
      onToast(`HTML export failed: ${String(e)}`);
    }
  };

  const filteredFindings = useMemo(() => {
    if (!report) return [];
    const q = search.trim().toLowerCase();
    return report.findings.filter((f) => {
      if (severityFilter !== "all" && f.severity !== severityFilter) return false;
      if (categoryFilter !== "All" && f.category !== categoryFilter) return false;
      if (!q) return true;
      return (
        f.rule_id.toLowerCase().includes(q) ||
        f.rule_name.toLowerCase().includes(q) ||
        f.object_name.toLowerCase().includes(q) ||
        f.message.toLowerCase().includes(q) ||
        f.recommendation.toLowerCase().includes(q)
      );
    });
  }, [report, severityFilter, categoryFilter, search]);

  const copyTsv = async () => {
    if (!report) return;
    const rows = [
      "Severity\tCategory\tRuleId\tRuleName\tObjectType\tObject\tMessage\tRecommendation",
      ...filteredFindings.map(
        (f) =>
          `${safeTsvCell(f.severity)}\t${safeTsvCell(f.category)}\t${safeTsvCell(f.rule_id)}\t${safeTsvCell(f.rule_name)}\t${safeTsvCell(f.object_type)}\t${safeTsvCell(f.object_name)}\t${safeTsvCell(f.message)}\t${safeTsvCell(f.recommendation)}`
      ),
    ];
    try {
      await navigator.clipboard.writeText(rows.join("\n"));
      onToast(`Copied ${filteredFindings.length} BPA findings to clipboard (TSV).`);
    } catch (e) {
      onToast(`Copy failed: ${String(e)}`);
    }
  };

  const scoreColor =
    !report
      ? "var(--text-muted)"
      : report.health_score >= 85
      ? "var(--accent-green)"
      : report.health_score >= 65
      ? "var(--accent-warn)"
      : "var(--accent-red)";

  const circ = 2 * Math.PI * 28;
  const scoreFill = report ? (report.health_score / 100) * circ : 0;

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        className="modal dax-select-text"
        style={{ width: "min(1160px, 94vw)", height: "min(820px, 90vh)", padding: 0, display: "flex", flexDirection: "column" }}
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="modal-header" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10, padding: "14px 18px", borderBottom: "1px solid var(--border)", flexWrap: "wrap" }}>
          <div style={{ display: "flex", alignItems: "center", gap: 8, minWidth: 0 }}>
            <ShieldCheck size={16} style={{ color: "var(--accent-green)", flexShrink: 0 }} />
            <span style={{ fontWeight: 700, fontSize: 13.5 }}>Best Practice Analyzer (BPA)</span>
            {sourceLabel && (
              <span className="badge" style={{ maxWidth: 340, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                {sourceLabel}
              </span>
            )}
          </div>
          <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
            <button className="btn" onClick={() => void handleBrowseTmdl()} disabled={loading} title="Scan a local Git PBIP / .SemanticModel TMDL folder offline">
              <FileCode2 size={12} /> Open TMDL
            </button>
            <button className="btn" onClick={() => void handleBrowseVpax()} disabled={loading} title="Run BPA offline on a .vpax archive">
              <FolderOpen size={12} /> Open .vpax
            </button>
            {activeTmdlPath && onOpenLineageFromTmdl && (
              <button className="btn" onClick={() => onOpenLineageFromTmdl(activeTmdlPath)} title="Inspect measure dependency graph for this TMDL model">
                Lineage Graph
              </button>
            )}
            {profile && (
              <button className="btn" onClick={() => void runLive()} disabled={loading} title="Re-run BPA against live Semantic Model">
                <RefreshCw size={12} className={loading ? "spin" : ""} /> Live Scan
              </button>
            )}
            <button className="btn" onClick={() => void copyTsv()} disabled={!report}>
              <Copy size={12} /> Copy TSV
            </button>
            <button className="btn btn-primary" onClick={() => void handleExportHtml()} disabled={!report}>
              <Download size={12} /> HTML Report
            </button>
            <button className="btn btn-ghost" onClick={onClose} style={{ padding: "0 6px" }} aria-label="Close">
              <X size={15} />
            </button>
          </div>
        </div>

        <div className="modal-body" style={{ flex: 1, overflow: "hidden", display: "flex", flexDirection: "column", gap: 12, padding: "14px 18px" }}>
          {error && (
            <div style={{ padding: "10px 12px", borderRadius: 8, background: "rgba(248, 113, 113, 0.12)", border: "1px solid var(--accent-red)", color: "var(--accent-red)", fontSize: 12.5 }}>
              {error}
            </div>
          )}

          {loading && (
            <div style={{ flex: 1, display: "flex", alignItems: "center", justifyContent: "center", color: "var(--text-secondary)", fontSize: 13 }}>
              Evaluating 36 Best Practice Analyzer rules...
            </div>
          )}

          {!loading && !report && !error && (
            <div style={{ flex: 1, display: "flex", flexDirection: "column", alignItems: "center", justifyContent: "center", gap: 12, color: "var(--text-secondary)" }}>
              <ShieldCheck size={32} style={{ color: "var(--accent-green)", opacity: 0.75 }} />
              <div style={{ fontSize: 13.5, fontWeight: 600, color: "var(--text-primary)" }}>
                Run 36 Semantic Model Best Practice Rules
              </div>
              <div style={{ fontSize: 12.5, maxWidth: 460, textAlign: "center" }}>
                Scan a live Power BI / Fabric Semantic Model, an offline <code>.vpax</code> archive, or a local Git PBIP / <code>.SemanticModel</code> TMDL folder.
              </div>
              <div style={{ display: "flex", gap: 8 }}>
                {profile && (
                  <button className="btn btn-primary" onClick={() => void runLive()}>
                    Scan Live Model
                  </button>
                )}
                <button className="btn" onClick={() => void handleBrowseTmdl()}>
                  <FileCode2 size={13} /> Open PBIP / TMDL Folder
                </button>
                <button className="btn" onClick={() => void handleBrowseVpax()}>
                  <FolderOpen size={13} /> Open .vpax Archive
                </button>
              </div>
            </div>
          )}

          {!loading && report && (
            <>
              {/* Score & Summary Strip */}
              <div style={{ display: "grid", gridTemplateColumns: "auto repeat(4, minmax(0, 1fr))", gap: 10, alignItems: "center" }}>
                <div style={{ display: "flex", alignItems: "center", gap: 10, padding: "8px 14px", borderRadius: 10, background: "var(--bg-elevated)", border: "1px solid var(--border)" }}>
                  <svg width="68" height="68" viewBox="0 0 68 68" aria-label={`Health Score ${report.health_score}`}>
                    <circle cx="34" cy="34" r="28" fill="none" stroke="var(--border-strong)" strokeWidth="6" />
                    <circle
                      cx="34"
                      cy="34"
                      r="28"
                      fill="none"
                      stroke={scoreColor}
                      strokeWidth="6"
                      strokeDasharray={`${scoreFill.toFixed(1)} ${circ.toFixed(1)}`}
                      strokeLinecap="round"
                      transform="rotate(-90 34 34)"
                    />
                    <text x="34" y="38" textAnchor="middle" fill="var(--text-primary)" fontSize="17" fontWeight="700">
                      {report.health_score}
                    </text>
                  </svg>
                  <div>
                    <div style={{ fontSize: 11, fontWeight: 700, color: "var(--text-muted)", textTransform: "uppercase" }}>Health Score</div>
                    <div style={{ fontSize: 13, fontWeight: 600, color: "var(--text-primary)" }}>{report.model_name}</div>
                    <div style={{ fontSize: 11, color: "var(--text-secondary)" }}>{report.total_rules_evaluated} rules evaluated</div>
                  </div>
                </div>

                <button
                  className="btn"
                  onClick={() => setSeverityFilter(severityFilter === "error" ? "all" : "error")}
                  style={{
                    height: "100%",
                    flexDirection: "column",
                    alignItems: "flex-start",
                    justifyContent: "center",
                    padding: "10px 14px",
                    borderColor: severityFilter === "error" ? "var(--accent-red)" : "var(--border)",
                    background: "var(--bg-elevated)",
                  }}
                >
                  <span style={{ fontSize: 11, color: "var(--accent-red)", fontWeight: 700, display: "flex", alignItems: "center", gap: 4 }}>
                    <AlertCircle size={12} /> ERRORS
                  </span>
                  <span style={{ fontSize: 22, fontWeight: 700, color: "var(--text-primary)" }}>{report.error_count}</span>
                </button>

                <button
                  className="btn"
                  onClick={() => setSeverityFilter(severityFilter === "warning" ? "all" : "warning")}
                  style={{
                    height: "100%",
                    flexDirection: "column",
                    alignItems: "flex-start",
                    justifyContent: "center",
                    padding: "10px 14px",
                    borderColor: severityFilter === "warning" ? "var(--accent-warn)" : "var(--border)",
                    background: "var(--bg-elevated)",
                  }}
                >
                  <span style={{ fontSize: 11, color: "var(--accent-warn)", fontWeight: 700, display: "flex", alignItems: "center", gap: 4 }}>
                    <AlertTriangle size={12} /> WARNINGS
                  </span>
                  <span style={{ fontSize: 22, fontWeight: 700, color: "var(--text-primary)" }}>{report.warning_count}</span>
                </button>

                <button
                  className="btn"
                  onClick={() => setSeverityFilter(severityFilter === "info" ? "all" : "info")}
                  style={{
                    height: "100%",
                    flexDirection: "column",
                    alignItems: "flex-start",
                    justifyContent: "center",
                    padding: "10px 14px",
                    borderColor: severityFilter === "info" ? "var(--accent-sql)" : "var(--border)",
                    background: "var(--bg-elevated)",
                  }}
                >
                  <span style={{ fontSize: 11, color: "var(--accent-sql)", fontWeight: 700, display: "flex", alignItems: "center", gap: 4 }}>
                    <Info size={12} /> INFO
                  </span>
                  <span style={{ fontSize: 22, fontWeight: 700, color: "var(--text-primary)" }}>{report.info_count}</span>
                </button>

                <div
                  style={{
                    height: "100%",
                    display: "flex",
                    flexDirection: "column",
                    justifyContent: "center",
                    padding: "10px 14px",
                    borderRadius: 6,
                    border: "1px solid var(--border)",
                    background: "var(--bg-elevated)",
                  }}
                >
                  <span style={{ fontSize: 11, color: "var(--text-muted)", fontWeight: 700 }}>RULES TRIGGERED</span>
                  <span style={{ fontSize: 22, fontWeight: 700, color: "var(--text-primary)" }}>
                    {report.rules_summary.length}
                    <span style={{ fontSize: 12, fontWeight: 500, color: "var(--text-muted)" }}> / {report.total_rules_evaluated}</span>
                  </span>
                </div>
              </div>

              {/* Filter Bar */}
              <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                <div style={{ display: "flex", gap: 4, flexWrap: "wrap" }}>
                  {CATEGORIES.map((cat) => (
                    <button
                      key={cat}
                      className={`btn ${categoryFilter === cat ? "btn-primary" : ""}`}
                      style={{ height: 26, fontSize: 11.5, padding: "0 10px" }}
                      onClick={() => setCategoryFilter(cat)}
                    >
                      {cat}
                    </button>
                  ))}
                </div>
                <input
                  className="text-input"
                  value={search}
                  onChange={(e) => setSearch(e.target.value)}
                  placeholder="Filter by rule, object, or recommendation..."
                  style={{ marginLeft: "auto", width: 260, height: 28, fontSize: 12 }}
                />
              </div>

              {/* Findings Table */}
              <div style={{ flex: 1, overflow: "auto", border: "1px solid var(--border)", borderRadius: 8 }}>
                <table className="data-grid data-grid-wrap-cells" style={{ width: "100%", borderCollapse: "collapse", fontSize: 12 }}>
                  <thead>
                    <tr style={{ position: "sticky", top: 0, background: "var(--bg-elevated)", zIndex: 1 }}>
                      <th style={{ textAlign: "left", padding: "8px 10px", borderBottom: "1px solid var(--border)", width: 96, whiteSpace: "nowrap" }}>Severity</th>
                      <th style={{ textAlign: "left", padding: "8px 10px", borderBottom: "1px solid var(--border)", width: 130 }}>Category</th>
                      <th style={{ textAlign: "left", padding: "8px 10px", borderBottom: "1px solid var(--border)", width: 240 }}>Object</th>
                      <th style={{ textAlign: "left", padding: "8px 10px", borderBottom: "1px solid var(--border)" }}>Rule &amp; Finding</th>
                      <th style={{ textAlign: "left", padding: "8px 10px", borderBottom: "1px solid var(--border)" }}>Recommendation</th>
                    </tr>
                  </thead>
                  <tbody>
                    {filteredFindings.length === 0 ? (
                      <tr>
                        <td colSpan={5} style={{ padding: 28, textAlign: "center", color: "var(--text-secondary)" }}>
                          {report.findings.length === 0
                            ? "No Best Practice Analyzer findings detected — model passes all 36 rules!"
                            : "No findings match the current filter."}
                        </td>
                      </tr>
                    ) : (
                      filteredFindings.map((f, idx) => {
                        const sevColor =
                          f.severity === "error"
                            ? "var(--accent-red)"
                            : f.severity === "warning"
                            ? "var(--accent-warn)"
                            : "var(--accent-sql)";
                        return (
                          <tr key={`${f.rule_id}-${f.object_name}-${idx}`} style={{ borderBottom: "1px solid var(--grid-border)" }}>
                            <td style={{ padding: "8px 10px", verticalAlign: "top", whiteSpace: "nowrap", wordBreak: "normal" }}>
                              <span
                                style={{
                                  display: "inline-block",
                                  padding: "2px 7px",
                                  borderRadius: 999,
                                  fontSize: 10.5,
                                  fontWeight: 700,
                                  textTransform: "uppercase",
                                  whiteSpace: "nowrap",
                                  wordBreak: "normal",
                                  color: sevColor,
                                  border: `1px solid ${sevColor}`,
                                }}
                              >
                                {f.severity}
                              </span>
                            </td>
                            <td style={{ padding: "8px 10px", verticalAlign: "top", color: "var(--text-secondary)", whiteSpace: "nowrap" }}>
                              {f.category}
                            </td>
                            <td style={{ padding: "8px 10px", verticalAlign: "top", fontFamily: "var(--font-mono)", fontSize: 11.5, wordBreak: "break-word" }}>
                              {f.object_name}
                            </td>
                            <td style={{ padding: "8px 10px", verticalAlign: "top" }}>
                              <div style={{ fontWeight: 600, color: "var(--text-primary)" }}>{f.rule_name}</div>
                              <div style={{ color: "var(--text-secondary)", marginTop: 2 }}>{f.message}</div>
                            </td>
                            <td style={{ padding: "8px 10px", verticalAlign: "top", color: "var(--text-secondary)" }}>
                              {f.recommendation}
                            </td>
                          </tr>
                        );
                      })
                    )}
                  </tbody>
                </table>
              </div>
            </>
          )}
        </div>
      </div>
    </div>
  );
};
