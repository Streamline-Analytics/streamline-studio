import React, { useRef, useState } from "react";
import { Sparkles } from "lucide-react";
import { MissingIndexHint, PlanOperator } from "../types";

interface Props {
  tree: PlanOperator | null;
  xml: string | null;
  mode?: "estimated" | "actual" | "cost_estimated" | "pipeline" | "logical" | null;
  missingIndexes?: MissingIndexHint[];
  onOpenSql?: (title: string, sql: string) => void;
  onExplainPlan?: (summary: string) => void;
}

export function summarizePlanForAi(
  tree: PlanOperator | null,
  xml: string | null,
  missingIndexes?: MissingIndexHint[]
): string {
  const lines: string[] = [];
  if (tree) {
    const walk = (n: PlanOperator, depth: number) => {
      if (lines.length >= 60) return;
      const indent = "  ".repeat(depth);
      const obj = n.object_name ? ` ON ${n.object_name}` : "";
      const act =
        n.actual_rows != null
          ? `, act_rows=${Math.round(n.actual_rows)}${
              n.actual_elapsed_ms != null ? `, elapsed=${Math.round(n.actual_elapsed_ms)}ms` : ""
            }`
          : "";
      lines.push(
        `${indent}- ${n.physical_op}${obj} (cost=${n.estimated_cost_pct.toFixed(1)}%, est_rows=${Math.round(
          n.estimated_rows
        )}${act})`
      );
      for (const ch of n.children) walk(ch, depth + 1);
    };
    walk(tree, 0);
  } else if (xml) {
    lines.push(xml.slice(0, 3500));
  }
  if (missingIndexes && missingIndexes.length > 0) {
    lines.push("\nMissing Index Hints:");
    for (const mi of missingIndexes.slice(0, 5)) {
      lines.push(`- Impact ${mi.impact_pct.toFixed(1)}%: ${mi.create_sql}`);
    }
  }
  return lines.join("\n");
}

const PlanNodeCard: React.FC<{ node: PlanOperator }> = ({ node }) => {
  const isHot = node.estimated_cost_pct >= 20;
  const hasActual = node.actual_rows != null;
  const rowSkew =
    hasActual && node.estimated_rows > 0
      ? Math.max(node.actual_rows! / node.estimated_rows, node.estimated_rows / Math.max(node.actual_rows!, 1))
      : 1;

  return (
    <div className="plan-node-wrap">
      <div className={`plan-card ${isHot ? "hot" : ""}`}>
        <div className="plan-op-title">{node.physical_op}</div>
        {node.logical_op !== node.physical_op && (
          <div style={{ fontSize: 11, color: "var(--text-secondary)" }}>{node.logical_op}</div>
        )}
        {node.object_name && <div className="plan-op-obj">{node.object_name}</div>}
        <div className="plan-op-stats">
          <span
            style={{
              color: isHot ? "var(--accent-athena)" : "var(--accent-green)",
              fontWeight: 700,
            }}
          >
            Cost: {node.estimated_cost_pct.toFixed(1)}%
          </span>
          <span>Est: {Math.round(node.estimated_rows).toLocaleString()}</span>
        </div>
        {hasActual && (
          <div className="plan-op-stats" style={{ marginTop: 3, borderTop: "1px solid var(--border)", paddingTop: 3 }}>
            <span style={{ color: rowSkew >= 5 ? "var(--accent-warn)" : "var(--accent-fabric)", fontWeight: 600 }}>
              Act: {Math.round(node.actual_rows!).toLocaleString()}
            </span>
            {node.actual_elapsed_ms != null && (
              <span>{Math.round(node.actual_elapsed_ms)}ms</span>
            )}
          </div>
        )}
      </div>
      {node.children.length > 0 && (
        <div className="plan-children">
          {node.children.map((ch, i) => (
            <PlanNodeCard key={`${ch.id}-${i}`} node={ch} />
          ))}
        </div>
      )}
    </div>
  );
};

export const PlanView: React.FC<Props> = ({ tree, xml, mode, missingIndexes, onOpenSql, onExplainPlan }) => {
  const [showXml, setShowXml] = useState(false);
  const [zoom, setZoom] = useState(1);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const dragState = useRef<{ active: boolean; startX: number; startY: number; sl: number; st: number }>({
    active: false,
    startX: 0,
    startY: 0,
    sl: 0,
    st: 0,
  });

  if (!tree && !xml) {
    return (
      <div style={{ padding: 20, color: "var(--text-muted)" }}>
        Click <strong>Est. Plan</strong> or <strong>Act. Plan</strong> in the toolbar (Fabric, SQL Server, Athena, Snowflake, or Databricks) to render the query execution plan.
      </div>
    );
  }

  const effectiveRaw = showXml || !tree;

  const onMouseDown = (e: React.MouseEvent) => {
    if (effectiveRaw || !scrollRef.current) return;
    dragState.current = {
      active: true,
      startX: e.clientX,
      startY: e.clientY,
      sl: scrollRef.current.scrollLeft,
      st: scrollRef.current.scrollTop,
    };
  };

  const onMouseMove = (e: React.MouseEvent) => {
    if (!dragState.current.active || !scrollRef.current) return;
    scrollRef.current.scrollLeft = dragState.current.sl - (e.clientX - dragState.current.startX);
    scrollRef.current.scrollTop = dragState.current.st - (e.clientY - dragState.current.startY);
  };

  const stopDrag = () => {
    dragState.current.active = false;
  };

  return (
    <div style={{ flex: 1, display: "flex", flexDirection: "column", minHeight: 0 }}>
      <div
        style={{
          padding: "8px 14px",
          borderBottom: "1px solid var(--border)",
          display: "flex",
          alignItems: "center",
          gap: 8,
          background: "var(--bg-panel)",
          flexShrink: 0,
        }}
      >
        <span style={{ fontSize: 12, color: "var(--text-secondary)", fontWeight: 600 }}>
          {mode === "actual"
            ? "Actual Execution Plan"
            : mode === "cost_estimated"
            ? "Cost-Estimated Execution Plan"
            : mode === "pipeline"
            ? "Pipeline Execution Plan"
            : mode === "logical"
            ? "Logical Execution Plan"
            : "Estimated Execution Plan"}
        </span>
        <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
          (drag to pan, scrollbars always visible)
        </span>
        <div style={{ marginLeft: "auto", display: "flex", alignItems: "center", gap: 6 }}>
          {!effectiveRaw && (
            <>
              <button
                className="btn"
                style={{ height: 24, padding: "0 8px" }}
                onClick={() => setZoom((z) => Math.max(0.5, Number((z - 0.1).toFixed(2))))}
              >
                -
              </button>
              <button
                className="btn"
                style={{ height: 24, padding: "0 8px", fontFamily: "var(--font-mono)" }}
                onClick={() => setZoom(1)}
              >
                {Math.round(zoom * 100)}%
              </button>
              <button
                className="btn"
                style={{ height: 24, padding: "0 8px" }}
                onClick={() => setZoom((z) => Math.min(1.5, Number((z + 0.1).toFixed(2))))}
              >
                +
              </button>
            </>
          )}
          {onExplainPlan && (
            <button
              className="btn"
              style={{ height: 24, borderColor: "var(--accent-fabric)", color: "var(--accent-fabric)" }}
              onClick={() => onExplainPlan(summarizePlanForAi(tree, xml, missingIndexes))}
              title="Ask AI SQL Copilot to explain bottlenecks and suggest optimizations"
            >
              <Sparkles size={12} /> Explain Plan
            </button>
          )}
          {xml && tree && (
            <button className="btn" style={{ height: 24 }} onClick={() => setShowXml(!showXml)}>
              {showXml
                ? "Visual Tree"
                : xml.trim().startsWith("{")
                ? "Raw Plan JSON"
                : xml.trim().startsWith("<")
                ? "Raw Showplan XML"
                : "Raw Plan Text"}
            </button>
          )}
        </div>
      </div>

      {missingIndexes && missingIndexes.length > 0 && (
        <div className="missing-index-banner">
          {missingIndexes.map((mi, idx) => (
            <div key={idx} className="missing-index-row">
              <div>
                <strong style={{ color: "var(--accent-green)" }}>
                  Missing Index (Impact {mi.impact_pct.toFixed(1)}%):
                </strong>{" "}
                <span style={{ fontFamily: "var(--font-mono)", fontSize: 11 }}>
                  {mi.schema}.{mi.table} ({[...mi.equality_cols, ...mi.inequality_cols].join(", ")})
                  {mi.include_cols.length > 0 ? ` INCLUDE (${mi.include_cols.join(", ")})` : ""}
                </span>
              </div>
              {onOpenSql && (
                <button
                  className="btn"
                  style={{ height: 24, padding: "0 8px", flexShrink: 0 }}
                  onClick={() => onOpenSql(`MissingIndex_${idx + 1}.sql`, mi.create_sql)}
                >
                  Open CREATE INDEX
                </button>
              )}
            </div>
          ))}
        </div>
      )}

      <div
        ref={scrollRef}
        className="plan-canvas"
        onMouseDown={onMouseDown}
        onMouseMove={onMouseMove}
        onMouseUp={stopDrag}
        onMouseLeave={stopDrag}
        style={{ cursor: effectiveRaw ? "auto" : "grab" }}
      >
        {effectiveRaw ? (
          <pre
            style={{
              margin: 0,
              padding: 12,
              background: "var(--bg-root)",
              border: "1px solid var(--border)",
              borderRadius: 8,
              fontFamily: "var(--font-mono)",
              fontSize: 11,
              color: "var(--text-primary)",
              overflow: "auto",
              userSelect: "text",
            }}
          >
            {xml}
          </pre>
        ) : tree ? (
          <div
            style={{
              width: "max-content",
              transform: `scale(${zoom})`,
              transformOrigin: "top left",
              paddingBottom: 32,
              paddingRight: 40,
            }}
          >
            <PlanNodeCard node={tree} />
          </div>
        ) : null}
      </div>
    </div>
  );
};
