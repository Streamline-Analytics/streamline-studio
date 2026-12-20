import * as crypto from "crypto";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";
import {
  ActivitySession,
  AllQueriesEvent,
  BenchmarkReport,
  BpaReport,
  ConnectionProfile,
  DiffReport,
  E2eLineageGraph,
  ErGraph,
  LoadTestReport,
  MeasureLineageGraph,
  RefreshHistoryEntry,
  StreamlineRpcClient,
  TableProfileReport,
  VertiPaqReport,
  VpaxDiffReport,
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

function svgPanZoomAssets(): { css: string; toolbarHtml: string; script: string } {
  const css = `
    .svg-toolbar { display: flex; align-items: center; gap: 6px; margin-bottom: 6px; flex-wrap: wrap; }
    .svg-zoom-pct { min-width: 44px; text-align: center; font-family: var(--vscode-editor-font-family); }
    .svg-wrap { border: 1px solid var(--vscode-panel-border, #333); border-radius: 6px; padding: 10px; overflow: auto; max-height: 70vh; background: var(--vscode-editor-background); margin-bottom: 14px; cursor: grab; user-select: none; }
    .svg-wrap.is-panning { cursor: grabbing; }
  `;
  const toolbarHtml = `
    <div class="svg-toolbar">
      <button class="btn" id="svgZoomOut" title="Zoom out">−</button>
      <button class="btn svg-zoom-pct" id="svgZoomReset" title="Reset to 100% (1:1)">100%</button>
      <button class="btn" id="svgZoomIn" title="Zoom in">+</button>
      <button class="btn" id="svgZoomFit" title="Fit graph to panel width">Fit</button>
      <button class="btn" id="svgZoomOne" title="Snap to 100% readable scale">1:1</button>
      <span class="muted">Drag to pan · Pinch or ⌘/Ctrl+Scroll to zoom</span>
    </div>
  `;
  const script = `
    (function initSvgPanZoom() {
      const wrap = document.querySelector(".svg-wrap");
      const svg = wrap ? wrap.querySelector("svg") : null;
      if (!wrap || !svg) return;
      const baseW = Number(svg.getAttribute("width")) || 800;
      const baseH = Number(svg.getAttribute("height")) || 400;
      const pctBtn = document.getElementById("svgZoomReset");
      let zoom = 1;

      function applyZoom(next, clientX, clientY) {
        const clamped = Math.min(2.5, Math.max(0.3, Number(next.toFixed(3))));
        const old = zoom;
        if (Math.abs(clamped - old) < 0.001) return;
        const rect = wrap.getBoundingClientRect();
        const px = clientX != null ? clientX - rect.left : rect.width / 2;
        const py = clientY != null ? clientY - rect.top : rect.height / 2;
        const wx = (wrap.scrollLeft + px) / old;
        const wy = (wrap.scrollTop + py) / old;
        zoom = clamped;
        svg.setAttribute("width", String(Math.round(baseW * zoom)));
        svg.setAttribute("height", String(Math.round(baseH * zoom)));
        if (pctBtn) pctBtn.textContent = Math.round(zoom * 100) + "%";
        wrap.scrollLeft = Math.max(0, wx * zoom - px);
        wrap.scrollTop = Math.max(0, wy * zoom - py);
      }

      function fit() {
        const availW = Math.max(360, wrap.clientWidth - 24);
        const target = Math.min(1.15, Math.max(0.35, availW / baseW));
        zoom = target;
        svg.setAttribute("width", String(Math.round(baseW * zoom)));
        svg.setAttribute("height", String(Math.round(baseH * zoom)));
        if (pctBtn) pctBtn.textContent = Math.round(zoom * 100) + "%";
        wrap.scrollLeft = 0;
        wrap.scrollTop = 0;
      }

      // Initial readable zoom
      const initFit = Math.min(1.05, Math.max(0.72, Math.max(360, wrap.clientWidth - 24) / baseW));
      applyZoom(initFit);

      const outBtn = document.getElementById("svgZoomOut");
      const inBtn = document.getElementById("svgZoomIn");
      const fitBtn = document.getElementById("svgZoomFit");
      const oneBtn = document.getElementById("svgZoomOne");
      if (outBtn) outBtn.addEventListener("click", () => applyZoom(zoom / 1.18));
      if (inBtn) inBtn.addEventListener("click", () => applyZoom(zoom * 1.18));
      if (pctBtn) pctBtn.addEventListener("click", () => applyZoom(1));
      if (oneBtn) oneBtn.addEventListener("click", () => applyZoom(1));
      if (fitBtn) fitBtn.addEventListener("click", fit);

      wrap.addEventListener("wheel", (e) => {
        // Only zoom on trackpad pinch (ctrlKey) or Cmd/Ctrl + Scroll — let plain scroll scroll naturally!
        if (!e.ctrlKey && !e.metaKey) {
          return;
        }
        if (e.deltaY === 0) return;
        e.preventDefault();
        const delta = Math.max(-120, Math.min(120, e.deltaY));
        const sens = e.ctrlKey ? 0.01 : 0.0045;
        applyZoom(zoom * Math.exp(-delta * sens), e.clientX, e.clientY);
      }, { passive: false });

      let panning = false, didDrag = false, sx = 0, sy = 0, sl = 0, st = 0;
      window.__streamlineConsumeDrag = function () {
        if (didDrag) {
          didDrag = false;
          return true;
        }
        return false;
      };
      wrap.addEventListener("mousedown", (e) => {
        if (e.button !== 0 && e.button !== 1) return;
        panning = true;
        didDrag = false;
        sx = e.clientX; sy = e.clientY;
        sl = wrap.scrollLeft; st = wrap.scrollTop;
        wrap.classList.add("is-panning");
      });
      window.addEventListener("mousemove", (e) => {
        if (!panning) return;
        const dx = e.clientX - sx;
        const dy = e.clientY - sy;
        if (!didDrag && Math.hypot(dx, dy) > 4) {
          didDrag = true;
        }
        wrap.scrollLeft = sl - dx;
        wrap.scrollTop = st - dy;
      });
      window.addEventListener("mouseup", () => {
        if (!panning) return;
        panning = false;
        wrap.classList.remove("is-panning");
        if (didDrag) {
          setTimeout(() => { didDrag = false; }, 0);
        }
      });
    })();
  `;
  return { css, toolbarHtml, script };
}

function buildSqlLineageSvg(graph: ErGraph): string {
  if (!graph.nodes.length) {
    return `<div class="muted">No tables or views to draw.</div>`;
  }
  const nodes = graph.nodes.slice(0, 60);
  const nodeIds = new Set(nodes.map((n) => n.id));
  const rank = new Map<string, number>();
  const preds = new Map<string, string[]>();
  for (const n of nodes) rank.set(n.id, 0);
  for (const e of graph.edges) {
    if (!nodeIds.has(e.from_id) || !nodeIds.has(e.to_id) || e.from_id === e.to_id) continue;
    const leftId = e.kind === "lineage" ? e.from_id : e.to_id;
    const rightId = e.kind === "lineage" ? e.to_id : e.from_id;
    const arr = preds.get(rightId) ?? [];
    if (!arr.includes(leftId)) arr.push(leftId);
    preds.set(rightId, arr);
  }
  const maxPasses = Math.min(nodes.length, 10);
  for (let p = 0; p < maxPasses; p++) {
    let changed = false;
    for (const n of nodes) {
      const ps = preds.get(n.id);
      if (!ps) continue;
      let best = rank.get(n.id) ?? 0;
      for (const pid of ps) {
        const pr = rank.get(pid) ?? 0;
        if (pr + 1 > best) best = pr + 1;
      }
      if (best !== (rank.get(n.id) ?? 0)) {
        rank.set(n.id, best);
        changed = true;
      }
    }
    if (!changed) break;
  }

  const buckets = new Map<number, typeof nodes>();
  for (const n of nodes) {
    const col = rank.get(n.id) ?? 0;
    const arr = buckets.get(col) ?? [];
    arr.push(n);
    buckets.set(col, arr);
  }
  const sortedCols = Array.from(buckets.keys()).sort((a, b) => a - b);
  const nodeW = 196;
  const nodeH = 50;
  const colGap = 244;
  const rowGap = 68;
  const padX = 20;
  const padY = 24;

  const pos = new Map<string, { x: number; y: number }>();
  let maxRows = 1;
  sortedCols.forEach((ck, ci) => {
    const list = buckets.get(ck) ?? [];
    maxRows = Math.max(maxRows, list.length);
    list.forEach((n, ri) => {
      pos.set(n.id, { x: padX + ci * colGap, y: padY + ri * rowGap });
    });
  });

  const width = Math.max(640, padX * 2 + Math.max(0, sortedCols.length - 1) * colGap + nodeW);
  const height = Math.max(180, padY * 2 + Math.max(0, maxRows - 1) * rowGap + nodeH);

  const edgeSvg = graph.edges
    .map((e) => {
      const a = pos.get(e.from_id);
      const b = pos.get(e.to_id);
      if (!a || !b) return "";
      const isLin = e.kind === "lineage";
      let d: string;
      if (a.x < b.x) {
        const x1 = a.x + nodeW;
        const y1 = a.y + nodeH / 2;
        const x2 = b.x;
        const y2 = b.y + nodeH / 2;
        const mx = (x1 + x2) / 2;
        d = `M ${x1} ${y1} C ${mx} ${y1}, ${mx} ${y2}, ${x2} ${y2}`;
      } else if (a.x > b.x) {
        const x1 = a.x;
        const y1 = a.y + nodeH / 2;
        const x2 = b.x + nodeW;
        const y2 = b.y + nodeH / 2;
        const mx = (x1 + x2) / 2;
        d = `M ${x1} ${y1} C ${mx} ${y1}, ${mx} ${y2}, ${x2} ${y2}`;
      } else {
        const x1 = a.x + nodeW;
        const y1 = a.y + nodeH / 2;
        const x2 = b.x + nodeW;
        const y2 = b.y + nodeH / 2;
        d = `M ${x1} ${y1} C ${x1 + 32} ${y1}, ${x1 + 32} ${y2}, ${x2} ${y2}`;
      }
      const stroke = isLin ? "#38bdf8" : "#fbbf24";
      const dash = isLin ? "" : ` stroke-dasharray="4 3"`;
      const marker = isLin ? "url(#vsc-lin)" : "url(#vsc-fk)";
      const tip = escapeHtml(
        isLin ? `${e.from_id} → ${e.to_id} (view reads source)` : `${e.from_id} → ${e.to_id} (FK: ${e.label})`
      );
      return `<path d="${d}" fill="none" stroke="${stroke}" stroke-width="${isLin ? "1.6" : "1.2"}"${dash} marker-end="${marker}"><title>${tip}</title></path>`;
    })
    .join("");

  const nodeSvg = nodes
    .map((n) => {
      const p = pos.get(n.id)!;
      const stroke = n.kind === "VIEW" ? "#34d399" : "#38bdf8";
      const label = n.name.length > 24 ? `${n.name.slice(0, 23)}…` : n.name;
      const meta = `${n.schema} · ${n.kind} · ${n.columns.length} cols`;
      const metaTrim = meta.length > 30 ? `${meta.slice(0, 29)}…` : meta;
      return `<g transform="translate(${p.x},${p.y})">
        <title>${escapeHtml(`${n.id} (${n.kind} · ${n.columns.length} columns)`)}</title>
        <rect width="${nodeW}" height="${nodeH}" rx="7" ry="7" fill="rgba(128,128,128,0.10)" stroke="${stroke}" stroke-width="1.4" />
        <text x="10" y="21" fill="currentColor" font-size="11.5" font-weight="700">${escapeHtml(label)}</text>
        <text x="10" y="38" fill="currentColor" opacity="0.65" font-size="9.5">${escapeHtml(metaTrim)}</text>
      </g>`;
    })
    .join("");

  const capNote =
    graph.nodes.length > nodes.length
      ? `<div class="muted">Showing top ${nodes.length} of ${graph.nodes.length} objects in visual graph.</div>`
      : "";

  return `${capNote}<svg width="${width}" height="${height}" viewBox="0 0 ${width} ${height}" xmlns="http://www.w3.org/2000/svg">
    <defs>
      <marker id="vsc-lin" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse"><path d="M 0 1 L 10 5 L 0 9 z" fill="#38bdf8" /></marker>
      <marker id="vsc-fk" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="5" markerHeight="5" orient="auto-start-reverse"><path d="M 0 1 L 10 5 L 0 9 z" fill="#fbbf24" /></marker>
    </defs>
    ${edgeSvg}
    ${nodeSvg}
  </svg>`;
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
  const svgGraph = buildSqlLineageSvg(graph);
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

  const panZoom = svgPanZoomAssets();
  panel.webview.html = `<!DOCTYPE html><html><head><meta charset="UTF-8" />
    <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}'; script-src 'nonce-${nonce}';" />
    ${baseStyle(
      nonce,
      `${panZoom.css}
       .legend { display: flex; gap: 14px; font-size: 11px; color: var(--vscode-descriptionForeground); margin-bottom: 8px; }
       .dot-tbl { color: #38bdf8; } .dot-view { color: #34d399; } .dot-fk { color: #fbbf24; }`
    )}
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
    <h3>Visual Lineage &amp; ER Graph</h3>
    <div class="legend">
      <span><strong class="dot-tbl">■</strong> Table</span>
      <span><strong class="dot-view">■</strong> View</span>
      <span><strong class="dot-tbl">──►</strong> View Lineage</span>
      <span><strong class="dot-fk">- -►</strong> Foreign Key</span>
    </div>
    ${panZoom.toolbarHtml}
    <div class="svg-wrap">${svgGraph}</div>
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
      ${panZoom.script}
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

export function openVpaxDiffPanel(
  diff: VpaxDiffReport,
  rpc: StreamlineRpcClient
): void {
  const panel = vscode.window.createWebviewPanel(
    "streamline.vpaxDiff",
    shortTabTitle("VPAX Diff", diff.summary.after_model),
    vscode.ViewColumn.Beside,
    { enableScripts: true, retainContextWhenHidden: true, localResourceRoots: [] }
  );
  const nonce = crypto.randomBytes(16).toString("hex");
  const deltaSign = diff.summary.size_delta_bytes > 0 ? "+" : diff.summary.size_delta_bytes < 0 ? "-" : "";
  const pctSign = diff.summary.size_delta_pct > 0 ? "+" : "";

  const tableRows = diff.tables
    .filter((t) => t.status !== "unchanged")
    .slice(0, 60)
    .map(
      (t) => `<tr>
        <td>${escapeHtml(t.table_name)}</td>
        <td><span class="pill">${escapeHtml(t.status)}</span></td>
        <td>${escapeHtml(fmtBytesMb(t.before_bytes))}</td>
        <td>${escapeHtml(fmtBytesMb(t.after_bytes))}</td>
        <td>${escapeHtml(`${t.bytes_delta > 0 ? "+" : t.bytes_delta < 0 ? "-" : ""}${fmtBytesMb(Math.abs(t.bytes_delta))} (${t.bytes_delta_pct >= 0 ? "+" : ""}${t.bytes_delta_pct}%)`)}</td>
        <td>${t.rows_delta >= 0 ? `+${t.rows_delta.toLocaleString()}` : t.rows_delta.toLocaleString()}</td>
      </tr>`
    )
    .join("");

  const colRows = diff.columns
    .filter((c) => c.status !== "unchanged")
    .slice(0, 80)
    .map(
      (c) => `<tr>
        <td><code>'${escapeHtml(c.table_name)}'[${escapeHtml(c.column_name)}]</code></td>
        <td>${escapeHtml(c.status)}</td>
        <td>${escapeHtml(c.encoding_changed ? `${c.before_encoding} -> ${c.after_encoding}` : c.after_encoding || c.before_encoding)}</td>
        <td>${escapeHtml(fmtBytesMb(c.before_bytes))}</td>
        <td>${escapeHtml(fmtBytesMb(c.after_bytes))}</td>
        <td>${escapeHtml(`${c.bytes_delta > 0 ? "+" : c.bytes_delta < 0 ? "-" : ""}${fmtBytesMb(Math.abs(c.bytes_delta))}`)}</td>
        <td>${c.cardinality_delta >= 0 ? `+${c.cardinality_delta.toLocaleString()}` : c.cardinality_delta.toLocaleString()}</td>
      </tr>`
    )
    .join("");

  panel.webview.html = `<!DOCTYPE html><html><head><meta charset="UTF-8" />
    <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}'; script-src 'nonce-${nonce}';" />
    ${baseStyle(nonce)}
  </head><body>
    <div class="hdr">
      <h2>.vpax Diff: ${escapeHtml(diff.summary.before_model)} &rarr; ${escapeHtml(diff.summary.after_model)}</h2>
      <span class="pill">${escapeHtml(`${deltaSign}${fmtBytesMb(Math.abs(diff.summary.size_delta_bytes))} (${pctSign}${diff.summary.size_delta_pct}%)`)}</span>
      <span class="pill">Diagnostics: -${diff.summary.diagnostics_resolved} / +${diff.summary.diagnostics_added}</span>
      <span class="spacer"></span>
      <button class="btn" id="htmlBtn">Export HTML Report</button>
    </div>
    <h3>Table Changes</h3>
    ${tableRows ? `<table><thead><tr><th>Table</th><th>Status</th><th>Before</th><th>After</th><th>Delta</th><th>Rows Delta</th></tr></thead><tbody>${tableRows}</tbody></table>` : `<div class="muted">No table changes.</div>`}
    <h3>Column Deltas</h3>
    ${colRows ? `<table><thead><tr><th>Column</th><th>Status</th><th>Encoding</th><th>Before</th><th>After</th><th>Delta</th><th>Card. Delta</th></tr></thead><tbody>${colRows}</tbody></table>` : `<div class="muted">No column changes.</div>`}
    <script nonce="${nonce}">
      const vscode = acquireVsCodeApi();
      document.getElementById("htmlBtn").addEventListener("click", () => vscode.postMessage({ type: "exportHtml" }));
    </script>
  </body></html>`;

  panel.webview.onDidReceiveMessage(async (msg) => {
    if (msg?.type !== "exportHtml") return;
    const baseDir = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath || os.homedir();
    const uri = await vscode.window.showSaveDialog({
      defaultUri: vscode.Uri.file(
        path.join(baseDir, `${diff.summary.after_model.replace(/[^a-zA-Z0-9._-]/g, "_")}_vpax_diff.html`)
      ),
      filters: { "HTML Audit Report": ["html"] },
    });
    if (!uri) return;
    try {
      await rpc.call("dax_export_html_report", {
        report: {
          title: `VPAX Diff — ${diff.summary.after_model}`,
          model_name: diff.summary.after_model,
          generated_at_utc: new Date().toISOString(),
          vpax_diff: diff,
        },
        outputPath: uri.fsPath,
      });
      vscode.window.showInformationMessage(`Exported HTML diff report to ${uri.fsPath}`);
    } catch (err) {
      vscode.window.showErrorMessage(`HTML export failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  });
}

export function openBpaPanel(
  report: BpaReport,
  rpc: StreamlineRpcClient
): void {
  const panel = vscode.window.createWebviewPanel(
    "streamline.daxBpa",
    shortTabTitle("BPA", report.model_name),
    vscode.ViewColumn.Beside,
    { enableScripts: true, retainContextWhenHidden: true, localResourceRoots: [] }
  );
  const nonce = crypto.randomBytes(16).toString("hex");
  const rows = report.findings
    .map((f) => {
      const sevCls =
        f.severity === "error" ? "pill-err" : f.severity === "warning" ? "pill-warn" : "pill-info";
      return `<tr data-sev="${escapeHtml(f.severity)}" data-search="${escapeHtml(`${f.severity} ${f.category} ${f.rule_id} ${f.rule_name} ${f.object_name} ${f.message}`.toLowerCase())}">
        <td><span class="pill ${sevCls}">${escapeHtml(f.severity.toUpperCase())}</span></td>
        <td>${escapeHtml(f.category)}</td>
        <td><code>${escapeHtml(f.object_name)}</code></td>
        <td><strong>${escapeHtml(f.rule_name)}</strong><div class="muted">${escapeHtml(f.message)}</div></td>
        <td>${escapeHtml(f.recommendation)}</td>
      </tr>`;
    })
    .join("");

  panel.webview.html = `<!DOCTYPE html><html><head><meta charset="UTF-8" />
    <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}'; script-src 'nonce-${nonce}';" />
    ${baseStyle(nonce, "#filterInput { padding: 4px 8px; width: 240px; background: var(--vscode-input-background); color: var(--vscode-input-foreground); border: 1px solid var(--vscode-input-border); border-radius: 4px; } .pill-err { border-color: var(--vscode-errorForeground); color: var(--vscode-errorForeground); } .pill-warn { border-color: var(--vscode-editorWarning-foreground, #b45309); color: var(--vscode-editorWarning-foreground, #b45309); } .pill-info { border-color: var(--vscode-charts-blue, #0284c7); color: var(--vscode-charts-blue, #0284c7); }")}
  </head><body>
    <div class="hdr">
      <h2>Best Practice Analyzer: ${escapeHtml(report.model_name)}</h2>
      <span class="pill">Health ${report.health_score}/100</span>
      <span class="pill">${report.error_count} Errors · ${report.warning_count} Warnings · ${report.info_count} Info</span>
      <span class="spacer"></span>
      <input id="filterInput" type="text" placeholder="Filter rules or objects..." />
      <button class="btn" id="htmlBtn">Export HTML Report</button>
    </div>
    ${
      report.findings.length === 0
        ? `<div class="muted">All 36 Best Practice Analyzer rules passed!</div>`
        : `<table><thead><tr><th>Severity</th><th>Category</th><th>Object</th><th>Rule &amp; Finding</th><th>Recommendation</th></tr></thead><tbody id="bpaBody">${rows}</tbody></table>`
    }
    <script nonce="${nonce}">
      const vscode = acquireVsCodeApi();
      document.getElementById("htmlBtn").addEventListener("click", () => vscode.postMessage({ type: "exportHtml" }));
      const inp = document.getElementById("filterInput");
      if (inp) {
        inp.addEventListener("input", () => {
          const q = inp.value.trim().toLowerCase();
          document.querySelectorAll("#bpaBody tr").forEach((tr) => {
            const hay = tr.getAttribute("data-search") || "";
            tr.style.display = !q || hay.includes(q) ? "" : "none";
          });
        });
      }
    </script>
  </body></html>`;

  panel.webview.onDidReceiveMessage(async (msg) => {
    if (msg?.type !== "exportHtml") return;
    const baseDir = vscode.workspace.workspaceFolders?.[0]?.uri.fsPath || os.homedir();
    const uri = await vscode.window.showSaveDialog({
      defaultUri: vscode.Uri.file(
        path.join(baseDir, `${report.model_name.replace(/[^a-zA-Z0-9._-]/g, "_")}_bpa_report.html`)
      ),
      filters: { "HTML Audit Report": ["html"] },
    });
    if (!uri) return;
    try {
      await rpc.call("dax_export_html_report", {
        report: {
          title: `Best Practice Analyzer — ${report.model_name}`,
          model_name: report.model_name,
          generated_at_utc: new Date().toISOString(),
          bpa: report,
        },
        outputPath: uri.fsPath,
      });
      vscode.window.showInformationMessage(`Exported HTML BPA report to ${uri.fsPath}`);
    } catch (err) {
      vscode.window.showErrorMessage(`HTML export failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  });
}

export function openLoadTestPanel(report: LoadTestReport): void {
  const panel = vscode.window.createWebviewPanel(
    "streamline.daxLoadTest",
    shortTabTitle("Load Test", report.model),
    vscode.ViewColumn.Beside,
    { enableScripts: false, retainContextWhenHidden: true, localResourceRoots: [] }
  );
  const nonce = crypto.randomBytes(16).toString("hex");
  const maxCnt = Math.max(1, ...report.histogram.map((b) => b.count));
  const barCssRules: string[] = [
    ".hist-cell { width: 65%; }",
    ".hist-track { height: 12px; width: 100%; background: var(--vscode-editorWidget-border, rgba(128,128,128,0.2)); border-radius: 3px; overflow: hidden; }",
    ".hist-bar { height: 12px; background: var(--vscode-charts-blue, #38bdf8); border-radius: 3px; }",
  ];
  const bars = report.histogram
    .map((b, i) => {
      const pct = Math.max(2, Math.round((b.count / maxCnt) * 100));
      barCssRules.push(`.hb-${i} { width: ${pct}%; }`);
      return `<tr><td><code>${escapeHtml(b.label)}</code></td><td class="hist-cell"><div class="hist-track"><div class="hist-bar hb-${i}"></div></div></td><td>${b.count}</td></tr>`;
    })
    .join("");
  const perQ = report.per_query
    .map(
      (q) => `<tr><td>${escapeHtml(q.query_name)}</td><td>${q.executions}</td><td>${q.errors}</td><td>${q.min_ms} ms</td><td>${q.p50_ms} ms</td><td>${q.p95_ms} ms</td><td>${q.max_ms} ms</td></tr>`
    )
    .join("");

  panel.webview.html = `<!DOCTYPE html><html><head><meta charset="UTF-8" />
    <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}';" />
    ${baseStyle(nonce, barCssRules.join("\n"))}
  </head><body>
    <div class="hdr">
      <h2>Concurrent Load Test: ${escapeHtml(report.model)}</h2>
      <span class="pill">${report.virtual_users} Virtual Users</span>
      <span class="pill">${report.queries_per_sec} q/s</span>
      <span class="pill">${report.succeeded}/${report.total_executions} OK (${report.throttled_429} 429s)</span>
      <span class="pill">p50 ${report.p50_ms}ms · p95 ${report.p95_ms}ms · p99 ${report.p99_ms}ms</span>
    </div>
    <h3>Latency Histogram</h3>
    <table><thead><tr><th>Bucket</th><th>Distribution</th><th>Count</th></tr></thead><tbody>${bars}</tbody></table>
    <h3>Per-Query Breakdown</h3>
    <table><thead><tr><th>Query</th><th>Runs</th><th>Errors</th><th>Min</th><th>p50</th><th>p95</th><th>Max</th></tr></thead><tbody>${perQ}</tbody></table>
  </body></html>`;
}

export function openMeasureLineagePanel(graph: MeasureLineageGraph): void {
  const panel = vscode.window.createWebviewPanel(
    "streamline.daxLineage",
    shortTabTitle("Lineage", graph.focus_measure || graph.model_name),
    vscode.ViewColumn.Beside,
    { enableScripts: true, retainContextWhenHidden: true, localResourceRoots: [] }
  );
  const nonce = crypto.randomBytes(16).toString("hex");
  const rows = graph.nodes
    .map(
      (n) => `<tr>
        <td><span class="pill">${escapeHtml(n.role.toUpperCase())}</span></td>
        <td>${escapeHtml(n.node_type)}</td>
        <td><code>${escapeHtml(n.label)}</code></td>
        <td>${escapeHtml(n.table_name)}</td>
        <td>${n.upstream_count}</td>
        <td>${n.downstream_count}</td>
      </tr>`
    )
    .join("");

  panel.webview.html = `<!DOCTYPE html><html><head><meta charset="UTF-8" />
    <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}'; script-src 'nonce-${nonce}';" />
    ${baseStyle(nonce, "pre { padding: 10px; border: 1px solid var(--vscode-panel-border); border-radius: 6px; overflow: auto; }")}
  </head><body>
    <div class="hdr">
      <h2>Measure Lineage: ${escapeHtml(graph.focus_measure || graph.model_name)}</h2>
      <span class="pill">Upstream: ${graph.upstream_count}</span>
      <span class="pill">Blast Radius: ${graph.downstream_count}</span>
      <span class="spacer"></span>
      <button class="btn" id="copyMermaid">Copy Mermaid</button>
    </div>
    <table><thead><tr><th>Role</th><th>Type</th><th>Object</th><th>Table</th><th>Uses</th><th>Used By</th></tr></thead><tbody>${rows}</tbody></table>
    <h3>Mermaid Flowchart</h3>
    <pre>${escapeHtml(graph.mermaid)}</pre>
    <script nonce="${nonce}">
      const vscode = acquireVsCodeApi();
      document.getElementById("copyMermaid").addEventListener("click", () => vscode.postMessage({ type: "copyMermaid" }));
    </script>
  </body></html>`;

  panel.webview.onDidReceiveMessage(async (msg) => {
    if (msg?.type === "copyMermaid") {
      await vscode.env.clipboard.writeText(graph.mermaid);
      vscode.window.showInformationMessage("Copied Mermaid flowchart LR to clipboard.");
    }
  });
}

export function openRefreshHistoryPanel(modelName: string, entries: RefreshHistoryEntry[]): void {
  const panel = vscode.window.createWebviewPanel(
    "streamline.daxRefreshes",
    shortTabTitle("Refreshes", modelName),
    vscode.ViewColumn.Beside,
    { enableScripts: false, retainContextWhenHidden: true, localResourceRoots: [] }
  );
  const nonce = crypto.randomBytes(16).toString("hex");
  const rows = entries
    .map((r) => {
      const st = r.status.toLowerCase();
      const cls = st === "completed" ? "pill-ok" : st === "failed" ? "pill-err" : "pill-warn";
      return `<tr>
        <td><span class="pill ${cls}">${escapeHtml(r.status === "Unknown" ? "In Progress" : r.status)}</span></td>
        <td>${escapeHtml(r.refresh_type)}</td>
        <td><code>${escapeHtml(r.start_time || "—")}</code></td>
        <td>${r.duration_secs != null ? `${r.duration_secs}s` : "—"}</td>
        <td>${escapeHtml(r.error_message || r.request_id || "—")}</td>
      </tr>`;
    })
    .join("");

  panel.webview.html = `<!DOCTYPE html><html><head><meta charset="UTF-8" />
    <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}';" />
    ${baseStyle(nonce, ".pill-ok { border-color: var(--vscode-charts-green, #15803d); color: var(--vscode-charts-green, #15803d); } .pill-err { border-color: var(--vscode-errorForeground); color: var(--vscode-errorForeground); } .pill-warn { border-color: var(--vscode-editorWarning-foreground, #b45309); color: var(--vscode-editorWarning-foreground, #b45309); }")}
  </head><body>
    <div class="hdr">
      <h2>Refresh History: ${escapeHtml(modelName)}</h2>
      <span class="pill">${entries.length} entries</span>
    </div>
    ${
      entries.length === 0
        ? `<div class="muted">No refresh history entries found.</div>`
        : `<table><thead><tr><th>Status</th><th>Type</th><th>Start Time (UTC)</th><th>Duration</th><th>Request ID / Error</th></tr></thead><tbody>${rows}</tbody></table>`
    }
  </body></html>`;
}

function buildE2eLineageSvg(graph: E2eLineageGraph): string {
  if (!graph.nodes.length) {
    return `<div class="muted">No nodes to draw.</div>`;
  }
  const stages = [
    { key: "sql_table", title: "SOURCES & TABLES", accent: "#38bdf8" },
    { key: "sql_view", title: "SQL VIEWS", accent: "#22d3ee" },
    { key: "upstream_model", title: "MODELS / DATAFLOWS / SHEETS", accent: "#f59e0b" },
    { key: "pbi_table", title: "MODEL TABLES", accent: "#eab308" },
    { key: "dax_measure", title: "DAX MEASURES", accent: "#34d399" },
    { key: "report_visual", title: "REPORT VISUALS", accent: "#a855f7" },
    { key: "report_page", title: "REPORT PAGES", accent: "#ec4899" },
  ];
  const nodeW = 192;
  const nodeH = 50;
  const colGap = 236;
  const rowGap = 66;
  const padX = 20;
  const headerH = 38;
  const padY = 16;

  const nodeById = new Map(graph.nodes.map((n) => [n.id, n]));
  const predsByStage = new Map<string, string[]>();
  for (const e of graph.edges) {
    if (e.from_id === e.to_id || e.edge_type === "sql_fk") continue;
    const fromN = nodeById.get(e.from_id);
    const toN = nodeById.get(e.to_id);
    if (!fromN || !toN || fromN.stage !== toN.stage) continue;
    const arr = predsByStage.get(toN.id) ?? [];
    if (!arr.includes(fromN.id)) arr.push(fromN.id);
    predsByStage.set(toN.id, arr);
  }

  const pos = new Map<string, { x: number; y: number }>();
  const bands: string[] = [];
  let colIdx = 0;
  let maxRows = 1;

  for (const st of stages) {
    const stageNodes = graph.nodes.filter((n) => n.stage === st.key).slice(0, 120);
    if (stageNodes.length === 0) continue;

    const subRank = new Map<string, number>();
    for (const n of stageNodes) subRank.set(n.id, 0);
    const maxPasses = Math.min(stageNodes.length, 6);
    for (let p = 0; p < maxPasses; p++) {
      let changed = false;
      for (const n of stageNodes) {
        const ps = predsByStage.get(n.id);
        if (!ps) continue;
        let best = subRank.get(n.id) ?? 0;
        for (const pid of ps) {
          const pr = subRank.get(pid) ?? 0;
          if (pr + 1 > best) best = pr + 1;
        }
        if (best !== (subRank.get(n.id) ?? 0)) {
          subRank.set(n.id, best);
          changed = true;
        }
      }
      if (!changed) break;
    }

    const buckets = new Map<number, typeof stageNodes>();
    for (const n of stageNodes) {
      const r = subRank.get(n.id) ?? 0;
      const arr = buckets.get(r) ?? [];
      arr.push(n);
      buckets.set(r, arr);
    }
    const keys = Array.from(buckets.keys()).sort((a, b) => a - b);
    const startCol = colIdx;
    for (const k of keys) {
      const list = buckets.get(k) ?? [];
      list.sort((a, b) => {
        const fa = a.role === "focus" ? -1 : 0;
        const fb = b.role === "focus" ? -1 : 0;
        if (fa !== fb) return fa - fb;
        const deg = b.upstream_count + b.downstream_count - (a.upstream_count + a.downstream_count);
        return deg !== 0 ? deg : a.label.localeCompare(b.label);
      });
      maxRows = Math.max(maxRows, list.length);
      list.forEach((n, ri) => {
        pos.set(n.id, { x: padX + colIdx * colGap, y: headerH + padY + ri * rowGap });
      });
      colIdx++;
    }

    const bx = padX + startCol * colGap - 10;
    bands.push(
      `<text x="${bx + 10}" y="24" fill="${st.accent}" font-size="10" font-weight="800">${escapeHtml(st.title)}</text>`
    );
  }

  const width = Math.max(760, padX * 2 + Math.max(0, colIdx - 1) * colGap + nodeW);
  const height = Math.max(220, headerH + padY * 2 + Math.max(0, maxRows - 1) * rowGap + nodeH);

  const edgeSvg = graph.edges
    .map((e) => {
      const a = pos.get(e.from_id);
      const b = pos.get(e.to_id);
      if (!a || !b) return "";
      const isFk = e.edge_type === "sql_fk";
      const x1 = a.x + nodeW;
      const y1 = a.y + nodeH / 2;
      const x2 = b.x;
      const y2 = b.y + nodeH / 2;
      const d =
        a.x < b.x
          ? `M ${x1} ${y1} C ${(x1 + x2) / 2} ${y1}, ${(x1 + x2) / 2} ${y2}, ${x2} ${y2}`
          : `M ${x1} ${y1} C ${x1 + 28} ${y1}, ${x1 + 28} ${y2}, ${b.x + nodeW} ${y2}`;
      return `<path class="e2e-edge" data-from="${escapeHtml(e.from_id)}" data-to="${escapeHtml(e.to_id)}" data-edge-type="${escapeHtml(e.edge_type)}" d="${d}" fill="none" stroke="${isFk ? "#fbbf24" : "#38bdf8"}" stroke-width="${
        isFk ? "1.1" : "1.5"
      }"${isFk ? ` stroke-dasharray="4 3"` : ""} marker-end="${isFk ? "url(#e2e-vsc-fk)" : "url(#e2e-vsc-arr)"}" />`;
    })
    .join("");

  const stageAccent = new Map(stages.map((s) => [s.key, s.accent]));
  const nodeSvg = graph.nodes
    .filter((n) => pos.has(n.id))
    .map((n) => {
      const p = pos.get(n.id)!;
      const stroke =
        n.role === "focus"
          ? "#38bdf8"
          : n.role === "downstream"
          ? "#f87171"
          : n.role === "upstream"
          ? "#34d399"
          : stageAccent.get(n.stage) || "#38bdf8";
      const lbl = n.label.length > 23 ? `${n.label.slice(0, 22)}…` : n.label;
      const sub = n.subtitle.length > 29 ? `${n.subtitle.slice(0, 28)}…` : n.subtitle;
      return `<g class="e2e-node" data-id="${escapeHtml(n.id)}" transform="translate(${p.x},${p.y})">
        <title>${escapeHtml(`${n.label} — ${n.subtitle}${n.description ? `\n${n.description}` : ""}\nClick to spotlight lineage`)}</title>
        <rect width="${nodeW}" height="${nodeH}" rx="7" ry="7" fill="rgba(128,128,128,0.10)" stroke="${stroke}" stroke-width="${
        n.role === "focus" ? "2.4" : "1.4"
      }" />
        <text x="10" y="21" fill="currentColor" font-size="11" font-weight="700">${escapeHtml(lbl)}</text>
        <text x="10" y="38" fill="currentColor" opacity="0.65" font-size="9.5">${escapeHtml(sub)}</text>
      </g>`;
    })
    .join("");

  return `<svg width="${width}" height="${height}" viewBox="0 0 ${width} ${height}" xmlns="http://www.w3.org/2000/svg">
    <defs>
      <marker id="e2e-vsc-arr" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse"><path d="M 0 1 L 10 5 L 0 9 z" fill="#38bdf8" /></marker>
      <marker id="e2e-vsc-fk" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="5" markerHeight="5" orient="auto-start-reverse"><path d="M 0 1 L 10 5 L 0 9 z" fill="#fbbf24" /></marker>
    </defs>
    ${bands.join("")}
    ${edgeSvg}
    ${nodeSvg}
  </svg>`;
}

export interface E2ePanelActions {
  hasSqlSources?: boolean;
  attachedSqlDbs?: string[];
  hasPbiConnection?: boolean;
  onOpenOrRun?: (node: E2eLineageGraph["nodes"][number], autoRun: boolean) => Promise<void>;
}

export function openE2eLineagePanel(graph: E2eLineageGraph, actions?: E2ePanelActions): void {
  const panel = vscode.window.createWebviewPanel(
    "streamline.daxE2eLineage",
    shortTabTitle("E2E Lineage", graph.title),
    vscode.ViewColumn.Beside,
    { enableScripts: true, retainContextWhenHidden: true, localResourceRoots: [] }
  );
  const nonce = crypto.randomBytes(16).toString("hex");
  const svg = buildE2eLineageSvg(graph);
  const rows = graph.nodes
    .slice(0, 150)
    .map(
      (n) => `<tr class="e2e-row" data-id="${escapeHtml(n.id)}">
        <td><span class="pill">${escapeHtml(n.stage)}</span></td>
        <td><code>${escapeHtml(n.label)}</code></td>
        <td>${escapeHtml(n.subtitle)}</td>
        <td>${escapeHtml(n.role.toUpperCase())}</td>
        <td>${n.upstream_count}</td>
        <td>${n.downstream_count}</td>
      </tr>`
    )
    .join("");

  const warnBanner =
    graph.warnings && graph.warnings.length > 0
      ? `<div class="warn-box">${graph.warnings.map((w) => escapeHtml(w)).join("<br/>")}</div>`
      : "";

  const safeNodesJson = JSON.stringify(graph.nodes)
    .replace(/</g, "\\u003c")
    .replace(/>/g, "\\u003e")
    .replace(/&/g, "\\u0026")
    .replace(/\u2028/g, "\\u2028")
    .replace(/\u2029/g, "\\u2029");

  const panZoom = svgPanZoomAssets();
  panel.webview.html = `<!DOCTYPE html><html><head><meta charset="UTF-8" />
    <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}'; script-src 'nonce-${nonce}';" />
    ${baseStyle(
      nonce,
      `${panZoom.css}
       .e2e-split { display: grid; grid-template-columns: minmax(0, 1fr) 365px; gap: 12px; align-items: stretch; margin-bottom: 14px; }
       @media (max-width: 900px) { .e2e-split { grid-template-columns: 1fr; } }
       .e2e-canvas-col { min-width: 0; display: flex; flex-direction: column; }
       .e2e-canvas-col .svg-wrap { flex: 1; margin-bottom: 0; max-height: 72vh; min-height: 440px; }
       .e2e-inspector { border: 1px solid var(--vscode-panel-border, #333); border-radius: 6px; background: var(--vscode-sideBar-background); padding: 12px; display: flex; flex-direction: column; gap: 10px; max-height: 72vh; min-height: 440px; overflow: hidden; }
       .insp-empty { color: var(--vscode-descriptionForeground); font-size: 12px; line-height: 1.5; padding: 8px 4px; }
       .insp-hdr-meta { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
       .insp-title { font-size: 14px; font-weight: 700; margin-top: 4px; word-break: break-word; }
       .insp-sub { font-size: 11px; color: var(--vscode-descriptionForeground); margin-top: 2px; }
       .insp-stats { display: grid; grid-template-columns: 1fr 1fr; gap: 6px; }
       .insp-stat { padding: 7px 9px; border-radius: 5px; background: var(--vscode-editor-background); border: 1px solid var(--vscode-panel-border); }
       .insp-stat-lbl { font-size: 9.5px; font-weight: 700; opacity: 0.7; }
       .insp-stat-up { font-size: 15px; font-weight: 700; color: #34d399; }
       .insp-stat-dn { font-size: 15px; font-weight: 700; color: #f87171; }
       .insp-box { padding: 7px 9px; border-radius: 5px; background: var(--vscode-editor-background); border: 1px solid var(--vscode-panel-border); display: flex; flex-direction: column; gap: 4px; }
       .insp-box.is-expanded { flex: 1; min-height: 0; }
       .insp-box-hdr { display: flex; align-items: center; justify-content: space-between; gap: 6px; }
       .insp-box-lbl { font-size: 10px; font-weight: 700; opacity: 0.72; letter-spacing: 0.04em; }
       .insp-box-actions { display: flex; align-items: center; gap: 3px; }
       .insp-actions { display: flex; gap: 6px; }
       .insp-actions .btn { flex: 1; justify-content: center; text-align: center; padding: 5px 10px; font-size: 11.5px; }
       .btn-xs { padding: 2px 6px; font-size: 10px; border-radius: 3px; }
       .btn-run { background: var(--vscode-button-background); color: var(--vscode-button-foreground); font-weight: 600; }
       .btn-run:hover { background: var(--vscode-button-hoverBackground); }
       .insp-desc { font-size: 11.5px; line-height: 1.45; white-space: pre-wrap; word-break: break-word; max-height: 96px; overflow-y: auto; }
       .insp-box.is-expanded .insp-desc { max-height: none; flex: 1; }
       .insp-tabs { display: grid; grid-template-columns: 1fr 1fr; gap: 4px; padding: 3px; border-radius: 6px; background: var(--vscode-editor-background); border: 1px solid var(--vscode-panel-border); }
       .insp-tab { height: 24px; border: none; border-radius: 4px; font-size: 11px; font-weight: 500; cursor: pointer; background: transparent; color: var(--vscode-descriptionForeground); }
       .insp-tab.is-active { background: var(--vscode-sideBar-background); color: var(--vscode-foreground); font-weight: 700; }
       .insp-pane { flex: 1; min-height: 0; display: flex; flex-direction: column; gap: 5px; }
       .insp-code { margin: 0; padding: 9px; border-radius: 5px; border: 1px solid var(--vscode-panel-border); background: var(--vscode-editor-background); font-family: var(--vscode-editor-font-family); font-size: 11px; line-height: 1.5; white-space: pre-wrap; overflow-wrap: break-word; overflow: auto; flex: 1; min-height: 0; max-height: none; }
       .insp-code.no-wrap { white-space: pre; overflow-wrap: normal; }
       .insp-search { width: 100%; padding: 4px 8px; border-radius: 4px; border: 1px solid var(--vscode-input-border, var(--vscode-panel-border)); background: var(--vscode-input-background); color: var(--vscode-input-foreground); font-size: 11px; }
       .insp-cols { flex: 1; min-height: 0; overflow-y: auto; display: flex; flex-direction: column; gap: 6px; padding-right: 2px; }
       .insp-col-card { padding: 7px 9px; border-radius: 5px; background: var(--vscode-editor-background); border: 1px solid var(--vscode-panel-border); flex-shrink: 0; }
       .insp-col-card.is-clickable { cursor: pointer; }
       .insp-col-top { display: flex; align-items: center; justify-content: space-between; gap: 6px; }
       .insp-col-name { font-family: var(--vscode-editor-font-family); font-size: 11.5px; font-weight: 700; word-break: break-word; }
       .insp-col-type { font-family: var(--vscode-editor-font-family); font-size: 10px; opacity: 0.78; padding: 1px 6px; border-radius: 4px; border: 1px solid var(--vscode-panel-border); background: var(--vscode-sideBar-background); flex-shrink: 0; }
       .insp-col-desc { margin-top: 4px; font-size: 11px; line-height: 1.45; color: var(--vscode-descriptionForeground); white-space: pre-wrap; word-break: break-word; display: -webkit-box; -webkit-line-clamp: 3; -webkit-box-orient: vertical; overflow: hidden; }
       .insp-col-card.is-open .insp-col-desc { display: block; overflow: visible; }
       .insp-col-more { margin-top: 3px; font-size: 10px; font-weight: 600; color: var(--vscode-textLink-foreground, #38bdf8); }
       .is-hidden { display: none; }
       .e2e-node { cursor: pointer; transition: opacity 140ms ease; }
       .e2e-edge { transition: opacity 140ms ease; }
       .e2e-row { cursor: pointer; }
       .e2e-row:hover { background: var(--vscode-list-hoverBackground); }
       .is-dim { opacity: 0.12; }
       .is-edge-dim { opacity: 0.05; }
       .warn-box { padding: 8px 10px; border: 1px solid var(--vscode-editorWarning-foreground, #b45309); border-radius: 6px; color: var(--vscode-editorWarning-foreground, #b45309); margin-bottom: 12px; font-size: 12px; }
       pre { padding: 10px; border: 1px solid var(--vscode-panel-border); border-radius: 6px; overflow: auto; }`
    )}
  </head><body>
    <div class="hdr">
      <h2>End-to-End Cross-Stack Lineage: ${escapeHtml(graph.title)}</h2>
      <span class="pill">${graph.nodes.length} nodes</span>
      <span class="pill">${graph.edges.length} edges</span>
      ${graph.focus_node ? `<span class="pill">Upstream: ${graph.upstream_count} · Blast Radius: ${graph.downstream_count}</span>` : ""}
      <span class="spacer"></span>
      <button class="btn" id="copyMermaid">Copy Mermaid</button>
    </div>
    ${warnBanner}
    ${panZoom.toolbarHtml}
    <div class="e2e-split">
      <div class="e2e-canvas-col">
        <div class="svg-wrap">${svg}</div>
      </div>
      <aside class="e2e-inspector" id="e2eInspector">
        <div class="insp-empty">Click any node in the graph (or any row below) to spotlight its lineage and inspect its SQL, Power Query M, DAX definition, descriptions, and columns.</div>
      </aside>
    </div>
    <h3>Nodes (${graph.nodes.length})</h3>
    <table><thead><tr><th>Stage</th><th>Object</th><th>Source / Context</th><th>Role</th><th>Up</th><th>Down</th></tr></thead><tbody>${rows}</tbody></table>
    <h3>Mermaid Flowchart</h3>
    <pre>${escapeHtml(graph.mermaid)}</pre>
    <script id="e2eNodesData" type="application/json">${safeNodesJson}</script>
    <script nonce="${nonce}">
      const vscode = acquireVsCodeApi();
      document.getElementById("copyMermaid").addEventListener("click", () => vscode.postMessage({ type: "copyMermaid" }));
      ${panZoom.script}
      (function initE2eInspectorAndSpotlight() {
        const nodesDataEl = document.getElementById("e2eNodesData");
        const inspector = document.getElementById("e2eInspector");
        const allNodes = nodesDataEl ? JSON.parse(nodesDataEl.textContent || "[]") : [];
        const nodeById = new Map(allNodes.map((n) => [n.id, n]));
        const svgNodes = Array.from(document.querySelectorAll(".e2e-node"));
        const svgEdges = Array.from(document.querySelectorAll(".e2e-edge"));
        const tableRows = Array.from(document.querySelectorAll(".e2e-row"));

        function formatEmbeddedSql(sql, baseIndent) {
          const unescaped = sql
            .replace(/#\\(lf\\)/gi, "\\n")
            .replace(/#\\(cr\\)/gi, "")
            .replace(/#\\(tab\\)/gi, "  ")
            .replace(/\\s+/g, " ")
            .trim();
          let formatted = unescaped.replace(
            /\\s+(FROM|WHERE|GROUP BY|ORDER BY|HAVING|INNER JOIN|LEFT OUTER JOIN|LEFT JOIN|RIGHT OUTER JOIN|RIGHT JOIN|FULL OUTER JOIN|FULL JOIN|CROSS JOIN|JOIN|UNION ALL|UNION)\\b/gi,
            "\\n" + baseIndent + "$1"
          );
          formatted = formatted.replace(
            /^(SELECT(?:\\s+DISTINCT)?(?:\\s+TOP\\s+\\d+)?)\\s+([\\s\\S]*?)(\\n[\\s]*FROM\\b|$)/i,
            (_m, selKw, colsRaw, tail) => {
              const cols = [];
              let depth = 0;
              let buf = "";
              for (const ch of colsRaw) {
                if (ch === "(") depth++;
                else if (ch === ")") depth = Math.max(0, depth - 1);
                if (ch === "," && depth === 0) {
                  if (buf.trim()) cols.push(buf.trim());
                  buf = "";
                } else {
                  buf += ch;
                }
              }
              if (buf.trim()) cols.push(buf.trim());
              if (cols.length < 3) return selKw + " " + colsRaw.trim() + tail;
              return selKw + "\\n" + baseIndent + "  " + cols.join(",\\n" + baseIndent + "  ") + tail;
            }
          );
          return "\\n" + baseIndent + formatted + "\\n" + baseIndent.slice(0, Math.max(0, baseIndent.length - 2));
        }

        function formatPowerQueryM(raw) {
          const normalized = raw.replace(/\\r\\n/g, "\\n").replace(/\\t/g, "  ");
          const expandedLists = normalized.replace(
            /\\{\\s*("[^"]*"(?:\\s*,\\s*"[^"]*"){2,})\\s*\\}/g,
            (full, inner) => {
              const items = inner.match(/"[^"]*"/g) || [];
              if (items.length < 3) return full;
              return "{\\n    " + items.join(",\\n    ") + "\\n  }";
            }
          );
          const expandedSql = expandedLists.replace(
            /"((?:""|[^"])*)"/g,
            (full, inner) => {
              if (inner.length > 55 && /\\bSELECT\\b/i.test(inner) && /\\bFROM\\b/i.test(inner)) {
                return '"' + formatEmbeddedSql(inner, "      ") + '"';
              }
              return full;
            }
          );
          const lines = expandedSql.split("\\n");
          const out = [];
          let inSql = false;
          for (const line of lines) {
            if (inSql) {
              out.push(line);
              if (line.trim().startsWith('"')) inSql = false;
              continue;
            }
            const trimmed = line.trim();
            if (!trimmed) {
              if (out.length > 0 && out[out.length - 1] !== "") out.push("");
              continue;
            }
            if (trimmed.startsWith("//") || /^let$/i.test(trimmed) || /^in$/i.test(trimmed)) {
              out.push(trimmed);
            } else if (trimmed.startsWith("[Query") || trimmed.startsWith('"')) {
              const clean = trimmed.replace(/(#"[^"]+")\\s*=\\s*/g, "$1 = ").replace(/\\[Query\\s*=\\s*/i, "[Query = ");
              out.push("    " + clean);
              if (clean.endsWith('"') && ((clean.match(/"/g) || []).length % 2 === 1)) inSql = true;
            } else if (trimmed === "})" || trimmed === "}," || trimmed === "}" || trimmed === ")") {
              out.push("  " + trimmed);
            } else {
              const clean = trimmed.replace(/(#"[^"]+")\\s*=\\s*/g, "$1 = ").replace(/,([A-Za-z_][A-Za-z0-9_]*)=/g, ", $1 = ");
              out.push("  " + clean);
              if (clean.endsWith('"') && ((clean.match(/"/g) || []).length % 2 === 1)) inSql = true;
            }
          }
          return out.join("\\n").trim();
        }

        function el(tag, cls, text) {
          const node = document.createElement(tag);
          if (cls) node.className = cls;
          if (text !== undefined) node.textContent = text;
          return node;
        }

        const outAdj = new Map();
        const inAdj = new Map();
        svgEdges.forEach((p) => {
          if (p.getAttribute("data-edge-type") === "sql_fk") return;
          const f = p.getAttribute("data-from");
          const t = p.getAttribute("data-to");
          if (!f || !t) return;
          if (!outAdj.has(f)) outAdj.set(f, []);
          outAdj.get(f).push(t);
          if (!inAdj.has(t)) inAdj.set(t, []);
          inAdj.get(t).push(f);
        });

        let activeId = null;

        function renderInspector(node) {
          if (!inspector) return;
          inspector.replaceChildren();
          if (!node) {
            inspector.appendChild(
              el("div", "insp-empty", "Click any node in the graph (or any row below) to spotlight its lineage and inspect its SQL, Power Query M, DAX definition, descriptions, and columns.")
            );
            return;
          }

          let activeTab = node.detail_code ? "code" : "details";
          let descMode = "normal";
          let codeMode = "normal";
          let wrapCode = true;
          let colFilter = "";

          function rerender() {
            inspector.replaceChildren();
            const hdr = el("div");
            const meta = el("div", "insp-hdr-meta");
            meta.appendChild(el("span", "pill", (node.stage || "").replace(/_/g, " ").toUpperCase()));
            meta.appendChild(el("span", "muted", (node.engine || "").toUpperCase() + " · " + (node.role || "").toUpperCase()));
            hdr.appendChild(meta);
            hdr.appendChild(el("div", "insp-title", node.label || ""));
            if (node.subtitle) hdr.appendChild(el("div", "insp-sub", node.subtitle));
            inspector.appendChild(hdr);

            if (codeMode !== "expanded") {
              const stats = el("div", "insp-stats");
              const upCard = el("div", "insp-stat");
              upCard.appendChild(el("div", "insp-stat-lbl", "UPSTREAM"));
              upCard.appendChild(el("div", "insp-stat-up", String(node.upstream_count || 0)));
              const dnCard = el("div", "insp-stat");
              dnCard.appendChild(el("div", "insp-stat-lbl", "DOWNSTREAM"));
              dnCard.appendChild(el("div", "insp-stat-dn", String(node.downstream_count || 0)));
              stats.append(upCard, dnCard);
              inspector.appendChild(stats);

              const hasSqlSources = ${JSON.stringify(actions?.hasSqlSources ?? Boolean(graph.sql_engine))};
              const attachedSqlDbs = new Set(${JSON.stringify(actions?.attachedSqlDbs ?? [])});
              const hasPbiConnection = ${JSON.stringify(actions?.hasPbiConnection ?? true)};
              const nonSqlEngines = new Set([
                "excel", "csv", "parquet", "json", "xml", "file", "folder",
                "adls", "sharepoint", "odata", "web_api", "dataverse",
                "salesforce", "enter_data", "pbip_report", "power_bi",
              ]);
              const nodeSubAfterDot = String(node.subtitle || "").includes(" · ")
                ? String(node.subtitle || "").split(" · ").slice(1).join(" · ").trim()
                : "";
              const nodeDbHint = nodeSubAfterDot.split(".")[0]?.trim().toLowerCase() || "";
              const dbMatched =
                attachedSqlDbs.size === 0 || !nodeDbHint || attachedSqlDbs.has(nodeDbHint);
              const isRunnableSql =
                hasSqlSources &&
                dbMatched &&
                (node.stage === "sql_view" || node.stage === "sql_table") &&
                !nonSqlEngines.has(String(node.engine || "").toLowerCase()) &&
                !/\\(Cross-Workspace\\)/i.test(String(node.subtitle || ""));
              const canRun = (node.stage === "dax_measure" && hasPbiConnection) || isRunnableSql;
              if (canRun || (node.detail_code && node.detail_code.trim() && (node.stage === "dax_measure" || node.stage === "sql_view" || node.stage === "sql_table"))) {
                const actRow = el("div", "insp-actions");
                if (canRun) {
                  const runBtn = el(
                    "button",
                    "btn btn-run",
                    node.stage === "dax_measure" ? "▶ Run DAX" : "▶ Preview Top 100"
                  );
                  runBtn.addEventListener("click", () => {
                    vscode.postMessage({ type: "runNode", nodeId: node.id });
                  });
                  actRow.appendChild(runBtn);
                }
                if (node.detail_code && node.detail_code.trim()) {
                  const openBtn = el("button", "btn", node.stage === "dax_measure" ? "Open DAX" : "Open SQL");
                  openBtn.addEventListener("click", () => {
                    vscode.postMessage({
                      type: "openCode",
                      nodeId: node.id,
                      code: node.detail_code,
                      language: node.stage === "dax_measure" ? "dax" : "sql",
                    });
                  });
                  actRow.appendChild(openBtn);
                }
                inspector.appendChild(actRow);
              }

              if (node.description && node.description.trim()) {
                const descBox = el("div", "insp-box" + (descMode === "expanded" ? " is-expanded" : ""));
                const dhdr = el("div", "insp-box-hdr");
                dhdr.appendChild(el("span", "insp-box-lbl", "DESCRIPTION"));
                const dActs = el("div", "insp-box-actions");
                if (descMode !== "minimized") {
                  const expBtn = el("button", "btn btn-xs", descMode === "expanded" ? "Compact" : "Expand");
                  expBtn.addEventListener("click", () => { descMode = descMode === "expanded" ? "normal" : "expanded"; rerender(); });
                  dActs.appendChild(expBtn);
                }
                const minBtn = el("button", "btn btn-xs", descMode === "minimized" ? "Show" : "Minimize");
                minBtn.addEventListener("click", () => { descMode = descMode === "minimized" ? "normal" : "minimized"; rerender(); });
                dActs.appendChild(minBtn);
                dhdr.appendChild(dActs);
                descBox.appendChild(dhdr);
                if (descMode !== "minimized") {
                  descBox.appendChild(el("div", "insp-desc", node.description));
                }
                inspector.appendChild(descBox);
              }
            }

            const hasCode = Boolean(node.detail_code && node.detail_code.trim());
            const metaList = Array.isArray(node.metadata) ? node.metadata : [];
            const hasMeta = metaList.length > 0;
            const codeLabel =
              node.stage === "dax_measure"
                ? "DAX Expression"
                : node.stage === "pbi_table"
                ? "Partition M"
                : node.stage === "report_visual"
                ? "Visual Bindings"
                : "SQL / Source";
            const metaLabel =
              node.stage === "pbi_table" || node.stage === "sql_table" || node.stage === "sql_view"
                ? "Columns (" + metaList.length + ")"
                : "Details (" + metaList.length + ")";

            if (hasCode && hasMeta) {
              const tabs = el("div", "insp-tabs");
              const tCode = el("button", "insp-tab" + (activeTab === "code" ? " is-active" : ""), codeLabel);
              tCode.addEventListener("click", () => { activeTab = "code"; rerender(); });
              const tMeta = el("button", "insp-tab" + (activeTab === "details" ? " is-active" : ""), metaLabel);
              tMeta.addEventListener("click", () => { activeTab = "details"; codeMode = "normal"; rerender(); });
              tabs.append(tCode, tMeta);
              inspector.appendChild(tabs);
            }

            if (hasCode && (activeTab === "code" || !hasMeta)) {
              const pane = el("div", "insp-pane");
              const chdr = el("div", "insp-box-hdr");
              chdr.appendChild(el("span", "insp-box-lbl", codeLabel.toUpperCase()));
              const cActs = el("div", "insp-box-actions");
              if (codeMode !== "minimized") {
                const expBtn = el("button", "btn btn-xs", codeMode === "expanded" ? "Compact" : "Expand");
                expBtn.addEventListener("click", () => { codeMode = codeMode === "expanded" ? "normal" : "expanded"; rerender(); });
                const wrapBtn = el("button", "btn btn-xs", wrapCode ? "No Wrap" : "Wrap");
                wrapBtn.addEventListener("click", () => { wrapCode = !wrapCode; rerender(); });
                cActs.append(expBtn, wrapBtn);
              }
              const minBtn = el("button", "btn btn-xs", codeMode === "minimized" ? "Show" : "Minimize");
              minBtn.addEventListener("click", () => { codeMode = codeMode === "minimized" ? "normal" : "minimized"; rerender(); });
              const copyBtn = el("button", "btn btn-xs", "Copy");
              copyBtn.addEventListener("click", () => {
                vscode.postMessage({ type: "copyText", text: node.detail_code, label: node.label });
              });
              cActs.append(minBtn, copyBtn);
              chdr.appendChild(cActs);
              pane.appendChild(chdr);

              if (codeMode !== "minimized") {
                const displayCode =
                  node.stage === "pbi_table" && /\\blet\\b/i.test(node.detail_code)
                    ? formatPowerQueryM(node.detail_code)
                    : node.detail_code;
                const pre = el("pre", "insp-code" + (wrapCode ? "" : " no-wrap"), displayCode);
                pane.appendChild(pre);
              }
              inspector.appendChild(pane);
            }

            if (hasMeta && (activeTab === "details" || !hasCode)) {
              const pane = el("div", "insp-pane");
              if (metaList.length >= 6) {
                const inp = document.createElement("input");
                inp.type = "text";
                inp.className = "insp-search";
                inp.placeholder = "Filter " + metaList.length + " items...";
                inp.value = colFilter;
                inp.addEventListener("input", () => {
                  colFilter = inp.value;
                  renderColsList();
                });
                pane.appendChild(inp);
              }
              const colsWrap = el("div", "insp-cols");
              pane.appendChild(colsWrap);

              function renderColsList() {
                colsWrap.replaceChildren();
                const q = colFilter.trim().toLowerCase();
                metaList.forEach((raw) => {
                  if (q && !raw.toLowerCase().includes(q)) return;
                  const dashIdx = raw.indexOf(" — ");
                  const head = dashIdx >= 0 ? raw.slice(0, dashIdx) : raw;
                  const desc = dashIdx >= 0 ? raw.slice(dashIdx + 3) : "";
                  const m = head.match(/^(.+?)\\s*\\(([^()]+)\\)$/);
                  const colName = m ? m[1] : head;
                  const colType = m ? m[2] : "";
                  const isLong = desc.length > 130;

                  const card = el("div", "insp-col-card" + (isLong ? " is-clickable" : ""));
                  const top = el("div", "insp-col-top");
                  top.appendChild(el("span", "insp-col-name", colName));
                  if (colType) top.appendChild(el("span", "insp-col-type", colType));
                  card.appendChild(top);
                  if (desc) {
                    card.appendChild(el("div", "insp-col-desc", desc));
                    if (isLong) {
                      const more = el("div", "insp-col-more", "Read more...");
                      card.addEventListener("click", () => {
                        const open = card.classList.toggle("is-open");
                        more.textContent = open ? "Show less" : "Read more...";
                      });
                      card.appendChild(more);
                    }
                  }
                  colsWrap.appendChild(card);
                });
              }

              renderColsList();
              inspector.appendChild(pane);
            }
          }

          rerender();
        }

        function selectNode(id, allowToggle) {
          activeId = allowToggle && id === activeId ? null : id;
          if (!activeId) {
            svgNodes.forEach((n) => n.classList.remove("is-dim"));
            svgEdges.forEach((e) => e.classList.remove("is-edge-dim"));
            renderInspector(null);
            return;
          }
          const up = new Set();
          const down = new Set();
          const qUp = [activeId];
          while (qUp.length) {
            const cur = qUp.shift();
            (inAdj.get(cur) || []).forEach((prev) => { if (prev !== activeId && !up.has(prev)) { up.add(prev); qUp.push(prev); } });
          }
          const qDn = [activeId];
          while (qDn.length) {
            const cur = qDn.shift();
            (outAdj.get(cur) || []).forEach((nxt) => { if (nxt !== activeId && !down.has(nxt)) { down.add(nxt); qDn.push(nxt); } });
          }
          const touched = new Set([activeId, ...up, ...down]);
          svgNodes.forEach((n) => {
            const nid = n.getAttribute("data-id");
            n.classList.toggle("is-dim", !touched.has(nid));
          });
          svgEdges.forEach((e) => {
            const f = e.getAttribute("data-from");
            const t = e.getAttribute("data-to");
            const inUp = (f === activeId || up.has(f)) && (t === activeId || up.has(t));
            const inDn = (f === activeId || down.has(f)) && (t === activeId || down.has(t));
            e.classList.toggle("is-edge-dim", !(inUp || inDn));
          });
          renderInspector(nodeById.get(activeId) || null);
        }

        svgNodes.forEach((n) => {
          n.addEventListener("click", (ev) => {
            ev.stopPropagation();
            if (window.__streamlineConsumeDrag && window.__streamlineConsumeDrag()) return;
            selectNode(n.getAttribute("data-id"), true);
          });
        });
        tableRows.forEach((tr) => {
          tr.addEventListener("click", () => {
            selectNode(tr.getAttribute("data-id"), false);
          });
        });
        const svgEl = document.querySelector(".svg-wrap svg");
        if (svgEl) {
          svgEl.addEventListener("click", () => {
            if (window.__streamlineConsumeDrag && window.__streamlineConsumeDrag()) return;
            selectNode(null, false);
          });
        }

        // Auto-select the focused node on open so its SQL/M/DAX & columns are visible right away
        const focusNode = allNodes.find((n) => n.role === "focus");
        if (focusNode) {
          activeId = focusNode.id;
          renderInspector(focusNode);
        }
      })();
    </script>
  </body></html>`;

  panel.webview.onDidReceiveMessage(async (msg) => {
    if (!msg || typeof msg !== "object") return;
    if (msg.type === "copyMermaid") {
      await vscode.env.clipboard.writeText(graph.mermaid);
      vscode.window.showInformationMessage("Copied End-to-End Mermaid flowchart LR to clipboard.");
    } else if (msg.type === "copyText" && typeof msg.text === "string") {
      await vscode.env.clipboard.writeText(msg.text);
      vscode.window.showInformationMessage(`Copied ${msg.label || "definition"} to clipboard.`);
    } else if (msg.type === "runNode" && typeof msg.nodeId === "string") {
      const target = graph.nodes.find((n) => n.id === msg.nodeId);
      if (target && actions?.onOpenOrRun) {
        await actions.onOpenOrRun(target, true);
      }
    } else if (msg.type === "openCode" && typeof msg.code === "string") {
      const target = typeof msg.nodeId === "string" ? graph.nodes.find((n) => n.id === msg.nodeId) : undefined;
      if (target && actions?.onOpenOrRun) {
        await actions.onOpenOrRun(target, false);
        return;
      }
      const lang = msg.language === "dax" ? "dax" : "sql";
      const doc = await vscode.workspace.openTextDocument({ language: lang, content: msg.code });
      await vscode.window.showTextDocument(doc, vscode.ViewColumn.Active);
    }
  });
}
