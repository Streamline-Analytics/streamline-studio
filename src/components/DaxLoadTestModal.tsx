import React, { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Activity, Copy, Play, Plus, Square, Trash2, X } from "lucide-react";
import { ConnectionProfile, LoadTestConfig, LoadTestReport } from "../types";

interface Props {
  profile: ConnectionProfile;
  database: string;
  initialQuery?: string;
  onClose: () => void;
  onToast: (msg: string) => void;
}

export const DaxLoadTestModal: React.FC<Props> = ({
  profile,
  database,
  initialQuery,
  onClose,
  onToast,
}) => {
  const [usersStr, setUsersStr] = useState("4");
  const [iterationsStr, setIterationsStr] = useState("5");
  const [maxSecsStr, setMaxSecsStr] = useState("60");
  const [rampMsStr, setRampMsStr] = useState("150");
  const [clearCache, setClearCache] = useState(false);
  const [queries, setQueries] = useState<{ id: string; name: string; query: string }[]>(() => [
    {
      id: "q-1",
      name: "Query 1",
      query: initialQuery?.trim() || 'EVALUATE\nROW("Ping", 1)',
    },
  ]);

  const users = Math.max(1, Math.min(32, parseInt(usersStr, 10) || 1));
  const iterations = Math.max(1, Math.min(100, parseInt(iterationsStr, 10) || 1));
  const maxSecs = Math.max(5, Math.min(180, parseInt(maxSecsStr, 10) || 60));
  const rampMs = Math.max(0, Math.min(5000, parseInt(rampMsStr, 10) || 0));
  const effectivePerUser = Math.min(iterations, Math.max(1, Math.floor(500 / users)));
  const effectiveTotalQueries = users * effectivePerUser;
  const [running, setRunning] = useState(false);
  const [elapsedSec, setElapsedSec] = useState(0);
  const [report, setReport] = useState<LoadTestReport | null>(null);
  const [error, setError] = useState<string | null>(null);
  const mountedRef = useRef(true);
  const runningRef = useRef(false);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (runningRef.current) {
        void invoke("dax_load_test_stop");
      }
    };
  }, []);

  useEffect(() => {
    if (!running) return;
    setElapsedSec(0);
    const id = setInterval(() => setElapsedSec((s) => s + 1), 1000);
    return () => clearInterval(id);
  }, [running]);

  const handleClose = () => {
    if (runningRef.current) {
      void invoke("dax_load_test_stop");
    }
    onClose();
  };

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        if (e.defaultPrevented) return;
        e.preventDefault();
        handleClose();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const runTest = async () => {
    const usedNames = new Map<string, number>();
    const clean = queries
      .filter((q) => q.query.trim().length > 0)
      .map((q, idx) => {
        const base = q.name.trim() || `Query ${idx + 1}`;
        const key = base.toLowerCase();
        const cnt = (usedNames.get(key) ?? 0) + 1;
        usedNames.set(key, cnt);
        return {
          name: cnt === 1 ? base : `${base} (${cnt})`,
          query: q.query,
        };
      });
    if (clean.length === 0) {
      setError("Add at least one DAX query to run.");
      return;
    }
    setRunning(true);
    runningRef.current = true;
    setError(null);
    setReport(null);
    const config: LoadTestConfig = {
      virtual_users: users,
      iterations_per_user: iterations,
      max_duration_secs: maxSecs,
      ramp_up_ms: rampMs,
      clear_cache_before: clearCache,
      max_rows: 500,
      queries: clean,
    };
    try {
      const rep = await invoke<LoadTestReport>("dax_load_test", {
        profile,
        database: database || profile.database,
        config,
        confirmWrite: clearCache,
      });
      if (!mountedRef.current) return;
      setReport(rep);
      onToast(
        `Load test finished: ${rep.succeeded}/${rep.total_executions} ok (${rep.queries_per_sec} q/s, p95 ${rep.p95_ms} ms)`
      );
    } catch (e) {
      if (!mountedRef.current) return;
      setError(String(e));
    } finally {
      runningRef.current = false;
      if (mountedRef.current) setRunning(false);
    }
  };

  const stopTest = async () => {
    try {
      await invoke<boolean>("dax_load_test_stop");
      onToast("Stopping concurrent load test...");
    } catch {
      // ignore
    }
  };

  const copyJson = async () => {
    if (!report) return;
    try {
      await navigator.clipboard.writeText(JSON.stringify(report, null, 2));
      onToast("Copied Load Test JSON report to clipboard.");
    } catch (e) {
      onToast(`Copy failed: ${String(e)}`);
    }
  };

  const maxBucketCount = report
    ? Math.max(1, ...report.histogram.map((b) => b.count))
    : 1;

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) handleClose();
      }}
    >
      <div
        className="modal dax-select-text"
        style={{ width: "min(1080px, 94vw)", height: "min(820px, 90vh)", padding: 0, display: "flex", flexDirection: "column" }}
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="modal-header" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", padding: "14px 18px", borderBottom: "1px solid var(--border)" }}>
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <Activity size={16} style={{ color: "var(--accent-power_bi)" }} />
            <span style={{ fontWeight: 700, fontSize: 13.5 }}>Concurrent Load Tester</span>
            <span className="badge badge-power_bi">{database || profile.database || profile.name}</span>
          </div>
          <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
            {report && (
              <button className="btn" onClick={() => void copyJson()}>
                <Copy size={12} /> Copy JSON
              </button>
            )}
            <button className="btn btn-ghost" onClick={handleClose} style={{ padding: "0 6px" }} aria-label="Close">
              <X size={15} />
            </button>
          </div>
        </div>

        <div className="modal-body" style={{ flex: 1, overflow: "auto", display: "flex", flexDirection: "column", gap: 14, padding: "14px 18px" }}>
          {/* Controls Bar */}
          <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(160px, 1fr))", gap: 10 }}>
            <label style={{ display: "flex", flexDirection: "column", gap: 4, fontSize: 11.5, color: "var(--text-secondary)" }}>
              Virtual Users (1–32)
              <input
                className="text-input"
                type="number"
                min={1}
                max={32}
                value={usersStr}
                disabled={running}
                onChange={(e) => setUsersStr(e.target.value)}
                onBlur={() => setUsersStr(String(users))}
              />
            </label>
            <label style={{ display: "flex", flexDirection: "column", gap: 4, fontSize: 11.5, color: "var(--text-secondary)" }}>
              Iterations / User
              <input
                className="text-input"
                type="number"
                min={1}
                max={100}
                value={iterationsStr}
                disabled={running}
                onChange={(e) => setIterationsStr(e.target.value)}
                onBlur={() => setIterationsStr(String(iterations))}
              />
            </label>
            <label style={{ display: "flex", flexDirection: "column", gap: 4, fontSize: 11.5, color: "var(--text-secondary)" }}>
              Max Duration (sec)
              <input
                className="text-input"
                type="number"
                min={5}
                max={180}
                value={maxSecsStr}
                disabled={running}
                onChange={(e) => setMaxSecsStr(e.target.value)}
                onBlur={() => setMaxSecsStr(String(maxSecs))}
              />
            </label>
            <label style={{ display: "flex", flexDirection: "column", gap: 4, fontSize: 11.5, color: "var(--text-secondary)" }}>
              Ramp-Up Stagger (ms)
              <input
                className="text-input"
                type="number"
                min={0}
                max={5000}
                step={50}
                value={rampMsStr}
                disabled={running}
                onChange={(e) => setRampMsStr(e.target.value)}
                onBlur={() => setRampMsStr(String(rampMs))}
              />
            </label>
          </div>

          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", flexWrap: "wrap", gap: 8 }}>
            <label style={{ display: "flex", alignItems: "center", gap: 6, fontSize: 12, color: "var(--text-secondary)", cursor: "pointer" }}>
              <input
                type="checkbox"
                checked={clearCache}
                disabled={running}
                onChange={(e) => setClearCache(e.target.checked)}
              />
              Issue XMLA &lt;ClearCache&gt; before run (off by default — safer for Production)
            </label>
            <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
              <button
                className="btn"
                disabled={running || queries.length >= 12}
                onClick={() =>
                  setQueries((prev) => [
                    ...prev,
                    { id: `q-${Date.now()}-${prev.length + 1}`, name: `Visual ${prev.length + 1}`, query: 'EVALUATE\nROW("Visual", 1)' },
                  ])
                }
              >
                <Plus size={12} /> Add Query to Playlist
              </button>
              {running ? (
                <button className="btn" style={{ borderColor: "var(--accent-red)", color: "var(--accent-red)" }} onClick={() => void stopTest()}>
                  <Square size={12} /> Stop ({elapsedSec}s)
                </button>
              ) : (
                <button className="btn btn-primary" onClick={() => void runTest()}>
                  <Play size={12} /> Run Load Test ({effectiveTotalQueries} total queries)
                </button>
              )}
            </div>
          </div>

          {/* Query Playlist */}
          <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
            {queries.map((q, idx) => (
              <div
                key={q.id}
                style={{
                  border: "1px solid var(--border)",
                  borderRadius: 8,
                  padding: 8,
                  background: "var(--bg-elevated)",
                  display: "flex",
                  flexDirection: "column",
                  gap: 6,
                }}
              >
                <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                  <input
                    className="text-input"
                    value={q.name}
                    disabled={running}
                    onChange={(e) =>
                      setQueries((prev) =>
                        prev.map((item, i) => (i === idx ? { ...item, name: e.target.value } : item))
                      )
                    }
                    style={{ width: 200, height: 26, fontSize: 12 }}
                    placeholder="Query label"
                  />
                  {queries.length > 1 && (
                    <button
                      className="btn btn-ghost"
                      disabled={running}
                      onClick={() => setQueries((prev) => prev.filter((_, i) => i !== idx))}
                      style={{ marginLeft: "auto", padding: "0 6px", color: "var(--accent-red)" }}
                      title="Remove query"
                    >
                      <Trash2 size={13} />
                    </button>
                  )}
                </div>
                <textarea
                  className="text-input"
                  rows={3}
                  disabled={running}
                  value={q.query}
                  onChange={(e) =>
                    setQueries((prev) =>
                      prev.map((item, i) => (i === idx ? { ...item, query: e.target.value } : item))
                    )
                  }
                  style={{ height: "auto", minHeight: 72, padding: "6px 9px", fontFamily: "var(--font-mono)", fontSize: 11.5, resize: "vertical" }}
                />
              </div>
            ))}
          </div>

          {error && (
            <div style={{ padding: "10px 12px", borderRadius: 8, background: "rgba(248, 113, 113, 0.12)", border: "1px solid var(--accent-red)", color: "var(--accent-red)", fontSize: 12.5 }}>
              {error}
            </div>
          )}

          {/* Results Dashboard */}
          {report && (
            <>
              <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fit, minmax(145px, 1fr))", gap: 8 }}>
                {[
                  { label: "Throughput", val: `${report.queries_per_sec} q/s`, color: "var(--accent-sql)" },
                  { label: "Succeeded", val: `${report.succeeded}/${report.total_executions}`, color: "var(--accent-green)" },
                  { label: "429 Throttled", val: String(report.throttled_429), color: report.throttled_429 > 0 ? "var(--accent-red)" : "var(--text-primary)" },
                  { label: "p50 Latency", val: `${report.p50_ms} ms`, color: "var(--text-primary)" },
                  { label: "p95 Latency", val: `${report.p95_ms} ms`, color: "var(--accent-warn)" },
                  { label: "p99 / Max", val: `${report.p99_ms} / ${report.max_ms} ms`, color: "var(--accent-red)" },
                ].map((c) => (
                  <div
                    key={c.label}
                    style={{
                      padding: "10px 12px",
                      borderRadius: 8,
                      border: "1px solid var(--border)",
                      background: "var(--bg-elevated)",
                    }}
                  >
                    <div style={{ fontSize: 10.5, fontWeight: 700, textTransform: "uppercase", color: "var(--text-muted)" }}>
                      {c.label}
                    </div>
                    <div style={{ fontSize: 17, fontWeight: 700, color: c.color, marginTop: 2 }}>{c.val}</div>
                  </div>
                ))}
              </div>

              {/* Latency Histogram */}
              {report.histogram.length > 0 && (
                <div style={{ padding: 12, borderRadius: 8, border: "1px solid var(--border)", background: "var(--bg-elevated)" }}>
                  <div style={{ fontSize: 11.5, fontWeight: 700, color: "var(--text-secondary)", marginBottom: 8 }}>
                    LATENCY DISTRIBUTION ({report.elapsed_ms} ms total wall time{report.cancelled ? " · CANCELLED" : ""})
                  </div>
                  <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                    {report.histogram.map((b) => {
                      const pct = Math.max(2, (b.count / maxBucketCount) * 100);
                      return (
                        <div key={b.label} style={{ display: "grid", gridTemplateColumns: "120px 1fr 54px", alignItems: "center", gap: 10, fontSize: 11.5 }}>
                          <span style={{ fontFamily: "var(--font-mono)", color: "var(--text-secondary)" }}>{b.label}</span>
                          <div style={{ height: 14, borderRadius: 4, background: "var(--bg-surface)", overflow: "hidden" }}>
                            <div style={{ width: `${pct}%`, height: "100%", background: "var(--accent-sql)", borderRadius: 4 }} />
                          </div>
                          <span style={{ textAlign: "right", fontWeight: 600, color: "var(--text-primary)" }}>{b.count}</span>
                        </div>
                      );
                    })}
                  </div>
                </div>
              )}

              {/* Per-Query Breakdown */}
              <div style={{ border: "1px solid var(--border)", borderRadius: 8, overflow: "hidden" }}>
                <table className="data-grid" style={{ width: "100%", borderCollapse: "collapse", fontSize: 12 }}>
                  <thead>
                    <tr style={{ background: "var(--bg-elevated)" }}>
                      <th style={{ textAlign: "left", padding: "7px 10px", borderBottom: "1px solid var(--border)" }}>Query</th>
                      <th style={{ textAlign: "right", padding: "7px 10px", borderBottom: "1px solid var(--border)" }}>Runs</th>
                      <th style={{ textAlign: "right", padding: "7px 10px", borderBottom: "1px solid var(--border)" }}>Errors</th>
                      <th style={{ textAlign: "right", padding: "7px 10px", borderBottom: "1px solid var(--border)" }}>Min</th>
                      <th style={{ textAlign: "right", padding: "7px 10px", borderBottom: "1px solid var(--border)" }}>p50</th>
                      <th style={{ textAlign: "right", padding: "7px 10px", borderBottom: "1px solid var(--border)" }}>p95</th>
                      <th style={{ textAlign: "right", padding: "7px 10px", borderBottom: "1px solid var(--border)" }}>Max</th>
                    </tr>
                  </thead>
                  <tbody>
                    {report.per_query.map((pq) => (
                      <tr key={pq.query_name} style={{ borderBottom: "1px solid var(--grid-border)" }}>
                        <td style={{ padding: "7px 10px", fontWeight: 600 }}>{pq.query_name}</td>
                        <td style={{ padding: "7px 10px", textAlign: "right" }}>{pq.executions}</td>
                        <td style={{ padding: "7px 10px", textAlign: "right", color: pq.errors > 0 ? "var(--accent-red)" : "var(--accent-green)" }}>{pq.errors}</td>
                        <td style={{ padding: "7px 10px", textAlign: "right" }}>{pq.min_ms} ms</td>
                        <td style={{ padding: "7px 10px", textAlign: "right" }}>{pq.p50_ms} ms</td>
                        <td style={{ padding: "7px 10px", textAlign: "right" }}>{pq.p95_ms} ms</td>
                        <td style={{ padding: "7px 10px", textAlign: "right" }}>{pq.max_ms} ms</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>

              {report.sample_errors.length > 0 && (
                <div style={{ padding: 10, borderRadius: 8, border: "1px solid var(--accent-red)", background: "rgba(248, 113, 113, 0.08)", fontSize: 11.5 }}>
                  <div style={{ fontWeight: 700, color: "var(--accent-red)", marginBottom: 4 }}>Sample Errors</div>
                  {report.sample_errors.map((e, i) => (
                    <div key={i} style={{ fontFamily: "var(--font-mono)", color: "var(--text-secondary)", marginTop: 2 }}>{e}</div>
                  ))}
                </div>
              )}
            </>
          )}
        </div>
      </div>
    </div>
  );
};
