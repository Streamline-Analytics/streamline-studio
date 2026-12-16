import * as crypto from "crypto";
import * as vscode from "vscode";
import {
  ActivitySession,
  ConnectionProfile,
  DiffReport,
  ErGraph,
  StreamlineRpcClient,
  TableProfileReport,
} from "./rpcClient";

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
    .hdr { display: flex; align-items: center; gap: 10px; margin-bottom: 12px; padding-bottom: 8px; border-bottom: 1px solid var(--vscode-panel-border); }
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
    `Profile: ${report.title}`,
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
    `Lineage: ${title}`,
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
    `Diff: ${title}`,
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
    `Activity: ${conn.name}`,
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
