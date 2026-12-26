import { shortcut } from "../utils/shortcuts";
import React, { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  Network,
  Copy,
  RefreshCw,
  KeyRound,
  Eye,
  Table2,
  X,
  Crosshair,
  ZoomIn,
  ZoomOut,
  Code2,
  Maximize2,
  Maximize,
  Minimize2,
} from "lucide-react";
import { ConnectionProfile, ErEdge, ErGraph, ErNode, ObjectItem } from "../types";
import { useAnalysisView } from "../hooks/useAnalysisView";
import { useCanvasPanZoom, useCanvasViewport } from "../hooks/useCanvasPanZoom";

interface Props {
  tabId: string;
  profile: ConnectionProfile;
  database: string;
  initialFocus?: string;
  onFabricTrace?: (profile: ConnectionProfile, database: string, focus: string) => void;
  onOpenSql?: (sql: string, title: string) => void;
  onToast: (msg: string) => void;
  onClose: () => void;
}

type NodeRole = "focus" | "upstream" | "downstream" | "both" | "fk" | "model";

interface PositionedErNode {
  node: ErNode;
  role: NodeRole;
  x: number;
  y: number;
  w: number;
  h: number;
}

function truncateLabel(s: string, max = 26): string {
  return s.length > max ? `${s.slice(0, max - 1)}…` : s;
}

export const DiagramModal: React.FC<Props> = ({
  tabId,
  profile,
  database,
  initialFocus,
  onFabricTrace,
  onOpenSql,
  onToast,
  onClose,
}) => {
  const [expandedCards, setExpandedCards] = useState<Set<string>>(new Set());
  const [graph, setGraph] = useState<ErGraph | null>(null);
  const [allObjects, setAllObjects] = useState<ObjectItem[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [mode, setMode] = useState<"graph" | "cards" | "mermaid_lineage" | "mermaid_er">("graph");
  const [edgeFilter, setEdgeFilter] = useState<"all" | "lineage" | "fk">("all");
  const [maxObjs, setMaxObjs] = useState(profile.engine === "fabric" ? 0 : 30);
  const [focusObject, setFocusObject] = useState<string>(initialFocus || "");
  const [schemaFilter, setSchemaFilter] = useState<string>("");
  const [focusSearch, setFocusSearch] = useState<string>(initialFocus || "");
  const [selectedNodeId, setSelectedNodeId] = useState<string | null>(null);
  const [ddlByNode, setDdlByNode] = useState<Record<string, string>>({});
  const [loadingDdlId, setLoadingDdlId] = useState<string | null>(null);

  const canvasRef = useRef<HTMLDivElement | null>(null);
  const mountedRef = useRef(true);
  const reqSeqRef = useRef(0);
  const { surfaceProps, maximized, toggleMaximize, onHeaderMouseDown } = useAnalysisView();

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const load = async (cap = maxObjs, focus = focusObject, schema = schemaFilter) => {
    const seq = ++reqSeqRef.current;
    setLoading(true);
    setError(null);
    try {
      const g = await invoke<ErGraph>("build_er_lineage", {
        profile,
        database,
        maxObjects: cap,
        focusObject: focus.trim() ? focus.trim() : null,
        schemaFilter: !focus.trim() && schema.trim() ? schema.trim() : null,
      });
      if (!mountedRef.current || seq !== reqSeqRef.current) return;
      setGraph(g);
      const fl = focus.trim().toLowerCase();
      const matchedFocus = fl
        ? g.nodes.find((n) => n.id.toLowerCase() === fl || n.name.toLowerCase() === fl)
        : null;
      setSelectedNodeId(matchedFocus?.id ?? null);
      setExpandedCards(new Set());
    } catch (e) {
      if (!mountedRef.current || seq !== reqSeqRef.current) return;
      setError(String(e));
    } finally {
      if (mountedRef.current && seq === reqSeqRef.current) setLoading(false);
    }
  };

  useEffect(() => {
    let active = true;
    const initFocus = initialFocus || "";
    setFocusObject(initFocus);
    setFocusSearch(initFocus);
    setDdlByNode({});
    void load(maxObjs, initFocus, schemaFilter);

    invoke<ObjectItem[]>("list_objects", { profile, database })
      .then((objs) => {
        if (!active || !mountedRef.current) return;
        setAllObjects(objs.filter((o) => o.kind === "TABLE" || o.kind === "VIEW"));
      })
      .catch(() => {
        if (active && mountedRef.current) setAllObjects([]);
      });
    return () => {
      active = false;
    };
  }, [profile.id, database, initialFocus]);

  const schemas = useMemo(() => {
    const s = new Set<string>();
    for (const o of allObjects) {
      if (o.schema) s.add(o.schema);
    }
    return Array.from(s).sort((a, b) => a.localeCompare(b));
  }, [allObjects]);

  const objectIds = useMemo(() => {
    return allObjects
      .map((o) => (o.schema ? `${o.schema}.${o.name}` : o.name))
      .sort((a, b) => a.localeCompare(b));
  }, [allObjects]);

  const applyFocus = (nextFocus: string) => {
    const trimmed = nextFocus.trim();
    setFocusObject(trimmed);
    setFocusSearch(trimmed);
    void load(maxObjs, trimmed, schemaFilter);
  };

  const focusLow = focusObject.trim().toLowerCase();

  // Filter edges according to user toggle (All / Lineage / FK)
  const visibleEdges = useMemo<ErEdge[]>(() => {
    if (!graph) return [];
    if (edgeFilter === "all") return graph.edges;
    return graph.edges.filter((e) => e.kind === edgeFilter);
  }, [graph, edgeFilter]);

  // Compute per-node upstream/downstream counts and roles + topological SVG layout
  const graphStats = useMemo(() => {
    const empty = {
      nodes: [] as PositionedErNode[],
      width: 780,
      height: 400,
      upstreamTotal: 0,
      downstreamTotal: 0,
      fkTotal: 0,
      lineageTotal: 0,
      usesById: new Map<string, string[]>(),
      usedById: new Map<string, string[]>(),
      fkLinksById: new Map<string, ErEdge[]>(),
      roleById: new Map<string, NodeRole>(),
    };
    if (!graph || graph.nodes.length === 0) return empty;

    const nodeIds = new Set(graph.nodes.map((n) => n.id));
    const usesById = new Map<string, string[]>();
    const usedById = new Map<string, string[]>();
    const fkLinksById = new Map<string, ErEdge[]>();

    let lineageTotal = 0;
    let fkTotal = 0;
    for (const e of graph.edges) {
      if (!nodeIds.has(e.from_id) || !nodeIds.has(e.to_id) || e.from_id === e.to_id) continue;
      if (e.kind === "lineage") {
        lineageTotal++;
        // lineage: from_id (source) -> to_id (view that reads it)
        const uses = usesById.get(e.to_id) ?? [];
        if (!uses.includes(e.from_id)) uses.push(e.from_id);
        usesById.set(e.to_id, uses);

        const usedBy = usedById.get(e.from_id) ?? [];
        if (!usedBy.includes(e.to_id)) usedBy.push(e.to_id);
        usedById.set(e.from_id, usedBy);
      } else {
        fkTotal++;
        const a = fkLinksById.get(e.from_id) ?? [];
        a.push(e);
        fkLinksById.set(e.from_id, a);
        const b = fkLinksById.get(e.to_id) ?? [];
        b.push(e);
        fkLinksById.set(e.to_id, b);
      }
    }

    const focusNode = focusLow
      ? graph.nodes.find((n) => n.id.toLowerCase() === focusLow || n.name.toLowerCase() === focusLow) ?? null
      : null;

    const roleById = new Map<string, NodeRole>();
    const colById = new Map<string, number>();
    let upstreamTotal = 0;
    let downstreamTotal = 0;

    if (focusNode) {
      // Multi-hop BFS upstream (sources feeding focus) and downstream (views reading focus)
      // Visit each ID once. Even cyclic view definitions terminate without a
      // fixed hop count or exponential revisiting of shared dependencies.
      const distances = (root: string, links: Map<string, string[]>) => {
        const result = new Map<string, number>();
        const queue = [root];
        for (let i = 0; i < queue.length; i++) {
          const id = queue[i];
          const depth = (result.get(id) ?? 0) + 1;
          for (const next of links.get(id) ?? []) {
            if (next === root || result.has(next)) continue;
            result.set(next, depth);
            queue.push(next);
          }
        }
        return result;
      };
      const upDepth = distances(focusNode.id, usesById);
      const downDepth = distances(focusNode.id, usedById);

      for (const n of graph.nodes) {
        if (n.id === focusNode.id) {
          roleById.set(n.id, "focus");
          colById.set(n.id, 0);
        } else if (upDepth.has(n.id) && downDepth.has(n.id)) {
          roleById.set(n.id, "both");
          colById.set(n.id, -upDepth.get(n.id)!);
          upstreamTotal++;
          downstreamTotal++;
        } else if (upDepth.has(n.id)) {
          roleById.set(n.id, "upstream");
          colById.set(n.id, -upDepth.get(n.id)!);
          upstreamTotal++;
        } else if (downDepth.has(n.id)) {
          roleById.set(n.id, "downstream");
          colById.set(n.id, downDepth.get(n.id)!);
          downstreamTotal++;
        } else {
          // Connected via FK (e.g. dimension table referenced by focus or fact referencing focus)
          roleById.set(n.id, "fk");
          const outgoingFkFromFocus = graph.edges.some(
            (e) => e.kind === "fk" && e.from_id === focusNode.id && e.to_id === n.id
          );
          colById.set(n.id, outgoingFkFromFocus ? -1 : 1);
        }
      }
    } else {
      // Full-schema mode: longest-path topological rank across lineage edges (and FK target <- fact)
      const preds = new Map<string, string[]>();
      for (const n of graph.nodes) {
        colById.set(n.id, 0);
        roleById.set(n.id, "model");
      }
      for (const e of visibleEdges) {
        if (!nodeIds.has(e.from_id) || !nodeIds.has(e.to_id) || e.from_id === e.to_id) continue;
        // For lineage: source (from_id) -> view (to_id)
        // For FK: dimension (to_id) -> fact (from_id) so dimensions sit to the left of facts
        const leftId = e.kind === "lineage" ? e.from_id : e.to_id;
        const rightId = e.kind === "lineage" ? e.to_id : e.from_id;
        const arr = preds.get(rightId) ?? [];
        if (!arr.includes(leftId)) arr.push(leftId);
        preds.set(rightId, arr);
      }
      // Topological ranking. A cyclic component keeps its incoming rank
      // instead of causing an unbounded sequence of layout passes.
      const successors = new Map<string, string[]>();
      const remaining = new Map<string, number>();
      for (const [child, parents] of preds) {
        remaining.set(child, parents.length);
        for (const parent of parents) {
          const children = successors.get(parent) ?? [];
          children.push(child);
          successors.set(parent, children);
        }
      }
      const queue = graph.nodes.filter((n) => !remaining.has(n.id)).map((n) => n.id);
      for (let i = 0; i < queue.length; i++) {
        const parent = queue[i];
        for (const child of successors.get(parent) ?? []) {
          colById.set(child, Math.max(colById.get(child) ?? 0, (colById.get(parent) ?? 0) + 1));
          const pending = (remaining.get(child) ?? 1) - 1;
          remaining.set(child, pending);
          if (pending === 0) queue.push(child);
        }
      }
    }

    // Group nodes into ordered columns; sort connected nodes to the top of each column
    const buckets = new Map<number, ErNode[]>();
    for (const n of graph.nodes) {
      const col = colById.get(n.id) ?? 0;
      const list = buckets.get(col) ?? [];
      list.push(n);
      buckets.set(col, list);
    }

    const degreeOf = (id: string) =>
      (usesById.get(id)?.length ?? 0) +
      (usedById.get(id)?.length ?? 0) +
      (fkLinksById.get(id)?.length ?? 0);

    for (const list of buckets.values()) {
      list.sort((a, b) => {
        const ra = roleById.get(a.id) === "focus" ? -1 : 0;
        const rb = roleById.get(b.id) === "focus" ? -1 : 0;
        if (ra !== rb) return ra - rb;
        const dd = degreeOf(b.id) - degreeOf(a.id);
        if (dd !== 0) return dd;
        return a.id.localeCompare(b.id);
      });
    }

    const sortedCols = Array.from(buckets.keys()).sort((a, b) => a - b);
    const nodeW = 204;
    const nodeH = 54;
    const colGap = 252;
    const rowGap = 72;
    const padX = 28;
    const padY = 36;

    const positioned: PositionedErNode[] = [];
    let maxRows = 1;

    sortedCols.forEach((colKey, colIdx) => {
      const list = buckets.get(colKey) ?? [];
      maxRows = Math.max(maxRows, list.length);
      list.forEach((node, rowIdx) => {
        positioned.push({
          node,
          role: roleById.get(node.id) ?? "model",
          x: padX + colIdx * colGap,
          y: padY + rowIdx * rowGap,
          w: nodeW,
          h: nodeH,
        });
      });
    });

    const width = Math.max(760, padX * 2 + Math.max(0, sortedCols.length - 1) * colGap + nodeW);
    const height = Math.max(400, padY * 2 + Math.max(0, maxRows - 1) * rowGap + nodeH);

    return {
      nodes: positioned,
      width,
      height,
      upstreamTotal,
      downstreamTotal,
      fkTotal,
      lineageTotal,
      usesById,
      usedById,
      fkLinksById,
      roleById,
    };
  }, [graph, visibleEdges, focusLow]);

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
    contentWidth: graphStats.width,
    contentHeight: graphStats.height,
    enabled: Boolean(mode === "graph" && graph && graphStats.nodes.length > 0),
  });

  // Auto-fit wide multi-hop graphs to canvas on load while keeping text readable
  useEffect(() => {
    if (!graph || graphStats.nodes.length === 0) return;
    const availW = Math.max(540, (canvasRef.current?.clientWidth ?? 860) - 24);
    const fit = Math.min(1.05, Math.max(0.72, Number((availW / graphStats.width).toFixed(2))));
    setZoom(fit);
  }, [graph, graphStats.width, graphStats.nodes.length, setZoom]);

  const prevMaxRef = useRef(maximized);
  useEffect(() => {
    if (prevMaxRef.current === maximized) return;
    prevMaxRef.current = maximized;
    if (mode !== "graph" || !graph || graphStats.nodes.length === 0) return;
    requestAnimationFrame(() => {
      const availW = Math.max(540, (canvasRef.current?.clientWidth ?? 860) - 24);
      const fitW = availW / graphStats.width;
      const target = maximized
        ? Math.min(1.15, Math.max(0.85, fitW))
        : Math.min(1.05, Math.max(0.72, fitW));
      setZoom(Number(target.toFixed(2)));
    });
  }, [maximized, mode, graph, graphStats.width, graphStats.nodes.length, setZoom]);

  const posById = useMemo(() => {
    const m = new Map<string, PositionedErNode>();
    for (const pn of graphStats.nodes) m.set(pn.node.id, pn);
    return m;
  }, [graphStats.nodes]);

  const viewport = useCanvasViewport(canvasRef, zoom, mode === "graph" && !!graph && !loading);
  const clipped = useMemo(() => {
    const pad = 280;
    const intersects = (left: number, top: number, right: number, bottom: number) =>
      right >= viewport.left - pad && left <= viewport.left + viewport.width + pad &&
      bottom >= viewport.top - pad && top <= viewport.top + viewport.height + pad;
    const nodes = graphStats.nodes.filter((n) => intersects(n.x, n.y, n.x + n.w, n.y + n.h));
    const edges = visibleEdges.filter((e) => {
      const a = posById.get(e.from_id);
      const b = posById.get(e.to_id);
      return a && b && intersects(Math.min(a.x, b.x), Math.min(a.y, b.y),
        Math.max(a.x + a.w, b.x + b.w) + 36, Math.max(a.y + a.h, b.y + b.h));
    });
    return { nodes, edges };
  }, [viewport, graphStats.nodes, visibleEdges, posById]);

  const jumpTo = (id: string) => {
    setSelectedNodeId(id);
    const el = canvasRef.current;
    const n = posById.get(id);
    if (el && n) el.scrollTo({
      left: (n.x + n.w / 2) * zoom - el.clientWidth / 2,
      top: (n.y + n.h / 2) * zoom - el.clientHeight / 2,
    });
  };

  const selectedNode = useMemo(
    () => graph?.nodes.find((n) => n.id === selectedNodeId) ?? null,
    [graph, selectedNodeId]
  );

  // Instant transitive spotlight BFS: unrelated tables/views & edges fall away when clicking a node
  const spotlight = useMemo(() => {
    const empty = { active: false, upstream: new Set<string>(), downstream: new Set<string>(), fkNeighbors: new Set<string>(), touched: new Set<string>() };
    if (!graph || !selectedNodeId) return empty;
    if (!graph.nodes.some((n) => n.id === selectedNodeId)) return empty;
    const inAdj = new Map<string, string[]>();
    const outAdj = new Map<string, string[]>();
    const fkNeighbors = new Set<string>();
    for (const e of visibleEdges) {
      if (e.kind === "fk") {
        if (e.from_id === selectedNodeId) fkNeighbors.add(e.to_id);
        if (e.to_id === selectedNodeId) fkNeighbors.add(e.from_id);
        continue;
      }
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
    return {
      active: true,
      upstream,
      downstream,
      fkNeighbors,
      touched: new Set<string>([selectedNodeId, ...upstream, ...downstream, ...fkNeighbors]),
    };
  }, [graph, visibleEdges, selectedNodeId]);

  const isSqlEdgeLit = (fromId: string, toId: string, kind: string): boolean => {
    if (!spotlight.active || !selectedNodeId) return true;
    if (kind === "fk") return fromId === selectedNodeId || toId === selectedNodeId;
    const inUp = (fromId === selectedNodeId || spotlight.upstream.has(fromId)) && (toId === selectedNodeId || spotlight.upstream.has(toId));
    const inDown = (fromId === selectedNodeId || spotlight.downstream.has(fromId)) && (toId === selectedNodeId || spotlight.downstream.has(toId));
    return inUp || inDown;
  };

  // Lazily fetch View/Table DDL when selected in the right inspector
  useEffect(() => {
    if (!selectedNode || selectedNode.kind !== "VIEW") return;
    if (ddlByNode[selectedNode.id] !== undefined) return;
    let active = true;
    setLoadingDdlId(selectedNode.id);
    invoke<string>("script_object", {
      profile,
      database,
      schema: selectedNode.schema,
      name: selectedNode.name,
      kind: selectedNode.kind,
    })
      .then((ddl) => {
        if (!active || !mountedRef.current) return;
        setDdlByNode((prev) => ({ ...prev, [selectedNode.id]: ddl }));
      })
      .catch(() => {
        if (!active || !mountedRef.current) return;
        setDdlByNode((prev) => ({ ...prev, [selectedNode.id]: "" }));
      })
      .finally(() => {
        if (active && mountedRef.current) {
          setLoadingDdlId((cur) => (cur === selectedNode.id ? null : cur));
        }
      });
    return () => {
      active = false;
    };
  }, [selectedNode?.id, selectedNode?.kind, profile.id, database]);

  const handleOpenSql = async (node: ErNode) => {
    if (!onOpenSql) return;
    try {
      let sql = ddlByNode[node.id];
      if (!sql) {
        sql = await invoke<string>("script_object", {
          profile,
          database,
          schema: node.schema,
          name: node.name,
          kind: node.kind,
        });
        if (mountedRef.current) {
          setDdlByNode((prev) => ({ ...prev, [node.id]: sql }));
        }
      }
      onOpenSql(sql, `${node.name}.sql`);
    } catch (e) {
      onToast(`Script failed: ${String(e)}`);
    }
  };

  const nodeStroke = (pn: PositionedErNode) => {
    if (pn.role === "focus") return "var(--accent-sql)";
    if (pn.role === "downstream") return "var(--accent-red)";
    if (pn.role === "both") return "var(--accent-warn)";
    if (pn.role === "upstream") return "var(--accent-green)";
    if (pn.role === "fk") return "var(--accent-warn)";
    return pn.node.kind === "VIEW" ? "var(--accent-green)" : "var(--accent-sql)";
  };

  const selectedUses = selectedNode ? graphStats.usesById.get(selectedNode.id) ?? [] : [];
  const selectedUsedBy = selectedNode ? graphStats.usedById.get(selectedNode.id) ?? [] : [];
  const selectedFks = selectedNode ? graphStats.fkLinksById.get(selectedNode.id) ?? [] : [];
  const selectedRole = selectedNode ? graphStats.roleById.get(selectedNode.id) ?? "model" : "model";

  return (
      <div {...surfaceProps}>
        {/* Header */}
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
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 8, minWidth: 0 }}>
            <Network size={16} style={{ color: "var(--accent-sql)", flexShrink: 0 }} />
            <span style={{ fontWeight: 700, fontSize: 13.5 }}>
              SQL ER Diagram &amp; View Lineage
            </span>
            <span className="badge">
              {profile.name}
              {database ? ` · ${database}` : ""}
            </span>
          </div>

          <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
            {onFabricTrace && (profile.engine === "fabric" || profile.engine === "power_bi") && (
              <button className="btn" title="Trace Copy Jobs, pipelines and notebooks for this model or table"
                onClick={() => onFabricTrace(profile, database, selectedNode?.id || focusObject)}>
                <Network size={12} /> Fabric Lineage
              </button>
            )}
            <button
              className="btn"
              onClick={zoomOut}
              title="Zoom out" aria-label="Zoom out"
              disabled={mode !== "graph"}
            >
              <ZoomOut size={12} />
            </button>
            <button
              className="btn"
              onClick={zoomIn}
              title="Zoom in" aria-label="Zoom in"
              disabled={mode !== "graph"}
            >
              <ZoomIn size={12} />
            </button>
            <button
              className="btn"
              onClick={() => fitToView(1.15)}
              title="Fit graph to view"
              disabled={mode !== "graph"}
            >
              <Maximize2 size={12} />
            </button>
            {graph && (
              <button
                className="btn"
                onClick={async () => {
                  const txt = mode === "mermaid_er" ? graph.mermaid_er : graph.mermaid_lineage;
                  try {
                    await navigator.clipboard.writeText(txt);
                    onToast(
                      mode === "mermaid_er"
                        ? "Copied Mermaid ER diagram to clipboard."
                        : "Copied Mermaid View Lineage diagram to clipboard."
                    );
                  } catch (e) {
                    onToast(`Copy failed: ${String(e)}`);
                  }
                }}
              >
                <Copy size={12} /> Copy Mermaid
              </button>
            )}
            <button
              className="btn"
              onClick={() => void load(maxObjs, focusObject, schemaFilter)}
              disabled={loading}
              title="Refresh lineage"
            >
              <RefreshCw size={12} className={loading ? "spin" : ""} />
            </button>
            <button
              className="btn btn-ghost"
              style={{ padding: "0 6px" }}
              onClick={toggleMaximize}
              title={maximized ? "Restore window size" : "Maximize window"}
              aria-label={maximized ? "Restore window size" : "Maximize window"}
            >
              {maximized ? <Minimize2 size={14} /> : <Maximize size={14} />}
            </button>
            <button
              className="btn btn-ghost"
              style={{ padding: "0 6px" }}
              onClick={onClose}
              aria-label="Close"
            >
              <X size={15} />
            </button>
          </div>
        </div>

        {/* Body */}
        <div
          className="modal-body"
          style={{
            flex: 1,
            overflow: "hidden",
            display: "flex",
            flexDirection: "column",
            gap: 10,
            padding: "12px 18px 16px",
          }}
        >
          {/* Scope & Focus Controls */}
          <div
            style={{
              display: "flex",
              alignItems: "center",
              gap: 8,
              flexWrap: "wrap",
              padding: "7px 10px",
              background: "var(--bg-elevated)",
              border: "1px solid var(--border)",
              borderRadius: 8,
            }}
          >
            <div style={{ display: "flex", alignItems: "center", gap: 6, flex: "1 1 240px", minWidth: 0 }}>
              <Crosshair size={13} color="var(--accent-sql)" style={{ flexShrink: 0 }} />
              <input
                list={`er-focus-objects-${tabId}`}
                className="text-input"
                style={{ flex: 1, minWidth: 0, height: 28, fontSize: 12 }}
                placeholder="Focus any table or view (e.g. dbo.vw_sales)..."
                value={focusSearch}
                onChange={(e) => setFocusSearch(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") applyFocus(focusSearch);
                }}
              />
              <datalist id={`er-focus-objects-${tabId}`}>
                {objectIds.map((id) => (
                  <option key={id} value={id} />
                ))}
              </datalist>
              <button
                className="btn btn-primary"
                style={{ height: 28, fontSize: 11.5, padding: "0 10px" }}
                onClick={() => applyFocus(focusSearch)}
                disabled={loading}
              >
                Focus
              </button>
              {focusObject && (
                <button
                  className="btn"
                  style={{ height: 28, fontSize: 11.5, padding: "0 8px" }}
                  onClick={() => applyFocus("")}
                  disabled={loading}
                  title="Show full schema instead of focused object"
                >
                  Clear
                </button>
              )}
            </div>

            {!focusObject && schemas.length > 1 && (
              <select
                className="select-input"
                style={{ width: 145, height: 28, fontSize: 12 }}
                value={schemaFilter}
                onChange={(e) => {
                  const sf = e.target.value;
                  setSchemaFilter(sf);
                  void load(maxObjs, "", sf);
                }}
              >
                <option value="">All Schemas ({schemas.length})</option>
                {schemas.map((s) => (
                  <option key={s} value={s}>
                    Schema: {s}
                  </option>
                ))}
              </select>
            )}

            <select
              className="select-input"
              style={{ width: 125, height: 28, fontSize: 12 }}
              value={edgeFilter}
              onChange={(e) => setEdgeFilter(e.target.value as "all" | "lineage" | "fk")}
              title="Filter drawn edge types"
            >
              <option value="all">All Links ({graph?.edges.length ?? 0})</option>
              <option value="lineage">Lineage ({graphStats.lineageTotal})</option>
              <option value="fk">Inferred FK Only ({graphStats.fkTotal})</option>
            </select>

            <select
              className="select-input"
              style={{ width: 120, height: 28, fontSize: 12 }}
              value={maxObjs}
              onChange={(e) => {
                const v = Number(e.target.value);
                setMaxObjs(v);
                void load(v, focusObject, schemaFilter);
              }}
            >
              <option value={30}>Top 30 objs</option>
              <option value={50}>Top 50 objs</option>
              <option value={100}>Top 100 objs</option>
              <option value={0}>All objects</option>
            </select>
          </div>

          {/* Mode Tabs + Legend Strip */}
          <div
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 10,
              flexWrap: "wrap",
            }}
          >
            <div className="settings-tabs" style={{ marginBottom: 0 }}>
              <button
                className={`output-tab ${mode === "graph" ? "active" : ""}`}
                onClick={() => setMode("graph")}
              >
                Interactive Graph ({graph?.nodes.length ?? 0})
              </button>
              <button
                className={`output-tab ${mode === "cards" ? "active" : ""}`}
                onClick={() => setMode("cards")}
              >
                Schema Cards
              </button>
              <button
                className={`output-tab ${mode === "mermaid_lineage" ? "active" : ""}`}
                onClick={() => setMode("mermaid_lineage")}
              >
                Mermaid Lineage
              </button>
              <button
                className={`output-tab ${mode === "mermaid_er" ? "active" : ""}`}
                onClick={() => setMode("mermaid_er")}
              >
                Mermaid ER
              </button>
            </div>

            {graph && (
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  gap: 12,
                  flexWrap: "wrap",
                  fontSize: 11.5,
                  color: "var(--text-secondary)",
                }}
              >
                {focusObject ? (
                  <>
                    <span>
                      <strong style={{ color: "var(--accent-green)" }}>● Upstream:</strong>{" "}
                      {graphStats.upstreamTotal}
                    </span>
                    <span>
                      <strong style={{ color: "var(--accent-red)" }}>● Downstream:</strong>{" "}
                      {graphStats.downstreamTotal}
                    </span>
                  </>
                ) : (
                  <>
                    <span>
                      <strong style={{ color: "var(--accent-sql)" }}>● Table</strong>
                    </span>
                    <span>
                      <strong style={{ color: "var(--accent-green)" }}>● View</strong>
                    </span>
                  </>
                )}
                <span>
                  <strong style={{ color: "var(--accent-sql)" }}>──►</strong> View Lineage ({graphStats.lineageTotal})
                </span>
                <span>
                  <strong style={{ color: "var(--accent-warn)" }}>- -►</strong> Inferred FK ({graphStats.fkTotal})
                </span>
              </div>
            )}
          </div>

          {!loading && !error && graph?.warnings?.length ? (
            <div role="status" style={{ fontSize: 12, color: "var(--text-secondary)", borderLeft: "3px solid var(--accent-warn)", paddingLeft: 8 }}>
              {graph.warnings.join(" · ")}
            </div>
          ) : null}
          {error && (
            <div
              style={{
                padding: "10px 12px",
                borderRadius: 8,
                background: "rgba(248, 113, 113, 0.12)",
                border: "1px solid var(--accent-red)",
                color: "var(--accent-red)",
                fontSize: 12.5,
              }}
            >
              {error}
            </div>
          )}

          {/* Mode 1: Interactive SVG Graph + Right Inspector */}
          {mode === "graph" && (
            <div
              style={{
                flex: 1,
                display: "grid",
                gridTemplateColumns: "1fr 320px",
                gap: 12,
                minHeight: 0,
              }}
            >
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
                  cursor: graph && graphStats.nodes.length > 0 ? (isPanning ? "grabbing" : "grab") : "default",
                }}
              >
                {loading ? (
                  <div
                    style={{
                      padding: 36,
                      textAlign: "center",
                      color: "var(--text-secondary)",
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "center",
                      gap: 8,
                    }}
                  >
                    <RefreshCw size={14} className="spin" />
                    <span>
                      {focusObject
                        ? `Tracing upstream sources, FK relationships & downstream views for ${focusObject}...`
                        : "Inspecting tables, columns & view definitions..."}
                    </span>
                  </div>
                ) : !graph || graphStats.nodes.length === 0 ? (
                  <div style={{ padding: 36, textAlign: "center", color: "var(--text-secondary)" }}>
                    {focusObject
                      ? `No matching object or lineage found for '${focusObject}'.`
                      : "No tables or views found in this database."}
                  </div>
                ) : (
                  <svg
                    width={Math.round(graphStats.width * zoom)}
                    height={Math.round(graphStats.height * zoom)}
                    viewBox={`0 0 ${graphStats.width} ${graphStats.height}`}
                    onClick={() => {
                      if (consumeDidDrag()) return;
                      setSelectedNodeId(null);
                    }}
                  >
                    <defs>
                      <marker
                        id={`sql-arrow-lin-${tabId}`}
                        viewBox="0 0 10 10"
                        refX="9"
                        refY="5"
                        markerWidth="6"
                        markerHeight="6"
                        orient="auto-start-reverse"
                      >
                        <path d="M 0 1 L 10 5 L 0 9 z" fill="var(--accent-sql)" />
                      </marker>
                      <marker
                        id={`sql-arrow-fk-${tabId}`}
                        viewBox="0 0 10 10"
                        refX="9"
                        refY="5"
                        markerWidth="5"
                        markerHeight="5"
                        orient="auto-start-reverse"
                      >
                        <path d="M 0 1 L 10 5 L 0 9 z" fill="var(--accent-warn)" />
                      </marker>
                    </defs>

                    {/* Edges */}
                    {clipped.edges
                      .map((e, idx) => ({ e, idx, lit: isSqlEdgeLit(e.from_id, e.to_id, e.kind) }))
                      .sort((a, b) => Number(a.lit) - Number(b.lit))
                      .map(({ e, idx, lit }) => {
                      const a = posById.get(e.from_id);
                      const b = posById.get(e.to_id);
                      if (!a || !b) return null;

                      const isLin = e.kind === "lineage";
                      // Connect cleanly from right edge to left edge when flowing left->right,
                      // or gracefully curve when same-column / right->left
                      let x1: number, y1: number, x2: number, y2: number, dPath: string;
                      if (a.x < b.x) {
                        x1 = a.x + a.w;
                        y1 = a.y + a.h / 2;
                        x2 = b.x;
                        y2 = b.y + b.h / 2;
                        const mx = (x1 + x2) / 2;
                        dPath = `M ${x1} ${y1} C ${mx} ${y1}, ${mx} ${y2}, ${x2} ${y2}`;
                      } else if (a.x > b.x) {
                        x1 = a.x;
                        y1 = a.y + a.h / 2;
                        x2 = b.x + b.w;
                        y2 = b.y + b.h / 2;
                        const mx = (x1 + x2) / 2;
                        dPath = `M ${x1} ${y1} C ${mx} ${y1}, ${mx} ${y2}, ${x2} ${y2}`;
                      } else {
                        // Same column: arc neatly along the right side
                        x1 = a.x + a.w;
                        y1 = a.y + a.h / 2;
                        x2 = b.x + b.w;
                        y2 = b.y + b.h / 2;
                        const arcX = x1 + 36;
                        dPath = `M ${x1} ${y1} C ${arcX} ${y1}, ${arcX} ${y2}, ${x2} ${y2}`;
                      }

                      const highlight = spotlight.active && lit;
                      const dim = spotlight.active && !lit;

                      return (
                        <g key={`${e.from_id}-${e.to_id}-${e.kind}-${idx}`}>
                          <title>
                            {isLin
                              ? `${e.from_id} → ${e.to_id} (view reads source)`
                              : `${e.from_id} → ${e.to_id} (inferred FK: ${e.label})`}
                          </title>
                          <path
                            d={dPath}
                            fill="none"
                            stroke={isLin ? "var(--accent-sql)" : "var(--accent-warn)"}
                            strokeWidth={highlight ? 2.2 : isLin ? 1.6 : 1.2}
                            strokeDasharray={isLin ? undefined : "4 3"}
                            strokeOpacity={dim ? 0.04 : highlight ? 0.96 : isLin ? 0.8 : 0.6}
                            markerEnd={dim ? undefined : isLin ? `url(#sql-arrow-lin-${tabId})` : `url(#sql-arrow-fk-${tabId})`}
                          />
                        </g>
                      );
                    })}

                    {/* Nodes */}
                    {clipped.nodes.map((pn) => {
                      const isSel = selectedNodeId === pn.node.id;
                      const isTouched = !spotlight.active || spotlight.touched.has(pn.node.id);
                      const stroke = nodeStroke(pn);
                      const roleTag =
                        pn.role === "model"
                          ? pn.node.kind
                          : `${pn.node.kind} · ${pn.role.toUpperCase()}`;
                      return (
                        <g
                          key={pn.node.id}
                          transform={`translate(${pn.x}, ${pn.y})`}
                          onClick={(ev) => {
                            ev.stopPropagation();
                            if (consumeDidDrag()) return;
                            setSelectedNodeId((cur) => (cur === pn.node.id ? null : pn.node.id));
                          }}
                          onDoubleClick={(ev) => {
                            ev.stopPropagation();
                            applyFocus(pn.node.id);
                          }}
                          style={{
                            cursor: "pointer",
                            opacity: isTouched ? 1 : 0.13,
                            transition: "opacity 140ms ease",
                          }}
                        >
                          <title>
                            {`${pn.node.id} (${pn.node.kind} · ${pn.node.columns.length} columns) — Click to inspect, double-click to focus`}
                          </title>
                          <rect
                            width={pn.w}
                            height={pn.h}
                            rx={8}
                            ry={8}
                            fill={isSel ? "var(--bg-hover)" : "var(--bg-elevated)"}
                            stroke={stroke}
                            strokeWidth={isSel || pn.role === "focus" ? 2.5 : 1.3}
                          />
                          <text
                            x={12}
                            y={22}
                            fill="var(--text-primary)"
                            fontSize={12}
                            fontWeight={700}
                            fontFamily="var(--font-sans)"
                          >
                            {truncateLabel(pn.node.name, 25)}
                          </text>
                          <text
                            x={12}
                            y={40}
                            fill="var(--text-muted)"
                            fontSize={10}
                            fontFamily="var(--font-sans)"
                          >
                            {truncateLabel(
                              `${pn.node.schema} · ${roleTag} · ${pn.node.columns.length} cols`,
                              32
                            )}
                          </text>
                        </g>
                      );
                    })}
                  </svg>
                )}
              </div>
              {graph && graphStats.nodes.length > 0 && (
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
                  <button type="button" className="btn btn-ghost" style={{ height: 22, width: 22, padding: 0, justifyContent: "center" }} onClick={zoomOut} title="Zoom out" aria-label="Zoom out">−</button>
                  <button type="button" className="btn btn-ghost" style={{ height: 22, padding: "0 6px", fontSize: 11, fontFamily: "var(--font-mono)", minWidth: 44 }} onClick={resetZoom} title="Reset zoom to 100%">{Math.round(zoom * 100)}%</button>
                  <button type="button" className="btn btn-ghost" style={{ height: 22, width: 22, padding: 0, justifyContent: "center" }} onClick={zoomIn} title="Zoom in" aria-label="Zoom in">+</button>
                  <span style={{ width: 1, height: 14, background: "var(--border)", margin: "0 2px" }} />
                  <button type="button" className="btn btn-ghost" style={{ height: 22, padding: "0 6px", fontSize: 10.5 }} onClick={() => fitToView(1.15)} title="Fit full graph in view">Fit</button>
                  <button type="button" className="btn btn-ghost" style={{ height: 22, padding: "0 6px", fontSize: 10.5 }} onClick={resetZoom} title="Snap to 100% readable size">1:1</button>
                  <span style={{ color: "var(--text-muted)", fontSize: 10, padding: "0 4px", whiteSpace: "nowrap" }}>Drag to pan · Pinch or {shortcut("⌘Scroll")} to zoom</span>
                </div>
              )}
              </div>

              {/* Right-Side Object Inspector */}
              <div
                style={{
                  border: "1px solid var(--border)",
                  borderRadius: 8,
                  background: "var(--bg-surface)",
                  padding: 12,
                  display: "flex",
                  flexDirection: "column",
                  gap: 10,
                  overflow: "auto",
                }}
              >
                {selectedNode ? (
                  <>
                    <div>
                      <div
                        style={{
                          fontSize: 10.5,
                          fontWeight: 700,
                          textTransform: "uppercase",
                          color: "var(--text-muted)",
                          display: "flex",
                          alignItems: "center",
                          gap: 5,
                        }}
                      >
                        {selectedNode.kind === "VIEW" ? (
                          <Eye size={11} color="var(--accent-green)" />
                        ) : (
                          <Table2 size={11} color="var(--accent-sql)" />
                        )}
                        {selectedNode.kind} &middot; {selectedRole.toUpperCase()}
                      </div>
                      <div
                        style={{
                          fontSize: 14,
                          fontWeight: 700,
                          color: "var(--text-primary)",
                          marginTop: 2,
                          wordBreak: "break-word",
                        }}
                      >
                        {selectedNode.name}
                      </div>
                      <div style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                        Schema: <strong>{selectedNode.schema || "default"}</strong> &middot;{" "}
                        {selectedNode.columns.length} columns
                      </div>
                    </div>

                    <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 6 }}>
                      <div
                        style={{
                          padding: 8,
                          borderRadius: 6,
                          background: "var(--bg-elevated)",
                          border: "1px solid var(--border)",
                        }}
                      >
                        <div style={{ fontSize: 10, color: "var(--text-muted)", fontWeight: 700 }}>
                          READS (UPSTREAM)
                        </div>
                        <div style={{ fontSize: 16, fontWeight: 700, color: "var(--accent-green)" }}>
                          {selectedUses.length}
                        </div>
                      </div>
                      <div
                        style={{
                          padding: 8,
                          borderRadius: 6,
                          background: "var(--bg-elevated)",
                          border: "1px solid var(--border)",
                        }}
                      >
                        <div style={{ fontSize: 10, color: "var(--text-muted)", fontWeight: 700 }}>
                          USED BY (VIEWS)
                        </div>
                        <div style={{ fontSize: 16, fontWeight: 700, color: "var(--accent-red)" }}>
                          {selectedUsedBy.length}
                        </div>
                      </div>
                    </div>

                    <div style={{ display: "flex", gap: 6 }}>
                      {(() => {
                        const isAlreadyFocused =
                          selectedRole === "focus" ||
                          (Boolean(focusObject) && focusObject.toLowerCase() === selectedNode.id.toLowerCase());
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
                                ? "Already focused on this object's blast radius"
                                : "Isolate this object's upstream & downstream blast radius"
                            }
                            onClick={() => {
                              if (isAlreadyFocused) return;
                              applyFocus(selectedNode.id);
                            }}
                          >
                            <Crosshair size={12} /> {isAlreadyFocused ? "Focused" : "Focus Blast Radius"}
                          </button>
                        );
                      })()}
                      {onOpenSql && (
                        <button
                          className="btn"
                          onClick={() => void handleOpenSql(selectedNode)}
                          title="Script DDL in a new query tab"
                        >
                          <Code2 size={12} /> Open SQL
                        </button>
                      )}
                    </div>

                    {/* Connected Dependencies quick-jump */}
                    {(selectedUses.length > 0 || selectedUsedBy.length > 0 || selectedFks.length > 0) && (
                      <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                        <div style={{ fontSize: 10.5, fontWeight: 700, color: "var(--text-muted)" }}>
                          CONNECTIONS
                        </div>
                        <div style={{ display: "flex", flexWrap: "wrap", gap: 4 }}>
                          {selectedUses.map((id) => (
                            <button
                              key={`u-${id}`}
                              className="btn"
                              style={{ height: 22, fontSize: 10.5, padding: "0 7px", borderColor: "var(--accent-green)" }}
                              onClick={() => jumpTo(id)}
                              title={`Reads ${id}`}
                            >
                              ← {id}
                            </button>
                          ))}
                          {selectedUsedBy.map((id) => (
                            <button
                              key={`d-${id}`}
                              className="btn"
                              style={{ height: 22, fontSize: 10.5, padding: "0 7px", borderColor: "var(--accent-red)" }}
                              onClick={() => jumpTo(id)}
                              title={`Used by ${id}`}
                            >
                              → {id}
                            </button>
                          ))}
                          {selectedFks.map((fk, idx) => {
                            const other = fk.from_id === selectedNode.id ? fk.to_id : fk.from_id;
                            return (
                              <button
                                key={`fk-${other}-${idx}`}
                                className="btn"
                                style={{ height: 22, fontSize: 10.5, padding: "0 7px", borderColor: "var(--accent-warn)" }}
                                onClick={() => jumpTo(other)}
                                title={`FK ${fk.label}`}
                              >
                                Inferred FK {other} ({fk.label})
                              </button>
                            );
                          })}
                        </div>
                      </div>
                    )}

                    {/* View SQL Definition Preview */}
                    {selectedNode.kind === "VIEW" && (
                      <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                        <div style={{ fontSize: 10.5, fontWeight: 700, color: "var(--text-muted)" }}>
                          VIEW SQL DEFINITION
                        </div>
                        <pre
                          style={{
                            margin: 0,
                            padding: 9,
                            borderRadius: 6,
                            background: "var(--bg-elevated)",
                            border: "1px solid var(--border)",
                            fontFamily: "var(--font-mono)",
                            fontSize: 11,
                            whiteSpace: "pre-wrap",
                            wordBreak: "break-word",
                            maxHeight: 190,
                            overflow: "auto",
                            color: "var(--text-primary)",
                          }}
                        >
                          {loadingDdlId === selectedNode.id
                            ? "Loading view definition..."
                            : ddlByNode[selectedNode.id] || "(Definition unavailable)"}
                        </pre>
                      </div>
                    )}

                    {/* Columns List */}
                    <div style={{ display: "flex", flexDirection: "column", gap: 4, flex: 1, minHeight: 100 }}>
                      <div style={{ fontSize: 10.5, fontWeight: 700, color: "var(--text-muted)" }}>
                        COLUMNS ({selectedNode.columns.length})
                      </div>
                      <div
                        style={{
                          flex: 1,
                          overflow: "auto",
                          borderRadius: 6,
                          background: "var(--bg-elevated)",
                          border: "1px solid var(--border)",
                          padding: "6px 8px",
                          display: "flex",
                          flexDirection: "column",
                          gap: 3,
                        }}
                      >
                        {selectedNode.columns.length === 0 ? (
                          <div style={{ fontSize: 11, color: "var(--text-muted)" }}>No columns returned.</div>
                        ) : (
                          selectedNode.columns.map((c) => (
                            <div key={c.name} className="er-col-row" style={{ fontSize: 11.5 }}>
                              <span className="er-col-name" title={c.name}>
                                {c.is_primary_key && (
                                  <KeyRound size={10} color="var(--accent-warn)" style={{ flexShrink: 0 }} />
                                )}
                                <span>{c.name}</span>
                              </span>
                              <span className="er-col-type" title={c.data_type}>
                                {c.data_type}
                              </span>
                            </div>
                          ))
                        )}
                      </div>
                    </div>
                  </>
                ) : (
                  <div style={{ fontSize: 12, color: "var(--text-secondary)", padding: 12 }}>
                    Click any table or view node in the graph to inspect its columns, SQL view definition, and upstream/downstream blast radius.
                  </div>
                )}
              </div>
            </div>
          )}

          {/* Mode 2: Classic Schema Cards Grid */}
          {!loading && graph && mode === "cards" && (
            <div
              style={{
                flex: 1,
                display: "flex",
                flexDirection: "column",
                gap: 12,
                overflowY: "auto",
                overflowX: "hidden",
                paddingRight: 4,
              }}
            >
              {graph.edges.length > 0 && (
                <div className="diff-side-box">
                  <div className="settings-section-title" style={{ marginBottom: 6 }}>
                    Detected Relationships &amp; View Lineage ({graph.edges.length})
                  </div>
                  <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                    {graph.edges.map((e, idx) => (
                      <span key={idx} className={`er-edge-pill er-edge-${e.kind}`}>
                        <strong>{e.from_id}</strong>{" "}
                        {e.kind === "lineage" ? "→ feeds →" : `—(${e.label})→`}{" "}
                        <strong>{e.to_id}</strong>
                      </span>
                    ))}
                  </div>
                </div>
              )}

              <div className="er-grid">
                {graph.nodes.map((n) => {
                  const isFocused =
                    focusLow.length > 0 &&
                    (n.id.toLowerCase() === focusLow || n.name.toLowerCase() === focusLow);
                  return (
                    <div
                      key={n.id}
                      className={`er-card ${n.kind === "VIEW" ? "er-card-view" : ""} ${
                        isFocused ? "er-card-focused" : ""
                      }`}
                    >
                      <div className="er-card-head" title={`${n.id} (${n.kind})`}>
                        {n.kind === "VIEW" ? (
                          <Eye size={12} color="var(--accent-green)" />
                        ) : (
                          <Table2 size={12} color="var(--accent-sql)" />
                        )}
                        <strong className="er-card-title">{n.id}</strong>
                        {isFocused && <span className="er-focus-badge">FOCUS</span>}
                        <span className="tree-meta">{n.kind}</span>
                        {!isFocused && (
                          <button
                            className="btn btn-ghost"
                            style={{ height: 18, width: 18, padding: 0, flexShrink: 0 }}
                            title={`Focus ER & Lineage on ${n.id}`}
                            onClick={() => applyFocus(n.id)}
                          >
                            <Crosshair size={11} />
                          </button>
                        )}
                      </div>
                      <div className="er-cols">
                        {(expandedCards.has(n.id) ? n.columns : n.columns.slice(0, 14)).map((c) => (
                          <div key={c.name} className="er-col-row">
                            <span className="er-col-name" title={c.name}>
                              {c.is_primary_key && (
                                <KeyRound size={10} color="var(--accent-warn)" style={{ flexShrink: 0 }} />
                              )}
                              <span>{c.name}</span>
                            </span>
                            <span className="er-col-type" title={c.data_type}>
                              {c.data_type}
                            </span>
                          </div>
                        ))}
                        {n.columns.length > 14 && (
                          <button className="btn btn-ghost" onClick={() => setExpandedCards((prev) => {
                            const next = new Set(prev);
                            if (next.has(n.id)) next.delete(n.id);
                            else next.add(n.id);
                            return next;
                          })}>
                            {expandedCards.has(n.id) ? "Show fewer columns" : `Show ${n.columns.length - 14} more columns`}
                          </button>
                        )}
                      </div>
                    </div>
                  );
                })}
              </div>
            </div>
          )}

          {/* Mode 3 & 4: Mermaid Code */}
          {!loading && graph && (mode === "mermaid_lineage" || mode === "mermaid_er") && (
            <pre className="history-sql" style={{ flex: 1, margin: 0, fontSize: 12, overflow: "auto" }}>
              {mode === "mermaid_lineage" ? graph.mermaid_lineage : graph.mermaid_er}
            </pre>
          )}
        </div>
      </div>
  );
};
