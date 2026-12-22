import React, { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open, save } from "@tauri-apps/plugin-dialog";
import {
  Workflow,
  Copy,
  RefreshCw,
  X,
  ZoomIn,
  ZoomOut,
  Maximize2,
  FileCode2,
  FolderOpen,
  Crosshair,
  Code2,
  Database,
  Plus,
  Play,
  Search,
  ChevronDown,
  Maximize,
  Minimize2,
  Download,
  GitBranch,
  LayoutGrid,
  Pencil,
  Trash2,
  LogIn,
  Columns3,
  Sparkles,
} from "lucide-react";
import { ColumnLineageEdge, ConnectionProfile, E2eLineageGraph, E2eLineageNode, ReportPageLayout, ReportVisualWireframeItem } from "../types";
import { useResizableModal } from "../hooks/useResizableModal";
import { useCanvasPanZoom } from "../hooks/useCanvasPanZoom";

interface SqlSourceItem {
  key: string;
  profile: ConnectionProfile;
  database: string;
}

interface Props {
  allConnections: ConnectionProfile[];
  initialPbiProfile?: ConnectionProfile | null;
  initialPbiDatabase?: string;
  initialSqlProfile?: ConnectionProfile | null;
  initialSqlDatabase?: string;
  initialTmdlPath?: string | null;
  initialFocusNode?: string | null;
  initialAutoAttachSql?: boolean;
  onOpenCode?: (
    code: string,
    title: string,
    isDax: boolean,
    opts?: { conn?: ConnectionProfile | null; database?: string; autoRun?: boolean }
  ) => void;
  onEditMeasure?: (opts: {
    profile: ConnectionProfile | null;
    database: string;
    tmdlPath: string | null;
    tableName: string;
    measureName: string;
    expression: string;
    description: string;
  }) => void;
  onToast: (msg: string) => void;
  onClose: () => void;
}

interface PositionedE2eNode {
  node: E2eLineageNode;
  x: number;
  y: number;
  w: number;
  h: number;
  collapsedCount?: number;
}

interface StageBand {
  key: string;
  stage: string;
  label: string;
  x: number;
  width: number;
  count: number;
  collapsed: boolean;
}

const STAGE_ORDER = [
  "source_system",
  "upstream_code",
  "sql_table",
  "sql_view",
  "upstream_model",
  "pbi_table",
  "dax_measure",
  "report_page",
  "report_visual",
] as const;

const STAGE_META: Record<string, { title: string; short: string; accent: string }> = {
  source_system: { title: "SOURCE SYSTEMS", short: "Source System", accent: "#0284c7" },
  upstream_code: { title: "NOTEBOOKS / PIPELINES / PROCS", short: "Notebook / Proc", accent: "#ea580c" },
  sql_table: { title: "TABLES & LAKEHOUSES", short: "Table / Source", accent: "var(--accent-sql)" },
  sql_view: { title: "SQL VIEWS", short: "SQL View", accent: "var(--accent-fabric)" },
  upstream_model: { title: "MODELS / DATAFLOWS / SHEETS", short: "Upstream Layer", accent: "#d97706" },
  pbi_table: { title: "MODEL TABLES", short: "Model Table", accent: "var(--accent-power_bi)" },
  dax_measure: { title: "DAX MEASURES", short: "DAX Measure", accent: "var(--accent-green)" },
  report_page: { title: "REPORT PAGES", short: "Report Page", accent: "#db2777" },
  report_visual: { title: "REPORT VISUALS", short: "Report Visual", accent: "#7c3aed" },
};

function truncate(s: string, max = 24): string {
  return s.length > max ? `${s.slice(0, max - 1)}…` : s;
}

function formatEmbeddedSqlForDisplay(sql: string, baseIndent: string): string {
  const unescaped = sql
    .replace(/#\(lf\)/gi, "\n")
    .replace(/#\(cr\)/gi, "")
    .replace(/#\(tab\)/gi, "  ")
    .replace(/\s+/g, " ")
    .trim();

  // Break major SQL clauses onto new lines
  let formatted = unescaped.replace(
    /\s+(FROM|WHERE|GROUP BY|ORDER BY|HAVING|INNER JOIN|LEFT OUTER JOIN|LEFT JOIN|RIGHT OUTER JOIN|RIGHT JOIN|FULL OUTER JOIN|FULL JOIN|CROSS JOIN|JOIN|UNION ALL|UNION)\b/gi,
    `\n${baseIndent}$1`
  );

  // Format SELECT column list cleanly (one column per line when 3+ columns)
  formatted = formatted.replace(
    /^(SELECT(?:\s+DISTINCT)?(?:\s+TOP\s+\d+)?)\s+([\s\S]*?)(\n[\s]*FROM\b|$)/i,
    (_m, selKw: string, colsRaw: string, tail: string) => {
      // Split top-level commas (not inside parentheses)
      const cols: string[] = [];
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
      if (cols.length < 3) {
        return `${selKw} ${colsRaw.trim()}${tail}`;
      }
      return `${selKw}\n${baseIndent}  ${cols.join(`,\n${baseIndent}  `)}${tail}`;
    }
  );

  return `\n${baseIndent}${formatted}\n${baseIndent.slice(0, Math.max(0, baseIndent.length - 2))}`;
}

/**
 * Lightweight Power Query M prettifier for the right inspector panel.
 * Expands dense comma-packed M lists like `{"a","b","c"}`, formats embedded SQL
 * inside `[Query="SELECT ..."]` / `Value.NativeQuery(...)`, and normalizes indentation.
 */
function formatPowerQueryM(raw: string): string {
  const normalized = raw.replace(/\r\n/g, "\n").replace(/\t/g, "  ");
  // 1. Expand dense quoted lists `{"a","b","c","d"}` (3+ items) onto clean indented lines
  const expandedLists = normalized.replace(
    /\{\s*("[^"]*"(?:\s*,\s*"[^"]*"){2,})\s*\}/g,
    (_full, inner: string) => {
      const items = inner.match(/"[^"]*"/g) ?? [];
      if (items.length < 3) return _full;
      return `{\n    ${items.join(",\n    ")}\n  }`;
    }
  );
  // 2. Format embedded SQL strings inside `[Query = "SELECT ..."]` or `Value.NativeQuery(..., "SELECT ...")`
  const expandedSql = expandedLists.replace(
    /"((?:""|[^"])*)"/g,
    (full, inner: string) => {
      if (inner.length > 55 && /\bSELECT\b/i.test(inner) && /\bFROM\b/i.test(inner)) {
        return `"${formatEmbeddedSqlForDisplay(inner, "      ")}"`;
      }
      return full;
    }
  );
  // 3. Tidy `#"Step"= Func(` spacing and normalize indentation
  const lines = expandedSql.split("\n");
  const out: string[] = [];
  let inEmbeddedSql = false;
  for (const line of lines) {
    if (inEmbeddedSql) {
      out.push(line);
      if (line.trim().startsWith('"')) {
        inEmbeddedSql = false;
      }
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
      const clean = trimmed
        .replace(/(\#"[^"]+")\s*=\s*/g, "$1 = ")
        .replace(/\[Query\s*=\s*/i, "[Query = ");
      out.push(`    ${clean}`);
      if (clean.endsWith('"') && (clean.match(/"/g)?.length ?? 0) % 2 === 1) {
        inEmbeddedSql = true;
      }
    } else if (trimmed === "})" || trimmed === "}," || trimmed === "}" || trimmed === ")") {
      out.push(`  ${trimmed}`);
    } else {
      const clean = trimmed
        .replace(/(\#"[^"]+")\s*=\s*/g, "$1 = ")
        .replace(/,([A-Za-z_][A-Za-z0-9_]*)=/g, ", $1 = ");
      out.push(`  ${clean}`);
      if (clean.endsWith('"') && (clean.match(/"/g)?.length ?? 0) % 2 === 1) {
        inEmbeddedSql = true;
      }
    }
  }
  return out.join("\n").trim();
}

export const E2eLineageModal: React.FC<Props> = ({
  allConnections,
  initialPbiProfile,
  initialPbiDatabase = "",
  initialSqlProfile,
  initialSqlDatabase = "",
  initialTmdlPath = null,
  initialFocusNode = null,
  initialAutoAttachSql = false,
  onOpenCode,
  onEditMeasure,
  onToast,
  onClose,
}) => {
  const pbiConns = useMemo(
    () => allConnections.filter((c) => c.engine === "power_bi"),
    [allConnections]
  );
  const sqlConns = useMemo(
    () => allConnections.filter((c) => c.engine !== "power_bi"),
    [allConnections]
  );

  const [pbiConnId, setPbiConnId] = useState<string>(
    initialPbiProfile?.id ?? pbiConns[0]?.id ?? ""
  );
  const [pbiDb, setPbiDb] = useState<string>(
    initialPbiDatabase || initialPbiProfile?.database || pbiConns[0]?.database || ""
  );
  const [pbiDbs, setPbiDbs] = useState<string[]>([]);

  // Multi-workspace SQL sources (e.g. Bronze Workspace + Silver Workspace + Gold Workspace!)
  const [sqlSources, setSqlSources] = useState<SqlSourceItem[]>(() => {
    if (!initialSqlProfile) return [];
    const db = (initialSqlDatabase || initialSqlProfile.database || "").trim();
    return [
      {
        key: `${initialSqlProfile.id}::${db.toLowerCase()}`,
        profile: initialSqlProfile,
        database: db,
      },
    ];
  });
  const [draftSqlConnId, setDraftSqlConnId] = useState<string>(sqlConns[0]?.id ?? "");
  const [draftSqlDb, setDraftSqlDb] = useState<string>(sqlConns[0]?.database ?? "");
  const [draftSqlDbs, setDraftSqlDbs] = useState<string[]>([]);
  const [showAddSqlPicker, setShowAddSqlPicker] = useState<boolean>(false);

  const [tmdlPath, setTmdlPath] = useState<string | null>(initialTmdlPath);
  const [reportPath, setReportPath] = useState<string | null>(null);
  const [repoPath, setRepoPath] = useState<string | null>(null);
  const [includeLiveReports, setIncludeLiveReports] = useState<boolean>(!!initialAutoAttachSql);
  const [includeUpstreamCode, setIncludeUpstreamCode] = useState<boolean>(!!initialAutoAttachSql);
  const [autoAttachSql, setAutoAttachSql] = useState<boolean>(!!initialAutoAttachSql);
  const [reauthBusyId, setReauthBusyId] = useState<string | null>(null);
  const [columnSpotlightSeed, setColumnSpotlightSeed] = useState<{
    nodeId: string;
    columnName: string;
  } | null>(null);
  const [collapsedStages, setCollapsedStages] = useState<Set<string>>(() => new Set());
  const [showUnusedAudit, setShowUnusedAudit] = useState<boolean>(false);
  const [unusedFilter, setUnusedFilter] = useState<string>("");
  const [viewport, setViewport] = useState({ left: 0, top: 0, width: 1400, height: 800 });
  const [focusNode, setFocusNode] = useState<string>(initialFocusNode || "");
  const [focusSearch, setFocusSearch] = useState<string>("");
  const [focusOpen, setFocusOpen] = useState<boolean>(false);
  const [allNodeChoices, setAllNodeChoices] = useState<{ id: string; label: string; stage: string; subtitle: string }[]>([]);
  const focusBoxRef = useRef<HTMLDivElement | null>(null);

  const [graph, setGraph] = useState<E2eLineageGraph | null>(null);
  const [loading, setLoading] = useState(false);
  const [elapsedSec, setElapsedSec] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [hasPendingChanges, setHasPendingChanges] = useState(false);
  const [selectedNodeId, setSelectedNodeId] = useState<string | null>(null);
  const [outOfFocusVisual, setOutOfFocusVisual] = useState<{
    pageName: string;
    reportName: string;
    visual: ReportVisualWireframeItem;
  } | null>(null);
  const { modalRef, maximized, toggleMaximize, onHeaderMouseDown, startResize, modalStyle, headerChromeStyle } =
    useResizableModal({
      defaultWidth: 1440,
      defaultHeight: 900,
    });
  const [inspectorWidth, setInspectorWidth] = useState(365);
  const splitCleanupRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    return () => {
      splitCleanupRef.current?.();
    };
  }, []);

  const startInspectorResize = (e: React.MouseEvent) => {
    e.preventDefault();
    e.stopPropagation();
    const startX = e.clientX;
    const startW = inspectorWidth;
    const prevCursor = document.body.style.cursor;
    const prevSelect = document.body.style.userSelect;
    document.body.style.cursor = "col-resize";
    document.body.style.userSelect = "none";
    const onMove = (ev: MouseEvent) => {
      const next = Math.min(680, Math.max(280, Math.round(startW - (ev.clientX - startX))));
      setInspectorWidth(next);
    };
    const stop = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", stop);
      document.body.style.cursor = prevCursor;
      document.body.style.userSelect = prevSelect;
      splitCleanupRef.current = null;
    };
    splitCleanupRef.current?.();
    splitCleanupRef.current = stop;
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", stop);
  };

  const mountedRef = useRef(true);
  const reqSeqRef = useRef(0);
  const canvasRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      invoke("cancel_e2e_trace").catch(() => {});
    };
  }, []);

  useEffect(() => {
    if (!loading) {
      setElapsedSec(0);
      return;
    }
    const started = Date.now();
    setElapsedSec(0);
    const id = window.setInterval(() => {
      setElapsedSec(Math.floor((Date.now() - started) / 1000));
    }, 500);
    return () => window.clearInterval(id);
  }, [loading]);

  const cancelTrace = async () => {
    reqSeqRef.current++;
    try {
      await invoke("cancel_e2e_trace");
    } catch {
      // ignore if already finished
    }
    setLoading(false);
    setError(null);
    onToast("Trace cancelled");
  };

  useEffect(() => {
    if (!focusOpen) return;
    const onDocDown = (e: MouseEvent) => {
      if (focusBoxRef.current && !focusBoxRef.current.contains(e.target as Node)) {
        setFocusOpen(false);
      }
    };
    document.addEventListener("mousedown", onDocDown);
    return () => document.removeEventListener("mousedown", onDocDown);
  }, [focusOpen]);

  const filteredNodeChoices = useMemo(() => {
    const q = focusSearch.trim().toLowerCase();
    if (!q) return allNodeChoices;
    return allNodeChoices.filter((c) => {
      const stageShort = (STAGE_META[c.stage]?.short ?? c.stage).toLowerCase();
      return (
        c.label.toLowerCase().includes(q) ||
        c.subtitle.toLowerCase().includes(q) ||
        c.id.toLowerCase().includes(q) ||
        stageShort.includes(q)
      );
    });
  }, [allNodeChoices, focusSearch]);

  const activeFocusLabel = useMemo(() => {
    if (!focusNode) return "";
    const match =
      allNodeChoices.find((c) => c.id === focusNode) ??
      graph?.nodes.find((n) => n.id === focusNode);
    return match ? match.label : focusNode;
  }, [focusNode, allNodeChoices, graph]);

  const applyFocusChoice = (val: string) => {
    setFocusNode(val);
    setFocusSearch("");
    setFocusOpen(false);
    if (graph) {
      void runTrace({ overrideFocus: val });
    }
  };

  const pbiFolderGroups = useMemo(() => {
    const map = new Map<string, ConnectionProfile[]>();
    for (const c of pbiConns) {
      const g = (c.group || "").trim();
      if (!g) continue;
      const list = map.get(g) ?? [];
      list.push(c);
      map.set(g, list);
    }
    return Array.from(map.entries())
      .filter(([, list]) => list.length >= 2)
      .sort((a, b) => a[0].localeCompare(b[0]));
  }, [pbiConns]);

  const selectedPbiGroupConns = useMemo<ConnectionProfile[]>(() => {
    if (!pbiConnId) return [];
    if (pbiConnId === "__ALL_WS__") return pbiConns;
    if (pbiConnId.startsWith("__GROUP__:")) {
      const grp = pbiConnId.slice("__GROUP__:".length);
      return pbiConns.filter((c) => (c.group || "").trim() === grp);
    }
    const one = pbiConns.find((c) => c.id === pbiConnId);
    return one ? [one] : [];
  }, [pbiConns, pbiConnId]);

  const isMultiPbiWs =
    pbiConnId === "__ALL_WS__" || pbiConnId.startsWith("__GROUP__:");

  const selectedPbiConn = useMemo(
    () => (!isMultiPbiWs && pbiConnId ? pbiConns.find((c) => c.id === pbiConnId) ?? null : null),
    [pbiConns, pbiConnId, isMultiPbiWs]
  );
  const draftSqlConn = useMemo(
    () => sqlConns.find((c) => c.id === draftSqlConnId) ?? null,
    [sqlConns, draftSqlConnId]
  );

  // Race-safe database list loading for Power BI connection (skip in offline PBIP/TMDL mode)
  useEffect(() => {
    if (tmdlPath || !selectedPbiConn) {
      setPbiDbs([]);
      return;
    }
    let active = true;
    invoke<string[]>("list_databases", { profile: selectedPbiConn })
      .then((dbs) => {
        if (!active || !mountedRef.current) return;
        setPbiDbs(dbs);
        setPbiDb((cur) => (cur === "__ALL__" || (cur && dbs.includes(cur)) ? cur : dbs[0] || cur));
      })
      .catch(() => {
        if (active && mountedRef.current) setPbiDbs([]);
      });
    return () => {
      active = false;
    };
  }, [selectedPbiConn?.id, tmdlPath]);

  // Race-safe database list loading for draft SQL workspace picker (only when user opens "+ Add SQL")
  useEffect(() => {
    if (!showAddSqlPicker || !draftSqlConn) {
      setDraftSqlDbs([]);
      setDraftSqlDb("");
      return;
    }
    let active = true;
    setDraftSqlDb(draftSqlConn.database || "");
    invoke<string[]>("list_databases", { profile: draftSqlConn })
      .then((dbs) => {
        if (!active || !mountedRef.current) return;
        setDraftSqlDbs(dbs);
        setDraftSqlDb((cur) => {
          // Prefer an unattached database (Bronze / Raw / Mirror / Gold first!) so users can attach Bronze in 1 click
          const attachedSet = new Set(
            sqlSources
              .filter((s) => s.profile.id === draftSqlConn.id)
              .map((s) => s.database.toLowerCase())
          );
          const unattached = dbs.filter((d) => !attachedSet.has(d.toLowerCase()) && d.toLowerCase() !== "master");
          const bronzePick = unattached.find((d) => /\b(bronze|raw|landing|mirror|staging)\b/i.test(d));
          if (bronzePick) return bronzePick;
          if (cur && dbs.includes(cur) && !attachedSet.has(cur.toLowerCase())) return cur;
          return unattached[0] || dbs[0] || cur;
        });
      })
      .catch(() => {
        if (active && mountedRef.current) setDraftSqlDbs([]);
      });
    return () => {
      active = false;
    };
  }, [draftSqlConn?.id, showAddSqlPicker]);

  const runTrace = async (opts?: {
    overrideTmdl?: string | null;
    overrideReport?: string | null;
    overrideRepo?: string | null;
    overrideFocus?: string;
    overrideSqlSources?: SqlSourceItem[];
    overridePbiConn?: ConnectionProfile | null;
    overridePbiDb?: string;
    overrideLiveReports?: boolean;
    overrideUpstreamCode?: boolean;
    overrideAutoAttachSql?: boolean;
    forceRefreshCache?: boolean;
  }) => {
    const effTmdl = opts && "overrideTmdl" in opts ? opts.overrideTmdl : tmdlPath;
    const effReport = opts && "overrideReport" in opts ? opts.overrideReport : reportPath;
    const effRepo = opts && "overrideRepo" in opts ? opts.overrideRepo : repoPath;
    const effFocus = opts && "overrideFocus" in opts ? opts.overrideFocus ?? "" : focusNode;
    const effSources = opts && "overrideSqlSources" in opts ? opts.overrideSqlSources ?? [] : sqlSources;
    const effPbiConn = opts && "overridePbiConn" in opts ? opts.overridePbiConn : selectedPbiConn;
    const effPbiDb = opts && "overridePbiDb" in opts ? opts.overridePbiDb ?? "" : pbiDb;
    const effLiveReports = opts && "overrideLiveReports" in opts ? !!opts.overrideLiveReports : includeLiveReports;
    const effUpstreamCode = opts && "overrideUpstreamCode" in opts ? !!opts.overrideUpstreamCode : includeUpstreamCode;
    const effAutoAttachSql = opts && "overrideAutoAttachSql" in opts ? !!opts.overrideAutoAttachSql : autoAttachSql;
    const effMultiPbi =
      !effTmdl && !(opts && "overridePbiConn" in opts) && isMultiPbiWs
        ? selectedPbiGroupConns
        : [];

    if (!effTmdl && !effPbiConn && effMultiPbi.length === 0 && effSources.length === 0 && !effRepo) {
      setError("Attach at least one SQL workspace, pick a Power BI Semantic Model / Workspace group, attach a local code repo, or open a local PBIP / .SemanticModel folder to trace.");
      return;
    }

    const seq = ++reqSeqRef.current;
    setLoading(true);
    setError(null);
    try {
      const g = await invoke<E2eLineageGraph>("dax_e2e_lineage", {
        profile: effTmdl || effMultiPbi.length > 0 ? null : effPbiConn,
        database: effTmdl || effMultiPbi.length > 0 ? null : effPbiDb || effPbiConn?.database || null,
        pbiSources:
          effTmdl || effMultiPbi.length === 0
            ? null
            : effMultiPbi.map((c) => ({ profile: c, database: "__ALL__" })),
        tmdlPath: effTmdl || null,
        reportPath: effReport || null,
        sqlSources: effSources.map((s) => ({ profile: s.profile, database: s.database })),
        sqlMaxObjects: 80,
        focusNode: effFocus.trim() ? effFocus.trim() : null,
        includeLiveReports: effLiveReports,
        includeUpstreamCode: effUpstreamCode,
        forceRefreshCache: !!opts?.forceRefreshCache,
        repoPath: effRepo || null,
        autoAttachSql: effAutoAttachSql,
      });
      if (!mountedRef.current || seq !== reqSeqRef.current) return;
      setGraph(g);
      setColumnSpotlightSeed(null);
      setOutOfFocusVisual(null);
      setHasPendingChanges(false);
      if (!effFocus.trim()) {
        setAllNodeChoices(
          g.nodes.map((n) => ({ id: n.id, label: n.label, stage: n.stage, subtitle: n.subtitle }))
        );
      }
      setSelectedNodeId(g.focus_node ?? null);
    } catch (e) {
      if (!mountedRef.current || seq !== reqSeqRef.current) return;
      setError(String(e));
    } finally {
      if (mountedRef.current && seq === reqSeqRef.current) setLoading(false);
    }
  };

  const handleReauthAndRetry = async (conn: ConnectionProfile) => {
    setReauthBusyId(conn.id);
    onToast(`Signing in to ${conn.name}...`);
    try {
      const msg = await invoke<string>("reauthenticate_connection", { profile: conn });
      if (!mountedRef.current) return;
      onToast(msg);
      await runTrace({ forceRefreshCache: true });
    } catch (e) {
      if (mountedRef.current) onToast(`Sign-in failed: ${String(e)}`);
    } finally {
      if (mountedRef.current) setReauthBusyId(null);
    }
  };

  // Auto-run immediately when opened via One-Click "Trace Model End-to-End (Auto-Attach SQL)"
  const autoRanRef = useRef(false);
  useEffect(() => {
    if (initialAutoAttachSql && !autoRanRef.current && initialPbiProfile) {
      autoRanRef.current = true;
      void runTrace({
        overridePbiConn: initialPbiProfile,
        overridePbiDb: initialPbiDatabase || initialPbiProfile.database || "",
        overrideLiveReports: true,
        overrideUpstreamCode: true,
        overrideAutoAttachSql: true,
      });
    }
  }, [initialAutoAttachSql]);

  const handleAddSqlSource = (explicitDb?: string) => {
    if (!draftSqlConn) return;
    if (sqlSources.length >= 16) {
      onToast("Maximum 16 upstream SQL sources reached.");
      return;
    }
    const db = (explicitDb ?? draftSqlDb ?? draftSqlConn.database ?? "").trim();
    const key = `${draftSqlConn.id}::${db.toLowerCase()}`;
    if (sqlSources.some((s) => s.key === key)) {
      onToast(`${draftSqlConn.name}${db ? ` · ${db}` : ""} is already attached.`);
      return;
    }
    const item: SqlSourceItem = { key, profile: draftSqlConn, database: db };
    // Smart medallion ordering: place Bronze/Raw/Landing/Mirror sources BEFORE Silver/Gold automatically
    const tag = `${draftSqlConn.name} ${db}`.toLowerCase();
    const isBronze = /\b(bronze|raw|landing|staging|src|source|erp|mirror)\b/.test(tag);
    const next = isBronze && sqlSources.length > 0 ? [item, ...sqlSources] : [...sqlSources, item];
    setSqlSources(next);
    setShowAddSqlPicker(false);
    if (graph) setHasPendingChanges(true);
  };

  const handleMoveSqlSource = (index: number, delta: -1 | 1) => {
    const target = index + delta;
    if (target < 0 || target >= sqlSources.length) return;
    const next = [...sqlSources];
    const [moved] = next.splice(index, 1);
    next.splice(target, 0, moved);
    setSqlSources(next);
    if (graph) setHasPendingChanges(true);
  };

  const handleRemoveSqlSource = (key: string) => {
    const next = sqlSources.filter((s) => s.key !== key);
    setSqlSources(next);
    if (graph) setHasPendingChanges(true);
  };

  const handleBrowsePbip = async () => {
    const picked = await open({
      directory: true,
      multiple: false,
      title: "Select PBIP Project Folder or .SemanticModel Folder",
    });
    if (typeof picked === "string" && picked.trim()) {
      setTmdlPath(picked);
      setFocusNode("");
      setAllNodeChoices([]);
      if (graph) setHasPendingChanges(true);
    }
  };

  const handleBrowseReport = async (pickPbix = false) => {
    const picked = await open(
      pickPbix
        ? {
            directory: false,
            multiple: false,
            filters: [{ name: "Power BI Report (.pbix)", extensions: ["pbix"] }],
            title: "Select Power BI .pbix File",
          }
        : {
            directory: true,
            multiple: false,
            title: "Select Power BI .Report Folder (PBIR or classic report.json)",
          }
    );
    if (typeof picked === "string" && picked.trim()) {
      setReportPath(picked);
      if (graph) setHasPendingChanges(true);
    }
  };

  const handleBrowseRepo = async () => {
    const picked = await open({
      directory: true,
      multiple: false,
      title: "Select Local Git Repo Folder (.ipynb, .py PySpark/DLT, .sql dbt/scripts)",
    });
    if (typeof picked === "string" && picked.trim()) {
      setRepoPath(picked);
      if (graph) setHasPendingChanges(true);
    }
  };

  const handleExportHtmlPack = async () => {
    if (!graph) return;
    try {
      const slugName = (graph.model_name || "lineage")
        .replace(/[^a-zA-Z0-9_-]+/g, "_")
        .slice(0, 48);
      const outPath = await save({
        defaultPath: `${slugName}_lineage_pack.html`,
        filters: [{ name: "Interactive HTML Lineage Pack", extensions: ["html"] }],
        title: "Save Shareable Offline Interactive HTML Lineage & Audit Pack",
      });
      if (!outPath) return;
      const bytes = await invoke<number>("dax_export_e2e_html_pack", {
        graph,
        outputPath: outPath,
      });
      onToast(`Saved Offline Interactive HTML Lineage Pack (${Math.round(bytes / 1024)} KB).`);
    } catch (e) {
      onToast(`HTML export failed: ${String(e)}`);
    }
  };

  const toggleStageCollapse = (stage: string) => {
    setCollapsedStages((prev) => {
      const next = new Set(prev);
      if (next.has(stage)) next.delete(stage);
      else next.add(stage);
      return next;
    });
  };

  // Stage-aligned multi-hop SVG layout with Stage Collapsing (60fps on 500+ nodes!)
  const layout = useMemo(() => {
    if (!graph || graph.nodes.length === 0) {
      return {
        nodes: [] as PositionedE2eNode[],
        bands: [] as StageBand[],
        collapsedStageMap: new Map<string, string>(),
        width: 900,
        height: 440,
      };
    }

    const nodeW = 204;
    const nodeH = 60;
    const colGap = 248;
    const rowGap = 74;
    const padX = 24;
    const headerH = 44;
    const padY = 18;

    const visibleIds = new Set(graph.nodes.map((n) => n.id));
    const nodeById = new Map(graph.nodes.map((n) => [n.id, n]));
    const predsByStage = new Map<string, string[]>();
    for (const e of graph.edges) {
      if (!visibleIds.has(e.from_id) || !visibleIds.has(e.to_id) || e.from_id === e.to_id) continue;
      if (e.edge_type === "sql_fk" || e.edge_type === "visual_binding") continue;
      const a = nodeById.get(e.from_id);
      const b = nodeById.get(e.to_id);
      if (a && b && a.stage === b.stage) {
        const arr = predsByStage.get(b.id) ?? [];
        if (!arr.includes(a.id)) arr.push(a.id);
        predsByStage.set(b.id, arr);
      }
    }

    const positioned: PositionedE2eNode[] = [];
    const bands: StageBand[] = [];
    const collapsedStageMap = new Map<string, string>();
    let globalColIdx = 0;
    let maxRows = 1;

    // Helper to extract database/lakehouse label from sql_table subtitles:
    // - Single DB covering >= 90% of the lane -> returns that DB name (e.g. "Bronze" or "SilverLakehouse")
    // - Mixed DBs including Bronze -> returns "BRONZE / SOURCE" so Bronze isn't hidden under a Silver header
    // - Mixed non-Bronze DBs -> returns null (falls back to "UPSTREAM / INPUT TABLES" or "TABLES · HOP N")
    const inferDbLabel = (list: E2eLineageNode[]): string | null => {
      const counts = new Map<string, number>();
      for (const n of list) {
        const parts = (n.subtitle || "").split("·").map((p) => p.trim()).filter(Boolean);
        const cand = parts.length >= 2 ? parts[1] : "";
        const dbName = cand.split(".")[0]?.trim() ?? "";
        if (dbName && !/^(upstream|downstream|focus|model|table|view)$/i.test(dbName)) {
          counts.set(dbName, (counts.get(dbName) ?? 0) + 1);
        }
      }
      if (counts.size === 0) return null;
      let best: string | null = null;
      let bestCnt = 0;
      for (const [db, cnt] of counts.entries()) {
        if (cnt > bestCnt) {
          best = db;
          bestCnt = cnt;
        }
      }
      if (best && bestCnt >= Math.max(1, Math.ceil(list.length * 0.9))) {
        return best;
      }
      const hasBronze = Array.from(counts.keys()).some((k) => /bronze|raw|landing/i.test(k));
      if (hasBronze) {
        return "BRONZE / SOURCE";
      }
      return null;
    };

    const sortLaneNodes = (list: E2eLineageNode[]) => {
      list.sort((a, b) => {
        const fa = a.role === "focus" ? -1 : 0;
        const fb = b.role === "focus" ? -1 : 0;
        if (fa !== fb) return fa - fb;
        const da = b.upstream_count + b.downstream_count - (a.upstream_count + a.downstream_count);
        if (da !== 0) return da;
        return a.label.localeCompare(b.label);
      });
    };

    const emitSingleBand = (bandKey: string, stage: string, label: string, list: E2eLineageNode[]) => {
      if (list.length === 0) return;
      if (collapsedStages.has(bandKey)) {
        const synId = `__collapsed__:${bandKey}`;
        for (const sn of list) collapsedStageMap.set(sn.id, synId);
        const synNode: E2eLineageNode = {
          id: synId,
          stage,
          label: `${list.length} ${STAGE_META[stage]?.short ?? stage}(s)`,
          subtitle: "Collapsed lane · Click to expand",
          engine: list[0]?.engine ?? "sql",
          role: "model",
          depth: 0,
          upstream_count: list.reduce((a, b) => a + b.upstream_count, 0),
          downstream_count: list.reduce((a, b) => a + b.downstream_count, 0),
          detail_code: "",
          metadata: [],
        };
        positioned.push({
          node: synNode,
          x: padX + globalColIdx * colGap,
          y: headerH + padY,
          w: nodeW,
          h: nodeH,
          collapsedCount: list.length,
        });
        bands.push({
          key: bandKey,
          stage,
          label,
          x: padX + globalColIdx * colGap - 12,
          width: nodeW + 24,
          count: list.length,
          collapsed: true,
        });
        globalColIdx++;
        return;
      }

      sortLaneNodes(list);
      maxRows = Math.max(maxRows, list.length);
      list.forEach((node, rowIdx) => {
        positioned.push({
          node,
          x: padX + globalColIdx * colGap,
          y: headerH + padY + rowIdx * rowGap,
          w: nodeW,
          h: nodeH,
        });
      });
      bands.push({
        key: bandKey,
        stage,
        label,
        x: padX + globalColIdx * colGap - 12,
        width: nodeW + 24,
        count: list.length,
        collapsed: false,
      });
      globalColIdx++;
    };

    // 1. Source Systems swim lane (always leftmost if present)
    const sourceSystemNodes = graph.nodes.filter((n) => n.stage === "source_system");
    if (sourceSystemNodes.length > 0) {
      emitSingleBand("source_system", "source_system", STAGE_META.source_system.title, [...sourceSystemNodes]);
    }

    // 2. Medallion Ingestion Zone (Notebooks/Pipelines/Procs <-> Tables/Lakehouses):
    //    Give EVERY hop its own dedicated left-to-right swim lane (e.g. Bronze Notebook -> Bronze Tables -> Silver Notebook -> Silver Tables)!
    const medallionNodes = graph.nodes.filter((n) => n.stage === "upstream_code" || n.stage === "sql_table");
    if (medallionNodes.length > 0) {
      const medIds = new Set(medallionNodes.map((n) => n.id));
      const medPreds = new Map<string, string[]>();
      const medSuccs = new Map<string, string[]>();
      const medHasOut = new Set<string>();
      const pairSet = new Set<string>();
      for (const e of graph.edges) {
        if (!medIds.has(e.from_id) || !medIds.has(e.to_id) || e.from_id === e.to_id) continue;
        if (e.edge_type === "sql_fk" || e.edge_type === "visual_binding") continue;
        pairSet.add(`${e.from_id}->${e.to_id}`);
      }
      for (const e of graph.edges) {
        if (!medIds.has(e.from_id) || !medIds.has(e.to_id) || e.from_id === e.to_id) continue;
        if (e.edge_type === "sql_fk" || e.edge_type === "visual_binding") continue;
        // Skip direct 2-cycles so layout always terminates cleanly
        if (pairSet.has(`${e.to_id}->${e.from_id}`)) continue;
        const pArr = medPreds.get(e.to_id) ?? [];
        if (!pArr.includes(e.from_id)) pArr.push(e.from_id);
        medPreds.set(e.to_id, pArr);
        const sArr = medSuccs.get(e.from_id) ?? [];
        if (!sArr.includes(e.to_id)) sArr.push(e.to_id);
        medSuccs.set(e.from_id, sArr);
        medHasOut.add(e.from_id);
      }

      // Pass 1: ASAP longest-path topological rank
      const hop = new Map<string, number>();
      for (const n of medallionNodes) hop.set(n.id, 0);
      const maxPasses = Math.min(medallionNodes.length, 14);
      for (let p = 0; p < maxPasses; p++) {
        let changed = false;
        for (const n of medallionNodes) {
          const ps = medPreds.get(n.id);
          if (!ps) continue;
          let best = hop.get(n.id) ?? 0;
          for (const pid of ps) {
            const pr = hop.get(pid) ?? 0;
            if (pr + 1 > best) best = Math.min(13, pr + 1);
          }
          if (best !== (hop.get(n.id) ?? 0)) {
            hop.set(n.id, best);
            changed = true;
          }
        }
        if (!changed) break;
      }

      // Pass 2: Snap terminal SQL tables (feeding SQL Views / Model) strictly right of all notebooks
      let maxTableHop = 0;
      let maxCodeHop = -1;
      for (const n of medallionNodes) {
        if (n.stage === "sql_table") {
          maxTableHop = Math.max(maxTableHop, hop.get(n.id) ?? 0);
        } else if (n.stage === "upstream_code") {
          maxCodeHop = Math.max(maxCodeHop, hop.get(n.id) ?? 0);
        }
      }
      const terminalTableHop = Math.max(maxTableHop, maxCodeHop + 1);
      for (const n of medallionNodes) {
        if (n.stage === "sql_table" && !medHasOut.has(n.id)) {
          hop.set(n.id, terminalTableHop);
        } else if (n.stage === "upstream_code" && !medHasOut.has(n.id)) {
          hop.set(n.id, Math.max(hop.get(n.id) ?? 0, terminalTableHop - 1));
        }
      }

      // Pass 3: ALAP (As-Late-As-Possible) pull-right so isolated source tables & parallel branches
      // align right next to the notebooks that consume them — shorter arrows & fewer empty columns!
      for (let p = 0; p < maxPasses; p++) {
        let changed = false;
        for (const n of medallionNodes) {
          const ss = medSuccs.get(n.id);
          if (!ss || ss.length === 0) continue;
          let minSucc = Infinity;
          for (const sid of ss) {
            const sr = hop.get(sid) ?? 0;
            if (sr < minSucc) minSucc = sr;
          }
          const targetHop = minSucc - 1;
          const curHop = hop.get(n.id) ?? 0;
          if (targetHop > curHop && Number.isFinite(targetHop)) {
            hop.set(n.id, targetHop);
            changed = true;
          }
        }
        if (!changed) break;
      }

      const distinctHops = Array.from(new Set(medallionNodes.map((n) => hop.get(n.id) ?? 0))).sort((a, b) => a - b);
      const rawLaneSpecs: { stage: "upstream_code" | "sql_table"; hopNum: number; nodes: E2eLineageNode[] }[] = [];
      for (const h of distinctHops) {
        const codes = medallionNodes.filter((n) => n.stage === "upstream_code" && (hop.get(n.id) ?? 0) === h);
        const tables = medallionNodes.filter((n) => n.stage === "sql_table" && (hop.get(n.id) ?? 0) === h);
        if (codes.length > 0) rawLaneSpecs.push({ stage: "upstream_code", hopNum: h, nodes: codes });
        if (tables.length > 0) rawLaneSpecs.push({ stage: "sql_table", hopNum: h, nodes: tables });
      }

      // Pass 4: Compact consecutive same-stage lanes whenever ZERO edges run between them
      const laneSpecs: { stage: "upstream_code" | "sql_table"; hopNum: number; nodes: E2eLineageNode[] }[] = [];
      for (const lane of rawLaneSpecs) {
        const prev = laneSpecs[laneSpecs.length - 1];
        if (prev && prev.stage === lane.stage) {
          const prevIds = new Set(prev.nodes.map((n) => n.id));
          const hasEdgeBetween = lane.nodes.some((n) =>
            (medPreds.get(n.id) ?? []).some((pid) => prevIds.has(pid))
          );
          if (!hasEdgeBetween) {
            prev.nodes.push(...lane.nodes);
            continue;
          }
        }
        laneSpecs.push({ stage: lane.stage, hopNum: lane.hopNum, nodes: [...lane.nodes] });
      }

      const codeLaneCount = laneSpecs.filter((l) => l.stage === "upstream_code").length;
      const tableLaneCount = laneSpecs.filter((l) => l.stage === "sql_table").length;
      const usedTableLabels = new Set<string>();
      let codeIdx = 0;
      let tableIdx = 0;
      for (const lane of laneSpecs) {
        if (lane.stage === "upstream_code") {
          codeIdx++;
          const lbl =
            codeLaneCount > 1
              ? `NOTEBOOKS / PROCS · HOP ${codeIdx}`
              : STAGE_META.upstream_code.title;
          emitSingleBand(`upstream_code:hop${codeIdx}`, "upstream_code", lbl, lane.nodes);
        } else {
          tableIdx++;
          const isLastTableLane = tableIdx === tableLaneCount;
          const dbLbl = inferDbLabel(lane.nodes);
          let lbl: string;
          if (tableLaneCount > 1) {
            if (dbLbl) {
              const suffix = !isLastTableLane && dbLbl !== "BRONZE / SOURCE" ? "INPUTS" : "TABLES";
              lbl = `${truncate(dbLbl.toUpperCase(), 20)} · ${suffix}`;
            } else {
              lbl = isLastTableLane ? "OUTPUT TABLES" : `UPSTREAM TABLES · HOP ${tableIdx}`;
            }
          } else {
            lbl =
              dbLbl && codeLaneCount > 0
                ? `${truncate(dbLbl.toUpperCase(), 20)} · TABLES`
                : STAGE_META.sql_table.title;
          }
          if (usedTableLabels.has(lbl)) {
            lbl = `${lbl} (${tableIdx})`;
          }
          usedTableLabels.add(lbl);
          emitSingleBand(`sql_table:hop${tableIdx}`, "sql_table", lbl, lane.nodes);
        }
      }
    }

    // 3. Downstream stages (SQL Views -> Model Tables -> DAX Measures -> Report Pages -> Report Visuals)
    for (const stage of STAGE_ORDER) {
      if (stage === "source_system" || stage === "upstream_code" || stage === "sql_table") continue;
      const stageNodes = graph.nodes.filter((n) => n.stage === stage);
      if (stageNodes.length === 0) continue;

      if (collapsedStages.has(stage)) {
        emitSingleBand(stage, stage, STAGE_META[stage]?.title ?? stage.toUpperCase(), [...stageNodes]);
        continue;
      }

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

      const subBuckets = new Map<number, E2eLineageNode[]>();
      for (const n of stageNodes) {
        const r = subRank.get(n.id) ?? 0;
        const arr = subBuckets.get(r) ?? [];
        arr.push(n);
        subBuckets.set(r, arr);
      }
      const subKeys = Array.from(subBuckets.keys()).sort((a, b) => a - b);
      const startCol = globalColIdx;

      for (const sk of subKeys) {
        const list = subBuckets.get(sk) ?? [];
        sortLaneNodes(list);
        maxRows = Math.max(maxRows, list.length);
        list.forEach((node, rowIdx) => {
          positioned.push({
            node,
            x: padX + globalColIdx * colGap,
            y: headerH + padY + rowIdx * rowGap,
            w: nodeW,
            h: nodeH,
          });
        });
        globalColIdx++;
      }

      const bandX = padX + startCol * colGap - 12;
      const spanCols = subKeys.length;
      const bandW = (spanCols - 1) * colGap + nodeW + 24;
      bands.push({
        key: stage,
        stage,
        label: STAGE_META[stage]?.title ?? stage.toUpperCase(),
        x: bandX,
        width: bandW,
        count: stageNodes.length,
        collapsed: false,
      });
    }

    const width = Math.max(880, padX * 2 + Math.max(0, globalColIdx - 1) * colGap + nodeW);
    const height = Math.max(440, headerH + padY * 2 + Math.max(0, maxRows - 1) * rowGap + nodeH);
    return { nodes: positioned, bands, collapsedStageMap, width, height };
  }, [graph, collapsedStages]);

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

  useEffect(() => {
    if (!graph || layout.nodes.length === 0) return;
    const availW = Math.max(640, (canvasRef.current?.clientWidth ?? 960) - 24);
    // Keep text comfortably readable on initial open (min 72%); users can click Fit or scroll-zoom for full bird's-eye view
    const fit = Math.min(1.05, Math.max(0.72, Number((availW / layout.width).toFixed(2))));
    setZoom(fit);
  }, [graph, layout.width, layout.nodes.length, setZoom]);

  // When maximizing, scale up to a comfortable readable size (>= 85%) to take advantage of the bigger screen
  const prevMaxRef = useRef(maximized);
  useEffect(() => {
    if (prevMaxRef.current === maximized) return;
    prevMaxRef.current = maximized;
    if (!graph || layout.nodes.length === 0) return;
    requestAnimationFrame(() => {
      const availW = Math.max(640, (canvasRef.current?.clientWidth ?? 960) - 24);
      const fitW = availW / layout.width;
      const target = maximized
        ? Math.min(1.15, Math.max(0.85, fitW))
        : Math.min(1.05, Math.max(0.72, fitW));
      setZoom(Number(target.toFixed(2)));
    });
  }, [maximized, graph, layout.width, layout.nodes.length, setZoom]);

  // Viewport culling tracker for smooth 60fps rendering on 500+ node graphs
  useEffect(() => {
    const el = canvasRef.current;
    if (!el) return;
    let rafId = 0;
    const syncVp = () => {
      rafId = 0;
      const z = Math.max(0.15, zoom);
      setViewport({
        left: el.scrollLeft / z,
        top: el.scrollTop / z,
        width: el.clientWidth / z,
        height: el.clientHeight / z,
      });
    };
    const onScroll = () => {
      if (!rafId) rafId = requestAnimationFrame(syncVp);
    };
    syncVp();
    el.addEventListener("scroll", onScroll, { passive: true });
    window.addEventListener("resize", onScroll);
    return () => {
      if (rafId) cancelAnimationFrame(rafId);
      el.removeEventListener("scroll", onScroll);
      window.removeEventListener("resize", onScroll);
    };
  }, [zoom, graph, maximized]);

  const posById = useMemo(() => {
    const m = new Map<string, PositionedE2eNode>();
    for (const pn of layout.nodes) m.set(pn.node.id, pn);
    return m;
  }, [layout.nodes]);

  const selectedNode = useMemo(
    () => graph?.nodes.find((n) => n.id === selectedNodeId) ?? null,
    [graph, selectedNodeId]
  );

  // Instant exact-chart Spotlight BFS: when a Measure is clicked, ONLY bound pages & exact bound charts glow!
  const spotlight = useMemo(() => {
    const empty = {
      active: false,
      upstream: new Set<string>(),
      downstream: new Set<string>(),
      touched: new Set<string>(),
    };
    if (!graph || !selectedNodeId) return empty;
    const nodeMap = new Map(graph.nodes.map((n) => [n.id, n]));
    const focusObj = nodeMap.get(selectedNodeId);
    if (!focusObj) return empty;

    const inAdj = new Map<string, string[]>();
    const outAdj = new Map<string, string[]>();
    const directVisSrc = new Map<string, string[]>();
    const visParentPage = new Map<string, string>();
    const fkNeighbors = new Set<string>();
    for (const e of graph.edges) {
      if (e.edge_type === "sql_fk") {
        if (e.from_id === selectedNodeId) fkNeighbors.add(e.to_id);
        if (e.to_id === selectedNodeId) fkNeighbors.add(e.from_id);
        continue;
      }
      if (e.edge_type === "visual_binding") {
        const arr = directVisSrc.get(e.to_id) ?? [];
        arr.push(e.from_id);
        directVisSrc.set(e.to_id, arr);
      }
      if (e.edge_type === "page_contains") {
        visParentPage.set(e.to_id, e.from_id);
      }
      const outs = outAdj.get(e.from_id) ?? [];
      outs.push(e.to_id);
      outAdj.set(e.from_id, outs);
      const ins = inAdj.get(e.to_id) ?? [];
      ins.push(e.from_id);
      inAdj.set(e.to_id, ins);
    }

    const upstream = new Set<string>();
    const qUp: string[] = [selectedNodeId];
    while (qUp.length > 0) {
      const cur = qUp.shift()!;
      const curStage = nodeMap.get(cur)?.stage;
      if (curStage === "report_visual") {
        const pg = visParentPage.get(cur);
        if (pg && pg !== selectedNodeId) upstream.add(pg);
        for (const prev of directVisSrc.get(cur) ?? []) {
          if (prev !== selectedNodeId && !upstream.has(prev)) {
            upstream.add(prev);
            qUp.push(prev);
          }
        }
        continue;
      }
      for (const prev of inAdj.get(cur) ?? []) {
        if (prev !== selectedNodeId && !upstream.has(prev)) {
          upstream.add(prev);
          qUp.push(prev);
        }
      }
    }

    const downstream = new Set<string>();
    const qDown: string[] = [selectedNodeId];
    while (qDown.length > 0) {
      const cur = qDown.shift()!;
      const curStage = nodeMap.get(cur)?.stage;
      if (curStage === "report_page" && focusObj.stage !== "report_page") continue;
      for (const nxt of outAdj.get(cur) ?? []) {
        if (nxt !== selectedNodeId && !downstream.has(nxt)) {
          downstream.add(nxt);
          qDown.push(nxt);
        }
      }
      if (curStage === "report_visual" && focusObj.stage !== "report_visual") {
        const pg = visParentPage.get(cur);
        if (pg && pg !== selectedNodeId) downstream.add(pg);
      }
    }

    const touched = new Set<string>([selectedNodeId, ...upstream, ...downstream, ...fkNeighbors]);
    return { active: true, upstream, downstream, touched };
  }, [graph, selectedNodeId]);

  // Pre-indexed O(1) column-lineage adjacency maps for instant O(V+E) Column Spotlight (M02)
  const colAdjacency = useMemo(() => {
    const incoming = new Map<string, { ce: ColumnLineageEdge; idx: number }[]>();
    const outgoing = new Map<string, { ce: ColumnLineageEdge; idx: number }[]>();
    const counts = new Map<string, number>();
    const allColEdges = graph?.column_lineage ?? [];
    for (let idx = 0; idx < allColEdges.length; idx++) {
      const ce = allColEdges[idx];
      const fk = `${ce.from_node_id}::${ce.from_column.toLowerCase()}`;
      const tk = `${ce.to_node_id}::${ce.to_column.toLowerCase()}`;
      const outArr = outgoing.get(fk);
      if (outArr) outArr.push({ ce, idx });
      else outgoing.set(fk, [{ ce, idx }]);
      const inArr = incoming.get(tk);
      if (inArr) inArr.push({ ce, idx });
      else incoming.set(tk, [{ ce, idx }]);
      counts.set(fk, (counts.get(fk) ?? 0) + 1);
      counts.set(tk, (counts.get(tk) ?? 0) + 1);
    }
    return { incoming, outgoing, counts };
  }, [graph?.column_lineage]);

  // v1.1.0 Column-Level End-to-End Lineage Spotlight BFS (SQL Table -> SQL View -> Model Column -> DAX Measure -> Report Visual)
  const columnSpotlight = useMemo(() => {
    const empty = {
      active: false,
      touchedNodes: new Set<string>(),
      litPairs: new Set<string>(),
      matchedColsByNode: new Map<string, Set<string>>(),
      chain: [] as ColumnLineageEdge[],
    };
    if (!graph || !columnSpotlightSeed) return empty;
    const seedNode = columnSpotlightSeed.nodeId;
    const seedCol = columnSpotlightSeed.columnName;
    const seedLow = seedCol.toLowerCase();
    const touchedNodes = new Set<string>([seedNode]);
    const litPairs = new Set<string>();
    const matchedColsByNode = new Map<string, Set<string>>([[seedNode, new Set([seedCol])]]);
    const chain: ColumnLineageEdge[] = [];
    const seenEdgeIdx = new Set<number>();

    const startKey = `${seedNode}::${seedLow}`;
    const qUp: string[] = [startKey];
    const seenUp = new Set<string>([startKey]);
    for (let head = 0; head < qUp.length; head++) {
      const curKey = qUp[head];
      for (const { ce, idx } of colAdjacency.incoming.get(curKey) ?? []) {
        if (!seenEdgeIdx.has(idx)) {
          seenEdgeIdx.add(idx);
          chain.push(ce);
        }
        touchedNodes.add(ce.from_node_id);
        litPairs.add(`${ce.from_node_id}->${ce.to_node_id}`);
        const s = matchedColsByNode.get(ce.from_node_id) ?? new Set<string>();
        s.add(ce.from_column);
        matchedColsByNode.set(ce.from_node_id, s);
        const k = `${ce.from_node_id}::${ce.from_column.toLowerCase()}`;
        if (!seenUp.has(k)) {
          seenUp.add(k);
          qUp.push(k);
        }
      }
    }

    const qDown: string[] = [startKey];
    const seenDown = new Set<string>([startKey]);
    for (let head = 0; head < qDown.length; head++) {
      const curKey = qDown[head];
      for (const { ce, idx } of colAdjacency.outgoing.get(curKey) ?? []) {
        if (!seenEdgeIdx.has(idx)) {
          seenEdgeIdx.add(idx);
          chain.push(ce);
        }
        touchedNodes.add(ce.to_node_id);
        litPairs.add(`${ce.from_node_id}->${ce.to_node_id}`);
        const s = matchedColsByNode.get(ce.to_node_id) ?? new Set<string>();
        s.add(ce.to_column);
        matchedColsByNode.set(ce.to_node_id, s);
        const k = `${ce.to_node_id}::${ce.to_column.toLowerCase()}`;
        if (!seenDown.has(k)) {
          seenDown.add(k);
          qDown.push(k);
        }
      }
    }

    // Also light parent Report Page of any matched Report Visual so Page -> Visual connects visually!
    const visParentPage = new Map<string, string>();
    for (const e of graph.edges) {
      if (e.edge_type === "page_contains") visParentPage.set(e.to_id, e.from_id);
    }
    for (const nid of Array.from(touchedNodes)) {
      const pg = visParentPage.get(nid);
      if (pg) {
        touchedNodes.add(pg);
        litPairs.add(`${pg}->${nid}`);
        for (const ce of chain) {
          if (ce.to_node_id === nid) {
            litPairs.add(`${ce.from_node_id}->${pg}`);
          }
        }
      }
    }

    return { active: true, touchedNodes, litPairs, matchedColsByNode, chain };
  }, [graph, columnSpotlightSeed, colAdjacency]);

  const colEdgeCountForNodeCol = colAdjacency.counts;

  const relevantReportPages = useMemo<ReportPageLayout[]>(() => {
    const pages = graph?.report_pages ?? [];
    if (!pages.length) return [];
    if (!selectedNode) return pages.slice(0, 2);
    return pages.filter((pg) => {
      if (pg.node_id === selectedNode.id) return true;
      if (spotlight.active && (spotlight.downstream.has(pg.node_id) || spotlight.upstream.has(pg.node_id))) {
        return true;
      }
      return pg.visuals.some((v) => v.node_id === selectedNode.id || spotlight.downstream.has(v.node_id));
    });
  }, [graph?.report_pages, selectedNode, spotlight]);

  const graphNodeIdSet = useMemo(() => new Set((graph?.nodes ?? []).map((n) => n.id)), [graph?.nodes]);

  const renderEdges = useMemo(() => {
    if (!graph) return [];
    const byKey = new Map<
      string,
      { fromId: string; toId: string; edgeType: string; label: string; origPairs: { from: string; to: string }[] }
    >();
    for (const e of graph.edges) {
      if (e.edge_type === "visual_binding") continue;
      const fromId = layout.collapsedStageMap.get(e.from_id) ?? e.from_id;
      const toId = layout.collapsedStageMap.get(e.to_id) ?? e.to_id;
      if (fromId === toId) continue;
      const k = `${fromId}->${toId}:${e.edge_type}`;
      const existing = byKey.get(k);
      if (existing) {
        existing.origPairs.push({ from: e.from_id, to: e.to_id });
      } else {
        byKey.set(k, {
          fromId,
          toId,
          edgeType: e.edge_type,
          label: e.label,
          origPairs: [{ from: e.from_id, to: e.to_id }],
        });
      }
    }
    return Array.from(byKey.values());
  }, [graph, layout.collapsedStageMap]);

  const culledNodes = useMemo(() => {
    if (layout.nodes.length <= 160) return layout.nodes;
    const pad = 340;
    const minX = viewport.left - pad;
    const maxX = viewport.left + viewport.width + pad;
    const minY = viewport.top - pad;
    const maxY = viewport.top + viewport.height + pad;
    return layout.nodes.filter(
      (pn) =>
        pn.node.id === selectedNodeId ||
        (pn.x + pn.w >= minX && pn.x <= maxX && pn.y + pn.h >= minY && pn.y <= maxY)
    );
  }, [layout.nodes, viewport, selectedNodeId]);

  const isEdgeLit = (fromId: string, toId: string, edgeType: string): boolean => {
    if (columnSpotlight.active) {
      return columnSpotlight.litPairs.has(`${fromId}->${toId}`);
    }
    if (!spotlight.active || !selectedNodeId) return true;
    if (edgeType === "sql_fk") {
      return fromId === selectedNodeId || toId === selectedNodeId;
    }
    const inUp =
      (fromId === selectedNodeId || spotlight.upstream.has(fromId)) &&
      (toId === selectedNodeId || spotlight.upstream.has(toId));
    const inDown =
      (fromId === selectedNodeId || spotlight.downstream.has(fromId)) &&
      (toId === selectedNodeId || spotlight.downstream.has(toId));
    return inUp || inDown;
  };

  const nodeStroke = (n: E2eLineageNode) => {
    if (n.role === "focus") return "var(--accent-sql)";
    if (n.role === "downstream") return "var(--accent-red)";
    if (n.role === "both") return "var(--accent-warn)";
    if (n.role === "upstream") return "var(--accent-green)";
    return STAGE_META[n.stage]?.accent ?? "var(--accent-sql)";
  };

  const [wrapDetailCode, setWrapDetailCode] = useState(true);
  const [inspectorTab, setInspectorTab] = useState<"code" | "details" | "wireframe">("code");
  const [descBoxMode, setDescBoxMode] = useState<"normal" | "expanded" | "minimized">("normal");
  const [codeBoxMode, setCodeBoxMode] = useState<"normal" | "expanded" | "minimized">("normal");
  const [colFilter, setColFilter] = useState("");
  const [expandedColIdx, setExpandedColIdx] = useState<Record<number, boolean>>({});

  useEffect(() => {
    setColFilter("");
    setExpandedColIdx({});
    setDescBoxMode("normal");
    setCodeBoxMode("normal");
    if (selectedNode) {
      if ((selectedNode.stage === "report_page" || selectedNode.stage === "report_visual") && relevantReportPages.length > 0) {
        setInspectorTab("wireframe");
      } else if (selectedNode.detail_code) {
        setInspectorTab("code");
      } else if (selectedNode.metadata.length > 0) {
        setInspectorTab("details");
      } else if (relevantReportPages.length > 0) {
        setInspectorTab("wireframe");
      } else {
        setInspectorTab("code");
      }
    }
  }, [selectedNode?.id]);

  const effectiveInspectorTab: "code" | "details" | "wireframe" = !selectedNode
    ? "code"
    : inspectorTab === "wireframe" && relevantReportPages.length > 0
    ? "wireframe"
    : inspectorTab === "code" && selectedNode.detail_code
    ? "code"
    : inspectorTab === "details" && selectedNode.metadata.length > 0
    ? "details"
    : selectedNode.detail_code
    ? "code"
    : selectedNode.metadata.length > 0
    ? "details"
    : relevantReportPages.length > 0
    ? "wireframe"
    : "code";

  const formattedDetailCode = useMemo(() => {
    if (!selectedNode?.detail_code) return "";
    if (selectedNode.stage === "pbi_table" && /\blet\b/i.test(selectedNode.detail_code)) {
      return formatPowerQueryM(selectedNode.detail_code);
    }
    return selectedNode.detail_code;
  }, [selectedNode?.id, selectedNode?.stage, selectedNode?.detail_code]);

  const resolveMeasureTarget = (node: E2eLineageNode) => {
    const rawName = node.label.replace(/^\[/, "").replace(/\]$/, "");
    const parts = (node.subtitle || "").split(" · ").map((s) => s.trim()).filter(Boolean);
    let targetModel = pbiDb && pbiDb !== "__ALL__" ? pbiDb : graph?.model_name || "";
    let tableName = "";
    if (parts.length >= 2) {
      targetModel = parts[0];
      tableName = parts[1];
    } else if (parts.length === 1) {
      tableName = parts[0];
    }
    const suffix = `:${rawName}`;
    if (
      parts.length < 2 &&
      node.id.startsWith("measure:") &&
      node.id.endsWith(suffix) &&
      node.id.length > "measure:".length + suffix.length
    ) {
      targetModel = node.id.slice("measure:".length, node.id.length - suffix.length);
    }
    let targetPbiConn: ConnectionProfile | null = selectedPbiConn;
    if (targetModel.includes(" / ")) {
      const slashIdx = targetModel.indexOf(" / ");
      const wsName = targetModel.slice(0, slashIdx).trim();
      const realModel = targetModel.slice(slashIdx + 3).trim();
      const foundWs = pbiConns.find((c) => c.name.toLowerCase() === wsName.toLowerCase());
      if (foundWs) targetPbiConn = foundWs;
      if (realModel) targetModel = realModel;
    }
    if (!targetPbiConn) {
      targetPbiConn = selectedPbiGroupConns[0] || pbiConns[0] || null;
    }
    return { rawName, tableName, targetModel, targetPbiConn };
  };

  const openOrRunNode = (node: E2eLineageNode, autoRun: boolean) => {
    if (!onOpenCode) return;
    if (node.stage === "dax_measure") {
      const { rawName, tableName, targetModel, targetPbiConn } = resolveMeasureTarget(node);
      const expr = (node.detail_code || "").trim();
      const safeMeasure = rawName.replace(/\]/g, "]]");
      const safeLabel = rawName.replace(/"/g, '""');
      const safeTable = (tableName || "Measures").replace(/'/g, "''");
      const daxQuery = expr
        ? `DEFINE\n    MEASURE '${safeTable}'[${safeMeasure}] =\n        ${expr.replace(/\n/g, "\n        ")}\n\nEVALUATE\n    ROW("${safeLabel}", [${safeMeasure}])\n`
        : `EVALUATE\n    ROW("${safeLabel}", [${safeMeasure}])\n`;
      onOpenCode(daxQuery, `${rawName}.dax`, true, {
        conn: targetPbiConn,
        database: targetModel || targetPbiConn?.database || "",
        autoRun,
      });
      return;
    }

    if (node.stage === "sql_view" || node.stage === "sql_table") {
      const subAfterDot = (node.subtitle || "").includes(" · ")
        ? node.subtitle.split(" · ").slice(1).join(" · ").trim()
        : "";
      const cleanedSub = subAfterDot.replace(/\s*\(Cross-Workspace\)\s*$/i, "").trim();
      const subParts = cleanedSub.split(".");
      const dbHint = subParts[0]?.trim() || "";
      const schemaHint = (subParts[1] || "").replace(/\s*\(Cross-Workspace\)\s*$/i, "").trim();
      const matchedSrc = dbHint
        ? sqlSources.find(
            (s) => (s.database || s.profile.database || s.profile.name || "").toLowerCase() === dbHint.toLowerCase()
          )
        : sqlSources[0];
      let targetConn: ConnectionProfile | null = matchedSrc?.profile ?? null;
      if (!targetConn && (sqlSources.length === 0 || (graph?.auto_attached_sql_sources?.length ?? 0) > 0)) {
        const engHint = (node.engine || "").toLowerCase();
        targetConn =
          sqlConns.find(
            (c) =>
              dbHint &&
              (c.database || "").toLowerCase() === dbHint.toLowerCase() &&
              (!engHint || c.engine.toLowerCase() === engHint)
          ) ??
          sqlConns.find((c) => dbHint && (c.database || "").toLowerCase() === dbHint.toLowerCase()) ??
          sqlConns.find((c) => engHint && c.engine.toLowerCase() === engHint) ??
          null;
      }
      const targetDb = matchedSrc?.database || dbHint || targetConn?.database || "";
      const cleanName = node.label.trim();
      const canAutoRunSql = !!targetConn && targetConn.engine !== "power_bi";
      const sqlText = autoRun
        ? targetConn && (targetConn.engine === "sql_server" || targetConn.engine === "fabric")
          ? `SELECT TOP 100 *\nFROM ${schemaHint ? `[${schemaHint}].[${cleanName}]` : `[${cleanName}]`};\n`
          : `SELECT *\nFROM ${schemaHint ? `${schemaHint}.${cleanName}` : cleanName}\nLIMIT 100;\n`
        : node.detail_code || `SELECT *\nFROM ${schemaHint ? `${schemaHint}.${cleanName}` : cleanName}\nLIMIT 100;\n`;
      onOpenCode(sqlText, `${cleanName}.sql`, false, {
        conn: targetConn,
        database: targetDb,
        autoRun: autoRun && canAutoRunSql,
      });
      return;
    }

    onOpenCode(
      node.detail_code,
      `${node.label.replace(/[\[\]]/g, "")}.sql`,
      false,
      { autoRun: false }
    );
  };

  const copyMermaid = async () => {
    if (!graph) return;
    try {
      await navigator.clipboard.writeText(graph.mermaid);
      onToast("Copied End-to-End Mermaid flowchart to clipboard.");
    } catch (e) {
      onToast(`Copy failed: ${String(e)}`);
    }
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
            ...headerChromeStyle,
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 8, minWidth: 0 }}>
            <Workflow size={16} style={{ color: "var(--accent-sql)", flexShrink: 0 }} />
            <span style={{ fontWeight: 700, fontSize: 13.5, whiteSpace: "nowrap" }}>
              End-to-End Cross-Stack Data Lineage
            </span>
            {graph && (
              <span
                className="badge"
                title={graph.title}
                style={{ maxWidth: 340, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}
              >
                {graph.title}
              </span>
            )}
          </div>

          <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
            <button
              className="btn"
              onClick={() => void handleBrowsePbip()}
              title="Open a local Git PBIP folder or .SemanticModel folder (auto-discovers sibling .Report)"
            >
              <FileCode2 size={12} /> PBIP / TMDL
            </button>
            <button
              className="btn"
              onClick={() => void handleBrowseReport(false)}
              title="Attach a Power BI .Report folder (PBIR or classic report.json)"
            >
              <FolderOpen size={12} /> {reportPath ? "Report Attached" : ".Report"}
            </button>
            <button
              className="btn"
              onClick={() => void handleBrowseReport(true)}
              title="Attach a Power BI Desktop .pbix file directly (parses Report/Layout in memory)"
            >
              .pbix
            </button>
            <button
              className="btn"
              onClick={() => void handleBrowseRepo()}
              title="Attach a local Git repo folder (.ipynb, .py PySpark/DLT, .sql dbt/scripts, pipeline-content.json)"
            >
              <GitBranch size={12} /> {repoPath ? "Repo Attached" : "Attach Repo"}
            </button>
            <button
              className="btn"
              onClick={zoomOut}
              title="Zoom out (or scroll down)"
            >
              <ZoomOut size={12} />
            </button>
            <button
              className="btn"
              onClick={zoomIn}
              title="Zoom in (or scroll up)"
            >
              <ZoomIn size={12} />
            </button>
            <button
              className="btn"
              onClick={() => fitToView(1.15)}
              title="Fit full stack to view"
            >
              <Maximize2 size={12} />
            </button>
            <button className="btn" onClick={() => void copyMermaid()} disabled={!graph}>
              <Copy size={12} /> Mermaid
            </button>
            <button
              className="btn"
              onClick={() => void handleExportHtmlPack()}
              disabled={!graph}
              title="Save a 100% offline shareable Interactive HTML Lineage & Audit Pack"
            >
              <Download size={12} /> HTML Pack
            </button>
            {loading ? (
              <button
                className="btn"
                onClick={cancelTrace}
                style={{
                  borderColor: "var(--accent-red)",
                  color: "var(--accent-red)",
                  background: "rgba(239, 68, 68, 0.10)",
                  fontWeight: 600,
                }}
                title="Cancel the active End-to-End trace immediately"
              >
                <X size={12} /> Cancel ({elapsedSec}s)
              </button>
            ) : (
              <button
                className="btn btn-primary"
                onClick={() => void runTrace()}
                disabled={!tmdlPath && !selectedPbiConn && selectedPbiGroupConns.length === 0 && sqlSources.length === 0 && !repoPath}
                title="Run End-to-End Cross-Stack Lineage trace across all attached workspaces"
              >
                <Play size={12} />
                {hasPendingChanges ? "Run Trace •" : "Run Trace"}
              </button>
            )}
            <button
              className="btn btn-ghost"
              onClick={toggleMaximize}
              style={{ padding: "0 6px" }}
              title={maximized ? "Restore window size" : "Maximize window"}
              aria-label={maximized ? "Restore window size" : "Maximize window"}
            >
              {maximized ? <Minimize2 size={14} /> : <Maximize size={14} />}
            </button>
            <button
              className="btn btn-ghost"
              onClick={onClose}
              style={{ padding: "0 6px" }}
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
            gap: 8,
            padding: "12px 18px 16px",
          }}
        >
          {/* Multi-Workspace SQL Upstream Sources + Semantic Model / PBIP + Focus Blast Radius */}
          <div
            style={{
              display: "flex",
              flexDirection: "column",
              gap: 6,
              padding: "8px 10px",
              borderRadius: 8,
              background: "var(--bg-elevated)",
              border: "1px solid var(--border)",
            }}
          >
            <div style={{ display: "flex", alignItems: "center", gap: 7, flexWrap: "wrap" }}>
              {/* Active SQL Sources (what you see here is EXACTLY what gets traced!) */}
              <div style={{ display: "flex", alignItems: "center", gap: 5, flexWrap: "wrap" }}>
                <Database size={12} color="var(--accent-sql)" />
                {sqlSources.length === 0 ? (
                  <span style={{ fontSize: 11.5, color: "var(--text-muted)" }}>No SQL attached</span>
                ) : (
                  sqlSources.map((s, idx) => (
                    <React.Fragment key={s.key}>
                      {idx > 0 && (
                        <span style={{ color: "var(--text-muted)", fontWeight: 700, fontSize: 11 }}>→</span>
                      )}
                      <span
                        title={`${s.profile.engine.toUpperCase()} · ${s.profile.name}${s.database ? ` · ${s.database}` : ""}`}
                        style={{
                          display: "inline-flex",
                          alignItems: "center",
                          gap: 4,
                          height: 27,
                          padding: "0 8px",
                          borderRadius: 6,
                          border: "1px solid var(--accent-sql)",
                          background: "var(--bg-surface)",
                          color: "var(--text-primary)",
                          fontSize: 11.5,
                        }}
                      >
                        {sqlSources.length > 1 && idx > 0 && (
                          <button
                            type="button"
                            onClick={() => handleMoveSqlSource(idx, -1)}
                            style={{
                              border: "none",
                              background: "transparent",
                              color: "var(--text-muted)",
                              cursor: "pointer",
                              padding: "0 1px",
                              fontSize: 12,
                              lineHeight: 1,
                            }}
                            title="Move upstream (earlier in chain)"
                          >
                            ‹
                          </button>
                        )}
                        <strong style={{ color: "var(--accent-sql)", fontSize: 10.5 }}>
                          {s.profile.engine.toUpperCase()}
                        </strong>
                        <span style={{ maxWidth: 190, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                          {s.database || s.profile.name}
                        </span>
                        {sqlSources.length > 1 && idx < sqlSources.length - 1 && (
                          <button
                            type="button"
                            onClick={() => handleMoveSqlSource(idx, 1)}
                            style={{
                              border: "none",
                              background: "transparent",
                              color: "var(--text-muted)",
                              cursor: "pointer",
                              padding: "0 1px",
                              fontSize: 12,
                              lineHeight: 1,
                            }}
                            title="Move downstream (later in chain)"
                          >
                            ›
                          </button>
                        )}
                        <button
                          type="button"
                          onClick={() => handleRemoveSqlSource(s.key)}
                          style={{
                            border: "none",
                            background: "transparent",
                            color: "var(--text-muted)",
                            cursor: "pointer",
                            padding: 0,
                            display: "inline-flex",
                          }}
                          title="Remove SQL source"
                          aria-label={`Remove ${s.database || s.profile.name}`}
                        >
                          <X size={11} />
                        </button>
                      </span>
                    </React.Fragment>
                  ))
                )}
                {sqlConns.length > 0 && (
                  <button
                    type="button"
                    className="btn"
                    style={{
                      height: 27,
                      fontSize: 11,
                      padding: "0 8px",
                      borderStyle: showAddSqlPicker ? "solid" : "dashed",
                    }}
                    onClick={() => setShowAddSqlPicker((v) => !v)}
                    disabled={loading}
                    title="Attach another SQL Lakehouse / Warehouse / Database (supports multi-workspace Bronze → Silver → Gold)"
                  >
                    <Plus size={11} /> Add SQL
                  </button>
                )}
              </div>

              <span style={{ color: "var(--text-muted)", fontSize: 12, fontWeight: 700 }}>→</span>

              {/* Semantic Model (Live PBI or Offline PBIP/TMDL) */}
              {tmdlPath ? (
                <div style={{ display: "flex", alignItems: "center", gap: 5 }}>
                  <span className="badge badge-power_bi" title={tmdlPath}>
                    PBIP/TMDL: {tmdlPath.split(/[\\/]/).pop()}
                  </span>
                  {pbiConns.length > 0 && (
                    <button
                      className="btn"
                      style={{ height: 26, fontSize: 11, padding: "0 8px" }}
                      onClick={() => {
                        setTmdlPath(null);
                        setFocusNode("");
                        setAllNodeChoices([]);
                        if (graph) setHasPendingChanges(true);
                      }}
                    >
                      Use Live PBI
                    </button>
                  )}
                </div>
              ) : (
                <div style={{ display: "flex", alignItems: "center", gap: 5 }}>
                  <select
                    className="select-input"
                    style={{ width: 215, height: 27, fontSize: 11.5 }}
                    value={pbiConnId}
                    title={
                      pbiConnId === "__ALL_WS__"
                        ? `All ${pbiConns.length} Power BI Workspaces`
                        : pbiConnId.startsWith("__GROUP__:")
                        ? `All Power BI Workspaces in folder "${pbiConnId.slice("__GROUP__:".length)}"`
                        : selectedPbiConn?.name || "Select Power BI Workspace"
                    }
                    onChange={(e) => {
                      const nid = e.target.value;
                      setPbiConnId(nid);
                      if (nid === "__ALL_WS__" || nid.startsWith("__GROUP__:")) {
                        setPbiDb("__ALL__");
                      } else {
                        const nc = nid ? pbiConns.find((c) => c.id === nid) ?? null : null;
                        setPbiDb(nc?.database || "");
                      }
                      // Preserve SQL view/table focus when switching Power BI models!
                      if (/^(measure:|pbi_table:|visual:|page:)/i.test(focusNode)) {
                        setFocusNode("");
                      }
                      setAllNodeChoices([]);
                      if (graph) setHasPendingChanges(true);
                    }}
                  >
                    <option value="">(None — SQL Workspaces Only)</option>
                    {pbiConns.length > 1 && (
                      <option value="__ALL_WS__">★ All Power BI Workspaces ({pbiConns.length})</option>
                    )}
                    {pbiFolderGroups.map(([grp, list]) => (
                      <option key={`grp:${grp}`} value={`__GROUP__:${grp}`}>
                        ★ All in Folder: {grp} ({list.length})
                      </option>
                    ))}
                    {pbiConns.map((c) => (
                      <option key={c.id} value={c.id}>
                        [PBI] {c.name}
                      </option>
                    ))}
                  </select>
                  {isMultiPbiWs ? (
                    <span
                      className="badge badge-power_bi"
                      style={{ height: 27, display: "inline-flex", alignItems: "center", fontSize: 11 }}
                      title={selectedPbiGroupConns.map((c) => c.name).join(", ")}
                    >
                      All Models · {selectedPbiGroupConns.length} WS
                    </span>
                  ) : selectedPbiConn && pbiDbs.length > 0 ? (
                    <select
                      className="select-input"
                      style={{ width: 170, height: 27, fontSize: 11.5 }}
                      value={pbiDb}
                      title={pbiDb === "__ALL__" ? `All Models in ${selectedPbiConn.name}` : pbiDb}
                      onChange={(e) => {
                        setPbiDb(e.target.value);
                        if (/^(measure:|pbi_table:|visual:|page:)/i.test(focusNode)) {
                          setFocusNode("");
                        }
                        setAllNodeChoices([]);
                        if (graph) setHasPendingChanges(true);
                      }}
                    >
                      <option value="__ALL__">★ All Models ({pbiDbs.length})</option>
                      {pbiDbs.map((d) => (
                        <option key={d} value={d}>
                          {d}
                        </option>
                      ))}
                    </select>
                  ) : null}
                </div>
              )}

              {/* Searchable Focus Node Blast Radius Picker */}
              <div
                ref={focusBoxRef}
                style={{ position: "relative", display: "flex", alignItems: "center", gap: 5, marginLeft: "auto" }}
              >
                <Crosshair size={12} color="var(--accent-sql)" />
                <div style={{ position: "relative", width: 235 }}>
                  <Search
                    size={11}
                    style={{
                      position: "absolute",
                      left: 8,
                      top: "50%",
                      transform: "translateY(-50%)",
                      color: "var(--text-muted)",
                      pointerEvents: "none",
                    }}
                  />
                  <input
                    className="text-input"
                    style={{
                      width: "100%",
                      height: 27,
                      fontSize: 11.5,
                      paddingLeft: 24,
                      paddingRight: 24,
                    }}
                    value={focusOpen ? focusSearch : activeFocusLabel}
                    placeholder={`Search focus (${allNodeChoices.length || graph?.total_nodes || 0} nodes)...`}
                    title={activeFocusLabel || "Search any table, view, Excel sheet, measure, or visual to trace blast radius"}
                    onFocus={() => {
                      setFocusSearch("");
                      setFocusOpen(true);
                    }}
                    onChange={(e) => {
                      setFocusSearch(e.target.value);
                      if (!focusOpen) setFocusOpen(true);
                    }}
                    onKeyDown={(e) => {
                      if (e.key === "Escape") {
                        setFocusOpen(false);
                        setFocusSearch("");
                      } else if (e.key === "Enter") {
                        e.preventDefault();
                        const q = focusSearch.trim();
                        if (!q) {
                          applyFocusChoice("");
                        } else if (filteredNodeChoices.length > 0) {
                          applyFocusChoice(filteredNodeChoices[0].id);
                        } else {
                          applyFocusChoice(q);
                        }
                      }
                    }}
                  />
                  <button
                    type="button"
                    onClick={() => {
                      setFocusOpen((o) => !o);
                      if (!focusOpen) setFocusSearch("");
                    }}
                    style={{
                      position: "absolute",
                      right: 4,
                      top: "50%",
                      transform: "translateY(-50%)",
                      border: "none",
                      background: "transparent",
                      color: "var(--text-muted)",
                      cursor: "pointer",
                      padding: 2,
                      display: "inline-flex",
                    }}
                    aria-label="Toggle focus node list"
                  >
                    <ChevronDown size={12} />
                  </button>

                  {focusOpen && (
                    <div
                      style={{
                        position: "absolute",
                        top: "calc(100% + 4px)",
                        right: 0,
                        width: 340,
                        maxHeight: 340,
                        overflowY: "auto",
                        background: "var(--bg-elevated)",
                        border: "1px solid var(--border-strong)",
                        borderRadius: 8,
                        boxShadow: "0 10px 28px rgba(0,0,0,0.28)",
                        zIndex: 50,
                        padding: 4,
                      }}
                    >
                      <button
                        type="button"
                        onClick={() => applyFocusChoice("")}
                        style={{
                          width: "100%",
                          textAlign: "left",
                          border: "none",
                          background: !focusNode ? "var(--bg-hover)" : "transparent",
                          color: "var(--text-primary)",
                          padding: "6px 8px",
                          borderRadius: 6,
                          fontSize: 11.5,
                          fontWeight: !focusNode ? 700 : 500,
                          cursor: "pointer",
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                        }}
                      >
                        <span>Full End-to-End Stack</span>
                        <span style={{ fontSize: 10.5, color: "var(--text-muted)" }}>
                          {allNodeChoices.length || graph?.total_nodes || 0} nodes
                        </span>
                      </button>

                      {focusSearch.trim() && (
                        <button
                          type="button"
                          onClick={() => applyFocusChoice(focusSearch.trim())}
                          style={{
                            width: "100%",
                            textAlign: "left",
                            border: "none",
                            background: "rgba(56, 189, 248, 0.10)",
                            color: "var(--accent-sql)",
                            padding: "6px 8px",
                            borderRadius: 6,
                            fontSize: 11.5,
                            fontWeight: 600,
                            cursor: "pointer",
                            marginTop: 2,
                          }}
                        >
                          Trace exact name: &ldquo;{focusSearch.trim()}&rdquo;
                        </button>
                      )}

                      {filteredNodeChoices.length > 0 && (
                        <div style={{ height: 1, background: "var(--border)", margin: "4px 2px" }} />
                      )}

                      {filteredNodeChoices.slice(0, 120).map((c) => {
                        const meta = STAGE_META[c.stage];
                        const isActive = c.id === focusNode;
                        return (
                          <button
                            key={c.id}
                            type="button"
                            onClick={() => applyFocusChoice(c.id)}
                            style={{
                              width: "100%",
                              textAlign: "left",
                              border: "none",
                              background: isActive ? "var(--bg-hover)" : "transparent",
                              color: "var(--text-primary)",
                              padding: "5px 8px",
                              borderRadius: 6,
                              cursor: "pointer",
                              display: "flex",
                              alignItems: "center",
                              gap: 7,
                            }}
                          >
                            <span
                              style={{
                                fontSize: 9.5,
                                fontWeight: 700,
                                padding: "1px 5px",
                                borderRadius: 4,
                                border: `1px solid ${meta?.accent ?? "var(--border)"}`,
                                color: meta?.accent ?? "var(--text-secondary)",
                                flexShrink: 0,
                                whiteSpace: "nowrap",
                              }}
                            >
                              {meta?.short ?? c.stage}
                            </span>
                            <span style={{ minWidth: 0, flex: 1 }}>
                              <div
                                style={{
                                  fontSize: 11.5,
                                  fontWeight: isActive ? 700 : 500,
                                  overflow: "hidden",
                                  textOverflow: "ellipsis",
                                  whiteSpace: "nowrap",
                                }}
                              >
                                {c.label}
                              </div>
                              {c.subtitle && (
                                <div
                                  style={{
                                    fontSize: 10,
                                    color: "var(--text-muted)",
                                    overflow: "hidden",
                                    textOverflow: "ellipsis",
                                    whiteSpace: "nowrap",
                                  }}
                                >
                                  {c.subtitle}
                                </div>
                              )}
                            </span>
                          </button>
                        );
                      })}

                      {filteredNodeChoices.length === 0 && !focusSearch.trim() && (
                        <div style={{ padding: "8px 10px", fontSize: 11, color: "var(--text-muted)" }}>
                          Run a trace first, or type any table / view / measure name above and press Enter.
                        </div>
                      )}
                      {filteredNodeChoices.length > 120 && (
                        <div style={{ padding: "6px 8px", fontSize: 10.5, color: "var(--text-muted)", textAlign: "center" }}>
                          Showing 120 of {filteredNodeChoices.length} matches — keep typing to narrow...
                        </div>
                      )}
                    </div>
                  )}
                </div>
                {focusNode && (
                  <button
                    className="btn"
                    style={{ height: 27, fontSize: 11, padding: "0 8px" }}
                    onClick={() => applyFocusChoice("")}
                  >
                    Clear
                  </button>
                )}
              </div>
            </div>

            {/* Collapsible Add SQL Workspace / Lakehouse Picker (only visible when clicking "+ Add SQL") */}
            {showAddSqlPicker && sqlConns.length > 0 && (
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  gap: 6,
                  flexWrap: "wrap",
                  paddingTop: 6,
                  borderTop: "1px solid var(--border)",
                  fontSize: 11.5,
                }}
              >
                <span style={{ color: "var(--text-muted)", fontWeight: 700, fontSize: 10.5 }}>
                  ATTACH SQL WORKSPACE / LAKEHOUSE:
                </span>
                <select
                  className="select-input"
                  style={{ width: 205, height: 26, fontSize: 11.5 }}
                  value={draftSqlConnId}
                  onChange={(e) => setDraftSqlConnId(e.target.value)}
                >
                  {sqlConns.map((c) => (
                    <option key={c.id} value={c.id}>
                      [{c.engine.toUpperCase()}] {c.name}
                    </option>
                  ))}
                </select>
                {draftSqlDbs.length > 0 ? (
                  <select
                    className="select-input"
                    style={{ width: 165, height: 26, fontSize: 11.5 }}
                    value={draftSqlDb}
                    onChange={(e) => setDraftSqlDb(e.target.value)}
                  >
                    {draftSqlDbs.map((d) => (
                      <option key={d} value={d}>
                        {d}
                      </option>
                    ))}
                  </select>
                ) : (
                  <input
                    className="text-input"
                    style={{ width: 145, height: 26, fontSize: 11.5 }}
                    value={draftSqlDb}
                    placeholder="Database..."
                    onChange={(e) => setDraftSqlDb(e.target.value)}
                  />
                )}
                <button
                  type="button"
                  className="btn btn-primary"
                  style={{ height: 26, fontSize: 11, padding: "0 10px" }}
                  onClick={() => handleAddSqlSource()}
                  disabled={!draftSqlConn}
                >
                  <Plus size={11} /> Add
                </button>
                <button
                  type="button"
                  className="btn btn-ghost"
                  style={{ height: 26, fontSize: 11, padding: "0 8px" }}
                  onClick={() => setShowAddSqlPicker(false)}
                >
                  Cancel
                </button>
              </div>
            )}

            {/* Opt-in E2E Layer Toggles (Live Service Reports, Upstream Notebooks/Pipelines/Procs, Cache Refresh, Unused Audit) */}
            <div
              style={{
                display: "flex",
                alignItems: "center",
                gap: 10,
                flexWrap: "wrap",
                paddingTop: 5,
                borderTop: "1px solid var(--border)",
                fontSize: 11.5,
              }}
            >
              <span style={{ fontSize: 10, fontWeight: 700, color: "var(--text-muted)", letterSpacing: "0.05em" }}>
                E2E LAYERS:
              </span>
              <label
                style={{ display: "inline-flex", alignItems: "center", gap: 5, cursor: "pointer", color: "var(--text-primary)" }}
                title="Automatically resolve & attach saved SQL connections referenced by Semantic Model partitions"
              >
                <input
                  type="checkbox"
                  checked={autoAttachSql}
                  onChange={(e) => {
                    setAutoAttachSql(e.target.checked);
                    if (graph) setHasPendingChanges(true);
                  }}
                />
                <span>Auto-Attach SQL</span>
              </label>
              <label
                style={{ display: "inline-flex", alignItems: "center", gap: 5, cursor: "pointer", color: "var(--text-primary)" }}
                title="Discover live Power BI / Fabric Service reports bound to traced models (Fabric getDefinition PBIR + in-memory .pbix fallback, cached 10m)"
              >
                <input
                  type="checkbox"
                  checked={includeLiveReports}
                  onChange={(e) => {
                    setIncludeLiveReports(e.target.checked);
                    if (graph) setHasPendingChanges(true);
                  }}
                />
                <span>Live Reports</span>
              </label>
              <label
                style={{ display: "inline-flex", alignItems: "center", gap: 5, cursor: "pointer", color: "var(--text-primary)" }}
                title="Discover upstream Notebooks, Pipelines, Stored Procs, Tasks, MatViews, FDWs & Source Systems across all 13 Tier 1 & Tier 2 engines"
              >
                <input
                  type="checkbox"
                  checked={includeUpstreamCode}
                  onChange={(e) => {
                    setIncludeUpstreamCode(e.target.checked);
                    if (graph) setHasPendingChanges(true);
                  }}
                />
                <span>Notebooks / Pipelines / Procs</span>
              </label>
              {(includeLiveReports || includeUpstreamCode) && graph && (
                <button
                  type="button"
                  className="btn"
                  style={{ height: 22, fontSize: 10.5, padding: "0 8px" }}
                  disabled={loading}
                  onClick={() => void runTrace({ forceRefreshCache: true })}
                  title="Bypass 10-minute in-memory cache and re-fetch Live Reports & Upstream Notebooks/Procs"
                >
                  <RefreshCw size={10} /> Refresh Cache
                </button>
              )}
              {repoPath && (
                <span className="badge" style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                  Repo: {repoPath.split(/[\\/]/).pop()}
                  <button
                    type="button"
                    onClick={() => {
                      setRepoPath(null);
                      if (graph) setHasPendingChanges(true);
                    }}
                    style={{ border: "none", background: "transparent", cursor: "pointer", padding: 0, display: "inline-flex", color: "inherit" }}
                    aria-label="Remove repo"
                  >
                    <X size={10} />
                  </button>
                </span>
              )}
              {reportPath && (
                <span className="badge" style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                  Report: {reportPath.split(/[\\/]/).pop()}
                  <button
                    type="button"
                    onClick={() => {
                      setReportPath(null);
                      if (graph) setHasPendingChanges(true);
                    }}
                    style={{ border: "none", background: "transparent", cursor: "pointer", padding: 0, display: "inline-flex", color: "inherit" }}
                    aria-label="Remove report"
                  >
                    <X size={10} />
                  </button>
                </span>
              )}
              {graph?.auto_attached_sql_sources && graph.auto_attached_sql_sources.length > 0 && (
                <span
                  className="badge"
                  style={{ color: "var(--accent-sql)", borderColor: "var(--accent-sql)", fontSize: 10.5 }}
                  title={`Auto-attached from Semantic Model partitions: ${graph.auto_attached_sql_sources.join(", ")}`}
                >
                  Auto-SQL: {graph.auto_attached_sql_sources.slice(0, 2).join(", ")}
                  {graph.auto_attached_sql_sources.length > 2 ? ` +${graph.auto_attached_sql_sources.length - 2}` : ""}
                </span>
              )}
              {graph?.runtime_lineage_sources && graph.runtime_lineage_sources.length > 0 && (
                <span
                  className="badge"
                  style={{ color: "#0891b2", borderColor: "#0891b2", fontSize: 10.5, display: "inline-flex", alignItems: "center", gap: 4 }}
                  title={`Runtime catalog lineage merged from: ${graph.runtime_lineage_sources.join(", ")}`}
                >
                  <Sparkles size={10} /> Runtime: {graph.runtime_lineage_sources.join(" · ")}
                </span>
              )}
              {graph?.unused_audit && (
                <button
                  type="button"
                  className={showUnusedAudit ? "btn btn-primary" : "btn"}
                  style={{ height: 22, fontSize: 10.5, padding: "0 8px", marginLeft: "auto" }}
                  onClick={() => setShowUnusedAudit((v) => !v)}
                  title="Measure Killer-style audit of unused DAX measures and orphan columns across all traced models & reports"
                >
                  <Trash2 size={10} /> Unused Audit: {graph.unused_audit.unused_measures.length} M ·{" "}
                  {graph.unused_audit.unused_columns.length} Cols
                </button>
              )}
            </div>
          </div>

          {/* Inline Unused Measures & Orphan Columns Audit Drawer */}
          {showUnusedAudit && graph?.unused_audit && (
            <div
              style={{
                border: "1px solid var(--border)",
                borderRadius: 8,
                background: "var(--bg-elevated)",
                padding: "10px 12px",
                maxHeight: 220,
                display: "flex",
                flexDirection: "column",
                gap: 6,
              }}
            >
              <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap" }}>
                <div style={{ fontSize: 12, fontWeight: 700, color: "var(--text-primary)" }}>
                  Unused Measures ({graph.unused_audit.unused_measures.length}/{graph.unused_audit.total_measures}) &amp;
                  Orphan Columns ({graph.unused_audit.unused_columns.length}/{graph.unused_audit.total_columns})
                  <span style={{ fontWeight: 400, color: "var(--text-muted)", marginLeft: 8, fontSize: 11 }}>
                    {graph.unused_audit.note}
                  </span>
                </div>
                <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                  <input
                    className="text-input"
                    style={{ height: 24, width: 190, fontSize: 11 }}
                    placeholder="Filter unused objects..."
                    value={unusedFilter}
                    onChange={(e) => setUnusedFilter(e.target.value)}
                  />
                  <button type="button" className="btn btn-ghost" style={{ height: 22, padding: "0 6px" }} onClick={() => setShowUnusedAudit(false)}>
                    <X size={12} />
                  </button>
                </div>
              </div>
              <div style={{ overflow: "auto", flex: 1 }}>
                <table style={{ width: "100%", borderCollapse: "collapse", fontSize: 11.5 }}>
                  <thead>
                    <tr style={{ textAlign: "left", color: "var(--text-muted)", borderBottom: "1px solid var(--border)" }}>
                      <th style={{ padding: "4px 6px" }}>Type</th>
                      <th style={{ padding: "4px 6px" }}>Model</th>
                      <th style={{ padding: "4px 6px" }}>Table</th>
                      <th style={{ padding: "4px 6px" }}>Object</th>
                      <th style={{ padding: "4px 6px" }}>Reason</th>
                    </tr>
                  </thead>
                  <tbody>
                    {[...graph.unused_audit.unused_measures, ...graph.unused_audit.unused_columns]
                      .filter(
                        (u) =>
                          !unusedFilter.trim() ||
                          `${u.object_type} ${u.model_name} ${u.table_name} ${u.name}`
                            .toLowerCase()
                            .includes(unusedFilter.trim().toLowerCase())
                      )
                      .slice(0, 120)
                      .map((u, idx) => (
                        <tr key={`${u.object_type}-${u.table_name}-${u.name}-${idx}`} style={{ borderBottom: "1px solid var(--border)" }}>
                          <td style={{ padding: "4px 6px" }}>
                            <span
                              className="badge"
                              style={{
                                color: u.object_type === "measure" ? "var(--accent-green)" : "var(--accent-warn)",
                              }}
                            >
                              {u.object_type}
                            </span>
                          </td>
                          <td style={{ padding: "4px 6px", color: "var(--text-secondary)" }}>{u.model_name}</td>
                          <td style={{ padding: "4px 6px", fontFamily: "var(--font-mono)" }}>{u.table_name}</td>
                          <td style={{ padding: "4px 6px", fontWeight: 600, fontFamily: "var(--font-mono)" }}>{u.name}</td>
                          <td style={{ padding: "4px 6px", color: "var(--text-secondary)" }}>{u.reason}</td>
                        </tr>
                      ))}
                  </tbody>
                </table>
              </div>
            </div>
          )}

          {/* Stage Summary + Blast Radius Strip */}
          {graph && (
            <div style={{ display: "flex", alignItems: "center", gap: 12, flexWrap: "wrap", fontSize: 11.5, color: "var(--text-secondary)" }}>
              {STAGE_ORDER.map((st) => {
                const cnt = graph.stage_counts[st] || 0;
                if (cnt === 0) return null;
                const meta = STAGE_META[st];
                return (
                  <span key={st}>
                    <strong style={{ color: meta.accent }}>● {meta.short}:</strong> {cnt}
                  </span>
                );
              })}
              {graph.focus_node && (
                <>
                  <span style={{ color: "var(--border-strong)" }}>|</span>
                  <span>
                    <strong style={{ color: "var(--accent-green)" }}>Upstream:</strong> {graph.upstream_count}
                  </span>
                  <span>
                    <strong style={{ color: "var(--accent-red)" }}>Downstream Blast Radius:</strong>{" "}
                    {graph.downstream_count}
                  </span>
                </>
              )}
              {columnSpotlight.active && columnSpotlightSeed && (
                <>
                  <span style={{ color: "var(--border-strong)" }}>|</span>
                  <span
                    style={{
                      color: "#0891b2",
                      fontWeight: 700,
                      display: "inline-flex",
                      alignItems: "center",
                      gap: 4,
                    }}
                  >
                    <Columns3 size={12} /> Column: {columnSpotlightSeed.columnName} ({columnSpotlight.chain.length} link{columnSpotlight.chain.length === 1 ? "" : "s"})
                  </span>
                  <button
                    className="btn"
                    style={{ height: 20, fontSize: 10.5, padding: "0 7px", borderColor: "#0891b2", color: "#0891b2" }}
                    onClick={() => setColumnSpotlightSeed(null)}
                  >
                    Clear Column
                  </button>
                </>
              )}
              {spotlight.active && selectedNode && !columnSpotlight.active && (
                <>
                  <span style={{ color: "var(--border-strong)" }}>|</span>
                  <span style={{ color: "var(--accent-sql)", fontWeight: 600 }}>
                    Spotlight: {truncate(selectedNode.label, 28)} ({spotlight.upstream.size} up · {spotlight.downstream.size} down)
                  </span>
                  <button
                    className="btn"
                    style={{ height: 20, fontSize: 10.5, padding: "0 7px" }}
                    onClick={() => setSelectedNodeId(null)}
                  >
                    Show All
                  </button>
                </>
              )}
              <span style={{ marginLeft: "auto", fontSize: 11 }}>
                Click any node to spotlight its lineage · Double-click to isolate blast radius
              </span>
            </div>
          )}

          {hasPendingChanges && !loading && (
            <div style={{ padding: "7px 12px", borderRadius: 7, background: "rgba(56, 189, 248, 0.10)", border: "1px solid var(--accent-sql)", color: "var(--text-primary)", fontSize: 11.5, display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
              <span>Workspace or source selection changed — finish attaching any additional workspaces, then click <strong>Run Trace</strong>.</span>
              <button className="btn btn-primary" style={{ height: 24, fontSize: 11, padding: "0 10px" }} onClick={() => void runTrace()}>
                <Play size={11} /> Run Trace Now
              </button>
            </div>
          )}

          {graph && (graph.warnings.length > 0 || (graph.auth_expired_connections && graph.auth_expired_connections.length > 0)) && (
            <div
              style={{
                padding: "7px 12px",
                borderRadius: 7,
                background: "rgba(245, 158, 11, 0.10)",
                border: "1px solid var(--accent-warn)",
                color: "var(--accent-warn)",
                fontSize: 11.5,
                display: "flex",
                flexDirection: "column",
                gap: 6,
              }}
            >
              {graph.warnings.length > 0 && <div>{graph.warnings.join(" · ")}</div>}
              {graph.auth_expired_connections && graph.auth_expired_connections.length > 0 && (
                <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                  {graph.auth_expired_connections.map((hint, i) => {
                    const matchedConn =
                      allConnections.find((c) => c.id === hint.conn_id) ??
                      allConnections.find((c) => c.name === hint.conn_name) ??
                      null;
                    if (!matchedConn) return null;
                    const busy = reauthBusyId === matchedConn.id;
                    return (
                      <button
                        key={`${hint.conn_id}-${i}`}
                        type="button"
                        className="btn"
                        disabled={!!reauthBusyId || loading}
                        style={{
                          height: 24,
                          fontSize: 11,
                          padding: "0 9px",
                          borderColor: "var(--accent-warn)",
                          color: "var(--text-primary)",
                          background: "var(--bg-surface)",
                        }}
                        onClick={() => void handleReauthAndRetry(matchedConn)}
                        title={hint.message}
                      >
                        <LogIn size={11} /> {busy ? `Signing in to ${matchedConn.name}...` : `Sign In to ${matchedConn.name} & Retry`}
                      </button>
                    );
                  })}
                </div>
              )}
            </div>
          )}

          {error && (
            <div
              style={{
                padding: "10px 12px",
                borderRadius: 8,
                background: "rgba(248, 113, 113, 0.12)",
                border: "1px solid var(--accent-red)",
                color: "var(--accent-red)",
                fontSize: 12.5,
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 10,
                flexWrap: "wrap",
              }}
            >
              <span>{error}</span>
              {/sso token|sso session|aws sso login|token expired|expired token|expiredtoken|token has expired|has been expired|requestexpired|missing or expired|unauthorized|http 401|invalid_grant|invalid_token|interaction_required|login_required|aadsts|session expired|390114/i.test(
                error
              ) &&
                (selectedPbiConn || selectedPbiGroupConns[0] || sqlSources[0]?.profile) && (
                  <button
                    type="button"
                    className="btn"
                    style={{ height: 26, fontSize: 11, borderColor: "var(--accent-warn)", color: "var(--text-primary)" }}
                    disabled={!!reauthBusyId || loading}
                    onClick={() => {
                      const target = selectedPbiConn || selectedPbiGroupConns[0] || sqlSources[0]?.profile;
                      if (target) void handleReauthAndRetry(target);
                    }}
                  >
                    <LogIn size={11} /> Sign In &amp; Retry
                  </button>
                )}
            </div>
          )}

          {/* Main Interactive SVG Canvas + Resizable Right Inspector */}
          <div
            style={{
              flex: 1,
              display: "grid",
              gridTemplateColumns: `minmax(0, 1fr) 8px ${inspectorWidth}px`,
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
                cursor: graph && layout.nodes.length > 0 ? (isPanning ? "grabbing" : "grab") : "default",
              }}
            >
              {loading ? (
                <div
                  style={{
                    padding: 40,
                    textAlign: "center",
                    color: "var(--text-secondary)",
                    display: "flex",
                    flexDirection: "column",
                    alignItems: "center",
                    justifyContent: "center",
                    gap: 12,
                  }}
                >
                  <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                    <RefreshCw size={14} className="spin" />
                    <span>
                      Tracing cross-workspace SQL → Partitions → Semantic Model → DAX → Report lineage...{" "}
                      <strong style={{ fontVariantNumeric: "tabular-nums" }}>({elapsedSec}s)</strong>
                    </span>
                  </div>
                  <button
                    type="button"
                    className="btn"
                    onClick={cancelTrace}
                    style={{
                      height: 28,
                      fontSize: 11.5,
                      padding: "0 12px",
                      borderColor: "var(--accent-red)",
                      color: "var(--accent-red)",
                      background: "rgba(239, 68, 68, 0.08)",
                    }}
                  >
                    <X size={12} /> Cancel Trace
                  </button>
                </div>
              ) : !graph ? (
                <div
                  style={{
                    height: "100%",
                    display: "flex",
                    flexDirection: "column",
                    alignItems: "center",
                    justifyContent: "center",
                    gap: 12,
                    padding: 36,
                    textAlign: "center",
                    color: "var(--text-secondary)",
                  }}
                >
                  <Workflow size={32} style={{ color: "var(--accent-sql)", opacity: 0.85 }} />
                  <div style={{ fontSize: 14, fontWeight: 700, color: "var(--text-primary)" }}>
                    {focusNode
                      ? `Ready to Trace Single Object: ${activeFocusLabel}`
                      : "Configure Workspaces & Run End-to-End Trace"}
                  </div>
                  <div style={{ fontSize: 12, maxWidth: 540, lineHeight: 1.5 }}>
                    {focusNode ? (
                      <>
                        Locked onto <strong>{activeFocusLabel}</strong> — this will trace only its upstream &amp; downstream lineage (not the entire workspace). Attach extra SQL workspaces or switch Power BI to <strong>(None — SQL Workspaces Only)</strong> above if desired.
                      </>
                    ) : (
                      <>
                        Attach as many upstream SQL Lakehouses / Warehouses as needed (e.g. Bronze, Silver, Gold across up to 16 workspaces), pick your Power BI Semantic Model or PBIP folder above, and click <strong>Run Trace</strong> when ready.
                      </>
                    )}
                  </div>
                  <div style={{ fontSize: 11.5, color: "var(--text-muted)", fontFamily: "var(--font-mono)" }}>
                    {repoPath ? `Repo: ${repoPath.split(/[\\/]/).pop()} → ` : ""}
                    {sqlSources.length > 0
                      ? `${sqlSources.length} SQL source${sqlSources.length === 1 ? "" : "s"} attached`
                      : "No SQL workspaces attached"}
                    {tmdlPath
                      ? ` → PBIP: ${tmdlPath.split(/[\\/]/).pop()}`
                      : isMultiPbiWs
                      ? ` → ${
                          pbiConnId === "__ALL_WS__"
                            ? `All Power BI Workspaces (${selectedPbiGroupConns.length})`
                            : `${pbiConnId.slice("__GROUP__:".length)} (${selectedPbiGroupConns.length} Workspaces)`
                        }`
                      : selectedPbiConn
                      ? ` → ${selectedPbiConn.name}${
                          pbiDb === "__ALL__"
                            ? ` · All Models (${pbiDbs.length})`
                            : pbiDb
                            ? ` · ${pbiDb}`
                            : ""
                        }`
                      : " → SQL Workspaces Only"}
                    {reportPath ? ` → ${reportPath.split(/[\\/]/).pop()}` : ""}
                  </div>
                  <div style={{ display: "flex", alignItems: "center", gap: 8, marginTop: 4 }}>
                    <button
                      className="btn btn-primary"
                      style={{ height: 34, padding: "0 18px", fontSize: 12.5, fontWeight: 700 }}
                      onClick={() => void runTrace()}
                      disabled={loading || (!tmdlPath && !selectedPbiConn && selectedPbiGroupConns.length === 0 && sqlSources.length === 0 && !repoPath)}
                    >
                      <Play size={13} />{" "}
                      {focusNode ? `Trace ${truncate(activeFocusLabel, 32)}` : "Run End-to-End Trace"}
                    </button>
                    {focusNode && (
                      <button
                        className="btn"
                        style={{ height: 34, padding: "0 14px", fontSize: 12 }}
                        onClick={() => {
                          setFocusNode("");
                          setFocusSearch("");
                        }}
                      >
                        Switch to Full Stack
                      </button>
                    )}
                  </div>
                </div>
              ) : layout.nodes.length === 0 ? (
                <div style={{ padding: 40, textAlign: "center", color: "var(--text-secondary)" }}>
                  No lineage nodes returned for this selection. Check your attached workspaces or clear the Focus filter and click <strong>Run Trace</strong>.
                </div>
              ) : (
                <svg
                  width={Math.round(layout.width * zoom)}
                  height={Math.round(layout.height * zoom)}
                  viewBox={`0 0 ${layout.width} ${layout.height}`}
                  onClick={() => {
                    if (consumeDidDrag()) return;
                    setColumnSpotlightSeed(null);
                    setSelectedNodeId(null);
                  }}
                >
                  <defs>
                    <marker id="e2e-arrow" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
                      <path d="M 0 1 L 10 5 L 0 9 z" fill="var(--accent-sql)" />
                    </marker>
                    <marker id="e2e-arrow-fk" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="5" markerHeight="5" orient="auto-start-reverse">
                      <path d="M 0 1 L 10 5 L 0 9 z" fill="var(--accent-warn)" />
                    </marker>
                    <marker id="e2e-arrow-col" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
                      <path d="M 0 1 L 10 5 L 0 9 z" fill="#0891b2" />
                    </marker>
                  </defs>

                  {/* Collapsible Stage Swimlane Bands + Headers */}
                  {layout.bands.map((b, idx) => {
                    const accent = STAGE_META[b.stage]?.accent ?? "var(--text-muted)";
                    return (
                      <g key={b.key}>
                        <rect
                          x={b.x}
                          y={8}
                          width={b.width}
                          height={layout.height - 16}
                          rx={10}
                          fill={idx % 2 === 0 ? "rgba(128,128,128,0.035)" : "rgba(128,128,128,0.065)"}
                          stroke="var(--border)"
                          strokeWidth={0.8}
                          strokeOpacity={0.55}
                        />
                        <g
                          style={{ cursor: "pointer" }}
                          onClick={(ev) => {
                            ev.stopPropagation();
                            if (consumeDidDrag()) return;
                            toggleStageCollapse(b.key);
                          }}
                        >
                          <title>{`${b.label} (${b.count}) — Click to ${b.collapsed ? "expand" : "collapse"} stage`}</title>
                          <text
                            x={b.x + 12}
                            y={28}
                            fill={accent}
                            fontSize={10}
                            fontWeight={800}
                            letterSpacing="0.04em"
                          >
                            {`${b.collapsed ? "▸" : "▾"} ${truncate(b.label, Math.max(18, Math.floor((b.width - 54) / 6.8)))} (${b.count})`}
                          </text>
                        </g>
                      </g>
                    );
                  })}

                  {/* Cross-Stack Edges (bbox viewport-culled, collapsed-aware, dimmed first, lit spotlight on top!) */}
                  {renderEdges
                    .map((e, idx) => ({
                      e,
                      idx,
                      lit: e.origPairs.some((p) => isEdgeLit(p.from, p.to, e.edgeType)),
                    }))
                    .filter(({ e, lit }) => {
                      if (layout.nodes.length <= 160 || lit) return true;
                      const a = posById.get(e.fromId);
                      const b = posById.get(e.toId);
                      if (!a || !b) return false;
                      const pad = 340;
                      const minX = Math.min(a.x, b.x);
                      const maxX = Math.max(a.x + a.w, b.x + b.w);
                      const minY = Math.min(a.y, b.y);
                      const maxY = Math.max(a.y + a.h, b.y + b.h);
                      return (
                        maxX >= viewport.left - pad &&
                        minX <= viewport.left + viewport.width + pad &&
                        maxY >= viewport.top - pad &&
                        minY <= viewport.top + viewport.height + pad
                      );
                    })
                    .sort((a, b) => Number(a.lit) - Number(b.lit))
                    .map(({ e, idx, lit }) => {
                    const a = posById.get(e.fromId);
                    const b = posById.get(e.toId);
                    if (!a || !b) return null;
                    const isFk = e.edgeType === "sql_fk";
                    let dPath: string;
                    if (a.x < b.x) {
                      const x1 = a.x + a.w;
                      const y1 = a.y + a.h / 2;
                      const x2 = b.x;
                      const y2 = b.y + b.h / 2;
                      const mx = (x1 + x2) / 2;
                      dPath = `M ${x1} ${y1} C ${mx} ${y1}, ${mx} ${y2}, ${x2} ${y2}`;
                    } else if (a.x > b.x) {
                      const x1 = a.x;
                      const y1 = a.y + a.h / 2;
                      const x2 = b.x + b.w;
                      const y2 = b.y + b.h / 2;
                      const mx = (x1 + x2) / 2;
                      dPath = `M ${x1} ${y1} C ${mx} ${y1}, ${mx} ${y2}, ${x2} ${y2}`;
                    } else {
                      const x1 = a.x + a.w;
                      const y1 = a.y + a.h / 2;
                      const x2 = b.x + b.w;
                      const y2 = b.y + b.h / 2;
                      dPath = `M ${x1} ${y1} C ${x1 + 30} ${y1}, ${x1 + 30} ${y2}, ${x2} ${y2}`;
                    }
                    const hi = (columnSpotlight.active || spotlight.active) && lit;
                    const dim = (columnSpotlight.active || spotlight.active) && !lit;
                    const isColLit = columnSpotlight.active && lit;
                    return (
                      <g key={`${e.fromId}-${e.toId}-${e.edgeType}-${idx}`} style={{ transition: "opacity 140ms ease" }}>
                        <title>{`${a.node.label} → ${b.node.label} (${e.label || e.edgeType})`}</title>
                        <path
                          d={dPath}
                          fill="none"
                          stroke={isColLit ? "#0891b2" : isFk ? "var(--accent-warn)" : "var(--accent-sql)"}
                          strokeWidth={isColLit ? 2.6 : hi ? 2.1 : isFk ? 1.1 : 1.4}
                          strokeDasharray={isFk ? "4 3" : undefined}
                          strokeOpacity={dim ? 0.04 : hi ? 0.96 : isFk ? 0.55 : 0.72}
                          markerEnd={
                            dim
                              ? undefined
                              : isColLit
                              ? "url(#e2e-arrow-col)"
                              : isFk
                              ? "url(#e2e-arrow-fk)"
                              : "url(#e2e-arrow)"
                          }
                        />
                      </g>
                    );
                  })}

                  {/* Viewport-Culled Nodes with Visibility & Binding Role Badges */}
                  {culledNodes.map((pn) => {
                    const isCollapsedCard = pn.collapsedCount !== undefined;
                    const isSel = !isCollapsedCard && selectedNodeId === pn.node.id;
                    const isColHit = !isCollapsedCard && columnSpotlight.active && columnSpotlight.touchedNodes.has(pn.node.id);
                    const matchedColList = isColHit
                      ? Array.from(columnSpotlight.matchedColsByNode.get(pn.node.id) ?? [])
                      : [];
                    const isTouched =
                      isCollapsedCard ||
                      (columnSpotlight.active
                        ? isColHit
                        : !spotlight.active || spotlight.touched.has(pn.node.id));
                    const stroke = isColHit
                      ? "#0891b2"
                      : isSel
                      ? "var(--accent-sql)"
                      : spotlight.active && spotlight.upstream.has(pn.node.id)
                      ? "var(--accent-green)"
                      : spotlight.active && spotlight.downstream.has(pn.node.id)
                      ? "var(--accent-red)"
                      : nodeStroke(pn.node);
                    const badgeText =
                      matchedColList.length > 0
                        ? `COL: ${matchedColList.join(", ")}`
                        : pn.node.page_visibility
                        ? pn.node.page_visibility.toUpperCase()
                        : pn.node.stage === "report_visual" && pn.node.is_hidden
                        ? "HIDDEN"
                        : pn.node.binding_roles && pn.node.binding_roles.length > 0
                        ? pn.node.binding_roles[0].toUpperCase()
                        : null;
                    const badgeColor =
                      matchedColList.length > 0
                        ? "#0891b2"
                        : pn.node.page_visibility === "Visible"
                        ? "var(--accent-green)"
                        : pn.node.page_visibility === "Tooltip"
                        ? "#7c3aed"
                        : pn.node.page_visibility === "Drillthrough"
                        ? "#db2777"
                        : pn.node.page_visibility === "Hidden" || pn.node.is_hidden
                        ? "var(--accent-warn)"
                        : "var(--accent-sql)";
                    return (
                      <g
                        key={pn.node.id}
                        transform={`translate(${pn.x}, ${pn.y})`}
                        style={{
                          cursor: "pointer",
                          opacity: isTouched ? 1 : 0.12,
                          transition: "opacity 140ms ease",
                        }}
                        onClick={(ev) => {
                          ev.stopPropagation();
                          if (consumeDidDrag()) return;
                          if (isCollapsedCard) {
                            toggleStageCollapse(pn.node.id.replace(/^__collapsed__:/, ""));
                            return;
                          }
                          setColumnSpotlightSeed(null);
                          setSelectedNodeId((cur) => (cur === pn.node.id ? null : pn.node.id));
                        }}
                        onDoubleClick={(ev) => {
                          ev.stopPropagation();
                          if (isCollapsedCard) {
                            toggleStageCollapse(pn.node.id.replace(/^__collapsed__:/, ""));
                            return;
                          }
                          setFocusNode(pn.node.id);
                          void runTrace({ overrideFocus: pn.node.id });
                        }}
                      >
                        <title>{`${pn.node.label}\n${pn.node.subtitle}${
                          pn.node.binding_roles?.length ? `\nRoles: ${pn.node.binding_roles.join(", ")}` : ""
                        }\nClick to inspect · Double-click to trace full blast radius`}</title>
                        <rect
                          width={pn.w}
                          height={pn.h}
                          rx={8}
                          ry={8}
                          fill={isSel ? "var(--bg-hover)" : "var(--bg-elevated)"}
                          stroke={stroke}
                          strokeDasharray={isCollapsedCard || pn.node.is_hidden ? "4 3" : undefined}
                          strokeWidth={isSel || pn.node.role === "focus" ? 2.5 : 1.4}
                        />
                        <text
                          x={11}
                          y={21}
                          fill="var(--text-primary)"
                          fontSize={11.5}
                          fontWeight={700}
                        >
                          {truncate(pn.node.label, 24)}
                        </text>
                        <text
                          x={11}
                          y={37}
                          fill="var(--text-secondary)"
                          fontSize={9.8}
                        >
                          {truncate(
                            pn.node.role !== "model"
                              ? `${pn.node.subtitle} · ${pn.node.role.toUpperCase()}`
                              : pn.node.subtitle,
                            30
                          )}
                        </text>
                        {badgeText && (
                          <text
                            x={11}
                            y={52}
                            fill={badgeColor}
                            fontSize={8.8}
                            fontWeight={700}
                            letterSpacing="0.04em"
                          >
                            {truncate(badgeText, 28)}
                          </text>
                        )}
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
                <button
                  type="button"
                  className="btn btn-ghost"
                  style={{ height: 22, width: 22, padding: 0, justifyContent: "center" }}
                  onClick={zoomOut}
                  title="Zoom out"
                >
                  −
                </button>
                <button
                  type="button"
                  className="btn btn-ghost"
                  style={{ height: 22, padding: "0 6px", fontSize: 11, fontFamily: "var(--font-mono)", minWidth: 44 }}
                  onClick={resetZoom}
                  title="Reset zoom to 100% (1:1 readable size)"
                >
                  {Math.round(zoom * 100)}%
                </button>
                <button
                  type="button"
                  className="btn btn-ghost"
                  style={{ height: 22, width: 22, padding: 0, justifyContent: "center" }}
                  onClick={zoomIn}
                  title="Zoom in"
                >
                  +
                </button>
                <span style={{ width: 1, height: 14, background: "var(--border)", margin: "0 2px" }} />
                <button
                  type="button"
                  className="btn btn-ghost"
                  style={{ height: 22, padding: "0 6px", fontSize: 10.5 }}
                  onClick={() => fitToView(1.15)}
                  title="Fit entire lineage graph in view"
                >
                  Fit
                </button>
                <button
                  type="button"
                  className="btn btn-ghost"
                  style={{ height: 22, padding: "0 6px", fontSize: 10.5 }}
                  onClick={resetZoom}
                  title="Snap to crisp 100% readable scale"
                >
                  1:1
                </button>
                <span style={{ color: "var(--text-muted)", fontSize: 10, padding: "0 4px", whiteSpace: "nowrap" }}>
                  Drag to pan · Pinch or ⌘/Ctrl+Scroll to zoom
                </span>
              </div>
            )}
            </div>

            {/* Draggable Inspector Splitter */}
            <div
              onMouseDown={startInspectorResize}
              title="Drag to resize inspector drawer"
              style={{
                cursor: "col-resize",
                display: "flex",
                alignItems: "center",
                justifyContent: "center",
              }}
            >
              <div
                style={{
                  width: 3,
                  height: 36,
                  borderRadius: 2,
                  background: "var(--border-strong)",
                  opacity: 0.65,
                }}
              />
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
                    <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                      <span
                        className="badge"
                        style={{
                          borderColor: STAGE_META[selectedNode.stage]?.accent ?? "var(--border)",
                          color: STAGE_META[selectedNode.stage]?.accent ?? "var(--text-primary)",
                        }}
                      >
                        {STAGE_META[selectedNode.stage]?.short ?? selectedNode.stage}
                      </span>
                      <span style={{ fontSize: 10.5, fontWeight: 700, color: "var(--text-muted)", textTransform: "uppercase" }}>
                        {selectedNode.engine} &middot; {selectedNode.role}
                      </span>
                    </div>
                    <div style={{ fontSize: 14, fontWeight: 700, color: "var(--text-primary)", marginTop: 4, wordBreak: "break-word" }}>
                      {selectedNode.label}
                    </div>
                    <div style={{ fontSize: 11.5, color: "var(--text-secondary)", marginTop: 2 }}>
                      {selectedNode.subtitle}
                    </div>
                  </div>

                  {codeBoxMode !== "expanded" && (
                    <>
                      <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 6 }}>
                        <div style={{ padding: 8, borderRadius: 6, background: "var(--bg-surface)", border: "1px solid var(--border)" }}>
                          <div style={{ fontSize: 10, color: "var(--text-muted)", fontWeight: 700 }}>UPSTREAM</div>
                          <div style={{ fontSize: 16, fontWeight: 700, color: "var(--accent-green)" }}>{selectedNode.upstream_count}</div>
                        </div>
                        <div style={{ padding: 8, borderRadius: 6, background: "var(--bg-surface)", border: "1px solid var(--border)" }}>
                          <div style={{ fontSize: 10, color: "var(--text-muted)", fontWeight: 700 }}>DOWNSTREAM</div>
                          <div style={{ fontSize: 16, fontWeight: 700, color: "var(--accent-red)" }}>{selectedNode.downstream_count}</div>
                        </div>
                      </div>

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
                                  ? "Already focused on this node's blast radius"
                                  : "Isolate this node's upstream & downstream blast radius"
                              }
                              onClick={() => {
                                if (isAlreadyFocused) return;
                                setFocusNode(selectedNode.id);
                                void runTrace({ overrideFocus: selectedNode.id });
                              }}
                            >
                              <Crosshair size={12} /> {isAlreadyFocused ? "Focused" : "Focus Blast Radius"}
                            </button>
                          );
                        })()}
                        {onOpenCode &&
                          (() => {
                            if (selectedNode.stage === "dax_measure") return pbiConns.length > 0;
                            if (selectedNode.stage !== "sql_view" && selectedNode.stage !== "sql_table") {
                              return false;
                            }
                            const eng = (selectedNode.engine || "").toLowerCase();
                            const nonSqlEngines = new Set([
                              "excel", "csv", "parquet", "json", "xml", "file", "folder",
                              "adls", "sharepoint", "odata", "web_api", "dataverse",
                              "salesforce", "enter_data", "pbip_report", "power_bi",
                            ]);
                            if (nonSqlEngines.has(eng)) return false;
                            if (/\(Cross-Workspace\)/i.test(selectedNode.subtitle || "")) return false;
                            const hasAutoSql = (graph?.auto_attached_sql_sources?.length ?? 0) > 0;
                            if (sqlSources.length === 0 && !hasAutoSql) return false;
                            const subAfterDot = (selectedNode.subtitle || "").includes(" · ")
                              ? selectedNode.subtitle.split(" · ").slice(1).join(" · ").trim()
                              : "";
                            const dbHint = subAfterDot.split(".")[0]?.trim() || "";
                            if (sqlSources.length > 0 && dbHint) {
                              const graphDbs = (graph?.sql_database || "")
                                .split("→")
                                .map((s) => s.trim().toLowerCase())
                                .filter(Boolean);
                              return (
                                sqlSources.some(
                                  (s) =>
                                    (s.database || s.profile.database || s.profile.name || "").toLowerCase() ===
                                    dbHint.toLowerCase()
                                ) ||
                                (hasAutoSql &&
                                  (graphDbs.includes(dbHint.toLowerCase()) ||
                                    sqlConns.some(
                                      (c) => (c.database || "").toLowerCase() === dbHint.toLowerCase()
                                    )))
                              );
                            }
                            return true;
                          })() && (
                            <button
                              className="btn btn-primary"
                              onClick={() => openOrRunNode(selectedNode, true)}
                              title={
                                selectedNode.stage === "dax_measure"
                                  ? "Open runnable DEFINE MEASURE ... EVALUATE query and execute it immediately"
                                  : "Open SELECT TOP 100 preview and execute it immediately"
                              }
                            >
                              <Play size={11} /> {selectedNode.stage === "dax_measure" ? "Run DAX" : "Preview"}
                            </button>
                          )}
                        {onOpenCode && selectedNode.detail_code && (
                          <button
                            className="btn"
                            onClick={() => openOrRunNode(selectedNode, false)}
                            title={
                              selectedNode.stage === "dax_measure"
                                ? "Open runnable DAX query in a new tab"
                                : "Open definition in a new tab"
                            }
                          >
                            <Code2 size={12} /> Open
                          </button>
                        )}
                        {onEditMeasure && selectedNode.stage === "dax_measure" && (
                          <button
                            className="btn"
                            onClick={() => {
                              const { rawName, tableName, targetModel, targetPbiConn } = resolveMeasureTarget(selectedNode);
                              onEditMeasure({
                                profile: targetPbiConn,
                                database: targetModel,
                                tmdlPath,
                                tableName,
                                measureName: rawName,
                                expression: selectedNode.detail_code || "",
                                description: selectedNode.description || "",
                              });
                            }}
                            title="Edit DAX measure in Cross-Platform Authoring Lite (TMDL / Live XMLA TMSL with BPA pre-check)"
                          >
                            <Pencil size={11} /> Edit
                          </button>
                        )}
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
                                  title={descBoxMode === "expanded" ? "Restore description height" : "Expand description box"}
                                >
                                  {descBoxMode === "expanded" ? "Compact" : "Expand"}
                                </button>
                              )}
                              <button
                                type="button"
                                className="btn btn-ghost"
                                style={{ height: 18, fontSize: 10, padding: "0 5px" }}
                                onClick={() => setDescBoxMode((m) => (m === "minimized" ? "normal" : "minimized"))}
                                title={descBoxMode === "minimized" ? "Show description" : "Minimize description"}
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

                  {/* Segmented Inspector Tabs (Code / Columns & Details / Interactive Report Page Wireframe) */}
                  {(selectedNode.detail_code || selectedNode.metadata.length > 0 || relevantReportPages.length > 0) && (
                    <div
                      style={{
                        display: "grid",
                        gridTemplateColumns: `repeat(${
                          (selectedNode.detail_code ? 1 : 0) +
                          (selectedNode.metadata.length > 0 ? 1 : 0) +
                          (relevantReportPages.length > 0 ? 1 : 0)
                        }, 1fr)`,
                        gap: 4,
                        padding: 3,
                        borderRadius: 7,
                        background: "var(--bg-surface)",
                        border: "1px solid var(--border)",
                      }}
                    >
                      {selectedNode.detail_code && (
                        <button
                          type="button"
                          onClick={() => setInspectorTab("code")}
                          style={{
                            height: 26,
                            border: "none",
                            borderRadius: 5,
                            fontSize: 11,
                            fontWeight: effectiveInspectorTab === "code" ? 700 : 500,
                            cursor: "pointer",
                            background: effectiveInspectorTab === "code" ? "var(--bg-elevated)" : "transparent",
                            color: effectiveInspectorTab === "code" ? "var(--text-primary)" : "var(--text-secondary)",
                            boxShadow: effectiveInspectorTab === "code" ? "0 1px 2px rgba(0,0,0,0.12)" : "none",
                          }}
                        >
                          {selectedNode.stage === "dax_measure"
                            ? "DAX"
                            : selectedNode.stage === "pbi_table"
                            ? "Partition M"
                            : selectedNode.stage === "report_visual"
                            ? "Bindings"
                            : "Code / SQL"}
                        </button>
                      )}
                      {selectedNode.metadata.length > 0 && (
                        <button
                          type="button"
                          onClick={() => {
                            setInspectorTab("details");
                            setCodeBoxMode("normal");
                          }}
                          style={{
                            height: 26,
                            border: "none",
                            borderRadius: 5,
                            fontSize: 11,
                            fontWeight: effectiveInspectorTab === "details" ? 700 : 500,
                            cursor: "pointer",
                            background: effectiveInspectorTab === "details" ? "var(--bg-elevated)" : "transparent",
                            color: effectiveInspectorTab === "details" ? "var(--text-primary)" : "var(--text-secondary)",
                            boxShadow: effectiveInspectorTab === "details" ? "0 1px 2px rgba(0,0,0,0.12)" : "none",
                          }}
                        >
                          {selectedNode.stage === "pbi_table" || selectedNode.stage === "sql_table" || selectedNode.stage === "sql_view"
                            ? `Columns (${selectedNode.metadata.length})`
                            : `Details (${selectedNode.metadata.length})`}
                        </button>
                      )}
                      {relevantReportPages.length > 0 && (
                        <button
                          type="button"
                          onClick={() => {
                            setInspectorTab("wireframe");
                            setCodeBoxMode("normal");
                          }}
                          style={{
                            height: 26,
                            border: "none",
                            borderRadius: 5,
                            fontSize: 11,
                            fontWeight: effectiveInspectorTab === "wireframe" ? 700 : 500,
                            cursor: "pointer",
                            display: "inline-flex",
                            alignItems: "center",
                            justifyContent: "center",
                            gap: 4,
                            background: effectiveInspectorTab === "wireframe" ? "var(--bg-elevated)" : "transparent",
                            color: effectiveInspectorTab === "wireframe" ? "var(--accent-sql)" : "var(--text-secondary)",
                            boxShadow: effectiveInspectorTab === "wireframe" ? "0 1px 2px rgba(0,0,0,0.12)" : "none",
                          }}
                        >
                          <LayoutGrid size={11} /> Wireframe ({relevantReportPages.length})
                        </button>
                      )}
                    </div>
                  )}

                  {/* Interactive Mini Report Page Wireframe highlighting exact bound chart(s)! */}
                  {effectiveInspectorTab === "wireframe" && relevantReportPages.length > 0 && (
                    <div
                      style={{
                        flex: 1,
                        minHeight: 0,
                        overflowY: "auto",
                        display: "flex",
                        flexDirection: "column",
                        gap: 10,
                      }}
                    >
                      {relevantReportPages.map((pg) => {
                        const pw = pg.width > 0 ? pg.width : 1280;
                        const ph = pg.height > 0 ? pg.height : 720;
                        const visColor =
                          pg.visibility === "Visible"
                            ? "var(--accent-green)"
                            : pg.visibility === "Tooltip"
                            ? "#7c3aed"
                            : pg.visibility === "Drillthrough"
                            ? "#db2777"
                            : "var(--accent-warn)";
                        return (
                          <div
                            key={pg.node_id}
                            style={{
                              border: "1px solid var(--border)",
                              borderRadius: 8,
                              background: "var(--bg-surface)",
                              padding: 8,
                              display: "flex",
                              flexDirection: "column",
                              gap: 6,
                            }}
                          >
                            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                              <span
                                style={{
                                  fontSize: 11.5,
                                  fontWeight: 700,
                                  color: "var(--text-primary)",
                                  cursor: graphNodeIdSet.has(pg.node_id) ? "pointer" : "default",
                                }}
                                onClick={() => {
                                  if (graphNodeIdSet.has(pg.node_id)) setSelectedNodeId(pg.node_id);
                                }}
                              >
                                {pg.page_name}
                              </span>
                              <span className="badge" style={{ color: visColor, borderColor: visColor, fontSize: 9.5 }}>
                                {pg.visibility}
                              </span>
                            </div>
                            <div
                              style={{
                                position: "relative",
                                width: "100%",
                                aspectRatio: `${pw} / ${ph}`,
                                background: "var(--bg-elevated)",
                                border: "1px solid var(--border)",
                                borderRadius: 6,
                                overflow: "hidden",
                              }}
                            >
                              {pg.visuals.map((v) => {
                                const isDirectSel = selectedNode.id === v.node_id;
                                const isOutSel = outOfFocusVisual?.visual.node_id === v.node_id;
                                const isInGraph = graphNodeIdSet.has(v.node_id);
                                const isHit =
                                  isDirectSel ||
                                  selectedNode.id === pg.node_id ||
                                  (spotlight.active && spotlight.downstream.has(v.node_id));
                                const leftPct = Math.max(0, Math.min(97, (v.x / pw) * 100));
                                const topPct = Math.max(0, Math.min(96, (v.y / ph) * 100));
                                const widthPct = Math.max(2.5, Math.min(100 - leftPct, (v.width / pw) * 100));
                                const heightPct = Math.max(3, Math.min(100 - topPct, (v.height / ph) * 100));
                                const isCompact = heightPct < 10.5 || widthPct < 14;
                                const roles = Array.from(
                                  new Set([
                                    ...v.measure_bindings.map(([, r]) => r),
                                    ...v.column_bindings.map(([, r]) => r),
                                  ])
                                );
                                return (
                                  <div
                                    key={v.node_id}
                                    onClick={() => {
                                      if (isInGraph) {
                                        setOutOfFocusVisual(null);
                                        setSelectedNodeId(v.node_id);
                                      } else {
                                        setOutOfFocusVisual({
                                          pageName: pg.page_name,
                                          reportName: pg.report_name,
                                          visual: v,
                                        });
                                      }
                                    }}
                                    title={`${v.title || v.visual_type} (${v.visual_type})${v.is_hidden ? " [Hidden]" : ""}${
                                      !isInGraph ? " · Outside current focus slice" : ""
                                    }${
                                      roles.length ? `\nRoles: ${roles.join(", ")}` : ""
                                    }\nClick to inspect bindings${!isInGraph ? " or re-focus trace" : ""}`}
                                    style={{
                                      position: "absolute",
                                      left: `${leftPct}%`,
                                      top: `${topPct}%`,
                                      width: `${widthPct}%`,
                                      height: `${heightPct}%`,
                                      borderRadius: isCompact ? 3 : 4,
                                      padding: isCompact ? "1px 3px" : "2px 4px",
                                      fontSize: isCompact ? 7.5 : 9,
                                      lineHeight: isCompact ? 1.1 : 1.2,
                                      overflow: "hidden",
                                      boxSizing: "border-box",
                                      display: isCompact ? "flex" : "block",
                                      alignItems: isCompact ? "center" : undefined,
                                      cursor: "pointer",
                                      border: isOutSel
                                        ? "2px dashed #7c3aed"
                                        : isHit
                                        ? `${isCompact ? "1.5px" : "2px"} solid var(--accent-sql)`
                                        : v.is_hidden
                                        ? "1px dashed var(--text-muted)"
                                        : "1px solid var(--border-strong)",
                                      background: isOutSel
                                        ? "rgba(124, 58, 237, 0.16)"
                                        : isDirectSel
                                        ? "rgba(37, 99, 235, 0.22)"
                                        : isHit
                                        ? "rgba(37, 99, 235, 0.12)"
                                        : "var(--bg-surface)",
                                      color: isOutSel || isHit ? "var(--text-primary)" : "var(--text-muted)",
                                      fontWeight: isOutSel || isHit ? 700 : 500,
                                      opacity: v.is_hidden && !isHit && !isOutSel ? 0.55 : 1,
                                      zIndex: isOutSel ? 6 : isDirectSel ? 5 : isHit ? 3 : 1,
                                    }}
                                  >
                                    <div style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap", width: "100%" }}>
                                      {v.title || v.visual_type}
                                    </div>
                                    {isHit && !isCompact && roles.length > 0 && (
                                      <div style={{ fontSize: 8, color: "var(--accent-sql)", marginTop: 1 }}>
                                        {roles[0]}
                                      </div>
                                    )}
                                  </div>
                                );
                              })}
                            </div>
                            <div style={{ fontSize: 10, color: "var(--text-muted)" }}>
                              {pg.report_name} · {pg.visuals.length} visual(s) · Click any chart to inspect bindings
                            </div>
                          </div>
                        );
                      })}
                      {outOfFocusVisual && (
                        <div
                          style={{
                            border: "1px solid rgba(124, 58, 237, 0.45)",
                            borderRadius: 8,
                            padding: 9,
                            background: "rgba(124, 58, 237, 0.06)",
                            display: "flex",
                            flexDirection: "column",
                            gap: 6,
                          }}
                        >
                          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                            <div style={{ minWidth: 0 }}>
                              <div style={{ fontSize: 11.5, fontWeight: 700, color: "var(--text-primary)", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                                {outOfFocusVisual.visual.title || outOfFocusVisual.visual.visual_type}
                              </div>
                              <div style={{ fontSize: 10, color: "var(--text-muted)" }}>
                                {outOfFocusVisual.visual.visual_type} · {outOfFocusVisual.pageName}
                                {outOfFocusVisual.visual.is_hidden ? " · HIDDEN" : ""}
                              </div>
                            </div>
                            <span style={{ fontSize: 9.5, fontWeight: 700, color: "#7c3aed", background: "rgba(124,58,237,0.12)", padding: "2px 6px", borderRadius: 4, flexShrink: 0 }}>
                              OUTSIDE FOCUS
                            </span>
                          </div>

                          <div style={{ display: "flex", gap: 5, flexWrap: "wrap" }}>
                            <button
                              type="button"
                              className="btn btn-primary"
                              style={{ height: 24, fontSize: 10.5, padding: "0 8px" }}
                              disabled={loading}
                              onClick={() => {
                                const v = outOfFocusVisual.visual;
                                const target =
                                  v.title?.trim() ||
                                  (v.measure_bindings[0] ? v.measure_bindings[0][0] : "") ||
                                  (v.column_bindings[0] ? v.column_bindings[0][0] : "");
                                if (target) {
                                  setFocusNode(target);
                                  setOutOfFocusVisual(null);
                                  void runTrace({ overrideFocus: target });
                                }
                              }}
                              title="Re-run E2E trace focused on this chart and its upstream SQL & DAX measures"
                            >
                              <Crosshair size={11} /> Trace This Visual
                            </button>
                            <button
                              type="button"
                              className="btn"
                              style={{ height: 24, fontSize: 10.5, padding: "0 8px" }}
                              disabled={loading}
                              onClick={() => {
                                setFocusNode("");
                                setOutOfFocusVisual(null);
                                void runTrace({ overrideFocus: "" });
                              }}
                              title="Clear focus filter so all charts on this page are interactive in the graph"
                            >
                              Show Full Graph
                            </button>
                          </div>

                          {(outOfFocusVisual.visual.measure_bindings.length > 0 ||
                            outOfFocusVisual.visual.column_bindings.length > 0) ? (
                            <div style={{ display: "flex", flexDirection: "column", gap: 3, maxHeight: 150, overflowY: "auto" }}>
                              <div style={{ fontSize: 9.5, fontWeight: 700, color: "var(--text-muted)", letterSpacing: "0.04em" }}>
                                BOUND MEASURES &amp; COLUMNS ({outOfFocusVisual.visual.measure_bindings.length + outOfFocusVisual.visual.column_bindings.length})
                              </div>
                              {outOfFocusVisual.visual.measure_bindings.map(([m, role], i) => (
                                <button
                                  key={`ofm-${i}`}
                                  type="button"
                                  className="btn btn-ghost"
                                  style={{
                                    justifyContent: "space-between",
                                    height: "auto",
                                    padding: "3px 6px",
                                    fontSize: 10.5,
                                    textAlign: "left",
                                    border: "1px solid var(--border)",
                                    borderRadius: 5,
                                  }}
                                  onClick={() => {
                                    setFocusNode(m);
                                    setOutOfFocusVisual(null);
                                    void runTrace({ overrideFocus: m });
                                  }}
                                  title={`Click to trace measure [${m}] end-to-end`}
                                >
                                  <span style={{ fontFamily: "var(--font-mono)", fontWeight: 600, color: "var(--accent-green)", overflow: "hidden", textOverflow: "ellipsis" }}>
                                    [{m}]
                                  </span>
                                  <span style={{ fontSize: 9.5, color: "var(--text-muted)", flexShrink: 0, marginLeft: 6 }}>
                                    {role}
                                  </span>
                                </button>
                              ))}
                              {outOfFocusVisual.visual.column_bindings.map(([c, role], i) => (
                                <div
                                  key={`ofc-${i}`}
                                  style={{
                                    display: "flex",
                                    justifyContent: "space-between",
                                    padding: "3px 6px",
                                    fontSize: 10.5,
                                    border: "1px solid var(--border)",
                                    borderRadius: 5,
                                    background: "var(--bg-surface)",
                                  }}
                                >
                                  <span style={{ fontFamily: "var(--font-mono)", color: "var(--text-primary)", overflow: "hidden", textOverflow: "ellipsis" }}>
                                    {c}
                                  </span>
                                  <span style={{ fontSize: 9.5, color: "var(--text-muted)", flexShrink: 0, marginLeft: 6 }}>
                                    {role}
                                  </span>
                                </div>
                              ))}
                            </div>
                          ) : (
                            <div style={{ fontSize: 10.5, color: "var(--text-muted)" }}>
                              No direct measure or column bindings detected on this visual.
                            </div>
                          )}
                        </div>
                      )}
                    </div>
                  )}

                  {selectedNode.detail_code && effectiveInspectorTab === "code" && (
                    <div
                      style={{
                        flex: codeBoxMode === "minimized" ? "0 0 auto" : 1,
                        minHeight: 0,
                        display: "flex",
                        flexDirection: "column",
                      }}
                    >
                      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", marginBottom: codeBoxMode === "minimized" ? 0 : 4, gap: 4 }}>
                        <span style={{ fontSize: 10.5, fontWeight: 700, color: "var(--text-muted)" }}>
                          {selectedNode.stage === "dax_measure"
                            ? "DAX EXPRESSION"
                            : selectedNode.stage === "pbi_table"
                            ? "PARTITION / M / DIRECTLAKE"
                            : selectedNode.stage === "report_visual"
                            ? "VISUAL FIELD BINDINGS"
                            : "SQL / SOURCE DETAIL"}
                        </span>
                        <div style={{ display: "flex", alignItems: "center", gap: 2 }}>
                          {codeBoxMode !== "minimized" && (
                            <>
                              <button
                                type="button"
                                className="btn btn-ghost"
                                style={{ height: 20, fontSize: 10, padding: "0 5px" }}
                                onClick={() => setCodeBoxMode((m) => (m === "expanded" ? "normal" : "expanded"))}
                                title={codeBoxMode === "expanded" ? "Restore inspector summary" : "Expand code viewer to full drawer height"}
                              >
                                {codeBoxMode === "expanded" ? "Compact" : "Expand"}
                              </button>
                              <button
                                type="button"
                                className="btn btn-ghost"
                                style={{ height: 20, fontSize: 10, padding: "0 5px" }}
                                onClick={() => setWrapDetailCode((w) => !w)}
                                title={wrapDetailCode ? "Switch to horizontal scroll (no line wrapping)" : "Wrap long lines"}
                              >
                                {wrapDetailCode ? "No Wrap" : "Wrap"}
                              </button>
                            </>
                          )}
                          <button
                            type="button"
                            className="btn btn-ghost"
                            style={{ height: 20, fontSize: 10, padding: "0 5px" }}
                            onClick={() => setCodeBoxMode((m) => (m === "minimized" ? "normal" : "minimized"))}
                            title={codeBoxMode === "minimized" ? "Show code box" : "Minimize code box"}
                          >
                            {codeBoxMode === "minimized" ? "Show" : "Minimize"}
                          </button>
                          <button
                            type="button"
                            className="btn btn-ghost"
                            style={{ height: 20, fontSize: 10, padding: "0 5px" }}
                            onClick={async () => {
                              try {
                                await navigator.clipboard.writeText(selectedNode.detail_code);
                                onToast("Copied raw definition to clipboard.");
                              } catch (e) {
                                onToast(`Copy failed: ${String(e)}`);
                              }
                            }}
                          >
                            <Copy size={10} /> Copy
                          </button>
                        </div>
                      </div>
                      {codeBoxMode !== "minimized" && (
                        <pre
                          style={{
                            margin: 0,
                            padding: 10,
                            borderRadius: 6,
                            border: "1px solid var(--border)",
                            background: "var(--bg-surface)",
                            fontFamily: "var(--font-mono)",
                            fontSize: 11,
                            lineHeight: 1.5,
                            whiteSpace: wrapDetailCode ? "pre-wrap" : "pre",
                            overflowWrap: wrapDetailCode ? "break-word" : "normal",
                            overflow: "auto",
                            flex: 1,
                            minHeight: 0,
                            color: "var(--text-primary)",
                          }}
                        >
                          {formattedDetailCode}
                        </pre>
                      )}
                    </div>
                  )}

                  {selectedNode.metadata.length > 0 && effectiveInspectorTab === "details" && (
                    <div style={{ flex: 1, minHeight: 0, display: "flex", flexDirection: "column", gap: 6 }}>
                      {columnSpotlight.active && columnSpotlightSeed && (
                        <div
                          style={{
                            padding: "7px 9px",
                            borderRadius: 6,
                            border: "1px solid #0891b2",
                            background: "rgba(8, 145, 178, 0.08)",
                            display: "flex",
                            flexDirection: "column",
                            gap: 4,
                          }}
                        >
                          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                            <span style={{ fontSize: 10.5, fontWeight: 700, color: "#0891b2", display: "inline-flex", alignItems: "center", gap: 4 }}>
                              <Columns3 size={11} /> Column Trace: {columnSpotlightSeed.columnName}
                            </span>
                            <button
                              type="button"
                              className="btn btn-ghost"
                              style={{ height: 18, fontSize: 10, padding: "0 5px", color: "#0891b2" }}
                              onClick={() => setColumnSpotlightSeed(null)}
                            >
                              Clear
                            </button>
                          </div>
                          {columnSpotlight.chain.length > 0 ? (
                            <div style={{ display: "flex", flexDirection: "column", gap: 2, maxHeight: 110, overflowY: "auto", fontSize: 10.5, fontFamily: "var(--font-mono)" }}>
                              {columnSpotlight.chain.slice(0, 18).map((ce, ci) => {
                                const fn = graph?.nodes.find((x) => x.id === ce.from_node_id)?.label ?? ce.from_node_id;
                                const tn = graph?.nodes.find((x) => x.id === ce.to_node_id)?.label ?? ce.to_node_id;
                                return (
                                  <div key={ci} style={{ color: "var(--text-primary)", wordBreak: "break-word" }}>
                                    {fn}[<strong>{ce.from_column}</strong>] → {tn}[<strong>{ce.to_column}</strong>]{" "}
                                    <span style={{ color: "var(--text-muted)", fontSize: 9.5 }}>({ce.transform || "direct"})</span>
                                  </div>
                                );
                              })}
                            </div>
                          ) : (
                            <div style={{ fontSize: 10.5, color: "var(--text-secondary)" }}>
                              No cross-layer column lineage links detected for this column in the current slice.
                            </div>
                          )}
                        </div>
                      )}
                      {selectedNode.metadata.length >= 6 && (
                        <div style={{ position: "relative" }}>
                          <Search
                            size={11}
                            style={{
                              position: "absolute",
                              left: 8,
                              top: "50%",
                              transform: "translateY(-50%)",
                              color: "var(--text-muted)",
                              pointerEvents: "none",
                            }}
                          />
                          <input
                            className="text-input"
                            style={{ width: "100%", height: 26, fontSize: 11.5, paddingLeft: 24 }}
                            placeholder={`Filter ${selectedNode.metadata.length} items...`}
                            value={colFilter}
                            onChange={(e) => setColFilter(e.target.value)}
                          />
                        </div>
                      )}
                      <div
                        style={{
                          flex: 1,
                          minHeight: 0,
                          overflowY: "auto",
                          display: "flex",
                          flexDirection: "column",
                          gap: 6,
                          paddingRight: 2,
                        }}
                      >
                        {selectedNode.metadata
                          .map((m, idx) => ({ m, idx }))
                          .filter(({ m }) => !colFilter.trim() || m.toLowerCase().includes(colFilter.trim().toLowerCase()))
                          .slice(0, 120)
                          .map(({ m, idx }) => {
                            const sepIdx = m.indexOf(" — ");
                            const head = sepIdx >= 0 ? m.slice(0, sepIdx) : m;
                            const desc = sepIdx >= 0 ? m.slice(sepIdx + 3) : "";
                            // Match trailing ` (data_type)` from the right so columns containing parens like `Revenue (AUD)` stay intact (H09)
                            const openParen = head.endsWith(")") ? head.lastIndexOf(" (") : -1;
                            const colName = openParen > 0 ? head.slice(0, openParen).trim() : head.trim();
                            const colType =
                              openParen > 0 && head.endsWith(")")
                                ? head.slice(openParen + 2, -1).trim()
                                : "";
                            const cleanCol = colName.replace(/^(PK|FK)\s+/, "").trim();
                            const isColStage =
                              selectedNode.stage === "sql_table" ||
                              selectedNode.stage === "sql_view" ||
                              selectedNode.stage === "pbi_table";
                            const linkCnt = isColStage
                              ? colEdgeCountForNodeCol.get(`${selectedNode.id}::${cleanCol.toLowerCase()}`) ?? 0
                              : 0;
                            const isActiveCol =
                              columnSpotlightSeed?.nodeId === selectedNode.id &&
                              columnSpotlightSeed.columnName.toLowerCase() === cleanCol.toLowerCase();
                            const isLong = desc.length > 130;
                            const isExp = !!expandedColIdx[idx];
                            return (
                              <div
                                key={idx}
                                onClick={() => {
                                  if (isColStage && cleanCol && !cleanCol.includes(":")) {
                                    setColumnSpotlightSeed((cur) =>
                                      cur && cur.nodeId === selectedNode.id && cur.columnName.toLowerCase() === cleanCol.toLowerCase()
                                        ? null
                                        : { nodeId: selectedNode.id, columnName: cleanCol }
                                    );
                                  } else if (isLong) {
                                    setExpandedColIdx((prev) => ({ ...prev, [idx]: !prev[idx] }));
                                  }
                                }}
                                title={
                                  isColStage && cleanCol && !cleanCol.includes(":")
                                    ? `Click to highlight end-to-end column lineage for ${cleanCol}`
                                    : undefined
                                }
                                style={{
                                  flexShrink: 0,
                                  padding: desc ? "8px 10px" : "6px 9px",
                                  borderRadius: 6,
                                  border: isActiveCol ? "1.5px solid #0891b2" : "1px solid var(--border)",
                                  background: isActiveCol ? "rgba(8, 145, 178, 0.12)" : "var(--bg-surface)",
                                  cursor: isColStage || isLong ? "pointer" : "default",
                                }}
                              >
                                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                                  <span
                                    style={{
                                      fontFamily: "var(--font-mono)",
                                      fontSize: 11.5,
                                      fontWeight: 600,
                                      color: isActiveCol ? "#0891b2" : "var(--text-primary)",
                                      overflow: "hidden",
                                      textOverflow: "ellipsis",
                                      whiteSpace: "nowrap",
                                    }}
                                  >
                                    {colName}
                                  </span>
                                  <span style={{ display: "inline-flex", alignItems: "center", gap: 4, flexShrink: 0 }}>
                                    {linkCnt > 0 && (
                                      <span
                                        style={{
                                          fontSize: 9.5,
                                          fontWeight: 700,
                                          padding: "1px 5px",
                                          borderRadius: 4,
                                          background: isActiveCol ? "#0891b2" : "rgba(8, 145, 178, 0.12)",
                                          color: isActiveCol ? "#fff" : "#0891b2",
                                        }}
                                        title={`${linkCnt} column lineage link(s) — click to spotlight`}
                                      >
                                        {linkCnt} link{linkCnt === 1 ? "" : "s"}
                                      </span>
                                    )}
                                    {colType && (
                                      <span
                                        style={{
                                          fontSize: 10,
                                          fontFamily: "var(--font-mono)",
                                          padding: "1px 6px",
                                          borderRadius: 4,
                                          background: "var(--bg-elevated)",
                                          border: "1px solid var(--border)",
                                          color: "var(--text-muted)",
                                          flexShrink: 0,
                                        }}
                                      >
                                        {colType}
                                      </span>
                                    )}
                                  </span>
                                </div>
                                {desc && (
                                  <>
                                    <div
                                      style={{
                                        fontFamily: "var(--font-sans)",
                                        fontSize: 11.5,
                                        lineHeight: 1.48,
                                        color: "var(--text-secondary)",
                                        marginTop: 5,
                                        whiteSpace: "pre-wrap",
                                        wordBreak: "break-word",
                                        display: isLong && !isExp ? "-webkit-box" : "block",
                                        WebkitLineClamp: isLong && !isExp ? 3 : undefined,
                                        WebkitBoxOrient: isLong && !isExp ? "vertical" : undefined,
                                        overflow: isLong && !isExp ? "hidden" : "visible",
                                      }}
                                    >
                                      {desc}
                                    </div>
                                    {isLong && (
                                      <div
                                        style={{
                                          marginTop: 4,
                                          fontSize: 10.5,
                                          fontWeight: 600,
                                          color: "var(--accent-sql)",
                                        }}
                                      >
                                        {isExp ? "Show less" : "Read more..."}
                                      </div>
                                    )}
                                  </>
                                )}
                              </div>
                            );
                          })}
                      </div>
                    </div>
                  )}
                </>
              ) : (
                <div style={{ fontSize: 12, color: "var(--text-secondary)", padding: 10 }}>
                  Click any node across SQL Tables, SQL Views, Semantic Model Tables, DAX Measures, Report Visuals, or Report Pages to inspect its code and downstream blast radius.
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
