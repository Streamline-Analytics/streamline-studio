import * as crypto from "crypto";
import * as vscode from "vscode";
import { PlanOperator, QueryResultPayload, StreamlineRpcClient } from "./rpcClient";

function escapeHtml(s: string): string {
  return s
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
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

export class ResultsPanelManager {
  private panel: vscode.WebviewPanel | null = null;
  private lastResult: QueryResultPayload | null = null;

  constructor(private readonly rpc: StreamlineRpcClient) {}

  public show(title: string, payload: QueryResultPayload): void {
    this.lastResult = payload;
    if (!this.panel) {
      this.panel = vscode.window.createWebviewPanel(
        "streamline.results",
        `Streamline: ${title}`,
        vscode.ViewColumn.Beside,
        { enableScripts: true, retainContextWhenHidden: true }
      );
      this.panel.onDidDispose(() => {
        this.panel = null;
      });
      this.panel.webview.onDidReceiveMessage(async (msg) => {
        if (msg.type === "export" && this.lastResult?.result_sets?.[0]) {
          const fmt = String(msg.format || "").toLowerCase();
          if (fmt !== "xlsx" && fmt !== "csv" && fmt !== "parquet") {
            vscode.window.showErrorMessage(`Unsupported export format: ${fmt}`);
            return;
          }
          const uri = await vscode.window.showSaveDialog({
            defaultUri: vscode.Uri.file(`query_results.${fmt}`),
            filters: { [fmt.toUpperCase()]: [fmt] },
          });
          if (!uri) return;
          try {
            const count = await this.rpc.call<number>("export_results", {
              grid: this.lastResult.result_sets[0],
              path: uri.fsPath,
              format: fmt,
            });
            vscode.window.showInformationMessage(`Exported ${count.toLocaleString()} rows to ${uri.fsPath}`);
          } catch (e) {
            vscode.window.showErrorMessage(`Export failed: ${e instanceof Error ? e.message : String(e)}`);
          }
        }
      });
    } else {
      this.panel.title = `Streamline: ${title}`;
      this.panel.reveal(vscode.ViewColumn.Beside, true);
    }

    const grid = payload.result_sets?.[0];
    const hasPlan = !!(payload.plan_tree || payload.plan_xml);
    const rowsHtml = grid
      ? grid.rows
          .slice(0, 1000)
          .map(
            (r, idx) =>
              `<tr><td class="rn">${idx + 1}</td>${r
                .map((c) => `<td>${c === null ? '<span class="null">NULL</span>' : escapeHtml(c)}</td>`)
                .join("")}</tr>`
          )
          .join("")
      : "";

    const colsHtml = grid
      ? `<tr><th class="rn">#</th>${grid.columns
          .map((c) => `<th>${escapeHtml(c.name)}<div class="dt">${escapeHtml(c.data_type)}</div></th>`)
          .join("")}</tr>`
      : "";

    const msgsHtml = payload.messages
      .map((m) => `<div class="msg msg-${escapeHtml(m.level)}">${escapeHtml(m.text)}</div>`)
      .join("");

    const planHtml = payload.plan_tree
      ? `<div class="plan-wrap">${renderPlanTree(payload.plan_tree)}</div>`
      : payload.plan_xml
      ? `<pre class="raw-plan">${escapeHtml(payload.plan_xml)}</pre>`
      : `<div class="empty">Run Est. Plan or Act. Plan to view the execution plan.</div>`;

    const scannedMb =
      payload.data_scanned_bytes != null
        ? ` · Scanned ${(payload.data_scanned_bytes / (1024 * 1024)).toFixed(2)} MB`
        : "";

    const nonce = crypto.randomBytes(16).toString("hex");

    this.panel.webview.html = `<!DOCTYPE html>
<html>
<head>
<meta charset="UTF-8" />
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'nonce-${nonce}';" />
<style>
  body { font-family: var(--vscode-font-family); color: var(--vscode-foreground); background: var(--vscode-editor-background); margin: 0; font-size: 12px; }
  .bar { display: flex; align-items: center; gap: 8px; padding: 8px 12px; border-bottom: 1px solid var(--vscode-panel-border); position: sticky; top: 0; background: var(--vscode-editor-background); z-index: 5; }
  .btn { background: var(--vscode-button-secondaryBackground); color: var(--vscode-button-secondaryForeground); border: none; border-radius: 4px; padding: 4px 9px; cursor: pointer; font-size: 11px; }
  .btn:hover { background: var(--vscode-button-secondaryHoverBackground); }
  .meta { margin-left: auto; opacity: 0.8; font-family: var(--vscode-editor-font-family); }
  .section-title { padding: 8px 12px 4px; font-weight: 700; text-transform: uppercase; font-size: 10px; opacity: 0.7; }
  .table-wrap { overflow: auto; max-height: 68vh; }
  table { border-collapse: collapse; width: max-content; min-width: 100%; font-family: var(--vscode-editor-font-family); font-size: 12px; }
  th, td { border: 1px solid var(--vscode-panel-border); padding: 4px 8px; text-align: left; white-space: nowrap; max-width: 420px; overflow: hidden; text-overflow: ellipsis; }
  th { position: sticky; top: 0; background: var(--vscode-sideBar-background); }
  .rn { opacity: 0.6; text-align: right; width: 40px; }
  .dt { font-size: 10px; font-weight: 400; opacity: 0.65; }
  .null { font-style: italic; opacity: 0.55; }
  .msgs { padding: 8px 12px; font-family: var(--vscode-editor-font-family); }
  .msg-error { color: var(--vscode-errorForeground); }
  .plan-wrap { overflow: auto; padding: 14px; }
  .plan-node { display: flex; align-items: flex-start; gap: 16px; }
  .plan-card { min-width: 185px; padding: 8px 10px; border-radius: 6px; border: 1px solid var(--vscode-panel-border); background: var(--vscode-sideBar-background); }
  .plan-card.hot { border-color: #f97316; }
  .plan-title { font-weight: 700; }
  .plan-obj { font-family: var(--vscode-editor-font-family); font-size: 11px; opacity: 0.85; margin-top: 2px; }
  .plan-stats, .plan-act { display: flex; justify-content: space-between; font-size: 11px; margin-top: 4px; opacity: 0.85; font-family: var(--vscode-editor-font-family); }
  .plan-children { display: flex; flex-direction: column; gap: 10px; padding-left: 14px; border-left: 2px solid var(--vscode-panel-border); }
  .raw-plan { padding: 12px; overflow: auto; font-family: var(--vscode-editor-font-family); font-size: 11px; }
  .empty { padding: 16px; opacity: 0.7; }
</style>
</head>
<body>
  <div class="bar">
    ${
      grid
        ? `<button class="btn" data-export="xlsx">Export XLSX</button>
           <button class="btn" data-export="csv">Export CSV</button>
           <button class="btn" data-export="parquet">Export Parquet</button>`
        : ""
    }
    <span class="meta">${(payload.execution_ms / 1000).toFixed(2)}s${
      grid ? ` · ${grid.total_rows_read.toLocaleString()} rows × ${grid.columns.length} cols` : ""
    }${scannedMb}</span>
  </div>
  ${
    hasPlan
      ? `<div class="section-title">${payload.plan_mode === "actual" ? "Actual" : "Estimated"} Execution Plan</div>${planHtml}`
      : ""
  }
  ${
    grid
      ? `<div class="section-title">Results</div><div class="table-wrap"><table><thead>${colsHtml}</thead><tbody>${rowsHtml}</tbody></table></div>`
      : ""
  }
  <div class="section-title">Messages</div>
  <div class="msgs">${msgsHtml || "Done."}</div>
  <script nonce="${nonce}">
    const vscode = acquireVsCodeApi();
    document.querySelectorAll('button[data-export]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const format = btn.getAttribute('data-export');
        if (format) vscode.postMessage({ type: 'export', format });
      });
    });
  </script>
</body>
</html>`;
  }
}
