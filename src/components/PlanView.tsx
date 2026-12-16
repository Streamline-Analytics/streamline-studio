import React, { useRef, useState } from "react";
import { PlanOperator } from "../types";

interface Props {
  tree: PlanOperator | null;
  xml: string | null;
}

const PlanNodeCard: React.FC<{ node: PlanOperator }> = ({ node }) => {
  const isHot = node.estimated_cost_pct >= 20;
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
          <span>Rows: {Math.round(node.estimated_rows).toLocaleString()}</span>
        </div>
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

export const PlanView: React.FC<Props> = ({ tree, xml }) => {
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
        Click <strong>Est. Plan</strong> in the toolbar (Fabric, SQL Server, Athena, Snowflake, or Databricks) to render the query execution plan.
      </div>
    );
  }

  const onMouseDown = (e: React.MouseEvent) => {
    if (showXml || !scrollRef.current) return;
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
        <span style={{ fontSize: 12, color: "var(--text-secondary)" }}>
          Estimated Execution Plan (drag to pan, scrollbars always visible)
        </span>
        <div style={{ marginLeft: "auto", display: "flex", alignItems: "center", gap: 6 }}>
          {!showXml && (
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
          {xml && (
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

      <div
        ref={scrollRef}
        className="plan-canvas"
        onMouseDown={onMouseDown}
        onMouseMove={onMouseMove}
        onMouseUp={stopDrag}
        onMouseLeave={stopDrag}
        style={{ cursor: showXml ? "auto" : "grab" }}
      >
        {showXml ? (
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
