import * as vscode from "vscode";
import { ExplorerNode, StreamlineExplorerProvider } from "./explorer";
import { ResultsPanelManager } from "./resultsPanel";
import {
  ConnectionProfile,
  ObjectItem,
  QueryResultPayload,
  resolveStreamlineBinary,
  StreamlineRpcClient,
} from "./rpcClient";

function quoteObject(conn: ConnectionProfile, db: string, obj: ObjectItem): string {
  switch (conn.engine) {
    case "athena":
      return `"${db}"."${obj.name}"`;
    case "snowflake":
      return `"${db}"."${obj.schema}"."${obj.name}"`;
    case "databricks":
      return conn.catalog ? `\`${conn.catalog}\`.\`${db}\`.\`${obj.name}\`` : `\`${db}\`.\`${obj.name}\``;
    case "bigquery":
      return conn.project_id ? `\`${conn.project_id}.${db}.${obj.name}\`` : `\`${db}.${obj.name}\``;
    case "postgres":
    case "duckdb":
    case "trino":
      return `"${obj.schema}"."${obj.name}"`;
    case "mysql":
    case "clickhouse":
      return `\`${db || obj.schema}\`.\`${obj.name}\``;
    case "sqlite":
      return `"${obj.name}"`;
    default:
      return `[${obj.schema}].[${obj.name}]`;
  }
}

export function activate(context: vscode.ExtensionContext): void {
  const rpc = new StreamlineRpcClient(context.extensionPath);
  const explorer = new StreamlineExplorerProvider(rpc);
  const results = new ResultsPanelManager(rpc);

  let activeConn: ConnectionProfile | null = null;
  let activeDb = "";

  const statusBar = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 100);
  statusBar.command = "streamline.selectConnection";
  const updateStatusBar = () => {
    statusBar.text = activeConn
      ? `$(database) [${activeConn.engine.toUpperCase()}] ${activeConn.name}${activeDb ? ` · ${activeDb}` : ""}`
      : "$(database) Streamline: Select Connection";
    statusBar.tooltip = "Click to switch active Streamline Studio connection / database";
    statusBar.show();
  };
  updateStatusBar();

  const codeLensEmitter = new vscode.EventEmitter<void>();
  const codeLensProvider: vscode.CodeLensProvider = {
    onDidChangeCodeLenses: codeLensEmitter.event,
    provideCodeLenses(document) {
      if (document.languageId !== "sql") return [];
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
          title: activeConn
            ? `$(plug) ${activeConn.name}${activeDb ? ` (${activeDb})` : ""}`
            : "$(plug) Select Connection",
          command: "streamline.selectConnection",
        }),
      ];
    },
  };

  const ensureConnection = async (): Promise<ConnectionProfile | null> => {
    if (activeConn) return activeConn;
    const conns = await rpc.call<ConnectionProfile[]>("get_connections");
    if (conns.length === 0) {
      vscode.window.showWarningMessage(
        "No saved Streamline Studio connections found. Add a connection in Streamline Studio Desktop (or connections.json)."
      );
      return null;
    }
    const picked = await vscode.window.showQuickPick(
      conns.map((c) => ({
        label: c.name,
        description: `[${c.engine.toUpperCase()}] ${c.database || c.host || c.file_path || ""}`,
        conn: c,
      })),
      { placeHolder: "Select Streamline Studio connection" }
    );
    if (!picked) return null;
    activeConn = picked.conn;
    activeDb = picked.conn.database || "";
    updateStatusBar();
    codeLensEmitter.fire();
    return activeConn;
  };

  const runActiveEditorSql = async (planMode: "none" | "estimated" | "actual") => {
    const editor = vscode.window.activeTextEditor;
    if (!editor) {
      vscode.window.showInformationMessage("Open a SQL file first.");
      return;
    }
    const conn = await ensureConnection();
    if (!conn) return;

    const sel = editor.selection;
    const sql = !sel.isEmpty ? editor.document.getText(sel) : editor.document.getText();
    if (!sql.trim()) return;

    const maxRows = vscode.workspace.getConfiguration("streamline").get<number>("maxRows", 5000);
    await vscode.window.withProgress(
      {
        location: vscode.ProgressLocation.Notification,
        title: `Streamline (${conn.name}): ${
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
            profile: conn,
            database: activeDb || conn.database || null,
            sql,
            maxRows,
            estimatedPlan: planMode === "estimated",
            actualPlan: planMode === "actual",
          });
          results.show(conn.name, payload);
        } catch (err) {
          vscode.window.showErrorMessage(`Streamline SQL Error: ${err instanceof Error ? err.message : String(err)}`);
        }
      }
    );
  };

  context.subscriptions.push(
    rpc,
    statusBar,
    vscode.window.registerTreeDataProvider("streamline.explorer", explorer),
    vscode.languages.registerCodeLensProvider({ language: "sql" }, codeLensProvider),

    vscode.commands.registerCommand("streamline.refreshExplorer", () => explorer.refresh()),
    vscode.commands.registerCommand("streamline.executeQuery", () => runActiveEditorSql("none")),
    vscode.commands.registerCommand("streamline.estimatedPlan", () => runActiveEditorSql("estimated")),
    vscode.commands.registerCommand("streamline.actualPlan", () => runActiveEditorSql("actual")),

    vscode.commands.registerCommand("streamline.newQuery", async () => {
      const doc = await vscode.workspace.openTextDocument({
        language: "sql",
        content: "-- Streamline Studio SQL\nSELECT 1 AS ok;\n",
      });
      await vscode.window.showTextDocument(doc);
    }),

    vscode.commands.registerCommand("streamline.selectConnection", async () => {
      const conns = await rpc.call<ConnectionProfile[]>("get_connections");
      if (conns.length === 0) {
        vscode.window.showWarningMessage("No Streamline Studio connections found.");
        return;
      }
      const picked = await vscode.window.showQuickPick(
        conns.map((c) => ({
          label: c.name,
          description: `[${c.engine.toUpperCase()}] ${c.database || c.host || c.file_path || ""}`,
          conn: c,
        })),
        { placeHolder: "Select active connection" }
      );
      if (!picked) return;
      activeConn = picked.conn;
      activeDb = picked.conn.database || "";
      try {
        const dbs = await rpc.call<string[]>("list_databases", { profile: activeConn });
        if (dbs.length > 0) {
          const dbPick = await vscode.window.showQuickPick(dbs, {
            placeHolder: `Select database/schema on ${activeConn.name} (Esc to keep '${activeDb || "default"}')`,
          });
          if (dbPick) activeDb = dbPick;
        }
      } catch {
        // keep default db if list_databases requires sign-in first
      }
      updateStatusBar();
      codeLensEmitter.fire();
    }),

    vscode.commands.registerCommand("streamline.selectTop1000", async (node: ExplorerNode) => {
      if (!node || node.kind !== "object") return;
      activeConn = node.conn;
      activeDb = node.db;
      updateStatusBar();
      codeLensEmitter.fire();
      const target = quoteObject(node.conn, node.db, node.obj);
      const sql =
        node.conn.engine === "fabric" || node.conn.engine === "sql_server"
          ? `SELECT TOP 1000 *\nFROM ${target};\n`
          : `SELECT *\nFROM ${target}\nLIMIT 1000;\n`;
      const doc = await vscode.workspace.openTextDocument({ language: "sql", content: sql });
      await vscode.window.showTextDocument(doc);
      await runActiveEditorSql("none");
    }),

    vscode.commands.registerCommand("streamline.viewDefinition", async (node: ExplorerNode) => {
      if (!node || node.kind !== "object") return;
      try {
        const ddl = await rpc.call<string>("script_object", {
          profile: node.conn,
          database: node.db,
          schema: node.obj.schema,
          name: node.obj.name,
          kind: node.obj.kind,
        });
        const doc = await vscode.workspace.openTextDocument({ language: "sql", content: ddl });
        await vscode.window.showTextDocument(doc);
      } catch (err) {
        vscode.window.showErrorMessage(`View Definition failed: ${err instanceof Error ? err.message : String(err)}`);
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
        "Copied Streamline Studio MCP Server config to clipboard (paste into Antigravity, Cursor, Codex, or VS Code MCP settings)."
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
  const ToolResultCtor = (vscode as unknown as { LanguageModelToolResult?: new (parts: unknown[]) => unknown })
    .LanguageModelToolResult;
  const TextPartCtor = (vscode as unknown as { LanguageModelTextPart?: new (text: string) => unknown })
    .LanguageModelTextPart;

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
          // Read-only guardrail for AI tool calls
          const stripped = sql.replace(/--[^\n]*/g, " ").replace(/\/\*[\s\S]*?\*\//g, " ").trim();
          if (!/^(SELECT|WITH|SHOW|DESCRIBE|DESC|EXPLAIN)\b/i.test(stripped)) {
            throw new Error("Safety gate: streamline_execute_query only allows read-only SELECT/WITH/SHOW/DESCRIBE/EXPLAIN queries.");
          }
          const conn = await findConn(String(input.connection || ""));
          const res = await rpc.call("execute_query", {
            profile: conn,
            database: input.database ? String(input.database) : conn.database || null,
            sql,
            maxRows: Math.min(Number(input.max_rows || 200), 2000),
            estimatedPlan: false,
            actualPlan: false,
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
