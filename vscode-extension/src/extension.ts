import * as vscode from "vscode";
import { registerSqlIntelliSense } from "./completion";
import { ExplorerNode, StreamlineExplorerProvider } from "./explorer";
import { ResultsPanelManager } from "./resultsPanel";
import {
  AiSqlResponse,
  ConnectionProfile,
  DiffReport,
  ErGraph,
  ObjectItem,
  QueryResultPayload,
  resolveStreamlineBinary,
  SavedSnippet,
  StreamlineRpcClient,
  TableProfileReport,
} from "./rpcClient";
import {
  showActivityPanel,
  showDiffPanel,
  showLineagePanel,
  showProfilePanel,
} from "./toolPanels";

interface HistoryEntry {
  timestamp: string;
  connectionName: string;
  database: string;
  sql: string;
  executionMs: number;
  rows: number;
}

const HISTORY_KEY = "streamline.queryHistory.v1";

function quoteObject(conn: ConnectionProfile, db: string, obj: ObjectItem): string {
  switch (conn.engine) {
    case "athena":
      return `"${db || obj.schema}"."${obj.name}"`;
    case "snowflake":
      return `"${db}"."${obj.schema}"."${obj.name}"`;
    case "databricks":
      return conn.catalog
        ? `\`${conn.catalog}\`.\`${db}\`.\`${obj.name}\``
        : `\`${db}\`.\`${obj.name}\``;
    case "bigquery":
      return conn.project_id
        ? `\`${conn.project_id}.${db}.${obj.name}\``
        : `\`${db}.${obj.name}\``;
    case "postgres":
    case "duckdb":
    case "trino":
      return obj.schema ? `"${obj.schema}"."${obj.name}"` : `"${obj.name}"`;
    case "mysql":
    case "clickhouse":
      return `\`${db || obj.schema}\`.\`${obj.name}\``;
    case "sqlite":
      return `"${obj.name}"`;
    default:
      return `[${obj.schema}].[${obj.name}]`;
  }
}

function buildSelectTopSql(
  conn: ConnectionProfile,
  db: string,
  obj: ObjectItem,
  limit: number
): string {
  const target = quoteObject(conn, db, obj);
  return conn.engine === "fabric" || conn.engine === "sql_server"
    ? `SELECT TOP ${limit} *\nFROM ${target};\n`
    : `SELECT *\nFROM ${target}\nLIMIT ${limit};\n`;
}

export function activate(context: vscode.ExtensionContext): void {
  const rpc = new StreamlineRpcClient(context.extensionPath);
  const explorer = new StreamlineExplorerProvider(rpc);
  const results = new ResultsPanelManager(rpc);

  let activeConn: ConnectionProfile | null = null;
  let activeDb = "";
  const docBindings = new Map<string, { conn: ConnectionProfile; db: string }>();

  const statusBar = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 100);
  statusBar.command = "streamline.selectConnection";

  const codeLensEmitter = new vscode.EventEmitter<void>();

  const getContextForEditor = (
    editor?: vscode.TextEditor
  ): { conn: ConnectionProfile | null; db: string } => {
    const ed = editor ?? vscode.window.activeTextEditor;
    if (ed) {
      const bound = docBindings.get(ed.document.uri.toString());
      if (bound) return bound;
    }
    return { conn: activeConn, db: activeDb };
  };

  const setActiveContext = (
    conn: ConnectionProfile,
    db: string,
    editor?: vscode.TextEditor
  ) => {
    activeConn = conn;
    activeDb = db;
    const ed = editor ?? vscode.window.activeTextEditor;
    if (ed && ed.document.languageId === "sql") {
      docBindings.set(ed.document.uri.toString(), { conn, db });
    }
    updateStatusBar();
    codeLensEmitter.fire();
    // Warm object cache silently for SQL IntelliSense
    if (db || conn.database) {
      void explorer.loadObjectsCached(conn, db || conn.database).catch(() => {});
    }
  };

  const updateStatusBar = () => {
    const { conn, db } = getContextForEditor();
    statusBar.text = conn
      ? `$(database) [${conn.engine.toUpperCase()}] ${conn.name}${db ? ` · ${db}` : ""}`
      : "$(database) Streamline: Select Connection";
    statusBar.tooltip = "Click to switch active Streamline Studio connection / database";
    statusBar.show();
  };
  updateStatusBar();

  const recordHistory = (entry: HistoryEntry) => {
    const list = context.globalState.get<HistoryEntry[]>(HISTORY_KEY, []);
    const next = [entry, ...list.filter((x) => x.sql !== entry.sql)].slice(0, 60);
    void context.globalState.update(HISTORY_KEY, next);
  };

  const codeLensProvider: vscode.CodeLensProvider = {
    onDidChangeCodeLenses: codeLensEmitter.event,
    provideCodeLenses(document) {
      if (document.languageId !== "sql") return [];
      const bound = docBindings.get(document.uri.toString());
      const conn = bound?.conn ?? activeConn;
      const db = bound?.db ?? activeDb;
      const range = new vscode.Range(0, 0, 0, 0);
      return [
        new vscode.CodeLens(range, {
          title: "$(play) Execute",
          command: "streamline.executeQuery",
        }),
        new vscode.CodeLens(range, {
          title: "$(git-compare) Est. Plan",
          command: "streamline.estimatedPlan",
        }),
        new vscode.CodeLens(range, {
          title: "$(dashboard) Act. Plan",
          command: "streamline.actualPlan",
        }),
        new vscode.CodeLens(range, {
          title: "$(sparkle) AI SQL",
          command: "streamline.aiGenerateSql",
        }),
        new vscode.CodeLens(range, {
          title: conn
            ? `$(plug) ${conn.name}${db ? ` (${db})` : ""}`
            : "$(plug) Select Connection",
          command: "streamline.selectConnection",
        }),
      ];
    },
  };

  const pickConnectionAndDb = async (
    placeholder = "Select Streamline Studio connection"
  ): Promise<{ conn: ConnectionProfile; db: string } | null> => {
    const conns = await rpc.call<ConnectionProfile[]>("get_connections");
    if (conns.length === 0) {
      const action = await vscode.window.showWarningMessage(
        "No saved Streamline Studio connections found.",
        "Add Connection"
      );
      if (action === "Add Connection") {
        await vscode.commands.executeCommand("streamline.addConnection");
      }
      return null;
    }
    const picked = await vscode.window.showQuickPick(
      conns.map((c) => ({
        label: c.name,
        description: `[${c.engine.toUpperCase()}] ${c.database || c.host || c.file_path || ""}`,
        conn: c,
      })),
      { placeHolder: placeholder }
    );
    if (!picked) return null;
    let db = picked.conn.database || "";
    try {
      const dbs = await rpc.call<string[]>("list_databases", { profile: picked.conn });
      if (dbs.length > 0) {
        const dbPick = await vscode.window.showQuickPick(dbs, {
          placeHolder: `Select database/schema on ${picked.conn.name} (Esc to keep '${
            db || "default"
          }')`,
        });
        if (dbPick) db = dbPick;
      }
    } catch {
      // keep default db if list_databases requires sign-in first
    }
    return { conn: picked.conn, db };
  };

  const ensureContext = async (): Promise<{ conn: ConnectionProfile; db: string } | null> => {
    const cur = getContextForEditor();
    if (cur.conn) return { conn: cur.conn, db: cur.db };
    const picked = await pickConnectionAndDb();
    if (!picked) return null;
    setActiveContext(picked.conn, picked.db);
    return picked;
  };

  const openBoundSqlEditor = async (
    sql: string,
    conn?: ConnectionProfile | null,
    db?: string
  ): Promise<vscode.TextEditor> => {
    const doc = await vscode.workspace.openTextDocument({ language: "sql", content: sql });
    const ed = await vscode.window.showTextDocument(doc, vscode.ViewColumn.One);
    if (conn) {
      setActiveContext(conn, db ?? conn.database ?? "", ed);
    }
    return ed;
  };

  const runActiveEditorSql = async (planMode: "none" | "estimated" | "actual") => {
    const editor = vscode.window.activeTextEditor;
    if (!editor) {
      vscode.window.showInformationMessage("Open a SQL file first.");
      return;
    }
    const ctx = await ensureContext();
    if (!ctx) return;

    const sel = editor.selection;
    const sql = !sel.isEmpty ? editor.document.getText(sel) : editor.document.getText();
    if (!sql.trim()) return;

    const maxRows = vscode.workspace.getConfiguration("streamline").get<number>("maxRows", 5000);
    await vscode.window.withProgress(
      {
        location: vscode.ProgressLocation.Notification,
        title: `Streamline (${ctx.conn.name}${ctx.db ? ` · ${ctx.db}` : ""}): ${
          planMode === "estimated"
            ? "Generating Estimated Plan..."
            : planMode === "actual"
            ? "Generating Actual Plan..."
            : "Executing SQL..."
        }`,
      },
      async () => {
        try {
          const payload = await rpc.call<QueryResultPayload>("execute_query", {
            profile: ctx.conn,
            database: ctx.db || ctx.conn.database || null,
            sql,
            maxRows,
            estimatedPlan: planMode === "estimated",
            actualPlan: planMode === "actual",
          });
          await results.show(
            `${ctx.conn.name}${ctx.db ? ` · ${ctx.db}` : ""}`,
            payload,
            editor.document.uri.toString()
          );
          if (planMode === "none") {
            recordHistory({
              timestamp: new Date().toISOString(),
              connectionName: ctx.conn.name,
              database: ctx.db || ctx.conn.database || "",
              sql: sql.trim(),
              executionMs: payload.execution_ms,
              rows: payload.result_sets?.[0]?.total_rows_read ?? 0,
            });
          }
        } catch (err) {
          vscode.window.showErrorMessage(
            `Streamline SQL Error: ${err instanceof Error ? err.message : String(err)}`
          );
        }
      }
    );
  };

  const runSelectTop = async (node: ExplorerNode, limit: number) => {
    if (!node || node.kind !== "object") return;
    const sql = buildSelectTopSql(node.conn, node.db, node.obj, limit);
    await openBoundSqlEditor(sql, node.conn, node.db);
    await runActiveEditorSql("none");
  };

  const treeView = vscode.window.createTreeView("streamline.explorer", {
    treeDataProvider: explorer,
    showCollapseAll: true,
  });

  context.subscriptions.push(
    rpc,
    statusBar,
    treeView,
    vscode.window.registerWebviewViewProvider(ResultsPanelManager.viewType, results, {
      webviewOptions: { retainContextWhenHidden: true },
    }),
    vscode.languages.registerCodeLensProvider({ language: "sql" }, codeLensProvider),
    ...registerSqlIntelliSense(explorer, () => getContextForEditor()),

    vscode.window.onDidChangeActiveTextEditor((ed) => {
      updateStatusBar();
      codeLensEmitter.fire();
      if (ed && ed.document.languageId === "sql") {
        results.setActiveEditor(ed.document.uri.toString());
      }
    }),

    vscode.workspace.onDidCloseTextDocument((doc) => {
      docBindings.delete(doc.uri.toString());
      results.clearEditor(doc.uri.toString());
    }),

    vscode.commands.registerCommand("streamline.refreshExplorer", () => explorer.refresh(true)),

    vscode.commands.registerCommand("streamline.filterExplorer", async () => {
      const cur = explorer.getFilter();
      const input = await vscode.window.showInputBox({
        prompt: "Filter tables, views & routines (leave blank to clear filter)",
        placeHolder: "e.g. vw_exec, fact_, dim.",
        value: cur,
      });
      if (input === undefined) return;
      explorer.setFilter(input);
      treeView.description = input.trim() ? `Filter: ${input.trim()}` : undefined;
    }),

    vscode.commands.registerCommand("streamline.executeQuery", () => runActiveEditorSql("none")),
    vscode.commands.registerCommand("streamline.estimatedPlan", () =>
      runActiveEditorSql("estimated")
    ),
    vscode.commands.registerCommand("streamline.actualPlan", () => runActiveEditorSql("actual")),

    vscode.commands.registerCommand("streamline.newQuery", async (node?: ExplorerNode) => {
      let conn: ConnectionProfile | null = null;
      let db = "";
      if (node && "conn" in node) {
        conn = node.conn;
        db = "db" in node ? node.db : node.conn.database || "";
      } else {
        const cur = getContextForEditor();
        conn = cur.conn;
        db = cur.db;
      }
      const header = conn
        ? `-- Streamline Studio · ${conn.name}${db ? ` · ${db}` : ""} (${conn.engine.toUpperCase()})\n\n`
        : "-- Streamline Studio SQL (click Select Connection in the CodeLens or status bar)\n\n";
      await openBoundSqlEditor(header, conn, db);
    }),

    vscode.commands.registerCommand("streamline.selectConnection", async () => {
      const picked = await pickConnectionAndDb("Select active Streamline Studio connection");
      if (!picked) return;
      setActiveContext(picked.conn, picked.db);
    }),

    vscode.commands.registerCommand("streamline.addConnection", async () => {
      const enginePick = await vscode.window.showQuickPick(
        [
          { label: "Microsoft Fabric (Entra Browser SSO)", engine: "fabric", auth: "entra_browser", port: 1433 },
          { label: "SQL Server / Azure SQL", engine: "sql_server", auth: "sql_auth", port: 1433 },
          { label: "AWS Athena (AWS Profile)", engine: "athena", auth: "aws_profile", port: 443 },
          { label: "PostgreSQL / Redshift", engine: "postgres", auth: "sql_auth", port: 5432 },
          { label: "Snowflake", engine: "snowflake", auth: "entra_browser", port: 443 },
          { label: "Databricks SQL Warehouse", engine: "databricks", auth: "access_token", port: 443 },
          { label: "Google BigQuery", engine: "bigquery", auth: "google_oauth", port: 443 },
          { label: "DuckDB (Local File)", engine: "duckdb", auth: "none", port: 0 },
          { label: "SQLite (Local File)", engine: "sqlite", auth: "none", port: 0 },
          { label: "MySQL / MariaDB", engine: "mysql", auth: "sql_auth", port: 3306 },
          { label: "ClickHouse", engine: "clickhouse", auth: "sql_auth", port: 8443 },
          { label: "Trino / Starburst", engine: "trino", auth: "sql_auth", port: 443 },
        ],
        { placeHolder: "Choose SQL engine (saved to shared Streamline Studio connections)" }
      );
      if (!enginePick) return;

      const name = await vscode.window.showInputBox({
        prompt: "Connection display name",
        placeHolder: "e.g. Prod Fabric Silver",
      });
      if (!name?.trim()) return;

      const profile: Record<string, unknown> = {
        id: "",
        name: name.trim(),
        engine: enginePick.engine,
        auth_mode: enginePick.auth,
        host: "",
        port: enginePick.port,
        database: "",
        username: "",
        password: "",
        access_token: "",
        encrypt: true,
        trust_server_certificate: false,
      };

      if (enginePick.engine === "duckdb" || enginePick.engine === "sqlite") {
        const fp = await vscode.window.showInputBox({
          prompt: "Path to database file (or :memory:)",
          placeHolder: "/path/to/warehouse.duckdb",
        });
        if (!fp) return;
        profile.file_path = fp.trim();
      } else if (enginePick.engine === "athena") {
        const region = await vscode.window.showInputBox({
          prompt: "AWS Region",
          value: "ap-southeast-2",
        });
        if (!region) return;
        const awsProfile = await vscode.window.showInputBox({
          prompt: "AWS CLI Profile name",
          value: "default",
        });
        const workgroup = await vscode.window.showInputBox({
          prompt: "Athena Workgroup",
          value: "primary",
        });
        const db = await vscode.window.showInputBox({
          prompt: "Default Athena Database",
          placeHolder: "data_platform_silver",
        });
        profile.aws_region = region.trim();
        profile.aws_profile = (awsProfile || "default").trim();
        profile.athena_workgroup = (workgroup || "primary").trim();
        profile.database = (db || "").trim();
      } else {
        const host = await vscode.window.showInputBox({
          prompt: "Host / Server endpoint",
          placeHolder:
            enginePick.engine === "fabric"
              ? "xxxx.datawarehouse.fabric.microsoft.com"
              : "localhost",
        });
        if (!host) return;
        const db = await vscode.window.showInputBox({
          prompt: "Default database (optional)",
        });
        profile.host = host.trim();
        profile.database = (db || "").trim();
        if (enginePick.auth === "sql_auth") {
          const user = await vscode.window.showInputBox({ prompt: "Username" });
          const pw = await vscode.window.showInputBox({ prompt: "Password", password: true });
          profile.username = (user || "").trim();
          profile.password = pw || "";
        } else if (enginePick.auth === "access_token") {
          const tok = await vscode.window.showInputBox({
            prompt: "Personal Access Token",
            password: true,
          });
          profile.access_token = tok || "";
        }
      }

      try {
        await rpc.call("save_connection", { profile });
        explorer.refresh(true);
        vscode.window.showInformationMessage(`Saved connection '${name.trim()}'.`);
      } catch (err) {
        vscode.window.showErrorMessage(
          `Failed to save connection: ${err instanceof Error ? err.message : String(err)}`
        );
      }
    }),

    vscode.commands.registerCommand("streamline.testConnection", async (node?: ExplorerNode) => {
      const conn =
        node && "conn" in node ? node.conn : (await ensureContext())?.conn;
      if (!conn) return;
      await vscode.window.withProgress(
        {
          location: vscode.ProgressLocation.Notification,
          title: `Testing connection '${conn.name}'...`,
        },
        async () => {
          try {
            const msg = await rpc.call<string>("test_connection", { profile: conn });
            vscode.window.showInformationMessage(`Connection OK (${conn.name}): ${msg}`);
          } catch (err) {
            vscode.window.showErrorMessage(
              `Connection failed (${conn.name}): ${
                err instanceof Error ? err.message : String(err)
              }`
            );
          }
        }
      );
    }),

    vscode.commands.registerCommand("streamline.selectTop100", (node: ExplorerNode) =>
      runSelectTop(node, 100)
    ),

    vscode.commands.registerCommand("streamline.selectTop1000", (node: ExplorerNode) =>
      runSelectTop(node, 1000)
    ),

    vscode.commands.registerCommand("streamline.countRows", async (node: ExplorerNode) => {
      if (!node || node.kind !== "object") return;
      const target = quoteObject(node.conn, node.db, node.obj);
      const sql = `SELECT COUNT(*) AS row_count\nFROM ${target};\n`;
      await openBoundSqlEditor(sql, node.conn, node.db);
      await runActiveEditorSql("none");
    }),

    vscode.commands.registerCommand("streamline.viewDefinition", async (node: ExplorerNode) => {
      if (!node || node.kind !== "object") return;
      await vscode.window.withProgress(
        {
          location: vscode.ProgressLocation.Notification,
          title: `Scripting ${node.obj.schema}.${node.obj.name}...`,
        },
        async () => {
          try {
            const ddl = await rpc.call<string>("script_object", {
              profile: node.conn,
              database: node.db,
              schema: node.obj.schema,
              name: node.obj.name,
              kind: node.obj.kind,
            });
            await openBoundSqlEditor(ddl, node.conn, node.db);
          } catch (err) {
            vscode.window.showErrorMessage(
              `View Definition failed: ${err instanceof Error ? err.message : String(err)}`
            );
          }
        }
      );
    }),

    vscode.commands.registerCommand("streamline.profileTable", async (node: ExplorerNode) => {
      if (!node || node.kind !== "object") return;
      await vscode.window.withProgress(
        {
          location: vscode.ProgressLocation.Notification,
          title: `Profiling ${node.obj.schema}.${node.obj.name}...`,
        },
        async () => {
          try {
            const report = await rpc.call<TableProfileReport>("profile_table", {
              profile: node.conn,
              database: node.db,
              schema: node.obj.schema,
              table: node.obj.name,
              sampleLimit: 5000,
            });
            showProfilePanel(report);
          } catch (err) {
            vscode.window.showErrorMessage(
              `Table Profile failed: ${err instanceof Error ? err.message : String(err)}`
            );
          }
        }
      );
    }),

    vscode.commands.registerCommand("streamline.erLineage", async (node?: ExplorerNode) => {
      let conn: ConnectionProfile | null = null;
      let db = "";
      let focusObject = "";
      let title = "";
      if (node && node.kind === "object") {
        conn = node.conn;
        db = node.db;
        focusObject = node.obj.schema ? `${node.obj.schema}.${node.obj.name}` : node.obj.name;
        title = focusObject;
      } else if (node && node.kind === "database") {
        conn = node.conn;
        db = node.db;
        title = `${node.conn.name} · ${node.db}`;
      } else {
        const ctx = await ensureContext();
        if (!ctx) return;
        conn = ctx.conn;
        db = ctx.db || ctx.conn.database || "";
        title = `${conn.name} · ${db}`;
      }

      await vscode.window.withProgress(
        {
          location: vscode.ProgressLocation.Notification,
          title: `Building ER & View Lineage for ${title}...`,
        },
        async () => {
          try {
            const graph = await rpc.call<ErGraph>("er_lineage", {
              profile: conn,
              database: db,
              maxObjects: 40,
              focusObject: focusObject || null,
            });
            showLineagePanel(title, graph);
          } catch (err) {
            vscode.window.showErrorMessage(
              `ER Lineage failed: ${err instanceof Error ? err.message : String(err)}`
            );
          }
        }
      );
    }),

    vscode.commands.registerCommand("streamline.compareTables", async (sourceNode?: ExplorerNode) => {
      let srcConn: ConnectionProfile;
      let srcDb: string;
      let srcObj: ObjectItem;

      if (sourceNode && sourceNode.kind === "object") {
        srcConn = sourceNode.conn;
        srcDb = sourceNode.db;
        srcObj = sourceNode.obj;
      } else {
        const pickedSrc = await pickConnectionAndDb("Diff Source: select connection");
        if (!pickedSrc) return;
        const objs = await explorer.loadObjectsCached(pickedSrc.conn, pickedSrc.db);
        const objPick = await vscode.window.showQuickPick(
          objs.map((o) => ({ label: `${o.schema}.${o.name}`, description: o.kind, obj: o })),
          { placeHolder: "Diff Source: select table or view" }
        );
        if (!objPick) return;
        srcConn = pickedSrc.conn;
        srcDb = pickedSrc.db;
        srcObj = objPick.obj;
      }

      const pickedTgt = await pickConnectionAndDb("Diff Target: select connection");
      if (!pickedTgt) return;
      const tgtObjs = await explorer.loadObjectsCached(pickedTgt.conn, pickedTgt.db);
      const tgtPick = await vscode.window.showQuickPick(
        tgtObjs.map((o) => ({ label: `${o.schema}.${o.name}`, description: o.kind, obj: o })),
        { placeHolder: `Diff Target: select table/view to compare against ${srcObj.schema}.${srcObj.name}` }
      );
      if (!tgtPick) return;

      const keyStr = await vscode.window.showInputBox({
        prompt: "Optional comma-separated key columns for row/cell diff (leave blank for auto-detect)",
        placeHolder: "e.g. id or address_code, month_end",
      });
      const keyColumns = (keyStr || "")
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean);

      await vscode.window.withProgress(
        {
          location: vscode.ProgressLocation.Notification,
          title: `Comparing ${srcObj.name} vs ${tgtPick.obj.name}...`,
        },
        async () => {
          try {
            const report = await rpc.call<DiffReport>("compare_tables", {
              req: {
                source: {
                  profile: srcConn,
                  database: srcDb,
                  schema: srcObj.schema,
                  table: srcObj.name,
                },
                target: {
                  profile: pickedTgt.conn,
                  database: pickedTgt.db,
                  schema: tgtPick.obj.schema,
                  table: tgtPick.obj.name,
                },
                key_columns: keyColumns,
                sample_limit: 2000,
              },
            });
            showDiffPanel(
              `${srcObj.schema}.${srcObj.name} ↔ ${tgtPick.obj.schema}.${tgtPick.obj.name}`,
              report
            );
          } catch (err) {
            vscode.window.showErrorMessage(
              `Table Diff failed: ${err instanceof Error ? err.message : String(err)}`
            );
          }
        }
      );
    }),

    vscode.commands.registerCommand("streamline.activityMonitor", async (node?: ExplorerNode) => {
      let conn: ConnectionProfile | null = null;
      let db = "";
      if (node && "conn" in node) {
        conn = node.conn;
        db = "db" in node ? node.db : node.conn.database || "";
      } else {
        const ctx = await ensureContext();
        if (!ctx) return;
        conn = ctx.conn;
        db = ctx.db;
      }
      try {
        await showActivityPanel(rpc, conn, db);
      } catch (err) {
        vscode.window.showErrorMessage(
          `Activity Monitor failed: ${err instanceof Error ? err.message : String(err)}`
        );
      }
    }),

    vscode.commands.registerCommand("streamline.copyQualifiedName", async (node: ExplorerNode) => {
      if (!node) return;
      let text = "";
      if (node.kind === "object") {
        text = quoteObject(node.conn, node.db, node.obj);
      } else if (node.kind === "column") {
        text = node.col.name;
      } else if (node.kind === "database") {
        text = node.db;
      }
      if (text) {
        await vscode.env.clipboard.writeText(text);
        vscode.window.setStatusBarMessage(`Copied ${text}`, 2000);
      }
    }),

    vscode.commands.registerCommand("streamline.copyColumns", async (node: ExplorerNode) => {
      if (!node || node.kind !== "object") return;
      try {
        const cols = await explorer.loadColumnsCached(
          node.conn,
          node.db,
          node.obj.schema,
          node.obj.name
        );
        const list = cols.map((c) => c.name).join(", ");
        await vscode.env.clipboard.writeText(list);
        vscode.window.showInformationMessage(
          `Copied ${cols.length} column names for ${node.obj.schema}.${node.obj.name}.`
        );
      } catch (err) {
        vscode.window.showErrorMessage(
          `Copy Columns failed: ${err instanceof Error ? err.message : String(err)}`
        );
      }
    }),

    vscode.commands.registerCommand("streamline.aiGenerateSql", async () => {
      const ctx = await ensureContext();
      if (!ctx) return;
      const prompt = await vscode.window.showInputBox({
        prompt: `AI Generate SQL (${ctx.conn.name}${ctx.db ? ` · ${ctx.db}` : ""})`,
        placeHolder: "Describe the query you want in plain English…",
      });
      if (!prompt?.trim()) return;

      const editor = vscode.window.activeTextEditor;
      const currentSql = editor?.document.languageId === "sql" ? editor.document.getText() : "";
      const cachedObjs = explorer.getCachedObjects(ctx.conn.id, ctx.db || ctx.conn.database || "") || [];
      const schemaContext = cachedObjs
        .slice(0, 120)
        .map((o) => `${o.kind} ${o.schema}.${o.name}`)
        .join("\n");

      await vscode.window.withProgress(
        {
          location: vscode.ProgressLocation.Notification,
          title: "Streamline AI: Generating SQL...",
        },
        async () => {
          try {
            const resp = await rpc.call<AiSqlResponse>("ai_generate_sql", {
              req: {
                prompt: prompt.trim(),
                engine: ctx.conn.engine,
                database: ctx.db || ctx.conn.database || "",
                schema_context: schemaContext,
                current_sql: currentSql,
              },
            });
            const header = resp.explanation ? `-- ${resp.explanation.replace(/\r?\n/g, "\n-- ")}\n\n` : "";
            await openBoundSqlEditor(`${header}${resp.sql}\n`, ctx.conn, ctx.db);
          } catch (err) {
            vscode.window.showErrorMessage(
              `AI Generate SQL failed: ${err instanceof Error ? err.message : String(err)}`
            );
          }
        }
      );
    }),

    vscode.commands.registerCommand("streamline.openHistory", async () => {
      const list = context.globalState.get<HistoryEntry[]>(HISTORY_KEY, []);
      if (list.length === 0) {
        vscode.window.showInformationMessage("No Streamline query history yet.");
        return;
      }
      const picked = await vscode.window.showQuickPick(
        list.map((h) => ({
          label: h.sql.replace(/\s+/g, " ").slice(0, 90),
          description: `${h.connectionName}${h.database ? ` · ${h.database}` : ""} · ${h.rows} rows · ${(
            h.executionMs / 1000
          ).toFixed(2)}s`,
          detail: h.timestamp,
          entry: h,
        })),
        { placeHolder: "Select a recent query to open in a SQL editor" }
      );
      if (!picked) return;
      const conns = explorer.getCachedConnections();
      const matchConn = conns.find((c) => c.name === picked.entry.connectionName) ?? activeConn;
      await openBoundSqlEditor(picked.entry.sql + "\n", matchConn, picked.entry.database);
    }),

    vscode.commands.registerCommand("streamline.openSnippets", async () => {
      try {
        const snippets = await rpc.call<SavedSnippet[]>("get_snippets");
        if (snippets.length === 0) {
          vscode.window.showInformationMessage(
            "No saved snippets yet. Select SQL and run 'Streamline: Save Selection as SQL Snippet'."
          );
          return;
        }
        const picked = await vscode.window.showQuickPick(
          snippets.map((s) => ({
            label: s.name,
            description: `[${(s.engine || "any").toUpperCase()}] ${s.description || ""}`,
            detail: s.sql.replace(/\s+/g, " ").slice(0, 120),
            snippet: s,
          })),
          { placeHolder: "Select a saved SQL snippet to open" }
        );
        if (!picked) return;
        const editor = vscode.window.activeTextEditor;
        if (editor && editor.document.languageId === "sql") {
          await editor.edit((eb) => eb.insert(editor.selection.active, picked.snippet.sql));
        } else {
          await openBoundSqlEditor(picked.snippet.sql + "\n", activeConn, activeDb);
        }
      } catch (err) {
        vscode.window.showErrorMessage(
          `Load Snippets failed: ${err instanceof Error ? err.message : String(err)}`
        );
      }
    }),

    vscode.commands.registerCommand("streamline.saveSnippet", async () => {
      const editor = vscode.window.activeTextEditor;
      if (!editor) return;
      const sel = editor.selection;
      const sql = (!sel.isEmpty ? editor.document.getText(sel) : editor.document.getText()).trim();
      if (!sql) return;
      const name = await vscode.window.showInputBox({
        prompt: "Snippet name",
        placeHolder: "e.g. Monthly EBITDA Tie-Out",
      });
      if (!name?.trim()) return;
      const description =
        (await vscode.window.showInputBox({
          prompt: "Short description (optional)",
        })) || "";
      const { conn } = getContextForEditor(editor);
      try {
        await rpc.call("save_snippet", {
          snippet: {
            id: "",
            name: name.trim(),
            description: description.trim(),
            engine: conn?.engine || "any",
            sql,
            created_at: new Date().toISOString(),
          },
        });
        vscode.window.showInformationMessage(`Saved snippet '${name.trim()}'.`);
      } catch (err) {
        vscode.window.showErrorMessage(
          `Save Snippet failed: ${err instanceof Error ? err.message : String(err)}`
        );
      }
    }),

    vscode.commands.registerCommand("streamline.copyMcpConfig", async () => {
      const bin = resolveStreamlineBinary(context.extensionPath);
      const snippet = JSON.stringify(
        {
          mcpServers: {
            "streamline-studio": {
              command: bin,
              args: ["mcp"],
            },
          },
        },
        null,
        2
      );
      await vscode.env.clipboard.writeText(snippet);
      vscode.window.showInformationMessage(
        "Copied Streamline Studio MCP Server config to clipboard."
      );
    })
  );

  // Register native VS Code Language Model Tools (works immediately with user's existing AI login!)
  const lmAny = vscode.lm as unknown as {
    registerTool?: (
      name: string,
      tool: {
        invoke: (
          options: { input: Record<string, unknown> },
          token: vscode.CancellationToken
        ) => Promise<unknown>;
      }
    ) => vscode.Disposable;
  };
  const ToolResultCtor = (
    vscode as unknown as { LanguageModelToolResult?: new (parts: unknown[]) => unknown }
  ).LanguageModelToolResult;
  const TextPartCtor = (
    vscode as unknown as { LanguageModelTextPart?: new (text: string) => unknown }
  ).LanguageModelTextPart;

  if (lmAny?.registerTool && ToolResultCtor && TextPartCtor) {
    const wrapText = (text: string) => new ToolResultCtor([new TextPartCtor(text)]);
    const findConn = async (nameOrId: string): Promise<ConnectionProfile> => {
      const conns = await rpc.call<ConnectionProfile[]>("get_connections");
      const needle = (nameOrId || "").trim().toLowerCase();
      const found =
        conns.find((c) => c.id.toLowerCase() === needle || c.name.toLowerCase() === needle) ||
        conns.find((c) => c.name.toLowerCase().includes(needle));
      if (!found) {
        throw new Error(`Connection '${nameOrId}' not found.`);
      }
      return found;
    };

    context.subscriptions.push(
      lmAny.registerTool("streamline_list_connections", {
        invoke: async () => {
          const conns = await rpc.call<ConnectionProfile[]>("get_connections");
          const clean = conns.map((c) => ({
            id: c.id,
            name: c.name,
            engine: c.engine,
            database: c.database,
          }));
          return wrapText(JSON.stringify(clean, null, 2));
        },
      }),
      lmAny.registerTool("streamline_list_objects", {
        invoke: async ({ input }) => {
          const conn = await findConn(String(input.connection || ""));
          const objs = await rpc.call("list_objects", {
            profile: conn,
            database: String(input.database || conn.database || ""),
          });
          return wrapText(JSON.stringify(objs, null, 2));
        },
      }),
      lmAny.registerTool("streamline_list_columns", {
        invoke: async ({ input }) => {
          const conn = await findConn(String(input.connection || ""));
          const cols = await rpc.call("list_columns", {
            profile: conn,
            database: String(input.database || conn.database || ""),
            schema: String(input.schema || "dbo"),
            table: String(input.table || ""),
          });
          return wrapText(JSON.stringify(cols, null, 2));
        },
      }),
      lmAny.registerTool("streamline_explain_query", {
        invoke: async ({ input }) => {
          const conn = await findConn(String(input.connection || ""));
          const res = await rpc.call("execute_query", {
            profile: conn,
            database: input.database ? String(input.database) : conn.database || null,
            sql: String(input.sql || ""),
            maxRows: 100,
            estimatedPlan: true,
            actualPlan: false,
          });
          return wrapText(JSON.stringify(res, null, 2));
        },
      }),
      lmAny.registerTool("streamline_execute_query", {
        invoke: async ({ input }) => {
          const sql = String(input.sql || "");
          const conn = await findConn(String(input.connection || ""));
          const res = await rpc.call("execute_query", {
            profile: conn,
            database: input.database ? String(input.database) : conn.database || null,
            sql,
            maxRows: Math.min(Number(input.max_rows || 200), 2000),
            estimatedPlan: false,
            actualPlan: false,
            readOnly: true,
          });
          return wrapText(JSON.stringify(res, null, 2));
        },
      })
    );
  }
}

export function deactivate(): void {
  // cleaned up via context.subscriptions
}
