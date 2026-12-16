import React, { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Network, Copy, RefreshCw, KeyRound, Eye, Table2, X } from "lucide-react";
import { ConnectionProfile, ErGraph } from "../types";

interface Props {
  profile: ConnectionProfile;
  database: string;
  onToast: (msg: string) => void;
  onClose: () => void;
}

export const DiagramModal: React.FC<Props> = ({ profile, database, onToast, onClose }) => {
  const [graph, setGraph] = useState<ErGraph | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [mode, setMode] = useState<"visual" | "mermaid_er" | "mermaid_lineage">("visual");
  const [maxObjs, setMaxObjs] = useState(30);

  const load = async (cap = maxObjs) => {
    setLoading(true);
    setError(null);
    try {
      const g = await invoke<ErGraph>("build_er_lineage", {
        profile,
        database,
        maxObjects: cap,
      });
      setGraph(g);
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    void load(maxObjs);
  }, [profile.id, database]);

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal wide-modal" onClick={(e) => e.stopPropagation()}>
        <div className="settings-header" style={{ marginBottom: 10 }}>
          <div>
            <h3 style={{ margin: 0, display: "flex", alignItems: "center", gap: 8 }}>
              <Network size={16} color="var(--accent-fabric)" /> ER Diagram &amp; View Lineage — {profile.name}
              {database ? ` · ${database}` : ""}
            </h3>
            <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2 }}>
              Auto-inferred PK/FK relationships and View-to-Table SQL lineage across your schema
            </div>
          </div>
          <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
            <select
              className="select-input"
              style={{ width: 115 }}
              value={maxObjs}
              onChange={(e) => {
                const v = Number(e.target.value);
                setMaxObjs(v);
                void load(v);
              }}
            >
              <option value={20}>Top 20 objs</option>
              <option value={30}>Top 30 objs</option>
              <option value={50}>Top 50 objs</option>
            </select>
            <button className="btn" onClick={() => void load(maxObjs)} disabled={loading}>
              <RefreshCw size={12} /> Refresh
            </button>
            <button className="btn btn-ghost" style={{ padding: "0 6px" }} onClick={onClose}>
              <X size={15} />
            </button>
          </div>
        </div>

        <div className="settings-tabs">
          <button className={`output-tab ${mode === "visual" ? "active" : ""}`} onClick={() => setMode("visual")}>
            Visual Schema &amp; Lineage ({graph?.nodes.length ?? 0} nodes · {graph?.edges.length ?? 0} links)
          </button>
          <button className={`output-tab ${mode === "mermaid_er" ? "active" : ""}`} onClick={() => setMode("mermaid_er")}>
            Mermaid ER
          </button>
          <button className={`output-tab ${mode === "mermaid_lineage" ? "active" : ""}`} onClick={() => setMode("mermaid_lineage")}>
            Mermaid Lineage
          </button>
          {graph && (
            <button
              className="btn"
              style={{ marginLeft: "auto", height: 24, fontSize: 11 }}
              onClick={() => {
                const txt = mode === "mermaid_lineage" ? graph.mermaid_lineage : graph.mermaid_er;
                navigator.clipboard.writeText(txt);
                onToast("Copied Mermaid diagram to clipboard");
              }}
            >
              <Copy size={11} /> Copy Mermaid
            </button>
          )}
        </div>

        {loading && <div style={{ padding: 24, color: "var(--text-muted)" }}>Inspecting tables, columns &amp; view definitions...</div>}
        {error && <div className="msg-error" style={{ padding: 12 }}>{error}</div>}

        {!loading && graph && mode === "visual" && (
          <div style={{ display: "flex", flexDirection: "column", gap: 12, maxHeight: "62vh", overflowY: "auto", overflowX: "hidden", scrollbarGutter: "stable", paddingRight: 10, boxSizing: "border-box" }}>
            {graph.edges.length > 0 && (
              <div className="diff-side-box">
                <div className="settings-section-title" style={{ marginBottom: 6 }}>
                  Detected Relationships &amp; View Lineage ({graph.edges.length})
                </div>
                <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                  {graph.edges.map((e, idx) => (
                    <span key={idx} className={`er-edge-pill er-edge-${e.kind}`}>
                      <strong>{e.from_id}</strong> {e.kind === "lineage" ? "→ reads →" : `—(${e.label})→`} <strong>{e.to_id}</strong>
                    </span>
                  ))}
                </div>
              </div>
            )}

            <div className="er-grid">
              {graph.nodes.map((n) => (
                <div key={n.id} className={`er-card ${n.kind === "VIEW" ? "er-card-view" : ""}`}>
                  <div className="er-card-head" title={`${n.id} (${n.kind})`}>
                    {n.kind === "VIEW" ? (
                      <Eye size={12} color="var(--accent-fabric)" />
                    ) : (
                      <Table2 size={12} color="var(--accent-sql)" />
                    )}
                    <strong className="er-card-title">{n.id}</strong>
                    <span className="tree-meta">{n.kind}</span>
                  </div>
                  <div className="er-cols">
                    {n.columns.slice(0, 14).map((c) => (
                      <div key={c.name} className="er-col-row">
                        <span className="er-col-name" title={c.name}>
                          {c.is_primary_key && <KeyRound size={10} color="var(--accent-warn)" style={{ flexShrink: 0 }} />}
                          <span>{c.name}</span>
                        </span>
                        <span className="er-col-type" title={c.data_type}>{c.data_type}</span>
                      </div>
                    ))}
                    {n.columns.length > 14 && (
                      <div style={{ fontSize: 10, color: "var(--text-muted)", paddingTop: 3 }}>
                        +{n.columns.length - 14} more columns
                      </div>
                    )}
                  </div>
                </div>
              ))}
            </div>
          </div>
        )}

        {!loading && graph && mode !== "visual" && (
          <pre className="history-sql" style={{ maxHeight: "58vh", fontSize: 12 }}>
            {mode === "mermaid_er" ? graph.mermaid_er : graph.mermaid_lineage}
          </pre>
        )}
      </div>
    </div>
  );
};
