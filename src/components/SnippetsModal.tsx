import React, { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { BookMarked, Plus, Trash2, Play, FilePlus2, X } from "lucide-react";
import { SavedSnippet } from "../types";

interface Props {
  onInsertSql: (sql: string) => void;
  onRunSql: (sql: string) => void;
  onToast: (msg: string) => void;
  onClose: () => void;
}

interface ParamDef {
  name: string;
  defaultVal: string;
}

function extractParams(sql: string): ParamDef[] {
  const re = /\{\{\s*([A-Za-z0-9_]+)(?::([^}]*))?\s*\}\}/g;
  const seen = new Map<string, string>();
  let m: RegExpExecArray | null;
  while ((m = re.exec(sql)) !== null) {
    if (!seen.has(m[1])) {
      seen.set(m[1], (m[2] ?? "").trim());
    }
  }
  return Array.from(seen.entries()).map(([name, defaultVal]) => ({ name, defaultVal }));
}

function substituteParams(sql: string, values: Record<string, string>): string {
  return sql.replace(/\{\{\s*([A-Za-z0-9_]+)(?::([^}]*))?\s*\}\}/g, (_all, name, def) => {
    const v = values[name];
    return v !== undefined && v !== "" ? v : (def ?? "").trim();
  });
}

export const SnippetsModal: React.FC<Props> = ({ onInsertSql, onRunSql, onToast, onClose }) => {
  const [snippets, setSnippets] = useState<SavedSnippet[]>([]);
  const [selectedId, setSelectedId] = useState<string>("");
  const [paramValues, setParamValues] = useState<Record<string, string>>({});
  const [editing, setEditing] = useState<SavedSnippet | null>(null);

  useEffect(() => {
    invoke<SavedSnippet[]>("get_snippets")
      .then((list) => {
        setSnippets(list);
        if (list[0]) setSelectedId(list[0].id);
      })
      .catch(() => {});
  }, []);

  const selected = useMemo(
    () => snippets.find((s) => s.id === selectedId) || snippets[0] || null,
    [snippets, selectedId]
  );

  const params = useMemo(() => (selected ? extractParams(selected.sql) : []), [selected]);

  useEffect(() => {
    const next: Record<string, string> = {};
    for (const p of params) {
      next[p.name] = p.defaultVal;
    }
    setParamValues(next);
  }, [selected?.id]);

  const renderedSql = useMemo(
    () => (selected ? substituteParams(selected.sql, paramValues) : ""),
    [selected, paramValues]
  );

  const saveSnippetList = async (next: SavedSnippet[]) => {
    const saved = await invoke<SavedSnippet[]>("save_snippets", { snippets: next });
    setSnippets(saved);
  };

  const handleSaveNew = async () => {
    if (!editing || !editing.name.trim() || !editing.sql.trim()) return;
    const exists = snippets.some((s) => s.id === editing.id);
    const next = exists
      ? snippets.map((s) => (s.id === editing.id ? editing : s))
      : [...snippets, editing];
    await saveSnippetList(next);
    setSelectedId(editing.id);
    setEditing(null);
    onToast(`Saved snippet "${editing.name}"`);
  };

  const handleDelete = async (id: string) => {
    const next = snippets.filter((s) => s.id !== id);
    await saveSnippetList(next);
    if (selectedId === id) setSelectedId(next[0]?.id || "");
    onToast("Deleted snippet");
  };

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal wide-modal" onClick={(e) => e.stopPropagation()}>
        <div className="settings-header" style={{ marginBottom: 12 }}>
          <div>
            <h3 style={{ margin: 0, display: "flex", alignItems: "center", gap: 8 }}>
              <BookMarked size={16} color="var(--accent-fabric)" /> Parameterized SQL Snippets
            </h3>
            <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2 }}>
              Reusable SQL templates with <code>{"{{param}}"}</code> or <code>{"{{param:default}}"}</code> placeholders across all 12 engines
            </div>
          </div>
          <div style={{ display: "flex", gap: 6 }}>
            <button
              className="btn"
              onClick={() =>
                setEditing({
                  id: `snip-${Date.now()}`,
                  name: "",
                  description: "",
                  engine: "",
                  sql: "SELECT *\nFROM {{table_name}}\nWHERE created_at >= '{{start_date:2026-01-01}}'\nLIMIT 100;",
                })
              }
            >
              <Plus size={12} /> New Snippet
            </button>
            <button className="btn btn-ghost" style={{ padding: "0 6px" }} onClick={onClose}>
              <X size={15} />
            </button>
          </div>
        </div>

        {editing ? (
          <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
            <div className="form-grid">
              <div className="form-field">
                <label>Snippet Name</label>
                <input
                  className="text-input"
                  value={editing.name}
                  onChange={(e) => setEditing({ ...editing, name: e.target.value })}
                  placeholder="e.g. Monthly Revenue Rollup"
                />
              </div>
              <div className="form-field">
                <label>Description</label>
                <input
                  className="text-input"
                  value={editing.description}
                  onChange={(e) => setEditing({ ...editing, description: e.target.value })}
                  placeholder="Short description"
                />
              </div>
              <div className="form-field full">
                <label>SQL Template (use {"{{param}}"} or {"{{param:default}}"})</label>
                <textarea
                  className="ai-textarea"
                  rows={8}
                  style={{ fontFamily: "var(--font-mono)", fontSize: 12 }}
                  value={editing.sql}
                  onChange={(e) => setEditing({ ...editing, sql: e.target.value })}
                />
              </div>
            </div>
            <div className="modal-footer">
              <button className="btn btn-ghost" onClick={() => setEditing(null)}>Cancel</button>
              <button className="btn btn-primary" onClick={() => void handleSaveNew()}>Save Snippet</button>
            </div>
          </div>
        ) : (
          <div className="snippets-layout">
            <div className="snippets-list">
              {snippets.map((s) => (
                <div
                  key={s.id}
                  className={`snippet-item ${selected?.id === s.id ? "active" : ""}`}
                  onClick={() => setSelectedId(s.id)}
                >
                  <div style={{ fontWeight: 600, fontSize: 12 }}>{s.name}</div>
                  {s.description && (
                    <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2 }}>{s.description}</div>
                  )}
                </div>
              ))}
            </div>

            {selected && (
              <div className="snippets-detail">
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", marginBottom: 8 }}>
                  <strong>{selected.name}</strong>
                  <div style={{ display: "flex", gap: 6 }}>
                    <button className="btn" style={{ height: 24, fontSize: 11 }} onClick={() => setEditing(selected)}>
                      Edit
                    </button>
                    <button
                      className="btn btn-ghost"
                      style={{ height: 24, padding: "0 6px" }}
                      onClick={() => void handleDelete(selected.id)}
                    >
                      <Trash2 size={12} />
                    </button>
                  </div>
                </div>

                {params.length > 0 && (
                  <div className="diff-side-box" style={{ marginBottom: 10 }}>
                    <div className="settings-section-title" style={{ marginBottom: 6 }}>Parameters</div>
                    <div className="form-grid">
                      {params.map((p) => (
                        <div key={p.name} className="form-field">
                          <label>{p.name}</label>
                          <input
                            className="text-input"
                            value={paramValues[p.name] ?? ""}
                            placeholder={p.defaultVal || `Enter ${p.name}`}
                            onChange={(e) =>
                              setParamValues((prev) => ({ ...prev, [p.name]: e.target.value }))
                            }
                          />
                        </div>
                      ))}
                    </div>
                  </div>
                )}

                <div className="settings-section-title" style={{ marginBottom: 4 }}>Rendered SQL Preview</div>
                <pre className="history-sql" style={{ maxHeight: 200 }}>{renderedSql}</pre>

                <div style={{ display: "flex", gap: 8, marginTop: 10 }}>
                  <button
                    className="btn"
                    onClick={() => {
                      onInsertSql(renderedSql);
                      onClose();
                    }}
                  >
                    <FilePlus2 size={12} /> Insert into Editor
                  </button>
                  <button
                    className="btn btn-primary"
                    onClick={() => {
                      onRunSql(renderedSql);
                      onClose();
                    }}
                  >
                    <Play size={12} fill="currentColor" /> Insert &amp; Execute
                  </button>
                </div>
              </div>
            )}
          </div>
        )}
      </div>
    </div>
  );
};
