import type { ConnectionProfile, QueryTab } from "../types";

export type AnalysisTarget =
  | { kind: "trace"; profile: ConnectionProfile | null; database: string; focus?: string; autoRun?: boolean; autoAttachSql?: boolean }
  | { kind: "diagram"; profile: ConnectionProfile; database: string; focus?: string }
  | { kind: "measures"; profile: ConnectionProfile | null; database: string; focus?: string; path?: string }
  | { kind: "vertipaq"; profile: ConnectionProfile | null; database: string; path?: string };

export type AnalysisTab = AnalysisTarget & { id: string; title: string; sourceLabel: string };
export type WorkspaceTab = QueryTab | AnalysisTab;

export function isAnalysis(tab: WorkspaceTab): tab is AnalysisTab {
  return "kind" in tab;
}

export const analysisNames = {
  trace: "Trace",
  diagram: "ERD",
  measures: "Measure lineage",
  vertipaq: "VertiPaq",
} as const;

let analysisCounter = 0;
export function analysisTab(target: AnalysisTarget): AnalysisTab {
  const path = "path" in target && target.path;
  const focus = "focus" in target && target.focus;
  const database = target.database === "__ALL__" ? "All models" : target.database;
  const source = path || [target.profile?.name, database].filter(Boolean).join(" · ");
  const context = path ? path.split(/[\\/]/).pop() :
    (focus && !focus.startsWith("code:") ? focus : "") ||
    (target.database !== "__ALL__" && database) || target.profile?.name;
  const name = analysisNames[target.kind];
  return {
    ...target,
    id: `analysis-${++analysisCounter}`,
    title: context ? `${name} · ${context}` : name,
    sourceLabel: source || "Choose sources",
  };
}

// Reopening one analysis resumes only that exact target. Two clients can have
// the same database, table, report title or file name.
function sameAnalysis(a: AnalysisTab, b: AnalysisTab) {
  return a.kind === b.kind && a.profile?.id === b.profile?.id && a.database === b.database
    && ("path" in a ? a.path : undefined) === ("path" in b ? b.path : undefined)
    && ("focus" in a ? a.focus : undefined) === ("focus" in b ? b.focus : undefined)
    && (a.kind !== "trace" || (b.kind === "trace" && !!a.autoRun === !!b.autoRun
      && !!a.autoAttachSql === !!b.autoAttachSql));
}

export type WorkspaceState = {
  tabs: WorkspaceTab[];
  // The first ID is active. Closing it returns to the most recently used tab.
  recent: string[];
};
export const emptyWorkspace: WorkspaceState = { tabs: [], recent: [] };

type Action =
  | { type: "open"; tab: WorkspaceTab }
  | { type: "select" | "close" | "closeOthers"; id: string }
  | { type: "closeAll" }
  | { type: "update"; id: string; patch: Partial<QueryTab> }
  | { type: "label"; id: string; label: string };

function activate(state: WorkspaceState, id: string) {
  if (state.recent[0] === id) return state;
  return { ...state, recent: [id, ...state.recent.filter((item) => item !== id)] };
}

export function workspaceReducer(state: WorkspaceState, action: Action): WorkspaceState {
  const { tabs, recent } = state;
  switch (action.type) {
    case "open": {
      const tab = action.tab;
      if (isAnalysis(tab)) {
        const existing = tabs.find((t) => isAnalysis(t) && sameAnalysis(t, tab));
        if (existing) return activate(state, existing.id);
      }
      return { tabs: [...tabs, tab], recent: [tab.id, ...recent] };
    }
    case "select":
      return tabs.some((t) => t.id === action.id) ? activate(state, action.id) : state;
    case "close":
      return { tabs: tabs.filter((t) => t.id !== action.id), recent: recent.filter((id) => id !== action.id) };
    case "closeOthers": {
      const tab = tabs.find((t) => t.id === action.id);
      return tab ? { tabs: [tab], recent: [tab.id] } : state;
    }
    case "closeAll":
      return emptyWorkspace;
    case "update":
      return { ...state, tabs: tabs.map((t) =>
        t.id === action.id && !isAnalysis(t) ? { ...t, ...action.patch } : t) };
    case "label":
      return { ...state, tabs: tabs.map((t) =>
        t.id === action.id && isAnalysis(t) ? { ...t, title: `${analysisNames[t.kind]} · ${action.label}` } : t) };
  }
}
