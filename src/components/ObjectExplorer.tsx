import React, { useEffect, useLayoutEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  ChevronRight,
  ChevronDown,
  Database,
  Folder,
  FolderOpen,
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
} from "lucide-react";
import { ColumnItem, ConnectionProfile, ObjectItem } from "../types";

interface Props {
  width: number;
  connections: ConnectionProfile[];
  activeConnectionId: string | null;
  onSelectConnection: (conn: ConnectionProfile) => void;
  onNewConnection: () => void;
  onEditConnection: (conn: ConnectionProfile) => void;
  onDeleteConnection: (id: string) => void;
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
  onDatabasesLoaded?: (connId: string, dbs: string[]) => void;
  onSelectDatabase?: (conn: ConnectionProfile, db: string) => void;
  onCopyText: (text: string, label: string) => void;
  onSchemaLoaded?: (objects: ObjectItem[]) => void;
}

type ContextTarget =
  | { kind: "object"; x: number; y: number; conn: ConnectionProfile; db: string; obj: ObjectItem }
  | { kind: "column"; x: number; y: number; conn: ConnectionProfile; db: string; table: ObjectItem; col: ColumnItem }
  | { kind: "database"; x: number; y: number; conn: ConnectionProfile; db: string };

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
  onSelectConnection,
  onNewConnection,
  onEditConnection,
  onDeleteConnection,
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
  onDatabasesLoaded,
  onSelectDatabase,
  onCopyText,
  onSchemaLoaded,
}) => {
  const [filter, setFilter] = useState("");
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const [loading, setLoading] = useState<Record<string, boolean>>({});
  const [databases, setDatabases] = useState<Record<string, string[]>>({});
  const [objects, setObjects] = useState<Record<string, ObjectItem[]>>({});
  const [columns, setColumns] = useState<Record<string, ColumnItem[]>>({});
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [ctxMenu, setCtxMenu] = useState<ContextTarget | null>(null);
  const ctxMenuRef = useRef<HTMLDivElement | null>(null);
  const [ctxPos, setCtxPos] = useState<{ left: number; top: number } | null>(null);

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
    if (conn.engine === "power_bi" && (obj.kind === "FUNCTION" || obj.kind === "CALC_GROUP")) {
      onScriptObject(conn, db, obj);
      return;
    }
    const key = `obj:${conn.id}:${db}:${obj.kind}:${obj.schema}.${obj.name}`;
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
        <button
          className="btn btn-ghost"
          style={{ height: 22, padding: "0 6px" }}
          onClick={onNewConnection}
          title="New Connection"
        >
          <Plus size={14} />
        </button>
      </div>
      <div className="sidebar-search">
        <input
          className="text-input"
          placeholder="Filter tables, views, procs..."
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
        />
      </div>

      <div className="sidebar-tree">
        {connections.length === 0 && (
          <div style={{ padding: 14, color: "var(--text-muted)", fontSize: 12, lineHeight: 1.5 }}>
            No connections yet. Click <strong>+</strong> to add Fabric, SQL Server, Athena, Snowflake, Databricks, PostgreSQL, BigQuery, DuckDB, MySQL, ClickHouse, Trino, or SQLite.
          </div>
        )}

        {connections.map((conn) => {
          const cKey = `conn:${conn.id}`;
          const cOpen = !!expanded[cKey];
          const dbs = databases[conn.id] || [];
          return (
            <div key={conn.id}>
              <div
                className={`tree-row ${activeConnectionId === conn.id ? "active" : ""}`}
                onClick={() => toggleConn(conn)}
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

                  return (
                    <div key={dbKey} style={{ paddingLeft: 12 }}>
                      <div
                        className="tree-row"
                        onClick={() => toggleDb(conn, db)}
                        onContextMenu={(e) => {
                          e.preventDefault();
                          e.stopPropagation();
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
                                  const display =
                                    conn.engine === "power_bi"
                                      ? isPbiMeasure
                                        ? `[${obj.name}]`
                                        : obj.name
                                      : conn.engine === "athena"
                                      ? obj.name
                                      : `${obj.schema}.${obj.name}`;
                                  return (
                                    <div key={oKey} style={{ paddingLeft: 14 }}>
                                      <div
                                        className="tree-row"
                                        onClick={() => toggleObject(conn, db, obj)}
                                        onContextMenu={(e) => {
                                          e.preventDefault();
                                          e.stopPropagation();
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
                                        <span
                                          style={{ overflow: "hidden", textOverflow: "ellipsis" }}
                                          title={isPbiMeasure && obj.schema ? `${obj.schema}[${obj.name}]` : display}
                                        >
                                          {display}
                                        </span>
                                        {isPbiMeasure && obj.schema && (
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
        })}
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
          {ctxMenu.kind === "database" ? (
            <>
              <button
                className="ctx-item"
                onClick={() => {
                  onNewQueryInDb(ctxMenu.conn, ctxMenu.db);
                  setCtxMenu(null);
                }}
              >
                <Plus size={13} /> New {ctxMenu.conn.engine === "power_bi" ? "DAX" : "SQL"} Query in {ctxMenu.db}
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
                  : ctxMenu.obj.kind === "VIEW"
                  ? "View Definition (CREATE)"
                  : ctxMenu.obj.kind === "TABLE"
                  ? "Script Table as CREATE"
                  : "Script as CREATE"}
              </button>
              {ctxMenu.conn.engine === "power_bi" && ctxMenu.obj.kind === "FUNCTION" && (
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
                      <Network size={13} /> ER Diagram &amp; Lineage
                    </button>
                  )}
                </>
              )}
              <div className="ctx-sep" />
              <button
                className="ctx-item"
                onClick={() => {
                  const qualified =
                    ctxMenu.conn.engine === "power_bi"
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
