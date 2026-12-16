import React, { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Network, Copy, RefreshCw, KeyRound, Eye, Table2, X, Crosshair } from "lucide-react";
import { ConnectionProfile, ErGraph, ObjectItem } from "../types";

interface Props {
  profile: ConnectionProfile;
  database: string;
  initialFocus?: string;
  onToast: (msg: string) => void;
  onClose: () => void;
}

export const DiagramModal: React.FC<Props> = ({
  profile,
  database,
  initialFocus,
  onToast,
  onClose,
}) => {
  const [graph, setGraph] = useState<ErGraph | null>(null);
  const [allObjects, setAllObjects] = useState<ObjectItem[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [mode, setMode] = useState<"visual" | "mermaid_er" | "mermaid_lineage">("visual");
  const [maxObjs, setMaxObjs] = useState(30);
  const [focusObject, setFocusObject] = useState<string>(initialFocus || "");
  const [schemaFilter, setSchemaFilter] = useState<string>("");
  const [focusSearch, setFocusSearch] = useState<string>(initialFocus || "");

  const load = async (cap = maxObjs, focus = focusObject, schema = schemaFilter) => {
    setLoading(true);
    setError(null);
    try {
      const g = await invoke<ErGraph>("build_er_lineage", {
        profile,
        database,
        maxObjects: cap,
        focusObject: focus.trim() ? focus.trim() : null,
        schemaFilter: !focus.trim() && schema.trim() ? schema.trim() : null,
      });
      setGraph(g);
    } catch (e) {
      setError(String(e));
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    const initFocus = initialFocus || "";
    setFocusObject(initFocus);
    setFocusSearch(initFocus);
    void load(maxObjs, initFocus, schemaFilter);

    // Fetch full object catalog once so users can filter by schema or focus any table/view
    invoke<ObjectItem[]>("list_objects", { profile, database })
      .then((objs) => setAllObjects(objs.filter((o) => o.kind === "TABLE" || o.kind === "VIEW")))
      .catch(() => setAllObjects([]));
  }, [profile.id, database, initialFocus]);

  const schemas = useMemo(() => {
    const s = new Set<string>();
    for (const o of allObjects) {
      if (o.schema) s.add(o.schema);
    }
    return Array.from(s).sort((a, b) => a.localeCompare(b));
  }, [allObjects]);

  const objectIds = useMemo(() => {
    return allObjects
      .map((o) => (o.schema ? `${o.schema}.${o.name}` : o.name))
      .sort((a, b) => a.localeCompare(b));
  }, [allObjects]);

  const applyFocus = (nextFocus: string) => {
    const trimmed = nextFocus.trim();
    setFocusObject(trimmed);
    setFocusSearch(trimmed);
    void load(maxObjs, trimmed, schemaFilter);
  };

  const focusLow = focusObject.trim().toLowerCase();

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal wide-modal" onClick={(e) => e.stopPropagation()}>
        <div className="settings-header" style={{ marginBottom: 10 }}>
          <div style={{ minWidth: 0 }}>
            <h3 style={{ margin: 0, display: "flex", alignItems: "center", gap: 8 }}>
              <Network size={16} color="var(--accent-fabric)" style={{ flexShrink: 0 }} />
              <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                ER Diagram &amp; View Lineage — {profile.name}
                {database ? ` · ${database}` : ""}
              </span>
            </h3>
            <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2 }}>
              {focusObject
                ? `Tracing upstream view sources, FK relationships & downstream views for ${focusObject}`
                : "Auto-inferred PK/FK relationships and View-to-Table SQL lineage across your schema"}
            </div>
          </div>
          <div style={{ display: "flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
            <button
              className="btn"
              onClick={() => void load(maxObjs, focusObject, schemaFilter)}
              disabled={loading}
            >
              <RefreshCw size={12} /> Refresh
            </button>
            <button className="btn btn-ghost" style={{ padding: "0 6px" }} onClick={onClose}>
              <X size={15} />
            </button>
          </div>
        </div>

        {/* Scope & Focus Controls */}
        <div
          style={{
            display: "flex",
            alignItems: "center",
            gap: 8,
            flexWrap: "wrap",
            marginBottom: 10,
            padding: "8px 10px",
            background: "var(--bg-root)",
            border: "1px solid var(--border)",
            borderRadius: 8,
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 6, flex: "1 1 240px", minWidth: 0 }}>
            <Crosshair size={13} color="var(--accent-fabric)" style={{ flexShrink: 0 }} />
            <input
              list="er-focus-objects"
              className="text-input"
              style={{ flex: 1, minWidth: 0, height: 28, fontSize: 12 }}
              placeholder="Focus any table or view (e.g. dbo.vw_sales)..."
              value={focusSearch}
              onChange={(e) => setFocusSearch(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  applyFocus(focusSearch);
                }
              }}
            />
            <datalist id="er-focus-objects">
              {objectIds.map((id) => (
                <option key={id} value={id} />
              ))}
            </datalist>
            <button
              className="btn btn-primary"
              style={{ height: 28, fontSize: 11, padding: "0 10px" }}
              onClick={() => applyFocus(focusSearch)}
              disabled={loading}
            >
              Focus
            </button>
            {focusObject && (
              <button
                className="btn"
                style={{ height: 28, fontSize: 11, padding: "0 8px" }}
                onClick={() => applyFocus("")}
                disabled={loading}
                title="Show full schema instead of focused object"
              >
                Clear
              </button>
            )}
          </div>

          {!focusObject && schemas.length > 1 && (
            <select
              className="select-input"
              style={{ width: 140, height: 28, fontSize: 12 }}
              value={schemaFilter}
              onChange={(e) => {
                const sf = e.target.value;
                setSchemaFilter(sf);
                void load(maxObjs, "", sf);
              }}
            >
              <option value="">All Schemas ({schemas.length})</option>
              {schemas.map((s) => (
                <option key={s} value={s}>
                  Schema: {s}
                </option>
              ))}
            </select>
          )}

          <select
            className="select-input"
            style={{ width: 120, height: 28, fontSize: 12 }}
            value={maxObjs}
            onChange={(e) => {
              const v = Number(e.target.value);
              setMaxObjs(v);
              void load(v, focusObject, schemaFilter);
            }}
          >
            <option value={30}>Top 30 objs</option>
            <option value={50}>Top 50 objs</option>
            <option value={100}>Top 100 objs</option>
            <option value={250}>All (up to 250)</option>
          </select>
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

        {loading && (
          <div style={{ padding: 24, color: "var(--text-muted)", display: "flex", alignItems: "center", gap: 8 }}>
            <RefreshCw size={14} className="ai-spin" />
            <span>
              {focusObject
                ? `Tracing lineage and relationships for ${focusObject}...`
                : "Inspecting tables, columns & view definitions (cloud catalogs may take a few seconds)..."}
            </span>
          </div>
        )}
        {error && <div className="msg-error" style={{ padding: 12 }}>{error}</div>}

        {!loading && graph && mode === "visual" && (
          <div
            style={{
              display: "flex",
              flexDirection: "column",
              gap: 12,
              maxHeight: "56vh",
              overflowY: "auto",
              overflowX: "hidden",
              scrollbarGutter: "stable",
              paddingRight: 10,
              boxSizing: "border-box",
            }}
          >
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
              {graph.nodes.map((n) => {
                const isFocused =
                  focusLow.length > 0 &&
                  (n.id.toLowerCase() === focusLow || n.name.toLowerCase() === focusLow);
                return (
                  <div
                    key={n.id}
                    className={`er-card ${n.kind === "VIEW" ? "er-card-view" : ""} ${
                      isFocused ? "er-card-focused" : ""
                    }`}
                  >
                    <div className="er-card-head" title={`${n.id} (${n.kind})`}>
                      {n.kind === "VIEW" ? (
                        <Eye size={12} color="var(--accent-fabric)" />
                      ) : (
                        <Table2 size={12} color="var(--accent-sql)" />
                      )}
                      <strong className="er-card-title">{n.id}</strong>
                      {isFocused && <span className="er-focus-badge">FOCUS</span>}
                      <span className="tree-meta">{n.kind}</span>
                      {!isFocused && (
                        <button
                          className="btn btn-ghost"
                          style={{ height: 18, width: 18, padding: 0, flexShrink: 0 }}
                          title={`Focus ER & Lineage on ${n.id}`}
                          onClick={() => applyFocus(n.id)}
                        >
                          <Crosshair size={11} />
                        </button>
                      )}
                    </div>
                    <div className="er-cols">
                      {n.columns.slice(0, 14).map((c) => (
                        <div key={c.name} className="er-col-row">
                          <span className="er-col-name" title={c.name}>
                            {c.is_primary_key && (
                              <KeyRound size={10} color="var(--accent-warn)" style={{ flexShrink: 0 }} />
                            )}
                            <span>{c.name}</span>
                          </span>
                          <span className="er-col-type" title={c.data_type}>
                            {c.data_type}
                          </span>
                        </div>
                      ))}
                      {n.columns.length > 14 && (
                        <div style={{ fontSize: 10, color: "var(--text-muted)", paddingTop: 3 }}>
                          +{n.columns.length - 14} more columns
                        </div>
                      )}
                    </div>
                  </div>
                );
              })}
            </div>
          </div>
        )}

        {!loading && graph && mode !== "visual" && (
          <pre className="history-sql" style={{ maxHeight: "54vh", fontSize: 12 }}>
            {mode === "mermaid_lineage" ? graph.mermaid_lineage : graph.mermaid_er}
          </pre>
        )}
      </div>
    </div>
  );
};
