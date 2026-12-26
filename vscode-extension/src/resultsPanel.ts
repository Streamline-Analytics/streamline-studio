import * as crypto from "crypto";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";
import { PlanOperator, QueryResultPayload, ResultSetGrid, StreamlineRpcClient } from "./rpcClient";

function shortTabTitle(prefix: string, label: string, maxLen = 28): string {
  const clean = (label || "").replace(/\.[^./\\]+$/, "").trim();
  const full = clean ? `${prefix}: ${clean}` : prefix;
  return full.length > maxLen ? `${full.slice(0, maxLen - 1)}…` : full;
}

function escapeHtml(val: unknown): string {
  return String(val ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function safeMsgLevelClass(level: unknown): string {
  const l = String(level ?? "").toLowerCase();
  if (l === "error" || l === "warning" || l === "info") {
    return `msg-${l}`;
  }
  return "msg-info";
}

function safeJsonForScript(val: unknown): string {
  return JSON.stringify(val)
    .replace(/</g, "\\u003c")
    .replace(/>/g, "\\u003e")
    .replace(/&/g, "\\u0026")
    .replace(/\u2028/g, "\\u2028")
    .replace(/\u2029/g, "\\u2029");
}

function renderPlanTree(node: PlanOperator): string {
  const hot = node.estimated_cost_pct >= 20 ? " hot" : "";
  const act =
    node.actual_rows != null
      ? `<div class="plan-act">Act: ${Math.round(node.actual_rows).toLocaleString()}${
          node.actual_elapsed_ms != null ? ` · ${Math.round(node.actual_elapsed_ms)}ms` : ""
        }</div>`
      : "";
  const childrenHtml =
    node.children && node.children.length > 0
      ? `<div class="plan-children">${node.children.map(renderPlanTree).join("")}</div>`
      : "";
  return `
    <div class="plan-node">
      <div class="plan-card${hot}">
        <div class="plan-title">${escapeHtml(node.physical_op)}</div>
        ${node.object_name ? `<div class="plan-obj">${escapeHtml(node.object_name)}</div>` : ""}
        <div class="plan-stats">
          <span>Cost: ${node.estimated_cost_pct.toFixed(1)}%</span>
          <span>Est: ${Math.round(node.estimated_rows).toLocaleString()}</span>
        </div>
        ${act}
      </div>
      ${childrenHtml}
    </div>
  `;
}

function gridToMarkdown(grid: ResultSetGrid): string {
  const header = `| ${grid.columns.map((c) => c.name.replace(/\|/g, "\\|")).join(" | ")} |`;
  const sep = `| ${grid.columns.map(() => "---").join(" | ")} |`;
  const rows = grid.rows.slice(0, 500).map(
    (r) =>
      `| ${r
        .map((c) => (c === null ? "*NULL*" : c.replace(/\|/g, "\\|").replace(/\r?\n/g, " ")))
        .join(" | ")} |`
  );
  return [header, sep, ...rows].join("\n");
}

function isPlainNumber(v: string): boolean {
  return /^[+-]?\d+(?:\.\d+)?$/.test(v.trim());
}

function gridToCsv(grid: ResultSetGrid): string {
  const q = (v: string | null) => {
    if (v === null) return "";
    // Neutralize Excel formula injection while keeping normal negative numbers intact
    let safe = v;
    if (/^[=@\t\r]/.test(safe) || (/^[+-]/.test(safe) && !isPlainNumber(safe))) {
      safe = `'${safe}`;
    }
    if (/[",\r\n]/.test(safe)) return `"${safe.replace(/"/g, '""')}"`;
    return safe;
  };
  const header = grid.columns.map((c) => q(c.name)).join(",");
  const rows = grid.rows.map((r) => r.map(q).join(","));
  return [header, ...rows].join("\n");
}

function gridToJson(grid: ResultSetGrid): string {
  const objs = grid.rows.map((r) => {
    const o: Record<string, string | null> = {};
    grid.columns.forEach((c, i) => {
      o[c.name] = r[i] ?? null;
    });
    return o;
  });
  return JSON.stringify(objs, null, 2);
}

interface StoredResult {
  title: string;
  payload: QueryResultPayload;
}

export class ResultsPanelManager implements vscode.WebviewViewProvider {
  public static readonly viewType = "streamline.resultsView";

  private bottomView: vscode.WebviewView | null = null;
  private bottomViewWaiters: Array<() => void> = [];
  private sidePanel: vscode.WebviewPanel | null = null;
  private perEditor = new Map<string, StoredResult>();
  private bottomResult: StoredResult | null = null;
  private sideResult: StoredResult | null = null;

  constructor(private readonly rpc: StreamlineRpcClient) {}

  private waitForBottomView(timeoutMs: number): Promise<boolean> {
    if (this.bottomView) return Promise.resolve(true);
    return new Promise((resolve) => {
      let settled = false;
      const done = (ok: boolean) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        resolve(ok);
      };
      const timer = setTimeout(() => {
        this.bottomViewWaiters = this.bottomViewWaiters.filter((fn) => fn !== onReady);
        done(Boolean(this.bottomView));
      }, timeoutMs);
      const onReady = () => done(true);
      this.bottomViewWaiters.push(onReady);
    });
  }

  public resolveWebviewView(webviewView: vscode.WebviewView): void {
    this.bottomView = webviewView;
    const waiters = this.bottomViewWaiters.splice(0);
    for (const notify of waiters) notify();
    webviewView.webview.options = {
      enableScripts: true,
      localResourceRoots: [],
    };
    webviewView.onDidDispose(() => {
      this.bottomView = null;
    });
    this.attachMessageHandler(webviewView.webview, true);

    if (this.bottomResult) {
      webviewView.description = this.bottomResult.title;
      webviewView.webview.html = this.buildHtml(
        this.bottomResult.title,
        this.bottomResult.payload,
        true
      );
    } else {
      webviewView.description = undefined;
      webviewView.webview.html = this.buildEmptyHtml();
    }
  }

  public setActiveEditor(editorUri?: string): void {
    if (!editorUri || !this.bottomView) return;
    const stored = this.perEditor.get(editorUri);
    if (stored) {
      this.bottomResult = stored;
      this.bottomView.description = stored.title;
      this.bottomView.webview.html = this.buildHtml(stored.title, stored.payload, true);
    } else if (this.perEditor.size > 0) {
      this.bottomResult = null;
      this.bottomView.description = undefined;
      this.bottomView.webview.html = this.buildEmptyHtml();
    }
  }

  public clearEditor(editorUri: string): void {
    this.perEditor.delete(editorUri);
  }

  public async show(
    title: string,
    payload: QueryResultPayload,
    editorUri?: string
  ): Promise<void> {
    const entry: StoredResult = { title, payload };
    if (editorUri) {
      this.perEditor.set(editorUri, entry);
    }

    const loc = vscode.workspace
      .getConfiguration("streamline")
      .get<string>("resultsLocation", "panel");

    if (loc === "beside") {
      this.openInSidePanel(title, payload);
      return;
    }

    this.bottomResult = entry;
    if (!this.bottomView) {
      await vscode.commands.executeCommand("streamline.resultsView.focus");
      // VS Code / Cursor invokes resolveWebviewView asynchronously after focus returns.
      await this.waitForBottomView(1500);
    } else {
      this.bottomView.show(true);
    }

    if (this.bottomView) {
      this.bottomView.description = title;
      this.bottomView.webview.html = this.buildHtml(title, payload, true);
    } else {
      this.openInSidePanel(title, payload);
    }
  }

  private openInSidePanel(title: string, payload: QueryResultPayload): void {
    this.sideResult = { title, payload };
    if (!this.sidePanel) {
      this.sidePanel = vscode.window.createWebviewPanel(
        "streamline.results",
        shortTabTitle("Streamline", title),
        vscode.ViewColumn.Beside,
        { enableScripts: true, retainContextWhenHidden: true, localResourceRoots: [] }
      );
      this.sidePanel.onDidDispose(() => {
        this.sidePanel = null;
        this.sideResult = null;
      });
      this.attachMessageHandler(this.sidePanel.webview, false);
    } else {
      this.sidePanel.title = shortTabTitle("Streamline", title);
      this.sidePanel.reveal(vscode.ViewColumn.Beside, true);
    }
    this.sidePanel.webview.html = this.buildHtml(title, payload, false);
  }

  private attachMessageHandler(webview: vscode.Webview, isBottomPanel: boolean): void {
    const getResult = () => (isBottomPanel ? this.bottomResult : this.sideResult);

    webview.onDidReceiveMessage(async (msg) => {
      if (!msg || typeof msg !== "object") return;

      const active = getResult();
      if (msg.type === "popOut" && active) {
        this.openInSidePanel(active.title, active.payload);
        return;
      }
      if (msg.type === "dockBottom" && active) {
        this.bottomResult = active;
        await vscode.commands.executeCommand("streamline.resultsView.focus");
        await this.waitForBottomView(1500);
        if (this.bottomView) {
          this.bottomView.description = active.title;
          this.bottomView.webview.html = this.buildHtml(active.title, active.payload, true);
          this.sidePanel?.dispose();
        }
        return;
      }
      if (msg.type === "runActive") {
        await vscode.commands.executeCommand("streamline.executeQuery");
        return;
      }

      const rawIdx = Number(msg.resultSetIndex ?? 0);
      const rsIdx = Number.isInteger(rawIdx) && rawIdx >= 0 ? rawIdx : 0;
      const grid = active?.payload?.result_sets?.[rsIdx];

      if (msg.type === "copyCell") {
        await vscode.env.clipboard.writeText(String(msg.text ?? ""));
        vscode.window.setStatusBarMessage("Copied cell value to clipboard", 1800);
        return;
      }
      if (msg.type === "copyGrid" && grid) {
        const fmt = String(msg.format || "").toLowerCase();
        if (fmt !== "markdown" && fmt !== "csv" && fmt !== "json") {
          return;
        }
        const out =
          fmt === "csv"
            ? gridToCsv(grid)
            : fmt === "json"
            ? gridToJson(grid)
            : gridToMarkdown(grid);
        await vscode.env.clipboard.writeText(out);
        const copiedCount = fmt === "markdown" ? Math.min(grid.rows.length, 500) : grid.rows.length;
        const truncNote =
          fmt === "markdown" && grid.rows.length > 500
            ? ` (of ${grid.rows.length.toLocaleString()}; Markdown clipboard capped at 500 rows)`
            : "";
        vscode.window.showInformationMessage(
          `Copied ${copiedCount.toLocaleString()} rows as ${fmt.toUpperCase()}${truncNote}.`
        );
        return;
      }
      if (msg.type === "export" && grid) {
        const fmt = String(msg.format || "").toLowerCase();
        if (fmt !== "xlsx" && fmt !== "csv" && fmt !== "parquet") {
          vscode.window.showErrorMessage(`Unsupported export format: ${fmt}`);
          return;
        }
        const baseDir =
          vscode.workspace.workspaceFolders?.[0]?.uri.fsPath || os.homedir();
        const uri = await vscode.window.showSaveDialog({
          defaultUri: vscode.Uri.file(path.join(baseDir, `query_results.${fmt}`)),
          filters: { [fmt.toUpperCase()]: [fmt] },
        });
        if (!uri) return;
        try {
          const count = await this.rpc.call<number>("export_results", {
            grid,
            path: uri.fsPath,
            format: fmt,
          });
          vscode.window.showInformationMessage(
            `Exported ${count.toLocaleString()} rows to ${uri.fsPath}`
          );
        } catch (e) {
          vscode.window.showErrorMessage(
            `Export failed: ${e instanceof Error ? e.message : String(e)}`
          );
        }
      }
    });
  }

  private buildEmptyHtml(): string {
    const nonce = crypto.randomBytes(16).toString("hex");
    return `<!DOCTYPE html>
<html>
<head>
<meta charset="UTF-8" />
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}'; script-src 'nonce-${nonce}';" />
<style nonce="${nonce}">
  html, body { width: 100%; height: 100vh; margin: 0; overflow: hidden; }
  body { font-family: var(--vscode-font-family); color: var(--vscode-foreground); background: var(--vscode-panel-background, var(--vscode-editor-background)); display: flex; align-items: center; justify-content: center; flex-direction: column; gap: 8px; font-size: 12px; }
  .title { font-size: 14px; font-weight: 600; }
  .sub { opacity: 0.72; }
  .btn { margin-top: 6px; background: var(--vscode-button-background); color: var(--vscode-button-foreground); border: none; border-radius: 4px; padding: 5px 12px; cursor: pointer; font-size: 12px; }
  .btn:hover { background: var(--vscode-button-hoverBackground); }
</style>
</head>
<body>
  <div class="title">No Streamline results for the active editor</div>
  <div class="sub">Run a SQL query (Cmd+Enter / F5) or switch to a SQL tab with results.</div>
  <button class="btn" id="runBtn">Execute Active SQL</button>
  <script nonce="${nonce}">
    const vscode = acquireVsCodeApi();
    document.getElementById("runBtn").addEventListener("click", () => vscode.postMessage({ type: "runActive" }));
  </script>
</body>
</html>`;
  }

  private buildHtml(
    title: string,
    payload: QueryResultPayload,
    isBottomPanel: boolean
  ): string {
    const grids = payload.result_sets || [];
    const hasPlan = !!(payload.plan_tree || payload.plan_xml);
    const scannedMb =
      payload.data_scanned_bytes != null
        ? ` · Scanned ${(payload.data_scanned_bytes / (1024 * 1024)).toFixed(2)} MB`
        : "";

    const planHtml = payload.plan_tree
      ? `<div class="plan-wrap">${renderPlanTree(payload.plan_tree)}</div>`
      : payload.plan_xml
      ? `<pre class="raw-plan">${escapeHtml(payload.plan_xml)}</pre>`
      : `<div class="empty">Run Est. Plan or Act. Plan to view the execution plan.</div>`;

    const msgsHtml = (payload.messages || [])
      .map((m) => `<div class="msg ${safeMsgLevelClass(m.level)}">${escapeHtml(m.text)}</div>`)
      .join("");

    const clientGrids = grids.map((g) => ({
      columns: g.columns,
      rows: g.rows.slice(0, 2000),
      total_rows_read: g.total_rows_read,
      truncated: g.truncated || g.rows.length > 2000,
    }));

    const nonce = crypto.randomBytes(16).toString("hex");
    const hasDaxPlan = !!(payload.dax_plan?.raw_physical || payload.dax_plan?.raw_logical);
    const hasDaxTimings = !!(payload.server_timings || hasDaxPlan);
    const defaultTab =
      hasDaxPlan && payload.plan_mode === "estimated"
        ? "daxplan"
        : hasDaxTimings && (payload.plan_mode === "actual" || payload.plan_mode === "estimated" || grids.length === 0)
        ? "timings"
        : hasPlan && grids.length === 0
        ? "plan"
        : grids.length > 0
        ? "rs-0"
        : "messages";

    return `<!DOCTYPE html>
<html>
<head>
<meta charset="UTF-8" />
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}'; script-src 'nonce-${nonce}';" />
<style nonce="${nonce}">
  * { box-sizing: border-box; }
  html, body { width: 100%; height: 100vh; overflow: hidden; margin: 0; }
  body { font-family: var(--vscode-font-family); color: var(--vscode-foreground); background: var(--vscode-panel-background, var(--vscode-editor-background)); font-size: 12px; display: flex; flex-direction: column; }
  .bar { flex: 0 0 auto; display: flex; flex-wrap: wrap; align-items: center; gap: 6px; padding: 6px 10px; border-bottom: 1px solid var(--vscode-panel-border); background: var(--vscode-sideBar-background); }
  .tabs { flex: 0 0 auto; display: flex; align-items: center; gap: 4px; padding: 4px 10px; border-bottom: 1px solid var(--vscode-panel-border); background: var(--vscode-panel-background, var(--vscode-editor-background)); }
  .tab { background: transparent; color: var(--vscode-foreground); border: 1px solid transparent; border-radius: 4px; padding: 3px 9px; cursor: pointer; font-size: 11px; opacity: 0.78; }
  .tab.active { background: var(--vscode-button-secondaryBackground); color: var(--vscode-button-secondaryForeground); opacity: 1; font-weight: 600; border-color: var(--vscode-panel-border); }
  .btn { background: var(--vscode-button-secondaryBackground); color: var(--vscode-button-secondaryForeground); border: none; border-radius: 4px; padding: 3px 8px; cursor: pointer; font-size: 11px; }
  .btn:hover { background: var(--vscode-button-secondaryHoverBackground); }
  .search { background: var(--vscode-input-background); color: var(--vscode-input-foreground); border: 1px solid var(--vscode-input-border, var(--vscode-panel-border)); border-radius: 4px; padding: 3px 8px; font-size: 11px; width: 180px; }
  .meta { margin-left: auto; opacity: 0.82; font-family: var(--vscode-editor-font-family); font-size: 11px; }
  .pane { display: none; flex: 1 1 auto; min-width: 0; min-height: 0; width: 100%; overflow: auto; }
  .pane.active { display: block; }
  .pane::-webkit-scrollbar { width: 11px; height: 11px; }
  .pane::-webkit-scrollbar-track { background: var(--vscode-editor-background); }
  .pane::-webkit-scrollbar-thumb { background: var(--vscode-scrollbarSlider-background, rgba(128,128,128,0.45)); border-radius: 6px; border: 2px solid var(--vscode-editor-background); }
  .pane::-webkit-scrollbar-thumb:hover { background: var(--vscode-scrollbarSlider-hoverBackground, rgba(128,128,128,0.7)); }
  .pane::-webkit-scrollbar-corner { background: var(--vscode-editor-background); }
  #pane-grid table { border-collapse: collapse; width: max-content; min-width: 100%; font-family: var(--vscode-editor-font-family); font-size: 12px; }
  #pane-grid th, #pane-grid td { border: 1px solid var(--vscode-panel-border); padding: 4px 8px; text-align: left; white-space: nowrap; max-width: 420px; overflow: hidden; text-overflow: ellipsis; }
  #pane-grid th { position: sticky; top: 0; background: var(--vscode-sideBar-background); cursor: pointer; user-select: none; z-index: 2; }
  #pane-grid th:hover { background: var(--vscode-list-hoverBackground); }
  #pane-grid tbody tr:hover td { background: var(--vscode-list-hoverBackground); }
  #pane-grid td { cursor: pointer; }
  #pane-timings table { border-collapse: collapse; width: 100%; font-family: var(--vscode-editor-font-family); font-size: 12px; }
  #pane-timings th, #pane-timings td { border: 1px solid var(--vscode-panel-border); padding: 5px 8px; text-align: left; vertical-align: top; }
  #pane-timings th { position: sticky; top: 0; background: var(--vscode-sideBar-background); z-index: 2; white-space: nowrap; }
  #pane-timings td:not(:last-child) { white-space: nowrap; }
  .rn { opacity: 0.55; text-align: right; width: 42px; cursor: default; }
  .dt { font-size: 10px; font-weight: 400; opacity: 0.65; }
  .null { font-style: italic; opacity: 0.5; }
  .msgs { padding: 10px 12px; font-family: var(--vscode-editor-font-family); line-height: 1.5; }
  .msg-error { color: var(--vscode-errorForeground); }
  .msg-warning { color: var(--vscode-editorWarning-foreground, #f59e0b); }
  .plan-wrap { width: max-content; min-width: 100%; padding: 14px; cursor: grab; }
  .plan-wrap.grabbing { cursor: grabbing; user-select: none; }
  .plan-node { display: flex; align-items: flex-start; gap: 16px; width: max-content; }
  .plan-card { flex: 0 0 auto; min-width: 195px; padding: 8px 10px; border-radius: 6px; border: 1px solid var(--vscode-panel-border); background: var(--vscode-sideBar-background); }
  .plan-card.hot { border-color: #f97316; }
  .plan-title { font-weight: 700; }
  .plan-obj { font-family: var(--vscode-editor-font-family); font-size: 11px; opacity: 0.85; margin-top: 2px; }
  .plan-stats, .plan-act { display: flex; justify-content: space-between; font-size: 11px; margin-top: 4px; opacity: 0.85; font-family: var(--vscode-editor-font-family); }
  .plan-children { display: flex; flex-direction: column; gap: 10px; padding-left: 14px; border-left: 2px solid var(--vscode-panel-border); }
  .raw-plan { padding: 12px; overflow: auto; font-family: var(--vscode-editor-font-family); font-size: 11px; }
  .empty { padding: 16px; opacity: 0.7; }
  .timings-bar { padding: 10px 12px; border-bottom: 1px solid var(--vscode-panel-border); display: flex; flex-wrap: wrap; gap: 14px; font-size: 12px; align-items: center; }
  .t-fe { color: #38bdf8; font-weight: 600; }
  .t-se { color: #eab308; font-weight: 600; }
  .t-dq { color: #a855f7; font-weight: 600; }
  .t-warn { color: #f59e0b; font-weight: 700; }
  body.vscode-light .t-fe { color: #0284c7; }
  body.vscode-light .t-se { color: #a16207; }
  body.vscode-light .t-dq { color: #7e22ce; }
  body.vscode-light .t-warn { color: #b45309; }
  .xmsql-pre { margin: 0; white-space: pre-wrap; word-break: break-word; font-size: 11px; font-family: var(--vscode-editor-font-family); cursor: pointer; }
  .xmsql-pre:hover { background: var(--vscode-list-hoverBackground); }
  .dax-plan-sec { padding: 10px 12px; border-top: 1px solid var(--vscode-panel-border); }
  .dax-plan-sec h4 { margin: 0 0 6px; font-size: 12px; }
  .dax-plan-pre { margin: 0; padding: 8px 10px; border: 1px solid var(--vscode-panel-border); border-radius: 4px; background: var(--vscode-editor-background); font-family: var(--vscode-editor-font-family); font-size: 11px; white-space: pre-wrap; overflow: auto; max-height: 320px; }
</style>
</head>
<body>
  <div class="bar">
    <input id="filterBox" class="search" type="text" placeholder="Filter rows…" />
    <button class="btn" data-copy="markdown">Copy MD</button>
    <button class="btn" data-copy="csv">Copy CSV</button>
    <button class="btn" data-copy="json">Copy JSON</button>
    <button class="btn" data-export="xlsx">Export XLSX</button>
    <button class="btn" data-export="csv">Export CSV</button>
    <button class="btn" data-export="parquet">Export Parquet</button>
    ${
      isBottomPanel
        ? `<button class="btn" id="dockToggle" data-dock="popOut" title="Open in full editor tab">Pop Out ↗</button>`
        : `<button class="btn" id="dockToggle" data-dock="dockBottom" title="Move to bottom panel">Dock Bottom ↘</button>`
    }
    <span class="meta" id="metaLabel">${escapeHtml(title)} · ${(payload.execution_ms / 1000).toFixed(2)}s${scannedMb}</span>
  </div>
  <div class="tabs" id="tabBar">
    ${grids
      .map(
        (g, idx) =>
          `<button class="tab${defaultTab === `rs-${idx}` ? " active" : ""}" data-tab="rs-${idx}">Result ${
            idx + 1
          } (${g.total_rows_read.toLocaleString()})</button>`
      )
      .join("")}
    ${
      hasPlan
        ? `<button class="tab${defaultTab === "plan" ? " active" : ""}" data-tab="plan">${
            payload.plan_mode === "actual"
              ? "Actual"
              : payload.plan_mode === "cost_estimated"
              ? "Cost-Estimated"
              : payload.plan_mode === "pipeline"
              ? "Pipeline"
              : payload.plan_mode === "logical"
              ? "Logical"
              : "Estimated"
          } Plan</button>`
        : ""
    }
    ${
      hasDaxPlan
        ? `<button class="tab${defaultTab === "daxplan" ? " active" : ""}" data-tab="daxplan">Query Plan</button>`
        : ""
    }
    ${
      hasDaxTimings
        ? `<button class="tab${defaultTab === "timings" ? " active" : ""}" data-tab="timings">Server Timings${
            payload.server_timings
              ? ` (${payload.server_timings.total_ms}ms · FE ${payload.server_timings.fe_ms}ms / SE ${payload.server_timings.se_ms}ms)`
              : ""
          }</button>`
        : ""
    }
    <button class="tab${defaultTab === "messages" ? " active" : ""}" data-tab="messages">Messages (${
      (payload.messages || []).length
    })</button>
  </div>
  <div id="pane-grid" class="pane${defaultTab.startsWith("rs-") ? " active" : ""}">
    <table><thead id="gridHead"></thead><tbody id="gridBody"></tbody></table>
  </div>
  <div id="pane-plan" class="pane${defaultTab === "plan" ? " active" : ""}">${planHtml}</div>
  ${
    hasDaxPlan
      ? `<div id="pane-daxplan" class="pane${defaultTab === "daxplan" ? " active" : ""}">
          ${
            payload.dax_plan?.raw_physical
              ? `<div class="dax-plan-sec"><h4>Physical Query Plan</h4><pre class="dax-plan-pre">${escapeHtml(payload.dax_plan.raw_physical)}</pre></div>`
              : ""
          }
          ${
            payload.dax_plan?.raw_logical
              ? `<div class="dax-plan-sec"><h4>Logical Query Plan</h4><pre class="dax-plan-pre">${escapeHtml(payload.dax_plan.raw_logical)}</pre></div>`
              : ""
          }
        </div>`
      : ""
  }
  ${
    hasDaxTimings
      ? `<div id="pane-timings" class="pane${defaultTab === "timings" ? " active" : ""}">
          ${
            payload.server_timings
              ? `<div class="timings-bar">
                  <strong>Total: ${payload.server_timings.total_ms} ms</strong>
                  <span class="t-fe">FE: ${payload.server_timings.fe_ms} ms (${payload.server_timings.fe_pct.toFixed(1)}%)</span>
                  <span class="t-se">SE: ${payload.server_timings.se_ms} ms (${payload.server_timings.se_pct.toFixed(1)}%) · CPU ${payload.server_timings.se_cpu_ms} ms (${payload.server_timings.se_parallelism.toFixed(1)}x)</span>
                  <span>${payload.server_timings.se_queries} SE queries (${payload.server_timings.se_cache_hits} cache hits)</span>
                  ${payload.server_timings.dq_queries > 0 ? `<span class="t-dq">DQ: ${payload.server_timings.dq_ms} ms (${payload.server_timings.dq_queries})</span>` : ""}
                  ${payload.server_timings.callback_data_id_count > 0 ? `<strong class="t-warn">⚠ ${payload.server_timings.callback_data_id_count} CALLBACKDATAID</strong>` : ""}
                </div>
                <table>
                  <thead><tr><th>#</th><th>Subclass</th><th>Duration</th><th>CPU</th><th>Par.</th><th>Rows</th><th>Flags</th><th>xmSQL / Query (click to copy)</th></tr></thead>
                  <tbody>
                    ${payload.server_timings.events
                      .map(
                        (ev) => `<tr>
                          <td>${ev.line}</td>
                          <td>${escapeHtml(ev.subclass)}</td>
                          <td><strong>${ev.duration_ms} ms</strong></td>
                          <td>${ev.cpu_ms} ms</td>
                          <td>${ev.parallelism > 0 ? `${ev.parallelism.toFixed(1)}x` : "—"}</td>
                          <td>${ev.estimated_rows != null ? ev.estimated_rows.toLocaleString() : "—"}</td>
                          <td>${ev.cache_hit ? "CACHE " : ""}${ev.has_callback_data_id ? `<span class="t-warn">CALLBACKDATAID</span>` : ""}</td>
                          <td><pre class="xmsql-pre" title="Click to copy xmSQL">${escapeHtml(ev.query_text)}</pre></td>
                        </tr>`
                      )
                      .join("")}
                  </tbody>
                </table>`
              : ""
          }
          ${
            payload.dax_plan?.raw_physical
              ? `<div class="dax-plan-sec"><h4>Physical Query Plan</h4><pre class="dax-plan-pre">${escapeHtml(payload.dax_plan.raw_physical)}</pre></div>`
              : ""
          }
          ${
            payload.dax_plan?.raw_logical
              ? `<div class="dax-plan-sec"><h4>Logical Query Plan</h4><pre class="dax-plan-pre">${escapeHtml(payload.dax_plan.raw_logical)}</pre></div>`
              : ""
          }
        </div>`
      : ""
  }
  <div id="pane-messages" class="pane${defaultTab === "messages" ? " active" : ""}">
    <div class="msgs">${msgsHtml || "Query completed successfully."}</div>
  </div>
  <script nonce="${nonce}">
    const vscode = acquireVsCodeApi();
    const GRIDS = ${safeJsonForScript(clientGrids)};
    const EXEC_META = ${safeJsonForScript(`${title} · ${(payload.execution_ms / 1000).toFixed(2)}s${scannedMb}`)};

    let activeRs = 0;
    let sortCol = -1;
    let sortAsc = true;
    let filterText = "";
    let filterTimer = null;

    const headEl = document.getElementById("gridHead");
    const bodyEl = document.getElementById("gridBody");
    const metaEl = document.getElementById("metaLabel");
    const filterEl = document.getElementById("filterBox");

    // Single delegated click listener for cell copy (zero per-cell listener churn)
    bodyEl.addEventListener("click", (e) => {
      const td = e.target && e.target.closest ? e.target.closest("td[data-copy-val]") : null;
      if (td) {
        vscode.postMessage({ type: "copyCell", text: td.getAttribute("data-copy-val") || "" });
      }
    });

    const timingsPane = document.getElementById("pane-timings");
    if (timingsPane) {
      timingsPane.addEventListener("click", (e) => {
        const pre = e.target && e.target.closest ? e.target.closest(".xmsql-pre") : null;
        if (pre) {
          vscode.postMessage({ type: "copyCell", text: pre.textContent || "" });
        }
      });
    }

    function renderGrid() {
      const g = GRIDS[activeRs];
      if (!g) {
        headEl.innerHTML = "";
        bodyEl.innerHTML = "";
        return;
      }
      const q = filterText.trim().toLowerCase();
      let rows = g.rows.map((r, i) => ({ idx: i + 1, cells: r }));
      if (q) {
        rows = rows.filter((r) => r.cells.some((c) => c !== null && String(c).toLowerCase().includes(q)));
      }
      if (sortCol >= 0) {
        rows.sort((a, b) => {
          const av = a.cells[sortCol];
          const bv = b.cells[sortCol];
          if (av === null && bv === null) return 0;
          if (av === null) return 1;
          if (bv === null) return -1;
          const an = Number(av);
          const bn = Number(bv);
          let cmp = !Number.isNaN(an) && !Number.isNaN(bn) && av.trim() !== "" && bv.trim() !== ""
            ? an - bn
            : String(av).localeCompare(String(bv));
          return sortAsc ? cmp : -cmp;
        });
      }

      headEl.innerHTML = "";
      const trH = document.createElement("tr");
      const thNum = document.createElement("th");
      thNum.className = "rn";
      thNum.textContent = "#";
      trH.appendChild(thNum);
      g.columns.forEach((c, ci) => {
        const th = document.createElement("th");
        const arrow = sortCol === ci ? (sortAsc ? " ▲" : " ▼") : "";
        const nameDiv = document.createElement("div");
        nameDiv.textContent = c.name + arrow;
        const dtDiv = document.createElement("div");
        dtDiv.className = "dt";
        dtDiv.textContent = c.data_type || "";
        th.appendChild(nameDiv);
        th.appendChild(dtDiv);
        th.addEventListener("click", () => {
          if (sortCol === ci) { sortAsc = !sortAsc; } else { sortCol = ci; sortAsc = true; }
          renderGrid();
        });
        trH.appendChild(th);
      });
      headEl.appendChild(trH);

      bodyEl.innerHTML = "";
      const frag = document.createDocumentFragment();
      for (const r of rows) {
        const tr = document.createElement("tr");
        const tdNum = document.createElement("td");
        tdNum.className = "rn";
        tdNum.textContent = String(r.idx);
        tr.appendChild(tdNum);
        for (const val of r.cells) {
          const td = document.createElement("td");
          if (val === null) {
            const sp = document.createElement("span");
            sp.className = "null";
            sp.textContent = "NULL";
            td.appendChild(sp);
            td.title = "NULL (click to copy)";
            td.setAttribute("data-copy-val", "NULL");
          } else {
            td.textContent = val;
            td.title = val + " (click to copy)";
            td.setAttribute("data-copy-val", val);
          }
          tr.appendChild(td);
        }
        frag.appendChild(tr);
      }
      bodyEl.appendChild(frag);
      metaEl.textContent = EXEC_META + " · " + rows.length.toLocaleString() +
        (q ? "/" + g.rows.length.toLocaleString() : "") + " rows × " + g.columns.length + " cols" +
        (g.truncated ? " (truncated)" : "");
    }

    document.querySelectorAll(".tab").forEach((btn) => {
      btn.addEventListener("click", () => {
        document.querySelectorAll(".tab").forEach((t) => t.classList.remove("active"));
        btn.classList.add("active");
        const id = btn.getAttribute("data-tab") || "";
        document.querySelectorAll(".pane").forEach((p) => p.classList.remove("active"));
        if (id.startsWith("rs-")) {
          activeRs = Number(id.slice(3)) || 0;
          sortCol = -1;
          document.getElementById("pane-grid").classList.add("active");
          renderGrid();
        } else if (id === "plan") {
          document.getElementById("pane-plan").classList.add("active");
        } else if (id === "daxplan") {
          const dp = document.getElementById("pane-daxplan");
          if (dp) dp.classList.add("active");
        } else if (id === "timings") {
          const tp = document.getElementById("pane-timings");
          if (tp) tp.classList.add("active");
        } else {
          document.getElementById("pane-messages").classList.add("active");
        }
      });
    });

    filterEl.addEventListener("input", () => {
      filterText = filterEl.value;
      if (filterTimer) clearTimeout(filterTimer);
      filterTimer = setTimeout(renderGrid, 120);
    });

    document.querySelectorAll("button[data-copy]").forEach((btn) => {
      btn.addEventListener("click", () => {
        vscode.postMessage({
          type: "copyGrid",
          format: btn.getAttribute("data-copy"),
          resultSetIndex: activeRs,
        });
      });
    });

    document.querySelectorAll("button[data-export]").forEach((btn) => {
      btn.addEventListener("click", () => {
        vscode.postMessage({
          type: "export",
          format: btn.getAttribute("data-export"),
          resultSetIndex: activeRs,
        });
      });
    });

    const dockBtn = document.getElementById("dockToggle");
    if (dockBtn) {
      dockBtn.addEventListener("click", () => {
        vscode.postMessage({ type: dockBtn.getAttribute("data-dock") });
      });
    }

    if (GRIDS.length > 0) renderGrid();

    const planPane = document.getElementById("pane-plan");
    const planWrap = planPane ? planPane.querySelector(".plan-wrap") : null;
    if (planPane && planWrap) {
      let dragging = false, startX = 0, startY = 0, scrollL = 0, scrollT = 0;
      planWrap.addEventListener("mousedown", (e) => {
        dragging = true;
        planWrap.classList.add("grabbing");
        startX = e.clientX;
        startY = e.clientY;
        scrollL = planPane.scrollLeft;
        scrollT = planPane.scrollTop;
      });
      window.addEventListener("mousemove", (e) => {
        if (!dragging) return;
        planPane.scrollLeft = scrollL - (e.clientX - startX);
        planPane.scrollTop = scrollT - (e.clientY - startY);
      });
      window.addEventListener("mouseup", () => {
        if (!dragging) return;
        dragging = false;
        planWrap.classList.remove("grabbing");
      });
    }
  </script>
</body>
</html>`;
  }
}
