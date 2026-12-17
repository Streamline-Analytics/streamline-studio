import React, { useState } from "react";
import { AlertTriangle, Copy, Cpu, Database, Zap } from "lucide-react";
import { DaxQueryPlan, ServerTimings } from "../types";

interface Props {
  timings: ServerTimings | null | undefined;
  daxPlan: DaxQueryPlan | null | undefined;
  onToast?: (msg: string) => void;
}

export const DaxTimingsView: React.FC<Props> = ({ timings, daxPlan, onToast }) => {
  const [selectedLine, setSelectedLine] = useState<number>(0);
  const [subTab, setSubTab] = useState<"se" | "physical" | "logical">("se");

  if (!timings && !daxPlan) {
    return (
      <div style={{ padding: 20, color: "var(--text-muted)" }}>
        Run a DAX query with <strong>Act. Plan</strong> (or <strong>Est. Plan</strong>) on a Power BI / Fabric Semantic Model to capture <strong>Server Timings (FE / SE / xmSQL / CALLBACKDATAID)</strong> and <strong>Logical / Physical Query Plans</strong>.
      </div>
    );
  }

  const activeEvent = timings?.events[selectedLine] ?? timings?.events[0] ?? null;

  return (
    <div style={{ display: "flex", flexDirection: "column", height: "100%", overflow: "hidden" }}>
      {timings && (
        <div
          style={{
            display: "flex",
            flexWrap: "wrap",
            gap: 10,
            padding: "8px 12px",
            borderBottom: "1px solid var(--border)",
            background: "var(--bg-elevated)",
            alignItems: "center",
          }}
        >
          <span style={{ fontWeight: 700, fontSize: 13 }}>
            Total: {timings.total_ms} ms
          </span>
          <span style={{ fontSize: 12, color: "#38bdf8", fontWeight: 600 }}>
            <Cpu size={12} style={{ verticalAlign: "-2px" }} /> FE: {timings.fe_ms} ms ({timings.fe_pct.toFixed(1)}%)
          </span>
          <span style={{ fontSize: 12, color: "#eab308", fontWeight: 600 }}>
            <Database size={12} style={{ verticalAlign: "-2px" }} /> SE: {timings.se_ms} ms ({timings.se_pct.toFixed(1)}%) · CPU {timings.se_cpu_ms} ms ({timings.se_parallelism.toFixed(1)}x)
          </span>
          <span style={{ fontSize: 12, color: "var(--text-secondary)" }}>
            <Zap size={12} style={{ verticalAlign: "-2px" }} /> {timings.se_queries} SE queries ({timings.se_cache_hits} cache hits)
          </span>
          {timings.dq_queries > 0 && (
            <span style={{ fontSize: 12, color: "#a855f7", fontWeight: 600 }}>
              DirectQuery: {timings.dq_ms} ms ({timings.dq_queries})
            </span>
          )}
          {timings.callback_data_id_count > 0 && (
            <span
              style={{
                fontSize: 12,
                color: "#f59e0b",
                fontWeight: 700,
                padding: "2px 7px",
                borderRadius: 4,
                background: "rgba(245,158,11,0.16)",
              }}
            >
              <AlertTriangle size={12} style={{ verticalAlign: "-2px" }} /> {timings.callback_data_id_count} CALLBACKDATAID
            </span>
          )}

          <div style={{ marginLeft: "auto", display: "flex", gap: 4 }}>
            <button
              className={`output-tab ${subTab === "se" ? "active" : ""}`}
              onClick={() => setSubTab("se")}
            >
              SE Events ({timings.events.length})
            </button>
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
        </div>
      )}

      {subTab === "se" && timings && (
        <div style={{ display: "grid", gridTemplateColumns: "1.1fr 1fr", flex: 1, overflow: "hidden" }}>
          <div style={{ overflow: "auto", borderRight: "1px solid var(--border)" }}>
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
                {timings.events.map((ev, idx) => (
                  <tr
                    key={ev.line}
                    onClick={() => setSelectedLine(idx)}
                    style={{
                      cursor: "pointer",
                      background: idx === selectedLine ? "rgba(234,179,8,0.14)" : undefined,
                    }}
                  >
                    <td>{ev.line}</td>
                    <td>{ev.subclass}</td>
                    <td style={{ fontWeight: 600 }}>{ev.duration_ms} ms</td>
                    <td>{ev.cpu_ms} ms</td>
                    <td>{ev.parallelism > 0 ? `${ev.parallelism.toFixed(1)}x` : "—"}</td>
                    <td>{ev.estimated_rows != null ? ev.estimated_rows.toLocaleString() : "—"}</td>
                    <td>{ev.estimated_kb != null ? ev.estimated_kb : "—"}</td>
                    <td>
                      {ev.cache_hit && <span style={{ color: "var(--accent-green)", fontWeight: 600 }}>CACHE </span>}
                      {ev.has_callback_data_id && (
                        <span style={{ color: "#f59e0b", fontWeight: 700 }}>CALLBACKDATAID</span>
                      )}
                    </td>
                  </tr>
                ))}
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
                  onClick={async () => {
                    await navigator.clipboard.writeText(activeEvent.query_text);
                    onToast?.("Copied xmSQL to clipboard.");
                  }}
                >
                  <Copy size={11} /> Copy xmSQL
                </button>
              )}
            </div>
            <pre
              style={{
                flex: 1,
                overflow: "auto",
                margin: 0,
                padding: 10,
                borderRadius: 6,
                background: "var(--bg-secondary)",
                fontSize: 12,
                whiteSpace: "pre-wrap",
                wordBreak: "break-word",
              }}
            >
              {activeEvent?.query_text || "No storage engine events captured."}
            </pre>
          </div>
        </div>
      )}

      {subTab === "physical" && daxPlan && (
        <pre style={{ flex: 1, overflow: "auto", margin: 0, padding: 12, fontSize: 12 }}>
          {daxPlan.raw_physical || "No physical plan captured."}
        </pre>
      )}

      {subTab === "logical" && daxPlan && (
        <pre style={{ flex: 1, overflow: "auto", margin: 0, padding: 12, fontSize: 12 }}>
          {daxPlan.raw_logical || "No logical plan captured."}
        </pre>
      )}
    </div>
  );
};
