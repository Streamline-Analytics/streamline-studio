import { dependencyRanks, lineageLanes } from "./lineageLanes";
import { initialHistory, isRefreshing, refreshFailure, refreshKey, RefreshSession, type RefreshReceipt } from "./refreshHistory";
import * as crypto from "crypto";
import * as os from "os";
import * as path from "path";
import * as vscode from "vscode";
import {
  ActivitySession,
  AllQueriesEvent,
  BenchmarkReport,
  BpaReport,
  CiGateReport,
  ConnectionProfile,
  DiffReport,
  E2eLineageGraph,
  ErGraph,
  LoadTestReport,
  MeasureEditApplyResult,
  MeasureEditPreview,
  MeasureEditSpec,
  MeasureLineageGraph,
  ModelDriftDiff,
  ModelDriftSnapshot,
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

// M19 & M20: Shared UTC parser & live cross-panel time-mode broadcaster for VS Code / Cursor
const activeTimeModePanels = new Set<vscode.WebviewPanel>();

export function registerTimeModePanel(panel: vscode.WebviewPanel): void {
  activeTimeModePanels.add(panel);
  panel.onDidDispose(() => activeTimeModePanels.delete(panel));
}

export function broadcastTimeMode(mode: "local" | "utc", sourcePanel?: vscode.WebviewPanel): void {
  for (const p of activeTimeModePanels) {
    if (p === sourcePanel) continue;
    try {
      void p.webview.postMessage({ type: "syncTimeMode", mode });
    } catch {
      activeTimeModePanels.delete(p);
    }
  }
}

export function parseUtcTimestampShared(
  raw: string | number | null | undefined,
  epochUnit?: "s" | "ms"
): Date | null {
  if (raw === null || raw === undefined || raw === "") return null;
  if (typeof raw === "number") {
    if (!Number.isFinite(raw)) return null;
    const ms =
      epochUnit === "ms"
        ? raw
        : epochUnit === "s"
        ? raw * 1000
        : Math.abs(raw) < 1e11
        ? raw * 1000
        : raw;
    const d = new Date(ms);
    return Number.isNaN(d.getTime()) ? null : d;
  }
  const s = String(raw).trim();
  if (!s) return null;
  if (/^-?\d{1,13}$/.test(s)) {
    const num = Number(s);
    if (Number.isFinite(num)) {
      const ms =
        epochUnit === "ms"
          ? num
          : epochUnit === "s"
          ? num * 1000
          : Math.abs(num) < 1e11
          ? num * 1000
          : num;
      const d = new Date(ms);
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
}

function inlineParseUtcFn(): string {
  return `function parseUtc(raw, epochUnit) {
          if (raw === null || raw === undefined || raw === "") return null;
          if (typeof raw === "number") {
            if (!Number.isFinite(raw)) return null;
            const ms = epochUnit === "ms" ? raw : epochUnit === "s" ? raw * 1000 : (Math.abs(raw) < 1e11 ? raw * 1000 : raw);
            const d = new Date(ms);
            return Number.isNaN(d.getTime()) ? null : d;
          }
          const s = String(raw).trim();
          if (!s) return null;
          if (/^-?\\d{1,13}$/.test(s)) {
            const num = Number(s);
            if (Number.isFinite(num)) {
              const ms = epochUnit === "ms" ? num : epochUnit === "s" ? num * 1000 : (Math.abs(num) < 1e11 ? num * 1000 : num);
              const d = new Date(ms);
              return Number.isNaN(d.getTime()) ? null : d;
            }
          }
          let norm = s.replace(/\\s+UTC$/i, "Z").replace(/^(\\d{4}-\\d{2}-\\d{2})\\s+(\\d{2}:\\d{2}(?::\\d{2}(?:\\.\\d+)?)?)/, "$1T$2");
          if (/^\\d{4}-\\d{2}-\\d{2}T\\d{2}:\\d{2}/.test(norm) && !/(?:[zZ]|[+-]\\d{2}(?::?\\d{2})?)$/.test(norm)) {
            norm += "Z";
          }
          const d = new Date(norm);
          return Number.isNaN(d.getTime()) ? null : d;
        }`;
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
  if (s === "changed") {
    return "st-modified";
  }
  if (s === "same" || s === "added" || s === "modified" || s === "removed") {
    return `st-${s}`;
  }
  return "st-same";
}

// Analyses open as tabs in the current editor group. Opening one after
// another must not split the workbench into progressively narrower columns.
function baseStyle(nonce: string, extraCss = ""): string {
  return `<style nonce="${nonce}">
    * { box-sizing: border-box; }
    body { font-family: var(--vscode-font-family); color: var(--vscode-foreground); background: var(--vscode-editor-background); margin: 0; padding: 14px; font-size: 12px; }
    .hdr { display: flex; align-items: center; gap: 10px; margin-bottom: 12px; padding-bottom: 8px; border-bottom: 1px solid var(--vscode-panel-border); flex-wrap: wrap; }
    .hdr h2 { margin: 0; font-size: 14px; min-width: 0; }
    body { overflow-wrap: anywhere; }
    .hdr > *, .btn, .pill, .card { min-width: 0; max-width: 100%; }
    .btn { font-family: inherit; }
    .btn:focus-visible { outline: 1px solid var(--vscode-focusBorder); outline-offset: 2px; }
    .table-scroll { max-width: 100%; overflow-x: auto; }
    @media (max-width: 600px) {
      body { padding: 8px; }
      .hdr { gap: 6px; margin-bottom: 8px; }
      .hdr h2 { flex-basis: 100%; }
      .hdr .spacer { display: none; }
      body > table { display: block; overflow-x: auto; }
    }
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
    .cards { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(220px, 100%), 1fr)); gap: 8px; margin-top: 8px; }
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
    vscode.ViewColumn.Active,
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
    function attachGraphViewport(svgEl, svgNodes, svgEdges) {
    // Keep the complete index for search and impact. Attach only geometry
    // intersecting the visible SVG (plus overscan) while panning or zooming.
    const wrap = svgEl.parentElement;
    const nodeLayer = document.getElementById("graphNodes");
    const edgeLayer = document.getElementById("graphEdges");
    const positions = new Map();
    const bounds = [];
    for (const node of svgNodes) {
      const t = node.transform.baseVal.getItem(0).matrix;
      const box = [t.e, t.f, t.e + 204, t.f + 56];
      positions.set(node.dataset.id, box);
      bounds.push([node, nodeLayer, box]);
    }
    for (const edge of svgEdges) {
      const a = positions.get(edge.dataset.from), b = positions.get(edge.dataset.to);
      if (!a || !b) continue;
      bounds.push([edge, edgeLayer, [Math.min(a[0], b[0]), Math.min(a[1], b[1]),
        Math.max(a[2], b[2]) + 28, Math.max(a[3], b[3])]]);
    }
    let frame = 0;
    function updateViewport() {
      frame = 0;
      const matrix = svgEl.getScreenCTM();
      if (!matrix || !matrix.a || !matrix.d) return;
      const rect = wrap.getBoundingClientRect();
      const left = (rect.left - matrix.e - 160) / matrix.a;
      const top = (rect.top - matrix.f - 160) / matrix.d;
      const right = (rect.right - matrix.e + 160) / matrix.a;
      const bottom = (rect.bottom - matrix.f + 160) / matrix.d;
      for (const [element, layer, box] of bounds) {
        const show = box[2] >= left && box[0] <= right && box[3] >= top && box[1] <= bottom;
        if (show && !element.isConnected) layer.appendChild(element);
        else if (!show && element.isConnected) element.remove();
      }
    }
    function queueViewport() {
      if (!frame) frame = requestAnimationFrame(updateViewport);
    }
    const resize = new ResizeObserver(queueViewport);
    resize.observe(wrap);
    resize.observe(svgEl);
    wrap.addEventListener("scroll", queueViewport, {passive:true});
    updateViewport();
    }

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
  const nodes = graph.nodes;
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
  // Each dependency is visited once. Cycles keep their current incoming rank.
  const children = new Map<string, string[]>();
  const remaining = new Map<string, number>();
  for (const [child, parents] of preds) {
    remaining.set(child, parents.length);
    for (const parent of parents) {
      const list = children.get(parent) ?? [];
      list.push(child);
      children.set(parent, list);
    }
  }
  const queue = nodes.filter((n) => !remaining.has(n.id)).map((n) => n.id);
  for (let i = 0; i < queue.length; i++) {
    const parent = queue[i];
    for (const child of children.get(parent) ?? []) {
      rank.set(child, Math.max(rank.get(child) ?? 0, (rank.get(parent) ?? 0) + 1));
      const pending = (remaining.get(child) ?? 1) - 1;
      remaining.set(child, pending);
      if (!pending) queue.push(child);
    }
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
      return `<path class="er-edge" data-from="${escapeHtml(e.from_id)}" data-to="${escapeHtml(e.to_id)}" d="${d}" fill="none" stroke="${stroke}" stroke-width="${isLin ? "1.6" : "1.2"}"${dash} marker-end="${marker}"><title>${tip}</title></path>`;
    })
    .join("");

  const nodeSvg = nodes
    .map((n) => {
      const p = pos.get(n.id)!;
      const stroke = n.kind === "VIEW" ? "#34d399" : "#38bdf8";
      const label = n.name.length > 24 ? `${n.name.slice(0, 23)}…` : n.name;
      const meta = `${n.schema} · ${n.kind} · ${n.columns.length} cols`;
      const metaTrim = meta.length > 30 ? `${meta.slice(0, 29)}…` : meta;
      return `<g class="er-node" data-id="${escapeHtml(n.id)}" transform="translate(${p.x},${p.y})">
        <title>${escapeHtml(`${n.id} (${n.kind} · ${n.columns.length} columns)`)}</title>
        <rect width="${nodeW}" height="${nodeH}" rx="7" ry="7" fill="rgba(128,128,128,0.10)" stroke="${stroke}" stroke-width="1.4" />
        <text x="10" y="21" fill="currentColor" font-size="11.5" font-weight="700">${escapeHtml(label)}</text>
        <text x="10" y="38" fill="currentColor" opacity="0.65" font-size="9.5">${escapeHtml(metaTrim)}</text>
      </g>`;
    })
    .join("");

  return `<svg width="${width}" height="${height}" viewBox="0 0 ${width} ${height}" xmlns="http://www.w3.org/2000/svg">
    <defs>
      <marker id="vsc-lin" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse"><path d="M 0 1 L 10 5 L 0 9 z" fill="#38bdf8" /></marker>
      <marker id="vsc-fk" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="5" markerHeight="5" orient="auto-start-reverse"><path d="M 0 1 L 10 5 L 0 9 z" fill="#fbbf24" /></marker>
    </defs>
    <g id="graphEdges">${edgeSvg}</g>
    <g id="graphNodes">${nodeSvg}</g>
  </svg>`;
}

export function showLineagePanel(title: string, graph: ErGraph): void {
  const panel = vscode.window.createWebviewPanel(
    "streamline.lineage",
    shortTabTitle("Lineage", title),
    vscode.ViewColumn.Active,
    { enableScripts: true, retainContextWhenHidden: true, localResourceRoots: [] }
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
      <h2>ER &amp; view lineage · ${escapeHtml(title)}</h2>
      <span class="pill">${graph.nodes.length} objects</span>
      <span class="pill">${graph.edges.length} links</span>
      <span class="spacer"></span>
      <button class="btn" data-action="copy" data-kind="lineage">Copy Lineage Mermaid</button>
      <button class="btn" data-action="copy" data-kind="er">Copy ER Mermaid</button>
      <button class="btn" data-action="open" data-kind="lineage">Open as Markdown</button>
    </div>
    <div class="legend">
      <span><strong class="dot-tbl">■</strong> Table</span>
      <span><strong class="dot-view">■</strong> View</span>
      <span><strong class="dot-tbl">──►</strong> View Lineage</span>
      <span><strong class="dot-fk">- -►</strong> Inferred foreign key</span>
    </div>
    ${(graph.warnings ?? []).map((w) => `<p class="muted">${escapeHtml(w)}</p>`).join("")}
    ${panZoom.toolbarHtml}
    <div class="svg-wrap">${svgGraph}</div>
    <h3>Dependencies &amp; Relationships (${graph.edges.length})</h3>
    ${
      graph.edges.length > 0
        ? `<div class="table-scroll"><table><thead><tr><th>From</th><th>Type</th><th>To</th><th>Detail</th></tr></thead><tbody>${edgesRows}</tbody></table></div>`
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
      const svgEl = document.querySelector(".svg-wrap svg");
      if (svgEl) attachGraphViewport(svgEl,
        Array.from(svgEl.querySelectorAll(".er-node")), Array.from(svgEl.querySelectorAll(".er-edge")));
    </script>
  </body></html>`;
}

export function showDiffPanel(title: string, report: DiffReport): void {
  const panel = vscode.window.createWebviewPanel(
    "streamline.diff",
    shortTabTitle("Diff", title),
    vscode.ViewColumn.Active,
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
    vscode.ViewColumn.Active,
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
    vscode.ViewColumn.Active,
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
    vscode.ViewColumn.Active,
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
    vscode.ViewColumn.Active,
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
  onOpenQuery: (dax: string) => void,
  initialTimeMode: "local" | "utc" = "local",
  onTimeModeChange?: (mode: "local" | "utc") => void
): void {
  const panel = vscode.window.createWebviewPanel(
    "streamline.daxAllQueries",
    shortTabTitle("All Queries", modelName),
    vscode.ViewColumn.Active,
    { enableScripts: true, retainContextWhenHidden: true, localResourceRoots: [] }
  );
  const nonce = crypto.randomBytes(16).toString("hex");
  const rows = events
    .map(
      (ev, i) =>
        `<tr data-idx="${i}" data-search="${escapeHtml(`${ev.query_text} ${ev.user} ${ev.application} ${ev.database_name}`.toLowerCase())}">
          <td><code class="ts-cell" data-utc="${escapeHtml(ev.start_time || "")}" title="${escapeHtml(ev.start_time || "")}">${escapeHtml(ev.start_time || "—")}</code></td>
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
      <button class="btn" id="tzToggleBtn" title="Toggle between OS local timezone and UTC">Local</button>
      <input id="filterInput" type="text" placeholder="Filter queries, user, app..." />
    </div>
    ${
      events.length === 0
        ? `<div class="muted">No queries were captured during the trace window.</div>`
        : `<table><thead><tr><th id="tsHeader">Start</th><th>Duration</th><th>CPU</th><th>Type</th><th>User</th><th>App</th><th>Query</th><th>Action</th></tr></thead><tbody id="evBody">${rows}</tbody></table>
           <pre class="preview-box" id="previewBox">${escapeHtml(events[0]?.query_text || "")}</pre>`
    }
    <script nonce="${nonce}">
      const vscode = acquireVsCodeApi();
      const QUERIES = ${serializedQueries};
      (function initTz() {
        let mode = ${initialTimeMode === "utc" ? '"utc"' : '"local"'};
        const tzShort = (() => {
          try {
            const parts = new Intl.DateTimeFormat(undefined, { timeZoneName: "short" }).formatToParts(new Date());
            return (parts.find((p) => p.type === "timeZoneName") || {}).value || "Local";
          } catch { return "Local"; }
        })();
        ${inlineParseUtcFn()}
        function renderTs() {
          const btn = document.getElementById("tzToggleBtn");
          const hdr = document.getElementById("tsHeader");
          if (btn) btn.textContent = mode === "local" ? ("Local (" + tzShort + ") ⇄ UTC") : ("UTC ⇄ Local (" + tzShort + ")");
          if (hdr) hdr.textContent = mode === "local" ? ("Start (" + tzShort + ")") : "Start (UTC)";
          const localFmt = (() => {
            try {
              return new Intl.DateTimeFormat(undefined, {
                year: "numeric", month: "short", day: "2-digit",
                hour: "2-digit", minute: "2-digit", second: "2-digit",
                timeZoneName: "short"
              });
            } catch { return null; }
          })();
          document.querySelectorAll(".ts-cell").forEach((el) => {
            const raw = el.getAttribute("data-utc") || "";
            if (!raw) { el.textContent = "—"; return; }
            const d = parseUtc(raw);
            if (!d) { el.textContent = raw; return; }
            let localStr = "";
            try {
              localStr = localFmt ? localFmt.format(d) : d.toLocaleString();
            } catch { localStr = d.toLocaleString(); }
            if (mode === "utc") {
              el.textContent = d.toISOString().slice(0, 19).replace("T", " ") + " UTC";
              el.title = "UTC: " + d.toISOString() + "\\nLocal: " + localStr;
            } else {
              el.textContent = localStr;
              el.title = "Local: " + localStr + "\\nUTC: " + d.toISOString();
            }
          });
        }
        const toggle = document.getElementById("tzToggleBtn");
        if (toggle) toggle.addEventListener("click", () => {
          mode = mode === "local" ? "utc" : "local";
          vscode.postMessage({ type: "setTimeMode", mode });
          renderTs();
        });
        window.addEventListener("message", (ev) => {
          if (ev.data && ev.data.type === "syncTimeMode" && (ev.data.mode === "local" || ev.data.mode === "utc")) {
            mode = ev.data.mode;
            renderTs();
          }
        });
        renderTs();
      })();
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

  registerTimeModePanel(panel);
  panel.webview.onDidReceiveMessage(async (msg) => {
    if (!msg || typeof msg !== "object") return;
    if (msg.type === "setTimeMode" && (msg.mode === "local" || msg.mode === "utc")) {
      onTimeModeChange?.(msg.mode);
      broadcastTimeMode(msg.mode, panel);
      return;
    }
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
    vscode.ViewColumn.Active,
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
    vscode.ViewColumn.Active,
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
    vscode.ViewColumn.Active,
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
    vscode.ViewColumn.Active,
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

export function openRefreshHistoryPanel(
  rpc: StreamlineRpcClient,
  profile: ConnectionProfile,
  modelName: string,
  initialTimeMode: "local" | "utc" = "local",
  onTimeModeChange?: (mode: "local" | "utc") => void
): void {
  const panel = vscode.window.createWebviewPanel(
    "streamline.daxRefreshes",
    shortTabTitle("Refreshes", modelName),
    vscode.ViewColumn.Active,
    { enableScripts: true, retainContextWhenHidden: true, localResourceRoots: [] }
  );
  const nonce = crypto.randomBytes(16).toString("hex");
  const target = { profile, database: modelName };
  let confirming = false;
  let closed = false;
  let state = initialHistory;
  function render() {
    // Only send display fields. The target and confirmation stay in the host.
    const entries = state.entries.map(r => ({
      status: isRefreshing(r) ? "In Progress" : r.status,
      kind: r.refresh_type,
      start: r.start_time,
      duration: r.duration_secs,
      id: r.request_id || r.id || "—",
      failure: refreshFailure(r),
      selected: !!state.requestId && state.requestId.toLowerCase() === r.request_id.toLowerCase(),
    }));
    void panel.webview.postMessage({ type: "history", state: { ...state, entries, confirming } });
  }
  const session = new RefreshSession(
    refreshKey(profile, modelName),
    () => rpc.call<RefreshHistoryEntry[]>("dax_refresh_history", { ...target, top: 20 }),
    () => rpc.call<RefreshReceipt>("dax_refresh", {
      ...target, refreshType: "standard", tables: [], confirmWrite: true, returnReceipt: true,
    }, 180_000),
    (next) => { state = next; render(); },
  );
  panel.onDidDispose(() => { closed = true; session.dispose(); });
  registerTimeModePanel(panel);
  panel.webview.onDidReceiveMessage(async (msg) => {
    if (closed) return;
    if (msg?.type === "setTimeMode" && (msg.mode === "local" || msg.mode === "utc")) {
      onTimeModeChange?.(msg.mode);
      broadcastTimeMode(msg.mode, panel);
    } else if (msg?.type === "loadHistory" && !confirming) {
      await session.reload();
    } else if (msg?.type === "requestRefresh" && panel.active && state.canTrigger && !confirming) {
      confirming = true;
      render();
      try {
        const choice = await vscode.window.showWarningMessage(
          `Request an on-demand refresh of ${modelName} on ${profile.name}?`,
          { modal: true, detail: "This uses Power BI capacity. The panel will check history for the request." },
          "Confirm Refresh"
        );
        if (!closed && choice === "Confirm Refresh") await session.confirm();
      } finally {
        confirming = false;
        if (!closed) render();
      }
    }
  });

  panel.webview.html = `<!DOCTYPE html><html><head><meta charset="UTF-8" />
    <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}'; script-src 'nonce-${nonce}';" />
    ${baseStyle(nonce, `
      .pill-ok { border-color: var(--vscode-charts-green); color: var(--vscode-charts-green); }
      .pill-err, #historyError { color: var(--vscode-errorForeground); }
      .pill-warn { color: var(--vscode-editorWarning-foreground); }
      .pill-ok, .pill-err, .pill-warn { background: var(--vscode-editor-background); border: 1px solid currentColor; white-space: nowrap; }
      .btn:disabled { opacity: 0.6; cursor: default; }
      #historyNotice:not(:empty), #historyError:not(:empty) { margin: 10px 0; padding: 8px; border-left: 2px solid var(--vscode-focusBorder); white-space: pre-wrap; }
      #historyError:not(:empty), #historyNotice.failed:not(:empty) { border-color: var(--vscode-errorForeground); }
      #grid th:not(:last-child), #grid td:not(:last-child) { width: 1%; white-space: nowrap; }
      #entries td:last-child { min-width: 18em; overflow-wrap: anywhere; }
      #entries details { margin-top: 4px; }
      #entries summary { cursor: pointer; color: var(--vscode-textLink-foreground); }
      #entries pre { margin: 6px 0 0; white-space: pre-wrap; color: var(--vscode-descriptionForeground); }
      #entries p { margin: 6px 0; font-family: var(--vscode-font-family); line-height: 1.45; }
      tr.selected { background: var(--vscode-list-inactiveSelectionBackground); }
    `)}
  </head><body>
    <div class="hdr">
      <h2>Refresh History: ${escapeHtml(modelName)}</h2>
      <span class="pill" id="count">Loading…</span>
      <span class="spacer"></span>
      <button class="btn" id="tzToggleBtn" title="Toggle between OS local timezone and UTC">Local</button>
      <button class="btn" id="reload" disabled>Reload</button>
      <button class="btn" id="trigger" disabled>Trigger Refresh</button>
    </div>
    <div id="historyNotice" role="status"></div>
    <div id="historyError" role="alert"></div>
    <div id="empty" class="muted" hidden>No refresh history entries found.</div>
    <div class="table-scroll" id="grid" hidden><table>
      <thead><tr><th>Status</th><th>Type</th><th id="tsHeader">Start Time</th><th>Duration</th><th>Request ID / Error</th></tr></thead>
      <tbody id="entries"></tbody>
    </table></div>
    <script nonce="${nonce}">
      (function () {
        const vscode = acquireVsCodeApi();
        let mode = ${initialTimeMode === "utc" ? '"utc"' : '"local"'};
        const tzShort = (() => {
          try {
            const parts = new Intl.DateTimeFormat(undefined, { timeZoneName: "short" }).formatToParts(new Date());
            return (parts.find((p) => p.type === "timeZoneName") || {}).value || "Local";
          } catch { return "Local"; }
        })();
        ${inlineParseUtcFn()}
        function renderTs() {
          const btn = document.getElementById("tzToggleBtn");
          const hdr = document.getElementById("tsHeader");
          if (btn) btn.textContent = mode === "local" ? ("Local (" + tzShort + ") ⇄ UTC") : ("UTC ⇄ Local (" + tzShort + ")");
          if (hdr) hdr.textContent = mode === "local" ? ("Start Time (" + tzShort + ")") : "Start Time (UTC)";
          const localFmt = (() => {
            try {
              return new Intl.DateTimeFormat(undefined, {
                year: "numeric", month: "short", day: "2-digit",
                hour: "2-digit", minute: "2-digit", second: "2-digit",
                timeZoneName: "short"
              });
            } catch { return null; }
          })();
          document.querySelectorAll(".ts-cell").forEach((el) => {
            const raw = el.getAttribute("data-utc") || "";
            if (!raw) { el.textContent = "—"; return; }
            const d = parseUtc(raw);
            if (!d) { el.textContent = raw; return; }
            let localStr = "";
            try {
              localStr = localFmt ? localFmt.format(d) : d.toLocaleString();
            } catch { localStr = d.toLocaleString(); }
            if (mode === "utc") {
              el.textContent = d.toISOString().slice(0, 19).replace("T", " ") + " UTC";
              el.title = "UTC: " + d.toISOString() + "\\nLocal: " + localStr;
            } else {
              el.textContent = localStr;
              el.title = "Local: " + localStr + "\\nUTC: " + d.toISOString();
            }
          });
        }
        const toggle = document.getElementById("tzToggleBtn");
        if (toggle) toggle.addEventListener("click", () => {
          mode = mode === "local" ? "utc" : "local";
          vscode.postMessage({ type: "setTimeMode", mode });
          renderTs();
        });
        const byId = id => document.getElementById(id);
        function renderHistory(state) {
          const count = state.entries.length;
          byId("count").textContent = state.loading ? "Loading…" : count + (count === 1 ? " entry" : " entries");
          byId("reload").disabled = state.loading || state.sending || state.confirming;
          byId("trigger").disabled = !state.canTrigger || state.confirming;
          byId("trigger").textContent = state.sending ? "Requesting…" : "Trigger Refresh";
          byId("historyError").textContent = state.error;
          byId("historyNotice").classList.toggle("failed", state.entries.some(item => item.selected && item.status === "Failed"));
          byId("historyNotice").textContent = [
            state.notice, state.checking && "History updates automatically.",
            state.requestId && "Request ID " + state.requestId,
          ].filter(Boolean).join("\\n");
          byId("empty").hidden = !!count || !!state.error || state.loading;
          byId("grid").hidden = !count || !!state.error;
          const body = byId("entries");
          const expanded = new Set(Array.from(body.querySelectorAll("details[open]"), el => el.dataset.requestId));
          body.replaceChildren();
          for (const item of state.entries) {
            const row = body.insertRow();
            if (item.selected) row.className = "selected";
            const badge = document.createElement("span");
            badge.className = "pill " + (item.status === "Completed" ? "pill-ok" : item.status === "Failed" ? "pill-err" : "pill-warn");
            badge.textContent = item.status;
            row.insertCell().append(badge);
            row.insertCell().textContent = item.kind;
            const ts = document.createElement("code");
            ts.className = "ts-cell";
            ts.dataset.utc = item.start;
            row.insertCell().append(ts);
            row.insertCell().textContent = item.duration == null ? "—" : item.duration + "s";
            const cell = row.insertCell();
            cell.textContent = item.failure ? item.failure.summary : item.id;
            if (item.failure?.details || item.failure?.hint) {
              const details = document.createElement("details");
              if (item.id && item.id !== "—") {
                details.dataset.requestId = item.id;
                details.open = expanded.has(item.id);
              }
              const toggle = document.createElement("summary");
              toggle.textContent = "Details";
              details.append(toggle);
              if (item.failure.hint) {
                const hint = document.createElement("p");
                hint.textContent = item.failure.hint;
                details.append(hint);
              }
              const diagnostics = document.createElement("pre");
              diagnostics.textContent = item.failure.details;
              details.append(diagnostics);
              cell.append(details);
            }
          }
          renderTs();
        }
        byId("reload").onclick = () => vscode.postMessage({ type: "loadHistory" });
        byId("trigger").onclick = () => vscode.postMessage({ type: "requestRefresh" });
        window.addEventListener("message", (ev) => {
          if (ev.data?.type === "history") renderHistory(ev.data.state);
          if (ev.data?.type === "syncTimeMode" && (ev.data.mode === "local" || ev.data.mode === "utc")) {
            mode = ev.data.mode;
            renderTs();
          }
        });
        renderTs();
        vscode.postMessage({ type: "loadHistory" });
      })();
    </script>
  </body></html>`;
}

const E2E_STAGES = [
  { key: "source_system", title: "SOURCE SYSTEMS", accent: "var(--vscode-charts-lines, #475569)" },
  { key: "upstream_code", title: "COPY JOBS / PIPELINES / NOTEBOOKS / PROCS", accent: "var(--vscode-charts-orange, #ea580c)" },
  { key: "sql_table", title: "SOURCES & TABLES", accent: "var(--vscode-charts-blue, #0284c7)" },
  { key: "sql_view", title: "SQL VIEWS", accent: "var(--vscode-charts-blue, #0891b2)" },
  { key: "upstream_model", title: "MODELS / DATAFLOWS / SHEETS", accent: "var(--vscode-charts-yellow, #d97706)" },
  { key: "pbi_table", title: "MODEL TABLES", accent: "var(--vscode-charts-yellow, #b45309)" },
  { key: "dax_measure", title: "DAX MEASURES", accent: "var(--vscode-charts-green, #059669)" },
  { key: "report_page", title: "REPORT PAGES", accent: "var(--vscode-charts-red, #db2777)" },
  { key: "report_visual", title: "REPORT VISUALS", accent: "var(--vscode-charts-purple, #7c3aed)" },
] as const;

function buildE2eLineageSvg(graph: E2eLineageGraph): string {
  if (!graph.nodes.length) {
    return `<div class="muted">No nodes to draw.</div>`;
  }
  const stages = E2E_STAGES;
  const nodeW = 204;
  const nodeH = 56;
  const colGap = 248;
  const rowGap = 72;
  const padX = 20;
  const headerH = 38;
  const padY = 16;

  const nodeById = new Map(graph.nodes.map((n) => [n.id, n]));
  const pos = new Map<string, { x: number; y: number }>();
  const bands: string[] = [];
  let colIdx = 0;
  let maxRows = 1;

  const sortLane = (list: typeof graph.nodes) => {
    list.sort((a, b) => {
      const fa = a.role === "focus" ? -1 : 0;
      const fb = b.role === "focus" ? -1 : 0;
      if (fa !== fb) return fa - fb;
      const deg = b.upstream_count + b.downstream_count - (a.upstream_count + a.downstream_count);
      return deg !== 0 ? deg : a.label.localeCompare(b.label);
    });
  };
  const emitLane = (stageKey: string, title: string, accent: string, list: typeof graph.nodes) => {
    if (!list.length) return;
    sortLane(list);
    maxRows = Math.max(maxRows, list.length);
    const bx = padX + colIdx * colGap - 10;
    list.forEach((n, ri) => {
      pos.set(n.id, { x: padX + colIdx * colGap, y: headerH + padY + ri * rowGap });
    });
    const maxLbl = 24;
    const shownTitle = title.length > maxLbl ? title.slice(0, maxLbl - 1) + "…" : title;
    bands.push(
      `<text class="e2e-band-lbl" data-stage="${stageKey}" x="${bx + 10}" y="24" fill="${accent}" font-size="9.5" font-weight="800"><title>${escapeHtml(title)} (${list.length})</title>${escapeHtml(shownTitle)} (${list.length})</text>`
    );
    colIdx++;
  };

  // 1. Source Systems
  const srcNodes = graph.nodes.filter((n) => n.stage === "source_system");
  if (srcNodes.length > 0) {
    emitLane("source_system", "SOURCE SYSTEMS", stages[0].accent, srcNodes);
  }

  for (const lane of lineageLanes(graph.nodes, graph.edges)) {
    const accent = lane.stage === "upstream_code" ? stages[1].accent : stages[2].accent;
    emitLane(lane.stage, lane.label, accent, lane.nodes);
  }

  for (const st of stages) {
    if (st.key === "source_system" || st.key === "upstream_code" || st.key === "sql_table") continue;
    const stageNodes = graph.nodes.filter((n) => n.stage === st.key);
    if (stageNodes.length === 0) continue;

    const subRank = dependencyRanks(stageNodes, graph.edges);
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
      sortLane(list);
      maxRows = Math.max(maxRows, list.length);
      list.forEach((n, ri) => {
        pos.set(n.id, { x: padX + colIdx * colGap, y: headerH + padY + ri * rowGap });
      });
      colIdx++;
    }

    const bx = padX + startCol * colGap - 10;
    const spanCols = Math.max(1, colIdx - startCol);
    const maxStageChars = spanCols > 1 ? 48 : 24;
    const shownStageTitle = st.title.length > maxStageChars ? st.title.slice(0, maxStageChars - 1) + "…" : st.title;
    bands.push(
      `<text class="e2e-band-lbl" data-stage="${st.key}" x="${bx + 10}" y="24" fill="${st.accent}" font-size="9.5" font-weight="800"><title>${escapeHtml(st.title)} (${stageNodes.length})</title>${escapeHtml(shownStageTitle)} (${stageNodes.length})</text>`
    );
  }

  const width = Math.max(760, padX * 2 + Math.max(0, colIdx - 1) * colGap + nodeW);
  const height = Math.max(220, headerH + padY * 2 + Math.max(0, maxRows - 1) * rowGap + nodeH);

  const edgeSvg = graph.edges
    .map((e) => {
      if (e.edge_type === "visual_binding") return "";
      const a = pos.get(e.from_id);
      const b = pos.get(e.to_id);
      if (!a || !b) return "";
      const fromStage = nodeById.get(e.from_id)?.stage || "";
      const toStage = nodeById.get(e.to_id)?.stage || "";
      const inferred = e.edge_type === "sql_inferred";
      const indirect = inferred || e.edge_type === "sql_fk" || e.edge_type === "code_maintains_table";
      const x1 = a.x + nodeW;
      const y1 = a.y + nodeH / 2;
      const x2 = b.x;
      const y2 = b.y + nodeH / 2;
      let d: string;
      if (a.x < b.x) {
        d = `M ${x1} ${y1} C ${(x1 + x2) / 2} ${y1}, ${(x1 + x2) / 2} ${y2}, ${x2} ${y2}`;
      } else if (a.x > b.x) {
        const bx1 = a.x;
        const bx2 = b.x + nodeW;
        const midX = (bx1 + bx2) / 2;
        d = `M ${bx1} ${y1} C ${midX} ${y1}, ${midX} ${y2}, ${bx2} ${y2}`;
      } else {
        d = `M ${x1} ${y1} C ${x1 + 28} ${y1}, ${x1 + 28} ${y2}, ${b.x + nodeW} ${y2}`;
      }
      return `<path class="e2e-edge" data-from="${escapeHtml(e.from_id)}" data-to="${escapeHtml(e.to_id)}" data-from-stage="${escapeHtml(fromStage)}" data-to-stage="${escapeHtml(toStage)}" data-edge-type="${escapeHtml(e.edge_type)}" d="${d}" fill="none" stroke="${indirect ? "#fbbf24" : "#38bdf8"}" stroke-width="${
        indirect ? "1.1" : "1.5"
      }"${inferred ? ` stroke-dasharray="2 5"` : indirect ? ` stroke-dasharray="4 3"` : ""} marker-end="${indirect ? "url(#e2e-vsc-fk)" : "url(#e2e-vsc-arr)"}"><title>${escapeHtml(e.label || e.edge_type)}</title></path>`;
    })
    .join("");

  const stageAccent = new Map<string, string>(stages.map((s) => [s.key, s.accent]));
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
      const lbl = n.label.length > 24 ? `${n.label.slice(0, 23)}…` : n.label;
      const sub = n.subtitle.length > 30 ? `${n.subtitle.slice(0, 29)}…` : n.subtitle;
      const badgeParts: string[] = [];
      if (n.sql_reference_only) badgeParts.push("REFERENCE ONLY");
      if (n.page_visibility && n.page_visibility !== "Visible") {
        badgeParts.push(n.page_visibility.toUpperCase());
      } else if (n.is_hidden) {
        badgeParts.push("HIDDEN");
      }
      if (Array.isArray(n.binding_roles) && n.binding_roles.length > 0) {
        badgeParts.push(n.binding_roles[0]);
      }
      const badgeText = badgeParts.join(" · ");
      const badgeSvg = badgeText
        ? `<text x="10" y="50" fill="${stageAccent.get(n.stage) || "#38bdf8"}" font-size="8.5" font-weight="700">${escapeHtml(badgeText.slice(0, 32))}</text>`
        : "";
      return `<g class="e2e-node" data-id="${escapeHtml(n.id)}" data-stage="${escapeHtml(n.stage)}" transform="translate(${p.x},${p.y})">
        <title>${escapeHtml(`${n.label} — ${n.subtitle}${badgeText ? ` [${badgeText}]` : ""}${n.description ? `\n${n.description}` : ""}\nClick to spotlight lineage`)}</title>
        <rect width="${nodeW}" height="${nodeH}" rx="7" ry="7" fill="rgba(128,128,128,0.10)" stroke="${stroke}" stroke-width="${
        n.role === "focus" ? "2.4" : "1.4"
      }"${n.is_hidden ? ` stroke-dasharray="4 2"` : ""} />
        <text x="10" y="20" fill="currentColor" font-size="11" font-weight="700">${escapeHtml(lbl)}</text>
        <text x="10" y="36" fill="currentColor" opacity="0.65" font-size="9.5">${escapeHtml(sub)}</text>
        ${badgeSvg}
      </g>`;
    })
    .join("");

  return `<svg width="${width}" height="${height}" viewBox="0 0 ${width} ${height}" xmlns="http://www.w3.org/2000/svg">
    <defs>
      <marker id="e2e-vsc-arr" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse"><path d="M 0 1 L 10 5 L 0 9 z" fill="#38bdf8" /></marker>
      <marker id="e2e-vsc-fk" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="5" markerHeight="5" orient="auto-start-reverse"><path d="M 0 1 L 10 5 L 0 9 z" fill="#fbbf24" /></marker>
    </defs>
    ${bands.join("")}
    <g id="graphEdges">${edgeSvg}</g>
    <g id="graphNodes">${nodeSvg}</g>
  </svg>`;
}

export interface E2ePanelActions {
  hasPbiConnection?: boolean;
  onOpenOrRun?: (node: E2eLineageGraph["nodes"][number], autoRun: boolean) => Promise<void>;
  onExportHtmlPack?: () => Promise<void>;
  onEditMeasure?: (node: E2eLineageGraph["nodes"][number]) => Promise<void>;
  onReauthAndRetry?: (connectionId: string, connectionName: string) => Promise<void>;
}

function safeInlineJson(value: unknown): string {
  return JSON.stringify(value)
    .replace(/</g, "\\u003c")
    .replace(/>/g, "\\u003e")
    .replace(/&/g, "\\u0026")
    .replace(/\u2028/g, "\\u2028")
    .replace(/\u2029/g, "\\u2029");
}

export function openE2eLineagePanel(graph: E2eLineageGraph, actions?: E2ePanelActions): void {
  const panel = vscode.window.createWebviewPanel(
    "streamline.daxE2eLineage",
    shortTabTitle("E2E Lineage", graph.title),
    vscode.ViewColumn.Active,
    { enableScripts: true, retainContextWhenHidden: true, localResourceRoots: [] }
  );
  const nonce = crypto.randomBytes(16).toString("hex");
  const svg = buildE2eLineageSvg(graph);
  const coverage = graph.fabric_coverage;
  const summary = coverage && [
    `Fabric · ${coverage.definitions_loaded}/${coverage.total_items} definitions loaded`,
    `${coverage.unlinked_items} without static links`,
    `${coverage.unresolved_calls} unresolved calls`,
    `${coverage.copy_destinations} copy destinations`,
    `${coverage.maintenance_only} maintenance only`,
    `${coverage.no_consumer} without a known consumer`,
  ].join(" · ");
  const gapCaption = (id: string) => {
    const gap = coverage?.gaps[id];
    return gap ? `<br/><span class="muted">${escapeHtml(gap.replace(/_/g, " "))}</span>` : "";
  };
  const rows = graph.nodes
    .map(
      (n) => `<tr class="e2e-row" data-id="${escapeHtml(n.id)}">
        <td><span class="pill">${escapeHtml(n.stage)}</span></td>
        <td><code>${escapeHtml(n.label)}</code></td>
        <td>${escapeHtml(n.subtitle)}${gapCaption(n.id)}</td>
        <td>${escapeHtml(n.role.toUpperCase())}</td>
        <td>${n.upstream_count}</td>
        <td>${n.downstream_count}</td>
      </tr>`
    )
    .join("");

  const authHints = graph.auth_expired_connections || [];
  const authButtonsHtml =
    authHints.length > 0 && actions?.onReauthAndRetry
      ? `<div class="auth-retry-row">${authHints
          .map(
            (h) =>
              `<button class="btn btn-run btn-xs auth-retry-btn" data-conn-id="${escapeHtml(h.conn_id)}" data-conn-name="${escapeHtml(h.conn_name)}">Sign In to ${escapeHtml(h.conn_name)} &amp; Retry</button>`
          )
          .join("")}</div>`
      : "";

  const warnBanner =
    (graph.warnings && graph.warnings.length > 0) || authButtonsHtml
      ? `<div class="warn-box">${(graph.warnings || []).map((w) => escapeHtml(w)).join("<br/>")}${authButtonsHtml}</div>`
      : "";

  const stageCounts = new Map<string, number>();
  for (const n of graph.nodes) {
    stageCounts.set(n.stage, (stageCounts.get(n.stage) ?? 0) + 1);
  }
  const stageToggleHtml = E2E_STAGES.filter((s) => (stageCounts.get(s.key) ?? 0) > 0)
    .map(
      (s) =>
        `<button class="btn btn-xs stage-toggle" data-stage="${s.key}" title="Click to hide/show stage">${escapeHtml(s.title)} (${stageCounts.get(s.key)})</button>`
    )
    .join("");

  const unusedAudit = graph.unused_audit;
  const unusedMeasures = unusedAudit?.unused_measures ?? [];
  const unusedColumns = unusedAudit?.unused_columns ?? [];
  const unusedHtml = unusedAudit
    ? `<details class="audit-drawer">
        <summary>
          <strong>Unused Measures &amp; Orphan Columns Audit</strong>
          <span class="pill">${unusedAudit.reports_scanned} reports scanned</span>
          <span class="pill">${unusedMeasures.length} / ${unusedAudit.total_measures} unused measures</span>
          <span class="pill">${unusedColumns.length} / ${unusedAudit.total_columns} orphan columns</span>
        </summary>
        ${unusedAudit.note ? `<div class="muted mt-6">${escapeHtml(unusedAudit.note)}</div>` : ""}
        <div class="audit-grid">
          <div>
            <h4>Unused Measures (${unusedMeasures.length})</h4>
            ${
              unusedMeasures.length === 0
                ? `<div class="muted">All measures are referenced in downstream reports or other measures.</div>`
                : `<table><thead><tr><th>Model</th><th>Table</th><th>Measure</th><th>Reason</th></tr></thead><tbody>${unusedMeasures
                    .map(
                      (u) =>
                        `<tr><td>${escapeHtml(u.model_name)}</td><td>${escapeHtml(u.table_name)}</td><td><code>${escapeHtml(u.name)}</code></td><td class="muted">${escapeHtml(u.reason)}</td></tr>`
                    )
                    .join("")}</tbody></table>`
            }
          </div>
          <div>
            <h4>Orphan Columns (${unusedColumns.length})</h4>
            ${
              unusedColumns.length === 0
                ? `<div class="muted">No orphan columns detected.</div>`
                : `<table><thead><tr><th>Model</th><th>Table</th><th>Column</th><th>Reason</th></tr></thead><tbody>${unusedColumns
                    .map(
                      (u) =>
                        `<tr><td>${escapeHtml(u.model_name)}</td><td>${escapeHtml(u.table_name)}</td><td><code>${escapeHtml(u.name)}</code></td><td class="muted">${escapeHtml(u.reason)}</td></tr>`
                    )
                    .join("")}</tbody></table>`
            }
          </div>
        </div>
      </details>`
    : "";

  const safeNodesJson = safeInlineJson(graph.nodes);
  const safeEdgesJson = safeInlineJson(graph.edges);
  const safePagesJson = safeInlineJson(graph.report_pages || []);
  const safeColEdgesJson = safeInlineJson(graph.column_lineage || []);

  const panZoom = svgPanZoomAssets();
  panel.webview.html = `<!DOCTYPE html><html><head><meta charset="UTF-8" />
    <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}'; script-src 'nonce-${nonce}';" />
    ${baseStyle(
      nonce,
      `${panZoom.css}
       .e2e-split { display: grid; grid-template-columns: minmax(0, 1fr) clamp(290px, 34%, 390px); gap: 12px; align-items: stretch; margin-bottom: 14px; }
       @media (max-width: 735px) { .e2e-split { grid-template-columns: minmax(0, 1fr); } }
       .e2e-canvas-col { min-width: 0; display: flex; flex-direction: column; }
       .e2e-canvas-col .svg-wrap { flex: 1; margin-bottom: 0; max-height: 72vh; min-height: 440px; }
       .stage-bar { display: flex; align-items: center; gap: 5px; flex-wrap: wrap; margin-bottom: 8px; }
       .stage-toggle.is-collapsed { opacity: 0.42; text-decoration: line-through; }
       .e2e-inspector { border: 1px solid var(--vscode-panel-border, #333); border-radius: 6px; background: var(--vscode-sideBar-background); padding: 12px; display: flex; flex-direction: column; gap: 10px; max-height: 72vh; min-height: 440px; min-width: 0; overflow: auto; }
       .stage-toggle { max-width: 100%; overflow-wrap: anywhere; }
       .insp-pane, .insp-box, .insp-cols { min-width: 0; }
       @media (max-width: 735px) {
         .e2e-canvas-col .svg-wrap { min-height: 260px; max-height: 50vh; }
         .e2e-inspector { min-height: 300px; max-height: 65vh; }
       }
       .insp-empty { color: var(--vscode-descriptionForeground); font-size: 12px; line-height: 1.5; padding: 8px 4px; }
       .insp-hdr-meta { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
       .insp-title { font-size: 14px; font-weight: 700; margin-top: 4px; word-break: break-word; }
       .insp-sub { font-size: 11px; color: var(--vscode-descriptionForeground); margin-top: 2px; }
       .insp-stats { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 6px; }
       .insp-stat { padding: 7px 9px; border-radius: 5px; background: var(--vscode-editor-background); border: 1px solid var(--vscode-panel-border); }
       .insp-stat-lbl { font-size: 11px; font-weight: 700; opacity: 0.7; }
       .insp-stat-up { font-size: 15px; font-weight: 700; color: #34d399; }
       .insp-stat-dn { font-size: 15px; font-weight: 700; color: #f87171; }
       .insp-box { padding: 7px 9px; border-radius: 5px; background: var(--vscode-editor-background); border: 1px solid var(--vscode-panel-border); display: flex; flex-direction: column; gap: 4px; }
       .insp-box.is-expanded { flex: 1; min-height: 0; }
       .insp-box-hdr { display: flex; align-items: center; justify-content: space-between; gap: 6px; }
       .insp-box-lbl { font-size: 10px; font-weight: 700; opacity: 0.72; letter-spacing: 0.04em; }
       .insp-box-actions { display: flex; align-items: center; gap: 3px; }
       .insp-actions { display: flex; gap: 6px; flex-wrap: wrap; }
       .insp-actions .btn { flex: 1; justify-content: center; text-align: center; padding: 5px 10px; font-size: 11.5px; }
       .btn-xs { padding: 2px 6px; font-size: 10px; border-radius: 3px; }
       .btn-run { background: var(--vscode-button-background); color: var(--vscode-button-foreground); font-weight: 600; }
       .btn-run:hover { background: var(--vscode-button-hoverBackground); }
       .insp-desc { font-size: 11.5px; line-height: 1.45; white-space: pre-wrap; word-break: break-word; max-height: 96px; overflow-y: auto; }
       .insp-box.is-expanded .insp-desc { max-height: none; flex: 1; }
       .insp-tabs { display: flex; gap: 4px; padding: 3px; border-radius: 6px; background: var(--vscode-editor-background); border: 1px solid var(--vscode-panel-border); }
       .insp-tab { flex: 1; height: 24px; border: none; border-radius: 4px; font-size: 11px; font-weight: 500; cursor: pointer; background: transparent; color: var(--vscode-descriptionForeground); }
       .insp-tab.is-active { background: var(--vscode-sideBar-background); color: var(--vscode-foreground); font-weight: 700; }
       .insp-pane { flex: 1; min-height: 0; display: flex; flex-direction: column; gap: 5px; overflow: hidden; }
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
       .wf-list { flex: 1; min-height: 0; overflow-y: auto; display: flex; flex-direction: column; gap: 10px; }
       .wf-page-card { padding: 8px; border-radius: 6px; border: 1px solid var(--vscode-panel-border); background: var(--vscode-editor-background); }
       .wf-page-hdr { display: flex; align-items: center; justify-content: space-between; gap: 6px; margin-bottom: 6px; font-size: 11px; font-weight: 700; }
       .wf-canvas { position: relative; width: 100%; border: 1px solid var(--vscode-panel-border); border-radius: 4px; background: rgba(128,128,128,0.06); overflow: hidden; }
       .wf-box { position: absolute; border: 1px solid rgba(148,163,184,0.55); border-radius: 3px; background: rgba(148,163,184,0.12); padding: 2px 4px; font-size: 9px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; cursor: pointer; }
       .wf-box.is-hit { border: 2px solid #a855f7; background: rgba(168,85,247,0.24); font-weight: 700; z-index: 2; }
       .wf-box.is-hidden-vis { border-style: dashed; opacity: 0.72; }
       .audit-drawer { border: 1px solid var(--vscode-panel-border); border-radius: 6px; padding: 8px 10px; margin-bottom: 12px; background: var(--vscode-sideBar-background); }
       .mt-6 { margin-top: 6px; }
       .audit-drawer summary { cursor: pointer; display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
       .audit-grid { display: grid; grid-template-columns: 1fr 1fr; gap: 12px; margin-top: 10px; }
       @media (max-width: 900px) { .audit-grid { grid-template-columns: minmax(0, 1fr); } }
       .audit-grid h4 { margin: 0 0 6px; font-size: 11.5px; }
       .is-hidden { display: none; }
       .e2e-node { cursor: pointer; transition: opacity 140ms ease; }
       .e2e-edge { transition: opacity 140ms ease; }
       .e2e-row { cursor: pointer; }
       .e2e-row:hover { background: var(--vscode-list-hoverBackground); }
       .is-dim { opacity: 0.12; }
       .is-edge-dim { opacity: 0.05; }
       .is-col-hit rect { stroke: #0891b2 !important; stroke-width: 2.6px !important; }
       .is-col-edge { stroke: #0891b2 !important; stroke-width: 2.4px !important; opacity: 1 !important; }
       .stage-hidden { display: none; }
       .warn-box { padding: 8px 10px; border: 1px solid var(--vscode-editorWarning-foreground, #b45309); border-radius: 6px; color: var(--vscode-editorWarning-foreground, #b45309); margin-bottom: 12px; font-size: 12px; }
       .auth-retry-row { display: flex; gap: 6px; flex-wrap: wrap; margin-top: 8px; }
       .col-spot-banner { display: none; align-items: center; gap: 6px; padding: 3px 8px; border-radius: 999px; border: 1px solid #0891b2; color: #0891b2; font-size: 11px; font-weight: 600; }
       .col-spot-banner.is-active { display: inline-flex; }
       .col-trace-box { padding: 7px 9px; border-radius: 5px; border: 1px solid #0891b2; background: rgba(8, 145, 178, 0.08); display: flex; flex-direction: column; gap: 4px; }
       .col-trace-step { font-family: var(--vscode-editor-font-family); font-size: 10.5px; line-height: 1.4; }
       .insp-col-card.is-col-active { border-color: #0891b2; background: rgba(8, 145, 178, 0.14); }
       .insp-col-badge { font-size: 11px; font-weight: 700; color: #0891b2; margin-left: 6px; }
       pre { padding: 10px; border: 1px solid var(--vscode-panel-border); border-radius: 6px; overflow: auto; }`
    )}
  </head><body>
    <div class="hdr">
      <h2>Cross-stack lineage · ${escapeHtml(graph.title)}</h2>
      <span class="pill">${graph.nodes.length} nodes</span>
      <span class="pill">${graph.edges.length} edges</span>
      ${graph.auto_attached_sql_sources && graph.auto_attached_sql_sources.length > 0 ? `<span class="pill" title="${escapeHtml(graph.auto_attached_sql_sources.join(", "))}">Auto-SQL (${graph.auto_attached_sql_sources.length})</span>` : ""}
      ${graph.runtime_lineage_sources && graph.runtime_lineage_sources.length > 0 ? `<span class="pill" title="${escapeHtml(graph.runtime_lineage_sources.join(", "))}">Runtime (${graph.runtime_lineage_sources.length})</span>` : ""}
      ${graph.column_lineage && graph.column_lineage.length > 0 ? `<span class="pill">${graph.column_lineage.length} col links</span>` : ""}
      <span class="col-spot-banner" id="colSpotBanner"><span id="colSpotLabel"></span><button class="btn btn-xs" id="clearColSpotBtn">Clear</button></span>
      ${graph.focus_node ? `<span class="pill">Upstream: ${graph.upstream_count} · Blast Radius: ${graph.downstream_count}</span>` : ""}
      <span class="spacer"></span>
      ${actions?.onExportHtmlPack ? `<button class="btn" id="exportHtmlPack">Export Offline HTML Pack</button>` : ""}
      <button class="btn" id="copyMermaid">Copy Mermaid</button>
    </div>
    ${warnBanner}
    ${summary ? `<p class="muted" id="fabricCoverage">${escapeHtml(summary)}. Counts cover the full trace. See each item's context below for gaps.</p>` : ""}
    <div class="stage-bar"><span class="muted">Stages (click to toggle):</span>${stageToggleHtml}</div>
    ${panZoom.toolbarHtml}
    <div class="e2e-split">
      <div class="e2e-canvas-col">
        <div class="svg-wrap">${svg}</div>
      </div>
      <aside class="e2e-inspector" id="e2eInspector">
        <div class="insp-empty">Click any node in the graph (or any row below) to spotlight its exact lineage, inspect its SQL / PySpark / Power Query M / DAX / bindings, or preview its Report Page Wireframe.</div>
      </aside>
    </div>
    ${unusedHtml}
    <h3>Nodes (${graph.nodes.length})</h3>
    <div class="table-scroll"><table><thead><tr><th>Stage</th><th>Object</th><th>Source / Context</th><th>Role</th><th>Up</th><th>Down</th></tr></thead><tbody>${rows}</tbody></table></div>
    <h3>Mermaid Flowchart</h3>
    <pre>${escapeHtml(graph.mermaid)}</pre>
    <script id="e2eNodesData" type="application/json">${safeNodesJson}</script>
    <script id="e2eEdgesData" type="application/json">${safeEdgesJson}</script>
    <script id="e2ePagesData" type="application/json">${safePagesJson}</script>
    <script id="e2eColEdgesData" type="application/json">${safeColEdgesJson}</script>
    <script nonce="${nonce}">
      const vscode = acquireVsCodeApi();
      document.getElementById("copyMermaid").addEventListener("click", () => vscode.postMessage({ type: "copyMermaid" }));
      const exportBtn = document.getElementById("exportHtmlPack");
      if (exportBtn) exportBtn.addEventListener("click", () => vscode.postMessage({ type: "exportHtmlPack" }));
      const authBtns = Array.from(document.querySelectorAll(".auth-retry-btn"));
      authBtns.forEach((btn) => {
        btn.setAttribute("data-orig-label", btn.textContent || "");
        btn.addEventListener("click", () => {
          const cid = btn.getAttribute("data-conn-id") || "";
          const cname = btn.getAttribute("data-conn-name") || "";
          authBtns.forEach((b) => { b.disabled = true; });
          btn.textContent = "Signing in...";
          vscode.postMessage({ type: "reauthRetry", connectionId: cid, connectionName: cname });
        });
      });
      window.addEventListener("message", (ev) => {
        if (ev.data && ev.data.type === "reauthFinished") {
          authBtns.forEach((b) => {
            b.disabled = false;
            const orig = b.getAttribute("data-orig-label");
            if (orig) b.textContent = orig;
          });
        }
      });
      ${panZoom.script}
      (function initE2eInspectorAndSpotlight() {
        const nodesDataEl = document.getElementById("e2eNodesData");
        const edgesDataEl = document.getElementById("e2eEdgesData");
        const pagesDataEl = document.getElementById("e2ePagesData");
        const colEdgesDataEl = document.getElementById("e2eColEdgesData");
        const inspector = document.getElementById("e2eInspector");
        const allNodes = nodesDataEl ? JSON.parse(nodesDataEl.textContent || "[]") : [];
        const allEdges = edgesDataEl ? JSON.parse(edgesDataEl.textContent || "[]") : [];
        const reportPages = pagesDataEl ? JSON.parse(pagesDataEl.textContent || "[]") : [];
        const allColEdges = colEdgesDataEl ? JSON.parse(colEdgesDataEl.textContent || "[]") : [];
        const colSpotBanner = document.getElementById("colSpotBanner");
        const colSpotLabel = document.getElementById("colSpotLabel");
        const clearColSpotBtn = document.getElementById("clearColSpotBtn");
        let colSpotSeed = null;
        let colSpotNodeIds = new Set();
        let colSpotPairKeys = new Set();
        let colSpotPathSteps = [];

        function normCol(c) { return String(c || "").trim().toLowerCase(); }
        // Pre-indexed O(1) column-lineage adjacency maps for O(V+E) Column Spotlight (M02)
        const colInAdj = new Map();
        const colOutAdj = new Map();
        const colCounts = new Map();
        allColEdges.forEach((ce) => {
          const fk = ce.from_node_id + "::" + normCol(ce.from_column);
          const tk = ce.to_node_id + "::" + normCol(ce.to_column);
          if (!colOutAdj.has(fk)) colOutAdj.set(fk, []);
          colOutAdj.get(fk).push(ce);
          if (!colInAdj.has(tk)) colInAdj.set(tk, []);
          colInAdj.get(tk).push(ce);
          colCounts.set(fk, (colCounts.get(fk) || 0) + 1);
          colCounts.set(tk, (colCounts.get(tk) || 0) + 1);
        });
        function colEdgeCountFor(nodeId, colName) {
          return colCounts.get(nodeId + "::" + normCol(colName)) || 0;
        }
        function applyColumnSpotlight(seed) {
          colSpotSeed = seed;
          colSpotNodeIds = new Set();
          colSpotPairKeys = new Set();
          colSpotPathSteps = [];
          svgNodes.forEach((n) => n.classList.remove("is-col-hit"));
          svgEdges.forEach((e) => e.classList.remove("is-col-edge"));
          if (!seed) {
            if (colSpotBanner) colSpotBanner.classList.remove("is-active");
            if (activeId) selectNode(activeId, false);
            else {
              svgNodes.forEach((n) => n.classList.remove("is-dim"));
              svgEdges.forEach((e) => e.classList.remove("is-edge-dim"));
            }
            return;
          }
          const startKey = seed.nodeId + "::" + normCol(seed.column);
          const seenUp = new Set([startKey]);
          const seenDn = new Set([startKey]);
          const qUp = [startKey];
          const qDn = [startKey];
          colSpotNodeIds.add(seed.nodeId);
          const stepSet = new Set();
          for (let h = 0; h < qUp.length; h++) {
            const curKey = qUp[h];
            for (const ce of colInAdj.get(curKey) || []) {
              colSpotNodeIds.add(ce.from_node_id);
              colSpotPairKeys.add(ce.from_node_id + "->" + ce.to_node_id);
              const sk = ce.from_node_id + "." + ce.from_column + "->" + ce.to_node_id + "." + ce.to_column;
              if (!stepSet.has(sk)) { stepSet.add(sk); colSpotPathSteps.push(ce); }
              const nk = ce.from_node_id + "::" + normCol(ce.from_column);
              if (!seenUp.has(nk)) { seenUp.add(nk); qUp.push(nk); }
            }
          }
          for (let h = 0; h < qDn.length; h++) {
            const curKey = qDn[h];
            for (const ce of colOutAdj.get(curKey) || []) {
              colSpotNodeIds.add(ce.to_node_id);
              colSpotPairKeys.add(ce.from_node_id + "->" + ce.to_node_id);
              const sk = ce.from_node_id + "." + ce.from_column + "->" + ce.to_node_id + "." + ce.to_column;
              if (!stepSet.has(sk)) { stepSet.add(sk); colSpotPathSteps.push(ce); }
              const nk = ce.to_node_id + "::" + normCol(ce.to_column);
              if (!seenDn.has(nk)) { seenDn.add(nk); qDn.push(nk); }
            }
          }
          // Bridge report_visual hits to parent report_page and page_uses/page_contains SVG edges
          const visualToPage = new Map();
          allEdges.forEach((e) => {
            if (e.edge_type === "page_contains" && e.from_id && e.to_id) {
              visualToPage.set(e.to_id, e.from_id);
            }
          });
          colSpotPathSteps.forEach((ce) => {
            const toNode = nodeById.get(ce.to_node_id);
            if (toNode && toNode.stage === "report_visual") {
              const pgId = visualToPage.get(ce.to_node_id);
              if (pgId) {
                colSpotNodeIds.add(pgId);
                colSpotPairKeys.add(ce.from_node_id + "->" + pgId);
                colSpotPairKeys.add(pgId + "->" + ce.to_node_id);
              }
            }
          });
          if (colSpotBanner && colSpotLabel) {
            colSpotLabel.textContent = "Column: " + seed.column + " (" + colSpotNodeIds.size + " nodes · " + colSpotPathSteps.length + " hops)";
            colSpotBanner.classList.add("is-active");
          }
          svgNodes.forEach((n) => {
            const nid = n.getAttribute("data-id");
            const hit = colSpotNodeIds.has(nid);
            n.classList.toggle("is-dim", !hit);
            n.classList.toggle("is-col-hit", hit);
          });
          svgEdges.forEach((e) => {
            const key = (e.getAttribute("data-from") || "") + "->" + (e.getAttribute("data-to") || "");
            const hit = colSpotPairKeys.has(key);
            e.classList.toggle("is-edge-dim", !hit);
            e.classList.toggle("is-col-edge", hit);
          });
        }
        if (clearColSpotBtn) {
          clearColSpotBtn.addEventListener("click", () => {
            applyColumnSpotlight(null);
            if (activeId) renderInspector(nodeById.get(activeId) || null);
          });
        }
        const nodeById = new Map(allNodes.map((n) => [n.id, n]));
        const svgNodes = Array.from(document.querySelectorAll(".e2e-node"));
        const svgEdges = Array.from(document.querySelectorAll(".e2e-edge"));
        const bandLabels = Array.from(document.querySelectorAll(".e2e-band-lbl"));
        const tableRows = Array.from(document.querySelectorAll(".e2e-row"));
        const hiddenStages = new Set();

        document.querySelectorAll(".stage-toggle").forEach((btn) => {
          btn.addEventListener("click", () => {
            const st = btn.getAttribute("data-stage");
            if (!st) return;
            if (hiddenStages.has(st)) {
              hiddenStages.delete(st);
              btn.classList.remove("is-collapsed");
            } else {
              hiddenStages.add(st);
              btn.classList.add("is-collapsed");
            }
            svgNodes.forEach((n) => {
              n.classList.toggle("stage-hidden", hiddenStages.has(n.getAttribute("data-stage") || ""));
            });
            bandLabels.forEach((b) => {
              b.classList.toggle("stage-hidden", hiddenStages.has(b.getAttribute("data-stage") || ""));
            });
            svgEdges.forEach((e) => {
              const fs = e.getAttribute("data-from-stage") || "";
              const ts = e.getAttribute("data-to-stage") || "";
              e.classList.toggle("stage-hidden", hiddenStages.has(fs) || hiddenStages.has(ts));
            });
          });
        });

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
        const fkAdj = new Map();
        allEdges.forEach((e) => {
          if (!e.from_id || !e.to_id) return;
          if (e.edge_type === "sql_inferred") return;
          if (e.edge_type === "sql_fk" || e.edge_type === "code_maintains_table") {
            if (!fkAdj.has(e.from_id)) fkAdj.set(e.from_id, []);
            fkAdj.get(e.from_id).push(e.to_id);
            if (!fkAdj.has(e.to_id)) fkAdj.set(e.to_id, []);
            fkAdj.get(e.to_id).push(e.from_id);
            return;
          }
          if (!outAdj.has(e.from_id)) outAdj.set(e.from_id, []);
          outAdj.get(e.from_id).push({ to: e.to_id, type: e.edge_type });
          if (!inAdj.has(e.to_id)) inAdj.set(e.to_id, []);
          inAdj.get(e.to_id).push({ from: e.from_id, type: e.edge_type });
        });

        let activeId = null;
        let currentTouched = new Set();

        function computeLineageSets(seedId) {
          const seedNode = nodeById.get(seedId);
          const seedIsPage = seedNode && seedNode.stage === "report_page";
          const up = new Set();
          const down = new Set();
          const fkPeers = new Set(fkAdj.get(seedId) || []);
          const qUp = [seedId];
          while (qUp.length) {
            const cur = qUp.shift();
            const curNode = nodeById.get(cur);
            (inAdj.get(cur) || []).forEach((edge) => {
              const prev = edge.from;
              if (curNode && curNode.stage === "report_visual" && edge.type === "page_contains") {
                if (!up.has(prev)) up.add(prev);
                return;
              }
              if (prev !== seedId && !up.has(prev)) {
                up.add(prev);
                qUp.push(prev);
              }
            });
          }
          const qDn = [seedId];
          while (qDn.length) {
            const cur = qDn.shift();
            const curNode = nodeById.get(cur);
            if (curNode && curNode.stage === "report_page" && !seedIsPage) {
              continue;
            }
            (outAdj.get(cur) || []).forEach((edge) => {
              const nxt = edge.to;
              if (nxt !== seedId && !down.has(nxt)) {
                down.add(nxt);
                qDn.push(nxt);
              }
            });
          }
          return { up, down, fkPeers };
        }

        function matchingPagesForNode(node, touchedSet) {
          if (!reportPages.length || !node) return [];
          if (node.stage === "report_page") {
            return reportPages.filter((p) => p.node_id === node.id);
          }
          if (node.stage === "report_visual") {
            return reportPages.filter((p) =>
              (p.visuals || []).some((v) => v.node_id === node.id)
            );
          }
          return reportPages.filter(
            (p) =>
              touchedSet.has(p.node_id) ||
              (p.visuals || []).some((v) => touchedSet.has(v.node_id))
          );
        }

        function renderInspector(node) {
          if (!inspector) return;
          inspector.replaceChildren();
          if (!node) {
            inspector.appendChild(
              el("div", "insp-empty", "Click any node in the graph (or any row below) to spotlight its exact lineage, inspect its SQL / PySpark / Power Query M / DAX / bindings, or preview its Report Page Wireframe.")
            );
            return;
          }

          const matchedPages = matchingPagesForNode(node, currentTouched);
          const hasWireframe = matchedPages.length > 0;
          let activeTab =
            (node.stage === "report_page" || node.stage === "report_visual") && hasWireframe
              ? "wireframe"
              : node.detail_code
              ? "code"
              : hasWireframe
              ? "wireframe"
              : "details";
          let descMode = "normal";
          let codeMode = "normal";
          let wrapCode = true;
          let colFilter = "";

          function rerender() {
            inspector.replaceChildren();
            const hdr = el("div");
            const meta = el("div", "insp-hdr-meta");
            meta.appendChild(el("span", "pill", (node.stage || "").replace(/_/g, " ").toUpperCase()));
            if (node.page_visibility) meta.appendChild(el("span", "pill", node.page_visibility));
            if (node.is_hidden) meta.appendChild(el("span", "pill", "HIDDEN"));
            meta.appendChild(el("span", "muted", (node.engine || "").toUpperCase() + " · " + (node.role || "").toUpperCase()));
            hdr.appendChild(meta);
            hdr.appendChild(el("div", "insp-title", node.label || ""));
            if (node.subtitle) hdr.appendChild(el("div", "insp-sub", node.subtitle));
            if (node.sql_reference_only) hdr.appendChild(el("div", "insp-sub", "Reference only. No matching object was found in the SQL catalogs loaded for this trace."));
            if (Array.isArray(node.binding_roles) && node.binding_roles.length > 0) {
              const rolesWrap = el("div", "insp-hdr-meta");
              node.binding_roles.forEach((r) => rolesWrap.appendChild(el("span", "chip", r)));
              hdr.appendChild(rolesWrap);
            }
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

              const hasPbiConnection = ${safeInlineJson(actions?.hasPbiConnection ?? true)};
              const hasEditMeasure = ${safeInlineJson(Boolean(actions?.onEditMeasure))};
              const isRunnableSql = !node.sql_reference_only && Boolean(node.sql_origin?.connection_id) &&
                (node.stage === "sql_view" || node.stage === "sql_table");
              const canRun = (node.stage === "dax_measure" && hasPbiConnection) || isRunnableSql;
              if (
                canRun ||
                (node.stage === "dax_measure" && hasEditMeasure) ||
                (node.detail_code && node.detail_code.trim() && (node.stage === "dax_measure" || node.stage === "sql_view" || node.stage === "sql_table" || node.stage === "upstream_code"))
              ) {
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
                if (node.stage === "dax_measure" && hasEditMeasure) {
                  const editBtn = el("button", "btn", "✎ Edit Measure");
                  editBtn.addEventListener("click", () => {
                    vscode.postMessage({ type: "editMeasure", nodeId: node.id });
                  });
                  actRow.appendChild(editBtn);
                }
                if (node.detail_code && node.detail_code.trim()) {
                  const openBtn = el(
                    "button",
                    "btn",
                    node.stage === "dax_measure" ? "Open DAX" : node.stage === "upstream_code" ? "Open Script" : "Open SQL"
                  );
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

              if (colSpotSeed && colSpotPathSteps.length > 0) {
                const cbox = el("div", "col-trace-box");
                const ch = el("div", "insp-box-hdr");
                ch.appendChild(el("span", "insp-box-lbl", "COLUMN TRACE: " + colSpotSeed.column));
                const clr = el("button", "btn btn-xs", "Clear");
                clr.addEventListener("click", () => { applyColumnSpotlight(null); rerender(); });
                ch.appendChild(clr);
                cbox.appendChild(ch);
                colSpotPathSteps.forEach((st) => {
                  const fn = nodeById.get(st.from_node_id);
                  const tn = nodeById.get(st.to_node_id);
                  const line =
                    (fn ? fn.label : st.from_node_id) + "." + st.from_column +
                    " → " +
                    (tn ? tn.label : st.to_node_id) + "." + st.to_column +
                    (st.transform ? " [" + st.transform + "]" : "") +
                    (st.confidence ? " · " + st.confidence : "");
                  cbox.appendChild(el("div", "col-trace-step", line));
                });
                inspector.appendChild(cbox);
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
                ? "DAX"
                : node.stage === "pbi_table"
                ? "Partition M"
                : node.stage === "report_visual"
                ? "Bindings"
                : node.stage === "upstream_code"
                ? "Code"
                : "SQL";
            const metaLabel =
              node.stage === "pbi_table" || node.stage === "sql_table" || node.stage === "sql_view"
                ? "Columns (" + metaList.length + ")"
                : "Details (" + metaList.length + ")";

            const tabCount = (hasCode ? 1 : 0) + (hasMeta ? 1 : 0) + (hasWireframe ? 1 : 0);
            if (tabCount >= 2) {
              const tabs = el("div", "insp-tabs");
              if (hasCode) {
                const tCode = el("button", "insp-tab" + (activeTab === "code" ? " is-active" : ""), codeLabel);
                tCode.addEventListener("click", () => { activeTab = "code"; rerender(); });
                tabs.appendChild(tCode);
              }
              if (hasWireframe) {
                const tWf = el("button", "insp-tab" + (activeTab === "wireframe" ? " is-active" : ""), "Wireframe (" + matchedPages.length + ")");
                tWf.addEventListener("click", () => { activeTab = "wireframe"; codeMode = "normal"; rerender(); });
                tabs.appendChild(tWf);
              }
              if (hasMeta) {
                const tMeta = el("button", "insp-tab" + (activeTab === "details" ? " is-active" : ""), metaLabel);
                tMeta.addEventListener("click", () => { activeTab = "details"; codeMode = "normal"; rerender(); });
                tabs.appendChild(tMeta);
              }
              inspector.appendChild(tabs);
            }

            if (hasWireframe && activeTab === "wireframe") {
              const pane = el("div", "insp-pane");
              const wfList = el("div", "wf-list");
              matchedPages.forEach((pg) => {
                const card = el("div", "wf-page-card");
                const phdr = el("div", "wf-page-hdr");
                phdr.appendChild(el("span", "", pg.page_name + " (" + pg.report_name + ")"));
                phdr.appendChild(el("span", "pill", pg.visibility || "Visible"));
                card.appendChild(phdr);

                const pw = Math.max(320, Number(pg.width) || 1280);
                const ph = Math.max(180, Number(pg.height) || 720);
                const canvas = el("div", "wf-canvas");
                canvas.style.aspectRatio = pw + " / " + ph;

                (pg.visuals || []).forEach((v, idx) => {
                  const hit =
                    v.node_id === node.id ||
                    currentTouched.has(v.node_id);
                  const hasCoords = typeof v.width === "number" && v.width > 0 && typeof v.height === "number" && v.height > 0;
                  const rx = hasCoords ? Number(v.x) || 0 : (idx % 3) * (pw / 3) + 20;
                  const ry = hasCoords ? Number(v.y) || 0 : Math.floor(idx / 3) * 180 + 20;
                  const rw = hasCoords ? Number(v.width) : pw / 3 - 40;
                  const rh = hasCoords ? Number(v.height) : 150;
                  const roles = Array.from(
                    new Set([
                      ...(Array.isArray(v.measure_bindings) ? v.measure_bindings.map((b) => b[1]).filter(Boolean) : []),
                      ...(Array.isArray(v.column_bindings) ? v.column_bindings.map((b) => b[1]).filter(Boolean) : []),
                    ])
                  );
                  const box = el(
                    "div",
                    "wf-box" + (hit ? " is-hit" : "") + (v.is_hidden ? " is-hidden-vis" : ""),
                    v.title || v.visual_type
                  );
                  const lPct = Math.max(0, Math.min(97, (rx / pw) * 100));
                  const tPct = Math.max(0, Math.min(96, (ry / ph) * 100));
                  const wPct = Math.max(2.5, Math.min(100 - lPct, (rw / pw) * 100));
                  const hPct = Math.max(3, Math.min(100 - tPct, (rh / ph) * 100));
                  box.style.left = lPct.toFixed(2) + "%";
                  box.style.top = tPct.toFixed(2) + "%";
                  box.style.width = wPct.toFixed(2) + "%";
                  box.style.height = hPct.toFixed(2) + "%";
                  if (hPct < 10.5) {
                    box.style.fontSize = "7.5px";
                    box.style.padding = "1px 3px";
                  }
                  box.title =
                    (v.title || v.visual_type) +
                    " [" + v.visual_type + "]" +
                    (v.is_hidden ? " (Hidden)" : "") +
                    (roles.length ? " · " + roles.join(", ") : "");
                  box.addEventListener("click", (ev) => {
                    ev.stopPropagation();
                    if (nodeById.has(v.node_id)) {
                      selectNode(v.node_id, false);
                    } else {
                      const prev = wfList.querySelector(".wf-oof-card");
                      if (prev) prev.remove();
                      const oof = el("div", "wf-page-card wf-oof-card");
                      const ohdr = el("div", "wf-page-hdr");
                      ohdr.appendChild(el("span", "", (v.title || v.visual_type) + " (" + v.visual_type + ")"));
                      ohdr.appendChild(el("span", "pill", "OUTSIDE FOCUS"));
                      oof.appendChild(ohdr);
                      const mbs = Array.isArray(v.measure_bindings) ? v.measure_bindings : [];
                      const cbs = Array.isArray(v.column_bindings) ? v.column_bindings : [];
                      if (mbs.length === 0 && cbs.length === 0) {
                        oof.appendChild(el("div", "insp-col-desc", "No direct measure or column bindings on this visual."));
                      } else {
                        mbs.forEach((pair) => {
                          const row = el("div", "insp-col-card");
                          const top = el("div", "insp-col-top");
                          top.appendChild(el("span", "insp-col-name", "[" + pair[0] + "]"));
                          top.appendChild(el("span", "pill", String(pair[1] || "Measure")));
                          row.appendChild(top);
                          oof.appendChild(row);
                        });
                        cbs.forEach((pair) => {
                          const row = el("div", "insp-col-card");
                          const top = el("div", "insp-col-top");
                          top.appendChild(el("span", "insp-col-name", String(pair[0] || "")));
                          top.appendChild(el("span", "pill", String(pair[1] || "Column")));
                          row.appendChild(top);
                          oof.appendChild(row);
                        });
                      }
                      wfList.appendChild(oof);
                    }
                  });
                  canvas.appendChild(box);
                });
                card.appendChild(canvas);
                wfList.appendChild(card);
              });
              pane.appendChild(wfList);
              inspector.appendChild(pane);
            } else if (hasCode && (activeTab === "code" || (!hasMeta && !hasWireframe))) {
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
            } else if (hasMeta) {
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
                  const openParen = head.endsWith(")") ? head.lastIndexOf(" (") : -1;
                  const colName = openParen > 0 ? head.slice(0, openParen).trim() : head.trim();
                  const colType =
                    openParen > 0 && head.endsWith(")")
                      ? head.slice(openParen + 2, -1).trim()
                      : "";
                  const cleanCol = colName.replace(/^(PK|FK)\\s+/, "").trim();
                  const isLong = desc.length > 130;
                  const isRealCol =
                    (node.stage === "pbi_table" || node.stage === "sql_table" || node.stage === "sql_view") &&
                    Boolean(cleanCol) &&
                    !cleanCol.includes(":");
                  const linkCount = isRealCol ? colEdgeCountFor(node.id, cleanCol) : 0;
                  const isColActive =
                    colSpotSeed &&
                    colSpotSeed.nodeId === node.id &&
                    normCol(colSpotSeed.column) === normCol(cleanCol);
                  const card = el(
                    "div",
                    "insp-col-card" +
                      (isLong || linkCount > 0 ? " is-clickable" : "") +
                      (isColActive ? " is-col-active" : "")
                  );
                  const top = el("div", "insp-col-top");
                  const nameSpan = el("span", "insp-col-name", colName);
                  if (linkCount > 0) {
                    nameSpan.appendChild(el("span", "insp-col-badge", linkCount + " link" + (linkCount === 1 ? "" : "s")));
                  }
                  top.appendChild(nameSpan);
                  if (colType) top.appendChild(el("span", "insp-col-type", colType));
                  card.appendChild(top);
                  if (linkCount > 0) {
                    card.title = "Click to spotlight end-to-end column lineage for " + cleanCol;
                    card.addEventListener("click", () => {
                      if (isColActive) {
                        applyColumnSpotlight(null);
                      } else {
                        applyColumnSpotlight({ nodeId: node.id, column: cleanCol });
                      }
                      rerender();
                    });
                  }
                  if (desc) {
                    card.appendChild(el("div", "insp-col-desc", desc));
                    if (isLong) {
                      const more = el("div", "insp-col-more", "Read more...");
                      more.addEventListener("click", (ev) => {
                        ev.stopPropagation();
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
          colSpotSeed = null;
          colSpotNodeIds = new Set();
          colSpotPairKeys = new Set();
          colSpotPathSteps = [];
          if (colSpotBanner) colSpotBanner.classList.remove("is-active");
          svgNodes.forEach((n) => n.classList.remove("is-col-hit"));
          svgEdges.forEach((e) => e.classList.remove("is-col-edge"));
          activeId = allowToggle && id === activeId ? null : id;
          if (!activeId) {
            currentTouched = new Set();
            svgNodes.forEach((n) => n.classList.remove("is-dim"));
            svgEdges.forEach((e) => e.classList.remove("is-edge-dim"));
            renderInspector(null);
            return;
          }
          const { up, down, fkPeers } = computeLineageSets(activeId);
          currentTouched = new Set([activeId, ...up, ...down, ...fkPeers]);
          svgNodes.forEach((n) => {
            const nid = n.getAttribute("data-id");
            n.classList.toggle("is-dim", !currentTouched.has(nid));
          });
          svgEdges.forEach((e) => {
            const f = e.getAttribute("data-from");
            const t = e.getAttribute("data-to");
            const et = e.getAttribute("data-edge-type");
            if (et === "sql_inferred") {
              e.classList.add("is-edge-dim");
              return;
            }
            if (et === "sql_fk" || et === "code_maintains_table") {
              e.classList.toggle("is-edge-dim", !(f === activeId || t === activeId));
              return;
            }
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
          attachGraphViewport(svgEl, svgNodes, svgEdges);
          svgEl.addEventListener("click", () => {
            if (window.__streamlineConsumeDrag && window.__streamlineConsumeDrag()) return;
            selectNode(null, false);
          });
        }

        const focusNode = allNodes.find((n) => n.role === "focus");
        if (focusNode) {
          selectNode(focusNode.id, false);
        }
      })();
    </script>
  </body></html>`;

  panel.webview.onDidReceiveMessage(async (msg) => {
    if (!msg || typeof msg !== "object") return;
    if (msg.type === "copyMermaid") {
      await vscode.env.clipboard.writeText(graph.mermaid);
      vscode.window.showInformationMessage("Copied End-to-End Mermaid flowchart LR to clipboard.");
    } else if (msg.type === "exportHtmlPack" && actions?.onExportHtmlPack) {
      await actions.onExportHtmlPack();
    } else if (msg.type === "editMeasure" && typeof msg.nodeId === "string" && actions?.onEditMeasure) {
      const target = graph.nodes.find((n) => n.id === msg.nodeId);
      if (target) await actions.onEditMeasure(target);
    } else if (msg.type === "copyText" && typeof msg.text === "string") {
      await vscode.env.clipboard.writeText(msg.text);
      vscode.window.showInformationMessage(`Copied ${msg.label || "definition"} to clipboard.`);
    } else if (msg.type === "runNode" && typeof msg.nodeId === "string") {
      const target = graph.nodes.find((n) => n.id === msg.nodeId);
      if (target && actions?.onOpenOrRun) {
        await actions.onOpenOrRun(target, true);
      }
    } else if (msg.type === "reauthRetry" && typeof msg.connectionId === "string" && actions?.onReauthAndRetry) {
      try {
        await actions.onReauthAndRetry(msg.connectionId, String(msg.connectionName || ""));
      } finally {
        void panel.webview.postMessage({ type: "reauthFinished" });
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

export interface MeasureAuthoringOptions {
  targetLabel: string;
  mode: "tmdl" | "xmla";
  initialSpec: MeasureEditSpec;
  existingMeasures?: {
    table_name: string;
    name: string;
    expression?: string;
    description?: string;
    format_string?: string;
    display_folder?: string;
    is_hidden?: boolean;
  }[];
  hydrated?: boolean;
  hydrationError?: string;
  requestedExisting?: boolean;
  onRetryHydrate?: () => Promise<{
    spec: MeasureEditSpec;
    measures: Array<{
      table_name: string;
      name: string;
      expression?: string;
      description?: string;
      format_string?: string;
      display_folder?: string;
      is_hidden?: boolean;
    }>;
    hydrated: boolean;
    hydrationError?: string;
  }>;
  onFormatDax: (expr: string) => Promise<string>;
  onPreview: (spec: MeasureEditSpec) => Promise<MeasureEditPreview>;
  onApply: (spec: MeasureEditSpec) => Promise<MeasureEditApplyResult>;
}

export function openMeasureAuthoringPanel(opts: MeasureAuthoringOptions): void {
  const panel = vscode.window.createWebviewPanel(
    "streamline.daxAuthoring",
    shortTabTitle("Edit Measure", opts.initialSpec.measure_name || opts.targetLabel),
    vscode.ViewColumn.Active,
    { enableScripts: true, retainContextWhenHidden: true, localResourceRoots: [] }
  );
  const nonce = crypto.randomBytes(16).toString("hex");
  const safeInit = safeInlineJson({
    spec: opts.initialSpec,
    hydrated: opts.hydrated !== false,
    hydrationError: opts.hydrationError || "",
    requestedExisting: Boolean(opts.requestedExisting),
  });
  const safeMeasures = safeInlineJson(opts.existingMeasures || []);

  panel.webview.html = `<!DOCTYPE html><html><head><meta charset="UTF-8" />
    <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}'; script-src 'nonce-${nonce}';" />
    ${baseStyle(
      nonce,
      `
      .form-grid { display: grid; grid-template-columns: 1fr 1fr; gap: 10px; margin-bottom: 10px; }
      .field { display: flex; flex-direction: column; gap: 4px; }
      .field label { font-size: 11px; font-weight: 700; opacity: 0.8; }
      .field input, .field textarea, .field select { background: var(--vscode-input-background); color: var(--vscode-input-foreground); border: 1px solid var(--vscode-input-border, var(--vscode-panel-border)); border-radius: 4px; padding: 6px 8px; font-family: var(--vscode-editor-font-family); font-size: 12px; }
      .existing-wrap { display: none; }
      .existing-wrap.is-visible { display: flex; }
      .field textarea { min-height: 140px; resize: vertical; }
      .diff-grid { display: grid; grid-template-columns: 1fr 1fr; gap: 10px; margin-top: 10px; }
      .btn-primary { background: var(--vscode-button-background); color: var(--vscode-button-foreground); font-weight: 700; }
      .btn-primary:hover { background: var(--vscode-button-hoverBackground); }
      .status-bar { padding: 8px 10px; border-radius: 5px; border: 1px solid var(--vscode-panel-border); margin-top: 10px; display: none; }
      .status-bar.ok { border-color: #10b981; color: #10b981; display: block; }
      .status-bar.err { border-color: #ef4444; color: #ef4444; display: block; }
      .preview-box { margin-top: 12px; display: none; }
      .mb-10 { margin-bottom: 10px; }
      .mt-6 { margin-top: 6px; }
      .m-0 { margin: 0; }
      .mb-6 { margin-bottom: 6px; }
      `
    )}
  </head><body>
    <div class="hdr">
      <h2>DAX Measure Authoring Lite</h2>
      <span class="pill">${opts.mode === "tmdl" ? "LOCAL TMDL" : "LIVE XMLA TMSL"}</span>
      <span class="muted">${escapeHtml(opts.targetLabel)}</span>
      <span class="spacer"></span>
      <button class="btn" id="fmtBtn">Format DAX</button>
      <button class="btn" id="retryHydrateBtn" style="display:none">Retry Metadata Load</button>
      <button class="btn" id="previewBtn">Preview Diff &amp; 36-Rule BPA</button>
      <button class="btn btn-primary" id="applyBtn" disabled title="Run Preview Diff & BPA Pre-Check before applying">${opts.mode === "tmdl" ? "Save to TMDL" : "Deploy via TMSL"}</button>
    </div>
    <div class="field mb-10 existing-wrap" id="existingWrap"><label>Load Existing Measure (preserves all metadata)</label><select id="fExisting"></select></div>
    <div class="form-grid">
      <div class="field"><label>Table Name</label><input id="fTable" /></div>
      <div class="field"><label>Measure Name</label><input id="fMeasure" /></div>
      <div class="field"><label>Format String</label><input id="fFmt" placeholder="#,##0.00;(#,##0.00);0" /></div>
      <div class="field"><label>Display Folder</label><input id="fFolder" placeholder="Finance\\KPIs" /></div>
    </div>
    <div class="field mb-10"><label>Description</label><input id="fDesc" placeholder="Business definition shown in Power BI tooltips" /></div>
    <div class="field mb-10"><label><input type="checkbox" id="fHidden" /> Hidden measure</label></div>
    <div class="field"><label>DAX Expression</label><textarea id="fExpr"></textarea></div>
    <div id="statusBar" class="status-bar"></div>
    <div id="previewBox" class="preview-box">
      <div class="hdr" id="bpaSummary"></div>
      <div class="diff-grid">
        <div><h3>Before</h3><pre id="beforePre"></pre></div>
        <div><h3>After</h3><pre id="afterPre"></pre></div>
      </div>
      <div id="findingsWrap"></div>
    </div>
    <script id="initSpec" type="application/json">${safeInit}</script>
    <script id="existingMeasures" type="application/json">${safeMeasures}</script>
    <script nonce="${nonce}">
      const vscode = acquireVsCodeApi();
      const initBundle = JSON.parse(document.getElementById("initSpec").textContent || "{}");
      let init = initBundle.spec || {};
      let isHydrated = Boolean(initBundle.hydrated);
      const requestedExisting = Boolean(initBundle.requestedExisting);
      let existingList = JSON.parse(document.getElementById("existingMeasures").textContent || "[]");
      const existingWrap = document.getElementById("existingWrap");
      const fExisting = document.getElementById("fExisting");
      const fTable = document.getElementById("fTable");
      const fMeasure = document.getElementById("fMeasure");
      const fFmt = document.getElementById("fFmt");
      const fFolder = document.getElementById("fFolder");
      const fDesc = document.getElementById("fDesc");
      const fHidden = document.getElementById("fHidden");
      const fExpr = document.getElementById("fExpr");
      const previewBtn = document.getElementById("previewBtn");
      const retryHydrateBtn = document.getElementById("retryHydrateBtn");
      const applyBtn = document.getElementById("applyBtn");
      const statusBar = document.getElementById("statusBar");
      const previewBox = document.getElementById("previewBox");
      let previewSeq = 0;
      let frozenPreviewSpec = null;
      let currentBaseRevision = null;
      let baseline = null;

      function populateMeasuresDropdown(list, currentSpec) {
        existingList = Array.isArray(list) ? list : [];
        if (!existingWrap || !fExisting) return;
        fExisting.replaceChildren();
        if (existingList.length === 0) {
          existingWrap.classList.remove("is-visible");
          return;
        }
        existingWrap.classList.add("is-visible");
        const blankOpt = document.createElement("option");
        blankOpt.value = "";
        blankOpt.textContent = "— Select existing measure to edit (or type a new measure below) —";
        fExisting.appendChild(blankOpt);
        existingList.forEach((m, idx) => {
          const opt = document.createElement("option");
          opt.value = String(idx);
          opt.textContent = (m.table_name || "") + " · [" + (m.name || "") + "]";
          if (
            currentSpec.measure_name &&
            String(m.name || "").toLowerCase() === String(currentSpec.measure_name).toLowerCase() &&
            (!currentSpec.table_name || String(m.table_name || "").toLowerCase() === String(currentSpec.table_name).toLowerCase())
          ) {
            opt.selected = true;
          }
          fExisting.appendChild(opt);
        });
      }

      function applyHydratedState(spec, list, hydrated, errMsg) {
        init = spec || {};
        isHydrated = Boolean(hydrated);
        fTable.value = init.table_name || "";
        fMeasure.value = init.measure_name || "";
        fFmt.value = init.format_string || "";
        fFolder.value = init.display_folder || "";
        fDesc.value = init.description || "";
        fHidden.checked = Boolean(init.is_hidden);
        fExpr.value = init.expression || "";
        baseline = isHydrated && init.measure_name
          ? {
              table_name: (init.table_name || "").trim().toLowerCase(),
              measure_name: (init.measure_name || "").trim().toLowerCase(),
              format_string: (init.format_string || "").trim(),
              display_folder: (init.display_folder || "").trim(),
              description: (init.description || "").trim(),
              is_hidden: Boolean(init.is_hidden),
            }
          : null;
        populateMeasuresDropdown(list, init);
        invalidatePreview();
        const blocked = requestedExisting && !isHydrated;
        previewBtn.disabled = blocked;
        retryHydrateBtn.style.display = blocked ? "inline-flex" : "none";
        if (blocked) {
          showStatus(
            "Failed to load existing measure metadata (" + (errMsg || "unknown error") + "). Click Retry Metadata Load before editing so formatString, displayFolder, and isHidden are not lost.",
            true
          );
        }
      }

      fExisting.addEventListener("change", () => {
        const idx = Number(fExisting.value);
        if (!Number.isInteger(idx) || !existingList[idx]) return;
        const m = existingList[idx];
        fTable.value = m.table_name || "";
        fMeasure.value = m.name || "";
        fFmt.value = m.format_string || "";
        fFolder.value = m.display_folder || "";
        fDesc.value = m.description || "";
        fHidden.checked = Boolean(m.is_hidden);
        fExpr.value = m.expression || "";
        baseline = {
          table_name: (m.table_name || "").trim().toLowerCase(),
          measure_name: (m.name || "").trim().toLowerCase(),
          format_string: (m.format_string || "").trim(),
          display_folder: (m.display_folder || "").trim(),
          description: (m.description || "").trim(),
          is_hidden: Boolean(m.is_hidden),
        };
        invalidatePreview();
      });

      function invalidatePreview() {
        previewSeq += 1;
        currentBaseRevision = null;
        frozenPreviewSpec = null;
        applyBtn.disabled = true;
        previewBox.style.display = "none";
      }

      [fTable, fMeasure, fFmt, fFolder, fDesc, fExpr].forEach((el) => {
        el.addEventListener("input", invalidatePreview);
      });
      fHidden.addEventListener("change", invalidatePreview);

      function readSpec(expectedRev) {
        const tbl = fTable.value.trim();
        const meas = fMeasure.value.trim();
        const sameBase =
          baseline &&
          baseline.table_name === tbl.toLowerCase() &&
          baseline.measure_name === meas.toLowerCase();
        const spec = {
          table_name: tbl,
          measure_name: meas,
          expression: fExpr.value,
          expected_revision: expectedRev || null,
        };
        // H02/C02: Leave untouched metadata fields absent in the patch so untouched properties stay verbatim
        if (!sameBase || fDesc.value.trim() !== baseline.description) spec.description = fDesc.value.trim();
        if (!sameBase || fFmt.value.trim() !== baseline.format_string) spec.format_string = fFmt.value.trim();
        if (!sameBase || fFolder.value.trim() !== baseline.display_folder) spec.display_folder = fFolder.value.trim();
        if (!sameBase || Boolean(fHidden.checked) !== baseline.is_hidden) spec.is_hidden = Boolean(fHidden.checked);
        return spec;
      }

      function showStatus(msg, isErr) {
        statusBar.textContent = msg;
        statusBar.className = "status-bar " + (isErr ? "err" : "ok");
      }

      applyHydratedState(init, existingList, isHydrated, initBundle.hydrationError || "");

      retryHydrateBtn.addEventListener("click", () => {
        retryHydrateBtn.disabled = true;
        showStatus("Retrying measure metadata load...", false);
        vscode.postMessage({ type: "retryHydrate" });
      });
      document.getElementById("fmtBtn").addEventListener("click", () => {
        vscode.postMessage({ type: "format", expression: fExpr.value });
      });
      previewBtn.addEventListener("click", () => {
        if (requestedExisting && !isHydrated) {
          showStatus("Retry Metadata Load before previewing edits to an existing measure.", true);
          return;
        }
        const reqSeq = ++previewSeq;
        currentBaseRevision = null;
        frozenPreviewSpec = readSpec(null);
        applyBtn.disabled = true;
        showStatus("Running diff & 36-rule BPA pre-check...", false);
        vscode.postMessage({ type: "preview", reqSeq, spec: frozenPreviewSpec });
      });
      applyBtn.addEventListener("click", () => {
        if (applyBtn.disabled || !frozenPreviewSpec || !currentBaseRevision) return;
        applyBtn.disabled = true;
        showStatus("Applying change...", false);
        vscode.postMessage({
          type: "apply",
          spec: Object.assign({}, frozenPreviewSpec, { expected_revision: currentBaseRevision }),
        });
      });

      window.addEventListener("message", (ev) => {
        const msg = ev.data;
        if (!msg) return;
        if (msg.type === "formatted") {
          fExpr.value = msg.expression;
          invalidatePreview();
          showStatus("Formatted DAX offline. Click Preview Diff before saving.", false);
        } else if (msg.type === "previewResult") {
          if (typeof msg.reqSeq === "number" && msg.reqSeq !== previewSeq) return;
          const p = msg.preview;
          currentBaseRevision = p.base_revision || null;
          applyBtn.disabled = false;
          previewBox.style.display = "block";
          const bpaSummary = document.getElementById("bpaSummary");
          bpaSummary.replaceChildren();
          const h = document.createElement("h3");
          h.className = "m-0";
          h.textContent = (p.is_new_measure ? "NEW MEASURE" : "UPDATE MEASURE") + " · BPA Health Score";
          const sPill = document.createElement("span");
          sPill.className = "pill";
          sPill.textContent = "Score: " + p.bpa_before_score + " → " + p.bpa_after_score + "/100";
          const nPill = document.createElement("span");
          nPill.className = "pill";
          nPill.textContent = "New findings: " + (Array.isArray(p.bpa_new_findings) ? p.bpa_new_findings.length : 0) + " · Resolved: " + (Array.isArray(p.bpa_resolved_findings) ? p.bpa_resolved_findings.length : 0);
          bpaSummary.append(h, sPill, nPill);
          document.getElementById("beforePre").textContent = p.before_text || "(new measure)";
          document.getElementById("afterPre").textContent = p.after_text || p.tmsl_payload || p.unified_diff || "";
          const fw = document.getElementById("findingsWrap");
          fw.replaceChildren();
          if (Array.isArray(p.bpa_new_findings) && p.bpa_new_findings.length > 0) {
            const title = document.createElement("h3");
            title.textContent = "New BPA Findings Introduced (" + p.bpa_new_findings.length + ")";
            fw.appendChild(title);
            p.bpa_new_findings.forEach((f) => {
              const div = document.createElement("div");
              div.className = "card mb-6";
              div.textContent = "[" + String(f.severity || "info").toUpperCase() + "] " + f.rule_name + ": " + f.message;
              fw.appendChild(div);
            });
          }
          showStatus("Preview ready — review diff and BPA pre-check before saving/deploying.", false);
        } else if (msg.type === "hydratedResult") {
          retryHydrateBtn.disabled = false;
          applyHydratedState(msg.spec, msg.measures, msg.hydrated, msg.hydrationError || "");
          if (msg.hydrated) {
            showStatus("Loaded existing measure metadata cleanly. You can now edit and preview.", false);
          }
        } else if (msg.type === "applyResult") {
          showStatus(msg.result.message || "Measure saved successfully.", false);
        } else if (msg.type === "error") {
          retryHydrateBtn.disabled = false;
          showStatus(msg.message || "Operation failed.", true);
        }
      });
    </script>
  </body></html>`;

  panel.webview.onDidReceiveMessage(async (msg) => {
    if (!msg || typeof msg !== "object") return;
    try {
      if (msg.type === "retryHydrate" && opts.onRetryHydrate) {
        const res = await opts.onRetryHydrate();
        panel.webview.postMessage({
          type: "hydratedResult",
          spec: res.spec,
          measures: res.measures,
          hydrated: res.hydrated,
          hydrationError: res.hydrationError || "",
        });
      } else if (msg.type === "format" && typeof msg.expression === "string") {
        const formatted = await opts.onFormatDax(msg.expression);
        panel.webview.postMessage({ type: "formatted", expression: formatted });
      } else if (msg.type === "preview" && msg.spec) {
        const preview = await opts.onPreview(msg.spec as MeasureEditSpec);
        panel.webview.postMessage({ type: "previewResult", reqSeq: msg.reqSeq, preview });
      } else if (msg.type === "apply" && msg.spec) {
        const result = await opts.onApply(msg.spec as MeasureEditSpec);
        panel.webview.postMessage({ type: "applyResult", result });
      }
    } catch (err) {
      panel.webview.postMessage({ type: "error", message: String(err) });
    }
  });
}

export function showDriftSnapshotsPanel(
  modelName: string,
  snapshots: ModelDriftSnapshot[],
  diff: ModelDriftDiff | null,
  initialTimeMode: "local" | "utc" = "local",
  onTimeModeChange?: (mode: "local" | "utc") => void
): void {
  const panel = vscode.window.createWebviewPanel(
    "streamline.daxSnapshots",
    shortTabTitle("Drift Snapshots", modelName),
    vscode.ViewColumn.Active,
    { enableScripts: true, localResourceRoots: [] }
  );
  const nonce = crypto.randomBytes(16).toString("hex");
  const fmtBytes = (b: number) =>
    Math.abs(b) >= 1048576
      ? `${(b / 1048576).toFixed(2)} MB`
      : Math.abs(b) >= 1024
      ? `${(b / 1024).toFixed(1)} KB`
      : `${b} B`;

  const snapRows = snapshots
    .map(
      (s) => `<tr>
        <td><code>${escapeHtml(s.id)}</code></td>
        <td>${escapeHtml(s.connection_name || s.model_name)}</td>
        <td><code class="ts-cell" data-utc="${escapeHtml(s.captured_at_utc)}" title="${escapeHtml(s.captured_at_utc)}">${escapeHtml(s.captured_at_utc)}</code></td>
        <td>${fmtBytes(s.total_size_bytes)}</td>
        <td>${s.table_count}</td>
        <td>${s.measure_count}</td>
        <td>${s.ri_violations}</td>
        <td>${s.bpa_health_score != null ? `${s.bpa_health_score}/100` : "—"}</td>
      </tr>`
    )
    .join("");

  const tableDrifts = diff?.table_drifts ?? [];
  const schemaDrifts = diff?.schema_drifts ?? [];
  const diffSection = diff
    ? `<h3>Drift Diff: ${escapeHtml(diff.before_id)} → ${escapeHtml(diff.after_id)}</h3>
      <div class="cards">
        <div class="card"><div class="muted">MEMORY DELTA</div><div class="card-title">${diff.size_delta_bytes >= 0 ? "+" : ""}${fmtBytes(diff.size_delta_bytes)} (${diff.size_delta_pct >= 0 ? "+" : ""}${diff.size_delta_pct.toFixed(1)}%)</div></div>
        <div class="card"><div class="muted">BEFORE → AFTER</div><div class="card-title">${fmtBytes(diff.before_size_bytes)} → ${fmtBytes(diff.after_size_bytes)}</div></div>
        <div class="card"><div class="muted">TABLE DRIFTS</div><div class="card-title">${tableDrifts.length} changed tables</div></div>
        <div class="card"><div class="muted">SCHEMA / BPA DRIFT</div><div class="card-title">${schemaDrifts.length} schema changes${diff.bpa_score_delta != null ? ` · BPA ${diff.bpa_score_delta >= 0 ? "+" : ""}${diff.bpa_score_delta}` : ""}</div></div>
      </div>
      ${
        tableDrifts.length > 0
          ? `<h3>Table Memory &amp; Row Drift (${tableDrifts.length})</h3>
            <table>
              <thead><tr><th>Table</th><th>Status</th><th>Before Size</th><th>After Size</th><th>Delta</th><th>Rows Delta</th></tr></thead>
              <tbody>${tableDrifts
                .map(
                  (t) => `<tr>
                    <td><code>${escapeHtml(t.table_name)}</code></td>
                    <td class="${safeDiffStatusClass(t.status)}">${escapeHtml(String(t.status || "").toUpperCase())}</td>
                    <td>${fmtBytes(t.before_bytes)}</td>
                    <td>${fmtBytes(t.after_bytes)}</td>
                    <td>${t.bytes_delta >= 0 ? "+" : ""}${fmtBytes(t.bytes_delta)}</td>
                    <td>${t.rows_delta >= 0 ? "+" : ""}${t.rows_delta.toLocaleString()}</td>
                  </tr>`
                )
                .join("")}</tbody>
            </table>`
          : ""
      }
      ${
        schemaDrifts.length > 0
          ? `<h3>Schema Drift (${schemaDrifts.length})</h3>
            <table>
              <thead><tr><th>Type</th><th>Table</th><th>Object</th><th>Status</th><th>Detail</th></tr></thead>
              <tbody>${schemaDrifts
                .map(
                  (sd) => `<tr>
                    <td>${escapeHtml(sd.object_type)}</td>
                    <td><code>${escapeHtml(sd.table_name)}</code></td>
                    <td><code>${escapeHtml(sd.name)}</code></td>
                    <td class="${safeDiffStatusClass(sd.status)}">${escapeHtml(String(sd.status || "").toUpperCase())}</td>
                    <td class="muted">${escapeHtml(sd.detail)}</td>
                  </tr>`
                )
                .join("")}</tbody>
            </table>`
          : ""
      }`
    : `<div class="muted">Capture at least 2 snapshots of the same model to compare memory &amp; schema drift over time.</div>`;

  panel.webview.html = `<!DOCTYPE html><html><head><meta charset="UTF-8" />
    <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}'; script-src 'nonce-${nonce}';" />
    ${baseStyle(nonce)}
  </head><body>
    <div class="hdr">
      <h2>Model Memory &amp; Schema Drift Snapshots: ${escapeHtml(modelName)}</h2>
      <span class="pill">${snapshots.length} snapshots</span>
      <span class="spacer"></span>
      <button class="btn" id="tzToggleBtn" title="Toggle between OS local timezone and UTC">Local</button>
    </div>
    ${diffSection}
    <h3>Saved Snapshots</h3>
    <table>
      <thead><tr><th>Snapshot ID</th><th>Source</th><th id="tsHeader">Captured</th><th>Size</th><th>Tables</th><th>Measures</th><th>RI Violations</th><th>BPA Score</th></tr></thead>
      <tbody>${snapRows}</tbody>
    </table>
    <script nonce="${nonce}">
      (function () {
        const vscode = acquireVsCodeApi();
        let mode = ${initialTimeMode === "utc" ? '"utc"' : '"local"'};
        const tzShort = (() => {
          try {
            const parts = new Intl.DateTimeFormat(undefined, { timeZoneName: "short" }).formatToParts(new Date());
            return (parts.find((p) => p.type === "timeZoneName") || {}).value || "Local";
          } catch { return "Local"; }
        })();
        ${inlineParseUtcFn()}
        function renderTs() {
          const btn = document.getElementById("tzToggleBtn");
          const hdr = document.getElementById("tsHeader");
          if (btn) btn.textContent = mode === "local" ? ("Local (" + tzShort + ") ⇄ UTC") : ("UTC ⇄ Local (" + tzShort + ")");
          if (hdr) hdr.textContent = mode === "local" ? ("Captured (" + tzShort + ")") : "Captured (UTC)";
          const localFmt = (() => {
            try {
              return new Intl.DateTimeFormat(undefined, {
                year: "numeric", month: "short", day: "2-digit",
                hour: "2-digit", minute: "2-digit", second: "2-digit",
                timeZoneName: "short"
              });
            } catch { return null; }
          })();
          document.querySelectorAll(".ts-cell").forEach((el) => {
            const raw = el.getAttribute("data-utc") || "";
            if (!raw) { el.textContent = "—"; return; }
            const d = parseUtc(raw);
            if (!d) { el.textContent = raw; return; }
            let localStr = "";
            try {
              localStr = localFmt ? localFmt.format(d) : d.toLocaleString();
            } catch { localStr = d.toLocaleString(); }
            if (mode === "utc") {
              el.textContent = d.toISOString().slice(0, 19).replace("T", " ") + " UTC";
              el.title = "UTC: " + d.toISOString() + "\\nLocal: " + localStr;
            } else {
              el.textContent = localStr;
              el.title = "Local: " + localStr + "\\nUTC: " + d.toISOString();
            }
          });
        }
        const toggle = document.getElementById("tzToggleBtn");
        if (toggle) toggle.addEventListener("click", () => {
          mode = mode === "local" ? "utc" : "local";
          vscode.postMessage({ type: "setTimeMode", mode });
          renderTs();
        });
        window.addEventListener("message", (ev) => {
          if (ev.data && ev.data.type === "syncTimeMode" && (ev.data.mode === "local" || ev.data.mode === "utc")) {
            mode = ev.data.mode;
            renderTs();
          }
        });
        renderTs();
      })();
    </script>
  </body></html>`;
  registerTimeModePanel(panel);
  panel.webview.onDidReceiveMessage((msg) => {
    if (msg && msg.type === "setTimeMode" && (msg.mode === "local" || msg.mode === "utc")) {
      onTimeModeChange?.(msg.mode);
      broadcastTimeMode(msg.mode, panel);
    }
  });
}

export function showCiGatePanel(report: CiGateReport): void {
  const panel = vscode.window.createWebviewPanel(
    "streamline.ciGate",
    shortTabTitle("CI Gate", report.model_name),
    vscode.ViewColumn.Active,
    { enableScripts: true, localResourceRoots: [] }
  );
  const nonce = crypto.randomBytes(16).toString("hex");
  const violRows = (report.violations || [])
    .map(
      (v) => `<tr>
        <td><span class="pill">${escapeHtml(v.gate)}</span></td>
        <td class="st-removed">FAIL</td>
        <td>${escapeHtml(v.message)}</td>
      </tr>`
    )
    .join("");
  const e2eNodes = report.lineage?.total_nodes ?? 0;
  const e2eBlast = report.lineage?.downstream_count ?? 0;
  const unusedMeasuresCount = report.lineage?.unused_audit?.unused_measures?.length ?? 0;
  const unusedColsCount = report.lineage?.unused_audit?.unused_columns?.length ?? 0;

  panel.webview.html = `<!DOCTYPE html><html><head><meta charset="UTF-8" />
    <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'nonce-${nonce}'; script-src 'nonce-${nonce}';" />
    ${baseStyle(
      nonce,
      `.pill-pass { background: #10b981; color: #fff; }
       .pill-fail { background: #ef4444; color: #fff; }`
    )}
  </head><body>
    <div class="hdr">
      <h2>PR Impact &amp; Quality Gate: ${escapeHtml(report.model_name)}</h2>
      <span class="pill ${report.passed ? "pill-pass" : "pill-fail"}">${report.passed ? "PASSED" : "FAILED"}</span>
      <span class="spacer"></span>
      <button class="btn" id="copyMd">Copy PR Markdown</button>
    </div>
    <div class="cards">
      <div class="card"><div class="muted">BPA HEALTH SCORE</div><div class="card-title">${report.bpa?.health_score ?? 0} / 100 (${report.bpa?.error_count ?? 0} err · ${report.bpa?.warning_count ?? 0} warn)</div></div>
      <div class="card"><div class="muted">E2E LINEAGE</div><div class="card-title">${e2eNodes} nodes · Blast Radius ${e2eBlast}</div></div>
      <div class="card"><div class="muted">UNUSED AUDIT</div><div class="card-title">${unusedMeasuresCount} unused measures · ${unusedColsCount} orphan cols</div></div>
    </div>
    ${
      (report.violations || []).length > 0
        ? `<h3>Gate Violations (${report.violations.length})</h3>
           <table><thead><tr><th>Gate</th><th>Status</th><th>Message</th></tr></thead><tbody>${violRows}</tbody></table>`
        : `<p class="st-same">All CI quality gates passed with zero violations.</p>`
    }
    <h3>PR Markdown Summary</h3>
    <pre>${escapeHtml(report.markdown_summary)}</pre>
    <script nonce="${nonce}">
      const vscode = acquireVsCodeApi();
      document.getElementById("copyMd").addEventListener("click", () => vscode.postMessage({ type: "copyMd" }));
    </script>
  </body></html>`;

  panel.webview.onDidReceiveMessage(async (msg) => {
    if (msg?.type === "copyMd") {
      await vscode.env.clipboard.writeText(report.markdown_summary);
      vscode.window.showInformationMessage("Copied CI Gate PR Markdown summary to clipboard.");
    }
  });
}
