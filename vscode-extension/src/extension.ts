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
  BpaReport,
  CiGateReport,
  ConnectionProfile,
  DiffReport,
  E2eLineageGraph,
  ErGraph,
  LoadTestReport,
  LocalPbiInstance,
  MeasureEditApplyResult,
  MeasureEditPreview,
  MeasureEditSpec,
  MeasureLineageGraph,
  ModelDriftDiff,
  ModelDriftSnapshot,
  ObjectItem,
  QueryResultPayload,
  RefreshHistoryEntry,
  resolveStreamlineBinary,
  SavedSnippet,
  StreamlineRpcClient,
  TableProfileReport,
  VertiPaqReport,
  VpaxDiffReport,
} from "./rpcClient";
import {
  openAllQueriesPanel,
  openBpaPanel,
  openDaxBenchmarkPanel,
  openE2eLineagePanel,
  openLoadTestPanel,
  openMeasureAuthoringPanel,
  openMeasureLineagePanel,
  openOfflineVpaxPanel,
  openRefreshHistoryPanel,
  openVertiPaqPanel,
  openVpaxDiffPanel,
  showActivityPanel,
  showCiGatePanel,
  showDiffPanel,
  showDriftSnapshotsPanel,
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
    .slice(0, 22)
    .replace(/_+$/g, "");
  return cleaned || "query";
}

function isQueryLang(langId: string): boolean {
  return langId === "sql" || langId === "dax";
}

function createScratchSqlFile(hint: string, content: string, ext: "sql" | "dax" = "sql"): vscode.Uri {
  const dir = getScratchQueriesDir();
  const base = sanitizeFileHint(hint);

  let filePath = "";
  let written = false;
  for (let i = 0; i < 10; i++) {
    const rand = crypto.randomBytes(2).toString("hex");
    filePath = path.join(dir, `${base}_${rand}.${ext}`);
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

  const executeCapturedSql = async (
    targetDocUri: string,
    conn: ConnectionProfile,
    db: string,
    sql: string,
    planMode: "none" | "estimated" | "actual",
    isDax: boolean,
    allowAuthRetry: boolean
  ): Promise<void> => {
    const maxRows = vscode.workspace.getConfiguration("streamline").get<number>("maxRows", 5000);
    await vscode.window.withProgress(
      {
        location: vscode.ProgressLocation.Notification,
        title: `Streamline (${conn.name}${db ? ` · ${db}` : ""}): ${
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
            profile: conn,
            database: db || conn.database || null,
            sql,
            maxRows,
            estimatedPlan: planMode === "estimated",
            actualPlan: planMode === "actual",
          });
          await results.show(
            `${conn.name}${db ? ` · ${db}` : ""}`,
            payload,
            targetDocUri
          );
          if (planMode === "none") {
            recordHistory({
              timestamp: new Date().toISOString(),
              connectionName: conn.name,
              database: db || conn.database || "",
              sql: sql.trim(),
              executionMs: payload.execution_ms,
              rows: payload.result_sets?.[0]?.total_rows_read ?? 0,
            });
          }
        } catch (err) {
          const errMsg = err instanceof Error ? err.message : String(err);
          if (
            allowAuthRetry &&
            /sso token|sso session|aws sso login|token expired|expired token|expiredtoken|token has expired|has been expired|requestexpired|missing or expired|unauthorized|http 401|401 unauthorized|invalid_grant|invalid_token|interaction_required|login_required|aadsts|re-authenticate|sign-in was cancelled|sign in again|session expired|390114/i.test(
              errMsg
            )
          ) {
            const pick = await vscode.window.showErrorMessage(
              `Streamline Auth Error (${conn.name}): ${errMsg}`,
              `Sign In to ${conn.name} & Retry`
            );
            if (pick) {
              try {
                const msg = await vscode.window.withProgress(
                  {
                    location: vscode.ProgressLocation.Notification,
                    title: `Signing in to ${conn.name}...`,
                  },
                  () => rpc.call<string>("reauthenticate_connection", { profile: conn })
                );
                vscode.window.showInformationMessage(msg);
                const docStillOpen = vscode.workspace.textDocuments.some(
                  (d) => d.uri.toString() === targetDocUri && !d.isClosed
                );
                if (!docStillOpen) {
                  vscode.window.showInformationMessage(
                    `Signed in to ${conn.name}. Originating editor was closed, so the previous query was not auto-replayed.`
                  );
                  return;
                }
                await executeCapturedSql(targetDocUri, conn, db, sql, planMode, isDax, false);
              } catch (reErr) {
                vscode.window.showErrorMessage(
                  `Sign-in failed: ${reErr instanceof Error ? reErr.message : String(reErr)}`
                );
              }
            }
          } else {
            vscode.window.showErrorMessage(`Streamline SQL Error: ${errMsg}`);
          }
        }
      }
    );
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
    let sql = !sel.isEmpty ? editor.document.getText(sel) : editor.document.getText();
    if (!sql.trim()) return;

    const isDax = ctx.conn.engine === "power_bi" || editor.document.languageId === "dax";
    // Interactive @ParamName prompt for parameterized Paginated Report / SSRS DAX queries
    if (isDax && sql.includes("@")) {
      try {
        const paramNames = await rpc.call<string[]>("dax_extract_params", { query: sql });
        if (paramNames.length > 0) {
          const boundParams: { name: string; value: string; data_type: string }[] = [];
          for (const pname of paramNames) {
            const val = await vscode.window.showInputBox({
              prompt: `Value for DAX parameter @${pname} (prefix int:, dec:, bool:, date:, or raw: for typed literals)`,
              placeHolder: `e.g. APAC or int:50 or date:2026-07-01`,
              ignoreFocusOut: true,
            });
            if (val === undefined) return;
            const m = val.match(/^(string|str|integer|int|decimal|dec|float|boolean|bool|date|raw):(.*)$/i);
            boundParams.push({
              name: pname,
              data_type: m ? m[1].toLowerCase() : "string",
              value: m ? m[2] : val,
            });
          }
          sql = await rpc.call<string>("dax_bind_params", {
            query: sql,
            parameters: boundParams,
          });
        }
      } catch (err) {
        vscode.window.showErrorMessage(
          `DAX parameter binding failed: ${err instanceof Error ? err.message : String(err)}`
        );
        return;
      }
    }
    await executeCapturedSql(
      editor.document.uri.toString(),
      ctx.conn,
      ctx.db,
      sql,
      planMode,
      isDax,
      true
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
    dragAndDropController: explorer,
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

    vscode.commands.registerCommand("streamline.daxBulkConnectWorkspaces", async () => {
      const authPick = await vscode.window.showQuickPick(
        [
          { label: "Microsoft Entra ID — Browser SSO (MFA)", auth: "entra_sso" },
          { label: "Azure CLI (`az login`)", auth: "azure_cli" },
        ],
        { placeHolder: "Choose Microsoft authentication to discover your Power BI / Fabric workspaces" }
      );
      if (!authPick) return;

      const folderName = await vscode.window.showInputBox({
        prompt: "Optional Folder / Client Group for discovered workspaces (e.g. Contoso — press Enter for none)",
        placeHolder: "Contoso",
      });
      if (folderName === undefined) return;
      const grp = folderName.trim();

      let username = "";
      let tenantId = "";
      if (authPick.auth === "entra_sso") {
        const emailIn = await vscode.window.showInputBox({
          prompt: "Work Email / Login Hint (optional — press Enter to pick account in browser)",
          placeHolder: "you@company.com",
        });
        if (emailIn === undefined) return;
        username = emailIn.trim();
        const tenantIn = await vscode.window.showInputBox({
          prompt: "Entra Tenant ID (optional — press Enter for auto-detect)",
          placeHolder: "organizations",
        });
        if (tenantIn === undefined) return;
        tenantId = tenantIn.trim();
      }

      const probeProfile: Record<string, unknown> = {
        id: "",
        name: "Power BI Discovery",
        group: grp,
        engine: "power_bi",
        auth_mode: authPick.auth,
        host: "",
        port: 443,
        database: "",
        username,
        tenant_id: tenantId,
      };

      type WsInfo = {
        id: string;
        name: string;
        is_on_dedicated_capacity: boolean;
        tenant_id?: string;
        user_principal_name?: string;
      };
      let discovered: WsInfo[] = [];
      try {
        discovered = await vscode.window.withProgress(
          {
            location: vscode.ProgressLocation.Notification,
            title: "Signing in & discovering Power BI / Fabric workspaces...",
          },
          () => rpc.call<WsInfo[]>("dax_list_workspaces", { profile: probeProfile })
        );
      } catch (err) {
        vscode.window.showErrorMessage(
          `Workspace discovery failed: ${err instanceof Error ? err.message : String(err)}`
        );
        return;
      }

      if (discovered.length === 0) {
        vscode.window.showWarningMessage("Signed in, but no Power BI / Fabric workspaces were returned.");
        return;
      }

      const normalizePbiHost = (raw: string): string => {
        const stripped = raw.trim().replace(/^powerbi:\/\/api\.powerbi\.com\/v1\.0\/myorg\//i, "").replace(/\/+$/, "");
        try {
          return decodeURIComponent(stripped).trim().toLowerCase();
        } catch {
          return stripped.trim().toLowerCase();
        }
      };

      const existing = await rpc.call<ConnectionProfile[]>("get_connections").catch(() => []);
      const existingByKey = new Map<string, ConnectionProfile>();
      for (const c of existing) {
        if (c.engine !== "power_bi") continue;
        const nh = normalizePbiHost(c.host);
        if (nh) existingByKey.set(nh, c);
        const wid = String(c.warehouse || "").trim().toLowerCase();
        if (wid) existingByKey.set(wid, c);
      }

      const picks = await vscode.window.showQuickPick(
        discovered.map((w) => ({
          label: w.name,
          description: `${w.is_on_dedicated_capacity ? "Fabric / Premium (XMLA)" : "Power BI Pro (REST)"}${
            existingByKey.has(w.id.trim().toLowerCase()) || existingByKey.has(normalizePbiHost(w.name))
              ? " · already saved"
              : ""
          }`,
          picked: w.is_on_dedicated_capacity,
          ws: w,
        })),
        {
          canPickMany: true,
          placeHolder: `Found ${discovered.length} Power BI workspaces — tick all you want to connect (XMLA workspaces pre-selected)`,
        }
      );
      if (!picks || picks.length === 0) return;

      let savedCount = 0;
      try {
        await vscode.window.withProgress(
          {
            location: vscode.ProgressLocation.Notification,
            title: `Connecting ${picks.length} Power BI workspace(s)...`,
          },
          async () => {
            for (const p of picks) {
              const prev =
                existingByKey.get(p.ws.id.trim().toLowerCase()) ||
                existingByKey.get(normalizePbiHost(p.ws.name));
              const prof: Record<string, unknown> = {
                ...(prev || {}),
                id: prev ? prev.id : "",
                name: prev ? prev.name : p.ws.name,
                group: grp || prev?.group || "",
                engine: "power_bi",
                auth_mode: authPick.auth,
                host: p.ws.name,
                warehouse: p.ws.id || prev?.warehouse || "",
                port: 443,
                database: prev?.database || "",
                username: username || p.ws.user_principal_name || prev?.username || "",
                tenant_id: tenantId || p.ws.tenant_id || prev?.tenant_id || "",
                password: "",
                access_token: "",
                encrypt: true,
                trust_server_certificate: false,
              };
              await rpc.call("save_connection", { profile: prof });
              savedCount++;
            }
          }
        );
        vscode.window.showInformationMessage(
          grp
            ? `Connected ${savedCount} Power BI workspace(s) into folder "${grp}".`
            : `Connected ${savedCount} Power BI workspace(s).`
        );
      } catch (err) {
        vscode.window.showErrorMessage(
          `Bulk workspace import failed (${savedCount} saved): ${err instanceof Error ? err.message : String(err)}`
        );
      } finally {
        if (savedCount > 0) {
          explorer.refresh(true);
        }
      }
    }),

    vscode.commands.registerCommand("streamline.addConnection", async () => {
      const enginePick = await vscode.window.showQuickPick(
        [
          { label: "Power BI: Discover & Bulk-Connect All Workspaces (Entra SSO)", engine: "power_bi_bulk", auth: "entra_sso", port: 443 },
          { label: "Power BI / Fabric Semantic Model (Single Workspace · Entra SSO)", engine: "power_bi", auth: "entra_sso", port: 443 },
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
      if (enginePick.engine === "power_bi_bulk") {
        await vscode.commands.executeCommand("streamline.daxBulkConnectWorkspaces");
        return;
      }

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
            if (targetKind === "NOTEBOOK" || targetKind === "PIPELINE") {
              const doc = await vscode.workspace.openTextDocument({
                content: ddl,
                language: targetKind === "NOTEBOOK" ? "python" : "json",
              });
              await vscode.window.showTextDocument(doc, { preview: false });
            } else {
              const fileHint =
                targetKind === "CALC_GROUP" || node.conn.engine === "power_bi"
                  ? `${targetName}_dax`
                  : `${targetSchema ? `${targetSchema}_` : ""}${targetName}_ddl`;
              await openBoundSqlEditor(ddl, node.conn, node.db, fileHint);
            }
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
        text =
          node.obj.kind === "NOTEBOOK" || node.obj.kind === "PIPELINE"
            ? node.obj.name
            : quoteObject(node.conn, node.db, node.obj);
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
      const TIME_MODE_KEY = "streamline.timeDisplayMode";
      const timeMode = context.globalState.get<"local" | "utc">(TIME_MODE_KEY, "local");
      const historyFmt = (() => {
        try {
          return new Intl.DateTimeFormat(undefined, {
            year: "numeric",
            month: "short",
            day: "2-digit",
            hour: "2-digit",
            minute: "2-digit",
            second: "2-digit",
            timeZoneName: "short",
          });
        } catch {
          return null;
        }
      })();
      const parseHistoryUtc = (raw: string): Date | null => {
        const s = String(raw || "").trim();
        if (!s) return null;
        if (/^-?\d{10,13}$/.test(s)) {
          const num = Number(s);
          if (Number.isFinite(num)) {
            const d = new Date(Math.abs(num) < 1e11 ? num * 1000 : num);
            return Number.isNaN(d.getTime()) ? null : d;
          }
        }
        let norm = s
          .replace(/\s+UTC$/i, "Z")
          .replace(/^(\d{4}-\d{2}-\d{2})\s+(\d{2}:\d{2}(?::\d{2}(?:\.\d+)?)?)/, "$1T$2");
        if (
          /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}/.test(norm) &&
          !/(?:[zZ]|[+-]\d{2}(?::?\d{2})?)$/.test(norm)
        ) {
          norm += "Z";
        }
        const d = new Date(norm);
        return Number.isNaN(d.getTime()) ? null : d;
      };
      const fmtHistoryTime = (raw: string) => {
        const d = parseHistoryUtc(raw);
        if (!d) return raw;
        if (timeMode === "utc") {
          return `${d.toISOString().slice(0, 19).replace("T", " ")} UTC`;
        }
        return historyFmt ? historyFmt.format(d) : d.toLocaleString();
      };
      const picked = await vscode.window.showQuickPick(
        list.map((h) => ({
          label: h.sql.replace(/\s+/g, " ").slice(0, 90),
          description: `${h.connectionName}${h.database ? ` · ${h.database}` : ""} · ${h.rows} rows · ${(
            h.executionMs / 1000
          ).toFixed(2)}s`,
          detail: fmtHistoryTime(h.timestamp),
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
            openAllQueriesPanel(
              events,
              db || conn!.database,
              (dax) => {
                void openBoundSqlEditor(dax, conn, db || conn!.database, "traced_query");
              },
              context.globalState.get<"local" | "utc">("streamline.timeDisplayMode", "local"),
              (mode) => {
                void context.globalState.update("streamline.timeDisplayMode", mode);
              }
            );
          } catch (err) {
            vscode.window.showErrorMessage(
              `All Queries Trace failed: ${err instanceof Error ? err.message : String(err)}`
            );
          } finally {
            cancelSub.dispose();
          }
        }
      );
    }),

    vscode.commands.registerCommand("streamline.daxDiffVpax", async () => {
      const beforeUris = await vscode.window.showOpenDialog({
        canSelectMany: false,
        title: "Select Baseline .vpax Archive (Before)",
        filters: { "VertiPaq Archive": ["vpax"] },
      });
      if (!beforeUris || beforeUris.length === 0) return;
      const afterUris = await vscode.window.showOpenDialog({
        canSelectMany: false,
        title: "Select Comparison .vpax Archive (After)",
        filters: { "VertiPaq Archive": ["vpax"] },
      });
      if (!afterUris || afterUris.length === 0) return;
      await vscode.window.withProgress(
        {
          location: vscode.ProgressLocation.Notification,
          title: `Comparing ${path.basename(beforeUris[0].fsPath)} vs ${path.basename(afterUris[0].fsPath)}...`,
        },
        async () => {
          try {
            const diff = await rpc.call<VpaxDiffReport>("dax_diff_vpax", {
              beforePath: beforeUris[0].fsPath,
              afterPath: afterUris[0].fsPath,
            });
            openVpaxDiffPanel(diff, rpc);
          } catch (err) {
            vscode.window.showErrorMessage(
              `VPAX Diff failed: ${err instanceof Error ? err.message : String(err)}`
            );
          }
        }
      );
    }),

    vscode.commands.registerCommand("streamline.daxBpa", async (node?: ExplorerNode) => {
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
      const modePick = await vscode.window.showQuickPick(
        [
          ...(conn && conn.engine === "power_bi"
            ? [{ label: `Live Model (${db || conn.database || conn.name})`, mode: "live" as const }]
            : []),
          { label: "Offline PBIP / .SemanticModel TMDL Folder...", mode: "tmdl" as const },
          { label: "Offline .vpax Archive...", mode: "vpax" as const },
        ],
        { placeHolder: "Select Best Practice Analyzer (36 Rules) source" }
      );
      if (!modePick) return;
      let targetParams: Record<string, unknown>;
      let label = "";
      if (modePick.mode === "tmdl") {
        const uris = await vscode.window.showOpenDialog({
          canSelectFiles: false,
          canSelectFolders: true,
          canSelectMany: false,
          title: "Select .SemanticModel or PBIP folder",
        });
        if (!uris || uris.length === 0) return;
        targetParams = { tmdlPath: uris[0].fsPath };
        label = path.basename(uris[0].fsPath);
      } else if (modePick.mode === "vpax") {
        const uris = await vscode.window.showOpenDialog({
          canSelectMany: false,
          filters: { "VertiPaq Archive": ["vpax"] },
        });
        if (!uris || uris.length === 0) return;
        targetParams = { vpaxPath: uris[0].fsPath };
        label = path.basename(uris[0].fsPath);
      } else {
        targetParams = {
          profile: conn,
          database: db || conn!.database,
        };
        label = db || conn!.database || conn!.name;
      }
      await vscode.window.withProgress(
        {
          location: vscode.ProgressLocation.Notification,
          title: `Running Best Practice Analyzer (36 rules) on ${label}...`,
        },
        async () => {
          try {
            const rep = await rpc.call<BpaReport>("dax_bpa", targetParams);
            openBpaPanel(rep, rpc);
          } catch (err) {
            vscode.window.showErrorMessage(
              `Best Practice Analyzer failed: ${err instanceof Error ? err.message : String(err)}`
            );
          }
        }
      );
    }),

    vscode.commands.registerCommand("streamline.daxBpaTmdl", async (uri?: vscode.Uri) => {
      let targetPath = uri?.fsPath;
      if (!targetPath) {
        const uris = await vscode.window.showOpenDialog({
          canSelectFiles: true,
          canSelectFolders: true,
          canSelectMany: false,
          title: "Select .SemanticModel folder, .pbip, or .tmdl file",
        });
        if (!uris || uris.length === 0) return;
        targetPath = uris[0].fsPath;
      }
      await vscode.window.withProgress(
        {
          location: vscode.ProgressLocation.Notification,
          title: `Running TMDL Best Practice Analyzer on ${path.basename(targetPath)}...`,
        },
        async () => {
          try {
            const rep = await rpc.call<BpaReport>("dax_bpa", { tmdlPath: targetPath });
            openBpaPanel(rep, rpc);
          } catch (err) {
            vscode.window.showErrorMessage(
              `TMDL Best Practice Analyzer failed: ${err instanceof Error ? err.message : String(err)}`
            );
          }
        }
      );
    }),

    vscode.commands.registerCommand("streamline.daxLoadTest", async (node?: ExplorerNode) => {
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
      const editor = vscode.window.activeTextEditor;
      const isDaxEditor = Boolean(editor && editor.document.languageId === "dax");
      const rawEditorQuery = isDaxEditor && editor
        ? (editor.selection.isEmpty
            ? editor.document.getText()
            : editor.document.getText(editor.selection)
          ).trim()
        : "";
      const query = rawEditorQuery || 'EVALUATE\nROW("Ping", 1)';
      const queryName =
        isDaxEditor && editor && rawEditorQuery
          ? path.basename(editor.document.fileName || "Query.dax")
          : "Ping.dax";
      const usersStr = await vscode.window.showInputBox({
        prompt: "Virtual concurrent users (1..32)",
        value: "4",
      });
      if (!usersStr) return;
      const itersStr = await vscode.window.showInputBox({
        prompt: "Iterations per user (1..50)",
        value: "5",
      });
      if (!itersStr) return;
      const virtual_users = Math.max(1, Math.min(32, parseInt(usersStr, 10) || 4));
      const iterations_per_user = Math.max(1, Math.min(50, parseInt(itersStr, 10) || 5));

      await vscode.window.withProgress(
        {
          location: vscode.ProgressLocation.Notification,
          cancellable: true,
          title: `Running Concurrent Load Test (${virtual_users} users × ${iterations_per_user} iters)...`,
        },
        async (_progress, token) => {
          const cancelSub = token.onCancellationRequested(() => {
            void rpc.call<boolean>("dax_load_test_stop", {}).catch(() => {});
          });
          try {
            const rep = await rpc.call<LoadTestReport>("dax_load_test", {
              profile: conn,
              database: db || conn!.database,
              config: {
                virtual_users,
                iterations_per_user,
                max_duration_secs: 60,
                ramp_up_ms: 100,
                clear_cache_before: false,
                max_rows: 500,
                queries: [{ name: queryName, query }],
              },
            });
            openLoadTestPanel(rep);
          } catch (err) {
            vscode.window.showErrorMessage(
              `Load Test failed: ${err instanceof Error ? err.message : String(err)}`
            );
          } finally {
            cancelSub.dispose();
          }
        }
      );
    }),

    vscode.commands.registerCommand("streamline.daxMeasureLineage", async (node?: ExplorerNode) => {
      let conn: ConnectionProfile | null = null;
      let db = "";
      let initialFocus = "";
      if (node && (node.kind === "connection" || node.kind === "database")) {
        conn = node.conn;
        db = node.kind === "database" ? node.db : node.conn.database;
      } else if (node && (node.kind === "object" || node.kind === "column")) {
        conn = node.conn;
        db = node.db;
        initialFocus =
          node.kind === "column"
            ? node.col.name.replace(/^\[/, "").replace(/\]$/, "")
            : node.obj.name;
      } else {
        const ctx = getContextForEditor();
        conn = ctx.conn;
        db = ctx.db;
      }
      if (!conn || conn.engine !== "power_bi") {
        vscode.window.showWarningMessage("Select a Power BI / Fabric Semantic Model connection first.");
        return;
      }
      const focus = initialFocus
        ? initialFocus
        : await vscode.window.showInputBox({
            prompt: "Focus measure name (leave blank for full model measure graph)",
            placeHolder: "e.g. Gross Margin %",
          });
      if (focus === undefined) return;
      const targetMeasure = focus.trim() || null;
      await vscode.window.withProgress(
        {
          location: vscode.ProgressLocation.Notification,
          title: targetMeasure
            ? `Building Measure Lineage for [${targetMeasure}]...`
            : `Building Measure Lineage for ${db || conn.database || conn.name}...`,
        },
        async () => {
          try {
            const graph = await rpc.call<MeasureLineageGraph>("dax_measure_lineage", {
              profile: conn,
              database: db || conn!.database,
              measure: targetMeasure,
            });
            openMeasureLineagePanel(graph);
          } catch (err) {
            vscode.window.showErrorMessage(
              `Measure Lineage failed: ${err instanceof Error ? err.message : String(err)}`
            );
          }
        }
      );
    }),

    vscode.commands.registerCommand("streamline.daxRefreshHistory", async (node?: ExplorerNode) => {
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
        {
          location: vscode.ProgressLocation.Notification,
          title: `Loading Refresh History for ${db || conn.database || conn.name}...`,
        },
        async () => {
          try {
            const items = await rpc.call<RefreshHistoryEntry[]>("dax_refresh_history", {
              profile: conn,
              database: db || conn!.database,
              top: 20,
            });
            openRefreshHistoryPanel(
              db || conn!.database || conn!.name,
              items,
              context.globalState.get<"local" | "utc">("streamline.timeDisplayMode", "local"),
              (mode) => {
                void context.globalState.update("streamline.timeDisplayMode", mode);
              }
            );
          } catch (err) {
            vscode.window.showErrorMessage(
              `Refresh History failed: ${err instanceof Error ? err.message : String(err)}`
            );
          }
        }
      );
    }),

    vscode.commands.registerCommand("streamline.daxE2eLineage", async (arg?: ExplorerNode | vscode.Uri) => {
      let tmdlPath: string | null = null;
      let reportPath: string | null = null;
      let pbiConn: ConnectionProfile | null = null;
      let pbiDb = "";
      let pbiSources: { profile: ConnectionProfile; database: string }[] = [];
      let sqlSources: { profile: ConnectionProfile; database: string }[] = [];
      let initialFocus = "";

      if (arg && "fsPath" in arg && typeof arg.fsPath === "string") {
        if (/\.report$/i.test(arg.fsPath)) {
          reportPath = arg.fsPath;
          tmdlPath = path.dirname(arg.fsPath);
        } else {
          tmdlPath = arg.fsPath;
        }
      } else if (arg && "kind" in arg && arg.kind === "connGroup") {
        // Right-clicking a folder (e.g. "Contoso") pre-selects ALL Power BI workspaces inside it!
        const grpPbi = arg.conns.filter((c) => c.engine === "power_bi");
        if (grpPbi.length > 0) {
          pbiSources = grpPbi.map((c) => ({ profile: c, database: "__ALL__" }));
        }
        const grpSql = arg.conns.filter((c) => c.engine !== "power_bi");
        if (grpSql.length === 1 && grpSql[0].database) {
          sqlSources.push({ profile: grpSql[0], database: grpSql[0].database });
        }
      } else if (arg && "conn" in arg) {
        if (arg.conn.engine === "power_bi") {
          pbiConn = arg.conn;
          pbiDb = "db" in arg ? arg.db : arg.conn.database;
          if (arg.kind === "object") {
            initialFocus = arg.obj.name;
          } else if (arg.kind === "column") {
            initialFocus = arg.col.name.replace(/^\[/, "").replace(/\]$/, "");
          }
        } else {
          sqlSources.push({
            profile: arg.conn,
            database: "db" in arg ? arg.db : arg.conn.database,
          });
          if (arg.kind === "object") {
            initialFocus =
              arg.obj.kind === "NOTEBOOK" || arg.obj.kind === "PIPELINE"
                ? arg.obj.name
                : arg.obj.schema
                ? `${arg.obj.schema}.${arg.obj.name}`
                : arg.obj.name;
          }
        }
      }

      const allSavedConns = await rpc.call<ConnectionProfile[]>("get_connections").catch(() => []);
      const allPbiConns = allSavedConns.filter((c) => c.engine === "power_bi");

      if (!tmdlPath && !pbiConn && pbiSources.length === 0) {
        const folderMap = new Map<string, ConnectionProfile[]>();
        for (const c of allPbiConns) {
          const g = (c.group || "").trim();
          if (!g) continue;
          const list = folderMap.get(g) ?? [];
          list.push(c);
          folderMap.set(g, list);
        }
        const multiFolders = Array.from(folderMap.entries())
          .filter(([, list]) => list.length >= 2)
          .sort((a, b) => a[0].localeCompare(b[0]));

        type PbiModePick = {
          label: string;
          description: string;
          mode: "all_ws" | "group_ws" | "pick_multi_ws" | "live" | "tmdl" | "sql_only";
          conn?: ConnectionProfile | null;
          groupConns?: ConnectionProfile[];
        };

        const pbiQuickItems: PbiModePick[] = [];
        if (allPbiConns.length > 1) {
          pbiQuickItems.push({
            label: `★ All Power BI Workspaces (${allPbiConns.length})`,
            description: "Trace across every semantic model in all saved Power BI workspaces",
            mode: "all_ws",
            groupConns: allPbiConns,
          });
        }
        for (const [grp, list] of multiFolders) {
          pbiQuickItems.push({
            label: `★ All in Folder: ${grp} (${list.length} Workspaces)`,
            description: "Trace across every semantic model in this folder's Power BI workspaces",
            mode: "group_ws",
            groupConns: list,
          });
        }
        if (allPbiConns.length > 1) {
          pbiQuickItems.push({
            label: "☑ Pick Multiple Power BI Workspaces...",
            description: "Tick a custom subset of Power BI workspaces to trace together",
            mode: "pick_multi_ws",
          });
        }
        for (const c of allPbiConns) {
          pbiQuickItems.push({
            label: `Live Power BI: ${c.name}${c.database ? ` (${c.database})` : ""}`,
            description: "Choose a single model or ★ All Models in this workspace",
            mode: "live",
            conn: c,
          });
        }
        pbiQuickItems.push({
          label: "Offline PBIP / .SemanticModel Folder (auto-discovers .Report)",
          description: "Trace local TMDL + PBIR report files",
          mode: "tmdl",
        });
        if (sqlSources.length > 0) {
          pbiQuickItems.push({
            label: "(None — SQL Workspaces Only)",
            description: "Skip Power BI and trace SQL views/tables only",
            mode: "sql_only",
          });
        }

        const modePick = await vscode.window.showQuickPick(pbiQuickItems, {
          placeHolder: "Select Power BI Workspace(s), Folder, or PBIP folder for End-to-End Lineage",
        });
        if (!modePick) return;

        if (modePick.mode === "tmdl") {
          const uris = await vscode.window.showOpenDialog({
            canSelectFiles: true,
            canSelectFolders: true,
            canSelectMany: false,
            title: "Select PBIP folder, .pbip file, or .SemanticModel folder",
          });
          if (!uris || uris.length === 0) return;
          tmdlPath = uris[0].fsPath;
        } else if ((modePick.mode === "all_ws" || modePick.mode === "group_ws") && modePick.groupConns) {
          pbiSources = modePick.groupConns.slice(0, 24).map((c) => ({ profile: c, database: "__ALL__" }));
        } else if (modePick.mode === "pick_multi_ws") {
          const wsPicks = await vscode.window.showQuickPick(
            allPbiConns.map((c) => ({
              label: c.name,
              description: c.group ? `Folder: ${c.group}` : c.host || "",
              conn: c,
            })),
            {
              canPickMany: true,
              placeHolder: "Tick 2 or more Power BI Workspaces to trace together (all models in each)",
            }
          );
          if (!wsPicks || wsPicks.length === 0) return;
          pbiSources = wsPicks.slice(0, 24).map((p) => ({ profile: p.conn, database: "__ALL__" }));
        } else if (modePick.mode === "live" && modePick.conn) {
          pbiConn = modePick.conn;
          const dbs = await rpc
            .call<string[]>("list_databases", { profile: modePick.conn })
            .catch(() => (modePick.conn!.database ? [modePick.conn!.database] : []));
          if (dbs.length > 1) {
            const dbPick = await vscode.window.showQuickPick(
              [
                {
                  label: `★ All Models (${dbs.length})`,
                  description: "Trace across every semantic model in this workspace",
                  db: "__ALL__",
                },
                ...dbs.map((d) => ({ label: d, description: "", db: d })),
              ],
              { placeHolder: `Pick Semantic Model in ${modePick.conn.name} (or ★ All Models)` }
            );
            if (!dbPick) return;
            pbiDb = dbPick.db;
          } else {
            pbiDb = dbs[0] || modePick.conn.database || "";
          }
        }
      } else if (pbiConn && !pbiDb) {
        const dbs = await rpc
          .call<string[]>("list_databases", { profile: pbiConn })
          .catch(() => []);
        if (dbs.length > 1) {
          const dbPick = await vscode.window.showQuickPick(
            [
              {
                label: `★ All Models (${dbs.length})`,
                description: "Trace across every semantic model in this workspace",
                db: "__ALL__",
              },
              ...dbs.map((d) => ({ label: d, description: "", db: d })),
            ],
            { placeHolder: `Pick Semantic Model in ${pbiConn.name} (or ★ All Models)` }
          );
          if (!dbPick) return;
          pbiDb = dbPick.db;
        } else if (dbs.length === 1) {
          pbiDb = dbs[0];
        }
      }

      const allConns = await rpc.call<ConnectionProfile[]>("get_connections").catch(() => []);
      const sqlConns = allConns.filter((c) => c.engine !== "power_bi");
      if (sqlConns.length > 0) {
        const existingLabel = sqlSources
          .map((s) => s.database || s.profile.name)
          .filter(Boolean)
          .join(", ");
        const sqlPicks = await vscode.window.showQuickPick(
          sqlConns.map((c) => ({
            label: `[${c.engine.toUpperCase()}] ${c.name}`,
            description: c.database || c.host || "",
            conn: c,
          })),
          {
            canPickMany: true,
            placeHolder:
              sqlSources.length > 0
                ? `Optional: tick extra SQL Workspaces / Lakehouses to chain with ${existingLabel} (e.g. Bronze / Gold), or press Enter to continue`
                : "Optional: tick 1 or more upstream SQL Workspaces / Lakehouses (e.g. Bronze + Silver + Gold) or press Enter to skip",
          }
        );
        if (sqlPicks === undefined) return;
        const seenSql = new Set(
          sqlSources.map((s) => `${s.profile.id}::${(s.database || "").toLowerCase()}`)
        );
        for (const p of sqlPicks.slice(0, 16)) {
          const dbs = await rpc
            .call<string[]>("list_databases", { profile: p.conn })
            .catch(() => (p.conn.database ? [p.conn.database] : []));
          const chosenDbs: string[] = [];
          if (dbs.length > 1) {
            const dbPicks = await vscode.window.showQuickPick(
              dbs.map((d) => ({
                label: d,
                description: seenSql.has(`${p.conn.id}::${d.toLowerCase()}`)
                  ? "(already included)"
                  : "",
                picked:
                  sqlSources.length === 0 && d === p.conn.database,
              })),
              {
                canPickMany: true,
                placeHolder: `Pick Lakehouse(s) / Database(s) inside ${p.conn.name} (in upstream → downstream order)`,
              }
            );
            if (dbPicks === undefined) return;
            for (const dp of dbPicks) {
              chosenDbs.push(dp.label);
            }
          } else {
            chosenDbs.push(dbs[0] || p.conn.database || "");
          }
          for (const dbName of chosenDbs) {
            const k = `${p.conn.id}::${dbName.toLowerCase()}`;
            if (seenSql.has(k) || sqlSources.length >= 16) continue;
            seenSql.add(k);
            const entry = { profile: p.conn, database: dbName };
            // Place obvious upstream layers (Bronze/Raw/Landing) ahead of Silver/Gold automatically
            if (/\b(bronze|raw|landing|staging|stg)\b/i.test(dbName) && sqlSources.length > 0) {
              sqlSources.unshift(entry);
            } else {
              sqlSources.push(entry);
            }
          }
        }
      }

      const layerPicks = await vscode.window.showQuickPick(
        [
          {
            label: "Auto-Attach Referenced SQL Sources",
            description: "Automatically resolve & attach saved SQL connections referenced by Semantic Model partitions",
            id: "auto_attach_sql",
          },
          {
            label: "Live Power BI / Fabric Service Reports",
            description: "Discover live reports bound to traced models (PBIR getDefinition + .pbix fallback)",
            id: "live_reports",
          },
          {
            label: "Upstream Notebooks, Pipelines, Tasks & Procs (All 13 Engines)",
            description: "Collect Fabric/Databricks/Snowflake/Glue/SQL/Postgres/ClickHouse/DuckDB upstream code & sources",
            id: "upstream_code",
          },
          {
            label: "Attach Local Git Repo Folder (.ipynb, .py, .sql / dbt)",
            description: "Scan local PySpark/DLT notebooks & dbt SQL files for upstream sources",
            id: "repo",
          },
          {
            label: "Attach Local .Report Folder or .pbix File",
            description: "Parse local PBIP/PBIR report pages, visibility, coordinates & exact chart bindings",
            id: "report",
          },
          {
            label: "Force Refresh Cache",
            description: "Bypass 10-minute in-memory report & upstream cache",
            id: "refresh_cache",
          },
        ],
        {
          canPickMany: true,
          placeHolder: "Optional v0.9/v1.0 layers (tick any or press Enter to continue)",
        }
      );
      if (layerPicks === undefined) return;
      const pickedLayerIds = new Set(layerPicks.map((p) => p.id));
      const autoAttachSql = pickedLayerIds.has("auto_attach_sql");
      const includeLiveReports = pickedLayerIds.has("live_reports");
      const includeUpstreamCode = pickedLayerIds.has("upstream_code");
      const forceRefreshCache = pickedLayerIds.has("refresh_cache");
      let repoPath: string | null = null;
      if (pickedLayerIds.has("repo")) {
        const repoUris = await vscode.window.showOpenDialog({
          canSelectFiles: false,
          canSelectFolders: true,
          canSelectMany: false,
          title: "Select Local Repo Folder (.ipynb, .py, .sql / dbt)",
        });
        if (repoUris && repoUris.length > 0) repoPath = repoUris[0].fsPath;
      }
      if (pickedLayerIds.has("report") && !reportPath) {
        const repUris = await vscode.window.showOpenDialog({
          canSelectFiles: true,
          canSelectFolders: true,
          canSelectMany: false,
          filters: { "Power BI Reports": ["pbix", "pbip", "json"] },
          title: "Select .Report folder or .pbix file",
        });
        if (repUris && repUris.length > 0) reportPath = repUris[0].fsPath;
      }

      const focus = initialFocus
        ? initialFocus
        : await vscode.window.showInputBox({
            prompt: "Optional focus node (source, notebook, SQL table/view, model table, measure, or visual/page) — leave blank for full stack",
            placeHolder: "e.g. dbo.vw_sales_summary or Gross Margin %",
          });
      if (focus === undefined) return;

      const runAndShowE2eTrace = async (overrideForceRefresh: boolean): Promise<void> => {
        await vscode.window.withProgress(
          {
            location: vscode.ProgressLocation.Notification,
            title: focus.trim()
              ? `Tracing End-to-End Lineage for ${focus.trim()}...`
              : "Tracing End-to-End Cross-Stack Lineage...",
            cancellable: true,
          },
          async (_progress, cancelToken) => {
            try {
              const rpcPromise = rpc.call<E2eLineageGraph>("dax_e2e_lineage", {
                profile: tmdlPath || pbiSources.length > 0 ? null : pbiConn,
                database: tmdlPath || pbiSources.length > 0 ? null : pbiDb || pbiConn?.database || null,
                pbiSources: tmdlPath || pbiSources.length === 0 ? null : pbiSources,
                tmdlPath,
                reportPath,
                sqlSources,
                sqlMaxObjects: 80,
                focusNode: focus.trim() || null,
                includeLiveReports,
                includeUpstreamCode,
                forceRefreshCache: overrideForceRefresh || forceRefreshCache,
                autoAttachSql,
                repoPath,
              });
              const graph = await new Promise<E2eLineageGraph | null>((resolve, reject) => {
                const sub = cancelToken.onCancellationRequested(() => {
                  sub.dispose();
                  rpc.call("dax_e2e_lineage_stop", {}).catch(() => {});
                  resolve(null);
                });
                rpcPromise.then(
                  (g) => {
                    sub.dispose();
                    resolve(g);
                  },
                  (err) => {
                    sub.dispose();
                    reject(err);
                  }
                );
              });
              if (!graph || cancelToken.isCancellationRequested) {
                vscode.window.showInformationMessage("End-to-End Lineage trace cancelled.");
                return;
              }
              const resolveE2eMeasureTarget = (node: E2eLineageGraph["nodes"][number]) => {
                const rawName = node.label.replace(/^\[/, "").replace(/\]$/, "");
                const parts = (node.subtitle || "").split(" · ").map((s) => s.trim()).filter(Boolean);
                let targetModel = pbiDb && pbiDb !== "__ALL__" ? pbiDb : graph.model_name;
                let tableName = "";
                if (parts.length >= 2) {
                  targetModel = parts[0];
                  tableName = parts[1];
                } else if (parts.length === 1) {
                  tableName = parts[0];
                }
                const suffix = `:${rawName}`;
                if (
                  parts.length < 2 &&
                  node.id.startsWith("measure:") &&
                  node.id.endsWith(suffix) &&
                  node.id.length > "measure:".length + suffix.length
                ) {
                  targetModel = node.id.slice("measure:".length, node.id.length - suffix.length);
                }
                let targetPbiConn: ConnectionProfile | null = pbiConn;
                if (targetModel.includes(" / ")) {
                  const slashIdx = targetModel.indexOf(" / ");
                  const wsName = targetModel.slice(0, slashIdx).trim();
                  const realModel = targetModel.slice(slashIdx + 3).trim();
                  const foundWs =
                    pbiSources.find((s) => s.profile.name.toLowerCase() === wsName.toLowerCase())?.profile ||
                    allPbiConns.find((c) => c.name.toLowerCase() === wsName.toLowerCase()) ||
                    null;
                  if (foundWs) targetPbiConn = foundWs;
                  if (realModel) targetModel = realModel;
                }
                if (!targetPbiConn) {
                  targetPbiConn = pbiSources[0]?.profile || allPbiConns[0] || null;
                }
                return { rawName, tableName: tableName || "Measures", targetModel, targetPbiConn };
              };

              const autoAttachedCount = graph.auto_attached_sql_sources?.length ?? 0;
              openE2eLineagePanel(graph, {
                hasSqlSources: sqlSources.length > 0 || autoAttachedCount > 0,
                attachedSqlDbs:
                  autoAttachedCount > 0
                    ? []
                    : sqlSources
                        .map((s) => (s.database || s.profile.database || s.profile.name || "").trim().toLowerCase())
                        .filter(Boolean),
                hasPbiConnection: !!(pbiConn || pbiSources.length > 0 || allPbiConns.length > 0),
                onReauthAndRetry: async (connId, connName) => {
                  const savedConns = await rpc.call<ConnectionProfile[]>("get_connections").catch(() => []);
                  const targetConn =
                    savedConns.find((c) => c.id === connId) ??
                    savedConns.find((c) => c.name === connName) ??
                    null;
                  if (!targetConn) {
                    vscode.window.showWarningMessage(`Could not find saved connection '${connName || connId}'.`);
                    return;
                  }
                  try {
                    const msg = await vscode.window.withProgress(
                      {
                        location: vscode.ProgressLocation.Notification,
                        title: `Signing in to ${targetConn.name}...`,
                      },
                      () => rpc.call<string>("reauthenticate_connection", { profile: targetConn })
                    );
                    vscode.window.showInformationMessage(msg);
                    await runAndShowE2eTrace(true);
                  } catch (reErr) {
                    vscode.window.showErrorMessage(`Sign-in failed: ${String(reErr)}`);
                  }
                },
                onExportHtmlPack: async () => {
                  const saveUri = await vscode.window.showSaveDialog({
                    defaultUri: vscode.Uri.file(
                      path.join(
                        os.homedir(),
                        `${(graph.title || "streamline-lineage").replace(/[^a-zA-Z0-9._-]+/g, "_")}.html`
                      )
                    ),
                    filters: { "Offline Interactive HTML": ["html"] },
                    title: "Save Offline Interactive Lineage & Audit HTML Pack",
                  });
                  if (!saveUri) return;
                  const res = await rpc.call<{ bytes: number }>("dax_export_e2e_html_pack", {
                    graph,
                    outputPath: saveUri.fsPath,
                  });
                  vscode.window.showInformationMessage(
                    `Exported Offline HTML Lineage Pack (${(res.bytes / 1024).toFixed(1)} KB) -> ${saveUri.fsPath}`
                  );
                },
                onEditMeasure: async (node) => {
                  const { rawName, tableName, targetModel, targetPbiConn } = resolveE2eMeasureTarget(node);
                  const { spec: hydrated, measures: existingMeasures } = await hydrateMeasureEditSpec(rpc, {
                    tmdlPath,
                    profile: tmdlPath ? null : targetPbiConn,
                    database: tmdlPath ? null : targetModel || targetPbiConn?.database || null,
                    tableName,
                    measureName: rawName,
                    fallbackExpression: node.detail_code || "",
                    fallbackDescription: node.description || "",
                  });
                  openMeasureAuthoringPanel({
                    targetLabel: tmdlPath ? tmdlPath : `${targetPbiConn?.name || "Power BI"} / ${targetModel}`,
                    mode: tmdlPath ? "tmdl" : "xmla",
                    initialSpec: hydrated,
                    existingMeasures,
                    onFormatDax: async (expr) =>
                      rpc.call<string>("dax_format", { query: expr }),
                    onPreview: async (spec) =>
                      rpc.call<MeasureEditPreview>("dax_preview_measure_edit", {
                        profile: tmdlPath ? null : targetPbiConn,
                        database: tmdlPath ? null : targetModel || targetPbiConn?.database || null,
                        tmdlPath,
                        spec,
                      }),
                    onApply: async (spec) =>
                      rpc.call<MeasureEditApplyResult>("dax_apply_measure_edit", {
                        profile: tmdlPath ? null : targetPbiConn,
                        database: tmdlPath ? null : targetModel || targetPbiConn?.database || null,
                        tmdlPath,
                        spec,
                      }),
                  });
                },
                onOpenOrRun: async (node, autoRun) => {
                  if (node.stage === "dax_measure") {
                    const { rawName, tableName, targetModel, targetPbiConn } = resolveE2eMeasureTarget(node);
                    const expr = (node.detail_code || "").trim();
                    const safeMeasure = rawName.replace(/\]/g, "]]");
                    const safeLabel = rawName.replace(/"/g, '""');
                    const safeTable = (tableName || "Measures").replace(/'/g, "''");
                    const daxQuery = expr
                      ? `DEFINE\n    MEASURE '${safeTable}'[${safeMeasure}] =\n        ${expr.replace(/\n/g, "\n        ")}\n\nEVALUATE\n    ROW("${safeLabel}", [${safeMeasure}])\n`
                      : `EVALUATE\n    ROW("${safeLabel}", [${safeMeasure}])\n`;
                    if (targetPbiConn) {
                      await openBoundSqlEditor(
                        daxQuery,
                        targetPbiConn,
                        targetModel || targetPbiConn.database || "",
                        rawName.replace(/[^a-zA-Z0-9._-]/g, "_")
                      );
                      if (autoRun) {
                        await runActiveEditorSql("none");
                      }
                    } else {
                      const doc = await vscode.workspace.openTextDocument({
                        language: "dax",
                        content: daxQuery,
                      });
                      await vscode.window.showTextDocument(doc, vscode.ViewColumn.One);
                    }
                    return;
                  }

                  if (node.stage === "sql_view" || node.stage === "sql_table") {
                    const subAfterDot = (node.subtitle || "").includes(" · ")
                      ? node.subtitle.split(" · ").slice(1).join(" · ").trim()
                      : "";
                    const cleanedSub = subAfterDot.replace(/\s*\(Cross-Workspace\)\s*$/i, "").trim();
                    const subParts = cleanedSub.split(".");
                    const dbHint = subParts[0]?.trim() || "";
                    const schemaHint = (subParts[1] || "").replace(/\s*\(Cross-Workspace\)\s*$/i, "").trim();
                    const matchedSrc = dbHint
                      ? sqlSources.find(
                          (s) =>
                            (s.database || s.profile.database || s.profile.name || "").toLowerCase() ===
                            dbHint.toLowerCase()
                        )
                      : sqlSources[0];
                    let targetConn: ConnectionProfile | null = matchedSrc?.profile ?? null;
                    if (!targetConn && (autoAttachedCount > 0 || sqlSources.length === 0)) {
                      const savedConns = await rpc.call<ConnectionProfile[]>("get_connections").catch(() => []);
                      const nonPbi = savedConns.filter((c) => c.engine !== "power_bi");
                      const engHint = (node.engine || "").toLowerCase();
                      targetConn =
                        nonPbi.find(
                          (c) =>
                            dbHint &&
                            (c.database || "").toLowerCase() === dbHint.toLowerCase() &&
                            (!engHint || c.engine.toLowerCase() === engHint)
                        ) ??
                        nonPbi.find(
                          (c) => dbHint && (c.database || "").toLowerCase() === dbHint.toLowerCase()
                        ) ??
                        nonPbi.find((c) => engHint && c.engine.toLowerCase() === engHint) ??
                        null;
                    }
                    const targetDb = matchedSrc?.database || dbHint || targetConn?.database || "";
                    const cleanName = node.label.trim();
                    const canAutoRunSql = !!targetConn && targetConn.engine !== "power_bi";
                    const sqlText = autoRun
                      ? targetConn && (targetConn.engine === "sql_server" || targetConn.engine === "fabric")
                        ? `SELECT TOP 100 *\nFROM ${schemaHint ? `[${schemaHint}].[${cleanName}]` : `[${cleanName}]`};\n`
                        : `SELECT *\nFROM ${schemaHint ? `${schemaHint}.${cleanName}` : cleanName}\nLIMIT 100;\n`
                      : node.detail_code || `SELECT *\nFROM ${schemaHint ? `${schemaHint}.${cleanName}` : cleanName}\nLIMIT 100;\n`;
                    await openBoundSqlEditor(
                      sqlText,
                      targetConn,
                      targetDb,
                      cleanName.replace(/[^a-zA-Z0-9._-]/g, "_")
                    );
                    if (autoRun && canAutoRunSql) {
                      await runActiveEditorSql("none");
                    }
                    return;
                  }

                  const doc = await vscode.workspace.openTextDocument({
                    language: "sql",
                    content: node.detail_code || "",
                  });
                  await vscode.window.showTextDocument(doc, vscode.ViewColumn.One);
                },
              });
            } catch (err) {
              vscode.window.showErrorMessage(
                `End-to-End Lineage failed: ${err instanceof Error ? err.message : String(err)}`
              );
            }
          }
        );
      };
      await runAndShowE2eTrace(false);
    }),

    vscode.commands.registerCommand("streamline.daxTraceModelAutoSql", async (arg?: ExplorerNode) => {
      if (!arg || arg.kind !== "database" || arg.conn.engine !== "power_bi") {
        await vscode.commands.executeCommand("streamline.daxE2eLineage", arg);
        return;
      }
      const pbiConn = arg.conn;
      const pbiDb = arg.db;
      const runAutoSqlTrace = async (overrideForceRefresh: boolean): Promise<void> => {
        await vscode.window.withProgress(
          {
            location: vscode.ProgressLocation.Notification,
            title: `Tracing ${pbiDb} End-to-End (Auto-Attaching SQL Sources, Notebooks & Live Reports)...`,
            cancellable: true,
          },
          async (_progress, cancelToken) => {
            try {
              const rpcPromise = rpc.call<E2eLineageGraph>("dax_e2e_lineage", {
                profile: pbiConn,
                database: pbiDb,
                sqlSources: [],
                sqlMaxObjects: 80,
                includeLiveReports: true,
                includeUpstreamCode: true,
                autoAttachSql: true,
                forceRefreshCache: overrideForceRefresh,
              });
              const graph = await new Promise<E2eLineageGraph | null>((resolve, reject) => {
                const sub = cancelToken.onCancellationRequested(() => {
                  sub.dispose();
                  rpc.call("dax_e2e_lineage_stop", {}).catch(() => {});
                  resolve(null);
                });
                rpcPromise.then(
                  (g) => {
                    sub.dispose();
                    resolve(g);
                  },
                  (err) => {
                    sub.dispose();
                    reject(err);
                  }
                );
              });
              if (!graph || cancelToken.isCancellationRequested) {
                vscode.window.showInformationMessage("End-to-End Lineage trace cancelled.");
                return;
              }
              const resolveAutoMeasureTarget = (node: E2eLineageGraph["nodes"][number]) => {
                const rawName = node.label.replace(/^\[/, "").replace(/\]$/, "");
                const parts = (node.subtitle || "").split(" · ").map((s) => s.trim()).filter(Boolean);
                const tableName = parts.length >= 2 ? parts[1] : parts[0] || "Measures";
                return { rawName, tableName, targetModel: pbiDb, targetPbiConn: pbiConn };
              };
              openE2eLineagePanel(graph, {
                hasSqlSources: (graph.auto_attached_sql_sources?.length ?? 0) > 0,
                hasPbiConnection: true,
                onReauthAndRetry: async (connId, connName) => {
                  const savedConns = await rpc.call<ConnectionProfile[]>("get_connections").catch(() => []);
                  const targetConn =
                    savedConns.find((c) => c.id === connId) ??
                    savedConns.find((c) => c.name === connName) ??
                    null;
                  if (!targetConn) {
                    vscode.window.showWarningMessage(`Could not find saved connection '${connName || connId}'.`);
                    return;
                  }
                  try {
                    const msg = await vscode.window.withProgress(
                      {
                        location: vscode.ProgressLocation.Notification,
                        title: `Signing in to ${targetConn.name}...`,
                      },
                      () => rpc.call<string>("reauthenticate_connection", { profile: targetConn })
                    );
                    vscode.window.showInformationMessage(msg);
                    await runAutoSqlTrace(true);
                  } catch (reErr) {
                    vscode.window.showErrorMessage(`Sign-in failed: ${String(reErr)}`);
                  }
                },
                onEditMeasure: async (node) => {
                  const { rawName, tableName, targetModel, targetPbiConn } = resolveAutoMeasureTarget(node);
                  const { spec: hydrated, measures: existingMeasures } = await hydrateMeasureEditSpec(rpc, {
                    tmdlPath: null,
                    profile: targetPbiConn,
                    database: targetModel,
                    tableName,
                    measureName: rawName,
                    fallbackExpression: node.detail_code || "",
                    fallbackDescription: node.description || "",
                  });
                  openMeasureAuthoringPanel({
                    targetLabel: `${targetPbiConn.name} / ${targetModel}`,
                    mode: "xmla",
                    initialSpec: hydrated,
                    existingMeasures,
                    onFormatDax: async (expr) => rpc.call<string>("dax_format", { query: expr }),
                    onPreview: async (spec) =>
                      rpc.call<MeasureEditPreview>("dax_preview_measure_edit", {
                        profile: targetPbiConn,
                        database: targetModel,
                        tmdlPath: null,
                        spec,
                      }),
                    onApply: async (spec) =>
                      rpc.call<MeasureEditApplyResult>("dax_apply_measure_edit", {
                        profile: targetPbiConn,
                        database: targetModel,
                        tmdlPath: null,
                        spec,
                      }),
                  });
                },
                onOpenOrRun: async (node, autoRun) => {
                  if (node.stage === "dax_measure") {
                    const { rawName, tableName, targetModel, targetPbiConn } = resolveAutoMeasureTarget(node);
                    const expr = (node.detail_code || "").trim();
                    const safeMeasure = rawName.replace(/\]/g, "]]");
                    const safeLabel = rawName.replace(/"/g, '""');
                    const safeTable = (tableName || "Measures").replace(/'/g, "''");
                    const daxQuery = expr
                      ? `DEFINE\n    MEASURE '${safeTable}'[${safeMeasure}] =\n        ${expr.replace(/\n/g, "\n        ")}\n\nEVALUATE\n    ROW("${safeLabel}", [${safeMeasure}])\n`
                      : `EVALUATE\n    ROW("${safeLabel}", [${safeMeasure}])\n`;
                    await openBoundSqlEditor(
                      daxQuery,
                      targetPbiConn,
                      targetModel,
                      rawName.replace(/[^a-zA-Z0-9._-]/g, "_")
                    );
                    if (autoRun) await runActiveEditorSql("none");
                    return;
                  }
                  if (node.stage === "sql_view" || node.stage === "sql_table") {
                    const subAfterDot = (node.subtitle || "").includes(" · ")
                      ? node.subtitle.split(" · ").slice(1).join(" · ").trim()
                      : "";
                    const cleanedSub = subAfterDot.replace(/\s*\(Cross-Workspace\)\s*$/i, "").trim();
                    const subParts = cleanedSub.split(".");
                    const dbHint = subParts[0]?.trim() || "";
                    const schemaHint = (subParts[1] || "").replace(/\s*\(Cross-Workspace\)\s*$/i, "").trim();
                    const savedConns = await rpc.call<ConnectionProfile[]>("get_connections").catch(() => []);
                    const nonPbi = savedConns.filter((c) => c.engine !== "power_bi");
                    const engHint = (node.engine || "").toLowerCase();
                    const targetConn =
                      nonPbi.find(
                        (c) =>
                          dbHint &&
                          (c.database || "").toLowerCase() === dbHint.toLowerCase() &&
                          (!engHint || c.engine.toLowerCase() === engHint)
                      ) ??
                      nonPbi.find((c) => dbHint && (c.database || "").toLowerCase() === dbHint.toLowerCase()) ??
                      nonPbi.find((c) => engHint && c.engine.toLowerCase() === engHint) ??
                      null;
                    const targetDb = dbHint || targetConn?.database || "";
                    const cleanName = node.label.trim();
                    const sqlText = autoRun
                      ? targetConn && (targetConn.engine === "sql_server" || targetConn.engine === "fabric")
                        ? `SELECT TOP 100 *\nFROM ${schemaHint ? `[${schemaHint}].[${cleanName}]` : `[${cleanName}]`};\n`
                        : `SELECT *\nFROM ${schemaHint ? `${schemaHint}.${cleanName}` : cleanName}\nLIMIT 100;\n`
                      : node.detail_code || `SELECT *\nFROM ${schemaHint ? `${schemaHint}.${cleanName}` : cleanName}\nLIMIT 100;\n`;
                    await openBoundSqlEditor(sqlText, targetConn, targetDb, cleanName.replace(/[^a-zA-Z0-9._-]/g, "_"));
                    if (autoRun && targetConn) await runActiveEditorSql("none");
                    return;
                  }
                  const doc = await vscode.workspace.openTextDocument({
                    language: "sql",
                    content: node.detail_code || "",
                  });
                  await vscode.window.showTextDocument(doc, vscode.ViewColumn.One);
                },
                onExportHtmlPack: async () => {
                  const saveUri = await vscode.window.showSaveDialog({
                    defaultUri: vscode.Uri.file(
                      path.join(
                        os.homedir(),
                        `${(graph.title || "streamline-lineage").replace(/[^a-zA-Z0-9._-]+/g, "_")}.html`
                      )
                    ),
                    filters: { "Offline Interactive HTML": ["html"] },
                    title: "Save Offline Interactive Lineage & Audit HTML Pack",
                  });
                  if (!saveUri) return;
                  const res = await rpc.call<{ bytes: number }>("dax_export_e2e_html_pack", {
                    graph,
                    outputPath: saveUri.fsPath,
                  });
                  vscode.window.showInformationMessage(
                    `Exported Offline HTML Lineage Pack (${(res.bytes / 1024).toFixed(1)} KB) -> ${saveUri.fsPath}`
                  );
                },
              });
            } catch (err) {
              vscode.window.showErrorMessage(
                `Trace Model End-to-End failed: ${err instanceof Error ? err.message : String(err)}`
              );
            }
          }
        );
      };
      await runAutoSqlTrace(false);
    }),

    vscode.commands.registerCommand("streamline.daxEditMeasure", async (arg?: ExplorerNode | vscode.Uri) => {
      let tmdlPath: string | null = null;
      let pbiConn: ConnectionProfile | null = null;
      let pbiDb = "";
      let initialTable = "";
      let initialMeasure = "";

      if (arg && "fsPath" in arg && typeof arg.fsPath === "string") {
        tmdlPath = arg.fsPath;
      } else if (arg && "conn" in arg && arg.conn.engine === "power_bi") {
        pbiConn = arg.conn;
        pbiDb = "db" in arg ? arg.db : arg.conn.database;
        if (arg.kind === "object") {
          if (arg.obj.kind === "FUNCTION") {
            // H02: Measures folder nodes have kind="object", obj.kind="FUNCTION", obj.schema=table, obj.name=measure
            initialTable = arg.obj.schema;
            initialMeasure = arg.obj.name.replace(/^\[/, "").replace(/\]$/, "");
          } else {
            initialTable = arg.obj.name;
          }
        }
        if (arg.kind === "column") {
          initialTable = arg.obj.name;
          initialMeasure = arg.col.name.replace(/^\[/, "").replace(/\]$/, "");
        }
      }

      if (!tmdlPath && !pbiConn) {
        const allConns = await rpc.call<ConnectionProfile[]>("get_connections").catch(() => []);
        const pbiConns = allConns.filter((c) => c.engine === "power_bi");
        const pick = await vscode.window.showQuickPick(
          [
            { label: "Local PBIP / .SemanticModel TMDL Folder", mode: "tmdl" as const, conn: null as ConnectionProfile | null },
            ...pbiConns.map((c) => ({
              label: `Live XMLA: ${c.name}${c.database ? ` (${c.database})` : ""}`,
              mode: "xmla" as const,
              conn: c,
            })),
          ],
          { placeHolder: "Choose TMDL folder or Live Power BI XMLA model to edit a DAX measure" }
        );
        if (!pick) return;
        if (pick.mode === "tmdl") {
          const uris = await vscode.window.showOpenDialog({
            canSelectFiles: false,
            canSelectFolders: true,
            canSelectMany: false,
            title: "Select PBIP or .SemanticModel folder",
          });
          if (!uris || uris.length === 0) return;
          tmdlPath = uris[0].fsPath;
        } else if (pick.conn) {
          pbiConn = pick.conn;
          const dbs = await rpc
            .call<string[]>("list_databases", { profile: pick.conn })
            .catch(() => (pick.conn!.database ? [pick.conn!.database] : []));
          if (dbs.length > 1 || (!pick.conn.database && dbs.length > 0)) {
            const dbPick = await vscode.window.showQuickPick(dbs, {
              placeHolder: `Select Semantic Model in ${pick.conn.name}`,
            });
            if (!dbPick) return;
            pbiDb = dbPick;
          } else {
            pbiDb = dbs[0] || pick.conn.database || "";
          }
        }
      }

      const { spec: hydrated, measures: existingMeasures } = await hydrateMeasureEditSpec(rpc, {
        tmdlPath,
        profile: tmdlPath ? null : pbiConn,
        database: tmdlPath ? null : pbiDb || pbiConn?.database || null,
        tableName: initialTable,
        measureName: initialMeasure,
        fallbackExpression: "",
        fallbackDescription: "",
      });
      openMeasureAuthoringPanel({
        targetLabel: tmdlPath || `${pbiConn?.name || "Power BI"} / ${pbiDb}`,
        mode: tmdlPath ? "tmdl" : "xmla",
        initialSpec: hydrated,
        existingMeasures,
        onFormatDax: async (expr) => rpc.call<string>("dax_format", { query: expr }),
        onPreview: async (spec) =>
          rpc.call<MeasureEditPreview>("dax_preview_measure_edit", {
            profile: tmdlPath ? null : pbiConn,
            database: tmdlPath ? null : pbiDb || pbiConn?.database || null,
            tmdlPath,
            spec,
          }),
        onApply: async (spec) =>
          rpc.call<MeasureEditApplyResult>("dax_apply_measure_edit", {
            profile: tmdlPath ? null : pbiConn,
            database: tmdlPath ? null : pbiDb || pbiConn?.database || null,
            tmdlPath,
            spec,
          }),
      });
    }),

    vscode.commands.registerCommand("streamline.daxSnapshots", async () => {
      const action = await vscode.window.showQuickPick(
        [
          { label: "Capture New Snapshot (Live Power BI or Local TMDL)", id: "capture" },
          { label: "View & Diff Saved Drift Snapshots", id: "view" },
        ],
        { placeHolder: "Model Memory & Schema Drift Snapshots" }
      );
      if (!action) return;
      try {
        if (action.id === "capture") {
          const allConns = await rpc.call<ConnectionProfile[]>("get_connections").catch(() => []);
          const pbiConns = allConns.filter((c) => c.engine === "power_bi");
          const srcPick = await vscode.window.showQuickPick(
            [
              { label: "Local PBIP / .SemanticModel Folder", mode: "tmdl" as const, conn: null as ConnectionProfile | null },
              ...pbiConns.map((c) => ({
                label: `Live Power BI: ${c.name}${c.database ? ` (${c.database})` : ""}`,
                mode: "live" as const,
                conn: c,
              })),
            ],
            { placeHolder: "Select model to snapshot" }
          );
          if (!srcPick) return;
          let tmdlPath: string | null = null;
          let profile: ConnectionProfile | null = null;
          let database: string | null = null;
          if (srcPick.mode === "tmdl") {
            const uris = await vscode.window.showOpenDialog({
              canSelectFiles: false,
              canSelectFolders: true,
              canSelectMany: false,
              title: "Select PBIP or .SemanticModel folder",
            });
            if (!uris || uris.length === 0) return;
            tmdlPath = uris[0].fsPath;
          } else if (srcPick.conn) {
            profile = srcPick.conn;
            const dbs = await rpc
              .call<string[]>("list_databases", { profile: srcPick.conn })
              .catch(() => (srcPick.conn!.database ? [srcPick.conn!.database] : []));
            if (dbs.length > 1 || (!srcPick.conn.database && dbs.length > 0)) {
              const dbPick = await vscode.window.showQuickPick(dbs, {
                placeHolder: `Select Semantic Model in ${srcPick.conn.name} to snapshot`,
              });
              if (!dbPick) return;
              database = dbPick;
            } else {
              database = dbs[0] || srcPick.conn.database || null;
            }
          }
          const snap = await rpc.call<ModelDriftSnapshot>("dax_save_snapshot", {
            profile,
            database,
            tmdlPath,
          });
          vscode.window.showInformationMessage(
            `Saved drift snapshot '${snap.id}' for ${snap.model_name} (${snap.table_count} tables, ${snap.measure_count} measures).`
          );
          const rawSnaps = await rpc.call<ModelDriftSnapshot[]>("dax_list_snapshots", {
            modelFilter: snap.model_name,
          });
          const sameModelSnaps = rawSnaps.filter(
            (s) => s.model_name.toLowerCase() === snap.model_name.toLowerCase()
          );
          let diff: ModelDriftDiff | null = null;
          if (sameModelSnaps.length >= 2) {
            diff = await rpc.call<ModelDriftDiff>("dax_diff_snapshots", {
              beforeId: sameModelSnaps[1].id,
              afterId: sameModelSnaps[0].id,
            });
          }
          showDriftSnapshotsPanel(
            snap.model_name,
            sameModelSnaps,
            diff,
            context.globalState.get<"local" | "utc">("streamline.timeDisplayMode", "local"),
            (mode) => {
              void context.globalState.update("streamline.timeDisplayMode", mode);
            }
          );
          return;
        }
        const snaps = await rpc.call<ModelDriftSnapshot[]>("dax_list_snapshots", {});
        const targetModel = snaps[0]?.model_name || "";
        const sameModelSnaps = targetModel
          ? snaps.filter((s) => s.model_name.toLowerCase() === targetModel.toLowerCase())
          : snaps;
        let diff: ModelDriftDiff | null = null;
        if (sameModelSnaps.length >= 2) {
          diff = await rpc.call<ModelDriftDiff>("dax_diff_snapshots", {
            beforeId: sameModelSnaps[1].id,
            afterId: sameModelSnaps[0].id,
          });
        }
        showDriftSnapshotsPanel(
          targetModel || "All Models",
          sameModelSnaps,
          diff,
          context.globalState.get<"local" | "utc">("streamline.timeDisplayMode", "local"),
          (mode) => {
            void context.globalState.update("streamline.timeDisplayMode", mode);
          }
        );
      } catch (err) {
        vscode.window.showErrorMessage(`Drift Snapshots failed: ${String(err)}`);
      }
    }),

    vscode.commands.registerCommand("streamline.ciGate", async (arg?: vscode.Uri) => {
      let tmdlPath = arg && "fsPath" in arg ? arg.fsPath : "";
      if (!tmdlPath) {
        const uris = await vscode.window.showOpenDialog({
          canSelectFiles: false,
          canSelectFolders: true,
          canSelectMany: false,
          title: "Select PBIP or .SemanticModel TMDL folder for CI Gate",
        });
        if (!uris || uris.length === 0) return;
        tmdlPath = uris[0].fsPath;
      }
      await vscode.window.withProgress(
        { location: vscode.ProgressLocation.Notification, title: "Running Streamline CI PR Impact & Quality Gate..." },
        async () => {
          try {
            const report = await rpc.call<CiGateReport>("dax_ci_gate", {
              tmdlPath,
              config: { max_bpa_errors: 0, min_health_score: 70 },
            });
            showCiGatePanel(report);
          } catch (err) {
            vscode.window.showErrorMessage(`CI Gate failed: ${String(err)}`);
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
      }),
      lmAny.registerTool("streamline_dax_bpa", {
        invoke: async ({ input }) => {
          const params: Record<string, unknown> = {
            minSeverity: input.min_severity ? String(input.min_severity) : null,
          };
          if (input.tmdl_path) {
            params.tmdlPath = String(input.tmdl_path);
          } else if (input.vpax_path) {
            params.vpaxPath = String(input.vpax_path);
          } else {
            const conn = await findConn(String(input.connection || ""));
            if (conn.engine !== "power_bi") {
              throw new Error(
                `Connection '${conn.name}' uses engine '${conn.engine}', not 'power_bi'.`
              );
            }
            params.profile = conn;
            params.database = input.database ? String(input.database) : conn.database || "";
          }
          const rep = await rpc.call<BpaReport>("dax_bpa", params);
          const compact = {
            ...rep,
            findings: rep.findings.slice(0, 150),
            total_findings_count: rep.findings.length,
            truncated: rep.findings.length > 150,
          };
          return wrapText(JSON.stringify(compact, null, 2));
        },
      }),
      lmAny.registerTool("streamline_dax_measure_lineage", {
        invoke: async ({ input }) => {
          const params: Record<string, unknown> = {
            measure: input.measure ? String(input.measure) : null,
          };
          if (input.tmdl_path) {
            params.tmdlPath = String(input.tmdl_path);
          } else if (input.connection) {
            const conn = await findConn(String(input.connection || ""));
            if (conn.engine !== "power_bi") {
              throw new Error(
                `Connection '${conn.name}' uses engine '${conn.engine}', not 'power_bi'.`
              );
            }
            params.profile = conn;
            params.database = input.database ? String(input.database) : conn.database || "";
          }
          const graph = await rpc.call<MeasureLineageGraph>("dax_measure_lineage", params);
          const retainedNodes = graph.nodes.slice(0, 150);
          const retainedIds = new Set(retainedNodes.map((n) => n.id));
          const inducedEdges = graph.edges.filter(
            (e) => retainedIds.has(e.from_id) && retainedIds.has(e.to_id)
          );
          const compact = {
            ...graph,
            nodes: retainedNodes.map((n) => ({
              ...n,
              expression:
                n.expression && n.expression.length > 500
                  ? `${n.expression.slice(0, 500)}…`
                  : n.expression,
            })),
            edges: inducedEdges.slice(0, 300),
            total_nodes_count: graph.nodes.length,
            total_edges_count: graph.edges.length,
            truncated:
              graph.nodes.length > 150 ||
              inducedEdges.length > 300 ||
              graph.edges.length > inducedEdges.length,
          };
          return wrapText(JSON.stringify(compact, null, 2));
        },
      }),
      lmAny.registerTool("streamline_er_lineage", {
        invoke: async ({ input }) => {
          const conn = await findConn(String(input.connection || ""));
          if (conn.engine === "power_bi") {
            throw new Error(
              `Connection '${conn.name}' uses engine 'power_bi'. Use streamline_dax_e2e_lineage for Power BI semantic models.`
            );
          }
          const graph = await rpc.call<ErGraph>("er_lineage", {
            profile: conn,
            database: input.database ? String(input.database) : conn.database || "",
            focusObject: input.focus_object ? String(input.focus_object) : null,
            schemaFilter: input.schema_filter ? String(input.schema_filter) : null,
            maxObjects: typeof input.max_objects === "number" ? input.max_objects : 40,
          });
          return wrapText(JSON.stringify(graph, null, 2));
        },
      }),
      lmAny.registerTool("streamline_dax_e2e_lineage", {
        invoke: async ({ input }) => {
          const params: Record<string, unknown> = {
            focusNode: input.focus ? String(input.focus) : null,
            reportPath: input.report_path ? String(input.report_path) : null,
            sqlMaxObjects: 80,
            includeLiveReports: Boolean(input.include_live_reports),
            includeUpstreamCode: Boolean(input.include_upstream_code),
            autoAttachSql: Boolean(input.auto_attach_sql),
            forceRefreshCache: Boolean(input.force_refresh_cache),
            repoPath: input.repo_path ? String(input.repo_path) : null,
          };
          if (input.tmdl_path) {
            params.tmdlPath = String(input.tmdl_path);
          } else if (Array.isArray(input.pbi_sources) && input.pbi_sources.length > 0) {
            const pbiSources: { profile: ConnectionProfile; database: string }[] = [];
            for (const item of input.pbi_sources.slice(0, 24)) {
              if (item && typeof item === "object" && "connection" in item) {
                const pc = await findConn(String((item as Record<string, unknown>).connection || ""));
                if (pc.engine === "power_bi") {
                  const db = (item as Record<string, unknown>).database
                    ? String((item as Record<string, unknown>).database)
                    : "__ALL__";
                  pbiSources.push({ profile: pc, database: db });
                }
              }
            }
            if (pbiSources.length > 0) {
              params.pbiSources = pbiSources;
            }
          } else if (input.connection) {
            const conn = await findConn(String(input.connection || ""));
            if (conn.engine !== "power_bi") {
              throw new Error(
                `Connection '${conn.name}' uses engine '${conn.engine}', not 'power_bi'.`
              );
            }
            params.profile = conn;
            params.database = input.database ? String(input.database) : conn.database || "";
          }
          const sqlSources: { profile: ConnectionProfile; database: string }[] = [];
          if (input.sql_connection) {
            const sqlConn = await findConn(String(input.sql_connection));
            if (sqlConn.engine === "power_bi") {
              throw new Error("sql_connection must be a SQL Warehouse / Lakehouse / Database engine.");
            }
            sqlSources.push({
              profile: sqlConn,
              database: input.sql_database ? String(input.sql_database) : sqlConn.database || "",
            });
          }
          if (Array.isArray(input.sql_sources)) {
            for (const item of input.sql_sources.slice(0, 16)) {
              if (item && typeof item === "object" && "connection" in item) {
                const sc = await findConn(String((item as Record<string, unknown>).connection || ""));
                if (sc.engine !== "power_bi") {
                  const db = (item as Record<string, unknown>).database
                    ? String((item as Record<string, unknown>).database)
                    : sc.database || "";
                  sqlSources.push({ profile: sc, database: db });
                }
              }
            }
          }
          if (sqlSources.length > 0) {
            params.sqlSources = sqlSources;
          }
          const graph = await rpc.call<E2eLineageGraph>("dax_e2e_lineage", params);
          const retainedNodes = graph.nodes.slice(0, 150);
          const retainedIds = new Set(retainedNodes.map((n) => n.id));
          const inducedEdges = graph.edges.filter(
            (e) => retainedIds.has(e.from_id) && retainedIds.has(e.to_id)
          );
          const allColLineage = Array.isArray(graph.column_lineage) ? graph.column_lineage : [];
          const inducedColLineage = allColLineage.filter(
            (ce) => retainedIds.has(ce.from_node_id) && retainedIds.has(ce.to_node_id)
          );
          const compact = {
            ...graph,
            mermaid:
              graph.mermaid && graph.mermaid.length > 16000
                ? `${graph.mermaid.slice(0, 16000)}\n%% (truncated)`
                : graph.mermaid,
            nodes: retainedNodes.map((n) => ({
              ...n,
              detail_code:
                n.detail_code && n.detail_code.length > 500
                  ? `${n.detail_code.slice(0, 500)}…`
                  : n.detail_code,
              metadata: Array.isArray(n.metadata) ? n.metadata.slice(0, 20) : [],
            })),
            edges: inducedEdges.slice(0, 300),
            column_lineage: inducedColLineage.slice(0, 500),
            total_nodes_count: graph.nodes.length,
            total_edges_count: graph.edges.length,
            total_column_lineage_count: allColLineage.length,
            truncated:
              graph.nodes.length > 150 ||
              inducedEdges.length > 300 ||
              graph.edges.length > inducedEdges.length ||
              allColLineage.length > 500 ||
              allColLineage.length > inducedColLineage.length,
          };
          return wrapText(JSON.stringify(compact, null, 2));
        },
      }),
      lmAny.registerTool("streamline_ci_gate", {
        invoke: async ({ input }) => {
          const report = await rpc.call<CiGateReport>("dax_ci_gate", {
            tmdlPath: String(input.tmdl_path || ""),
            reportPath: input.report_path ? String(input.report_path) : null,
            repoPath: input.repo_path ? String(input.repo_path) : null,
            beforeVpax: input.before_vpax ? String(input.before_vpax) : null,
            afterVpax: input.after_vpax ? String(input.after_vpax) : null,
            focusNode: input.focus ? String(input.focus) : null,
            config: {
              max_bpa_errors: typeof input.max_bpa_errors === "number" ? input.max_bpa_errors : 0,
              max_bpa_warnings: typeof input.max_bpa_warnings === "number" ? input.max_bpa_warnings : 25,
              min_health_score: typeof input.min_health_score === "number" ? input.min_health_score : 70,
              max_size_growth_pct: typeof input.max_size_growth_pct === "number" ? input.max_size_growth_pct : 25.0,
              fail_on_unused_measures: Boolean(input.fail_on_unused_measures),
            },
          });
          return wrapText(JSON.stringify(report, null, 2));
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

interface HydratedMeasureItem {
  table_name: string;
  name: string;
  expression?: string;
  description?: string;
  format_string?: string;
  display_folder?: string;
  is_hidden?: boolean;
}

async function hydrateMeasureEditSpec(
  rpc: StreamlineRpcClient,
  opts: {
    tmdlPath: string | null;
    profile: ConnectionProfile | null;
    database: string | null;
    tableName: string;
    measureName: string;
    fallbackExpression: string;
    fallbackDescription: string;
  }
): Promise<{ spec: MeasureEditSpec; measures: HydratedMeasureItem[] }> {
  const base: MeasureEditSpec = {
    table_name: opts.tableName,
    measure_name: opts.measureName,
    expression: opts.fallbackExpression,
    description: opts.fallbackDescription,
    format_string: "",
    display_folder: "",
    is_hidden: false,
  };
  if (!opts.tmdlPath && !opts.profile) return { spec: base, measures: [] };
  try {
    const res = await rpc.call<{
      found?: HydratedMeasureItem | null;
      measures?: HydratedMeasureItem[];
    }>("dax_get_measure_details", {
      tmdlPath: opts.tmdlPath,
      profile: opts.tmdlPath ? null : opts.profile,
      database: opts.tmdlPath ? null : opts.database,
      tableName: opts.tableName,
      measureName: opts.measureName,
    });
    const list = Array.isArray(res?.measures) ? res.measures : [];
    const m = res?.found;
    if (m) {
      return {
        spec: {
          table_name: m.table_name || base.table_name,
          measure_name: m.name || base.measure_name,
          expression: m.expression ?? base.expression,
          description: m.description ?? base.description,
          format_string: m.format_string ?? "",
          display_folder: m.display_folder ?? "",
          is_hidden: Boolean(m.is_hidden),
        },
        measures: list,
      };
    }
    return { spec: base, measures: list };
  } catch {
    // Fall back to base metadata if schema lookup fails
  }
  return { spec: base, measures: [] };
}

export function deactivate(): void {
  // cleaned up via context.subscriptions
}
