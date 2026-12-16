import React, { useState } from "react";
import { BarChart3, X } from "lucide-react";
import { TableProfileReport } from "../types";

interface Props {
  report: TableProfileReport;
  onClose: () => void;
}

export const ProfilerModal: React.FC<Props> = ({ report, onClose }) => {
  const [filter, setFilter] = useState("");
  const q = filter.trim().toLowerCase();
  const cols = q
    ? report.columns.filter((c) => c.name.toLowerCase().includes(q) || c.data_type.toLowerCase().includes(q))
    : report.columns;

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal wide-modal" onClick={(e) => e.stopPropagation()}>
        <div className="settings-header" style={{ marginBottom: 12 }}>
          <div>
            <h3 style={{ margin: 0, display: "flex", alignItems: "center", gap: 8 }}>
              <BarChart3 size={16} color="var(--accent-fabric)" /> Column Data Profiler — {report.title}
            </h3>
            <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2 }}>
              {report.row_count.toLocaleString()} profiled rows · {report.column_count} columns
              {report.truncated ? " (sampled)" : ""}
            </div>
          </div>
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <input
              className="text-input"
              style={{ width: 190 }}
              placeholder="Filter columns..."
              value={filter}
              onChange={(e) => setFilter(e.target.value)}
            />
            <button className="btn btn-ghost" style={{ padding: "0 6px" }} onClick={onClose}>
              <X size={15} />
            </button>
          </div>
        </div>

        <div className="profiler-grid">
          {cols.map((c) => {
            const fillPct = Math.max(0, Math.min(100, 100 - c.null_pct));
            const uniquePct = c.total_rows > 0 ? (c.distinct_count / c.total_rows) * 100 : 0;
            return (
              <div key={c.name} className="profiler-card">
                <div className="profiler-card-head">
                  <strong style={{ fontFamily: "var(--font-mono)", fontSize: 12 }}>{c.name}</strong>
                  <span className="profiler-type">{c.data_type}</span>
                </div>

                <div className="profiler-bar-wrap" title={`${fillPct.toFixed(1)}% populated · ${c.null_pct.toFixed(1)}% NULL`}>
                  <div className="profiler-bar-fill" style={{ width: `${fillPct}%` }} />
                </div>

                <div className="profiler-stats">
                  <span>
                    Nulls:{" "}
                    <strong style={{ color: c.null_count > 0 ? "var(--accent-warn)" : "var(--accent-green)" }}>
                      {c.null_count.toLocaleString()} ({c.null_pct.toFixed(1)}%)
                    </strong>
                  </span>
                  <span>
                    Distinct: <strong>{c.distinct_count.toLocaleString()}</strong> ({uniquePct.toFixed(0)}%)
                  </span>
                </div>

                {(c.min_val !== null || c.max_val !== null) && (
                  <div className="profiler-minmax">
                    <span>Min: <code>{c.min_val ?? "—"}</code></span>
                    <span>Max: <code>{c.max_val ?? "—"}</code></span>
                    {c.avg_val !== null && (
                      <span>Avg: <code>{c.avg_val.toFixed(2)}</code></span>
                    )}
                  </div>
                )}

                {c.top_values.length > 0 && (
                  <div className="profiler-top">
                    {c.top_values.map((tv, idx) => (
                      <div key={idx} className="profiler-top-row">
                        <span className="profiler-top-val" title={tv.value}>
                          {tv.value}
                        </span>
                        <div className="profiler-mini-bar">
                          <div style={{ width: `${Math.max(4, tv.pct)}%` }} />
                        </div>
                        <span className="profiler-top-cnt">
                          {tv.count.toLocaleString()} ({tv.pct.toFixed(0)}%)
                        </span>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
};
