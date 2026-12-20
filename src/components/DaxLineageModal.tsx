import React, { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import {
  Copy,
  FileCode2,
  GitBranch,
  RefreshCw,
  X,
  ZoomIn,
  ZoomOut,
  Maximize,
  Minimize2,
} from "lucide-react";
import { ConnectionProfile, MeasureLineageGraph, MeasureLineageNode } from "../types";
import { useResizableModal } from "../hooks/useResizableModal";
import { useCanvasPanZoom } from "../hooks/useCanvasPanZoom";

interface Props {
  profile?: ConnectionProfile | null;
  database?: string;
  initialFocusMeasure?: string | null;
  initialTmdlPath?: string | null;
  onOpenDax?: (dax: string, title: string) => void;
  onClose: () => void;
  onToast: (msg: string) => void;
}

interface PositionedNode {
  node: MeasureLineageNode;
  x: number;
  y: number;
  w: number;
  h: number;
}

export const DaxLineageModal: React.FC<Props> = ({
  profile,
  database,
  initialFocusMeasure,
  initialTmdlPath,
  onOpenDax,
  onClose,
  onToast,
}) => {
  const [graph, setGraph] = useState<MeasureLineageGraph | null>(null);
  const [allMeasures, setAllMeasures] = useState<string[]>([]);
  const [focusMeasure, setFocusMeasure] = useState<string>(initialFocusMeasure ?? "");
  const [tmdlPath, setTmdlPath] = useState<string | null>(initialTmdlPath ?? null);
  const [selectedNodeId, setSelectedNodeId] = useState<string | null>(null);
  const [descBoxMode, setDescBoxMode] = useState<"normal" | "expanded" | "minimized">("normal");
  const [codeBoxMode, setCodeBoxMode] = useState<"normal" | "expanded" | "minimized">("normal");
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const { modalRef, maximized, toggleMaximize, onHeaderMouseDown, startResize, modalStyle, headerChromeStyle } =
    useResizableModal({
      defaultWidth: 1280,
      defaultHeight: 860,
    });
  const canvasRef = useRef<HTMLDivElement | null>(null);
  const mountedRef = useRef(true);
  const reqSeqRef = useRef(0);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        if (e.defaultPrevented) return;
        e.preventDefault();
        onClose();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const loadGraph = async (targetMeasure: string, overrideTmdl: string | null = tmdlPath) => {
    const seq = ++reqSeqRef.current;
    setLoading(true);
    setError(null);
    try {
      const g = await invoke<MeasureLineageGraph>("dax_measure_lineage", {
        profile: overrideTmdl ? null : profile ?? null,
        database: overrideTmdl ? null : database || profile?.database || null,
        tmdlPath: overrideTmdl,
        focusMeasure: targetMeasure.trim() || null,
      });
      if (!mountedRef.current || seq !== reqSeqRef.current) return;
      setGraph(g);
      if (!targetMeasure.trim()) {
        setAllMeasures(
          g.nodes
            .filter((n) => n.node_type === "measure")
            .map((n) => n.label)
            .sort((a, b) => a.localeCompare(b))
        );
      }
      const focusNode = g.nodes.find((n) => n.role === "focus") ?? g.nodes[0] ?? null;
      setSelectedNodeId(focusNode?.id ?? null);
    } catch (e) {
      if (!mountedRef.current || seq !== reqSeqRef.current) return;
      setError(String(e));
    } finally {
      if (mountedRef.current && seq === reqSeqRef.current) setLoading(false);
    }
  };

  useEffect(() => {
    if (initialTmdlPath || profile) {
      // Load full measure list if we started focused on a specific measure
      if (initialFocusMeasure) {
        void invoke<MeasureLineageGraph>("dax_measure_lineage", {
          profile: initialTmdlPath ? null : profile ?? null,
          database: initialTmdlPath ? null : database || profile?.database || null,
          tmdlPath: initialTmdlPath ?? null,
          focusMeasure: null,
        })
          .then((full) => {
            if (!mountedRef.current) return;
            setAllMeasures(
              full.nodes
                .filter((n) => n.node_type === "measure")
                .map((n) => n.label)
                .sort((a, b) => a.localeCompare(b))
            );
          })
          .catch(() => {});
      }
      void loadGraph(initialFocusMeasure ?? "", initialTmdlPath ?? null);
    }
  }, [initialFocusMeasure, initialTmdlPath]);

  const handleOpenTmdl = async () => {
    const selected = await open({
      directory: true,
      multiple: false,
      title: "Select .SemanticModel or PBIP folder",
    });
    if (selected && typeof selected === "string") {
      setTmdlPath(selected);
      setFocusMeasure("");
      await loadGraph("", selected);
    }
  };

  // Compute deterministic layered left-to-right SVG layout (capped for giant unfocused models)
  const FULL_GRAPH_NODE_CAP = 60;
  const layout = useMemo(() => {
    if (!graph || graph.nodes.length === 0) {
      return {
        nodes: [] as PositionedNode[],
        width: 800,
        height: 420,
        clientCapped: false,
        backendCapped: false,
        shownMeasures: 0,
      };
    }
    const hasFocus = Boolean(graph.focus_measure);
    const totalMeasuresReturned = graph.nodes.filter((n) => n.node_type === "measure").length;
    const backendCapped = !hasFocus && graph.total_measures > totalMeasuresReturned;
    const clientCapped = !hasFocus && graph.nodes.length > FULL_GRAPH_NODE_CAP;
    const visibleNodes = clientCapped
      ? [...graph.nodes]
          .sort(
            (a, b) =>
              b.downstream_count + b.upstream_count - (a.downstream_count + a.upstream_count)
          )
          .slice(0, FULL_GRAPH_NODE_CAP)
      : graph.nodes;
    const shownMeasures = visibleNodes.filter((n) => n.node_type === "measure").length;

    // Assign multi-hop signed layer columns so upstream -> focus -> downstream flows strictly left-to-right:
    // - Focused mode: columns = -(maxUpDepth + 1), upstream/both = -depth, focus = 0, downstream = +depth
    // - Full-model mode: longest-path topological rank from base columns/leaves so chained measures never stack in one column
    const buckets = new Map<number, MeasureLineageNode[]>();
    const maxUpDepth = visibleNodes
      .filter((n) => n.node_type === "measure" && (n.role === "upstream" || n.role === "both"))
      .reduce((acc, n) => Math.max(acc, Math.max(1, n.depth)), 0);

    const topoRank = new Map<string, number>();
    if (!hasFocus) {
      const visibleIds = new Set(visibleNodes.map((n) => n.id));
      const preds = new Map<string, string[]>();
      for (const n of visibleNodes) {
        topoRank.set(n.id, n.node_type === "column" ? 0 : 1);
      }
      for (const e of graph.edges) {
        if (!visibleIds.has(e.from_id) || !visibleIds.has(e.to_id) || e.from_id === e.to_id) continue;
        const arr = preds.get(e.to_id) ?? [];
        arr.push(e.from_id);
        preds.set(e.to_id, arr);
      }
      // Relax up to min(visibleNodes.length, 10) passes (cycle-safe)
      const maxPasses = Math.min(visibleNodes.length, 10);
      for (let pass = 0; pass < maxPasses; pass++) {
        let changed = false;
        for (const n of visibleNodes) {
          if (n.node_type === "column") continue;
          const ps = preds.get(n.id);
          if (!ps || ps.length === 0) continue;
          let best = topoRank.get(n.id) ?? 1;
          for (const pid of ps) {
            const pr = topoRank.get(pid) ?? 0;
            if (pr + 1 > best) best = pr + 1;
          }
          if (best !== (topoRank.get(n.id) ?? 1)) {
            topoRank.set(n.id, best);
            changed = true;
          }
        }
        if (!changed) break;
      }
    }

    for (const n of visibleNodes) {
      let col = 0;
      if (hasFocus) {
        if (n.node_type === "column") {
          col = -(maxUpDepth + 1);
        } else if (n.role === "upstream" || n.role === "both") {
          col = -Math.max(1, n.depth);
        } else if (n.role === "focus") {
          col = 0;
        } else {
          col = Math.max(1, n.depth);
        }
      } else {
        col = topoRank.get(n.id) ?? (n.node_type === "column" ? 0 : 1);
      }
      const arr = buckets.get(col) ?? [];
      arr.push(n);
      buckets.set(col, arr);
    }

    const sortedCols = Array.from(buckets.keys()).sort((a, b) => a - b);
    const nodeW = 192;
    const nodeH = 52;
    const colGap = 236;
    const rowGap = 72;
    const padX = 28;
    const padY = 36;

    const positioned: PositionedNode[] = [];
    let maxRows = 1;

    sortedCols.forEach((colKey, colIdx) => {
      const list = buckets.get(colKey) ?? [];
      maxRows = Math.max(maxRows, list.length);
      list.forEach((node, rowIdx) => {
        positioned.push({
          node,
          x: padX + colIdx * colGap,
          y: padY + rowIdx * rowGap,
          w: nodeW,
          h: nodeH,
        });
      });
    });

    const width = Math.max(760, padX * 2 + (sortedCols.length - 1) * colGap + nodeW);
    const height = Math.max(380, padY * 2 + (maxRows - 1) * rowGap + nodeH);
    return { nodes: positioned, width, height, clientCapped, backendCapped, shownMeasures };
  }, [graph]);

  const {
    zoom,
    setZoom,
    isPanning,
    zoomIn,
    zoomOut,
    resetZoom,
    fitToView,
    onCanvasMouseDown,
    consumeDidDrag,
  } = useCanvasPanZoom({
    canvasRef,
    contentWidth: layout.width,
    contentHeight: layout.height,
    enabled: Boolean(graph && layout.nodes.length > 0),
  });

  // Auto-fit wide multi-hop graphs to the canvas on initial load while keeping text legible
  useEffect(() => {
    if (!graph || layout.nodes.length === 0) return;
    const availW = Math.max(540, (canvasRef.current?.clientWidth ?? 860) - 24);
    const fit = Math.min(1.05, Math.max(0.72, Number((availW / layout.width).toFixed(2))));
    setZoom(fit);
  }, [graph, layout.width, layout.nodes.length, setZoom]);

  const prevMaxRef = useRef(maximized);
  useEffect(() => {
    if (prevMaxRef.current === maximized) return;
    prevMaxRef.current = maximized;
    if (!graph || layout.nodes.length === 0) return;
    requestAnimationFrame(() => {
      const availW = Math.max(540, (canvasRef.current?.clientWidth ?? 860) - 24);
      const fitW = availW / layout.width;
      const target = maximized
        ? Math.min(1.15, Math.max(0.85, fitW))
        : Math.min(1.05, Math.max(0.72, fitW));
      setZoom(Number(target.toFixed(2)));
    });
  }, [maximized, graph, layout.width, layout.nodes.length, setZoom]);

  const posById = useMemo(() => {
    const map = new Map<string, PositionedNode>();
    for (const pn of layout.nodes) map.set(pn.node.id, pn);
    return map;
  }, [layout]);

  const selectedNode = useMemo(
    () => graph?.nodes.find((n) => n.id === selectedNodeId) ?? null,
    [graph, selectedNodeId]
  );

  // Transitive spotlight BFS: dims unrelated nodes & edges when a measure/column is clicked
  const spotlight = useMemo(() => {
    const empty = { active: false, upstream: new Set<string>(), downstream: new Set<string>(), touched: new Set<string>() };
    if (!graph || !selectedNodeId) return empty;
    if (!graph.nodes.some((n) => n.id === selectedNodeId)) return empty;
    const inAdj = new Map<string, string[]>();
    const outAdj = new Map<string, string[]>();
    for (const e of graph.edges) {
      const o = outAdj.get(e.from_id) ?? [];
      o.push(e.to_id);
      outAdj.set(e.from_id, o);
      const i = inAdj.get(e.to_id) ?? [];
      i.push(e.from_id);
      inAdj.set(e.to_id, i);
    }
    const upstream = new Set<string>();
    const qUp = [selectedNodeId];
    while (qUp.length > 0) {
      const cur = qUp.shift()!;
      for (const prev of inAdj.get(cur) ?? []) {
        if (prev !== selectedNodeId && !upstream.has(prev)) {
          upstream.add(prev);
          qUp.push(prev);
        }
      }
    }
    const downstream = new Set<string>();
    const qDown = [selectedNodeId];
    while (qDown.length > 0) {
      const cur = qDown.shift()!;
      for (const nxt of outAdj.get(cur) ?? []) {
        if (nxt !== selectedNodeId && !downstream.has(nxt)) {
          downstream.add(nxt);
          qDown.push(nxt);
        }
      }
    }
    return { active: true, upstream, downstream, touched: new Set<string>([selectedNodeId, ...upstream, ...downstream]) };
  }, [graph, selectedNodeId]);

  const isEdgeLit = (fromId: string, toId: string): boolean => {
    if (!spotlight.active || !selectedNodeId) return true;
    const inUp = (fromId === selectedNodeId || spotlight.upstream.has(fromId)) && (toId === selectedNodeId || spotlight.upstream.has(toId));
    const inDown = (fromId === selectedNodeId || spotlight.downstream.has(fromId)) && (toId === selectedNodeId || spotlight.downstream.has(toId));
    return inUp || inDown;
  };

  const copyMermaid = async () => {
    if (!graph) return;
    try {
      await navigator.clipboard.writeText(graph.mermaid);
      onToast("Copied Mermaid flowchart LR diagram to clipboard.");
    } catch (e) {
      onToast(`Copy failed: ${String(e)}`);
    }
  };

  useEffect(() => {
    setDescBoxMode("normal");
    setCodeBoxMode("normal");
  }, [selectedNodeId]);

  const roleStroke = (n: MeasureLineageNode) => {
    if (n.role === "focus") return "var(--accent-sql)";
    if (n.role === "downstream") return "var(--accent-red)";
    if (n.role === "both") return "var(--accent-warn)";
    if (n.node_type === "column") return "var(--text-muted)";
    return "var(--accent-green)";
  };

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        ref={modalRef}
        className="modal dax-select-text"
        style={modalStyle}
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div
          className="modal-header"
          onMouseDown={onHeaderMouseDown}
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 8,
            borderBottom: "1px solid var(--border)",
            flexWrap: "wrap",
            ...headerChromeStyle,
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <GitBranch size={16} style={{ color: "var(--accent-sql)" }} />
            <span style={{ fontWeight: 700, fontSize: 13.5 }}>DAX Measure Dependency &amp; Blast-Radius Graph</span>
            {graph && <span className="badge">{graph.model_name}</span>}
            {graph?.has_cycles && (
              <span className="badge" style={{ borderColor: "var(--accent-warn)", color: "var(--accent-warn)" }}>
                Cycle Detected
              </span>
            )}
          </div>
          <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
            <select
              className="select-input"
              style={{ width: 220, height: 28, fontSize: 12 }}
              value={focusMeasure}
              onChange={(e) => {
                setFocusMeasure(e.target.value);
                void loadGraph(e.target.value);
              }}
            >
              <option value="">All Model Measures ({allMeasures.length || graph?.total_measures || 0})</option>
              {focusMeasure && !allMeasures.includes(focusMeasure) && (
                <option value={focusMeasure}>Focus: [{focusMeasure}]</option>
              )}
              {allMeasures.map((m) => (
                <option key={m} value={m}>
                  Focus: [{m}]
                </option>
              ))}
            </select>
            <button className="btn" onClick={() => void handleOpenTmdl()} title="Load lineage from local PBIP/TMDL folder">
              <FileCode2 size={12} /> Open TMDL
            </button>
            <button className="btn" onClick={zoomOut} title="Zoom out (or scroll down)">
              <ZoomOut size={12} />
            </button>
            <button className="btn" onClick={zoomIn} title="Zoom in (or scroll up)">
              <ZoomIn size={12} />
            </button>
            <button className="btn" onClick={() => void copyMermaid()} disabled={!graph}>
              <Copy size={12} /> Copy Mermaid
            </button>
            <button className="btn" onClick={() => void loadGraph(focusMeasure)} disabled={loading}>
              <RefreshCw size={12} className={loading ? "spin" : ""} />
            </button>
            <button
              className="btn btn-ghost"
              onClick={toggleMaximize}
              style={{ padding: "0 6px" }}
              title={maximized ? "Restore window size" : "Maximize window"}
              aria-label={maximized ? "Restore window size" : "Maximize window"}
            >
              {maximized ? <Minimize2 size={14} /> : <Maximize size={14} />}
            </button>
            <button className="btn btn-ghost" onClick={onClose} style={{ padding: "0 6px" }} aria-label="Close">
              <X size={15} />
            </button>
          </div>
        </div>

        <div className="modal-body" style={{ flex: 1, overflow: "hidden", display: "flex", flexDirection: "column", gap: 10, padding: "12px 18px 16px" }}>
          {/* Legend + Blast Radius Strip */}
          {graph && (
            <div style={{ display: "flex", alignItems: "center", gap: 14, flexWrap: "wrap", fontSize: 12, color: "var(--text-secondary)" }}>
              <span>
                <strong style={{ color: "var(--accent-green)" }}>● Upstream Dependencies:</strong> {graph.upstream_count}
              </span>
              <span>
                <strong style={{ color: "var(--accent-red)" }}>● Downstream Blast Radius:</strong> {graph.downstream_count}
              </span>
              <span>
                <strong style={{ color: "var(--text-primary)" }}>Nodes:</strong> {graph.nodes.length} &middot;{" "}
                <strong style={{ color: "var(--text-primary)" }}>Edges:</strong> {graph.edges.length}
              </span>
              <span style={{ marginLeft: "auto", fontSize: 11.5 }}>
                Click any measure node to inspect DAX or refocus its blast radius
              </span>
            </div>
          )}

          {(layout.clientCapped || layout.backendCapped) && graph && (
            <div style={{ padding: "8px 12px", borderRadius: 8, background: "rgba(245, 158, 11, 0.10)", border: "1px solid var(--accent-warn)", color: "var(--accent-warn)", fontSize: 12 }}>
              Showing top {layout.shownMeasures} of {graph.total_measures} model measures (ranked by dependency connectivity) to keep the graph responsive. Pick a focus measure from the dropdown above to inspect its full upstream &amp; downstream blast radius.
            </div>
          )}

          {error && (
            <div style={{ padding: "10px 12px", borderRadius: 8, background: "rgba(248, 113, 113, 0.12)", border: "1px solid var(--accent-red)", color: "var(--accent-red)", fontSize: 12.5 }}>
              {error}
            </div>
          )}

          <div style={{ flex: 1, display: "grid", gridTemplateColumns: "1fr 310px", gap: 12, minHeight: 0 }}>
            {/* Interactive Graph Canvas */}
            <div style={{ position: "relative", minWidth: 0, minHeight: 0, display: "flex" }}>
            <div
              ref={canvasRef}
              onMouseDown={onCanvasMouseDown}
              style={{
                flex: 1,
                border: "1px solid var(--border)",
                borderRadius: 8,
                background: "var(--bg-surface)",
                overflow: "auto",
                position: "relative",
                userSelect: "none",
                WebkitUserSelect: "none",
                cursor: graph && layout.nodes.length > 0 ? (isPanning ? "grabbing" : "grab") : "default",
              }}
            >
              {loading ? (
                <div style={{ padding: 32, textAlign: "center", color: "var(--text-secondary)" }}>
                  Building measure dependency graph...
                </div>
              ) : !graph || layout.nodes.length === 0 ? (
                <div style={{ padding: 32, textAlign: "center", color: "var(--text-secondary)" }}>
                  {graph && graph.focus_measure && graph.total_measures > 0
                    ? `Measure [${graph.focus_measure}] was not found among the ${graph.total_measures} measures in this model.`
                    : "No measures found in this model."}
                </div>
              ) : (
                <svg
                  width={Math.round(layout.width * zoom)}
                  height={Math.round(layout.height * zoom)}
                  viewBox={`0 0 ${layout.width} ${layout.height}`}
                  onClick={() => {
                    if (consumeDidDrag()) return;
                    setSelectedNodeId(null);
                  }}
                >
                  <defs>
                    <marker id="arrow-m" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
                      <path d="M 0 1 L 10 5 L 0 9 z" fill="var(--accent-sql)" />
                    </marker>
                    <marker id="arrow-c" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="5" markerHeight="5" orient="auto-start-reverse">
                      <path d="M 0 1 L 10 5 L 0 9 z" fill="var(--text-muted)" />
                    </marker>
                  </defs>

                  {/* Edges */}
                  {[...graph.edges]
                    .map((e, idx) => ({ e, idx, lit: isEdgeLit(e.from_id, e.to_id) }))
                    .sort((a, b) => Number(a.lit) - Number(b.lit))
                    .map(({ e, idx, lit }) => {
                    const from = posById.get(e.from_id);
                    const to = posById.get(e.to_id);
                    if (!from || !to) return null;
                    const isCol = e.kind === "uses_column";
                    const x1 = from.x + from.w;
                    const y1 = from.y + from.h / 2;
                    const x2 = to.x;
                    const y2 = to.y + to.h / 2;
                    let d: string;
                    if (to.x > from.x) {
                      const midX = (x1 + x2) / 2;
                      d = `M ${x1} ${y1} C ${midX} ${y1}, ${midX} ${y2}, ${x2} ${y2}`;
                    } else {
                      // Same-column or backward cycle edge: arc cleanly around outside the boxes
                      const arcX = Math.max(from.x + from.w, to.x + to.w) + 34;
                      const topY = Math.min(from.y, to.y) - 18;
                      d = `M ${x1} ${y1} C ${arcX} ${topY}, ${to.x - 34} ${topY}, ${x2} ${y2}`;
                    }
                    const dim = spotlight.active && !lit;
                    return (
                      <path
                        key={idx}
                        d={d}
                        fill="none"
                        stroke={isCol ? "var(--text-muted)" : "var(--accent-sql)"}
                        strokeWidth={spotlight.active && lit ? 2.1 : isCol ? 1.3 : 1.8}
                        strokeDasharray={isCol ? "4 3" : undefined}
                        strokeOpacity={dim ? 0.05 : spotlight.active ? 0.95 : 0.75}
                        markerEnd={dim ? undefined : isCol ? "url(#arrow-c)" : "url(#arrow-m)"}
                      />
                    );
                  })}

                  {/* Nodes */}
                  {layout.nodes.map((pn) => {
                    const isSelected = pn.node.id === selectedNodeId;
                    const isTouched = !spotlight.active || spotlight.touched.has(pn.node.id);
                    const stroke = roleStroke(pn.node);
                    const displayLabel =
                      pn.node.label.length > 24
                        ? `${pn.node.label.slice(0, 23)}…`
                        : pn.node.label;
                    const subRaw = `${pn.node.table_name} · ${pn.node.role.toUpperCase()}`;
                    const displaySub = subRaw.length > 28 ? `${subRaw.slice(0, 27)}…` : subRaw;
                    return (
                      <g
                        key={pn.node.id}
                        style={{
                          cursor: "pointer",
                          opacity: isTouched ? 1 : 0.14,
                          transition: "opacity 140ms ease",
                        }}
                        onClick={(ev) => {
                          ev.stopPropagation();
                          if (consumeDidDrag()) return;
                          setSelectedNodeId((cur) => (cur === pn.node.id ? null : pn.node.id));
                        }}
                        onDoubleClick={(ev) => {
                          ev.stopPropagation();
                          if (pn.node.node_type === "measure") {
                            setFocusMeasure(pn.node.label);
                            void loadGraph(pn.node.label);
                          }
                        }}
                      >
                        <rect
                          x={pn.x}
                          y={pn.y}
                          width={pn.w}
                          height={pn.h}
                          rx={pn.node.node_type === "measure" ? 10 : 4}
                          fill="var(--bg-elevated)"
                          stroke={stroke}
                          strokeWidth={isSelected ? 2.6 : 1.5}
                        />
                        <text
                          x={pn.x + 12}
                          y={pn.y + 22}
                          fill="var(--text-primary)"
                          fontSize="12"
                          fontWeight="600"
                        >
                          {pn.node.node_type === "measure" ? `[${displayLabel}]` : displayLabel}
                        </text>
                        <text
                          x={pn.x + 12}
                          y={pn.y + 40}
                          fill="var(--text-secondary)"
                          fontSize="10.5"
                        >
                          {displaySub}
                        </text>
                      </g>
                    );
                  })}
                </svg>
              )}
            </div>
            {graph && layout.nodes.length > 0 && (
              <div
                style={{
                  position: "absolute",
                  left: 14,
                  bottom: 24,
                  zIndex: 6,
                  display: "flex",
                  alignItems: "center",
                  gap: 4,
                  padding: "4px 6px",
                  borderRadius: 8,
                  background: "var(--bg-elevated)",
                  border: "1px solid var(--border-strong)",
                  boxShadow: "0 4px 14px rgba(0, 0, 0, 0.18)",
                  fontSize: 11,
                }}
              >
                <button type="button" className="btn btn-ghost" style={{ height: 22, width: 22, padding: 0, justifyContent: "center" }} onClick={zoomOut} title="Zoom out">−</button>
                <button type="button" className="btn btn-ghost" style={{ height: 22, padding: "0 6px", fontSize: 11, fontFamily: "var(--font-mono)", minWidth: 44 }} onClick={resetZoom} title="Reset zoom to 100%">{Math.round(zoom * 100)}%</button>
                <button type="button" className="btn btn-ghost" style={{ height: 22, width: 22, padding: 0, justifyContent: "center" }} onClick={zoomIn} title="Zoom in">+</button>
                <span style={{ width: 1, height: 14, background: "var(--border)", margin: "0 2px" }} />
                <button type="button" className="btn btn-ghost" style={{ height: 22, padding: "0 6px", fontSize: 10.5 }} onClick={() => fitToView(1.15)} title="Fit full graph in view">Fit</button>
                <button type="button" className="btn btn-ghost" style={{ height: 22, padding: "0 6px", fontSize: 10.5 }} onClick={resetZoom} title="Snap to 100% readable size">1:1</button>
                <span style={{ color: "var(--text-muted)", fontSize: 10, padding: "0 4px", whiteSpace: "nowrap" }}>Drag to pan · Pinch or ⌘/Ctrl+Scroll to zoom</span>
              </div>
            )}
            </div>

            {/* Right Inspector Drawer */}
            <div
              style={{
                border: "1px solid var(--border)",
                borderRadius: 8,
                background: "var(--bg-elevated)",
                padding: 12,
                display: "flex",
                flexDirection: "column",
                gap: 10,
                minHeight: 0,
                overflow: "hidden",
              }}
            >
              {selectedNode ? (
                <>
                  <div>
                    <div style={{ fontSize: 10.5, fontWeight: 700, color: "var(--text-muted)", textTransform: "uppercase" }}>
                      {selectedNode.node_type} &middot; {selectedNode.role}
                    </div>
                    <div style={{ fontSize: 14, fontWeight: 700, color: "var(--text-primary)", marginTop: 2, wordBreak: "break-word" }}>
                      {selectedNode.label}
                    </div>
                    <div style={{ fontSize: 12, color: "var(--text-secondary)", marginTop: 2 }}>
                      Table: <strong>{selectedNode.table_name || "—"}</strong>
                    </div>
                    {selectedNode.format_string && (
                      <div style={{ fontSize: 11.5, color: "var(--text-secondary)", marginTop: 2 }}>
                        Format: <code>{selectedNode.format_string}</code>
                      </div>
                    )}
                  </div>

                  {codeBoxMode !== "expanded" && (
                    <>
                      <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 6 }}>
                        <div style={{ padding: 8, borderRadius: 6, background: "var(--bg-surface)", border: "1px solid var(--border)" }}>
                          <div style={{ fontSize: 10, color: "var(--text-muted)", fontWeight: 700 }}>USES</div>
                          <div style={{ fontSize: 16, fontWeight: 700, color: "var(--accent-green)" }}>{selectedNode.upstream_count}</div>
                        </div>
                        <div style={{ padding: 8, borderRadius: 6, background: "var(--bg-surface)", border: "1px solid var(--border)" }}>
                          <div style={{ fontSize: 10, color: "var(--text-muted)", fontWeight: 700 }}>USED BY</div>
                          <div style={{ fontSize: 16, fontWeight: 700, color: "var(--accent-red)" }}>{selectedNode.downstream_count}</div>
                        </div>
                      </div>

                      {selectedNode.description && (
                        <div
                          style={{
                            padding: "7px 10px",
                            borderRadius: 6,
                            background: "var(--bg-surface)",
                            border: "1px solid var(--border)",
                            display: "flex",
                            flexDirection: "column",
                            gap: descBoxMode === "minimized" ? 0 : 4,
                            flex: descBoxMode === "expanded" ? 1 : undefined,
                            minHeight: descBoxMode === "expanded" ? 0 : undefined,
                          }}
                        >
                          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                            <span style={{ fontSize: 10, fontWeight: 700, color: "var(--text-muted)", letterSpacing: "0.04em" }}>
                              DESCRIPTION
                            </span>
                            <div style={{ display: "flex", alignItems: "center", gap: 2 }}>
                              {descBoxMode !== "minimized" && (
                                <button
                                  type="button"
                                  className="btn btn-ghost"
                                  style={{ height: 18, fontSize: 10, padding: "0 5px" }}
                                  onClick={() => setDescBoxMode((m) => (m === "expanded" ? "normal" : "expanded"))}
                                >
                                  {descBoxMode === "expanded" ? "Compact" : "Expand"}
                                </button>
                              )}
                              <button
                                type="button"
                                className="btn btn-ghost"
                                style={{ height: 18, fontSize: 10, padding: "0 5px" }}
                                onClick={() => setDescBoxMode((m) => (m === "minimized" ? "normal" : "minimized"))}
                              >
                                {descBoxMode === "minimized" ? "Show" : "Minimize"}
                              </button>
                            </div>
                          </div>
                          {descBoxMode !== "minimized" && (
                            <div
                              style={{
                                fontSize: 11.5,
                                lineHeight: 1.45,
                                color: "var(--text-primary)",
                                whiteSpace: "pre-wrap",
                                wordBreak: "break-word",
                                maxHeight: descBoxMode === "expanded" ? "none" : 96,
                                flex: descBoxMode === "expanded" ? 1 : undefined,
                                overflowY: "auto",
                              }}
                            >
                              {selectedNode.description}
                            </div>
                          )}
                        </div>
                      )}
                    </>
                  )}

                  {selectedNode.node_type === "measure" && (
                    <>
                      <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                        {(() => {
                          const isAlreadyFocused = selectedNode.role === "focus";
                          return (
                            <button
                              className={isAlreadyFocused ? "btn" : "btn btn-primary"}
                              style={{
                                flex: 1,
                                opacity: isAlreadyFocused ? 0.6 : 1,
                                cursor: isAlreadyFocused ? "default" : "pointer",
                              }}
                              disabled={isAlreadyFocused || loading}
                              title={
                                isAlreadyFocused
                                  ? "Already focused on this measure's blast radius"
                                  : "Isolate this measure's upstream & downstream blast radius"
                              }
                              onClick={() => {
                                if (isAlreadyFocused) return;
                                setFocusMeasure(selectedNode.label);
                                void loadGraph(selectedNode.label);
                              }}
                            >
                              {isAlreadyFocused ? "Focused" : "Focus Blast Radius"}
                            </button>
                          );
                        })()}
                        {onOpenDax && selectedNode.expression && (
                          <button
                            className="btn"
                            onClick={() =>
                              onOpenDax(
                                `DEFINE\n    MEASURE '${selectedNode.table_name.replace(/'/g, "''")}'[${selectedNode.label.replace(/\]/g, "]]")}] =\n        ${selectedNode.expression}\n\nEVALUATE\n    ROW("${selectedNode.label.replace(/"/g, '""')}", [${selectedNode.label.replace(/\]/g, "]]")}])`,
                                `${selectedNode.label}.dax`
                              )
                            }
                          >
                            Open DAX
                          </button>
                        )}
                      </div>
                      <div
                        style={{
                          flex: codeBoxMode === "minimized" ? "0 0 auto" : 1,
                          minHeight: 0,
                          display: "flex",
                          flexDirection: "column",
                        }}
                      >
                        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", marginBottom: codeBoxMode === "minimized" ? 0 : 4 }}>
                          <span style={{ fontSize: 10.5, fontWeight: 700, color: "var(--text-muted)" }}>
                            DAX EXPRESSION
                          </span>
                          <div style={{ display: "flex", alignItems: "center", gap: 2 }}>
                            {codeBoxMode !== "minimized" && (
                              <button
                                type="button"
                                className="btn btn-ghost"
                                style={{ height: 20, fontSize: 10, padding: "0 5px" }}
                                onClick={() => setCodeBoxMode((m) => (m === "expanded" ? "normal" : "expanded"))}
                              >
                                {codeBoxMode === "expanded" ? "Compact" : "Expand"}
                              </button>
                            )}
                            <button
                              type="button"
                              className="btn btn-ghost"
                              style={{ height: 20, fontSize: 10, padding: "0 5px" }}
                              onClick={() => setCodeBoxMode((m) => (m === "minimized" ? "normal" : "minimized"))}
                            >
                              {codeBoxMode === "minimized" ? "Show" : "Minimize"}
                            </button>
                            {selectedNode.expression && (
                              <button
                                type="button"
                                className="btn btn-ghost"
                                style={{ height: 20, fontSize: 10, padding: "0 5px" }}
                                onClick={async () => {
                                  try {
                                    await navigator.clipboard.writeText(selectedNode.expression);
                                    onToast(`Copied [${selectedNode.label}] DAX expression.`);
                                  } catch (e) {
                                    onToast(`Copy failed: ${String(e)}`);
                                  }
                                }}
                                title="Copy DAX expression"
                              >
                                <Copy size={10} /> Copy
                              </button>
                            )}
                          </div>
                        </div>
                        {codeBoxMode !== "minimized" && (
                          <pre
                            style={{
                              margin: 0,
                              padding: 9,
                              borderRadius: 6,
                              border: "1px solid var(--border)",
                              background: "var(--bg-surface)",
                              fontFamily: "var(--font-mono)",
                              fontSize: 11.5,
                              whiteSpace: "pre-wrap",
                              overflowWrap: "anywhere",
                              overflowY: "auto",
                              overflowX: "auto",
                              flex: 1,
                              minHeight: 0,
                              color: "var(--text-primary)",
                            }}
                          >
                            {selectedNode.expression || "(No expression)"}
                          </pre>
                        )}
                      </div>
                    </>
                  )}
                </>
              ) : (
                <div style={{ color: "var(--text-secondary)", fontSize: 12 }}>
                  Select a node in the graph to inspect its dependencies and DAX expression.
                </div>
              )}
            </div>
          </div>
        </div>
        {!maximized && (
          <>
            <div
              onMouseDown={startResize("e")}
              title="Drag to resize width"
              style={{ position: "absolute", top: 10, right: 0, bottom: 16, width: 6, cursor: "ew-resize" }}
            />
            <div
              onMouseDown={startResize("s")}
              title="Drag to resize height"
              style={{ position: "absolute", left: 10, right: 16, bottom: 0, height: 6, cursor: "ns-resize" }}
            />
            <div
              onMouseDown={startResize("se")}
              title="Drag to resize window"
              style={{
                position: "absolute",
                right: 2,
                bottom: 2,
                width: 16,
                height: 16,
                cursor: "nwse-resize",
                display: "flex",
                alignItems: "flex-end",
                justifyContent: "flex-end",
                padding: 2,
                opacity: 0.55,
              }}
            >
              <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
                <path d="M9 1 L1 9 M9 5 L5 9" stroke="var(--text-muted)" strokeWidth="1.4" strokeLinecap="round" />
              </svg>
            </div>
          </>
        )}
      </div>
    </div>
  );
};
