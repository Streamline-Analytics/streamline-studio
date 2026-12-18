import * as crypto from "crypto";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";
import {
  ActivitySession,
  AllQueriesEvent,
  BenchmarkReport,
  ConnectionProfile,
  DiffReport,
  ErGraph,
  StreamlineRpcClient,
  TableProfileReport,
  VertiPaqReport,
} from "./rpcClient";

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

function safeDiffStatusClass(status: unknown): string {
  const s = String(status ?? "").toLowerCase();
  if (s === "same" || s === "added" || s === "modified" || s === "removed") {
    return `st-${s}`;
  }
  return "st-same";
}

function baseStyle(nonce: string, extraCss = ""): string {
  return `<style nonce="${nonce}">
    * { box-sizing: border-box; }
    body { font-family: var(--vscode-font-family); color: var(--vscode-foreground); background: var(--vscode-editor-background); margin: 0; padding: 14px; font-size: 12px; }
    .hdr { display: flex; align-items: center; gap: 10px; margin-bottom: 12px; padding-bottom: 8px; border-bottom: 1px solid var(--vscode-panel-border); flex-wrap: wrap; }
    .hdr h2 { margin: 0; font-size: 14px; }
    .pill { background: var(--vscode-badge-background); color: var(--vscode-badge-foreground); padding: 2px 8px; border-radius: 10px; font-size: 11px; }
    .btn { background: var(--vscode-button-secondaryBackground); color: var(--vscode-button-secondaryForeground); border: none; border-radius: 4px; padding: 4px 9px; cursor: pointer; font-size: 11px; }
    .btn:hover { background: var(--vscode-button-secondaryHoverBackground); }
    .btn-danger { background: #dc2626; color: #fff; }
    .spacer { margin-left: auto; }
    table { border-collapse: collapse; width: 100%; font-family: var(--vscode-editor-font-family); font-size: 11.5px; margin-top: 8px; }
    th, td { border: 1px solid var(--vscode-panel-border); padding: 5px 8px; text-align: left; vertical-align: top; }
    th { background: var(--vscode-sideBar-background); position: sticky; top: 0; }
    .bar-bg { width: 80px; height: 6px; background: var(--vscode-panel-border); border-radius: 3px; overflow: hidden; display: inline-block; vertical-align: middle; margin-right: 6px; }
    .bar-fill { height: 100%; background: #f59e0b; }
    .bar-fill.ok { background: #10b981; }
    .bar-fill.bad { background: #ef4444; }
    .chip { display: inline-block; background: var(--vscode-sideBar-background); border: 1px solid var(--vscode-panel-border); border-radius: 4px; padding: 1px 5px; margin: 1px 3px 1px 0; font-size: 10.5px; }
    .st-same { color: #10b981; }
    .st-added { color: #3b82f6; font-weight: 700; }
    .st-modified { color: #f59e0b; font-weight: 700; }
    .st-removed { color: #ef4444; font-weight: 700; }
    pre { background: var(--vscode-sideBar-background); border: 1px solid var(--vscode-panel-border); padding: 10px; border-radius: 6px; overflow: auto; font-size: 11px; max-height: 45vh; }
    h3 { margin: 14px 0 6px; font-size: 12px; text-transform: uppercase; opacity: 0.78; }
    .cards { display: grid; grid-template-columns: repeat(auto-fill, minmax(220px, 1fr)); gap: 8px; margin-top: 8px; }
    .card { border: 1px solid var(--vscode-panel-border); border-radius: 6px; padding: 8px 10px; background: var(--vscode-sideBar-background); }
    .card-title { font-weight: 700; margin-bottom: 4px; font-family: var(--vscode-editor-font-family); }
    .muted { opacity: 0.7; font-size: 11px; }
    ${extraCss}
  </style>`;
}

export function showProfilePanel(report: TableProfileReport): void {
  const panel = vscode.window.createWebviewPanel(
    "streamline.profiler",
    shortTabTitle("Profile", report.title),
    vscode.ViewColumn.Beside,
    { enableScripts: false, localResourceRoots: [] }
  );
  const nonce = crypto.randomBytes(16).toString("hex");
  const barWidthCss: string[] = [];
  const rowsHtml = report.columns
    .map((c, idx) => {
      const cls = c.null_pct === 0 ? "ok" : c.null_pct >= 50 ? "bad" : "";
      const pctW = Math.min(100, Math.max(0, Math.round(c.null_pct)));
      barWidthCss.push(`.bw-${idx} { width: ${pctW}%; }`);
      const tops = (c.top_values || [])
        .map((t) => `<span class="chip">${escapeHtml(t.value)} (${t.count})</span>`)
        .join("");
      const stats = [
        c.min_val != null ? `min: ${escapeHtml(c.min_val)}` : "",
        c.max_val != null ? `max: ${escapeHtml(c.max_val)}` : "",
        c.avg_val != null ? `avg: ${c.avg_val.toFixed(2)}` : "",
      ]
        .filter(Boolean)
        .join(" · ");
      return `<tr>
        <td><strong>${escapeHtml(c.name)}</strong><div class="muted">${escapeHtml(c.data_type)}</div></td>
        <td><div class="bar-bg"><div class="bar-fill ${cls} bw-${idx}"></div></div>${c.null_pct.toFixed(1)}% (${c.null_count})</td>
        <td>${c.distinct_count.toLocaleString()}</td>
        <td>${stats || `<span class="muted">len ${c.min_len}–${c.max_len}</span>`}</td>
        <td>${tops || '<span class="muted">—</span>'}</td>
      </tr>`;
    })
    .join("");

  panel.webview.html = `<!DOCTYPE html><html><head><meta charset="UTF-8" />
    <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}';" />
    ${baseStyle(nonce, barWidthCss.join("\n"))}
  </head><body>
    <div class="hdr">
      <h2>Table Profile: ${escapeHtml(report.title)}</h2>
      <span class="pill">${report.row_count.toLocaleString()} sampled rows${report.truncated ? " (capped)" : ""}</span>
      <span class="pill">${report.column_count} columns</span>
    </div>
    <table>
      <thead><tr><th>Column</th><th>Null %</th><th>Distinct</th><th>Min / Max / Avg</th><th>Top Values</th></tr></thead>
      <tbody>${rowsHtml}</tbody>
    </table>
  </body></html>`;
}

export function showLineagePanel(title: string, graph: ErGraph): void {
  const panel = vscode.window.createWebviewPanel(
    "streamline.lineage",
    shortTabTitle("Lineage", title),
    vscode.ViewColumn.Beside,
    { enableScripts: true, localResourceRoots: [] }
  );
  panel.webview.onDidReceiveMessage(async (msg) => {
    if (!msg || typeof msg !== "object") return;
    if (msg.type === "copyMermaid") {
      const code = msg.kind === "er" ? graph.mermaid_er : graph.mermaid_lineage;
      await vscode.env.clipboard.writeText(code || "");
      vscode.window.showInformationMessage("Copied Mermaid diagram to clipboard.");
    } else if (msg.type === "openMermaid") {
      const rawCode = (msg.kind === "er" ? graph.mermaid_er : graph.mermaid_lineage) || "";
      const safeCode = rawCode.replace(/`{3,}/g, "'''");
      const doc = await vscode.workspace.openTextDocument({
        language: "markdown",
        content: `# ${title}\n\n\`\`\`mermaid\n${safeCode}\n\`\`\`\n`,
      });
      await vscode.window.showTextDocument(doc);
    }
  });

  const nonce = crypto.randomBytes(16).toString("hex");
  const edgesRows = graph.edges
    .map(
      (e) =>
        `<tr><td>${escapeHtml(e.from_id)}</td><td><span class="pill">${escapeHtml(
          e.kind
        )}</span></td><td>${escapeHtml(e.to_id)}</td><td>${escapeHtml(e.label)}</td></tr>`
    )
    .join("");
  const nodesCards = graph.nodes
    .map(
      (n) => `<div class="card">
        <div class="card-title">${escapeHtml(n.schema)}.${escapeHtml(n.name)} <span class="pill">${escapeHtml(
        n.kind
      )}</span></div>
        <div class="muted">${n.columns.length} columns${
        n.columns.filter((c) => c.is_primary_key).length > 0
          ? ` · PK: ${escapeHtml(
              n.columns
                .filter((c) => c.is_primary_key)
                .map((c) => c.name)
                .join(", ")
            )}`
          : ""
      }</div>
      </div>`
    )
    .join("");

  panel.webview.html = `<!DOCTYPE html><html><head><meta charset="UTF-8" />
    <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}'; script-src 'nonce-${nonce}';" />
    ${baseStyle(nonce)}
  </head><body>
    <div class="hdr">
      <h2>ER &amp; View Lineage: ${escapeHtml(title)}</h2>
      <span class="pill">${graph.nodes.length} objects</span>
      <span class="pill">${graph.edges.length} links</span>
      <span class="spacer"></span>
      <button class="btn" data-action="copy" data-kind="lineage">Copy Lineage Mermaid</button>
      <button class="btn" data-action="copy" data-kind="er">Copy ER Mermaid</button>
      <button class="btn" data-action="open" data-kind="lineage">Open as Markdown</button>
    </div>
    <h3>Dependencies &amp; Relationships (${graph.edges.length})</h3>
    ${
      graph.edges.length > 0
        ? `<table><thead><tr><th>From</th><th>Type</th><th>To</th><th>Detail</th></tr></thead><tbody>${edgesRows}</tbody></table>`
        : `<div class="muted">No FK or view lineage edges found in scope.</div>`
    }
    <h3>Objects (${graph.nodes.length})</h3>
    <div class="cards">${nodesCards}</div>
    <h3>Mermaid View Lineage</h3>
    <pre>${escapeHtml(graph.mermaid_lineage || "(empty)")}</pre>
    <h3>Mermaid ER Diagram</h3>
    <pre>${escapeHtml(graph.mermaid_er || "(empty)")}</pre>
    <script nonce="${nonce}">
      const vscode = acquireVsCodeApi();
      document.querySelectorAll("button[data-action]").forEach((b) => {
        b.addEventListener("click", () => {
          vscode.postMessage({
            type: b.getAttribute("data-action") === "open" ? "openMermaid" : "copyMermaid",
            kind: b.getAttribute("data-kind"),
          });
        });
      });
    </script>
  </body></html>`;
}

export function showDiffPanel(title: string, report: DiffReport): void {
  const panel = vscode.window.createWebviewPanel(
    "streamline.diff",
    shortTabTitle("Diff", title),
    vscode.ViewColumn.Beside,
    { enableScripts: true, localResourceRoots: [] }
  );
  panel.webview.onDidReceiveMessage(async (msg) => {
    if (!msg || typeof msg !== "object") return;
    if (msg.type === "openMigration") {
      const doc = await vscode.workspace.openTextDocument({
        language: "sql",
        content: report.migration_sql || "-- Schemas match!\n",
      });
      await vscode.window.showTextDocument(doc);
    }
  });

  const nonce = crypto.randomBytes(16).toString("hex");
  const schemaRows = report.schema_diffs
    .map(
      (c) => `<tr>
        <td><strong>${escapeHtml(c.column)}</strong></td>
        <td class="${safeDiffStatusClass(c.status)}">${escapeHtml(String(c.status || "").toUpperCase())}</td>
        <td>${escapeHtml(c.source_type || "—")}${c.source_nullable === false ? " NOT NULL" : ""}</td>
        <td>${escapeHtml(c.target_type || "—")}${c.target_nullable === false ? " NOT NULL" : ""}</td>
      </tr>`
    )
    .join("");
  const cellRows = report.changed_cells
    .slice(0, 200)
    .map(
      (c) => `<tr>
        <td>${escapeHtml(c.key)}</td>
        <td>${escapeHtml(c.column)}</td>
        <td>${c.source_val == null ? "<em>NULL</em>" : escapeHtml(c.source_val)}</td>
        <td>${c.target_val == null ? "<em>NULL</em>" : escapeHtml(c.target_val)}</td>
      </tr>`
    )
    .join("");

  panel.webview.html = `<!DOCTYPE html><html><head><meta charset="UTF-8" />
    <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}'; script-src 'nonce-${nonce}';" />
    ${baseStyle(nonce)}
  </head><body>
    <div class="hdr">
      <h2>Schema &amp; Data Diff: ${escapeHtml(title)}</h2>
      <span class="pill">Src: ${report.source_row_count.toLocaleString()}</span>
      <span class="pill">Tgt: ${report.target_row_count.toLocaleString()}</span>
      <span class="pill">Matched: ${report.matched_rows.toLocaleString()}</span>
      <span class="spacer"></span>
      <button class="btn" id="openMig">Open Migration SQL</button>
    </div>
    <h3>Schema Comparison (${report.schema_diffs.length} columns)</h3>
    <table>
      <thead><tr><th>Column</th><th>Status</th><th>Source Type</th><th>Target Type</th></tr></thead>
      <tbody>${schemaRows}</tbody>
    </table>
    <h3>Data Diff (Key: ${escapeHtml(report.key_columns_used.join(", ") || "none")})</h3>
    <div class="muted">Only in Source: ${report.only_in_source_keys.length} · Only in Target: ${
    report.only_in_target_keys.length
  } · Changed Cells: ${report.changed_cells.length}</div>
    ${
      report.changed_cells.length > 0
        ? `<table><thead><tr><th>Key</th><th>Column</th><th>Source</th><th>Target</th></tr></thead><tbody>${cellRows}</tbody></table>`
        : ""
    }
    <h3>Generated Migration SQL</h3>
    <pre>${escapeHtml(report.migration_sql || "-- No schema differences found.")}</pre>
    <script nonce="${nonce}">
      const vscode = acquireVsCodeApi();
      document.getElementById("openMig").addEventListener("click", () => vscode.postMessage({ type: "openMigration" }));
    </script>
  </body></html>`;
}

export async function showActivityPanel(
  rpc: StreamlineRpcClient,
  conn: ConnectionProfile,
  database: string
): Promise<void> {
  const panel = vscode.window.createWebviewPanel(
    "streamline.activity",
    shortTabTitle("Activity", conn.name),
    vscode.ViewColumn.Beside,
    { enableScripts: true, localResourceRoots: [] }
  );

  let disposed = false;
  let activeSessionIds = new Set<string>();
  panel.onDidDispose(() => {
    disposed = true;
  });

  const render = async () => {
    const sessions = await rpc.call<ActivitySession[]>("list_activity", {
      profile: conn,
      database: database || conn.database || null,
    });
    if (disposed) return;
    activeSessionIds = new Set(sessions.map((s) => String(s.session_id)));

    const nonce = crypto.randomBytes(16).toString("hex");
    const rows = sessions
      .map(
        (s) => `<tr>
          <td>${escapeHtml(s.session_id)}</td>
          <td>${escapeHtml(s.status)}</td>
          <td>${escapeHtml(s.login_name)}</td>
          <td>${escapeHtml(s.database_name)}</td>
          <td>${((Number(s.elapsed_ms) || 0) / 1000).toFixed(1)}s</td>
          <td>${escapeHtml(s.wait_type || "—")}</td>
          <td><code>${escapeHtml(String(s.sql_text ?? "").slice(0, 180))}</code></td>
          <td><button class="btn btn-danger" data-kill="${escapeHtml(s.session_id)}">Kill</button></td>
        </tr>`
      )
      .join("");
    panel.webview.html = `<!DOCTYPE html><html><head><meta charset="UTF-8" />
      <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}'; script-src 'nonce-${nonce}';" />
      ${baseStyle(nonce)}
    </head><body>
      <div class="hdr">
        <h2>Activity Monitor: ${escapeHtml(conn.name)}</h2>
        <span class="pill">${sessions.length} active</span>
        <span class="spacer"></span>
        <button class="btn" id="refreshBtn">Refresh</button>
      </div>
      ${
        sessions.length > 0
          ? `<table><thead><tr><th>Session</th><th>Status</th><th>Login</th><th>DB</th><th>Elapsed</th><th>Wait</th><th>SQL</th><th></th></tr></thead><tbody>${rows}</tbody></table>`
          : `<div class="muted">No active sessions reported.</div>`
      }
      <script nonce="${nonce}">
        const vscode = acquireVsCodeApi();
        document.getElementById("refreshBtn").addEventListener("click", () => vscode.postMessage({ type: "refresh" }));
        document.querySelectorAll("button[data-kill]").forEach((b) => {
          b.addEventListener("click", () => vscode.postMessage({ type: "kill", sessionId: b.getAttribute("data-kill") }));
        });
      </script>
    </body></html>`;
  };

  panel.webview.onDidReceiveMessage(async (msg) => {
    if (!msg || typeof msg !== "object" || disposed) return;
    if (msg.type === "refresh") {
      try {
        await render();
      } catch (err) {
        vscode.window.showErrorMessage(
          `Activity refresh failed: ${err instanceof Error ? err.message : String(err)}`
        );
      }
    } else if (msg.type === "kill" && typeof msg.sessionId === "string") {
      const sid = msg.sessionId.trim();
      if (!activeSessionIds.has(sid)) {
        vscode.window.showWarningMessage(`Refused kill for unknown session '${sid}'.`);
        return;
      }
      const ok = await vscode.window.showWarningMessage(
        `Kill session ${sid} on ${conn.name}?`,
        { modal: true },
        "Kill Session"
      );
      if (ok === "Kill Session") {
        try {
          await rpc.call("kill_session", {
            profile: conn,
            database: database || conn.database || null,
            sessionId: sid,
          });
          vscode.window.showInformationMessage(`Killed session ${sid}.`);
          await render();
        } catch (err) {
          vscode.window.showErrorMessage(
            `Kill session failed: ${err instanceof Error ? err.message : String(err)}`
          );
        }
      }
    }
  });

  await render();
}

function fmtBytesMb(bytes: number): string {
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${bytes} B`;
}

function safeTsvCell(v: unknown): string {
  const s = String(v ?? "").replace(/[\t\r\n]+/g, " ");
  return /^[=+\-@]/.test(s) ? `'${s}` : s;
}

export async function openVertiPaqPanel(
  conn: ConnectionProfile,
  database: string,
  rpc: StreamlineRpcClient
): Promise<void> {
  const panel = vscode.window.createWebviewPanel(
    "streamline.vertipaq",
    shortTabTitle("VertiPaq", database || conn.database || conn.name),
    vscode.ViewColumn.Beside,
    { enableScripts: true, retainContextWhenHidden: true, localResourceRoots: [] }
  );

  let lastReport: VertiPaqReport | null = null;
  let disposed = false;
  panel.onDidDispose(() => {
    disposed = true;
  });

  const showLoading = (msg = "Running VertiPaq Analyzer...") => {
    const nonce = crypto.randomBytes(16).toString("hex");
    panel.webview.html = `<!DOCTYPE html><html><head><meta charset="UTF-8" />
      <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}';" />
      ${baseStyle(nonce)}
    </head><body>
      <div class="hdr"><h2>VertiPaq Analyzer: ${escapeHtml(database || conn.database || conn.name)}</h2></div>
      <div class="muted">${escapeHtml(msg)}</div>
    </body></html>`;
  };

  const showError = (errMsg: string) => {
    const nonce = crypto.randomBytes(16).toString("hex");
    panel.webview.html = `<!DOCTYPE html><html><head><meta charset="UTF-8" />
      <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}'; script-src 'nonce-${nonce}';" />
      ${baseStyle(nonce, ".err-box { padding: 10px 12px; border: 1px solid var(--vscode-errorForeground); border-radius: 6px; color: var(--vscode-errorForeground); margin-bottom: 10px; }")}
    </head><body>
      <div class="hdr">
        <h2>VertiPaq Analyzer: ${escapeHtml(database || conn.database || conn.name)}</h2>
        <span class="spacer"></span>
        <button class="btn" id="retryBtn">Retry</button>
      </div>
      <div class="err-box">${escapeHtml(errMsg)}</div>
      <script nonce="${nonce}">
        const vscode = acquireVsCodeApi();
        document.getElementById("retryBtn").addEventListener("click", () => vscode.postMessage({ type: "refresh" }));
      </script>
    </body></html>`;
  };

  const render = async (withDataStats = false, exportPath?: string) => {
    showLoading(exportPath ? "Exporting .vpax archive..." : "Collecting VertiPaq DMV / INFO.VIEW metrics...");
    let rep: VertiPaqReport;
    try {
      rep = await rpc.call<VertiPaqReport>("dax_vertipaq", {
        profile: conn,
        database: database || conn.database || "",
        withDataStats,
        exportVpaxPath: exportPath || "",
      });
    } catch (err) {
      if (!disposed) {
        showError(err instanceof Error ? err.message : String(err));
      }
      throw err;
    }
    if (disposed) return;
    lastReport = rep;
    const nonce = crypto.randomBytes(16).toString("hex");

    const tableRows = rep.tables
      .map(
        (t) =>
          `<tr><td><strong>${escapeHtml(t.table_name)}</strong></td><td>${t.row_count.toLocaleString()}</td><td>${t.columns_count}</td><td>${fmtBytesMb(t.data_size_bytes)}</td><td>${fmtBytesMb(t.dictionary_size_bytes)}</td><td>${fmtBytesMb(t.hierarchy_size_bytes)}</td><td><strong>${fmtBytesMb(t.total_size_bytes)}</strong></td><td>${t.pct_of_model.toFixed(1)}%</td><td>${t.ri_violations > 0 ? t.ri_violations.toLocaleString() : "0"}</td></tr>`
      )
      .join("");

    const colRows = rep.columns
      .slice(0, 300)
      .map(
        (c) =>
          `<tr><td>${escapeHtml(c.table_name)}</td><td><strong>${escapeHtml(c.column_name)}</strong></td><td>${escapeHtml(c.data_type)}</td><td>${escapeHtml(c.encoding)}</td><td>${c.cardinality.toLocaleString()}</td><td><strong>${fmtBytesMb(c.total_size_bytes)}</strong></td><td>${c.pct_of_model.toFixed(1)}%</td></tr>`
      )
      .join("");

    const relRows = rep.relationships
      .map(
        (r) =>
          `<tr><td>${escapeHtml(r.from_table)}.${escapeHtml(r.from_column)}</td><td>${escapeHtml(r.to_table)}.${escapeHtml(r.to_column)}</td><td>${r.is_active ? "Active" : "Inactive"}</td><td>${escapeHtml(r.cross_filtering)}</td><td>${r.from_cardinality.toLocaleString()} → ${r.to_cardinality.toLocaleString()}</td><td>${r.missing_keys > 0 ? r.missing_keys.toLocaleString() : "0"}</td></tr>`
      )
      .join("");

    const diagRows = rep.diagnostics
      .map(
        (d) =>
          `<div class="diag-card"><strong>[${escapeHtml(d.severity.toUpperCase())}] ${escapeHtml(d.category)}: ${escapeHtml(d.object)}</strong><div class="diag-msg">${escapeHtml(d.message)}</div><div class="muted diag-msg">Fix: ${escapeHtml(d.recommendation)}</div></div>`
      )
      .join("");

    const extraCss = `
      .diag-card { padding: 8px 10px; border: 1px solid var(--vscode-panel-border); border-radius: 6px; margin-bottom: 6px; }
      .diag-msg { margin-top: 3px; }
      .sec-gap { margin-top: 16px; }
      .mb-12 { margin-bottom: 12px; }
      .pro-note { padding: 8px 10px; border: 1px solid var(--vscode-panel-border); border-radius: 6px; margin-bottom: 12px; font-size: 12px; }
    `;

    panel.webview.html = `<!DOCTYPE html><html><head><meta charset="UTF-8" />
      <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}'; script-src 'nonce-${nonce}';" />
      ${baseStyle(nonce, extraCss)}
    </head><body>
      <div class="hdr">
        <h2>VertiPaq Analyzer: ${escapeHtml(rep.summary.model_name)}</h2>
        <span class="pill">${!rep.summary.dmv_only && rep.summary.total_size_bytes === 0 ? "REST Metadata" : fmtBytesMb(rep.summary.total_size_bytes)}</span>
        <span class="pill">${rep.summary.table_count} tables · ${rep.summary.column_count} cols · ${rep.summary.measure_count} measures · ${rep.summary.relationship_count} rels</span>
        <span class="pill">${rep.summary.collection_ms} ms</span>
        <span class="spacer"></span>
        <button class="btn" id="copyTsvBtn">Copy TSV</button>
        <button class="btn" id="exportVpaxBtn">Export .vpax</button>
        <button class="btn" id="refreshBtn">Refresh</button>
      </div>
      ${
        !rep.summary.dmv_only && rep.summary.total_size_bytes === 0
          ? `<div class="pro-note"><strong>Power BI REST Metadata Mode (Pro / Non-XMLA):</strong> Tables, columns, measures, relationships, and schema diagnostics loaded via <code>INFO.VIEW.*()</code>. Memory byte sizes require Fabric / Premium / PPU XMLA or Local Power BI Desktop.</div>`
          : ""
      }
      <h3>Diagnostics (${rep.diagnostics.length})</h3>
      ${diagRows || `<div class="muted mb-12">No major VertiPaq bloat warnings detected.</div>`}
      <h3>Tables (${rep.tables.length})</h3>
      <table><thead><tr><th>Table</th><th>Rows</th><th>Cols</th><th>Data</th><th>Dict</th><th>Hier</th><th>Total</th><th>% Model</th><th>RI Viol.</th></tr></thead><tbody>${tableRows}</tbody></table>
      <h3 class="sec-gap">Top Columns (${Math.min(rep.columns.length, 300)} / ${rep.columns.length})</h3>
      <table><thead><tr><th>Table</th><th>Column</th><th>Type</th><th>Encoding</th><th>Cardinality</th><th>Total</th><th>% Model</th></tr></thead><tbody>${colRows}</tbody></table>
      <h3 class="sec-gap">Relationships (${rep.relationships.length})</h3>
      ${
        rep.relationships.length > 0
          ? `<table><thead><tr><th>From</th><th>To</th><th>State</th><th>Cross-Filter</th><th>Cardinality</th><th>Missing Keys</th></tr></thead><tbody>${relRows}</tbody></table>`
          : `<div class="muted">No relationships reported.</div>`
      }
      <script nonce="${nonce}">
        const vscode = acquireVsCodeApi();
        document.getElementById("refreshBtn").addEventListener("click", () => vscode.postMessage({ type: "refresh" }));
        document.getElementById("copyTsvBtn").addEventListener("click", () => vscode.postMessage({ type: "copyTsv" }));
        document.getElementById("exportVpaxBtn").addEventListener("click", () => vscode.postMessage({ type: "exportVpax" }));
      </script>
    </body></html>`;
  };

  panel.webview.onDidReceiveMessage(async (msg) => {
    if (!msg || typeof msg !== "object" || disposed) return;
    try {
      if (msg.type === "refresh") {
        await render(false);
      } else if (msg.type === "copyTsv" && lastReport) {
        const lines = [
          "Table\tColumn\tType\tEncoding\tCardinality\tTotalBytes\t%Model",
          ...lastReport.columns.map(
            (c) =>
              `${safeTsvCell(c.table_name)}\t${safeTsvCell(c.column_name)}\t${safeTsvCell(c.data_type)}\t${safeTsvCell(c.encoding)}\t${c.cardinality}\t${c.total_size_bytes}\t${c.pct_of_model}%`
          ),
        ];
        await vscode.env.clipboard.writeText(lines.join("\n"));
        vscode.window.showInformationMessage(`Copied ${lastReport.columns.length} columns to clipboard (TSV).`);
      } else if (msg.type === "exportVpax") {
        const safeName = (database || conn.database || "model").replace(/[^a-zA-Z0-9._-]/g, "_");
        const baseDir =
          vscode.workspace.workspaceFolders?.[0]?.uri.fsPath || os.homedir();
        const uri = await vscode.window.showSaveDialog({
          defaultUri: vscode.Uri.file(path.join(baseDir, `${safeName}.vpax`)),
          filters: { "VertiPaq Analyzer Archive": ["vpax"] },
        });
        if (uri) {
          await render(false, uri.fsPath);
          vscode.window.showInformationMessage(`Exported .vpax archive to ${uri.fsPath}`);
        }
      }
    } catch (err) {
      vscode.window.showErrorMessage(
        `VertiPaq action failed: ${err instanceof Error ? err.message : String(err)}`
      );
    }
  });

  await render(false);
}

export function openDaxBenchmarkPanel(rep: BenchmarkReport): void {
  const panel = vscode.window.createWebviewPanel(
    "streamline.daxBenchmark",
    shortTabTitle("Benchmark", rep.query_name),
    vscode.ViewColumn.Beside,
    { enableScripts: false, localResourceRoots: [] }
  );
  const nonce = crypto.randomBytes(16).toString("hex");
  const renderRow = (label: string, s: BenchmarkReport["cold_stats"]) =>
    s
      ? `<tr><td><strong>${label}</strong></td><td>${s.count}</td><td>${s.min_ms} ms</td><td><strong>${s.median_ms.toFixed(1)} ms</strong></td><td>${s.p95_ms.toFixed(1)} ms</td><td>${s.max_ms} ms</td><td>${s.avg_fe_ms != null ? `${s.avg_fe_ms.toFixed(1)} ms` : "—"}</td><td>${s.avg_se_ms != null ? `${s.avg_se_ms.toFixed(1)} ms` : "—"}</td><td>${s.avg_dq_ms != null ? `${s.avg_dq_ms.toFixed(1)} ms` : "—"}</td><td>${s.callback_data_id_runs}</td></tr>`
      : "";

  panel.webview.html = `<!DOCTYPE html><html><head><meta charset="UTF-8" />
    <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}';" />
    ${baseStyle(nonce, ".warn-gap { margin-top: 12px; }")}
  </head><body>
    <div class="hdr">
      <h2>DAX Benchmark: ${escapeHtml(rep.query_name)}</h2>
      <span class="pill">Model: ${escapeHtml(rep.model)}</span>
      <span class="pill">ClearCache: ${rep.cache_cleared ? "Yes" : "No"}</span>
    </div>
    <table>
      <thead><tr><th>Cache</th><th>Runs</th><th>Min</th><th>Median</th><th>P95</th><th>Max</th><th>Avg FE</th><th>Avg SE</th><th>Avg DQ</th><th>CALLBACKDATAID</th></tr></thead>
      <tbody>
        ${renderRow("Cold", rep.cold_stats)}
        ${renderRow("Warm", rep.warm_stats)}
      </tbody>
    </table>
    ${rep.warnings.length > 0 ? `<div class="muted warn-gap">${escapeHtml(rep.warnings.join(" | "))}</div>` : ""}
  </body></html>`;
}

export function openOfflineVpaxPanel(rep: VertiPaqReport, fileName: string): void {
  const panel = vscode.window.createWebviewPanel(
    "streamline.vpaxViewer",
    shortTabTitle("VPAX", rep.summary.model_name || fileName),
    vscode.ViewColumn.Beside,
    { enableScripts: true, retainContextWhenHidden: true, localResourceRoots: [] }
  );
  const nonce = crypto.randomBytes(16).toString("hex");
  const tableRows = rep.tables
    .map(
      (t) =>
        `<tr><td><strong>${escapeHtml(t.table_name)}</strong></td><td>${t.row_count.toLocaleString()}</td><td>${t.columns_count}</td><td>${fmtBytesMb(t.data_size_bytes)}</td><td>${fmtBytesMb(t.dictionary_size_bytes)}</td><td>${fmtBytesMb(t.hierarchy_size_bytes)}</td><td><strong>${fmtBytesMb(t.total_size_bytes)}</strong></td><td>${t.pct_of_model.toFixed(1)}%</td><td>${t.ri_violations > 0 ? t.ri_violations.toLocaleString() : "0"}</td></tr>`
    )
    .join("");
  const colRows = rep.columns
    .slice(0, 300)
    .map(
      (c) =>
        `<tr><td>${escapeHtml(c.table_name)}</td><td><strong>${escapeHtml(c.column_name)}</strong></td><td>${escapeHtml(c.data_type)}</td><td>${escapeHtml(c.encoding)}</td><td>${c.cardinality.toLocaleString()}</td><td><strong>${fmtBytesMb(c.total_size_bytes)}</strong></td><td>${c.pct_of_model.toFixed(1)}%</td></tr>`
    )
    .join("");
  const relRows = rep.relationships
    .map(
      (r) =>
        `<tr><td>${escapeHtml(r.from_table)}.${escapeHtml(r.from_column)}</td><td>${escapeHtml(r.to_table)}.${escapeHtml(r.to_column)}</td><td>${r.is_active ? "Active" : "Inactive"}</td><td>${escapeHtml(r.cross_filtering)}</td><td>${r.from_cardinality.toLocaleString()} → ${r.to_cardinality.toLocaleString()}</td><td>${r.missing_keys > 0 ? r.missing_keys.toLocaleString() : "0"}</td></tr>`
    )
    .join("");
  const diagRows = rep.diagnostics
    .map(
      (d) =>
        `<div class="diag-card"><strong>[${escapeHtml(d.severity.toUpperCase())}] ${escapeHtml(d.category)}: ${escapeHtml(d.object)}</strong><div>${escapeHtml(d.message)}</div><div class="muted">Fix: ${escapeHtml(d.recommendation)}</div></div>`
    )
    .join("");

  panel.webview.html = `<!DOCTYPE html><html><head><meta charset="UTF-8" />
    <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}'; script-src 'nonce-${nonce}';" />
    ${baseStyle(nonce, ".diag-card { padding: 8px 10px; border: 1px solid var(--vscode-panel-border); border-radius: 6px; margin-bottom: 6px; } .sec-gap { margin-top: 16px; }")}
  </head><body>
    <div class="hdr">
      <h2>Offline .vpax: ${escapeHtml(rep.summary.model_name || fileName)}</h2>
      <span class="pill">${fmtBytesMb(rep.summary.total_size_bytes)}</span>
      <span class="pill">${rep.summary.table_count} tables · ${rep.summary.column_count} cols · ${rep.summary.measure_count} measures · ${rep.summary.relationship_count} rels</span>
      <span class="pill">${escapeHtml(fileName)}</span>
      <span class="spacer"></span>
      <button class="btn" id="copyTsvBtn">Copy TSV</button>
    </div>
    <h3>Diagnostics (${rep.diagnostics.length})</h3>
    ${diagRows || `<div class="muted">No VertiPaq diagnostics reported.</div>`}
    <h3 class="sec-gap">Tables (${rep.tables.length})</h3>
    <table><thead><tr><th>Table</th><th>Rows</th><th>Cols</th><th>Data</th><th>Dict</th><th>Hier</th><th>Total</th><th>% Model</th><th>RI Viol.</th></tr></thead><tbody>${tableRows}</tbody></table>
    <h3 class="sec-gap">Top Columns (${Math.min(rep.columns.length, 300)} / ${rep.columns.length})</h3>
    <table><thead><tr><th>Table</th><th>Column</th><th>Type</th><th>Encoding</th><th>Cardinality</th><th>Total</th><th>% Model</th></tr></thead><tbody>${colRows}</tbody></table>
    <h3 class="sec-gap">Relationships (${rep.relationships.length})</h3>
    ${
      rep.relationships.length > 0
        ? `<table><thead><tr><th>From</th><th>To</th><th>State</th><th>Cross-Filter</th><th>Cardinality</th><th>Missing Keys</th></tr></thead><tbody>${relRows}</tbody></table>`
        : `<div class="muted">No relationships reported.</div>`
    }
    <script nonce="${nonce}">
      const vscode = acquireVsCodeApi();
      document.getElementById("copyTsvBtn").addEventListener("click", () => vscode.postMessage({ type: "copyTsv" }));
    </script>
  </body></html>`;

  panel.webview.onDidReceiveMessage(async (msg) => {
    if (msg?.type === "copyTsv") {
      const lines = [
        "Table\tColumn\tType\tEncoding\tCardinality\tTotalBytes\t%Model",
        ...rep.columns.map(
          (c) =>
            `${safeTsvCell(c.table_name)}\t${safeTsvCell(c.column_name)}\t${safeTsvCell(c.data_type)}\t${safeTsvCell(c.encoding)}\t${c.cardinality}\t${c.total_size_bytes}\t${c.pct_of_model}%`
        ),
      ];
      await vscode.env.clipboard.writeText(lines.join("\n"));
      vscode.window.showInformationMessage(`Copied ${rep.columns.length} columns to clipboard (TSV).`);
    }
  });
}

export function openAllQueriesPanel(
  events: AllQueriesEvent[],
  modelName: string,
  onOpenQuery: (dax: string) => void
): void {
  const panel = vscode.window.createWebviewPanel(
    "streamline.daxAllQueries",
    shortTabTitle("All Queries", modelName),
    vscode.ViewColumn.Beside,
    { enableScripts: true, retainContextWhenHidden: true, localResourceRoots: [] }
  );
  const nonce = crypto.randomBytes(16).toString("hex");
  const rows = events
    .map(
      (ev, i) =>
        `<tr data-idx="${i}" data-search="${escapeHtml(`${ev.query_text} ${ev.user} ${ev.application} ${ev.database_name}`.toLowerCase())}">
          <td>${escapeHtml(ev.start_time || "—")}</td>
          <td><strong>${ev.duration_ms} ms</strong></td>
          <td>${ev.cpu_ms} ms</td>
          <td>${escapeHtml(ev.event_subclass || ev.event_class)}</td>
          <td>${escapeHtml(ev.user || "—")}</td>
          <td>${escapeHtml(ev.application || "—")}</td>
          <td><code>${escapeHtml(ev.query_text.replace(/\s+/g, " ").slice(0, 140))}</code></td>
          <td><button class="btn" data-open="${i}">Open</button> <button class="btn" data-copy="${i}">Copy</button></td>
        </tr>`
    )
    .join("");
  const serializedQueries = JSON.stringify(events.map((e) => e.query_text))
    .replace(/</g, "\\u003c")
    .replace(/>/g, "\\u003e");

  panel.webview.html = `<!DOCTYPE html><html><head><meta charset="UTF-8" />
    <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}'; script-src 'nonce-${nonce}';" />
    ${baseStyle(nonce, "#filterInput { padding: 4px 8px; width: 280px; background: var(--vscode-input-background); color: var(--vscode-input-foreground); border: 1px solid var(--vscode-input-border); border-radius: 4px; } .preview-box { margin-top: 12px; padding: 10px; border: 1px solid var(--vscode-panel-border); border-radius: 6px; max-height: 280px; overflow: auto; white-space: pre-wrap; font-family: var(--vscode-editor-font-family); font-size: 12px; } tr[data-idx] { cursor: pointer; }")}
  </head><body>
    <div class="hdr">
      <h2>All Queries Trace: ${escapeHtml(modelName)}</h2>
      <span class="pill">${events.length} event(s)</span>
      <span class="spacer"></span>
      <input id="filterInput" type="text" placeholder="Filter queries, user, app..." />
    </div>
    ${
      events.length === 0
        ? `<div class="muted">No queries were captured during the trace window.</div>`
        : `<table><thead><tr><th>Start</th><th>Duration</th><th>CPU</th><th>Type</th><th>User</th><th>App</th><th>Query</th><th>Action</th></tr></thead><tbody id="evBody">${rows}</tbody></table>
           <pre class="preview-box" id="previewBox">${escapeHtml(events[0]?.query_text || "")}</pre>`
    }
    <script nonce="${nonce}">
      const vscode = acquireVsCodeApi();
      const QUERIES = ${serializedQueries};
      const preview = document.getElementById("previewBox");
      const filterInput = document.getElementById("filterInput");
      if (filterInput) {
        filterInput.addEventListener("input", () => {
          const q = filterInput.value.trim().toLowerCase();
          document.querySelectorAll("#evBody tr").forEach((tr) => {
            const hay = tr.getAttribute("data-search") || "";
            tr.style.display = !q || hay.includes(q) ? "" : "none";
          });
        });
      }
      document.addEventListener("click", (e) => {
        const t = e.target;
        if (!(t instanceof HTMLElement)) return;
        const openIdx = t.getAttribute("data-open");
        const copyIdx = t.getAttribute("data-copy");
        if (openIdx !== null) { vscode.postMessage({ type: "open", index: Number(openIdx) }); return; }
        if (copyIdx !== null) { vscode.postMessage({ type: "copy", index: Number(copyIdx) }); return; }
        const tr = t.closest("tr[data-idx]");
        if (tr && preview) {
          const idx = Number(tr.getAttribute("data-idx"));
          if (!Number.isNaN(idx) && QUERIES[idx] !== undefined) preview.textContent = QUERIES[idx];
        }
      });
    </script>
  </body></html>`;

  panel.webview.onDidReceiveMessage(async (msg) => {
    if (!msg || typeof msg !== "object") return;
    const ev = events[Number(msg.index)];
    if (!ev) return;
    if (msg.type === "open") {
      onOpenQuery(ev.query_text);
    } else if (msg.type === "copy") {
      await vscode.env.clipboard.writeText(ev.query_text);
      vscode.window.showInformationMessage("Copied traced DAX query to clipboard.");
    }
  });
}
