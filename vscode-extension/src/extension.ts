import * as crypto from "crypto";
import * as fs from "fs";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";
import { registerSqlIntelliSense } from "./completion";
import { ExplorerNode, StreamlineExplorerProvider } from "./explorer";
import { ResultsPanelManager } from "./resultsPanel";
import {
  AiConfigSummary,
  AiSqlResponse,
  AllQueriesEvent,
  AppUpdateInfo,
  BenchmarkReport,
  ConnectionProfile,
  DiffReport,
  ErGraph,
  LocalPbiInstance,
  ObjectItem,
  QueryResultPayload,
  resolveStreamlineBinary,
  SavedSnippet,
  StreamlineRpcClient,
  TableProfileReport,
  VertiPaqReport,
} from "./rpcClient";
import {
  openAllQueriesPanel,
  openDaxBenchmarkPanel,
  openOfflineVpaxPanel,
  openVertiPaqPanel,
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

function ensurePrivateRealDir(dirPath: string): void {
  if (!fs.existsSync(dirPath)) {
    fs.mkdirSync(dirPath, { mode: 0o700 });
  }
  const st = fs.lstatSync(dirPath);
  if (st.isSymbolicLink() || !st.isDirectory()) {
    throw new Error(`Refusing non-directory or symlink path: ${dirPath}`);
  }
  if (process.platform !== "win32") {
    try {
      fs.chmodSync(dirPath, 0o700);
    } catch {
      // ignore chmod errors on special filesystems
    }
  }
}

function getScratchQueriesDir(): string {
  const baseDir = path.join(os.homedir(), ".streamline-studio");
  ensurePrivateRealDir(baseDir);
  const queriesDir = path.join(baseDir, "queries");
  ensurePrivateRealDir(queriesDir);
  return queriesDir;
}

function sanitizeFileHint(hint: string): string {
  const cleaned = hint
    .replace(/[^a-zA-Z0-9_-]+/g, "_")
    .replace(/^_+|_+$/g, "")
    .slice(0, 48);
  return cleaned || "query";
}

function isQueryLang(langId: string): boolean {
  return langId === "sql" || langId === "dax";
}

function createScratchSqlFile(hint: string, content: string, ext: "sql" | "dax" = "sql"): vscode.Uri {
  const dir = getScratchQueriesDir();
  const base = sanitizeFileHint(hint);
  const now = new Date();
  const pad = (n: number) => String(n).padStart(2, "0");
  const stamp = `${now.getFullYear()}${pad(now.getMonth() + 1)}${pad(now.getDate())}_${pad(
    now.getHours()
  )}${pad(now.getMinutes())}${pad(now.getSeconds())}`;

  let filePath = "";
  let written = false;
  for (let i = 0; i < 10; i++) {
    const rand = crypto.randomBytes(3).toString("hex");
    filePath = path.join(dir, `${base}_${stamp}_${rand}.${ext}`);
    try {
      fs.writeFileSync(filePath, content, { encoding: "utf8", flag: "wx", mode: 0o600 });
      written = true;
      break;
    } catch (err) {
      if ((err as NodeJS.ErrnoException)?.code === "EEXIST") {
        continue;
      }
      throw err;
    }
  }
  if (!written) {
    throw new Error("Failed to allocate unique scratch query filename");
  }

  // Keep scratch directory tidy (cap at 200 most recent real .sql/.dax files; never follow symlinks)
  try {
    const entries: { full: string; mtime: number }[] = [];
    for (const f of fs.readdirSync(dir)) {
      if (!f.endsWith(".sql") && !f.endsWith(".dax")) continue;
      const full = path.join(dir, f);
      try {
        const st = fs.lstatSync(full);
        if (st.isFile() && !st.isSymbolicLink()) {
          entries.push({ full, mtime: st.mtimeMs });
        }
      } catch {
        // skip broken or vanished entries
      }
    }
    entries.sort((a, b) => b.mtime - a.mtime);
    for (const stale of entries.slice(200)) {
      try {
        const st = fs.lstatSync(stale.full);
        if (st.isFile() && !st.isSymbolicLink()) {
          fs.unlinkSync(stale.full);
        }
      } catch {
        // ignore best-effort cleanup
      }
    }
  } catch {
    // ignore cleanup errors
  }

  return vscode.Uri.file(filePath);
}

function redactSqlForHistory(sql: string): string {
  return sql
    .replace(/(password|secret|token|credential|sas|api[_-]?key)\s*=\s*'[^']*'/gi, "$1='[REDACTED]'")
    .replace(/eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}/g, "[REDACTED_JWT]");
}

function quoteDouble(s: string): string {
  return `"${s.replace(/"/g, '""')}"`;
}

function quoteBracket(s: string): string {
  return `[${s.replace(/\]/g, "]]")}]`;
}

function quoteBacktick(s: string): string {
  return `\`${s.replace(/`/g, "``")}\``;
}

function quoteBigQueryParts(parts: string[]): string {
  const safe = parts.filter(Boolean).map((p) => p.replace(/[`\r\n]/g, ""));
  return `\`${safe.join(".")}\``;
}

function quoteObject(conn: ConnectionProfile, db: string, obj: ObjectItem): string {
  switch (conn.engine) {
    case "athena":
      return `${quoteDouble(db || obj.schema)}.${quoteDouble(obj.name)}`;
    case "snowflake":
      return `${quoteDouble(db)}.${quoteDouble(obj.schema)}.${quoteDouble(obj.name)}`;
    case "databricks":
      return conn.catalog
        ? `${quoteBacktick(String(conn.catalog))}.${quoteBacktick(db)}.${quoteBacktick(obj.name)}`
        : `${quoteBacktick(db)}.${quoteBacktick(obj.name)}`;
    case "bigquery":
      return quoteBigQueryParts([String(conn.project_id || ""), db, obj.name]);
    case "postgres":
    case "duckdb":
    case "trino":
      return obj.schema
        ? `${quoteDouble(obj.schema)}.${quoteDouble(obj.name)}`
        : quoteDouble(obj.name);
    case "mysql":
    case "clickhouse":
      return `${quoteBacktick(db || obj.schema)}.${quoteBacktick(obj.name)}`;
    case "sqlite":
      return quoteDouble(obj.name);
    case "power_bi":
      return obj.kind === "FUNCTION"
        ? `[${obj.name.replace(/\]/g, "]]")}]`
        : `'${obj.name.replace(/'/g, "''")}'`;
    default:
      return obj.schema
        ? `${quoteBracket(obj.schema)}.${quoteBracket(obj.name)}`
        : quoteBracket(obj.name);
  }
}

function buildSelectTopSql(
  conn: ConnectionProfile,
  db: string,
  obj: ObjectItem,
  limit: number
): string {
  const target = quoteObject(conn, db, obj);
  if (conn.engine === "power_bi") {
    return `EVALUATE\nTOPN(${limit}, ${target})\n`;
  }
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
    if (ed && isQueryLang(ed.document.languageId)) {
      docBindings.set(ed.document.uri.toString(), { conn, db });
    }
    updateStatusBar();
    codeLensEmitter.fire();
    // Warm object cache silently for SQL/DAX IntelliSense
    if (db || conn.database) {
      void explorer.loadObjectsCached(conn, db || conn.database).catch(() => {});
    }
  };

  const updateStatusBar = () => {
    const { conn, db } = getContextForEditor();
    const engBadge = conn ? (conn.engine === "power_bi" ? "DAX" : conn.engine.toUpperCase()) : "";
    statusBar.text = conn
      ? `$(database) [${engBadge}] ${conn.name}${db ? ` · ${db}` : ""}`
      : "$(database) Streamline: Select Connection";
    statusBar.tooltip = "Click to switch active Streamline Studio connection / database";
    statusBar.show();
  };
  updateStatusBar();

  const recordHistory = (entry: HistoryEntry) => {
    const safeEntry: HistoryEntry = { ...entry, sql: redactSqlForHistory(entry.sql) };
    const list = context.globalState.get<HistoryEntry[]>(HISTORY_KEY, []);
    const next = [safeEntry, ...list.filter((x) => x.sql !== safeEntry.sql)].slice(0, 60);
    void context.globalState.update(HISTORY_KEY, next);
  };

  const codeLensProvider: vscode.CodeLensProvider = {
    onDidChangeCodeLenses: codeLensEmitter.event,
    provideCodeLenses(document) {
      if (!isQueryLang(document.languageId)) return [];
      const bound = docBindings.get(document.uri.toString());
      const conn = bound?.conn ?? activeConn;
      const db = bound?.db ?? activeDb;
      const isDax = document.languageId === "dax" || conn?.engine === "power_bi";
      const range = new vscode.Range(0, 0, 0, 0);
      const lenses = [
        new vscode.CodeLens(range, {
          title: "$(play) Execute",
          command: "streamline.executeQuery",
        }),
        new vscode.CodeLens(range, {
          title: isDax ? "$(git-compare) Query Plan" : "$(git-compare) Est. Plan",
          command: "streamline.estimatedPlan",
        }),
        new vscode.CodeLens(range, {
          title: isDax ? "$(dashboard) Server Timings" : "$(dashboard) Act. Plan",
          command: "streamline.actualPlan",
        }),
      ];
      if (isDax) {
        lenses.push(
          new vscode.CodeLens(range, {
            title: "$(sparkle) Format DAX",
            command: "streamline.daxFormat",
          }),
          new vscode.CodeLens(range, {
            title: "$(pulse) Benchmark",
            command: "streamline.daxBenchmark",
          })
        );
      } else {
        lenses.push(
          new vscode.CodeLens(range, {
            title: "$(sparkle) AI SQL",
            command: "streamline.aiGenerateSql",
          })
        );
      }
      lenses.push(
        new vscode.CodeLens(range, {
          title: conn
            ? `$(plug) ${conn.name}${db ? ` (${db})` : ""}`
            : "$(plug) Select Connection",
          command: "streamline.selectConnection",
        })
      );
      return lenses;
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
    db?: string,
    fileHint = "query"
  ): Promise<vscode.TextEditor> => {
    const useScratchFiles = vscode.workspace
      .getConfiguration("streamline")
      .get<boolean>("scratchQueryFiles", true);
    const isDax = conn?.engine === "power_bi";
    const lang: "sql" | "dax" = isDax ? "dax" : "sql";

    let doc: vscode.TextDocument;
    if (useScratchFiles) {
      try {
        const uri = createScratchSqlFile(fileHint, sql, lang);
        doc = await vscode.workspace.openTextDocument(uri);
      } catch {
        doc = await vscode.workspace.openTextDocument({ language: lang, content: sql });
      }
    } else {
      doc = await vscode.workspace.openTextDocument({ language: lang, content: sql });
    }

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

    const isDax = ctx.conn.engine === "power_bi" || editor.document.languageId === "dax";
    const maxRows = vscode.workspace.getConfiguration("streamline").get<number>("maxRows", 5000);
    await vscode.window.withProgress(
      {
        location: vscode.ProgressLocation.Notification,
        title: `Streamline (${ctx.conn.name}${ctx.db ? ` · ${ctx.db}` : ""}): ${
          planMode === "estimated"
            ? isDax
              ? "Capturing DAX Query Plan..."
              : "Generating Estimated Plan..."
            : planMode === "actual"
            ? isDax
              ? "Capturing DAX Server Timings..."
              : "Generating Actual Plan..."
            : isDax
            ? "Executing DAX..."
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
    await openBoundSqlEditor(
      sql,
      node.conn,
      node.db,
      `${node.obj.schema ? `${node.obj.schema}_` : ""}${node.obj.name}_top${limit}`
    );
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
    vscode.languages.registerCodeLensProvider(
      [{ language: "sql" }, { language: "dax" }],
      codeLensProvider
    ),
    ...registerSqlIntelliSense(explorer, () => getContextForEditor()),

    vscode.window.onDidChangeActiveTextEditor((ed) => {
      updateStatusBar();
      codeLensEmitter.fire();
      if (ed && isQueryLang(ed.document.languageId)) {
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
        placeHolder: "e.g. orders, dim_, fact_",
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
      await openBoundSqlEditor(header, conn, db, db || conn?.name || "query");
    }),

    vscode.commands.registerCommand("streamline.selectConnection", async () => {
      const picked = await pickConnectionAndDb("Select active Streamline Studio connection");
      if (!picked) return;
      setActiveContext(picked.conn, picked.db);
    }),

    vscode.commands.registerCommand("streamline.addConnection", async () => {
      const enginePick = await vscode.window.showQuickPick(
        [
          { label: "Power BI / Fabric Semantic Model (DAX · XMLA · Entra SSO)", engine: "power_bi", auth: "entra_sso", port: 443 },
          { label: "Local Power BI Desktop (msmdsrv.exe TCP · Windows)", engine: "power_bi", auth: "local_desktop", port: 0 },
          { label: "Microsoft Fabric (Entra Browser SSO)", engine: "fabric", auth: "entra_sso", port: 1433 },
          { label: "SQL Server / Azure SQL", engine: "sql_server", auth: "sql_auth", port: 1433 },
          { label: "AWS Athena (AWS Profile)", engine: "athena", auth: "aws_profile", port: 443 },
          { label: "PostgreSQL / Redshift", engine: "postgres", auth: "sql_auth", port: 5432 },
          { label: "Snowflake", engine: "snowflake", auth: "external_browser", port: 443 },
          { label: "Databricks SQL Warehouse", engine: "databricks", auth: "access_token", port: 443 },
          { label: "Google BigQuery", engine: "bigquery", auth: "google_sso", port: 443 },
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

      if (enginePick.engine === "power_bi" && enginePick.auth === "local_desktop") {
        let instances: LocalPbiInstance[] = [];
        try {
          instances = await rpc.call<LocalPbiInstance[]>("dax_discover_local");
        } catch {
          // Local discovery is Windows-only; fall through to manual port input
        }
        let chosenPort = "";
        if (instances.length > 0) {
          const picked = await vscode.window.showQuickPick(
            instances.map((i) => ({ label: i.instance_name, port: i.port })),
            { placeHolder: "Select running local Power BI Desktop instance" }
          );
          if (picked) chosenPort = String(picked.port);
        }
        const portStr =
          chosenPort ||
          (await vscode.window.showInputBox({
            prompt: "Local Power BI Desktop TCP port (from msmdsrv.port.txt)",
            placeHolder: "54321",
          }));
        if (!portStr?.trim()) return;
        const portNum = Number(portStr.trim()) || 0;
        if (portNum <= 0 || portNum > 65535) {
          vscode.window.showWarningMessage("Enter a valid local Power BI Desktop TCP port (1-65535).");
          return;
        }
        profile.host = `127.0.0.1:${portNum}`;
        profile.port = portNum;
      } else if (enginePick.engine === "duckdb" || enginePick.engine === "sqlite") {
        const fp = await vscode.window.showInputBox({
          prompt: "Path to database file (or :memory:)",
          placeHolder: "/path/to/warehouse.duckdb",
        });
        if (!fp) return;
        profile.file_path = fp.trim();
      } else if (enginePick.engine === "athena") {
        const region = await vscode.window.showInputBox({
          prompt: "AWS Region",
          placeHolder: "us-east-1",
        });
        if (!region?.trim()) return;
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
          placeHolder: "analytics_db",
        });
        profile.aws_region = region.trim();
        profile.aws_profile = (awsProfile || "default").trim();
        profile.workgroup = (workgroup || "primary").trim();
        profile.database = (db || "").trim();
      } else {
        const host = await vscode.window.showInputBox({
          prompt: "Host / Server endpoint",
          placeHolder:
            enginePick.engine === "power_bi"
              ? "powerbi://api.powerbi.com/v1.0/myorg/MyWorkspace  or  My Workspace"
              : enginePick.engine === "fabric"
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
      const sql =
        node.conn.engine === "power_bi"
          ? `EVALUATE\nROW("RowCount", COUNTROWS(${target}))\n`
          : `SELECT COUNT(*) AS row_count\nFROM ${target};\n`;
      await openBoundSqlEditor(
        sql,
        node.conn,
        node.db,
        `${node.obj.schema ? `${node.obj.schema}_` : ""}${node.obj.name}_count`
      );
      await runActiveEditorSql("none");
    }),

    vscode.commands.registerCommand("streamline.viewDefinition", async (node: ExplorerNode) => {
      if (!node || (node.kind !== "object" && node.kind !== "column")) return;
      const isTableMeasure =
        node.kind === "column" && node.conn.engine === "power_bi" && node.col.data_type === "measure";
      if (node.kind === "column" && !isTableMeasure) return;
      const targetSchema = node.kind === "column" ? node.obj.name : node.obj.schema;
      const targetName =
        node.kind === "column"
          ? node.col.name.replace(/^\[/, "").replace(/\]$/, "")
          : node.obj.name;
      const targetKind = node.kind === "column" ? "FUNCTION" : node.obj.kind;
      const label =
        targetKind === "CALC_GROUP"
          ? targetName
          : node.conn.engine === "power_bi" && targetKind === "FUNCTION"
          ? `[${targetName}]`
          : `${targetSchema}.${targetName}`;
      await vscode.window.withProgress(
        {
          location: vscode.ProgressLocation.Notification,
          title: `Scripting ${label}...`,
        },
        async () => {
          try {
            const ddl = await rpc.call<string>("script_object", {
              profile: node.conn,
              database: node.db,
              schema: targetSchema,
              name: targetName,
              kind: targetKind,
            });
            const fileHint =
              targetKind === "CALC_GROUP" || node.conn.engine === "power_bi"
                ? `${targetName}_dax`
                : `${targetSchema ? `${targetSchema}_` : ""}${targetName}_ddl`;
            await openBoundSqlEditor(ddl, node.conn, node.db, fileHint);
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
        placeHolder: "e.g. id or customer_id, order_date",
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
        if (node.conn.engine === "power_bi") {
          text =
            node.col.data_type === "measure"
              ? `[${node.col.name.replace(/^\[/, "").replace(/\]$/, "").replace(/\]/g, "]]")}]`
              : `'${node.obj.name.replace(/'/g, "''")}'[${node.col.name.replace(/\]/g, "]]")}]`;
        } else {
          text = node.col.name;
        }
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

    vscode.commands.registerCommand("streamline.configureAi", async () => {
      let existing: AiConfigSummary | null = null;
      try {
        existing = await rpc.call<AiConfigSummary>("get_ai_config");
      } catch {
        // ignore if first run
      }

      const providerPick = await vscode.window.showQuickPick(
        [
          {
            label: "OpenAI",
            description: "Direct HTTPS to api.openai.com (OS Keychain API key)",
            provider: "openai" as const,
            defaultEndpoint: "https://api.openai.com/v1",
            defaultModel: "gpt-4o",
          },
          {
            label: "Google Gemini",
            description: "Direct HTTPS to generativelanguage.googleapis.com (OS Keychain API key)",
            provider: "gemini" as const,
            defaultEndpoint: "https://generativelanguage.googleapis.com/v1beta",
            defaultModel: "gemini-2.5-pro",
          },
          {
            label: "Azure OpenAI / Microsoft Foundry",
            description: "API Key or Entra ID Browser SSO",
            provider: "azure_openai" as const,
            defaultEndpoint: "https://<resource>.openai.azure.com",
            defaultModel: "gpt-4o",
          },
          {
            label: "Local / OpenAI-Compatible (Ollama, LM Studio, vLLM, DGX Spark)",
            description: "Any OpenAI-compatible /v1/chat/completions endpoint",
            provider: "openai_compatible" as const,
            defaultEndpoint: "http://localhost:11434/v1",
            defaultModel: "qwen2.5-coder:32b",
          },
        ],
        {
          placeHolder: existing
            ? `Current: ${existing.provider} (${existing.model})${
                existing.has_api_key ? " · key saved in Keychain" : ""
              }`
            : "Select Bring-Your-Own-AI provider (shared with Streamline Studio Desktop)",
        }
      );
      if (!providerPick) return;

      const endpoint = await vscode.window.showInputBox({
        prompt: "API Endpoint URL",
        value:
          existing?.provider === providerPick.provider && existing.endpoint
            ? existing.endpoint
            : providerPick.defaultEndpoint,
      });
      if (!endpoint?.trim()) return;

      const model = await vscode.window.showInputBox({
        prompt: "Model / Deployment name",
        value:
          existing?.provider === providerPick.provider && existing.model
            ? existing.model
            : providerPick.defaultModel,
      });
      if (!model?.trim()) return;

      let useEntraSso = false;
      let tenantId = existing?.tenant_id || "";
      let apiKey = "";
      let keepExistingKey = false;

      if (providerPick.provider === "azure_openai") {
        const authPick = await vscode.window.showQuickPick(
          [
            { label: "API Key (OS Keychain)", sso: false },
            { label: "Microsoft Entra ID Browser SSO", sso: true },
          ],
          { placeHolder: "Select Azure OpenAI authentication method" }
        );
        if (!authPick) return;
        useEntraSso = authPick.sso;
        if (useEntraSso) {
          const tid = await vscode.window.showInputBox({
            prompt: "Azure Entra Tenant ID (optional, leave blank for organizations)",
            value: tenantId,
          });
          if (tid === undefined) return;
          tenantId = tid.trim();
        }
      }

      if (!useEntraSso) {
        const keyInput = await vscode.window.showInputBox({
          prompt:
            existing?.has_api_key
              ? "API Key (stored in OS Keychain — leave blank to keep existing key)"
              : providerPick.provider === "openai_compatible"
              ? "API Key (optional for local servers — stored in OS Keychain)"
              : "API Key (stored securely in OS Keychain)",
          password: true,
        });
        if (keyInput === undefined) return;
        apiKey = keyInput.trim();
        keepExistingKey = apiKey.length === 0 && Boolean(existing?.has_api_key);
      }

      try {
        await rpc.call("save_ai_config", {
          config: {
            provider: providerPick.provider,
            endpoint: endpoint.trim(),
            model: model.trim(),
            api_key: apiKey,
            tenant_id: tenantId,
            use_entra_sso: useEntraSso,
            auto_dry_run: existing?.auto_dry_run ?? true,
          },
          keepExistingKey,
        });
        vscode.window.showInformationMessage(
          `Saved Streamline AI config (${providerPick.label} · ${model.trim()}) to OS Keychain.`
        );
      } catch (err) {
        vscode.window.showErrorMessage(
          `Failed to save AI config: ${err instanceof Error ? err.message : String(err)}`
        );
      }
    }),

    vscode.commands.registerCommand("streamline.aiGenerateSql", async () => {
      const ctx = await ensureContext();
      if (!ctx) return;

      try {
        const aiCfg = await rpc.call<AiConfigSummary>("get_ai_config");
        if (
          !aiCfg.has_api_key &&
          !aiCfg.use_entra_sso &&
          aiCfg.provider !== "openai_compatible"
        ) {
          const choice = await vscode.window.showWarningMessage(
            `No API key configured for ${aiCfg.provider} yet.`,
            "Configure AI Provider"
          );
          if (choice === "Configure AI Provider") {
            await vscode.commands.executeCommand("streamline.configureAi");
          }
          return;
        }
      } catch {
        // continue if older RPC binary
      }

      const prompt = await vscode.window.showInputBox({
        prompt: `AI Generate SQL (${ctx.conn.name}${ctx.db ? ` · ${ctx.db}` : ""})`,
        placeHolder: "Describe the query you want in plain English…",
      });
      if (!prompt?.trim()) return;

      const editor = vscode.window.activeTextEditor;
      const currentSql = editor && isQueryLang(editor.document.languageId) ? editor.document.getText() : "";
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
            const header = resp.explanation
              ? `-- ${resp.explanation.replace(/\r?\n/g, "\n-- ")}\n\n`
              : "";
            const body = resp.sql ? `${resp.sql}\n` : "-- (No SQL returned — see explanation above)\n";
            await openBoundSqlEditor(
              `${header}${body}`,
              ctx.conn,
              ctx.db,
              `ai_${ctx.db || ctx.conn.name}`
            );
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
      await openBoundSqlEditor(
        picked.entry.sql + "\n",
        matchConn,
        picked.entry.database,
        `history_${picked.entry.database || "query"}`
      );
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
        if (editor && isQueryLang(editor.document.languageId)) {
          await editor.edit((eb) => eb.insert(editor.selection.active, picked.snippet.sql));
        } else {
          await openBoundSqlEditor(
            picked.snippet.sql + "\n",
            activeConn,
            activeDb,
            `snippet_${picked.snippet.name}`
          );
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
        placeHolder: "e.g. Monthly Revenue Summary",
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
    }),

    vscode.commands.registerCommand("streamline.openScratchFolder", async () => {
      const dir = getScratchQueriesDir();
      await vscode.commands.executeCommand("revealFileInOS", vscode.Uri.file(dir));
    }),

    vscode.commands.registerCommand("streamline.daxVertipaq", async (node?: ExplorerNode) => {
      let conn: ConnectionProfile | null = null;
      let db = "";
      if (node && (node.kind === "connection" || node.kind === "database")) {
        conn = node.conn;
        db = node.kind === "database" ? node.db : node.conn.database;
      } else {
        const ctx = getContextForEditor();
        conn = ctx.conn;
        db = ctx.db;
      }
      if (!conn || conn.engine !== "power_bi") {
        vscode.window.showWarningMessage("Select a Power BI / Fabric Semantic Model connection first.");
        return;
      }
      await vscode.window.withProgress(
        { location: vscode.ProgressLocation.Notification, title: `Running VertiPaq Analyzer on ${db || conn.database}...` },
        async () => {
          try {
            await openVertiPaqPanel(conn!, db || conn!.database, rpc);
          } catch (err) {
            vscode.window.showErrorMessage(`VertiPaq Analyzer failed: ${err instanceof Error ? err.message : String(err)}`);
          }
        }
      );
    }),

    vscode.commands.registerCommand("streamline.daxBenchmark", async () => {
      const editor = vscode.window.activeTextEditor;
      const ctx = getContextForEditor(editor);
      if (!editor || !ctx.conn || ctx.conn.engine !== "power_bi") {
        vscode.window.showWarningMessage("Open a DAX query bound to a Power BI / Fabric Semantic Model connection first.");
        return;
      }
      const query = (
        editor.selection.isEmpty ? editor.document.getText() : editor.document.getText(editor.selection)
      ).trim();
      if (!query) {
        vscode.window.showWarningMessage("Enter or select a DAX query to benchmark first.");
        return;
      }
      await vscode.window.withProgress(
        { location: vscode.ProgressLocation.Notification, title: "Running Cold (2x) + Warm (3x) DAX Benchmark..." },
        async () => {
          try {
            const rep = await rpc.call<BenchmarkReport>("dax_benchmark", {
              profile: ctx.conn,
              database: ctx.db || ctx.conn!.database,
              queryName: path.basename(editor.document.fileName || "Query.dax"),
              query,
              coldRuns: 2,
              warmRuns: 3,
              collectServerTimings: true,
            });
            openDaxBenchmarkPanel(rep);
          } catch (err) {
            vscode.window.showErrorMessage(`DAX Benchmark failed: ${err instanceof Error ? err.message : String(err)}`);
          }
        }
      );
    }),

    vscode.commands.registerCommand("streamline.daxFormat", async () => {
      const editor = vscode.window.activeTextEditor;
      if (!editor) return;
      const fullRange = new vscode.Range(
        editor.document.positionAt(0),
        editor.document.positionAt(editor.document.getText().length)
      );
      try {
        const formatted = await rpc.call<string>("dax_format", { query: editor.document.getText() });
        await editor.edit((eb) => eb.replace(fullRange, formatted));
        vscode.window.setStatusBarMessage("Formatted DAX offline (Streamline DAX)", 2000);
      } catch (err) {
        vscode.window.showErrorMessage(`DAX Format failed: ${err instanceof Error ? err.message : String(err)}`);
      }
    }),

    vscode.commands.registerCommand("streamline.daxDiscoverLocal", async () => {
      try {
        const instances = await rpc.call<LocalPbiInstance[]>("dax_discover_local");
        if (instances.length === 0) {
          vscode.window.showInformationMessage("No running local Power BI Desktop instances detected.");
          return;
        }
        const picked = await vscode.window.showQuickPick(
          instances.map((i) => ({ label: i.instance_name, description: `localhost:${i.port}`, port: i.port })),
          { placeHolder: "Select local Power BI Desktop instance to connect" }
        );
        if (!picked) return;
        const existing = await rpc.call<ConnectionProfile[]>("get_connections").catch(() => []);
        const targetHost = `127.0.0.1:${picked.port}`;
        const duplicate = existing.find(
          (c) =>
            c.engine === "power_bi" &&
            c.auth_mode === "local_desktop" &&
            (c.host === targetHost || c.port === picked.port)
        );
        await rpc.call("save_connection", {
          profile: {
            id: duplicate?.id || "",
            name: duplicate?.name || picked.label,
            engine: "power_bi",
            auth_mode: "local_desktop",
            host: targetHost,
            port: picked.port,
            database: duplicate?.database || "",
            username: "",
            password: "",
            access_token: "",
            trust_server_certificate: false,
          },
        });
        explorer.refresh(true);
        vscode.window.showInformationMessage(`Attached to ${picked.label}.`);
      } catch (err) {
        vscode.window.showErrorMessage(`Local PBI discovery failed: ${err instanceof Error ? err.message : String(err)}`);
      }
    }),

    vscode.commands.registerCommand("streamline.daxOpenVpax", async () => {
      const uris = await vscode.window.showOpenDialog({
        canSelectMany: false,
        filters: { "VertiPaq Analyzer Archive": ["vpax"] },
        openLabel: "Open .vpax Archive",
      });
      if (!uris || uris.length === 0) return;
      const vpaxPath = uris[0].fsPath;
      try {
        const rep = await rpc.call<VertiPaqReport>("dax_import_vpax", { path: vpaxPath });
        openOfflineVpaxPanel(rep, path.basename(vpaxPath));
      } catch (err) {
        vscode.window.showErrorMessage(`Open .vpax failed: ${err instanceof Error ? err.message : String(err)}`);
      }
    }),

    vscode.commands.registerCommand("streamline.daxDefineMeasureWithDeps", async (node?: ExplorerNode) => {
      if (!node || (node.kind !== "object" && node.kind !== "column") || node.conn.engine !== "power_bi") {
        vscode.window.showWarningMessage("Right-click a Power BI measure in Object Explorer to define it with dependencies.");
        return;
      }
      const targetSchema = node.kind === "column" ? node.obj.name : node.obj.schema;
      const targetName =
        node.kind === "column"
          ? node.col.name.replace(/^\[/, "").replace(/\]$/, "")
          : node.obj.name;
      await vscode.window.withProgress(
        {
          location: vscode.ProgressLocation.Notification,
          title: `Resolving dependencies for [${targetName}]...`,
        },
        async () => {
          try {
            const dax = await rpc.call<string>("script_object", {
              profile: node.conn,
              database: node.db,
              schema: targetSchema,
              name: targetName,
              kind: "MEASURE_DEPS",
            });
            await openBoundSqlEditor(dax, node.conn, node.db, `${targetName}_deps`);
          } catch (err) {
            vscode.window.showErrorMessage(
              `Define Measure + Dependencies failed: ${err instanceof Error ? err.message : String(err)}`
            );
          }
        }
      );
    }),

    vscode.commands.registerCommand("streamline.daxAllQueries", async (node?: ExplorerNode) => {
      let conn: ConnectionProfile | null = null;
      let db = "";
      if (node && (node.kind === "connection" || node.kind === "database")) {
        conn = node.conn;
        db = node.kind === "database" ? node.db : node.conn.database;
      } else {
        const ctx = getContextForEditor();
        conn = ctx.conn;
        db = ctx.db;
      }
      if (!conn || conn.engine !== "power_bi") {
        vscode.window.showWarningMessage("Select a Power BI / Fabric Semantic Model connection first.");
        return;
      }
      const durPick = await vscode.window.showQuickPick(
        [
          { label: "15 seconds", secs: 15 },
          { label: "30 seconds", secs: 30 },
          { label: "60 seconds", secs: 60 },
        ],
        { placeHolder: `Capture window for All Queries Live Trace on ${db || conn.database}` }
      );
      if (!durPick) return;
      await vscode.window.withProgress(
        {
          location: vscode.ProgressLocation.Notification,
          cancellable: true,
          title: `All Queries Live Trace on ${db || conn.database} (${durPick.secs}s — click Cancel to stop & collect early)...`,
        },
        async (_progress, token) => {
          const cancelSub = token.onCancellationRequested(() => {
            void rpc.call<boolean>("dax_all_queries_stop", {}).catch(() => {});
          });
          try {
            const events = await rpc.call<AllQueriesEvent[]>("dax_all_queries", {
              profile: conn,
              database: db || conn!.database,
              durationSecs: durPick.secs,
              maxEvents: 150,
              filterToModel: true,
            });
            openAllQueriesPanel(events, db || conn!.database, (dax) => {
              void openBoundSqlEditor(dax, conn, db || conn!.database, "traced_query");
            });
          } catch (err) {
            vscode.window.showErrorMessage(
              `All Queries Trace failed: ${err instanceof Error ? err.message : String(err)}`
            );
          } finally {
            cancelSub.dispose();
          }
        }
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
      const needle = (nameOrId || "").trim().toLowerCase();
      if (!needle) {
        throw new Error("Connection name or ID is required.");
      }
      const conns = await rpc.call<ConnectionProfile[]>("get_connections");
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
            readOnly: true,
          });
          return wrapText(JSON.stringify(res, null, 2));
        },
      }),
      lmAny.registerTool("streamline_execute_query", {
        invoke: async ({ input }) => {
          const sql = String(input.sql || "");
          const conn = await findConn(String(input.connection || ""));
          const rawMax = Number(input.max_rows);
          const safeMaxRows =
            Number.isFinite(rawMax) && rawMax > 0 ? Math.min(Math.floor(rawMax), 2000) : 200;
          const res = await rpc.call("execute_query", {
            profile: conn,
            database: input.database ? String(input.database) : conn.database || null,
            sql,
            maxRows: safeMaxRows,
            estimatedPlan: false,
            actualPlan: false,
            readOnly: true,
          });
          return wrapText(JSON.stringify(res, null, 2));
        },
      }),
      lmAny.registerTool("streamline_dax_vertipaq", {
        invoke: async ({ input }) => {
          const conn = await findConn(String(input.connection || ""));
          if (conn.engine !== "power_bi") {
            throw new Error(
              `Connection '${conn.name}' uses engine '${conn.engine}', not 'power_bi'.`
            );
          }
          const rep = await rpc.call<VertiPaqReport>("dax_vertipaq", {
            profile: conn,
            database: input.database ? String(input.database) : conn.database || "",
            withDataStats: Boolean(input.with_data_stats),
            exportVpaxPath: "",
          });
          // Keep payload LLM-context friendly while preserving full summary, tables, relationships & diagnostics
          const compact = {
            summary: rep.summary,
            diagnostics: rep.diagnostics,
            tables: rep.tables,
            relationships: rep.relationships,
            top_columns: rep.columns.slice(0, 100),
            total_columns_count: rep.columns.length,
          };
          return wrapText(JSON.stringify(compact, null, 2));
        },
      }),
      lmAny.registerTool("streamline_dax_server_timings", {
        invoke: async ({ input }) => {
          const conn = await findConn(String(input.connection || ""));
          if (conn.engine !== "power_bi") {
            throw new Error(
              `Connection '${conn.name}' uses engine '${conn.engine}', not 'power_bi'.`
            );
          }
          const query = String(input.query || "").trim();
          if (!query) {
            throw new Error("DAX query is required.");
          }
          const rawMax = Number(input.max_rows);
          const safeMaxRows =
            Number.isFinite(rawMax) && rawMax > 0 ? Math.min(Math.floor(rawMax), 2000) : 200;
          const res = await rpc.call("execute_query", {
            profile: conn,
            database: input.database ? String(input.database) : conn.database || null,
            sql: query,
            maxRows: safeMaxRows,
            estimatedPlan: false,
            actualPlan: true,
            readOnly: true,
          });
          return wrapText(JSON.stringify(res, null, 2));
        },
      }),
      lmAny.registerTool("streamline_dax_benchmark", {
        invoke: async ({ input }) => {
          const conn = await findConn(String(input.connection || ""));
          if (conn.engine !== "power_bi") {
            throw new Error(
              `Connection '${conn.name}' uses engine '${conn.engine}', not 'power_bi'.`
            );
          }
          const query = String(input.query || "").trim();
          if (!query) {
            throw new Error("DAX query is required.");
          }
          const rawCold = Number(input.cold_runs);
          const rawWarm = Number(input.warm_runs);
          const coldRuns = Number.isFinite(rawCold)
            ? Math.max(0, Math.min(Math.floor(rawCold), 5))
            : 2;
          const warmRuns = Number.isFinite(rawWarm)
            ? Math.max(1, Math.min(Math.floor(rawWarm), 10))
            : 3;
          const rep = await rpc.call<BenchmarkReport>("dax_benchmark", {
            profile: conn,
            database: input.database ? String(input.database) : conn.database || "",
            queryName: String(input.query_name || "LM_Query.dax"),
            query,
            coldRuns,
            warmRuns,
            collectServerTimings: true,
            readOnly: true,
          });
          return wrapText(JSON.stringify(rep, null, 2));
        },
      }),
      lmAny.registerTool("streamline_dax_format", {
        invoke: async ({ input }) => {
          const query = String(input.query || "");
          if (!query.trim()) {
            throw new Error("DAX query is required.");
          }
          const formatted = await rpc.call<string>("dax_format", { query });
          return wrapText(formatted);
        },
      })
    );
  }

  // Cross-platform update checker (VS Code / Cursor / Antigravity parity with Desktop & CLI)
  const UPDATE_LAST_CHECK_KEY = "streamline.lastUpdateCheckMs.v1";
  const runUpdateCheck = async (silent: boolean) => {
    try {
      const extVersion = String(context.extension.packageJSON?.version || "0.0.0");
      const info = await rpc.call<AppUpdateInfo>("check_app_update", {
        currentVersion: extVersion,
      });
      await context.globalState.update(UPDATE_LAST_CHECK_KEY, Date.now());
      if (info.update_available) {
        const actions: string[] = ["Open Release"];
        if (info.brew_command) actions.push("Copy Brew Upgrade");
        const pick = await vscode.window.showInformationMessage(
          `Streamline Studio v${info.latest_version} is available (installed: v${info.current_version}).`,
          ...actions
        );
        if (pick === "Open Release") {
          await vscode.env.openExternal(vscode.Uri.parse(info.release_url));
        } else if (pick === "Copy Brew Upgrade" && info.brew_command) {
          await vscode.env.clipboard.writeText(info.brew_command);
          vscode.window.showInformationMessage("Copied Homebrew upgrade command to clipboard.");
        }
      } else if (!silent) {
        vscode.window.showInformationMessage(
          `Streamline Studio v${info.current_version} is up to date (latest: v${info.latest_version}).`
        );
      }
    } catch (err) {
      if (!silent) {
        vscode.window.showWarningMessage(`Update check failed: ${String(err)}`);
      }
    }
  };

  context.subscriptions.push(
    vscode.commands.registerCommand("streamline.checkUpdates", () => runUpdateCheck(false))
  );

  // Silent background check once every 12 hours
  const lastCheck = Number(context.globalState.get(UPDATE_LAST_CHECK_KEY, 0));
  if (Date.now() - lastCheck > 12 * 60 * 60 * 1000) {
    setTimeout(() => {
      void runUpdateCheck(true);
    }, 4000);
  }
}

export function deactivate(): void {
  // cleaned up via context.subscriptions
}
