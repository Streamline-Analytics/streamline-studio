import React, { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { save } from "@tauri-apps/plugin-dialog";
import {
  AlertTriangle,
  ChevronDown,
  ChevronRight,
  Copy,
  Cpu,
  Database,
  Download,
  Search,
  Sparkles,
  Zap,
} from "lucide-react";
import { DaxPlanNode, DaxQueryPlan, ServerTimings } from "../types";

interface Props {
  tabId?: string;
  preferredSubTab?: "se" | "physical" | "logical";
  timings: ServerTimings | null | undefined;
  daxPlan: DaxQueryPlan | null | undefined;
  messages?: { level: string; text: string }[];
  onToast?: (msg: string) => void;
  onOptimizeWithAi?: () => void;
}

// WeakMap keyed by DaxQueryPlan preserves expand/collapse state across tab switches (DaxStudio#1474),
// separates Physical vs Logical plans, and auto-GCs when tabs close or queries re-run.
const collapsedByPlan = new WeakMap<
  DaxQueryPlan,
  { physical: Set<number>; logical: Set<number> }
>();

function getPlanCollapsedSets(plan: DaxQueryPlan | null | undefined) {
  if (!plan) return null;
  let entry = collapsedByPlan.get(plan);
  if (!entry) {
    entry = { physical: new Set<number>(), logical: new Set<number>() };
    collapsedByPlan.set(plan, entry);
  }
  return entry;
}

const XMSQL_TOKEN_RE =
  /(\bCALLBACKDATAID\b|\b(?:SET|DC_KIND|DEFINE|SELECT|FROM|WHERE|LEFT|OUTER|INNER|JOIN|ON|IN|AND|OR|NOT|SUM|COUNT|MIN|MAX|DCOUNT|GROUP|BY|ORDER|ASC|DESC|WITH)\b)/gi;

function renderHighlightedXmSql(text: string): React.ReactNode {
  const parts = text.split(XMSQL_TOKEN_RE);
  return parts.map((part, i) => {
    if (!part) return null;
    const up = part.toUpperCase();
    if (up === "CALLBACKDATAID") {
      return (
        <span key={i} className="dax-cb">
          {part}
        </span>
      );
    }
    if (i % 2 === 1) {
      return (
        <span key={i} className="dax-kw">
          {part}
        </span>
      );
    }
    return <React.Fragment key={i}>{part}</React.Fragment>;
  });
}

function highlightPlanMatch(text: string, q: string): React.ReactNode {
  if (!q) return text;
  const escaped = q.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const parts = text.split(new RegExp(`(${escaped})`, "gi"));
  return parts.map((part, idx) =>
    part.toLowerCase() === q.toLowerCase() ? (
      <mark
        key={idx}
        style={{
          background: "rgba(250, 204, 21, 0.35)",
          color: "inherit",
          borderRadius: 2,
          padding: "0 1px",
        }}
      >
        {part}
      </mark>
    ) : (
      <React.Fragment key={idx}>{part}</React.Fragment>
    )
  );
}

function nodeTextMatches(node: DaxPlanNode, lowQ: string): boolean {
  if (
    node.operator.toLowerCase().includes(lowQ) ||
    node.detail.toLowerCase().includes(lowQ)
  ) {
    return true;
  }
  if (
    node.records != null &&
    (`#records=${node.records}`.includes(lowQ) ||
      node.records.toLocaleString().toLowerCase().includes(lowQ))
  ) {
    return true;
  }
  return false;
}

function countPlanMatches(nodes: DaxPlanNode[], q: string): number {
  if (!q) return 0;
  const low = q.toLowerCase();
  let total = 0;
  const walk = (arr: DaxPlanNode[]) => {
    for (const n of arr) {
      if (nodeTextMatches(n, low)) {
        total += 1;
      }
      if (n.children?.length) walk(n.children);
    }
  };
  walk(nodes);
  return total;
}

function nodeMatchesQuery(node: DaxPlanNode, lowQ: string): boolean {
  if (!lowQ) return true;
  if (nodeTextMatches(node, lowQ)) return true;
  return (node.children || []).some((ch) => nodeMatchesQuery(ch, lowQ));
}

function safeCsvCell(v: unknown): string {
  const s = String(v ?? "");
  const trimmed = s.replace(/^[ \t\r\n]+/, "");
  const needsQuote = /^[=+\-@]/.test(trimmed) || /^[\t\r]/.test(s);
  const safe = needsQuote ? `'${s}` : s;
  if (/[",\r\n]/.test(safe)) {
    return `"${safe.replace(/"/g, '""')}"`;
  }
  return safe;
}

export const DaxTimingsView: React.FC<Props> = ({
  tabId = "default",
  preferredSubTab,
  timings,
  daxPlan,
  messages,
  onToast,
  onOptimizeWithAi,
}) => {
  const [selectedLine, setSelectedLine] = useState<number>(0);
  const [subTab, setSubTab] = useState<"se" | "physical" | "logical">(() => {
    if (preferredSubTab === "physical" && daxPlan) return "physical";
    if (preferredSubTab === "logical" && daxPlan) return "logical";
    return timings ? "se" : "physical";
  });
  const [planSearch, setPlanSearch] = useState("");
  const [planViewMode, setPlanViewMode] = useState<"tree" | "raw">("tree");
  const [, setCollapseVersion] = useState(0);

  useEffect(() => {
    setPlanSearch("");
  }, [tabId]);

  useEffect(() => {
    setSelectedLine(0);
    if (preferredSubTab === "physical" && daxPlan) {
      setSubTab("physical");
    } else if (preferredSubTab === "logical" && daxPlan) {
      setSubTab("logical");
    } else if (!timings && daxPlan) {
      setSubTab("physical");
    } else if (timings) {
      setSubTab("se");
    }
  }, [timings, daxPlan, preferredSubTab]);

  const currentCollapsedSet: Set<number> = useMemo(() => {
    const entry = getPlanCollapsedSets(daxPlan);
    if (!entry) return new Set<number>();
    return subTab === "logical" ? entry.logical : entry.physical;
  }, [daxPlan, subTab]);

  const toggleNode = (line: number) => {
    const entry = getPlanCollapsedSets(daxPlan);
    if (!entry) return;
    const set = subTab === "logical" ? entry.logical : entry.physical;
    if (set.has(line)) {
      set.delete(line);
    } else {
      set.add(line);
    }
    setCollapseVersion((v) => v + 1);
  };

  const activePlanNodes = useMemo(() => {
    if (!daxPlan) return [];
    return subTab === "logical" ? daxPlan.logical_plan : daxPlan.physical_plan;
  }, [daxPlan, subTab]);

  const activePlanRaw = useMemo(() => {
    if (!daxPlan) return "";
    return subTab === "logical" ? daxPlan.raw_logical : daxPlan.raw_physical;
  }, [daxPlan, subTab]);

  const planMatchCount = useMemo(() => {
    const q = planSearch.trim();
    if (!q) return 0;
    if (planViewMode === "tree" && activePlanNodes.length > 0) {
      return countPlanMatches(activePlanNodes, q);
    }
    const low = q.toLowerCase();
    return activePlanRaw
      .split("\n")
      .filter((l) => l.toLowerCase().includes(low)).length;
  }, [activePlanNodes, activePlanRaw, planSearch, planViewMode]);

  if (!timings && !daxPlan) {
    const warnMsgs = (messages ?? []).filter(
      (m) => m.level === "warn" || m.level === "warning" || m.level === "error"
    );
    return (
      <div style={{ padding: 20, color: "var(--text-muted)" }}>
        {warnMsgs.length > 0 && (
          <div
            style={{
              marginBottom: 12,
              padding: "10px 12px",
              borderRadius: 6,
              background: "rgba(245, 158, 11, 0.12)",
              border: "1px solid rgba(245, 158, 11, 0.35)",
              color: "var(--text-primary)",
              fontSize: 12,
            }}
          >
            <div style={{ fontWeight: 700, marginBottom: 4, color: "var(--dax-warn)" }}>
              Why Server Timings were not captured on the last run:
            </div>
            {warnMsgs.map((m, i) => (
              <div key={i} style={{ marginTop: 2 }}>
                {m.text}
              </div>
            ))}
          </div>
        )}
        Run a DAX query with <strong>Timings</strong> on a Power BI / Fabric XMLA Semantic Model to capture{" "}
        <strong>Server Timings (FE / SE / DirectQuery / xmSQL / CALLBACKDATAID)</strong> and{" "}
        <strong>Logical / Physical Query Plans</strong>.
        <div style={{ marginTop: 6, fontSize: 12 }}>
          Note: Power BI Pro workspaces without Fabric / Premium capacity run via REST{" "}
          <code>executeQueries</code> (wall-clock timing only; XMLA Server Timings require Fabric / Premium / PPU with Entra Browser SSO or Local Power BI Desktop).
        </div>
      </div>
    );
  }

  const effectiveSeIdx = timings && selectedLine < timings.events.length ? selectedLine : 0;
  const activeEvent = timings?.events[effectiveSeIdx] ?? null;

  const copyText = async (txt: string, label: string) => {
    try {
      await navigator.clipboard.writeText(txt);
      onToast?.(`Copied ${label} to clipboard.`);
    } catch (e) {
      onToast?.(`Clipboard copy failed: ${String(e)}`);
    }
  };

  const exportTimings = async (format: "json" | "csv") => {
    if (format === "csv" && !timings) return;
    if (!timings && !daxPlan) return;
    const dest = await save({
      defaultPath: `server_timings.${format}`,
      filters: [{ name: format.toUpperCase(), extensions: [format] }],
    });
    if (!dest) return;
    let content = "";
    if (format === "json") {
      content = JSON.stringify({ server_timings: timings ?? null, dax_plan: daxPlan ?? null }, null, 2);
    } else if (timings) {
      const header =
        "Line,Subclass,DurationMs,CpuMs,Parallelism,EstimatedRows,EstimatedKB,CacheHit,CallbackDataID,QueryText";
      const rows = timings.events.map((ev) =>
        [
          ev.line,
          safeCsvCell(ev.subclass),
          ev.duration_ms,
          ev.cpu_ms,
          ev.parallelism.toFixed(2),
          ev.estimated_rows ?? "",
          ev.estimated_kb ?? "",
          ev.cache_hit,
          ev.has_callback_data_id,
          safeCsvCell(ev.query_text),
        ].join(",")
      );
      content = "\uFEFF" + [header, ...rows].join("\r\n");
    }
    try {
      await invoke("write_sql_file", { path: dest, content });
      onToast?.(`Exported Server Timings (${format.toUpperCase()}) to ${dest}`);
    } catch (e) {
      onToast?.(`Export failed: ${String(e)}`);
    }
  };

  const renderPlanNode = (node: DaxPlanNode, depth = 0): React.ReactNode => {
    const lowQ = planSearch.trim().toLowerCase();
    if (lowQ && !nodeMatchesQuery(node, lowQ)) return null;
    const hasChildren = (node.children?.length ?? 0) > 0;
    const isCollapsed = !lowQ && currentCollapsedSet.has(node.line);
    return (
      <div key={`${node.line}-${depth}`}>
        <div
          style={{
            display: "flex",
            alignItems: "flex-start",
            gap: 4,
            paddingLeft: depth * 16 + 4,
            paddingTop: 2,
            paddingBottom: 2,
            fontFamily: "var(--font-mono)",
            fontSize: 11.5,
            lineHeight: 1.4,
            borderBottom: "1px solid rgba(128, 128, 128, 0.08)",
          }}
        >
          {hasChildren ? (
            <button
              type="button"
              className="btn btn-ghost"
              style={{ height: 18, width: 18, padding: 0, justifyContent: "center", flexShrink: 0 }}
              onClick={() => toggleNode(node.line)}
              title={isCollapsed ? "Expand node" : "Collapse node"}
            >
              {isCollapsed ? <ChevronRight size={11} /> : <ChevronDown size={11} />}
            </button>
          ) : (
            <span style={{ width: 18, flexShrink: 0 }} />
          )}
          <span style={{ color: "var(--text-muted)", minWidth: 28, fontSize: 10.5 }}>
            {node.line}
          </span>
          <span style={{ fontWeight: 700, color: "var(--dax-fe)", flexShrink: 0 }}>
            {highlightPlanMatch(node.operator, planSearch.trim())}
          </span>
          {node.records != null && (
            <span
              style={{
                fontSize: 10.5,
                padding: "0 5px",
                borderRadius: 3,
                background: "rgba(59, 130, 246, 0.14)",
                color: "var(--accent-fabric)",
                flexShrink: 0,
              }}
            >
              {highlightPlanMatch(`#Records=${node.records.toLocaleString()}`, planSearch.trim())}
            </span>
          )}
          <span style={{ color: "var(--text-secondary)", wordBreak: "break-word" }}>
            {highlightPlanMatch(node.detail, planSearch.trim())}
          </span>
        </div>
        {hasChildren && !isCollapsed && node.children.map((ch) => renderPlanNode(ch, depth + 1))}
      </div>
    );
  };

  const renderedTreeNodes =
    planViewMode === "tree" && activePlanNodes.length > 0
      ? activePlanNodes.map((n) => renderPlanNode(n, 0)).filter(Boolean)
      : [];

  return (
    <div style={{ display: "flex", flexDirection: "column", height: "100%", overflow: "hidden" }}>
      <div
        style={{
          display: "flex",
          flexWrap: "wrap",
          gap: 10,
          padding: "7px 12px",
          borderBottom: "1px solid var(--border)",
          background: "var(--bg-elevated)",
          alignItems: "center",
        }}
      >
        {timings ? (
          <>
            <span style={{ fontWeight: 700, fontSize: 12.5 }}>Total: {timings.total_ms} ms</span>
            <div className="dax-split-bar" title={`FE ${timings.fe_pct.toFixed(1)}% / SE ${timings.se_pct.toFixed(1)}%`}>
              <div style={{ width: `${Math.min(100, Math.max(0, timings.fe_pct))}%`, background: "var(--dax-fe)" }} />
              <div style={{ width: `${Math.min(100, Math.max(0, timings.se_pct))}%`, background: "var(--dax-se)" }} />
            </div>
            <span style={{ fontSize: 12, color: "var(--dax-fe)", fontWeight: 600 }}>
              <Cpu size={12} style={{ verticalAlign: "-2px" }} /> FE: {timings.fe_ms} ms ({timings.fe_pct.toFixed(1)}%)
            </span>
            <span style={{ fontSize: 12, color: "var(--dax-se)", fontWeight: 600 }}>
              <Database size={12} style={{ verticalAlign: "-2px" }} /> SE: {timings.se_ms} ms ({timings.se_pct.toFixed(1)}%) · CPU {timings.se_cpu_ms} ms ({timings.se_parallelism.toFixed(1)}x)
            </span>
            <span style={{ fontSize: 12, color: "var(--text-secondary)" }}>
              <Zap size={12} style={{ verticalAlign: "-2px" }} /> {timings.se_queries} SE ({timings.se_cache_hits} cache)
            </span>
            {timings.dq_queries > 0 && (
              <span style={{ fontSize: 12, color: "var(--dax-dq)", fontWeight: 600 }}>
                DQ: {timings.dq_ms} ms ({timings.dq_queries})
              </span>
            )}
            {timings.callback_data_id_count > 0 && (
              <span
                style={{
                  fontSize: 11.5,
                  color: "var(--dax-warn)",
                  fontWeight: 700,
                  padding: "2px 7px",
                  borderRadius: 4,
                  background: "rgba(245, 158, 11, 0.16)",
                }}
              >
                <AlertTriangle size={11} style={{ verticalAlign: "-1px" }} /> {timings.callback_data_id_count} CALLBACKDATAID
              </span>
            )}
          </>
        ) : (
          <span style={{ fontWeight: 700, fontSize: 13 }}>DAX Query Plan</span>
        )}
        <div style={{ marginLeft: "auto", display: "flex", alignItems: "center", gap: 6 }}>
          <button
            className="btn"
            style={{ height: 24, fontSize: 11 }}
            onClick={() => void exportTimings("json")}
            title="Export Server Timings & Query Plan as JSON"
          >
            <Download size={11} /> JSON
          </button>
          {timings && (
            <button
              className="btn"
              style={{ height: 24, fontSize: 11 }}
              onClick={() => void exportTimings("csv")}
              title="Export Storage Engine Events as CSV"
            >
              <Download size={11} /> CSV
            </button>
          )}
          {onOptimizeWithAi && (
            <button
              className="btn"
              style={{ height: 24, fontSize: 11 }}
              onClick={onOptimizeWithAi}
              title="Send FE/SE Server Timings, CALLBACKDATAID & xmSQL to AI Copilot to rewrite & optimize your DAX"
            >
              <Sparkles size={11} /> Optimize DAX with AI
            </button>
          )}
        </div>
      </div>

      {(timings || daxPlan) && (
        <div
          style={{
            display: "flex",
            alignItems: "center",
            flexWrap: "wrap",
            gap: 4,
            padding: "4px 10px",
            borderBottom: "1px solid var(--border)",
            background: "var(--bg-surface)",
          }}
        >
          {timings && (
            <button
              className={`output-tab ${subTab === "se" ? "active" : ""}`}
              onClick={() => setSubTab("se")}
            >
              SE Events ({timings.events.length})
            </button>
          )}
          {daxPlan && (
            <>
              <button
                className={`output-tab ${subTab === "physical" ? "active" : ""}`}
                onClick={() => setSubTab("physical")}
              >
                Physical Plan
              </button>
              <button
                className={`output-tab ${subTab === "logical" ? "active" : ""}`}
                onClick={() => setSubTab("logical")}
              >
                Logical Plan
              </button>
            </>
          )}
          {(subTab === "physical" || subTab === "logical") && daxPlan && (
            <div style={{ marginLeft: "auto", display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
              <div style={{ position: "relative", display: "flex", alignItems: "center" }}>
                <Search
                  size={12}
                  style={{ position: "absolute", left: 7, color: "var(--text-muted)", pointerEvents: "none" }}
                />
                <input
                  className="text-input"
                  style={{ height: 24, width: 195, paddingLeft: 24, fontSize: 11.5 }}
                  placeholder="Search operators / columns..."
                  value={planSearch}
                  onChange={(e) => setPlanSearch(e.target.value)}
                />
              </div>
              {planSearch.trim() && (
                <span style={{ fontSize: 11, color: "var(--text-secondary)" }}>
                  {planMatchCount} match{planMatchCount === 1 ? "" : "es"}
                </span>
              )}
              {activePlanNodes.length > 0 && (
                <button
                  className="btn"
                  style={{ height: 24, fontSize: 11 }}
                  onClick={() => setPlanViewMode((m) => (m === "tree" ? "raw" : "tree"))}
                  title="Switch between collapsible tree view and raw text"
                >
                  {planViewMode === "tree" ? "Raw Text" : "Tree View"}
                </button>
              )}
              {planViewMode === "tree" && activePlanNodes.length > 0 && currentCollapsedSet.size > 0 && (
                <button
                  className="btn"
                  style={{ height: 24, fontSize: 11 }}
                  onClick={() => {
                    currentCollapsedSet.clear();
                    setCollapseVersion((v) => v + 1);
                  }}
                >
                  Expand All
                </button>
              )}
              <button
                className="btn"
                style={{ height: 24, fontSize: 11 }}
                onClick={() =>
                  void copyText(
                    activePlanRaw,
                    subTab === "logical" ? "Logical Plan" : "Physical Plan"
                  )
                }
              >
                <Copy size={11} /> Copy Plan
              </button>
            </div>
          )}
        </div>
      )}

      {subTab === "se" && timings && (
        <div
          style={{
            display: "grid",
            gridTemplateColumns: "minmax(0, 1.25fr) minmax(0, 1fr)",
            flex: 1,
            overflow: "hidden",
          }}
        >
          <div className="grid-wrap" style={{ overflow: "auto", borderRight: "1px solid var(--border)" }}>
            <table className="data-grid" style={{ width: "100%" }}>
              <thead>
                <tr>
                  <th>#</th>
                  <th>Subclass</th>
                  <th>Duration</th>
                  <th>CPU</th>
                  <th>Par.</th>
                  <th>Rows</th>
                  <th>KB</th>
                  <th>Flags</th>
                </tr>
              </thead>
              <tbody>
                {timings.events.length === 0 ? (
                  <tr>
                    <td colSpan={8} style={{ textAlign: "center", color: "var(--text-muted)", padding: 16 }}>
                      No Storage Engine queries were emitted (query resolved purely in Formula Engine or cache).
                    </td>
                  </tr>
                ) : (
                  timings.events.map((ev, idx) => (
                    <tr
                      key={`${ev.line}-${idx}`}
                      className={idx === effectiveSeIdx ? "row-selected" : undefined}
                      onClick={() => setSelectedLine(idx)}
                      style={{ cursor: "pointer" }}
                    >
                      <td>{ev.line}</td>
                      <td>{ev.subclass}</td>
                      <td style={{ fontWeight: 600 }}>{ev.duration_ms} ms</td>
                      <td>{ev.cpu_ms} ms</td>
                      <td>{ev.parallelism > 0 ? `${ev.parallelism.toFixed(1)}x` : "—"}</td>
                      <td>{ev.estimated_rows != null ? ev.estimated_rows.toLocaleString() : "—"}</td>
                      <td>{ev.estimated_kb != null ? ev.estimated_kb : "—"}</td>
                      <td style={{ whiteSpace: "nowrap" }}>
                        {ev.cache_hit && (
                          <span
                            style={{
                              color: "var(--accent-green)",
                              fontWeight: 700,
                              fontSize: 10.5,
                              padding: "1px 5px",
                              borderRadius: 3,
                              background: "rgba(34, 197, 94, 0.14)",
                              marginRight: 4,
                            }}
                          >
                            CACHE
                          </span>
                        )}
                        {ev.has_callback_data_id && (
                          <span
                            title="CALLBACKDATAID — Formula Engine callback invoked during Storage Engine scan"
                            style={{
                              color: "var(--dax-warn)",
                              fontWeight: 700,
                              fontSize: 10.5,
                              padding: "1px 5px",
                              borderRadius: 3,
                              background: "rgba(245, 158, 11, 0.16)",
                            }}
                          >
                            CALLBACK
                          </span>
                        )}
                      </td>
                    </tr>
                  ))
                )}
              </tbody>
            </table>
          </div>

          <div style={{ display: "flex", flexDirection: "column", overflow: "hidden", padding: 10 }}>
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", marginBottom: 6 }}>
              <strong style={{ fontSize: 12 }}>
                {activeEvent ? `${activeEvent.subclass} #${activeEvent.line} — xmSQL / Query` : "Select an SE event"}
              </strong>
              {activeEvent && (
                <button
                  className="btn"
                  style={{ height: 24, fontSize: 11 }}
                  onClick={() => void copyText(activeEvent.query_text, "xmSQL")}
                >
                  <Copy size={11} /> Copy xmSQL
                </button>
              )}
            </div>
            <pre className="dax-pre">
              {activeEvent ? renderHighlightedXmSql(activeEvent.query_text) : "No storage engine events captured."}
            </pre>
          </div>
        </div>
      )}

      {(subTab === "physical" || subTab === "logical") && daxPlan && (
        <div style={{ display: "flex", flexDirection: "column", flex: 1, overflow: "hidden", padding: 8 }}>
          {planViewMode === "tree" && activePlanNodes.length > 0 ? (
            <div style={{ flex: 1, overflow: "auto", border: "1px solid var(--border)", borderRadius: 6, padding: 6 }}>
              {renderedTreeNodes.length > 0 ? (
                renderedTreeNodes
              ) : (
                <div style={{ padding: 14, fontSize: 12, color: "var(--text-muted)" }}>
                  No matching plan operators for &ldquo;{planSearch.trim()}&rdquo;.
                </div>
              )}
            </div>
          ) : (
            <pre className="dax-pre" style={{ flex: 1, margin: 0, overflow: "auto" }}>
              {activePlanRaw
                ? highlightPlanMatch(activePlanRaw, planSearch.trim())
                : `No ${subTab} plan captured.`}
            </pre>
          )}
        </div>
      )}
    </div>
  );
};
