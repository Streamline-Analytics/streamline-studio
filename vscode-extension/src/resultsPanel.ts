import * as crypto from "crypto";
import * as vscode from "vscode";
import { PlanOperator, QueryResultPayload, ResultSetGrid, StreamlineRpcClient } from "./rpcClient";

function escapeHtml(s: string): string {
  return s
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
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

function gridToCsv(grid: ResultSetGrid): string {
  const q = (v: string | null) => {
    if (v === null) return "";
    if (/[",\r\n]/.test(v)) return `"${v.replace(/"/g, '""')}"`;
    return v;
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
        { enableScripts: true, retainContextWhenHidden: true, localResourceRoots: [] }
      );
      this.panel.onDidDispose(() => {
        this.panel = null;
      });
      this.panel.webview.onDidReceiveMessage(async (msg) => {
        const rsIdx = Math.max(0, Number(msg.resultSetIndex ?? 0));
        const grid = this.lastResult?.result_sets?.[rsIdx];

        if (msg.type === "copyCell") {
          await vscode.env.clipboard.writeText(String(msg.text ?? ""));
          vscode.window.setStatusBarMessage("Copied cell value to clipboard", 1800);
          return;
        }
        if (msg.type === "copyGrid" && grid) {
          const fmt = String(msg.format || "markdown");
          const out =
            fmt === "csv"
              ? gridToCsv(grid)
              : fmt === "json"
              ? gridToJson(grid)
              : gridToMarkdown(grid);
          await vscode.env.clipboard.writeText(out);
          vscode.window.showInformationMessage(
            `Copied ${grid.rows.length.toLocaleString()} rows as ${fmt.toUpperCase()}.`
          );
          return;
        }
        if (msg.type === "export" && grid) {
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
    } else {
      this.panel.title = `Streamline: ${title}`;
      this.panel.reveal(vscode.ViewColumn.Beside, true);
    }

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
      .map((m) => `<div class="msg msg-${escapeHtml(m.level)}">${escapeHtml(m.text)}</div>`)
      .join("");

    // Cap in-browser interactive grid rows to 2000 for snappy filter/sort; full rows still export via RPC
    const clientGrids = grids.map((g) => ({
      columns: g.columns,
      rows: g.rows.slice(0, 2000),
      total_rows_read: g.total_rows_read,
      truncated: g.truncated || g.rows.length > 2000,
    }));

    const nonce = crypto.randomBytes(16).toString("hex");
    const defaultTab = hasPlan && grids.length === 0 ? "plan" : grids.length > 0 ? "rs-0" : "messages";

    this.panel.webview.html = `<!DOCTYPE html>
<html>
<head>
<meta charset="UTF-8" />
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}'; script-src 'nonce-${nonce}';" />
<style nonce="${nonce}">
  * { box-sizing: border-box; }
  body { font-family: var(--vscode-font-family); color: var(--vscode-foreground); background: var(--vscode-editor-background); margin: 0; font-size: 12px; display: flex; flex-direction: column; height: 100vh; }
  .bar { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; padding: 7px 10px; border-bottom: 1px solid var(--vscode-panel-border); background: var(--vscode-sideBar-background); }
  .tabs { display: flex; align-items: center; gap: 4px; padding: 5px 10px; border-bottom: 1px solid var(--vscode-panel-border); background: var(--vscode-editor-background); }
  .tab { background: transparent; color: var(--vscode-foreground); border: 1px solid transparent; border-radius: 4px; padding: 3px 9px; cursor: pointer; font-size: 11px; opacity: 0.78; }
  .tab.active { background: var(--vscode-button-secondaryBackground); color: var(--vscode-button-secondaryForeground); opacity: 1; font-weight: 600; border-color: var(--vscode-panel-border); }
  .btn { background: var(--vscode-button-secondaryBackground); color: var(--vscode-button-secondaryForeground); border: none; border-radius: 4px; padding: 4px 8px; cursor: pointer; font-size: 11px; }
  .btn:hover { background: var(--vscode-button-secondaryHoverBackground); }
  .search { background: var(--vscode-input-background); color: var(--vscode-input-foreground); border: 1px solid var(--vscode-input-border, var(--vscode-panel-border)); border-radius: 4px; padding: 3px 8px; font-size: 11px; width: 190px; }
  .meta { margin-left: auto; opacity: 0.8; font-family: var(--vscode-editor-font-family); font-size: 11px; }
  .pane { display: none; flex: 1; overflow: auto; }
  .pane.active { display: block; }
  table { border-collapse: collapse; width: max-content; min-width: 100%; font-family: var(--vscode-editor-font-family); font-size: 12px; }
  th, td { border: 1px solid var(--vscode-panel-border); padding: 4px 8px; text-align: left; white-space: nowrap; max-width: 420px; overflow: hidden; text-overflow: ellipsis; }
  th { position: sticky; top: 0; background: var(--vscode-sideBar-background); cursor: pointer; user-select: none; z-index: 2; }
  th:hover { background: var(--vscode-list-hoverBackground); }
  tbody tr:hover td { background: var(--vscode-list-hoverBackground); }
  td { cursor: pointer; }
  .rn { opacity: 0.55; text-align: right; width: 42px; cursor: default; }
  .dt { font-size: 10px; font-weight: 400; opacity: 0.65; }
  .null { font-style: italic; opacity: 0.5; }
  .msgs { padding: 10px 12px; font-family: var(--vscode-editor-font-family); line-height: 1.5; }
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
    <input id="filterBox" class="search" type="text" placeholder="Filter rows…" />
    <button class="btn" data-copy="markdown">Copy MD</button>
    <button class="btn" data-copy="csv">Copy CSV</button>
    <button class="btn" data-copy="json">Copy JSON</button>
    <button class="btn" data-export="xlsx">Export XLSX</button>
    <button class="btn" data-export="csv">Export CSV</button>
    <button class="btn" data-export="parquet">Export Parquet</button>
    <span class="meta" id="metaLabel">${(payload.execution_ms / 1000).toFixed(2)}s${scannedMb}</span>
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
            payload.plan_mode === "actual" ? "Actual" : "Estimated"
          } Plan</button>`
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
  <div id="pane-messages" class="pane${defaultTab === "messages" ? " active" : ""}">
    <div class="msgs">${msgsHtml || "Query completed successfully."}</div>
  </div>
  <script nonce="${nonce}">
    const vscode = acquireVsCodeApi();
    const GRIDS = ${safeJsonForScript(clientGrids)};
    const EXEC_META = ${safeJsonForScript(`${(payload.execution_ms / 1000).toFixed(2)}s${scannedMb}`)};

    let activeRs = 0;
    let sortCol = -1;
    let sortAsc = true;
    let filterText = "";

    const headEl = document.getElementById("gridHead");
    const bodyEl = document.getElementById("gridBody");
    const metaEl = document.getElementById("metaLabel");
    const filterEl = document.getElementById("filterBox");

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
            td.addEventListener("click", () => vscode.postMessage({ type: "copyCell", text: "NULL" }));
          } else {
            td.textContent = val;
            td.title = val + " (click to copy)";
            td.addEventListener("click", () => vscode.postMessage({ type: "copyCell", text: val }));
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
        } else {
          document.getElementById("pane-messages").classList.add("active");
        }
      });
    });

    filterEl.addEventListener("input", () => {
      filterText = filterEl.value;
      renderGrid();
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

    if (GRIDS.length > 0) renderGrid();
  </script>
</body>
</html>`;
  }
}
