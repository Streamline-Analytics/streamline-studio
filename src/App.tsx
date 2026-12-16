import React, { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { save } from "@tauri-apps/plugin-dialog";
import Editor, { OnMount } from "@monaco-editor/react";
import type * as Monaco from "monaco-editor";
import {
  Play,
  Square,
  GitBranch,
  Plus,
  X,
  Download,
  Upload,
  Copy,
  RefreshCw,
  LogIn,
  Table2,
  Terminal,
  Sparkles,
  Settings,
} from "lucide-react";
import {
  AppSettings,
  ConnectionProfile,
  DEFAULT_SETTINGS,
  ObjectItem,
  QueryResultPayload,
  QueryTab,
} from "./types";
import { ObjectExplorer } from "./components/ObjectExplorer";
import { ConnectionModal } from "./components/ConnectionModal";
import { ImportModal } from "./components/ImportModal";
import { PlanView } from "./components/PlanView";
import { SettingsModal } from "./components/SettingsModal";
import streamlineMark from "./assets/streamline-mark.svg";

let tabCounter = 1;

function createTab(conn: ConnectionProfile | null, title?: string, sql = "", db = ""): QueryTab {
  const idx = tabCounter++;
  return {
    id: `tab-${Date.now()}-${idx}`,
    title: title || `Query ${idx}.sql`,
    connectionId: conn?.id ?? null,
    database: db || conn?.database || "",
    sql:
      sql ||
      (conn?.engine === "athena"
        ? "-- Amazon Athena (Trino SQL)\nSELECT 1 AS ok, CURRENT_DATE AS today;"
        : "-- T-SQL (SQL Server / Microsoft Fabric)\nSELECT TOP 20 * FROM INFORMATION_SCHEMA.TABLES;"),
    running: false,
    result: null,
    error: null,
    activeOutputTab: "results",
    activeResultSetIdx: 0,
  };
}

export const App: React.FC = () => {
  const [connections, setConnections] = useState<ConnectionProfile[]>([]);
  const [tabs, setTabs] = useState<QueryTab[]>(() => [createTab(null, "Query 1.sql")]);
  const [activeTabId, setActiveTabId] = useState<string>(() => "");
  const [showConnModal, setShowConnModal] = useState(false);
  const [editingConn, setEditingConn] = useState<ConnectionProfile | null>(null);
  const [showImportModal, setShowImportModal] = useState(false);
  const [showSettingsModal, setShowSettingsModal] = useState(false);
  const [settings, setSettings] = useState<AppSettings>(() => {
    try {
      const raw = localStorage.getItem("streamline_studio_settings");
      if (raw) return { ...DEFAULT_SETTINGS, ...JSON.parse(raw) };
    } catch {
      // ignore invalid storage
    }
    return DEFAULT_SETTINGS;
  });
  const [systemDark, setSystemDark] = useState<boolean>(() =>
    window.matchMedia ? window.matchMedia("(prefers-color-scheme: dark)").matches : true
  );
  const [gridFilter, setGridFilter] = useState("");
  const [toast, setToast] = useState<string | null>(null);
  const [authBusy, setAuthBusy] = useState(false);
  const [sidebarWidth, setSidebarWidth] = useState(300);
  const [editorPct, setEditorPct] = useState(46);
  const [draggingAxis, setDraggingAxis] = useState<"v" | "h" | null>(null);
  const mainPaneRef = useRef<HTMLElement | null>(null);
  const editorRef = useRef<Monaco.editor.IStandaloneCodeEditor | null>(null);
  const schemaObjectsRef = useRef<ObjectItem[]>([]);

  useEffect(() => {
    if (!draggingAxis) return;
    const onMove = (e: MouseEvent) => {
      if (draggingAxis === "v") {
        setSidebarWidth(Math.max(200, Math.min(560, e.clientX)));
      } else if (draggingAxis === "h" && mainPaneRef.current) {
        const rect = mainPaneRef.current.getBoundingClientRect();
        const tabBarH = 34;
        const usableH = Math.max(200, rect.height - tabBarH);
        const relY = e.clientY - rect.top - tabBarH;
        const pct = (relY / usableH) * 100;
        setEditorPct(Math.max(18, Math.min(82, pct)));
      }
    };
    const onUp = () => setDraggingAxis(null);
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
    return () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
  }, [draggingAxis]);

  const resolvedTheme: "dark" | "light" =
    settings.theme === "system" ? (systemDark ? "dark" : "light") : settings.theme;

  useEffect(() => {
    const mq = window.matchMedia?.("(prefers-color-scheme: dark)");
    if (!mq) return;
    const onChange = (e: MediaQueryListEvent) => setSystemDark(e.matches);
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }, []);

  useEffect(() => {
    document.documentElement.dataset.theme = resolvedTheme;
  }, [resolvedTheme]);

  useEffect(() => {
    try {
      localStorage.setItem("streamline_studio_settings", JSON.stringify(settings));
    } catch {
      // ignore storage quota errors
    }
  }, [settings]);

  const showToast = (msg: string) => {
    setToast(msg);
    setTimeout(() => setToast((cur) => (cur === msg ? null : cur)), 3200);
  };

  useEffect(() => {
    setActiveTabId((prev) => prev || tabs[0]?.id || "");
  }, [tabs]);

  useEffect(() => {
    invoke<ConnectionProfile[]>("get_connections")
      .then((conns) => {
        setConnections(conns);
        if (conns.length > 0) {
          setTabs((prev) =>
            prev.map((t, i) =>
              i === 0 && !t.connectionId
                ? { ...t, connectionId: conns[0].id, database: conns[0].database }
                : t
            )
          );
        }
      })
      .catch((e) => showToast(`Failed loading connections: ${e}`));
  }, []);

  const activeTab = useMemo(
    () => tabs.find((t) => t.id === activeTabId) || tabs[0],
    [tabs, activeTabId]
  );

  const activeConn = useMemo(
    () => connections.find((c) => c.id === activeTab?.connectionId) || null,
    [connections, activeTab]
  );

  const updateTab = (id: string, patch: Partial<QueryTab>) => {
    setTabs((prev) => prev.map((t) => (t.id === id ? { ...t, ...patch } : t)));
  };

  const handleSaveConnection = async (profile: ConnectionProfile) => {
    const updated = await invoke<ConnectionProfile[]>("save_connection", { profile });
    setConnections(updated);
    const saved = updated.find((c) => c.name === profile.name) || updated[updated.length - 1];
    if (saved && activeTab && !activeTab.connectionId) {
      updateTab(activeTab.id, { connectionId: saved.id, database: saved.database });
    }
    showToast(`Saved connection "${profile.name}"`);
  };

  const handleDeleteConnection = async (id: string) => {
    const updated = await invoke<ConnectionProfile[]>("delete_connection", { id });
    setConnections(updated);
    showToast("Connection deleted");
  };

  const runQuery = async (estimatedPlan = false, overrideSql?: string, overrideTab?: QueryTab, overrideConn?: ConnectionProfile) => {
    const tab = overrideTab || activeTab;
    const conn = overrideConn || connections.find((c) => c.id === tab?.connectionId) || null;
    if (!tab) return;
    if (!conn) {
      setEditingConn(null);
      setShowConnModal(true);
      showToast("Add or select a connection first");
      return;
    }

    let sqlToRun = overrideSql ?? tab.sql;
    if (!overrideSql && editorRef.current) {
      const sel = editorRef.current.getSelection();
      if (sel && !sel.isEmpty()) {
        const selectedText = editorRef.current.getModel()?.getValueInRange(sel) || "";
        if (selectedText.trim()) {
          sqlToRun = selectedText;
        }
      }
    }
    if (!sqlToRun.trim()) return;

    updateTab(tab.id, { running: true, error: null });
    try {
      const res = await invoke<QueryResultPayload>("execute_query", {
        tabId: tab.id,
        profile: conn,
        database: tab.database || conn.database || null,
        sql: sqlToRun,
        maxRows: settings.maxRows,
        estimatedPlan,
      });
      const hasError = res.messages.some((m) => m.level === "error");
      const nextOutTab = estimatedPlan && (res.plan_tree || res.plan_xml)
        ? "plan"
        : res.result_sets.length > 0 && !hasError
        ? "results"
        : "messages";
      updateTab(tab.id, {
        running: false,
        result: res,
        error: null,
        activeOutputTab: nextOutTab,
        activeResultSetIdx: 0,
      });
    } catch (e) {
      updateTab(tab.id, {
        running: false,
        error: String(e),
        activeOutputTab: "messages",
      });
    }
  };

  const cancelActiveQuery = async () => {
    if (!activeTab) return;
    await invoke<boolean>("cancel_query", { tabId: activeTab.id });
    updateTab(activeTab.id, { running: false });
    showToast("Query cancelled");
  };

  const quoteObj = (conn: ConnectionProfile, db: string, obj: ObjectItem): string => {
    switch (conn.engine) {
      case "athena":
        return `"${db}"."${obj.name}"`;
      case "snowflake":
        return `"${db}"."${obj.schema}"."${obj.name}"`;
      case "databricks":
        return conn.catalog
          ? `\`${conn.catalog}\`.\`${db}\`.\`${obj.name}\``
          : `\`${db}\`.\`${obj.name}\``;
      default:
        return `[${obj.schema}].[${obj.name}]`;
    }
  };

  const handleSelectTop1000 = (conn: ConnectionProfile, db: string, obj: ObjectItem) => {
    const target = quoteObj(conn, db, obj);
    const sql =
      conn.engine === "fabric" || conn.engine === "sql_server"
        ? `SELECT TOP 1000 *\nFROM ${target};`
        : `SELECT *\nFROM ${target}\nLIMIT 1000;`;
    const newTab = createTab(conn, `${obj.name}.sql`, sql, db);
    setTabs((prev) => [...prev, newTab]);
    setActiveTabId(newTab.id);
    setTimeout(() => runQuery(false, sql, newTab, conn), 60);
  };

  const handleCountRows = (conn: ConnectionProfile, db: string, obj: ObjectItem) => {
    const target = quoteObj(conn, db, obj);
    const sql = `SELECT COUNT(*) AS row_count\nFROM ${target};`;
    const newTab = createTab(conn, `Count_${obj.name}.sql`, sql, db);
    setTabs((prev) => [...prev, newTab]);
    setActiveTabId(newTab.id);
    setTimeout(() => runQuery(false, sql, newTab, conn), 60);
  };

  const handleScriptObject = async (
    conn: ConnectionProfile,
    db: string,
    obj: ObjectItem,
    asAlter = false
  ) => {
    try {
      showToast(`Loading definition for ${obj.schema}.${obj.name}...`);
      let ddl = await invoke<string>("script_object", {
        profile: conn,
        database: db,
        schema: obj.schema,
        name: obj.name,
        kind: obj.kind,
      });
      if (asAlter) {
        ddl = ddl.replace(
          /^\s*CREATE\s+(VIEW|PROC|PROCEDURE|FUNCTION)\b/i,
          "CREATE OR ALTER $1"
        );
      }
      const newTab = createTab(conn, `${obj.name}.sql`, ddl, db);
      setTabs((prev) => [...prev, newTab]);
      setActiveTabId(newTab.id);
    } catch (e) {
      showToast(`Script error: ${e}`);
    }
  };

  const handleNewQueryInDb = (conn: ConnectionProfile, db: string) => {
    const nt = createTab(conn, undefined, "", db);
    setTabs((prev) => [...prev, nt]);
    setActiveTabId(nt.id);
  };

  const activeGrid = activeTab?.result?.result_sets?.[activeTab.activeResultSetIdx] || null;

  const filteredRows = useMemo(() => {
    if (!activeGrid) return [];
    const q = gridFilter.trim().toLowerCase();
    if (!q) return activeGrid.rows;
    return activeGrid.rows.filter((r) => r.some((cell) => cell && cell.toLowerCase().includes(q)));
  }, [activeGrid, gridFilter]);

  const handleExport = async (format: "csv" | "xlsx" | "parquet") => {
    if (!activeGrid) return;
    const path = await save({
      defaultPath: `query_results.${format}`,
      filters: [{ name: format.toUpperCase(), extensions: [format] }],
    });
    if (!path) return;
    try {
      const count = await invoke<number>("export_results", {
        grid: activeGrid,
        path,
        format,
      });
      showToast(`Exported ${count.toLocaleString()} rows to ${format.toUpperCase()}`);
    } catch (e) {
      showToast(`Export failed: ${e}`);
    }
  };

  const copyGridWithHeaders = () => {
    if (!activeGrid) return;
    const header = activeGrid.columns.map((c) => c.name).join("\t");
    const body = filteredRows
      .slice(0, 10000)
      .map((r) => r.map((c) => (c === null ? "NULL" : c.replace(/\t|\n/g, " "))).join("\t"))
      .join("\n");
    navigator.clipboard.writeText(`${header}\n${body}`);
    showToast(`Copied ${Math.min(filteredRows.length, 10000).toLocaleString()} rows (TSV with headers)`);
  };

  const handleEditorMount: OnMount = (editor, monaco) => {
    editorRef.current = editor;
    // Cmd+Enter and F5 execute query (classic SSMS!)
    editor.addCommand(monaco.KeyMod.CtrlCmd | monaco.KeyCode.Enter, () => {
      runQuery(false);
    });
    editor.addCommand(monaco.KeyCode.F5, () => {
      runQuery(false);
    });

    // Register lightweight schema-aware SQL autocomplete
    monaco.languages.registerCompletionItemProvider("sql", {
      provideCompletionItems: (model, position) => {
        const word = model.getWordUntilPosition(position);
        const range = {
          startLineNumber: position.lineNumber,
          endLineNumber: position.lineNumber,
          startColumn: word.startColumn,
          endColumn: word.endColumn,
        };
        const suggestions = schemaObjectsRef.current.map((o) => ({
          label: `${o.schema}.${o.name}`,
          kind:
            o.kind === "VIEW"
              ? monaco.languages.CompletionItemKind.Interface
              : monaco.languages.CompletionItemKind.Class,
          insertText: `[${o.schema}].[${o.name}]`,
          detail: o.kind,
          range,
        }));
        return { suggestions };
      },
    });
  };

  // Global keyboard shortcuts (Cmd+T new tab, Cmd+, settings)
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "t") {
        e.preventDefault();
        const nt = createTab(activeConn);
        setTabs((prev) => [...prev, nt]);
        setActiveTabId(nt.id);
      } else if ((e.metaKey || e.ctrlKey) && e.key === ",") {
        e.preventDefault();
        setShowSettingsModal((prev) => !prev);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [activeConn]);

  const handleTopbarMouseDown = (e: React.MouseEvent<HTMLElement>) => {
    if (e.button !== 0) return;
    const target = e.target as HTMLElement | null;
    if (target?.closest("button, input, select, option, a")) return;
    if (e.detail === 2) {
      void getCurrentWindow().toggleMaximize();
    } else {
      void getCurrentWindow().startDragging();
    }
  };

  return (
    <div className="app-shell">
      {/* Top Toolbar */}
      <header className="topbar" onMouseDown={handleTopbarMouseDown}>
        <div className="brand">
          <img src={streamlineMark} alt="Streamline Analytics" className="brand-logo" draggable={false} />
          <span>Streamline Studio</span>
        </div>

        <select
          className="select-input topbar-conn-select"
          value={activeTab?.connectionId || ""}
          onChange={(e) => {
            const c = connections.find((x) => x.id === e.target.value);
            if (activeTab && c) {
              updateTab(activeTab.id, { connectionId: c.id, database: c.database });
            }
          }}
        >
          <option value="">Select Connection...</option>
          {connections.map((c) => (
            <option key={c.id} value={c.id}>
              [{c.engine === "sql_server" ? "SQL" : c.engine.toUpperCase()}] {c.name}
            </option>
          ))}
        </select>

        {activeConn && (
          <input
            className="text-input topbar-db-input"
            placeholder="Database / Schema"
            value={activeTab?.database || ""}
            onChange={(e) => activeTab && updateTab(activeTab.id, { database: e.target.value })}
          />
        )}

        <div className="toolbar-sep" />

        {!activeTab?.running ? (
          <button
            className="btn btn-primary"
            onClick={() => runQuery(false)}
            title="Run Query or Selection (⌘↵ / F5)"
          >
            <Play size={13} fill="currentColor" /> Execute
          </button>
        ) : (
          <button className="btn btn-danger" onClick={cancelActiveQuery}>
            <Square size={12} fill="currentColor" /> Cancel
          </button>
        )}

        {activeConn && (
          <button
            className="btn"
            disabled={activeTab?.running}
            onClick={() => runQuery(true)}
            title={
              activeConn.engine === "athena"
                ? "Estimated Execution Plan (EXPLAIN FORMAT JSON — zero data scanned)"
                : activeConn.engine === "snowflake"
                ? "Estimated Execution Plan (EXPLAIN USING JSON — zero compute scan)"
                : activeConn.engine === "databricks"
                ? "Estimated Execution Plan (EXPLAIN FORMATTED — Spark/Photon physical plan)"
                : "Estimated Execution Plan (SHOWPLAN_XML)"
            }
          >
            <GitBranch size={13} /> Est. Plan
          </button>
        )}

        {activeConn && (activeConn.engine === "fabric" || activeConn.engine === "sql_server") && (
          <>
            <div className="toolbar-sep" />
            <button className="btn" onClick={() => setShowImportModal(true)} title="Import CSV / Excel into SQL Server">
              <Upload size={13} /> Import
            </button>
          </>
        )}

        <div className="topbar-right">
          {activeConn?.engine === "athena" && activeConn.auth_mode === "aws_sso" && (
            <button
              className="btn"
              style={{ borderColor: "rgba(249, 115, 22, 0.55)", color: "var(--accent-athena)" }}
              disabled={authBusy}
              title="Sign in via Native AWS IAM Identity Center Browser SSO (App Sandbox compatible)"
              onClick={async () => {
                setAuthBusy(true);
                showToast("Opening browser for AWS IAM Identity Center SSO...");
                try {
                  const m = await invoke<string>("aws_native_sso_login", { profile: activeConn });
                  showToast(m);
                } catch (e) {
                  showToast(String(e));
                } finally {
                  setAuthBusy(false);
                }
              }}
            >
              <LogIn size={13} /> {authBusy ? "Signing in..." : "AWS SSO"}
            </button>
          )}
          {activeConn?.engine === "athena" && activeConn.auth_mode === "aws_profile" && (
            <button
              className="btn"
              style={{ borderColor: "rgba(249, 115, 22, 0.55)", color: "var(--accent-athena)" }}
              disabled={authBusy}
              title={`Sign in to AWS SSO (${activeConn.aws_profile || "default"})`}
              onClick={async () => {
                setAuthBusy(true);
                showToast(`Opening browser for AWS SSO login (${activeConn.aws_profile || "default"})...`);
                try {
                  const m = await invoke<string>("aws_sso_login", {
                    awsProfile: activeConn.aws_profile || "default",
                  });
                  showToast(m);
                } catch (e) {
                  showToast(String(e));
                } finally {
                  setAuthBusy(false);
                }
              }}
            >
              <LogIn size={13} /> {authBusy ? "Signing in..." : "AWS SSO"}
            </button>
          )}
          {activeConn?.engine === "databricks" && activeConn.auth_mode === "databricks_cli" && (
            <button
              className="btn"
              style={{ borderColor: "rgba(244, 63, 94, 0.5)", color: "var(--accent-databricks)" }}
              disabled={authBusy}
              title={`Sign in via Databricks CLI OAuth (${activeConn.host})`}
              onClick={async () => {
                setAuthBusy(true);
                showToast(`Opening browser for Databricks OAuth (${activeConn.host})...`);
                try {
                  const m = await invoke<string>("databricks_cli_login", { host: activeConn.host });
                  showToast(m);
                } catch (e) {
                  showToast(String(e));
                } finally {
                  setAuthBusy(false);
                }
              }}
            >
              <LogIn size={13} /> {authBusy ? "Signing in..." : "Databricks OAuth"}
            </button>
          )}
          {activeConn?.auth_mode === "entra_sso" && (
            <button
              className="btn"
              style={{ borderColor: "rgba(34, 211, 238, 0.45)", color: "var(--accent-fabric)" }}
              disabled={authBusy}
              title="Sign in or switch Microsoft Entra ID account via Browser SSO (MFA)"
              onClick={async () => {
                setAuthBusy(true);
                showToast("Opening browser for Microsoft Entra ID SSO sign-in...");
                try {
                  const m = await invoke<string>("entra_sso_login", { profile: activeConn });
                  showToast(m);
                } catch (e) {
                  showToast(String(e));
                } finally {
                  setAuthBusy(false);
                }
              }}
            >
              <LogIn size={13} /> {authBusy ? "Signing in..." : "Entra SSO"}
            </button>
          )}
          {activeConn?.auth_mode === "azure_cli" && (
            <>
              <button
                className="btn btn-ghost"
                style={{ padding: "0 7px" }}
                disabled={authBusy}
                title="Refresh Azure CLI Entra ID Token"
                onClick={async () => {
                  try {
                    const m = await invoke<string>("refresh_azure_token");
                    showToast(m);
                  } catch (e) {
                    showToast(String(e));
                  }
                }}
              >
                <RefreshCw size={13} />
              </button>
              <button
                className="btn btn-ghost"
                disabled={authBusy}
                title="Sign in via Azure CLI (`az login`)"
                onClick={async () => {
                  setAuthBusy(true);
                  showToast("Opening browser for Azure Entra ID login...");
                  try {
                    const m = await invoke<string>("azure_cli_login");
                    showToast(m);
                  } catch (e) {
                    showToast(String(e));
                  } finally {
                    setAuthBusy(false);
                  }
                }}
              >
                <LogIn size={13} /> Azure Login
              </button>
            </>
          )}
          <button
            className="btn"
            title="Add New Connection"
            onClick={() => {
              setEditingConn(null);
              setShowConnModal(true);
            }}
          >
            <Plus size={13} /> Connect
          </button>
          <button
            className="btn btn-ghost"
            style={{ padding: "0 7px" }}
            title="Settings (⌘,)"
            onClick={() => setShowSettingsModal(true)}
          >
            <Settings size={14} />
          </button>
        </div>
      </header>

      {/* Main Split Workspace */}
      <div className="workspace">
        <ObjectExplorer
          width={sidebarWidth}
          connections={connections}
          activeConnectionId={activeTab?.connectionId || null}
          onSelectConnection={(c) => {
            if (activeTab) {
              updateTab(activeTab.id, { connectionId: c.id, database: c.database });
            }
          }}
          onNewConnection={() => {
            setEditingConn(null);
            setShowConnModal(true);
          }}
          onEditConnection={(c) => {
            setEditingConn(c);
            setShowConnModal(true);
          }}
          onDeleteConnection={handleDeleteConnection}
          onSelectTop1000={handleSelectTop1000}
          onCountRows={handleCountRows}
          onScriptObject={handleScriptObject}
          onNewQueryInDb={handleNewQueryInDb}
          onCopyText={(text, label) => {
            navigator.clipboard.writeText(text);
            showToast(`Copied ${label}: ${text}`);
          }}
          onSchemaLoaded={(objs) => {
            schemaObjectsRef.current = objs;
          }}
        />

        <div
          className={`resizer-v ${draggingAxis === "v" ? "dragging" : ""}`}
          onMouseDown={() => setDraggingAxis("v")}
          title="Drag to resize Object Explorer"
        />

        <main className="main-pane" ref={mainPaneRef}>
          {/* Query Tab Bar */}
          <div className="tab-bar">
            {tabs.map((t) => (
              <div
                key={t.id}
                className={`tab-item ${t.id === activeTab?.id ? "active" : ""}`}
                onClick={() => setActiveTabId(t.id)}
              >
                <span>{t.title}</span>
                {t.running && <Sparkles size={11} color="#22d3ee" />}
                {tabs.length > 1 && (
                  <span
                    className="tab-close"
                    onClick={(e) => {
                      e.stopPropagation();
                      const next = tabs.filter((x) => x.id !== t.id);
                      setTabs(next);
                      if (activeTabId === t.id) {
                        setActiveTabId(next[next.length - 1].id);
                      }
                    }}
                  >
                    <X size={11} />
                  </span>
                )}
              </div>
            ))}
            <button
              className="btn btn-ghost"
              style={{ height: 24, padding: "0 6px" }}
              title="New Query Tab (⌘T)"
              onClick={() => {
                const nt = createTab(activeConn);
                setTabs((prev) => [...prev, nt]);
                setActiveTabId(nt.id);
              }}
            >
              <Plus size={13} />
            </button>
          </div>

          {/* Monaco SQL Editor */}
          <div className="editor-pane" style={{ height: `${editorPct}%` }}>
            {activeTab && (
              <Editor
                height="100%"
                language="sql"
                theme={resolvedTheme === "light" ? "vs" : "vs-dark"}
                value={activeTab.sql}
                onChange={(val) => updateTab(activeTab.id, { sql: val ?? "" })}
                onMount={handleEditorMount}
                options={{
                  fontSize: settings.editorFontSize,
                  fontFamily: '"SF Mono", "JetBrains Mono", Menlo, monospace',
                  minimap: { enabled: settings.minimap },
                  lineNumbers: settings.lineNumbers ? "on" : "off",
                  scrollBeyondLastLine: false,
                  automaticLayout: true,
                  wordWrap: settings.wordWrap ? "on" : "off",
                  padding: { top: 10 },
                  renderLineHighlight: "all",
                }}
              />
            )}
          </div>

          <div
            className={`resizer-h ${draggingAxis === "h" ? "dragging" : ""}`}
            onMouseDown={() => setDraggingAxis("h")}
            title="Drag to resize Editor / Results"
          />

          {/* Bottom Results / Messages / Plan Pane */}
          <section className="output-pane">
            <div className="output-header">
              <button
                className={`output-tab ${activeTab?.activeOutputTab === "results" ? "active" : ""}`}
                onClick={() => activeTab && updateTab(activeTab.id, { activeOutputTab: "results" })}
              >
                <Table2 size={13} /> Results
                {activeGrid && (
                  <span style={{ color: "var(--text-muted)", fontSize: 11 }}>
                    ({activeGrid.total_rows_read.toLocaleString()})
                  </span>
                )}
              </button>

              <button
                className={`output-tab ${activeTab?.activeOutputTab === "messages" ? "active" : ""}`}
                onClick={() => activeTab && updateTab(activeTab.id, { activeOutputTab: "messages" })}
              >
                <Terminal size={13} /> Messages
              </button>

              <button
                className={`output-tab ${activeTab?.activeOutputTab === "plan" ? "active" : ""}`}
                onClick={() => activeTab && updateTab(activeTab.id, { activeOutputTab: "plan" })}
              >
                <GitBranch size={13} /> Execution Plan
              </button>

              {activeTab?.result && activeTab.result.result_sets.length > 1 && (
                <select
                  className="select-input"
                  style={{ height: 24, marginLeft: 8 }}
                  value={activeTab.activeResultSetIdx}
                  onChange={(e) =>
                    updateTab(activeTab.id, { activeResultSetIdx: Number(e.target.value) })
                  }
                >
                  {activeTab.result.result_sets.map((rs, i) => (
                    <option key={i} value={i}>
                      Result Set {i + 1} ({rs.total_rows_read.toLocaleString()} rows)
                    </option>
                  ))}
                </select>
              )}

              {activeTab?.activeOutputTab === "results" && activeGrid && (
                <div style={{ marginLeft: "auto", display: "flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
                  <input
                    className="text-input"
                    style={{ height: 24, width: 145 }}
                    placeholder="Filter rows..."
                    value={gridFilter}
                    onChange={(e) => setGridFilter(e.target.value)}
                  />
                  <button className="btn" style={{ height: 24, padding: "0 8px" }} onClick={copyGridWithHeaders} title="Copy grid with headers (TSV)">
                    <Copy size={11} /> Copy
                  </button>
                  <button
                    className="btn"
                    style={{ height: 24, padding: "0 8px" }}
                    onClick={() => handleExport("xlsx")}
                    title="Export Results to Excel (.xlsx)"
                  >
                    <Download size={11} /> XLSX
                  </button>
                  <button
                    className="btn"
                    style={{ height: 24, padding: "0 8px" }}
                    onClick={() => handleExport("csv")}
                    title="Export Results to CSV"
                  >
                    CSV
                  </button>
                  <button
                    className="btn"
                    style={{ height: 24, padding: "0 8px" }}
                    onClick={() => handleExport("parquet")}
                    title="Export Results to Apache Parquet"
                  >
                    Parquet
                  </button>
                </div>
              )}
            </div>

            {activeTab?.activeOutputTab === "results" && (
              <div className="grid-wrap">
                {activeGrid ? (
                  <table className="data-grid">
                    <thead>
                      <tr>
                        <th className="row-num">#</th>
                        {activeGrid.columns.map((c, idx) => (
                          <th key={idx}>
                            {c.name}
                            <span className="col-type">{c.data_type}</span>
                          </th>
                        ))}
                      </tr>
                    </thead>
                    <tbody>
                      {filteredRows.slice(0, 2000).map((row, rIdx) => (
                        <tr key={rIdx}>
                          <td className="row-num">{rIdx + 1}</td>
                          {row.map((cell, cIdx) => (
                            <td
                              key={cIdx}
                              title={cell ?? "NULL"}
                              onClick={() => {
                                navigator.clipboard.writeText(cell ?? "NULL");
                                showToast("Copied cell value");
                              }}
                            >
                              {cell === null ? <span className="null-pill">NULL</span> : cell}
                            </td>
                          ))}
                        </tr>
                      ))}
                    </tbody>
                  </table>
                ) : (
                  <div style={{ padding: 20, color: "var(--text-muted)" }}>
                    {activeTab?.running
                      ? "Executing query..."
                      : "Press ⌘↵ or F5 to execute query (runs selected text if highlighted)."}
                  </div>
                )}
                {filteredRows.length > 2000 && (
                  <div style={{ padding: 10, color: "var(--text-secondary)", fontSize: 12 }}>
                    Showing first 2,000 of {filteredRows.length.toLocaleString()} loaded rows in grid. Use{" "}
                    <strong>XLSX / CSV / Parquet</strong> export to save all{" "}
                    {activeGrid?.rows.length.toLocaleString()} rows.
                  </div>
                )}
              </div>
            )}

            {activeTab?.activeOutputTab === "messages" && (
              <div className="messages-pane">
                {activeTab.error && <div className="msg-error">ERROR: {activeTab.error}</div>}
                {activeTab.result?.messages.map((m, i) => (
                  <div key={i} className={`msg-${m.level}`}>
                    {m.text}
                  </div>
                ))}
                {!activeTab.error && !activeTab.result && (
                  <div style={{ color: "var(--text-muted)" }}>No messages yet.</div>
                )}
              </div>
            )}

            {activeTab?.activeOutputTab === "plan" && (
              <PlanView
                tree={activeTab.result?.plan_tree ?? null}
                xml={activeTab.result?.plan_xml ?? null}
              />
            )}
          </section>
        </main>
      </div>

      {/* Bottom Status Bar */}
      <footer className="statusbar">
        <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
          {activeConn ? (
            <>
              <span className={`badge badge-${activeConn.engine}`}>
                {activeConn.engine === "sql_server" ? "SQL SERVER" : activeConn.engine}
              </span>
              <span>
                {activeConn.name}
                {activeTab?.database ? ` · ${activeTab.database}` : ""}
              </span>
            </>
          ) : (
            <span>Disconnected</span>
          )}
        </div>
        <div style={{ display: "flex", gap: 14, fontFamily: "var(--font-mono)" }}>
          {activeTab?.running && <span style={{ color: "var(--accent-fabric)" }}>Running...</span>}
          {activeTab?.result && (
            <>
              <span>{(activeTab.result.execution_ms / 1000).toFixed(2)}s</span>
              {activeGrid && (
                <span>
                  {activeGrid.total_rows_read.toLocaleString()} rows × {activeGrid.columns.length} cols
                </span>
              )}
              {activeTab.result.data_scanned_bytes != null && (
                <span>
                  Scanned: {(activeTab.result.data_scanned_bytes / (1024 * 1024)).toFixed(2)} MB
                </span>
              )}
            </>
          )}
          <span>⌘↵ / F5 Execute</span>
        </div>
      </footer>

      {showConnModal && (
        <ConnectionModal
          initial={editingConn}
          onSave={handleSaveConnection}
          onClose={() => setShowConnModal(false)}
        />
      )}

      {showImportModal && activeConn && (
        <ImportModal
          profile={activeConn}
          database={activeTab?.database || activeConn.database}
          onClose={() => setShowImportModal(false)}
          onImported={(msg) => showToast(msg)}
        />
      )}

      {showSettingsModal && (
        <SettingsModal
          settings={settings}
          onChange={setSettings}
          onClose={() => setShowSettingsModal(false)}
        />
      )}

      {toast && <div className="toast">{toast}</div>}
    </div>
  );
};
