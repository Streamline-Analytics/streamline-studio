import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  ChevronRight,
  ChevronDown,
  Database,
  Folder,
  FolderOpen,
  FolderPlus,
  FolderInput,
  Table2,
  Eye,
  Code2,
  KeyRound,
  Columns3,
  Plus,
  RefreshCw,
  Pencil,
  Trash2,
  Play,
  FileCode2,
  Hash,
  Copy,
  BarChart3,
  Network,
  Gauge,
  Download,
  Radio,
  Blocks,
  GitBranch,
  Layers,
  ShieldCheck,
  History,
  Workflow,
} from "lucide-react";
import { ColumnItem, ConnectionProfile, ObjectItem } from "../types";

interface Props {
  width: number;
  connections: ConnectionProfile[];
  activeConnectionId: string | null;
  activeDatabase?: string | null;
  onSelectConnection: (conn: ConnectionProfile) => void;
  onNewConnection: () => void;
  onEditConnection: (conn: ConnectionProfile) => void;
  onDeleteConnection: (id: string) => void;
  onMoveConnectionToGroup?: (conn: ConnectionProfile, group: string) => Promise<void> | void;
  onRenameGroup?: (oldGroup: string, newGroup: string) => Promise<void> | void;
  onSelectTop1000: (conn: ConnectionProfile, db: string, obj: ObjectItem) => void;
  onCountRows: (conn: ConnectionProfile, db: string, obj: ObjectItem) => void;
  onProfileObject?: (conn: ConnectionProfile, db: string, obj: ObjectItem) => void;
  onDiagramObject?: (conn: ConnectionProfile, db: string, obj: ObjectItem) => void;
  onScriptObject: (conn: ConnectionProfile, db: string, obj: ObjectItem, asAlter?: boolean) => void;
  onNewQueryInDb: (conn: ConnectionProfile, db: string) => void;
  onVertipaqDatabase?: (conn: ConnectionProfile, db: string) => void;
  onQueryBuilderDatabase?: (conn: ConnectionProfile, db: string) => void;
  onAllQueriesDatabase?: (conn: ConnectionProfile, db: string) => void;
  onExportDataDatabase?: (conn: ConnectionProfile, db: string, preselectTable?: string) => void;
  onBpaDatabase?: (conn: ConnectionProfile, db: string) => void;
  onRefreshHistoryDatabase?: (conn: ConnectionProfile, db: string) => void;
  onLineageMeasure?: (conn: ConnectionProfile, db: string, measureName?: string) => void;
  onE2eTrace?: (conn: ConnectionProfile, db: string, focusObj?: string) => void;
  onDatabasesLoaded?: (connId: string, dbs: string[]) => void;
  onSelectDatabase?: (conn: ConnectionProfile, db: string) => void;
  onCopyText: (text: string, label: string) => void;
  onSchemaLoaded?: (objects: ObjectItem[]) => void;
}

type ContextTarget =
  | { kind: "object"; x: number; y: number; conn: ConnectionProfile; db: string; obj: ObjectItem }
  | { kind: "column"; x: number; y: number; conn: ConnectionProfile; db: string; table: ObjectItem; col: ColumnItem }
  | { kind: "database"; x: number; y: number; conn: ConnectionProfile; db: string }
  | { kind: "connection"; x: number; y: number; conn: ConnectionProfile }
  | { kind: "folder"; x: number; y: number; folderName: string };

type FolderPromptState =
  | { mode: "new"; conn?: ConnectionProfile }
  | { mode: "rename"; oldName: string };

interface FolderGroup {
  id: string;
  label: string;
  color: string;
  items: ObjectItem[];
}

export const ObjectExplorer: React.FC<Props> = ({
  width,
  connections,
  activeConnectionId,
  activeDatabase,
  onSelectConnection,
  onNewConnection,
  onEditConnection,
  onDeleteConnection,
  onMoveConnectionToGroup,
  onRenameGroup,
  onSelectTop1000,
  onCountRows,
  onProfileObject,
  onDiagramObject,
  onScriptObject,
  onNewQueryInDb,
  onVertipaqDatabase,
  onQueryBuilderDatabase,
  onAllQueriesDatabase,
  onExportDataDatabase,
  onBpaDatabase,
  onRefreshHistoryDatabase,
  onLineageMeasure,
  onE2eTrace,
  onDatabasesLoaded,
  onSelectDatabase,
  onCopyText,
  onSchemaLoaded,
}) => {
  const [filter, setFilter] = useState("");
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const [loading, setLoading] = useState<Record<string, boolean>>({});
  const [databases, setDatabases] = useState<Record<string, string[]>>({});
  const [wsItems, setWsItems] = useState<Record<string, ObjectItem[]>>({});
  const [objects, setObjects] = useState<Record<string, ObjectItem[]>>({});
  const [columns, setColumns] = useState<Record<string, ColumnItem[]>>({});
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [ctxMenu, setCtxMenu] = useState<ContextTarget | null>(null);
  const ctxMenuRef = useRef<HTMLDivElement | null>(null);
  const [ctxPos, setCtxPos] = useState<{ left: number; top: number } | null>(null);

  // Connection Folders (persisted custom folders + collapsed state + inline folder prompt + drag & drop)
  const [customFolders, setCustomFolders] = useState<string[]>(() => {
    try {
      const raw = localStorage.getItem("streamline_conn_folders");
      const parsed = raw ? JSON.parse(raw) : [];
      return Array.isArray(parsed) ? parsed.filter((x) => typeof x === "string" && x.trim()) : [];
    } catch {
      return [];
    }
  });
  const [collapsedFolders, setCollapsedFolders] = useState<Record<string, boolean>>(() => {
    try {
      const raw = localStorage.getItem("streamline_conn_folders_collapsed");
      const parsed = raw ? JSON.parse(raw) : {};
      return parsed && typeof parsed === "object" ? parsed : {};
    } catch {
      return {};
    }
  });
  const [folderPrompt, setFolderPrompt] = useState<FolderPromptState | null>(null);
  const [folderInput, setFolderInput] = useState("");
  const [dragConnId, setDragConnId] = useState<string | null>(null);
  const [dragOverFolder, setDragOverFolder] = useState<string | null>(null);

  useEffect(() => {
    try {
      localStorage.setItem("streamline_conn_folders", JSON.stringify(customFolders));
    } catch {
      // ignore storage quota errors
    }
  }, [customFolders]);

  useEffect(() => {
    try {
      localStorage.setItem("streamline_conn_folders_collapsed", JSON.stringify(collapsedFolders));
    } catch {
      // ignore
    }
  }, [collapsedFolders]);

  const folderNames = useMemo(() => {
    const set = new Set<string>(customFolders.map((f) => f.trim()).filter(Boolean));
    for (const c of connections) {
      const g = (c.group || "").trim();
      if (g) set.add(g);
    }
    return Array.from(set).sort((a, b) => a.localeCompare(b));
  }, [connections, customFolders]);

  const toggleConnFolder = (name: string) => {
    setCollapsedFolders((prev) => ({ ...prev, [name]: !prev[name] }));
  };

  const commitFolderPrompt = async () => {
    if (!folderPrompt) return;
    const clean = folderInput.trim();
    if (!clean) {
      setFolderPrompt(null);
      setFolderInput("");
      return;
    }
    if (folderPrompt.mode === "new") {
      setCustomFolders((prev) => (prev.includes(clean) ? prev : [...prev, clean]));
      setCollapsedFolders((prev) => ({ ...prev, [clean]: false }));
      if (folderPrompt.conn && onMoveConnectionToGroup) {
        await onMoveConnectionToGroup(folderPrompt.conn, clean);
      }
    } else if (folderPrompt.mode === "rename") {
      const oldName = folderPrompt.oldName;
      if (clean !== oldName) {
        setCustomFolders((prev) => {
          const next = prev.filter((f) => f !== oldName);
          return next.includes(clean) ? next : [...next, clean];
        });
        setCollapsedFolders((prev) => {
          const next = { ...prev };
          next[clean] = prev[oldName] ?? false;
          delete next[oldName];
          return next;
        });
        if (onRenameGroup) {
          await onRenameGroup(oldName, clean);
        }
      }
    }
    setFolderPrompt(null);
    setFolderInput("");
  };

  const handleUngroupFolder = async (folderName: string) => {
    setCustomFolders((prev) => prev.filter((f) => f !== folderName));
    if (onRenameGroup) {
      await onRenameGroup(folderName, "");
    }
  };

  useLayoutEffect(() => {
    if (!ctxMenu) {
      setCtxPos(null);
      return;
    }
    const el = ctxMenuRef.current;
    const w = el ? el.offsetWidth : 260;
    const h = el ? el.offsetHeight : 260;
    const left = Math.max(8, Math.min(ctxMenu.x, window.innerWidth - w - 8));
    const top = Math.max(8, Math.min(ctxMenu.y, window.innerHeight - h - 8));
    setCtxPos({ left, top });
  }, [ctxMenu]);

  useEffect(() => {
    if (!ctxMenu) return;
    const close = () => setCtxMenu(null);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setCtxMenu(null);
    };
    window.addEventListener("click", close);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("click", close);
      window.removeEventListener("keydown", onKey);
    };
  }, [ctxMenu]);

  const toggleKey = (key: string) => {
    setExpanded((e) => ({ ...e, [key]: !e[key] }));
  };

  const toggleConn = async (conn: ConnectionProfile, forceReload = false) => {
    onSelectConnection(conn);
    const key = `conn:${conn.id}`;
    const willOpen = forceReload || !expanded[key];
    setExpanded((e) => ({ ...e, [key]: willOpen }));
    if (willOpen && (forceReload || !databases[conn.id])) {
      setLoading((l) => ({ ...l, [key]: true }));
      setErrors((er) => ({ ...er, [key]: "" }));
      try {
        const dbs = await invoke<string[]>("list_databases", { profile: conn });
        setDatabases((d) => ({ ...d, [conn.id]: dbs }));
        onDatabasesLoaded?.(conn.id, dbs);
        if (conn.engine === "fabric" || conn.engine === "power_bi") {
          invoke<ObjectItem[]>("list_fabric_workspace_items", { profile: conn, databases: dbs })
            .then((items) => {
              setWsItems((prev) => ({ ...prev, [conn.id]: items }));
            })
            .catch(() => {
              // best-effort Fabric workspace notebooks & pipelines
            });
        }
        if (conn.database && dbs.includes(conn.database)) {
          await toggleDb(conn, conn.database, true);
        }
      } catch (err) {
        setErrors((er) => ({ ...er, [key]: String(err) }));
      } finally {
        setLoading((l) => ({ ...l, [key]: false }));
      }
    }
  };

  const toggleDb = async (conn: ConnectionProfile, db: string, forceOpen = false) => {
    onSelectDatabase?.(conn, db);
    const key = `db:${conn.id}:${db}`;
    const willOpen = forceOpen || !expanded[key];
    setExpanded((e) => ({ ...e, [key]: willOpen }));
    if (willOpen && (forceOpen || !objects[key])) {
      setLoading((l) => ({ ...l, [key]: true }));
      setErrors((er) => ({ ...er, [key]: "" }));
      try {
        const objs = await invoke<ObjectItem[]>("list_objects", { profile: conn, database: db });
        setObjects((o) => ({ ...o, [key]: objs }));
        onSchemaLoaded?.(objs);
      } catch (err) {
        setErrors((er) => ({ ...er, [key]: String(err) }));
      } finally {
        setLoading((l) => ({ ...l, [key]: false }));
      }
    }
  };

  const toggleObject = async (conn: ConnectionProfile, db: string, obj: ObjectItem) => {
    onSelectDatabase?.(conn, db);
    const key = `obj:${conn.id}:${db}:${obj.kind}:${obj.schema}.${obj.name}`;
    setSelectedKey(key);
    if (
      (conn.engine === "power_bi" && (obj.kind === "FUNCTION" || obj.kind === "CALC_GROUP")) ||
      obj.kind === "NOTEBOOK" ||
      obj.kind === "PIPELINE"
    ) {
      onScriptObject(conn, db, obj);
      return;
    }
    const willOpen = !expanded[key];
    setExpanded((e) => ({ ...e, [key]: willOpen }));
    if (willOpen && !columns[key] && (obj.kind === "TABLE" || obj.kind === "VIEW")) {
      setLoading((l) => ({ ...l, [key]: true }));
      try {
        const cols = await invoke<ColumnItem[]>("list_columns", {
          profile: conn,
          database: db,
          schema: obj.schema,
          table: obj.name,
        });
        setColumns((c) => ({ ...c, [key]: cols }));
      } catch {
        // ignore column error
      } finally {
        setLoading((l) => ({ ...l, [key]: false }));
      }
    }
  };

  const q = filter.trim().toLowerCase();

  return (
    <aside className="sidebar" style={{ width }}>
      <div className="sidebar-header">
        <span>Object Explorer</span>
        <div style={{ display: "flex", alignItems: "center", gap: 2 }}>
          <button
            className="btn btn-ghost"
            style={{ height: 22, padding: "0 5px" }}
            onClick={() => {
              setFolderPrompt({ mode: "new" });
              setFolderInput("");
            }}
            title="New Connection Folder (group connections by client or environment)"
          >
            <FolderPlus size={13} />
          </button>
          <button
            className="btn btn-ghost"
            style={{ height: 22, padding: "0 6px" }}
            onClick={onNewConnection}
            title="New Connection"
          >
            <Plus size={14} />
          </button>
        </div>
      </div>
      <div className="sidebar-search">
        <input
          className="text-input"
          placeholder="Filter tables, views, procs..."
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
        />
      </div>

      {folderPrompt && (
        <div
          style={{
            margin: "0 8px 6px",
            padding: "6px 8px",
            borderRadius: 6,
            border: "1px solid var(--accent-sql)",
            background: "var(--bg-elevated)",
            display: "flex",
            flexDirection: "column",
            gap: 5,
          }}
        >
          <div style={{ fontSize: 10.5, fontWeight: 700, color: "var(--text-secondary)" }}>
            {folderPrompt.mode === "rename"
              ? `Rename folder "${folderPrompt.oldName}"`
              : folderPrompt.conn
              ? `New folder for "${folderPrompt.conn.name}"`
              : "New connection folder"}
          </div>
          <div style={{ display: "flex", gap: 4 }}>
            <input
              autoFocus
              className="text-input"
              style={{ flex: 1, height: 24, fontSize: 11.5 }}
              placeholder="e.g. Contoso, Production, Finance..."
              value={folderInput}
              onChange={(e) => setFolderInput(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") void commitFolderPrompt();
                if (e.key === "Escape") {
                  setFolderPrompt(null);
                  setFolderInput("");
                }
              }}
            />
            <button
              className="btn btn-primary"
              style={{ height: 24, padding: "0 8px", fontSize: 11 }}
              onClick={() => void commitFolderPrompt()}
            >
              Save
            </button>
            <button
              className="btn"
              style={{ height: 24, padding: "0 6px", fontSize: 11 }}
              onClick={() => {
                setFolderPrompt(null);
                setFolderInput("");
              }}
            >
              ×
            </button>
          </div>
        </div>
      )}

      <div
        className="sidebar-tree"
        onDragOver={(e) => {
          if (dragConnId) {
            e.preventDefault();
          }
        }}
        onDrop={(e) => {
          if (!dragConnId) return;
          e.preventDefault();
          const dragged = connections.find((c) => c.id === dragConnId);
          setDragConnId(null);
          setDragOverFolder(null);
          if (dragged && (dragged.group || "").trim() && onMoveConnectionToGroup) {
            void onMoveConnectionToGroup(dragged, "");
          }
        }}
      >
        {connections.length === 0 && folderNames.length === 0 && (
          <div style={{ padding: 14, color: "var(--text-muted)", fontSize: 12, lineHeight: 1.5 }}>
            No connections yet. Click <strong>+</strong> to add Fabric, SQL Server, Athena, Snowflake, Databricks, PostgreSQL, BigQuery, DuckDB, MySQL, ClickHouse, Trino, or SQLite.
          </div>
        )}

        {(() => {
          const renderConnection = (conn: ConnectionProfile, nested = false) => {
            const cKey = `conn:${conn.id}`;
            const cOpen = !!expanded[cKey];
            const dbs = databases[conn.id] || [];
            return (
              <div key={conn.id} style={nested ? { paddingLeft: 12 } : undefined}>
                <div
                  className={`tree-row ${activeConnectionId === conn.id ? "active" : ""}`}
                  draggable={!!onMoveConnectionToGroup}
                  onDragStart={(e) => {
                    setDragConnId(conn.id);
                    e.dataTransfer.effectAllowed = "move";
                    e.dataTransfer.setData("text/plain", conn.id);
                  }}
                  onDragEnd={() => {
                    setDragConnId(null);
                    setDragOverFolder(null);
                  }}
                  onClick={() => toggleConn(conn)}
                  onContextMenu={(e) => {
                    e.preventDefault();
                    e.stopPropagation();
                    onSelectConnection(conn);
                    setCtxMenu({ kind: "connection", x: e.clientX, y: e.clientY, conn });
                  }}
                >
                {cOpen ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                <span className={`badge badge-${conn.engine}`}>
                  {conn.engine === "sql_server"
                    ? "SQL"
                    : conn.engine === "power_bi"
                    ? "DAX"
                    : conn.engine === "databricks"
                    ? "DBX"
                    : conn.engine === "snowflake"
                    ? "SNOW"
                    : conn.engine === "postgres"
                    ? "PG"
                    : conn.engine === "bigquery"
                    ? "BQ"
                    : conn.engine === "duckdb"
                    ? "DUCK"
                    : conn.engine === "clickhouse"
                    ? "CH"
                    : conn.engine}
                </span>
                <span style={{ fontWeight: 600, overflow: "hidden", textOverflow: "ellipsis" }}>
                  {conn.name}
                </span>
                <span className="tree-actions" onClick={(e) => e.stopPropagation()}>
                  <button className="mini-btn" title="Refresh" onClick={() => toggleConn(conn, true)}>
                    <RefreshCw size={10} />
                  </button>
                  <button className="mini-btn" title="Edit" onClick={() => onEditConnection(conn)}>
                    <Pencil size={10} />
                  </button>
                  <button className="mini-btn" title="Delete" onClick={() => onDeleteConnection(conn.id)}>
                    <Trash2 size={10} />
                  </button>
                </span>
              </div>

              {loading[cKey] && (
                <div style={{ padding: "4px 24px", fontSize: 11, color: "var(--text-muted)" }}>
                  Connecting...
                </div>
              )}
              {errors[cKey] && (
                <div style={{ padding: "4px 24px", fontSize: 11, color: "var(--accent-red)", wordBreak: "break-word" }}>
                  <div>{errors[cKey]}</div>
                  {conn.engine === "athena" &&
                    conn.auth_mode === "aws_profile" &&
                    errors[cKey].toLowerCase().includes("sso") && (
                      <button
                        className="btn"
                        style={{
                          marginTop: 6,
                          height: 24,
                          fontSize: 11,
                          borderColor: "rgba(249, 115, 22, 0.55)",
                          color: "var(--accent-athena)",
                        }}
                        onClick={async (e) => {
                          e.stopPropagation();
                          setLoading((l) => ({ ...l, [cKey]: true }));
                          setErrors((er) => ({ ...er, [cKey]: "" }));
                          try {
                            await invoke<string>("aws_sso_login", {
                              awsProfile: conn.aws_profile || "default",
                            });
                            await toggleConn(conn, true);
                          } catch (err) {
                            setErrors((er) => ({ ...er, [cKey]: String(err) }));
                          } finally {
                            setLoading((l) => ({ ...l, [cKey]: false }));
                          }
                        }}
                      >
                        Sign in with AWS SSO ({conn.aws_profile || "default"})
                      </button>
                    )}
                </div>
              )}

              {cOpen && (conn.engine === "fabric" || conn.engine === "power_bi") && (() => {
                const allWs = (wsItems[conn.id] || []).filter(
                  (o) => !q || `${o.schema}.${o.name}`.toLowerCase().includes(q)
                );
                const wsNotebooks = allWs.filter((o) => o.kind === "NOTEBOOK");
                const wsPipelines = allWs.filter((o) => o.kind === "PIPELINE");
                const wsFolders: FolderGroup[] = [];
                if (wsNotebooks.length > 0) {
                  wsFolders.push({ id: "ws_notebooks", label: "Notebooks", color: "#f97316", items: wsNotebooks });
                }
                if (wsPipelines.length > 0) {
                  wsFolders.push({ id: "ws_pipelines", label: "Data Pipelines", color: "#6366f1", items: wsPipelines });
                }
                if (wsFolders.length === 0) return null;
                const primaryDb =
                  (conn.database && dbs.includes(conn.database) && !/^(master|tempdb|model|msdb)$/i.test(conn.database)
                    ? conn.database
                    : dbs.find((d) => !/^(master|tempdb|model|msdb)$/i.test(d))) ||
                  dbs[0] ||
                  "";
                return wsFolders.map((folder) => {
                  const fKey = `wsfolder:${conn.id}:${folder.id}`;
                  const fOpen = q ? folder.items.length > 0 : !!expanded[fKey];
                  const wsLabel = folder.items[0]?.schema;
                  return (
                    <div key={fKey} style={{ paddingLeft: 12 }}>
                      <div
                        className="tree-row"
                        onClick={() => toggleKey(fKey)}
                        title={wsLabel ? `Fabric Workspace: ${wsLabel}` : folder.label}
                      >
                        {fOpen ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
                        {fOpen ? (
                          <FolderOpen size={13} color={folder.color} />
                        ) : (
                          <Folder size={13} color={folder.color} />
                        )}
                        <span style={{ color: "var(--text-primary)", fontWeight: 600 }}>
                          {folder.label}
                        </span>
                        {wsLabel && (
                          <span className="tree-meta" style={{ fontSize: 10, opacity: 0.7 }}>
                            {wsLabel}
                          </span>
                        )}
                        <span className="tree-meta">{folder.items.length}</span>
                      </div>
                      {fOpen &&
                        folder.items.map((obj) => {
                          const oKey = `wsobj:${conn.id}:${obj.kind}:${obj.schema}.${obj.name}`;
                          return (
                            <div key={oKey} style={{ paddingLeft: 14 }}>
                              <div
                                className={`tree-row ${selectedKey === oKey ? "active" : ""}`}
                                onClick={() => {
                                  setSelectedKey(oKey);
                                  onScriptObject(conn, primaryDb, obj);
                                }}
                                onContextMenu={(e) => {
                                  e.preventDefault();
                                  e.stopPropagation();
                                  setSelectedKey(oKey);
                                  setCtxMenu({
                                    kind: "object",
                                    x: e.clientX,
                                    y: e.clientY,
                                    conn,
                                    db: primaryDb,
                                    obj,
                                  });
                                }}
                              >
                                <span style={{ width: 12 }} />
                                {obj.kind === "NOTEBOOK" ? (
                                  <FileCode2 size={13} color="#f97316" />
                                ) : (
                                  <Workflow size={13} color="#6366f1" />
                                )}
                                <span
                                  style={{ overflow: "hidden", textOverflow: "ellipsis" }}
                                  title={obj.schema ? `${obj.name} (${obj.schema})` : obj.name}
                                >
                                  {obj.name}
                                </span>
                                <span
                                  className="tree-actions"
                                  onClick={(e) => e.stopPropagation()}
                                >
                                  <button
                                    className="mini-btn"
                                    title={obj.kind === "NOTEBOOK" ? "View Notebook Code" : "View Pipeline JSON"}
                                    onClick={() => onScriptObject(conn, primaryDb, obj)}
                                  >
                                    Code
                                  </button>
                                </span>
                              </div>
                            </div>
                          );
                        })}
                    </div>
                  );
                });
              })()}

              {cOpen &&
                dbs.map((db) => {
                  const dbKey = `db:${conn.id}:${db}`;
                  const dbOpen = !!expanded[dbKey];
                  const allObjs = (objects[dbKey] || []).filter(
                    (o) => !q || `${o.schema}.${o.name}`.toLowerCase().includes(q)
                  );

                  const tableItems = allObjs.filter((o) => o.kind === "TABLE");
                  const viewItems = allObjs.filter((o) => o.kind === "VIEW");
                  const procItems = allObjs.filter((o) => o.kind === "PROCEDURE");
                  const funcItems = allObjs.filter((o) => o.kind === "FUNCTION");
                  const calcGroupItems = allObjs.filter((o) => o.kind === "CALC_GROUP");
                  const notebookItems = allObjs.filter((o) => o.kind === "NOTEBOOK");
                  const pipelineItems = allObjs.filter((o) => o.kind === "PIPELINE");

                  const folders: FolderGroup[] =
                    conn.engine === "power_bi"
                      ? [
                          { id: "tables", label: "Tables", color: "var(--accent-power_bi)", items: tableItems },
                          { id: "funcs", label: "Measures", color: "var(--dax-fe)", items: funcItems },
                          ...(calcGroupItems.length > 0
                            ? [{ id: "calc_groups", label: "Calculation Groups", color: "#a855f7", items: calcGroupItems }]
                            : []),
                        ]
                      : [
                          { id: "tables", label: "Tables", color: "var(--accent-sql)", items: tableItems },
                          { id: "views", label: "Views", color: "var(--accent-fabric)", items: viewItems },
                        ];
                  if (notebookItems.length > 0) {
                    folders.push({
                      id: "notebooks",
                      label: "Notebooks",
                      color: "#f97316",
                      items: notebookItems,
                    });
                  }
                  if (pipelineItems.length > 0) {
                    folders.push({
                      id: "pipelines",
                      label: "Data Pipelines",
                      color: "#6366f1",
                      items: pipelineItems,
                    });
                  }
                  if (
                    conn.engine !== "power_bi" &&
                    (procItems.length > 0 || (conn.engine !== "athena" && conn.engine !== "databricks"))
                  ) {
                    folders.push({
                      id: "procs",
                      label: "Stored Procedures",
                      color: "var(--accent-athena)",
                      items: procItems,
                    });
                  }
                  if (conn.engine !== "power_bi" && (funcItems.length > 0 || conn.engine !== "athena")) {
                    folders.push({
                      id: "funcs",
                      label: "Functions",
                      color: "#7c3aed",
                      items: funcItems,
                    });
                  }

                  const isActiveDb = activeConnectionId === conn.id && activeDatabase === db;
                  return (
                    <div key={dbKey} style={{ paddingLeft: 12 }}>
                      <div
                        className={`tree-row ${isActiveDb ? "active" : ""}`}
                        onClick={() => toggleDb(conn, db)}
                        onContextMenu={(e) => {
                          e.preventDefault();
                          e.stopPropagation();
                          onSelectDatabase?.(conn, db);
                          setCtxMenu({ kind: "database", x: e.clientX, y: e.clientY, conn, db });
                        }}
                      >
                        {dbOpen ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                        <Database size={13} color="var(--accent-snowflake)" />
                        <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>{db}</span>
                        {objects[dbKey] && <span className="tree-meta">{allObjs.length}</span>}
                      </div>

                      {loading[dbKey] && (
                        <div style={{ padding: "3px 22px", fontSize: 11, color: "var(--text-muted)" }}>
                          Loading objects...
                        </div>
                      )}
                      {errors[dbKey] && (
                        <div style={{ padding: "3px 22px", fontSize: 11, color: "var(--accent-red)" }}>
                          {errors[dbKey]}
                        </div>
                      )}

                      {dbOpen &&
                        objects[dbKey] &&
                        folders.map((folder) => {
                          // Hide empty folders while actively filtering
                          if (q && folder.items.length === 0) return null;
                          const fKey = `folder:${dbKey}:${folder.id}`;
                          // Auto-expand matching folders during search
                          const fOpen = q ? folder.items.length > 0 : !!expanded[fKey];

                          return (
                            <div key={fKey} style={{ paddingLeft: 14 }}>
                              <div className="tree-row" onClick={() => toggleKey(fKey)}>
                                {fOpen ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
                                {fOpen ? (
                                  <FolderOpen size={13} color={folder.color} />
                                ) : (
                                  <Folder size={13} color={folder.color} />
                                )}
                                <span style={{ color: "var(--text-primary)", fontWeight: 600 }}>
                                  {folder.label}
                                </span>
                                <span className="tree-meta">{folder.items.length}</span>
                              </div>

                              {fOpen && folder.items.length === 0 && (
                                <div
                                  style={{
                                    padding: "3px 28px",
                                    fontSize: 11,
                                    color: "var(--text-muted)",
                                    fontStyle: "italic",
                                  }}
                                >
                                  (none)
                                </div>
                              )}

                              {fOpen &&
                                folder.items.map((obj) => {
                                  const oKey = `obj:${conn.id}:${db}:${obj.kind}:${obj.schema}.${obj.name}`;
                                  const oOpen = !!expanded[oKey];
                                  const cols = columns[oKey] || [];
                                  const isPbiMeasure =
                                    conn.engine === "power_bi" && obj.kind === "FUNCTION";
                                  const isFabricCode =
                                    obj.kind === "NOTEBOOK" || obj.kind === "PIPELINE";
                                  const display = isFabricCode
                                    ? obj.name
                                    : conn.engine === "power_bi"
                                    ? isPbiMeasure
                                      ? `[${obj.name}]`
                                      : obj.name
                                    : conn.engine === "athena"
                                    ? obj.name
                                    : `${obj.schema}.${obj.name}`;
                                  return (
                                    <div key={oKey} style={{ paddingLeft: 14 }}>
                                      <div
                                        className={`tree-row ${selectedKey === oKey ? "active" : ""}`}
                                        onClick={() => toggleObject(conn, db, obj)}
                                        onContextMenu={(e) => {
                                          e.preventDefault();
                                          e.stopPropagation();
                                          onSelectDatabase?.(conn, db);
                                          setSelectedKey(oKey);
                                          setCtxMenu({
                                            kind: "object",
                                            x: e.clientX,
                                            y: e.clientY,
                                            conn,
                                            db,
                                            obj,
                                          });
                                        }}
                                      >
                                        {obj.kind === "TABLE" || obj.kind === "VIEW" ? (
                                          oOpen ? (
                                            <ChevronDown size={12} />
                                          ) : (
                                            <ChevronRight size={12} />
                                          )
                                        ) : (
                                          <span style={{ width: 12 }} />
                                        )}
                                        {obj.kind === "TABLE" && <Table2 size={13} color="var(--accent-sql)" />}
                                        {obj.kind === "VIEW" && <Eye size={13} color="var(--accent-fabric)" />}
                                        {(obj.kind === "PROCEDURE" || obj.kind === "FUNCTION") && (
                                          <Code2 size={13} color="var(--accent-athena)" />
                                        )}
                                        {obj.kind === "CALC_GROUP" && (
                                          <Layers size={13} color="#a855f7" />
                                        )}
                                        {obj.kind === "NOTEBOOK" && (
                                          <FileCode2 size={13} color="#f97316" />
                                        )}
                                        {obj.kind === "PIPELINE" && (
                                          <Workflow size={13} color="#6366f1" />
                                        )}
                                        <span
                                          style={{ overflow: "hidden", textOverflow: "ellipsis" }}
                                          title={
                                            isPbiMeasure && obj.schema
                                              ? `${obj.schema}[${obj.name}]`
                                              : isFabricCode && obj.schema
                                              ? `${obj.name} (${obj.schema})`
                                              : display
                                          }
                                        >
                                          {display}
                                        </span>
                                        {(isPbiMeasure || isFabricCode) && obj.schema && (
                                          <span className="tree-meta hide-on-hover" style={{ fontSize: 10 }}>
                                            {obj.schema}
                                          </span>
                                        )}
                                        <span
                                          className="tree-actions"
                                          onClick={(e) => e.stopPropagation()}
                                        >
                                          {(obj.kind === "TABLE" || obj.kind === "VIEW") && (
                                            <button
                                              className="mini-btn"
                                              title={
                                                conn.engine === "power_bi"
                                                  ? "Evaluate Top 1000 Rows (DAX)"
                                                  : "Select Top 1000 Rows"
                                              }
                                              onClick={() => onSelectTop1000(conn, db, obj)}
                                            >
                                              Top
                                            </button>
                                          )}
                                          <button
                                            className="mini-btn"
                                            title={
                                              conn.engine === "power_bi"
                                                ? isPbiMeasure
                                                  ? "Script / Evaluate DAX Measure"
                                                  : "Inspect Table Schema & DAX"
                                                : "Script as CREATE"
                                            }
                                            onClick={() => onScriptObject(conn, db, obj)}
                                          >
                                            {conn.engine === "power_bi" ? "DAX" : "DDL"}
                                          </button>
                                        </span>
                                      </div>

                                      {oOpen &&
                                        cols.map((col) => (
                                          <div
                                            key={col.name}
                                            className="tree-row"
                                            style={{
                                              paddingLeft: 26,
                                              fontSize: 11,
                                              color: "var(--text-secondary)",
                                            }}
                                            onContextMenu={(e) => {
                                              if (conn.engine !== "power_bi") return;
                                              e.preventDefault();
                                              e.stopPropagation();
                                              setCtxMenu({
                                                kind: "column",
                                                x: e.clientX,
                                                y: e.clientY,
                                                conn,
                                                db,
                                                table: obj,
                                                col,
                                              });
                                            }}
                                            onClick={() => {
                                              if (conn.engine === "power_bi" && col.data_type === "measure") {
                                                const mName = col.name.replace(/^\[/, "").replace(/\]$/, "");
                                                onScriptObject(conn, db, { schema: obj.name, name: mName, kind: "FUNCTION" });
                                              }
                                            }}
                                          >
                                            {col.is_primary_key ? (
                                              <KeyRound size={11} color="var(--accent-warn)" />
                                            ) : col.data_type === "measure" ? (
                                              <Code2 size={11} color="var(--dax-fe)" />
                                            ) : (
                                              <Columns3 size={11} color="var(--text-muted)" />
                                            )}
                                            <span>{col.name}</span>
                                            <span className="tree-meta">{col.data_type}</span>
                                          </div>
                                        ))}
                                    </div>
                                  );
                                })}
                            </div>
                          );
                        })}
                    </div>
                  );
                })}
              </div>
            );
          };

          const ungrouped = connections.filter((c) => !(c.group || "").trim());
          return (
            <>
              {folderNames.map((fname) => {
                const members = connections.filter((c) => (c.group || "").trim() === fname);
                const isOpen = !!q || !collapsedFolders[fname];
                const isDropTarget = dragOverFolder === fname;
                return (
                  <div
                    key={`folder:${fname}`}
                    onDragOver={(e) => {
                      if (!dragConnId) return;
                      e.preventDefault();
                      e.stopPropagation();
                      if (dragOverFolder !== fname) setDragOverFolder(fname);
                    }}
                    onDragLeave={(e) => {
                      e.stopPropagation();
                      if (e.currentTarget.contains(e.relatedTarget as Node)) return;
                      if (dragOverFolder === fname) setDragOverFolder(null);
                    }}
                    onDrop={(e) => {
                      if (!dragConnId) return;
                      e.preventDefault();
                      e.stopPropagation();
                      const dragged = connections.find((c) => c.id === dragConnId);
                      setDragConnId(null);
                      setDragOverFolder(null);
                      if (dragged && (dragged.group || "").trim() !== fname && onMoveConnectionToGroup) {
                        setCollapsedFolders((prev) => ({ ...prev, [fname]: false }));
                        void onMoveConnectionToGroup(dragged, fname);
                      }
                    }}
                  >
                    <div
                      className="tree-row"
                      style={{
                        fontWeight: 700,
                        background: isDropTarget ? "rgba(56, 189, 248, 0.16)" : undefined,
                        outline: isDropTarget ? "1px dashed var(--accent-sql)" : undefined,
                        borderRadius: 6,
                      }}
                      onClick={() => toggleConnFolder(fname)}
                      onContextMenu={(e) => {
                        e.preventDefault();
                        e.stopPropagation();
                        setCtxMenu({ kind: "folder", x: e.clientX, y: e.clientY, folderName: fname });
                      }}
                    >
                      {isOpen ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                      {isOpen ? (
                        <FolderOpen size={13} color="var(--accent-sql)" />
                      ) : (
                        <Folder size={13} color="var(--accent-sql)" />
                      )}
                      <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>{fname}</span>
                      <span className="tree-meta">{members.length}</span>
                    </div>
                    {isOpen && (
                      <div style={{ borderLeft: "1px solid var(--border)", marginLeft: 13 }}>
                        {members.length === 0 ? (
                          <div style={{ padding: "4px 16px", fontSize: 11, color: "var(--text-muted)", fontStyle: "italic" }}>
                            Drag connections here or right-click a connection → Move to Folder
                          </div>
                        ) : (
                          members.map((c) => renderConnection(c, true))
                        )}
                      </div>
                    )}
                  </div>
                );
              })}

              {ungrouped.map((c) => renderConnection(c, false))}
            </>
          );
        })()}
      </div>

      {ctxMenu && (
        <div
          ref={ctxMenuRef}
          className="ctx-menu"
          style={{
            left: ctxPos ? ctxPos.left : Math.max(8, Math.min(ctxMenu.x, window.innerWidth - 280)),
            top: ctxPos ? ctxPos.top : Math.max(8, Math.min(ctxMenu.y, window.innerHeight - 280)),
          }}
          onClick={(e) => e.stopPropagation()}
        >
          {ctxMenu.kind === "connection" ? (
            <>
              <div className="ctx-header" title={ctxMenu.conn.name}>
                <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>{ctxMenu.conn.name}</span>
                <span style={{ fontWeight: 500, opacity: 0.75, flexShrink: 0 }}>
                  {ctxMenu.conn.engine.toUpperCase()}
                </span>
              </div>
              <button
                className="ctx-item"
                onClick={() => {
                  toggleConn(ctxMenu.conn, true);
                  setCtxMenu(null);
                }}
              >
                <RefreshCw size={12} /> Refresh Databases
              </button>
              <button
                className="ctx-item"
                onClick={() => {
                  onEditConnection(ctxMenu.conn);
                  setCtxMenu(null);
                }}
              >
                <Pencil size={12} /> Edit Connection
              </button>
              {onMoveConnectionToGroup && (
                <>
                  <div className="ctx-sep" />
                  {folderNames
                    .filter((f) => f !== (ctxMenu.conn.group || "").trim())
                    .map((f) => (
                      <button
                        key={f}
                        className="ctx-item"
                        onClick={() => {
                          setCollapsedFolders((prev) => ({ ...prev, [f]: false }));
                          void onMoveConnectionToGroup(ctxMenu.conn, f);
                          setCtxMenu(null);
                        }}
                      >
                        <FolderInput size={12} /> Move to &ldquo;{f}&rdquo;
                      </button>
                    ))}
                  <button
                    className="ctx-item"
                    onClick={() => {
                      setFolderPrompt({ mode: "new", conn: ctxMenu.conn });
                      setFolderInput("");
                      setCtxMenu(null);
                    }}
                  >
                    <FolderPlus size={12} /> Move to New Folder...
                  </button>
                  {(ctxMenu.conn.group || "").trim() && (
                    <button
                      className="ctx-item"
                      onClick={() => {
                        void onMoveConnectionToGroup(ctxMenu.conn, "");
                        setCtxMenu(null);
                      }}
                    >
                      <Folder size={12} /> Remove from Folder
                    </button>
                  )}
                </>
              )}
              <div className="ctx-sep" />
              <button
                className="ctx-item"
                style={{ color: "var(--accent-red)" }}
                onClick={() => {
                  onDeleteConnection(ctxMenu.conn.id);
                  setCtxMenu(null);
                }}
              >
                <Trash2 size={12} /> Delete Connection
              </button>
            </>
          ) : ctxMenu.kind === "folder" ? (
            <>
              <div className="ctx-header" title={ctxMenu.folderName}>
                <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>{ctxMenu.folderName}</span>
                <span style={{ fontWeight: 500, opacity: 0.75, flexShrink: 0 }}>FOLDER</span>
              </div>
              <button
                className="ctx-item"
                onClick={() => {
                  setFolderPrompt({ mode: "rename", oldName: ctxMenu.folderName });
                  setFolderInput(ctxMenu.folderName);
                  setCtxMenu(null);
                }}
              >
                <Pencil size={12} /> Rename Folder...
              </button>
              <button
                className="ctx-item"
                onClick={() => {
                  void handleUngroupFolder(ctxMenu.folderName);
                  setCtxMenu(null);
                }}
              >
                <Folder size={12} /> Ungroup &amp; Remove Folder
              </button>
            </>
          ) : ctxMenu.kind === "database" ? (
            <>
              <div className="ctx-header" title={`${ctxMenu.conn.name} · ${ctxMenu.db}`}>
                <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>{ctxMenu.db}</span>
                <span style={{ fontWeight: 500, opacity: 0.75, flexShrink: 0 }}>
                  {ctxMenu.conn.engine === "power_bi" ? "MODEL" : "DB"}
                </span>
              </div>
              <button
                className="ctx-item"
                onClick={() => {
                  onNewQueryInDb(ctxMenu.conn, ctxMenu.db);
                  setCtxMenu(null);
                }}
              >
                <Plus size={12} /> New {ctxMenu.conn.engine === "power_bi" ? "DAX" : "SQL"} Query
              </button>
              {ctxMenu.conn.engine === "power_bi" && onVertipaqDatabase && (
                <button
                  className="ctx-item"
                  onClick={() => {
                    onVertipaqDatabase(ctxMenu.conn, ctxMenu.db);
                    setCtxMenu(null);
                  }}
                >
                  <Gauge size={13} /> VertiPaq Analyzer
                </button>
              )}
              {ctxMenu.conn.engine === "power_bi" && onQueryBuilderDatabase && (
                <button
                  className="ctx-item"
                  onClick={() => {
                    onQueryBuilderDatabase(ctxMenu.conn, ctxMenu.db);
                    setCtxMenu(null);
                  }}
                >
                  <Blocks size={13} /> Visual DAX Query Builder
                </button>
              )}
              {ctxMenu.conn.engine === "power_bi" && onAllQueriesDatabase && (
                <button
                  className="ctx-item"
                  onClick={() => {
                    onAllQueriesDatabase(ctxMenu.conn, ctxMenu.db);
                    setCtxMenu(null);
                  }}
                >
                  <Radio size={13} /> All Queries Live Trace
                </button>
              )}
              {ctxMenu.conn.engine === "power_bi" && onExportDataDatabase && (
                <button
                  className="ctx-item"
                  onClick={() => {
                    onExportDataDatabase(ctxMenu.conn, ctxMenu.db);
                    setCtxMenu(null);
                  }}
                >
                  <Download size={13} /> Export Model Data...
                </button>
              )}
              {ctxMenu.conn.engine === "power_bi" && onBpaDatabase && (
                <button
                  className="ctx-item"
                  onClick={() => {
                    onBpaDatabase(ctxMenu.conn, ctxMenu.db);
                    setCtxMenu(null);
                  }}
                >
                  <ShieldCheck size={13} /> Best Practice Analyzer (BPA)
                </button>
              )}
              {ctxMenu.conn.engine === "power_bi" && onLineageMeasure && (
                <button
                  className="ctx-item"
                  onClick={() => {
                    onLineageMeasure(ctxMenu.conn, ctxMenu.db);
                    setCtxMenu(null);
                  }}
                >
                  <GitBranch size={12} /> Measure Dependency Graph
                </button>
              )}
              {onE2eTrace && (
                <button
                  className="ctx-item"
                  onClick={() => {
                    onE2eTrace(ctxMenu.conn, ctxMenu.db);
                    setCtxMenu(null);
                  }}
                >
                  <Workflow size={12} /> End-to-End Lineage (SQL → Report)
                </button>
              )}
              {ctxMenu.conn.engine === "power_bi" && onRefreshHistoryDatabase && (
                <button
                  className="ctx-item"
                  onClick={() => {
                    onRefreshHistoryDatabase(ctxMenu.conn, ctxMenu.db);
                    setCtxMenu(null);
                  }}
                >
                  <History size={13} /> Refresh History
                </button>
              )}
              <button
                className="ctx-item"
                onClick={() => {
                  toggleDb(ctxMenu.conn, ctxMenu.db, true);
                  setCtxMenu(null);
                }}
              >
                <RefreshCw size={13} /> Refresh Objects
              </button>
            </>
          ) : ctxMenu.kind === "column" ? (
            <>
              <div className="ctx-header" title={`${ctxMenu.db} · ${ctxMenu.table.name} · ${ctxMenu.col.name}`}>
                <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>
                  {ctxMenu.col.data_type === "measure"
                    ? ctxMenu.col.name
                    : `${ctxMenu.table.name}[${ctxMenu.col.name}]`}
                </span>
                <span style={{ fontWeight: 500, opacity: 0.75, flexShrink: 0 }}>{ctxMenu.db}</span>
              </div>
              {ctxMenu.col.data_type === "measure" ? (
                <>
                  <button
                    className="ctx-item"
                    onClick={() => {
                      const mName = ctxMenu.col.name.replace(/^\[/, "").replace(/\]$/, "");
                      onScriptObject(ctxMenu.conn, ctxMenu.db, {
                        schema: ctxMenu.table.name,
                        name: mName,
                        kind: "FUNCTION",
                      });
                      setCtxMenu(null);
                    }}
                  >
                    <FileCode2 size={13} /> Define Measure (DAX)
                  </button>
                  <button
                    className="ctx-item"
                    onClick={() => {
                      const mName = ctxMenu.col.name.replace(/^\[/, "").replace(/\]$/, "");
                      onScriptObject(ctxMenu.conn, ctxMenu.db, {
                        schema: ctxMenu.table.name,
                        name: mName,
                        kind: "MEASURE_DEPS",
                      });
                      setCtxMenu(null);
                    }}
                  >
                    <GitBranch size={13} /> Define Measure + All Dependencies
                  </button>
                  {onLineageMeasure && (
                    <button
                      className="ctx-item"
                      onClick={() => {
                        const mName = ctxMenu.col.name.replace(/^\[/, "").replace(/\]$/, "");
                        onLineageMeasure(ctxMenu.conn, ctxMenu.db, mName);
                        setCtxMenu(null);
                      }}
                    >
                      <Network size={13} /> View Dependency &amp; Blast-Radius Graph
                    </button>
                  )}
                </>
              ) : (
                <button
                  className="ctx-item"
                  onClick={() => {
                    onScriptObject(ctxMenu.conn, ctxMenu.db, {
                      schema: ctxMenu.table.name,
                      name: `${ctxMenu.table.name}[${ctxMenu.col.name}]`,
                      kind: "CALC_COLUMN",
                    });
                    setCtxMenu(null);
                  }}
                >
                  <FileCode2 size={13} /> Script / Define Column (DAX)
                </button>
              )}
              <div className="ctx-sep" />
              <button
                className="ctx-item"
                onClick={() => {
                  const ref =
                    ctxMenu.col.data_type === "measure"
                      ? `[${ctxMenu.col.name.replace(/^\[/, "").replace(/\]$/, "").replace(/\]/g, "]]")}]`
                      : `'${ctxMenu.table.name.replace(/'/g, "''")}'[${ctxMenu.col.name.replace(/\]/g, "]]")}]`;
                  onCopyText(ref, "DAX reference");
                  setCtxMenu(null);
                }}
              >
                <Copy size={13} /> Copy Full Reference
              </button>
            </>
          ) : (
            <>
              <div className="ctx-header" title={`${ctxMenu.db} · ${ctxMenu.obj.schema ? `${ctxMenu.obj.schema}.` : ""}${ctxMenu.obj.name}`}>
                <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>
                  {ctxMenu.conn.engine === "power_bi" && ctxMenu.obj.kind === "FUNCTION"
                    ? `[${ctxMenu.obj.name}]`
                    : ctxMenu.obj.name}
                </span>
                <span style={{ fontWeight: 500, opacity: 0.75, flexShrink: 0 }}>{ctxMenu.db}</span>
              </div>
              {(ctxMenu.obj.kind === "TABLE" || ctxMenu.obj.kind === "VIEW") && (
                <button
                  className="ctx-item"
                  onClick={() => {
                    onSelectTop1000(ctxMenu.conn, ctxMenu.db, ctxMenu.obj);
                    setCtxMenu(null);
                  }}
                >
                  <Play size={13} />{" "}
                  {ctxMenu.conn.engine === "power_bi"
                    ? "Evaluate Top 1000 Rows (DAX)"
                    : "Select Top 1000 Rows"}
                </button>
              )}
              <button
                className="ctx-item"
                onClick={() => {
                  onScriptObject(ctxMenu.conn, ctxMenu.db, ctxMenu.obj, false);
                  setCtxMenu(null);
                }}
              >
                <FileCode2 size={13} />{" "}
                {ctxMenu.conn.engine === "power_bi"
                  ? ctxMenu.obj.kind === "TABLE"
                    ? "Inspect Table Schema / Calc Table (DAX)"
                    : ctxMenu.obj.kind === "CALC_GROUP"
                    ? "Script Calculation Group (DAX)"
                    : "Define Measure (DAX)"
                  : ctxMenu.obj.kind === "NOTEBOOK"
                  ? "View Notebook Code (PySpark / SQL)"
                  : ctxMenu.obj.kind === "PIPELINE"
                  ? "View Pipeline Definition (JSON)"
                  : ctxMenu.obj.kind === "VIEW"
                  ? "View Definition (CREATE)"
                  : ctxMenu.obj.kind === "TABLE"
                  ? "Script Table as CREATE"
                  : "Script as CREATE"}
              </button>
              {ctxMenu.conn.engine === "power_bi" && ctxMenu.obj.kind === "FUNCTION" && (
                <>
                  <button
                    className="ctx-item"
                    onClick={() => {
                      onScriptObject(
                        ctxMenu.conn,
                        ctxMenu.db,
                        { ...ctxMenu.obj, kind: "MEASURE_DEPS" },
                        false
                      );
                      setCtxMenu(null);
                    }}
                  >
                    <GitBranch size={13} /> Define Measure + All Dependencies
                  </button>
                  {onLineageMeasure && (
                    <button
                      className="ctx-item"
                      onClick={() => {
                        onLineageMeasure(ctxMenu.conn, ctxMenu.db, ctxMenu.obj.name);
                        setCtxMenu(null);
                      }}
                    >
                      <Network size={13} /> View Dependency &amp; Blast-Radius Graph
                    </button>
                  )}
                </>
              )}
              {ctxMenu.conn.engine === "power_bi" && ctxMenu.obj.kind === "TABLE" && onExportDataDatabase && (
                <button
                  className="ctx-item"
                  onClick={() => {
                    onExportDataDatabase(ctxMenu.conn, ctxMenu.db, ctxMenu.obj.name);
                    setCtxMenu(null);
                  }}
                >
                  <Download size={13} /> Export Table Data...
                </button>
              )}
              {ctxMenu.obj.kind !== "TABLE" &&
                ctxMenu.obj.kind !== "NOTEBOOK" &&
                ctxMenu.obj.kind !== "PIPELINE" &&
                (ctxMenu.conn.engine === "fabric" || ctxMenu.conn.engine === "sql_server") && (
                <button
                  className="ctx-item"
                  onClick={() => {
                    onScriptObject(ctxMenu.conn, ctxMenu.db, ctxMenu.obj, true);
                    setCtxMenu(null);
                  }}
                >
                  <Code2 size={13} /> Script as CREATE OR ALTER
                </button>
              )}
              {(ctxMenu.obj.kind === "TABLE" || ctxMenu.obj.kind === "VIEW") && (
                <>
                  <div className="ctx-sep" />
                  <button
                    className="ctx-item"
                    onClick={() => {
                      onCountRows(ctxMenu.conn, ctxMenu.db, ctxMenu.obj);
                      setCtxMenu(null);
                    }}
                  >
                    <Hash size={13} /> Count Rows
                  </button>
                  {onProfileObject && (
                    <button
                      className="ctx-item"
                      onClick={() => {
                        onProfileObject(ctxMenu.conn, ctxMenu.db, ctxMenu.obj);
                        setCtxMenu(null);
                      }}
                    >
                      <BarChart3 size={13} /> Profile Table (Top 5k)
                    </button>
                  )}
                  {onDiagramObject && (
                    <button
                      className="ctx-item"
                      onClick={() => {
                        onDiagramObject(ctxMenu.conn, ctxMenu.db, ctxMenu.obj);
                        setCtxMenu(null);
                      }}
                    >
                      <Network size={12} /> ER Diagram &amp; Lineage
                    </button>
                  )}
                  {onE2eTrace && (
                    <button
                      className="ctx-item"
                      onClick={() => {
                        const focus =
                          ctxMenu.conn.engine === "power_bi"
                            ? ctxMenu.obj.name
                            : ctxMenu.obj.schema
                            ? `${ctxMenu.obj.schema}.${ctxMenu.obj.name}`
                            : ctxMenu.obj.name;
                        onE2eTrace(ctxMenu.conn, ctxMenu.db, focus);
                        setCtxMenu(null);
                      }}
                    >
                      <Workflow size={12} /> Trace End-to-End (SQL → Report)
                    </button>
                  )}
                </>
              )}
              {(ctxMenu.obj.kind === "NOTEBOOK" || ctxMenu.obj.kind === "PIPELINE") && onE2eTrace && (
                <>
                  <div className="ctx-sep" />
                  <button
                    className="ctx-item"
                    onClick={() => {
                      onE2eTrace(ctxMenu.conn, ctxMenu.db, ctxMenu.obj.name);
                      setCtxMenu(null);
                    }}
                  >
                    <Workflow size={12} /> Trace End-to-End (Notebook → Report)
                  </button>
                </>
              )}
              <div className="ctx-sep" />
              <button
                className="ctx-item"
                onClick={() => {
                  const qualified =
                    ctxMenu.obj.kind === "NOTEBOOK" || ctxMenu.obj.kind === "PIPELINE"
                      ? ctxMenu.obj.name
                      : ctxMenu.conn.engine === "power_bi"
                      ? ctxMenu.obj.kind === "FUNCTION"
                        ? `[${ctxMenu.obj.name.replace(/\]/g, "]]")}]`
                        : `'${ctxMenu.obj.name.replace(/'/g, "''")}'`
                      : ctxMenu.conn.engine === "athena"
                      ? `"${ctxMenu.db}"."${ctxMenu.obj.name}"`
                      : ctxMenu.conn.engine === "snowflake"
                      ? `"${ctxMenu.db}"."${ctxMenu.obj.schema}"."${ctxMenu.obj.name}"`
                      : ctxMenu.conn.engine === "databricks"
                      ? ctxMenu.conn.catalog
                        ? `\`${ctxMenu.conn.catalog}\`.\`${ctxMenu.db}\`.\`${ctxMenu.obj.name}\``
                        : `\`${ctxMenu.db}\`.\`${ctxMenu.obj.name}\``
                      : `[${ctxMenu.obj.schema}].[${ctxMenu.obj.name}]`;
                  onCopyText(qualified, "object name");
                  setCtxMenu(null);
                }}
              >
                <Copy size={13} /> Copy Full Name
              </button>
            </>
          )}
        </div>
      )}
    </aside>
  );
};
