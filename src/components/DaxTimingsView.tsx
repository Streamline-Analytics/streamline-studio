import React, { useEffect, useState } from "react";
import { AlertTriangle, Copy, Cpu, Database, Sparkles, Zap } from "lucide-react";
import { DaxQueryPlan, ServerTimings } from "../types";

interface Props {
  timings: ServerTimings | null | undefined;
  daxPlan: DaxQueryPlan | null | undefined;
  messages?: { level: string; text: string }[];
  onToast?: (msg: string) => void;
  onOptimizeWithAi?: () => void;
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

export const DaxTimingsView: React.FC<Props> = ({ timings, daxPlan, messages, onToast, onOptimizeWithAi }) => {
  const [selectedLine, setSelectedLine] = useState<number>(0);
  const [subTab, setSubTab] = useState<"se" | "physical" | "logical">(
    timings ? "se" : "physical"
  );

  useEffect(() => {
    setSelectedLine(0);
    if (!timings && daxPlan) {
      setSubTab("physical");
    } else if (timings) {
      setSubTab("se");
    }
  }, [timings, daxPlan]);

  if (!timings && !daxPlan) {
    const warnMsgs = (messages ?? []).filter((m) => m.level === "warn" || m.level === "error");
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

  const activeEvent = timings?.events[selectedLine] ?? timings?.events[0] ?? null;

  const copyText = async (txt: string, label: string) => {
    try {
      await navigator.clipboard.writeText(txt);
      onToast?.(`Copied ${label} to clipboard.`);
    } catch (e) {
      onToast?.(`Clipboard copy failed: ${String(e)}`);
    }
  };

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
        {onOptimizeWithAi && (
          <button
            className="btn"
            style={{ marginLeft: "auto", height: 24, fontSize: 11 }}
            onClick={onOptimizeWithAi}
            title="Send FE/SE Server Timings, CALLBACKDATAID & xmSQL to AI Copilot to rewrite & optimize your DAX"
          >
            <Sparkles size={11} /> Optimize DAX with AI
          </button>
        )}
      </div>

      {(timings || daxPlan) && (
        <div
          style={{
            display: "flex",
            alignItems: "center",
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
                      key={ev.line}
                      onClick={() => setSelectedLine(idx)}
                      style={{
                        cursor: "pointer",
                        background: idx === selectedLine ? "var(--active-row-bg)" : undefined,
                      }}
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

      {subTab === "physical" && daxPlan && (
        <div style={{ display: "flex", flexDirection: "column", flex: 1, overflow: "hidden", padding: 10 }}>
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: 6 }}>
            <strong style={{ fontSize: 12 }}>Physical Query Plan</strong>
            <button
              className="btn"
              style={{ height: 24, fontSize: 11 }}
              onClick={() => void copyText(daxPlan.raw_physical, "Physical Plan")}
            >
              <Copy size={11} /> Copy Plan
            </button>
          </div>
          <pre className="dax-pre">{daxPlan.raw_physical || "No physical plan captured."}</pre>
        </div>
      )}

      {subTab === "logical" && daxPlan && (
        <div style={{ display: "flex", flexDirection: "column", flex: 1, overflow: "hidden", padding: 10 }}>
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginBottom: 6 }}>
            <strong style={{ fontSize: 12 }}>Logical Query Plan</strong>
            <button
              className="btn"
              style={{ height: 24, fontSize: 11 }}
              onClick={() => void copyText(daxPlan.raw_logical, "Logical Plan")}
            >
              <Copy size={11} /> Copy Plan
            </button>
          </div>
          <pre className="dax-pre">{daxPlan.raw_logical || "No logical plan captured."}</pre>
        </div>
      )}
    </div>
  );
};
