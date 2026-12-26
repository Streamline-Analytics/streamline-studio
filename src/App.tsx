import { isMac, shortcut } from "./utils/shortcuts";
import { buildSelectTopSql, quoteObject } from "../vscode-extension/src/sqlPreview";
import React, { Suspense, lazy, useCallback, useEffect, useMemo, useReducer, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { confirm, open, save } from "@tauri-apps/plugin-dialog";
import type { OnMount } from "@monaco-editor/react";
import type * as Monaco from "monaco-editor";
const SqlCodeEditor = lazy(() => import("./components/SqlCodeEditor"));
import {
  Play,
  Square,
  GitBranch,
  Gauge,
  Plus,
  X,
  Download,
  Upload,
  Copy,
  RefreshCw,
  LogIn,
  Table2,
  Terminal,
  Sparkles,
  Settings,
  Clock,
  Activity,
  FolderOpen,
  ExternalLink,
  Save,
  AlignLeft,
  BarChart3,
  GitCompare,
  Layers,
  Network,
  BookMarked,
  Pencil,
  ArrowUpCircle,
  Blocks,
  Radio,
  ShieldCheck,
  Sliders,
  History,
  FileCode2,
  Workflow,
} from "lucide-react";
import {
  AiConfig,
  AppSettings,
  AppUpdateInfo,
  BenchmarkReport,
  ColumnItem,
  ConnectionProfile,
  ExplorerOrder,
  DEFAULT_SETTINGS,
  LaunchArgs,
  ObjectItem,
  QueryHistoryEntry,
  QueryResultPayload,
  QueryTab,
  TableProfileReport,
} from "./types";
import { AnalysisPanel } from "./components/AnalysisPanel";
import { WorkspaceTabs } from "./components/WorkspaceTabs";
import { ToolMenu, type Tool } from "./components/ToolMenu";
import { analysisTab, emptyWorkspace, isAnalysis, workspaceReducer, type AnalysisTarget, type WorkspaceTab } from "./utils/workspaceTabs";
import { modelForDatabase, type FabricModels } from "../vscode-extension/src/fabricModels";
import { ObjectExplorer } from "./components/ObjectExplorer";
import { PlanView, summarizePlanForAi } from "./components/PlanView";
import { AiPanel, AiSeedRequest } from "./components/AiPanel";
import { DaxTimingsView } from "./components/DaxTimingsView";

// v0.9.0+ React.lazy() Modal Code-Splitting — splits 18 heavy modals into on-demand Vite chunks!
const ConnectionModal = lazy(() => import("./components/ConnectionModal").then((m) => ({ default: m.ConnectionModal })));
const ImportModal = lazy(() => import("./components/ImportModal").then((m) => ({ default: m.ImportModal })));
const SettingsModal = lazy(() => import("./components/SettingsModal").then((m) => ({ default: m.SettingsModal })));
const HistoryModal = lazy(() => import("./components/HistoryModal").then((m) => ({ default: m.HistoryModal })));
const ActivityModal = lazy(() => import("./components/ActivityModal").then((m) => ({ default: m.ActivityModal })));
const ProfilerModal = lazy(() => import("./components/ProfilerModal").then((m) => ({ default: m.ProfilerModal })));
const DiffModal = lazy(() => import("./components/DiffModal").then((m) => ({ default: m.DiffModal })));
const FederationModal = lazy(() => import("./components/FederationModal").then((m) => ({ default: m.FederationModal })));
const SnippetsModal = lazy(() => import("./components/SnippetsModal").then((m) => ({ default: m.SnippetsModal })));
const DaxQueryBuilderModal = lazy(() => import("./components/DaxQueryBuilderModal").then((m) => ({ default: m.DaxQueryBuilderModal })));
const DaxExportModal = lazy(() => import("./components/DaxExportModal").then((m) => ({ default: m.DaxExportModal })));
const DaxAllQueriesModal = lazy(() => import("./components/DaxAllQueriesModal").then((m) => ({ default: m.DaxAllQueriesModal })));
const DaxBpaModal = lazy(() => import("./components/DaxBpaModal").then((m) => ({ default: m.DaxBpaModal })));
const DaxLoadTestModal = lazy(() => import("./components/DaxLoadTestModal").then((m) => ({ default: m.DaxLoadTestModal })));
const DaxParamsModal = lazy(() => import("./components/DaxParamsModal").then((m) => ({ default: m.DaxParamsModal })));
const DaxRefreshHistoryModal = lazy(() => import("./components/DaxRefreshHistoryModal").then((m) => ({ default: m.DaxRefreshHistoryModal })));
const UpdateModal = lazy(() => import("./components/UpdateModal").then((m) => ({ default: m.UpdateModal })));
const MeasureAuthoringModal = lazy(() => import("./components/MeasureAuthoringModal").then((m) => ({ default: m.MeasureAuthoringModal })));
import { extractTableAliases, formatSql, SQL_KEYWORDS } from "./utils/sqlTools";
import studioIcon from "../src-tauri/icons/icon.png";

let tabCounter = 1;
let monacoProvidersRegistered = false;

function createTab(conn: ConnectionProfile | null, title?: string, sql = "", db = ""): QueryTab {
  const idx = tabCounter++;
  const definitionPreview = title?.endsWith(".py") ? "py" : title?.endsWith(".json") ? "json" : undefined;
  return {
    id: `tab-${Date.now()}-${idx}`,
    definitionPreview,
    title: title || `Query ${idx}.${conn?.engine === "power_bi" ? "dax" : "sql"}`,
    connectionId: conn?.id ?? null,
    database: db || conn?.database || "",
    sql: definitionPreview ? sql : sql ||
      (conn?.engine === "power_bi"
        ? '-- DAX (Power BI / Fabric Semantic Model)\nEVALUATE\nROW("Status", "Connected")'
        : conn?.engine === "athena"
        ? "-- Amazon Athena (Trino SQL)\nSELECT 1 AS ok, CURRENT_DATE AS today;"
        : "-- T-SQL (SQL Server / Microsoft Fabric)\nSELECT TOP 20 * FROM INFORMATION_SCHEMA.TABLES;"),
    running: false,
    result: null,
    error: null,
    activeOutputTab: "results",
    activeResultSetIdx: 0,
  };
}

export const App: React.FC = () => {
  const [connections, setConnections] = useState<ConnectionProfile[]>([]);
  const [selectedConnId, setSelectedConnId] = useState<string | null>(null);
  const [selectedDb, setSelectedDb] = useState<string>("");
  const [databasesByConn, setDatabasesByConn] = useState<Record<string, string[]>>({});
  const databaseLoads = useRef(new Map<string, Promise<string[]>>());
  const [savedConnection, setSavedConnection] = useState<{ id: string } | null>(null);
  const [{ tabs, recent }, dispatch] = useReducer(workspaceReducer, emptyWorkspace);
  const activeTabId = recent[0] ?? "";
  const current = tabs.find((tab) => tab.id === activeTabId);
  const activeTab = current && !isAnalysis(current) ? current : null;
  const activeAnalysis = current && isAnalysis(current) ? current : null;
  const [queryExplorer, setQueryExplorer] = useState(true);
  const [analysisExplorer, setAnalysisExplorer] = useState(false);
  const explorerVisible = activeAnalysis ? analysisExplorer : queryExplorer;
  const [modelWorkspaces, setModelWorkspaces] = useState<Record<string, FabricModels>>({});
  const models = useMemo(() => {
    const byId = new Map<string, { profile: ConnectionProfile; siblings: ConnectionProfile[] }>();
    for (const [source, entries] of Object.entries(modelWorkspaces)) {
      if (!connections.some((c) => c.id === source && c.engine === "fabric")) continue;
      const siblings = [...entries.values()];
      for (const profile of siblings) byId.set(profile.id, { profile, siblings });
    }
    return byId;
  }, [modelWorkspaces, connections]);
  const connectionById = (id?: string | null) =>
    (id && (models.get(id)?.profile ?? connections.find((c) => c.id === id))) || null;
  const openAnalysis = useCallback((target: AnalysisTarget) =>
    dispatch({ type: "open", tab: analysisTab(target) }), []);
  const openQuery = (tab: QueryTab) => dispatch({ type: "open", tab });
  const selectTab = (id: string) => dispatch({ type: "select", id });
  const [modelAction, setModelAction] = useState<{
    tool: "builder" | "queries" | "export" | "bpa" | "refresh";
    profile: ConnectionProfile | null;
    database: string;
    table?: string;
    path?: string;
  } | null>(null);
  const [updateInfo, setUpdateInfo] = useState<AppUpdateInfo | null>(null);
  const [showUpdateModal, setShowUpdateModal] = useState(false);
  const [showConnModal, setShowConnModal] = useState(false);
  const [editingConn, setEditingConn] = useState<ConnectionProfile | null>(null);
  const [showImportModal, setShowImportModal] = useState(false);
  const [showSettingsModal, setShowSettingsModal] = useState(false);
  const [settingsInitialTab, setSettingsInitialTab] = useState<"general" | "ai">("general");
  const [showHistoryModal, setShowHistoryModal] = useState(false);
  const [showActivityModal, setShowActivityModal] = useState(false);
  const [showDiffModal, setShowDiffModal] = useState(false);
  const [showFederationModal, setShowFederationModal] = useState(false);
  const [showSnippetsModal, setShowSnippetsModal] = useState(false);
  const [showDaxLoadTest, setShowDaxLoadTest] = useState(false);
  const [measureEditTarget, setMeasureEditTarget] = useState<{
    profile: ConnectionProfile | null;
    database: string;
    tmdlPath?: string | null;
    tableName?: string;
    measureName?: string;
    expression?: string;
    description?: string;
  } | null>(null);

  const [daxParamsPrompt, setDaxParamsPrompt] = useState<{
    query: string;
    paramNames: string[];
    planMode: "none" | "estimated" | "actual";
    tab: QueryTab;
    conn: ConnectionProfile;
    scalarPreview: boolean;
    selectionRange?: Monaco.IRange | null;
  } | null>(null);
  const [tabCtxMenu, setTabCtxMenu] = useState<{ x: number; y: number; tab: WorkspaceTab } | null>(null);
  const [daxBenchBusy, setDaxBenchBusy] = useState(false);
  const [daxBenchReport, setDaxBenchReport] = useState<BenchmarkReport | null>(null);
  const [profileReport, setProfileReport] = useState<TableProfileReport | null>(null);
  const [gridEditMode, setGridEditMode] = useState(false);
  const [gridEdits, setGridEdits] = useState<Record<string, string | null>>({});
  const [editingCell, setEditingCell] = useState<{ r: number; c: number; val: string } | null>(null);
  const [editTargetTable, setEditTargetTable] = useState("");
  const [editKeyCol, setEditKeyCol] = useState("");
  const [editPreviewSql, setEditPreviewSql] = useState<string | null>(null);
  const [showAiPanel, setShowAiPanel] = useState(false);
  const [aiSeedRequest, setAiSeedRequest] = useState<AiSeedRequest | null>(null);
  const [schemaVersion, setSchemaVersion] = useState(0);
  const [aiConfig, setAiConfig] = useState<AiConfig>({
    provider: "openai",
    endpoint: "https://api.openai.com/v1",
    model: "gpt-4o",
    api_key: "",
    tenant_id: "",
    use_entra_sso: false,
    auto_dry_run: true,
  });
  const [history, setHistory] = useState<QueryHistoryEntry[]>(() => {
    try {
      const raw = localStorage.getItem("streamline_studio_history");
      if (raw) return JSON.parse(raw);
    } catch {
      // ignore invalid history
    }
    return [];
  });
  const [settings, setSettings] = useState<AppSettings>(() => {
    try {
      const raw = localStorage.getItem("streamline_studio_settings");
      if (raw) return { ...DEFAULT_SETTINGS, ...JSON.parse(raw) };
    } catch {
      // ignore invalid storage
    }
    return DEFAULT_SETTINGS;
  });
  const [systemDark, setSystemDark] = useState<boolean>(() =>
    window.matchMedia ? window.matchMedia("(prefers-color-scheme: dark)").matches : true
  );
  const [gridFilter, setGridFilter] = useState("");
  const [toast, setToast] = useState<string | null>(null);
  const [authBusy, setAuthBusy] = useState(false);
  const [sidebarWidth, setSidebarWidth] = useState(300);
  const [editorPct, setEditorPct] = useState(46);
  const [draggingAxis, setDraggingAxis] = useState<"v" | "h" | null>(null);
  const mainPaneRef = useRef<HTMLElement | null>(null);
  const editorRef = useRef<Monaco.editor.IStandaloneCodeEditor | null>(null);
  const monacoRef = useRef<typeof Monaco | null>(null);
  const schemas = useRef(new Map<string, ObjectItem[]>());
  const schemaObjectsRef = useRef<ObjectItem[]>([]);
  const columnCacheRef = useRef<Record<string, ColumnItem[]>>({});
  const activeConnRef = useRef<ConnectionProfile | null>(null);
  const activeDbRef = useRef<string>("");
  const activeTabIdRef = useRef<string>("");
  const tabsRef = useRef<QueryTab[]>([]);
  const intellisenseRef = useRef<boolean>(true);
  const tabRunSeqRef = useRef<Map<string, number>>(new Map());
  const runQueryRef = useRef<
    (
      planMode?: "none" | "estimated" | "actual",
      overrideSql?: string,
      overrideTab?: QueryTab,
      overrideConn?: ConnectionProfile,
      scalarPreview?: boolean,
      skipParamPrompt?: boolean,
      frozenReplay?: {
        effectiveEstPlan: boolean;
        effectiveActPlan: boolean;
        maxRows: number;
      }
    ) => Promise<void>
  >(async () => {});
  const handleFormatSqlRef = useRef<() => Promise<void>>(async () => {});

  useEffect(() => {
    if (!draggingAxis) return;
    const onMove = (e: MouseEvent) => {
      if (draggingAxis === "v") {
        setSidebarWidth(Math.max(200, Math.min(560, e.clientX)));
      } else if (draggingAxis === "h" && mainPaneRef.current) {
        const rect = mainPaneRef.current.getBoundingClientRect();
        const usableH = Math.max(200, rect.height);
        const relY = e.clientY - rect.top;
        const pct = (relY / usableH) * 100;
        setEditorPct(Math.max(18, Math.min(82, pct)));
      }
    };
    const onUp = () => setDraggingAxis(null);
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
    return () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };
  }, [draggingAxis]);

  const resolvedTheme: "dark" | "light" =
    settings.theme === "system" ? (systemDark ? "dark" : "light") : settings.theme;

  useEffect(() => {
    const mq = window.matchMedia?.("(prefers-color-scheme: dark)");
    if (!mq) return;
    const onChange = (e: MediaQueryListEvent) => setSystemDark(e.matches);
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }, []);

  useEffect(() => {
    document.documentElement.dataset.theme = resolvedTheme;
  }, [resolvedTheme]);

  useEffect(() => {
    intellisenseRef.current = settings.intellisense;
    try {
      localStorage.setItem("streamline_studio_settings", JSON.stringify(settings));
    } catch {
      // ignore storage quota errors
    }
  }, [settings]);

  useEffect(() => {
    try {
      localStorage.setItem("streamline_studio_history", JSON.stringify(history.slice(0, 200)));
    } catch {
      // ignore quota
    }
  }, [history]);

  const showToast = useCallback((msg: string) => {
    setToast(msg);
    setTimeout(() => setToast((cur) => (cur === msg ? null : cur)), 3200);
  }, []);

  const closeTabs = async (action: { type: "close" | "closeOthers"; id: string } | { type: "closeAll" }) => {
    setTabCtxMenu(null);
    const closing = tabs.filter((tab) => action.type === "closeAll" ||
      (action.type === "close" ? tab.id === action.id : tab.id !== action.id));
    const dirty = closing.filter((tab) => !isAnalysis(tab) && tab.dirty);
    if (dirty.length && !await confirm(dirty.length === 1
      ? `Discard unsaved changes to ${dirty[0].title}?`
      : `Discard unsaved changes to ${dirty.length} queries?`, {
      title: "Close tabs", kind: "warning", okLabel: "Discard changes", cancelLabel: "Keep editing",
    })) return;
    dispatch(action);
  };

  const checkAppUpdate = async (silent = true) => {
    try {
      const info = await invoke<AppUpdateInfo>("check_app_update");
      setUpdateInfo(info);
      if (!silent) {
        showToast(
          info.update_available
            ? `Update available: v${info.latest_version}`
            : `Streamline Studio v${info.current_version} is up to date.`
        );
      }
    } catch (e) {
      if (!silent) {
        showToast(`Update check failed: ${String(e)}`);
      }
    }
  };

  useEffect(() => {
    if (!daxBenchReport && editPreviewSql === null) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        if (daxBenchReport) setDaxBenchReport(null);
        if (editPreviewSql !== null) setEditPreviewSql(null);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [daxBenchReport, editPreviewSql]);

  useEffect(() => {
    if (!tabCtxMenu) return;
    const close = () => setTabCtxMenu(null);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setTabCtxMenu(null);
    };
    window.addEventListener("click", close);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("click", close);
      window.removeEventListener("keydown", onKey);
    };
  }, [tabCtxMenu]);

  useEffect(() => {
    invoke<ConnectionProfile[]>("get_connections")
      .then((conns) => {
        setConnections(conns);
        if (conns.length > 0) {
          const first = conns[0];
          setSelectedConnId((prev) => prev || first.id);
          setSelectedDb((prev) => prev || first.database);
        }
        // Check if launched from Windows Power BI Desktop External Tools (--server / --database)
        invoke<LaunchArgs>("get_launch_args")
          .then((la) => {
            if (la?.vpax_path) {
              openAnalysis({ kind: "vertipaq", profile: null, database: "", path: la.vpax_path });
            }
            if (!la?.server) return;
            const hostPort = la.server.trim();
            const portMatch = hostPort.match(/:(\d+)$/);
            const parsedPort = portMatch ? Number(portMatch[1]) : 0;
            const dbName = la.database?.trim() || "";
            if (parsedPort > 0) {
              const localConn: ConnectionProfile = {
                id: `pbi-ext-${parsedPort}`,
                name: `Power BI Desktop (:${parsedPort})`,
                engine: "power_bi",
                auth_mode: "local_desktop",
                host: "localhost",
                port: parsedPort,
                database: dbName,
                username: "",
                password: "",
                access_token: "",
                trust_server_certificate: true,
                aws_profile: "",
                aws_region: "",
                catalog: "",
                workgroup: "",
                s3_output_location: "",
                result_fetcher: "",
                account: "",
                warehouse: "",
                role: "",
                schema_name: "",
                http_path: "",
                tenant_id: "",
                aws_sso_start_url: "",
                aws_sso_region: "",
                aws_sso_account_id: "",
                aws_sso_role_name: "",
              };
              setConnections((prev) =>
                prev.some((c) => c.id === localConn.id) ? prev : [localConn, ...prev]
              );
              setSelectedConnId(localConn.id);
              setSelectedDb(dbName);
              const nt = createTab(localConn, "PowerBI_Desktop.dax", "", dbName);
              openQuery(nt);
              showToast(`Connected to Power BI Desktop on localhost:${parsedPort}`);
            }
          })
          .catch(() => {});
      })
      .catch((e) => showToast(`Failed loading connections: ${e}`));
    const timer = setTimeout(() => {
      void checkAppUpdate(true);
    }, 1800);
    let disposed = false;
    let unlistenVpax: (() => void) | null = null;
    void listen<string>("open-vpax", (ev) => {
      if (ev.payload) {
        openAnalysis({ kind: "vertipaq", profile: null, database: "", path: ev.payload });
      }
    }).then((fn) => {
      if (disposed) {
        fn();
      } else {
        unlistenVpax = fn;
      }
    });
    return () => {
      disposed = true;
      clearTimeout(timer);
      unlistenVpax?.();
    };
  }, []);

  const currentProfile = activeAnalysis
    ? activeAnalysis.profile : connectionById(activeTab ? activeTab.connectionId : selectedConnId);
  const activeDb = activeAnalysis
    ? (activeAnalysis.database === "__ALL__" ? activeAnalysis.profile?.database ?? "" : activeAnalysis.database)
    : activeTab ? activeTab.database : selectedDb || currentProfile?.database || "";
  const activeConn = useMemo(() => currentProfile ? modelForDatabase(currentProfile, activeDb) : null,
    [currentProfile, activeDb]);
  const activeModel = activeConn ? models.get(activeConn.id) : undefined;
  const newQuery = () => openQuery(createTab(activeConn, undefined, "", activeDb));
  const openFromAnalysis = useCallback((profile: ConnectionProfile | null, db: string, code: string, title: string, run?: boolean) => {
    const target = profile ? modelForDatabase(profile, db) : null;
    const query = createTab(target, title, code, db);
    dispatch({ type: "open", tab: query });
    if (target && run) void runQueryRef.current("none", code, query, target);
  }, []);
  const modelTool = (tool: NonNullable<typeof modelAction>["tool"], source: ConnectionProfile,
    database: string, table?: string) =>
      setModelAction({ tool, profile: modelForDatabase(source, database), database, table });

  activeTabIdRef.current = activeTabId;
  tabsRef.current = tabs.filter((t): t is QueryTab => !isAnalysis(t));

  // Give each tab its own undo stack. Dispose closed models, including previews.
  const openTabIds = tabsRef.current.map((t) => t.id).join(",");
  useEffect(() => {
    const open = new Set(openTabIds.split(","));
    for (const model of monacoRef.current?.editor.getModels() ?? []) {
      if (model.uri.scheme === "streamline" && model.uri.authority === "tabs"
          && !open.has(model.uri.path.slice(1)) && !model.isAttachedToEditor()) {
        model.dispose();
      }
    }
  }, [openTabIds]);

  useEffect(() => {
    activeConnRef.current = activeConn;
    activeDbRef.current = activeDb;
    schemaObjectsRef.current = schemas.current.get(JSON.stringify([activeConn?.id, activeDb])) ?? [];
  }, [activeConn, activeDb]);

  // Loading the window should not sign in to the first saved workspace or
  // ask for an unrelated AI key. Fetch each only when the user opens it.
  useEffect(() => {
    if (!showAiPanel) return;
    let active = true;
    invoke<AiConfig>("get_ai_config")
      .then((c) => { if (active) setAiConfig(c); })
      .catch((e) => showToast(String(e)));
    return () => { active = false; };
  }, [showAiPanel]);

  // The toolbar and Object Explorer share the same in-flight request and result.
  // Only a deliberate refresh or a changed profile invalidates a successful load.
  const loadDatabases = useCallback((connection: ConnectionProfile, refresh = false) => {
    const workspace = models.get(connection.id);
    if (workspace) return Promise.resolve(workspace.siblings.map((p) => p.database));
    const { id } = connection;
    const loads = databaseLoads.current;
    const previous = loads.get(id);
    if (previous && !refresh) return previous;
    const request = invoke<string[]>("list_databases", { profile: connection });
    loads.set(id, request);
    request.then((dbs) => {
      if (loads.get(id) === request) setDatabasesByConn((prev) => ({ ...prev, [id]: dbs }));
    }, () => {
      if (loads.get(id) === request) invalidateDatabases(id);
    });
    return request;
  }, [models]);

  const loadDatabaseOptions = (connection: ConnectionProfile) => {
    void loadDatabases(connection).catch((err) => showToast(String(err)));
  };

  const invalidateDatabases = (id: string) => {
    for (const key of schemas.current.keys()) {
      const [source] = JSON.parse(key) as string[];
      if (source === id || source.startsWith(id + ":model:")) schemas.current.delete(key);
    }
    for (const key of Object.keys(columnCacheRef.current)) {
      if (key.startsWith(id + ":")) delete columnCacheRef.current[key];
    }
    databaseLoads.current.delete(id);
    setDatabasesByConn((prev) => ({ ...prev, [id]: [] }));
  };

  const updateTab = (id: string, patch: Partial<QueryTab>) => {
    dispatch({ type: "update", id, patch });
  };

  const handleSaveConnection = async (profile: ConnectionProfile, clearSecrets = false) => {
    const updated = await invoke<ConnectionProfile[]>("save_connection", { profile, clearSecrets });
    invalidateDatabases(profile.id);
    setModelWorkspaces((prev) => {
      const next = { ...prev };
      delete next[profile.id];
      return next;
    });
    setConnections(updated);
    setSavedConnection({ id: profile.id });
    const saved = updated.find((c) => c.id === profile.id);
    if (saved && activeTab && !activeTab.connectionId) {
      updateTab(activeTab.id, { connectionId: saved.id, database: saved.database });
    }
    showToast(`Saved connection "${profile.name}"`);
  };

  const handleSaveManyConnections = async (profiles: ConnectionProfile[]) => {
    let latest = connections;
    let savedCount = 0;
    try {
      for (const profile of profiles) {
        latest = await invoke<ConnectionProfile[]>("save_connection", { profile });
        invalidateDatabases(profile.id);
        savedCount++;
      }
      const grp = profiles[0]?.group?.trim();
      showToast(
        grp
          ? `Connected ${savedCount} Power BI workspace(s) in folder "${grp}".`
          : `Connected ${savedCount} Power BI workspace(s).`
      );
    } finally {
      if (savedCount > 0) {
        setConnections(latest);
        if (!selectedConnId && latest.length > 0) {
          setSelectedConnId(latest[0].id);
          setSelectedDb(latest[0].database || "");
        }
      }
    }
  };

  const handleDeleteConnection = async (id: string) => {
    const updated = await invoke<ConnectionProfile[]>("delete_connection", { id });
    invalidateDatabases(id);
    setConnections(updated);
    showToast("Connection deleted");
  };

  const connectionGroups = useMemo(() => {
    const set = new Set<string>();
    for (const c of connections) {
      const g = (c.group || "").trim();
      if (g) set.add(g);
    }
    return Array.from(set).sort((a, b) => a.localeCompare(b));
  }, [connections]);

  const handleMoveConnectionToGroup = async (
    conn: ConnectionProfile,
    group: string,
    beforeConnId?: string | null
  ): Promise<ExplorerOrder> => {
    const clean = group.trim();
    try {
      const [updated, updatedOrder] = await invoke<[ConnectionProfile[], ExplorerOrder]>(
        "move_connection_with_order",
        {
          connId: conn.id,
          targetGroup: clean,
          beforeConnId: beforeConnId ?? null,
        }
      );
      setConnections(updated);
      showToast(clean ? `Moved "${conn.name}" → ${clean}` : `Removed "${conn.name}" from folder`);
      return updatedOrder;
    } catch (e) {
      showToast(`Failed moving "${conn.name}": ${String(e)}`);
      throw e;
    }
  };

  const handleRenameConnectionGroup = async (oldGroup: string, newGroup: string) => {
    const clean = newGroup.trim();
    try {
      const [updated, updatedOrder] = await invoke<[ConnectionProfile[], ExplorerOrder]>("rename_connection_group", {
        oldGroup,
        newGroup: clean,
      });
      setConnections(updated);
      showToast(clean ? `Renamed folder "${oldGroup}" → "${clean}"` : `Ungrouped folder "${oldGroup}"`);
      return updatedOrder;
    } catch (e) {
      showToast(`Failed renaming folder "${oldGroup}": ${String(e)}`);
      throw e;
    }
  };

  const runQuery = async (
    planMode: "none" | "estimated" | "actual" = "none",
    overrideSql?: string,
    overrideTab?: QueryTab,
    overrideConn?: ConnectionProfile,
    scalarPreview = false,
    skipParamPrompt = false,
    frozenReplay?: {
      effectiveEstPlan: boolean;
      effectiveActPlan: boolean;
      maxRows: number;
    }
  ) => {
    const tab = overrideTab || activeTab;
    if (!tab) return;
    const saved = overrideConn || connectionById(tab.connectionId);
    const conn = saved ? modelForDatabase(saved, tab.database) : null;
    if (tab.definitionPreview) {
      showToast("This Fabric definition is read-only. Open a query tab to run SQL or DAX.");
      return;
    }
    if (!conn) {
      setEditingConn(null);
      setShowConnModal(true);
      showToast("Add or select a connection first");
      return;
    }

    let sqlToRun = overrideSql ?? tab.sql;
    let selectionRange: Monaco.IRange | null = null;
    if (!overrideSql && editorRef.current) {
      const sel = editorRef.current.getSelection();
      if (sel && !sel.isEmpty()) {
        const selectedText = editorRef.current.getModel()?.getValueInRange(sel) || "";
        if (selectedText.trim()) {
          sqlToRun = selectedText;
          selectionRange = sel;
        }
      }
    }
    if (!sqlToRun.trim()) return;

    // Auto-detect @ParamName tokens in DAX queries and open interactive parameter dialog
    if (conn.engine === "power_bi" && !skipParamPrompt && sqlToRun.includes("@")) {
      try {
        const detected = await invoke<string[]>("dax_extract_params", { query: sqlToRun });
        if (detected.length > 0) {
          setDaxParamsPrompt({
            query: sqlToRun,
            paramNames: detected,
            planMode,
            tab,
            conn,
            scalarPreview,
            selectionRange,
          });
          return;
        }
      } catch {
        // fallback to normal execution
      }
    }

    const effectiveEstPlan =
      frozenReplay !== undefined
        ? frozenReplay.effectiveEstPlan
        : planMode === "estimated" ||
          (planMode === "none" && conn.engine === "power_bi" && !!settings.defaultDaxPlan);
    const effectiveActPlan =
      frozenReplay !== undefined
        ? frozenReplay.effectiveActPlan
        : planMode === "actual" ||
          (planMode === "none" && conn.engine === "power_bi" && !!settings.defaultDaxTimings);
    const effectiveMaxRows =
      frozenReplay !== undefined ? frozenReplay.maxRows : settings.maxRows;

    const dbUsed = tab.database || conn.database || "";
    const myRunId = (tabRunSeqRef.current.get(tab.id) ?? 0) + 1;
    tabRunSeqRef.current.set(tab.id, myRunId);
    updateTab(tab.id, { running: true, error: null, failedRequest: null });
    try {
      const res = await invoke<QueryResultPayload>("execute_query", {
        tabId: tab.id,
        profile: conn,
        database: dbUsed || null,
        sql: sqlToRun,
        maxRows: effectiveMaxRows,
        estimatedPlan: effectiveEstPlan,
        actualPlan: effectiveActPlan,
      });
      // N06: Reject late responses from superseded runs on the same tab
      if (tabRunSeqRef.current.get(tab.id) !== myRunId) return;
      const hasError = res.messages.some((m) => m.level === "error");
      const totalRows = res.result_sets.reduce((acc, rs) => acc + rs.total_rows_read, 0);
      setHistory((prev) => [
        {
          id: `${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
          timestamp: Date.now(),
          connectionId: conn.id,
          connectionName: conn.name,
          engine: conn.engine,
          database: dbUsed,
          sql: sqlToRun,
          durationMs: res.execution_ms,
          rowCount: totalRows,
          status: hasError ? "error" : "ok",
        },
        ...prev.slice(0, 199),
      ]);
      const nextOutTab =
        (planMode !== "none" || effectiveActPlan) && res.server_timings
          ? "timings"
          : (planMode !== "none" || effectiveEstPlan || effectiveActPlan) && (res.plan_tree || res.plan_xml)
          ? "plan"
          : res.result_sets.length > 0 && !hasError
          ? "results"
          : "messages";
      updateTab(tab.id, {
        running: false,
        result: res,
        error: null,
        activeOutputTab: nextOutTab,
        preferredTimingsSubTab: planMode === "estimated" ? "physical" : "se",
        activeResultSetIdx: 0,
      });
      if (scalarPreview && !hasError) {
        const firstGrid = res.result_sets[0];
        if (firstGrid && firstGrid.rows.length > 0 && firstGrid.columns.length > 0) {
          const val = firstGrid.rows[0][0];
          const colLabel = firstGrid.columns[0].name;
          showToast(`Scalar (${colLabel}): ${val === null ? "BLANK / NULL" : val}`);
        } else {
          showToast("Scalar preview: query returned 0 rows.");
        }
      }
    } catch (e) {
      // N06: Ignore late error from a superseded run on the same tab
      if (tabRunSeqRef.current.get(tab.id) !== myRunId) return;
      setHistory((prev) => [
        {
          id: `${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
          timestamp: Date.now(),
          connectionId: conn.id,
          connectionName: conn.name,
          engine: conn.engine,
          database: dbUsed,
          sql: sqlToRun,
          durationMs: 0,
          rowCount: 0,
          status: "error",
        },
        ...prev.slice(0, 199),
      ]);
      updateTab(tab.id, {
        running: false,
        error: String(e),
        activeOutputTab: "messages",
        failedRequest: {
          runId: myRunId,
          connectionId: conn.id,
          database: dbUsed,
          sql: sqlToRun,
          planMode,
          effectiveEstPlan,
          effectiveActPlan,
          maxRows: effectiveMaxRows,
          scalarPreview,
        },
      });
    }
  };

  runQueryRef.current = runQuery;

  // Inserting a snippet or generated query must never overwrite a definition.
  const insertQuery = (sql: string, title?: string, runMode?: "none" | "estimated") => {
    let tab = activeTab;
    if (!tab || tab.definitionPreview) {
      tab = createTab(activeConn, title, sql, activeDb);
      openQuery(tab);
    } else {
      updateTab(tab.id, { sql, dirty: true });
    }
    if (runMode) void runQuery(runMode, sql, tab, activeConn || undefined);
  };

  const insertBuilderQuery = (dax: string, run = false) => {
    if (!modelAction?.profile) return;
    const { profile, database } = modelAction;
    if (activeTab?.connectionId === profile.id && activeTab.database === database && !activeTab.definitionPreview) {
      insertQuery(dax, "QueryBuilder.dax", run ? "none" : undefined);
    } else {
      openFromAnalysis(profile, database, dax, "QueryBuilder.dax", run);
    }
  };

  const duplicateQuery = (tab: WorkspaceTab, copyText: boolean) => {
    if (isAnalysis(tab)) return;
    openQuery(createTab(connectionById(tab.connectionId), copyText ? "Copy_" + tab.title : undefined,
      copyText ? tab.sql : "", tab.database));
    setTabCtxMenu(null);
  };

  const cancelActiveQuery = async () => {
    if (!activeTab) return;
    await invoke<boolean>("cancel_query", { tabId: activeTab.id });
    updateTab(activeTab.id, { running: false });
    showToast("Query cancelled");
  };

  const handleSelectTop1000 = (conn: ConnectionProfile, db: string, obj: ObjectItem) => {
    const sql = buildSelectTopSql(conn, db, obj, 1000);
    const ext = conn.engine === "power_bi" ? "dax" : "sql";
    const newTab = createTab(conn, `${obj.name}.${ext}`, sql, db);
    openQuery(newTab);
    setTimeout(() => runQuery("none", sql, newTab, conn), 60);
  };

  const handleCountRows = (conn: ConnectionProfile, db: string, obj: ObjectItem) => {
    const target = quoteObject(conn, db, obj);
    const sql =
      conn.engine === "power_bi"
        ? `EVALUATE\nROW("RowCount", COUNTROWS(${target}))`
        : `SELECT COUNT(*) AS row_count\nFROM ${target};`;
    const ext = conn.engine === "power_bi" ? "dax" : "sql";
    const newTab = createTab(conn, `Count_${obj.name}.${ext}`, sql, db);
    openQuery(newTab);
    setTimeout(() => runQuery("none", sql, newTab, conn), 60);
  };

  const handleScriptObject = async (
    conn: ConnectionProfile,
    db: string,
    obj: ObjectItem,
    asAlter = false
  ) => {
    try {
      const toastLabel =
        obj.kind === "MEASURE_DEPS"
          ? `[${obj.name}] (+ dependencies)`
          : obj.kind === "CALC_COLUMN" ||
            obj.kind === "CALC_GROUP" ||
            obj.kind === "NOTEBOOK" ||
            obj.kind === "PIPELINE" || obj.kind === "COPY_JOB"
          ? obj.name
          : conn.engine === "power_bi" && obj.kind === "FUNCTION"
          ? `[${obj.name}]`
          : `${obj.schema}.${obj.name}`;
      showToast(`Loading definition for ${toastLabel}...`);
      let ddl = await invoke<string>("script_object", {
        profile: conn,
        database: db,
        schema: obj.schema,
        name: obj.name,
        kind: obj.kind,
        itemId: obj.item_id,
      });
      if (asAlter) {
        ddl = ddl.replace(
          /^\s*CREATE\s+(VIEW|PROC|PROCEDURE|FUNCTION)\b/i,
          "CREATE OR ALTER $1"
        );
      }
      const ext =
        obj.kind === "NOTEBOOK"
          ? "py"
          : obj.kind === "PIPELINE" || obj.kind === "COPY_JOB"
          ? "json"
          : conn.engine === "power_bi"
          ? "dax"
          : "sql";
      const safeTitleBase = obj.name.replace(/[\[\]\\/:*?"<>|]+/g, "_").replace(/^_+|_+$/g, "") || "Object";
      const tabTitle =
        obj.kind === "MEASURE_DEPS" ? `${safeTitleBase}_deps.${ext}` : `${safeTitleBase}.${ext}`;
      const newTab = createTab(conn, tabTitle, ddl, db);
      openQuery(newTab);
    } catch (e) {
      showToast(`Script error: ${e}`);
    }
  };

  const handleNewQueryInDb = (conn: ConnectionProfile, db: string) => {
    const nt = createTab(conn, undefined, "", db);
    openQuery(nt);
  };

  const activeGrid = activeTab?.result?.result_sets?.[activeTab.activeResultSetIdx] || null;

  const filteredRows = useMemo(() => {
    if (!activeGrid) return [];
    const q = gridFilter.trim().toLowerCase();
    if (!q) return activeGrid.rows;
    return activeGrid.rows.filter((r) => r.some((cell) => cell && cell.toLowerCase().includes(q)));
  }, [activeGrid, gridFilter]);

  const handleExport = async (format: "csv" | "xlsx" | "parquet") => {
    if (!activeGrid) return;
    const path = await save({
      defaultPath: `query_results.${format}`,
      filters: [{ name: format.toUpperCase(), extensions: [format] }],
    });
    if (!path) return;
    try {
      const count = await invoke<number>("export_results", {
        grid: activeGrid,
        path,
        format,
      });
      showToast(`Exported ${count.toLocaleString()} rows to ${format.toUpperCase()}`);
    } catch (e) {
      showToast(`Export failed: ${e}`);
    }
  };

  const copyGridWithHeaders = () => {
    if (!activeGrid) return;
    const header = activeGrid.columns.map((c) => c.name).join("\t");
    const body = filteredRows
      .slice(0, 10000)
      .map((r) => r.map((c) => (c === null ? "NULL" : c.replace(/\t|\n/g, " "))).join("\t"))
      .join("\n");
    navigator.clipboard.writeText(`${header}\n${body}`);
    showToast(`Copied ${Math.min(filteredRows.length, 10000).toLocaleString()} rows (TSV with headers)`);
  };

  const handleOpenSqlFile = async () => {
    const selected = await open({
      multiple: false,
      filters: [{ name: "SQL / DAX Files", extensions: ["sql", "dax", "txt"] }],
    });
    if (!selected || typeof selected !== "string") return;
    try {
      const content = await invoke<string>("read_sql_file", { path: selected });
      const basename = selected.split(/[\\/]/).pop() || "Query.sql";
      const nt = createTab(activeConn, basename, content, activeDb);
      nt.filePath = selected;
      nt.dirty = false;
      openQuery(nt);
      showToast(`Opened ${basename}`);
    } catch (e) {
      showToast(`Open failed: ${e}`);
    }
  };

  const handleSaveSqlFile = async (saveAs = false) => {
    if (!activeTab) return;
    let targetPath = !saveAs ? activeTab.filePath || null : null;
    if (!targetPath) {
      const isDax =
        activeConn?.engine === "power_bi" || activeTab.title.toLowerCase().endsWith(".dax");
      const ext = activeTab.definitionPreview ?? (isDax ? "dax" : "sql");
      const defaultPath = activeTab.title.toLowerCase().endsWith(`.${ext}`)
        ? activeTab.title
        : `${activeTab.title}.${ext}`;
      const chosen = await save({
        defaultPath,
        filters: activeTab.definitionPreview
          ? [{ name: ext === "py" ? "Python" : "JSON", extensions: [ext] }]
          : isDax
          ? [
              { name: "DAX Files", extensions: ["dax"] },
              { name: "SQL Files", extensions: ["sql"] },
            ]
          : [
              { name: "SQL Files", extensions: ["sql"] },
              { name: "DAX Files", extensions: ["dax"] },
            ],
      });
      if (!chosen) return;
      targetPath = chosen;
    }
    try {
      await invoke("write_sql_file", { path: targetPath, content: activeTab.sql });
      const basename = targetPath.split(/[\\/]/).pop() || activeTab.title;
      updateTab(activeTab.id, { filePath: targetPath, title: basename, dirty: false });
      showToast(`Saved ${basename}`);
    } catch (e) {
      showToast(`Save failed: ${e}`);
    }
  };

  const handleFormatSql = async () => {
    if (!activeTab || activeTab.definitionPreview) return;
    const targetTabId = activeTab.id;
    const isDax =
      activeConn?.engine === "power_bi" || activeTab.title.toLowerCase().endsWith(".dax");
    try {
      const formatted = isDax
        ? await invoke<string>("dax_format", { query: activeTab.sql })
        : formatSql(activeTab.sql);
      const ed = editorRef.current;
      const model = ed?.getModel();
      if (ed && model && activeTabIdRef.current === targetTabId) {
        ed.pushUndoStop();
        ed.executeEdits("format-query", [
          { range: model.getFullModelRange(), text: formatted },
        ]);
        ed.pushUndoStop();
      } else {
        updateTab(targetTabId, { sql: formatted, dirty: true });
      }
      showToast(isDax ? "Formatted DAX offline" : "Formatted SQL");
    } catch (e) {
      showToast(`Format failed: ${String(e)}`);
    }
  };
  handleFormatSqlRef.current = handleFormatSql;

  const handleOpenVpaxOffline = async () => {
    const selected = await open({
      multiple: false,
      filters: [{ name: "VertiPaq Analyzer Archive (.vpax)", extensions: ["vpax"] }],
    });
    if (selected && typeof selected === "string") {
      openAnalysis({ kind: "vertipaq", profile: null, database: "", path: selected });
    }
  };

  const handleOpenTmdlOffline = async () => {
    const selected = await open({
      directory: true,
      multiple: false,
      title: "Select .SemanticModel or PBIP folder",
    });
    if (selected && typeof selected === "string") {
      setModelAction({ tool: "bpa", profile: null, database: "", path: selected });
    }
  };

  const handleEditorMount: OnMount = (editor, monaco) => {
    editorRef.current = editor;
    monacoRef.current = monaco;
    editor.onDidDispose(() => {
      if (editorRef.current === editor) editorRef.current = null;
    });
    // Cmd+Enter and F5 execute query (classic SSMS & DAX Studio!)
    editor.addCommand(monaco.KeyMod.CtrlCmd | monaco.KeyCode.Enter, () => {
      void runQueryRef.current("none");
    });
    editor.addCommand(monaco.KeyCode.F5, () => {
      void runQueryRef.current("none");
    });
    // Cmd/Ctrl+F9 runs scalar / single-cell preview (DaxStudio#1364)
    editor.addCommand(monaco.KeyMod.CtrlCmd | monaco.KeyCode.F9, () => {
      void runQueryRef.current("none", undefined, undefined, undefined, true);
    });
    // Cmd/Ctrl+/ toggles `-- ` line comments on selected lines (DaxStudio#1378)
    editor.addCommand(monaco.KeyMod.CtrlCmd | monaco.KeyCode.Slash, () => {
      if (editor.getOption(monaco.editor.EditorOption.readOnly)) return;
      const model = editor.getModel();
      const sel = editor.getSelection();
      if (!model || !sel) return;
      const startLine = sel.startLineNumber;
      const endLine = sel.endLineNumber;
      const lines: string[] = [];
      for (let ln = startLine; ln <= endLine; ln++) {
        lines.push(model.getLineContent(ln));
      }
      const allCommented = lines.every((l) => /^\s*--/.test(l) || l.trim() === "");
      const edits = [];
      for (let ln = startLine; ln <= endLine; ln++) {
        const content = model.getLineContent(ln);
        let next = content;
        if (allCommented) {
          next = content.replace(/^(\s*)--\s?/, "$1");
        } else if (content.trim().length > 0) {
          next = `-- ${content}`;
        }
        edits.push({
          range: new monaco.Range(ln, 1, ln, content.length + 1),
          text: next,
        });
      }
      editor.executeEdits("toggle-line-comment", edits);
    });
    // Shift+Alt+F formats SQL or DAX offline depending on active engine/file (preserves undo stack)
    editor.addCommand(monaco.KeyMod.Shift | monaco.KeyMod.Alt | monaco.KeyCode.KeyF, () => {
      void handleFormatSqlRef.current();
    });

    if (monacoProvidersRegistered) return;
    monacoProvidersRegistered = true;

    // Register DAX keyword, VAR, table & measure autocomplete for Monaco `msdax`
    monaco.languages.registerCompletionItemProvider("msdax", {
      triggerCharacters: ["'", "[", " "],
      provideCompletionItems: async (model, position) => {
        if (!intellisenseRef.current) return { suggestions: [] };
        const word = model.getWordUntilPosition(position);
        const range = {
          startLineNumber: position.lineNumber,
          endLineNumber: position.lineNumber,
          startColumn: word.startColumn,
          endColumn: word.endColumn,
        };
        const daxFns = [
          "EVALUATE", "DEFINE", "MEASURE", "VAR", "RETURN", "ORDER BY", "START AT",
          "CALCULATE", "CALCULATETABLE", "SUMMARIZECOLUMNS", "SUMMARIZE", "ADDCOLUMNS",
          "SELECTCOLUMNS", "TOPN", "FILTER", "ALL", "ALLEXCEPT", "ALLSELECTED",
          "REMOVEFILTERS", "KEEPFILTERS", "VALUES", "DISTINCT", "ROW", "COUNTROWS",
          "DISTINCTCOUNT", "SUM", "SUMX", "DIVIDE", "SWITCH", "IF", "COALESCE",
          "USERELATIONSHIP", "CROSSFILTER", "TREATAS", "RELATED", "RELATEDTABLE",
          "INFO.VIEW.TABLES()", "INFO.VIEW.COLUMNS()", "INFO.VIEW.MEASURES()", "INFO.VIEW.RELATIONSHIPS()",
        ];
        const suggestions = daxFns.map((kw) => ({
          label: kw,
          kind: monaco.languages.CompletionItemKind.Keyword,
          insertText: kw,
          range,
        }));
        // Extract user-defined VAR names from current editor text (solves VAR IntelliSense!)
        const text = model.getValue();
        const varRegex = /\bVAR\s+([A-Za-z_][A-Za-z0-9_]*)\b/gi;
        const seenVars = new Set<string>();
        let m: RegExpExecArray | null;
        while ((m = varRegex.exec(text)) !== null) {
          if (!seenVars.has(m[1])) {
            seenVars.add(m[1]);
            suggestions.push({
              label: m[1],
              kind: monaco.languages.CompletionItemKind.Variable,
              insertText: m[1],
              range,
            });
          }
        }
        return { suggestions };
      },
    });

    // Register alias-aware column + schema + keyword SQL autocomplete
    monaco.languages.registerCompletionItemProvider("sql", {
      triggerCharacters: ["."],
      provideCompletionItems: async (model, position) => {
        if (!intellisenseRef.current) {
          return { suggestions: [] };
        }
        const word = model.getWordUntilPosition(position);
        const range = {
          startLineNumber: position.lineNumber,
          endLineNumber: position.lineNumber,
          startColumn: word.startColumn,
          endColumn: word.endColumn,
        };

        const linePrefix = model.getLineContent(position.lineNumber).slice(0, position.column - 1);
        const dotMatch = linePrefix.match(/([A-Za-z_][A-Za-z0-9_]*)\.[A-Za-z0-9_]*$/);

        if (dotMatch && activeConnRef.current) {
          const aliasKey = dotMatch[1].toLowerCase();
          const aliases = extractTableAliases(model.getValue());
          const targetRef = aliases[aliasKey];
          if (targetRef) {
            const matchedObj = schemaObjectsRef.current.find(
              (o) =>
                o.name.toLowerCase() === targetRef.table.toLowerCase() &&
                (!targetRef.schema || o.schema.toLowerCase() === targetRef.schema.toLowerCase())
            );
            const conn = activeConnRef.current;
            const db = activeDbRef.current || conn.database;
            const sch = matchedObj?.schema || targetRef.schema || "dbo";
            const tbl = matchedObj?.name || targetRef.table;
            const cacheKey = `${conn.id}:${db}:${sch}.${tbl}`;
            let cols = columnCacheRef.current[cacheKey];
            if (!cols && db) {
              try {
                cols = await invoke<ColumnItem[]>("list_columns", {
                  profile: conn,
                  database: db,
                  schema: sch,
                  table: tbl,
                });
                columnCacheRef.current[cacheKey] = cols;
                setSchemaVersion((v) => v + 1);
              } catch {
                cols = [];
              }
            }
            if (cols && cols.length > 0) {
              return {
                suggestions: cols.map((c) => ({
                  label: c.name,
                  kind: monaco.languages.CompletionItemKind.Field,
                  insertText: c.name,
                  detail: `${c.data_type}${c.is_primary_key ? " PK" : ""}`,
                  range,
                })),
              };
            }
          }
        }

        const conn = activeConnRef.current;
        const db = activeDbRef.current || conn?.database || "";
        const objSuggestions = schemaObjectsRef.current.map((o) => {
          const insertText =
            conn?.engine === "athena"
              ? `"${db || o.schema}"."${o.name}"`
              : conn?.engine === "snowflake"
              ? `"${o.schema}"."${o.name}"`
              : conn?.engine === "databricks"
              ? `\`${o.schema}\`.\`${o.name}\``
              : `[${o.schema}].[${o.name}]`;
          return {
            label: `${o.schema}.${o.name}`,
            kind:
              o.kind === "VIEW"
                ? monaco.languages.CompletionItemKind.Interface
                : monaco.languages.CompletionItemKind.Class,
            insertText,
            detail: o.kind,
            range,
          };
        });

        const kwSuggestions = SQL_KEYWORDS.map((kw) => ({
          label: kw,
          kind: monaco.languages.CompletionItemKind.Keyword,
          insertText: kw,
          detail: "SQL Keyword",
          range,
        }));

        return { suggestions: [...objSuggestions, ...kwSuggestions] };
      },
    });
  };

  // Global keyboard shortcuts (Cmd+T new tab, Cmd+O open, Cmd+S save, Cmd+H history, Cmd+, settings)
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || document.querySelector(".modal-backdrop")) return;
      if (e.ctrlKey && e.key === "Tab" && tabs.length > 1) {
        e.preventDefault();
        const index = tabs.findIndex((tab) => tab.id === activeTabId);
        selectTab(tabs[(index + (e.shiftKey ? -1 : 1) + tabs.length) % tabs.length].id);
        return;
      }
      if (!(e.metaKey || e.ctrlKey)) return;
      const k = e.key.toLowerCase();
      if (k === "t") {
        e.preventDefault();
        newQuery();
      } else if (k === ",") {
        e.preventDefault();
        setSettingsInitialTab("general");
        setShowSettingsModal((prev) => !prev);
      } else if (k === "k") {
        e.preventDefault();
        setShowAiPanel((prev) => !prev);
      } else if (k === "o") {
        e.preventDefault();
        void handleOpenSqlFile();
      } else if (k === "s") {
        e.preventDefault();
        void handleSaveSqlFile(e.shiftKey);
      } else if (k === "h") {
        e.preventDefault();
        setShowHistoryModal((prev) => !prev);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [activeConn, activeTab, activeTabId, tabs, activeDb]);

  const aiSchemaContext = useMemo(() => {
    const objs = schemas.current.get(JSON.stringify([activeConn?.id, activeDb]));
    if (!objs?.length) return "";
    const conn = activeConn;
    const db = activeDb;
    return objs
      .slice(0, 120)
      .map((o) => {
        const cacheKey = conn ? `${conn.id}:${db}:${o.schema}.${o.name}` : "";
        const cols = cacheKey ? columnCacheRef.current[cacheKey] : undefined;
        if (cols && cols.length > 0) {
          const colList = cols
            .slice(0, 24)
            .map((c) => `${c.name} ${c.data_type}${c.is_primary_key ? " PK" : ""}`)
            .join(", ");
          return `${o.kind} ${o.schema}.${o.name} (${colList})`;
        }
        return `${o.kind} ${o.schema}.${o.name}`;
      })
      .join("\n");
  }, [activeConn, activeDb, schemaVersion]);

  const activePlanSummary = useMemo(() => {
    const res = activeTab?.result;
    if (!res) return "";
    if (res.server_timings || res.dax_plan) {
      const parts: string[] = [];
      if (res.server_timings) {
        const t = res.server_timings;
        parts.push(
          `DAX Server Timings: Total ${t.total_ms}ms | FE ${t.fe_ms}ms (${t.fe_pct.toFixed(1)}%) | SE ${t.se_ms}ms (${t.se_pct.toFixed(1)}%), SE CPU ${t.se_cpu_ms}ms (${t.se_parallelism.toFixed(1)}x) | ${t.se_queries} SE queries (${t.se_cache_hits} cache hits) | DQ ${t.dq_ms}ms (${t.dq_queries}) | CALLBACKDATAID count: ${t.callback_data_id_count}`
        );
        const topEvents = t.events.slice(0, 8);
        for (const ev of topEvents) {
          parts.push(
            `SE #${ev.line} [${ev.subclass}] ${ev.duration_ms}ms (CPU ${ev.cpu_ms}ms, rows=${ev.estimated_rows ?? "?"}, cache=${ev.cache_hit}, callback=${ev.has_callback_data_id}):\n${ev.query_text.slice(0, 600)}`
          );
        }
      }
      if (res.dax_plan?.raw_physical) {
        parts.push(`Physical Query Plan:\n${res.dax_plan.raw_physical.slice(0, 1800)}`);
      }
      if (res.dax_plan?.raw_logical) {
        parts.push(`Logical Query Plan:\n${res.dax_plan.raw_logical.slice(0, 1200)}`);
      }
      return parts.join("\n\n");
    }
    if (!res.plan_tree && !res.plan_xml) return "";
    return summarizePlanForAi(res.plan_tree, res.plan_xml, res.missing_indexes);
  }, [activeTab?.result]);

  const activeLastError = useMemo(() => {
    if (activeTab?.error) return activeTab.error;
    const errMsg = activeTab?.result?.messages.find((m) => m.level === "error");
    return errMsg?.text || null;
  }, [activeTab?.error, activeTab?.result]);

  const handleProfileGrid = async () => {
    if (!activeGrid) return;
    try {
      const rep = await invoke<TableProfileReport>("profile_grid", {
        title: activeTab?.title || "Result Grid",
        grid: activeGrid,
      });
      setProfileReport(rep);
    } catch (e) {
      showToast(`Profile failed: ${e}`);
    }
  };

  const handleProfileObject = async (conn: ConnectionProfile, db: string, obj: ObjectItem) => {
    try {
      showToast(`Profiling ${obj.schema}.${obj.name} (top 5,000 rows)...`);
      const rep = await invoke<TableProfileReport>("profile_table", {
        profile: conn,
        database: db,
        schema: obj.schema,
        table: obj.name,
        sampleLimit: 5000,
      });
      setProfileReport(rep);
    } catch (e) {
      showToast(`Profile failed: ${e}`);
    }
  };

  const inferFromTableFromSql = (sql: string): string => {
    const m = sql.match(/\bFROM\s+([^\s;,(]+)/i);
    return m ? m[1] : "";
  };

  const buildStagedUpdateSql = (): string => {
    if (!activeGrid) return "";
    const tbl = editTargetTable.trim() || inferFromTableFromSql(activeTab?.sql || "") || "target_table";
    const keyName = editKeyCol.trim() || activeGrid.columns[0]?.name || "id";
    const keyIdx = activeGrid.columns.findIndex((c) => c.name.toLowerCase() === keyName.toLowerCase());
    const effectiveKeyIdx = keyIdx >= 0 ? keyIdx : 0;
    const effectiveKeyCol = activeGrid.columns[effectiveKeyIdx]?.name || keyName;

    const byRow = new Map<number, { col: string; val: string | null }[]>();
    for (const [k, val] of Object.entries(gridEdits)) {
      const [rStr, cStr] = k.split(":");
      const r = Number(rStr);
      const c = Number(cStr);
      const col = activeGrid.columns[c]?.name;
      if (!col) continue;
      if (!byRow.has(r)) byRow.set(r, []);
      byRow.get(r)!.push({ col, val });
    }

    const quoteIdent = (name: string): string => {
      const eng = activeConn?.engine || "sql_server";
      if (eng === "fabric" || eng === "sql_server") {
        return `[${name.replace(/\]/g, "]]")}]`;
      }
      if (eng === "mysql" || eng === "clickhouse" || eng === "databricks" || eng === "bigquery") {
        return `\`${name.replace(/`/g, "``")}\``;
      }
      return `"${name.replace(/"/g, '""')}"`;
    };

    const sqlLit = (v: string | null) =>
      v === null ? "NULL" : `'${v.replace(/'/g, "''")}'`;

    const stmts: string[] = [];
    for (const [r, changes] of byRow.entries()) {
      const row = filteredRows[r];
      if (!row) continue;
      const keyVal = row[effectiveKeyIdx];
      const sets = changes.map((ch) => `${quoteIdent(ch.col)} = ${sqlLit(ch.val)}`).join(", ");
      const qKey = quoteIdent(effectiveKeyCol);
      const whereClause =
        keyVal === null
          ? `${qKey} IS NULL`
          : `${qKey} = ${sqlLit(keyVal)}`;
      stmts.push(`UPDATE ${tbl} SET ${sets} WHERE ${whereClause};`);
    }
    return stmts.join("\n");
  };

  const openTrace = () => openAnalysis({ kind: "trace", profile: activeConn, database: activeDb });
  const openDiagram = () => {
    if (activeConn) openAnalysis({ kind: "diagram", profile: activeConn, database: activeDb });
  };
  const addConnection = () => { setEditingConn(null); setShowConnModal(true); };
  const configureParams = async () => {
    if (!activeConn) return;
    if (!activeTab || activeTab.definitionPreview) return;
    const q = activeTab.sql;
    const detected = await invoke<string[]>("dax_extract_params", { query: q }).catch(() => [] as string[]);
    if (detected.length === 0) {
      showToast("No @ParamName tokens found in current DAX query.");
      return;
    }
    setDaxParamsPrompt({
      query: q,
      paramNames: detected,
      planMode: "none",
      tab: activeTab,
      conn: activeConn,
      scalarPreview: false,
    });
  };
  const runBenchmark = async () => {
    if (!activeConn) return;
    if (!activeTab || activeTab.definitionPreview) return;
    const sel = editorRef.current?.getSelection();
    const selText =
      sel && !sel.isEmpty() ? editorRef.current?.getModel()?.getValueInRange(sel) : "";
    const queryToBench = (selText || activeTab.sql).trim();
    if (!queryToBench) {
      showToast("Enter a DAX query first.");
      return;
    }
    setDaxBenchBusy(true);
    showToast("Running Cold (2x) + Warm (3x) DAX benchmark...");
    try {
      const rep = await invoke<BenchmarkReport>("dax_benchmark", {
        profile: activeConn,
        database: activeTab.database || activeConn.database,
        queryName: activeTab.title,
        query: queryToBench,
        coldRuns: 2,
        warmRuns: 3,
        collectServerTimings: true,
      });
      setDaxBenchReport(rep);
    } catch (e) {
      showToast(String(e));
    } finally {
      setDaxBenchBusy(false);
    }
  };

  const daxTools: Tool[] = activeConn?.engine === "power_bi" ? [
    { group: "DAX • Author", label: "Query Builder", icon: Blocks, pinned: true,
      hint: "Build a DAX query with columns, measures and filters", run: () => modelTool("builder", activeConn, activeDb) },
    { group: "DAX • Author", label: "Edit Measure", icon: Pencil, pinned: true,
      run: () => setMeasureEditTarget({ profile: activeConn, database: activeDb }) },
    { group: "DAX • Author", label: "Query parameters", keywords: "@Params", icon: Sliders,
      disabled: !activeTab || !!activeTab.definitionPreview, run: configureParams },
    { group: "DAX • Analyze", label: "VertiPaq Analyzer", icon: Gauge, pinned: true, keywords: "memory cardinality storage",
      run: () => openAnalysis({ kind: "vertipaq", profile: activeConn, database: activeDb }) },
    { group: "DAX • Analyze", label: "Measure lineage", icon: GitBranch, pinned: true, keywords: "dependency graph",
      run: () => openAnalysis({ kind: "measures", profile: activeConn, database: activeDb }) },
    { group: "DAX • Analyze", label: "Best Practice Analyzer", keywords: "BPA", icon: ShieldCheck, pinned: true,
      run: () => modelTool("bpa", activeConn, activeDb) },
    { group: "DAX • Monitor", label: "Refresh history", icon: History, pinned: true, keywords: "refreshes",
      run: () => modelTool("refresh", activeConn, activeDb) },
    { group: "DAX • Monitor", label: "All Queries", icon: Radio, hint: "Trace live queries over XMLA",
      run: () => modelTool("queries", activeConn, activeDb) },
    { group: "DAX • Monitor", label: "Load test", icon: Activity,
      run: () => setShowDaxLoadTest(true) },
    { group: "DAX • Monitor", label: daxBenchBusy ? "Benchmarking…" : "Benchmark", icon: Sparkles,
      hint: "Clear cache and run cold and warm DAX benchmarks", run: runBenchmark,
      disabled: daxBenchBusy || !activeTab || !!activeTab.definitionPreview },
    { group: "DAX • Data", label: "Export data", icon: Download, keywords: "CSV Excel Parquet",
      run: () => modelTool("export", activeConn, activeDb) },
  ] : [];
  const fileTools: Tool[] = [
    { group: "Files", label: "Open .vpax", icon: FolderOpen, keywords: "VertiPaq archive", run: handleOpenVpaxOffline },
    { group: "Files", label: "Open PBIP / TMDL", icon: FileCode2, keywords: "BPA offline model", run: handleOpenTmdlOffline },
  ];
  const tools: Tool[] = [
    { group: "Explore", label: "End-to-end trace", icon: Workflow, keywords: "E2E cross stack lineage report Power BI Fabric Athena AWS Glue add SQL source", run: openTrace },
    { group: "Explore", label: "ER diagram", icon: Network, keywords: "erd view lineage relationships",
      disabled: !activeConn, run: openDiagram },
    { group: "Explore", label: "Activity monitor", icon: Activity, keywords: "locks sessions", disabled: !activeConn, run: () => setShowActivityModal(true) },
    { group: "Query", label: "New query", icon: Plus, shortcut: shortcut("⌘T"), run: newQuery },
    { group: "Query", label: "Query history", icon: Clock, shortcut: shortcut("⌘H"), run: () => setShowHistoryModal(true) },
    { group: "Query", label: "SQL snippets", icon: BookMarked, run: () => setShowSnippetsModal(true) },
    { group: "Data", label: "Compare schemas and data", icon: GitCompare, keywords: "diff", run: () => setShowDiffModal(true) },
    { group: "Data", label: "Federated query", icon: Layers, keywords: "federation join duckdb", run: () => setShowFederationModal(true) },
    { group: "Data", label: "Import CSV or Excel", icon: Upload, disabled: !activeConn || !["fabric", "sql_server"].includes(activeConn.engine),
      hint: "Import into SQL Server or Fabric", run: () => setShowImportModal(true) },
    ...daxTools,
    { group: "Files", label: "Open SQL / DAX file", icon: FolderOpen, shortcut: shortcut("⌘O"), run: handleOpenSqlFile },
    ...fileTools,
    { group: "Studio", label: "Add connection", icon: Plus, run: addConnection },
    { group: "Studio", label: "AI Copilot", icon: Sparkles, shortcut: shortcut("⌘K"), run: () => setShowAiPanel((v) => !v) },
    { group: "Studio", label: "Settings & updates", icon: Settings, shortcut: shortcut("⌘,"), run: () => {
      setSettingsInitialTab("general");
      setShowSettingsModal(true);
    } },
  ];

  const handleTopbarMouseDown = (e: React.MouseEvent<HTMLElement>) => {
    if (e.button !== 0) return;
    const target = e.target as HTMLElement | null;
    if (target?.closest("button, input, select, option, a, .tool-menu")) return;
    if (e.detail === 2) {
      void getCurrentWindow().toggleMaximize();
    } else {
      void getCurrentWindow().startDragging();
    }
  };

  return (
    <div className="app-shell" data-platform={isMac ? "mac" : "other"}>
      {/* Top Toolbar */}
      <header className="topbar" onMouseDown={handleTopbarMouseDown}>
        <button
          type="button"
          className="brand"
          style={{ border: "none", background: "transparent", padding: 0, cursor: "pointer" }}
          title="Visit streamlineanalytics.ai/streamline-studio"
          onClick={() => {
            void invoke("open_website").catch((err) => showToast(String(err)));
          }}
        >
          <img src={studioIcon} alt="" className="brand-logo" draggable={false} />
          <span>Streamline Studio</span>
        </button>

        {activeAnalysis ? <>
          <span className="analysis-context" title={activeAnalysis.sourceLabel}>{activeAnalysis.sourceLabel}</span>
          <button className="btn" onClick={newQuery} title={shortcut("New Query Tab (⌘T)")}>
            <Plus size={14} /> New query
          </button>
        </> : <>
        <select
          className="select-input topbar-conn-select"
          aria-label="Active connection"
          title={activeConn?.name || "Select a connection"}
          value={activeConn?.id || ""}
          onChange={(e) => {
            const c = connections.find((x) => x.id === e.target.value);
            if (c) {
              loadDatabaseOptions(c);
              const knownDbs = databasesByConn[c.id] || [];
              const nextDb =
                c.database && (knownDbs.length === 0 || knownDbs.includes(c.database))
                  ? c.database
                  : knownDbs[0] || c.database || "";
              setSelectedConnId(c.id);
              setSelectedDb(nextDb);
              if (activeTab) {
                updateTab(activeTab.id, { connectionId: c.id, database: nextDb });
              }
            }
          }}
        >
          <option value="">Select Connection...</option>
          {activeModel && <option value={activeModel.profile.id}>[DAX] {activeModel.profile.name}</option>}
          {connections.map((c) => (
            <option key={c.id} value={c.id}>
              [{c.engine === "sql_server" ? "SQL" : c.engine === "power_bi" ? "DAX" : c.engine.toUpperCase()}] {c.name}
            </option>
          ))}
        </select>

        {activeConn && (() => {
          if (activeModel) return (
            <select className="select-input topbar-db-input" aria-label="Active semantic model" value={activeConn.id}
              title={activeModel.profile.database}
              onChange={(e) => {
                const next = models.get(e.target.value)?.profile;
                if (!next) return;
                setSelectedConnId(next.id);
                setSelectedDb(next.database);
                if (activeTab) updateTab(activeTab.id, { connectionId: next.id, database: next.database });
              }}>
              {activeModel.siblings.map((model) => (
                <option key={model.id} value={model.id}>{model.database}</option>
              ))}
            </select>
          );
          const currentDbVal = activeDb;
          const rawList = databasesByConn[activeConn.id] || [];
          const options =
            currentDbVal && !rawList.includes(currentDbVal)
              ? [currentDbVal, ...rawList]
              : rawList;
          if (options.length > 0) {
            return (
              <select
                className="select-input topbar-db-input"
                onFocus={() => loadDatabaseOptions(activeConn)}
                title={activeConn.engine === "power_bi" ? "Active Semantic Model (synced with Object Explorer)" : "Active Database / Schema (synced with Object Explorer)"}
                value={currentDbVal}
                onChange={(e) => {
                  setSelectedDb(e.target.value);
                  if (activeTab) {
                    updateTab(activeTab.id, { database: e.target.value });
                  }
                }}
              >
                {!currentDbVal && (
                  <option value="">
                    {activeConn.engine === "power_bi" ? "Select Semantic Model..." : "Select Database..."}
                  </option>
                )}
                {options.map((db) => (
                  <option key={db} value={db}>
                    {db}
                  </option>
                ))}
              </select>
            );
          }
          return (
            <input
              className="text-input topbar-db-input"
              onFocus={() => loadDatabaseOptions(activeConn)}
              placeholder={activeConn.engine === "power_bi" ? "Semantic Model" : "Database / Schema"}
              value={currentDbVal}
              onChange={(e) => {
                setSelectedDb(e.target.value);
                if (activeTab) {
                  updateTab(activeTab.id, { database: e.target.value });
                }
              }}
            />
          );
        })()}

        <div className="toolbar-sep" />

        {!activeTab?.running ? (
          <button
            className="btn btn-primary"
            disabled={!activeTab || !!activeTab.definitionPreview}
            onClick={() => runQuery("none")}
            title={activeTab?.definitionPreview ? "Read-only Fabric definition" : shortcut("Run Query or Selection (⌘↵ / F5)")}
          >
            <Play size={13} fill="currentColor" /> Execute
          </button>
        ) : (
          <button className="btn btn-danger" onClick={cancelActiveQuery}>
            <Square size={12} fill="currentColor" /> Cancel
          </button>
        )}

        {activeConn && (
          <>
            <button
              className="btn"
              disabled={!activeTab || !!activeTab.definitionPreview || activeTab.running}
              onClick={() => runQuery("estimated")}
              title={
                activeConn.engine === "power_bi"
                  ? "DAX Query Plan (Physical + Logical Plan via XMLA Trace — requires Fabric/Premium or Local Desktop)"
                  : activeConn.engine === "athena"
                  ? "Estimated Execution Plan (EXPLAIN FORMAT JSON — zero data scanned)"
                  : activeConn.engine === "snowflake"
                  ? "Estimated Execution Plan (EXPLAIN USING JSON — zero compute scan)"
                  : activeConn.engine === "databricks"
                  ? "Estimated Execution Plan (EXPLAIN FORMATTED — Spark/Photon physical plan)"
                  : "Estimated Execution Plan (SHOWPLAN_XML)"
              }
            >
              <GitBranch size={13} /> <span className="toolbar-label">{activeConn.engine === "power_bi" ? "Query Plan" : "Est. Plan"}</span>
            </button>
            <button
              className="btn"
              disabled={!activeTab || !!activeTab.definitionPreview || activeTab.running}
              onClick={() => runQuery("actual")}
              title={
                activeConn.engine === "power_bi"
                  ? "DAX Server Timings (FE / SE / xmSQL / CALLBACKDATAID + Query Plan via XMLA Trace — requires Fabric/Premium or Local Desktop)"
                  : activeConn.engine === "athena"
                  ? "Actual Execution Plan (EXPLAIN ANALYZE — runs query with real stage metrics)"
                  : activeConn.engine === "databricks"
                  ? "Cost Execution Plan (EXPLAIN COST)"
                  : activeConn.engine === "snowflake"
                  ? "Actual Execution Plan (runs query + GET_QUERY_OPERATOR_STATS)"
                  : "Actual Execution Plan (SET STATISTICS XML ON — real row counts & missing index hints)"
              }
            >
              <Gauge size={13} /> <span className="toolbar-label">{activeConn.engine === "power_bi" ? "Timings" : "Act. Plan"}</span>
            </button>
          </>
        )}

        </>}

        <div className="topbar-right">
          {activeConn?.engine === "bigquery" && activeConn.auth_mode === "google_sso" && (
            <button
              className="btn"
              style={{ borderColor: "rgba(66, 133, 244, 0.55)", color: "var(--accent-bigquery)" }}
              disabled={authBusy}
              title="Sign in via Google Cloud OAuth2 Browser SSO"
              onClick={async () => {
                setAuthBusy(true);
                showToast("Opening browser for Google Cloud SSO...");
                try {
                  const m = await invoke<string>("google_sso_login", { profile: activeConn });
                  showToast(m);
                } catch (e) {
                  showToast(String(e));
                } finally {
                  setAuthBusy(false);
                }
              }}
            >
              <LogIn size={13} /> {authBusy ? "Signing in..." : "Google SSO"}
            </button>
          )}
          {activeConn?.engine === "athena" && activeConn.auth_mode === "aws_sso" && (
            <button
              className="btn"
              style={{ borderColor: "rgba(249, 115, 22, 0.55)", color: "var(--accent-athena)" }}
              disabled={authBusy}
              title="Sign in via Native AWS IAM Identity Center Browser SSO (App Sandbox compatible)"
              onClick={async () => {
                setAuthBusy(true);
                showToast("Opening browser for AWS IAM Identity Center SSO...");
                try {
                  const m = await invoke<string>("aws_native_sso_login", { profile: activeConn });
                  showToast(m);
                } catch (e) {
                  showToast(String(e));
                } finally {
                  setAuthBusy(false);
                }
              }}
            >
              <LogIn size={13} /> {authBusy ? "Signing in..." : "AWS SSO"}
            </button>
          )}
          {activeConn?.engine === "athena" && activeConn.auth_mode === "aws_profile" && (
            <button
              className="btn"
              style={{ borderColor: "rgba(249, 115, 22, 0.55)", color: "var(--accent-athena)" }}
              disabled={authBusy}
              title={`Sign in to AWS SSO (${activeConn.aws_profile || "default"})`}
              onClick={async () => {
                setAuthBusy(true);
                showToast(`Opening browser for AWS SSO login (${activeConn.aws_profile || "default"})...`);
                try {
                  const m = await invoke<string>("aws_sso_login", {
                    awsProfile: activeConn.aws_profile || "default",
                  });
                  showToast(m);
                } catch (e) {
                  showToast(String(e));
                } finally {
                  setAuthBusy(false);
                }
              }}
            >
              <LogIn size={13} /> {authBusy ? "Signing in..." : "AWS SSO"}
            </button>
          )}
          {activeConn?.engine === "databricks" && activeConn.auth_mode === "databricks_cli" && (
            <button
              className="btn"
              style={{ borderColor: "rgba(244, 63, 94, 0.5)", color: "var(--accent-databricks)" }}
              disabled={authBusy}
              title={`Sign in via Databricks CLI OAuth (${activeConn.host})`}
              onClick={async () => {
                setAuthBusy(true);
                showToast(`Opening browser for Databricks OAuth (${activeConn.host})...`);
                try {
                  const m = await invoke<string>("databricks_cli_login", { host: activeConn.host });
                  showToast(m);
                } catch (e) {
                  showToast(String(e));
                } finally {
                  setAuthBusy(false);
                }
              }}
            >
              <LogIn size={13} /> {authBusy ? "Signing in..." : "Databricks OAuth"}
            </button>
          )}
          {activeConn?.auth_mode === "entra_sso" && (
            <button
              className="btn"
              style={{ borderColor: "rgba(34, 211, 238, 0.45)", color: "var(--accent-fabric)" }}
              disabled={authBusy}
              title="Sign in or switch Microsoft Entra ID account via Browser SSO (MFA)"
              onClick={async () => {
                setAuthBusy(true);
                showToast("Opening browser for Microsoft Entra ID SSO sign-in...");
                try {
                  const m = await invoke<string>("entra_sso_login", { profile: activeConn });
                  showToast(m);
                } catch (e) {
                  showToast(String(e));
                } finally {
                  setAuthBusy(false);
                }
              }}
            >
              <LogIn size={13} /> {authBusy ? "Signing in..." : "Entra SSO"}
            </button>
          )}
          {activeConn?.auth_mode === "azure_cli" && (
            <>
              <button
                className="btn btn-ghost"
                disabled={authBusy}
                title="Refresh Azure CLI Entra ID Token"
                onClick={async () => {
                  try {
                    const m = await invoke<string>("refresh_azure_token");
                    showToast(m);
                  } catch (e) {
                    showToast(String(e));
                  }
                }}
              >
                <RefreshCw size={13} />
              </button>
              <button
                className="btn btn-ghost"
                disabled={authBusy}
                title="Sign in via Azure CLI (`az login`)"
                onClick={async () => {
                  setAuthBusy(true);
                  showToast("Opening browser for Azure Entra ID login...");
                  try {
                    const m = await invoke<string>("azure_cli_login");
                    showToast(m);
                  } catch (e) {
                    showToast(String(e));
                  } finally {
                    setAuthBusy(false);
                  }
                }}
              >
                <LogIn size={13} /> <span className="toolbar-label">Azure Login</span>
              </button>
            </>
          )}
          <div className="toolbar-sep" />
          {activeConn && (
            <button className="btn btn-ghost" title="ER Diagram & View Lineage" onClick={openDiagram}>
              <Network size={15} /> ERD
            </button>
          )}
          <button className="btn trace-launch" title="End-to-end lineage across SQL, Fabric, Athena and Power BI"
            onClick={openTrace}>
            <Workflow size={15} /> Trace
          </button>
          <ToolMenu label="Tools" primary tools={tools} />
          <button
            className={`btn ${showAiPanel ? "btn-primary" : ""}`}
            title={shortcut("AI SQL Copilot — Generate, Validate & Optimize SQL (⌘K)")}
            onClick={() => setShowAiPanel((prev) => !prev)}
          >
            <Sparkles size={13} /> AI
          </button>
          <button
            className="btn"
            title="Add New Connection"
            onClick={() => {
              setEditingConn(null);
              setShowConnModal(true);
            }}
          >
            <Plus size={13} /> <span className="toolbar-label">Connect</span>
          </button>
          {updateInfo?.update_available && (
            <button
              className="btn btn-update-pill"
              title={`Streamline Studio v${updateInfo.latest_version} is available — click to update`}
              onClick={() => setShowUpdateModal(true)}
            >
              <ArrowUpCircle size={13} /> v{updateInfo.latest_version}
            </button>
          )}
          <button
            className="btn btn-ghost"
            title={shortcut("Settings & Updates (⌘,)")}
            onClick={() => {
              setSettingsInitialTab("general");
              setShowSettingsModal(true);
            }}
          >
            <Settings size={14} />
          </button>
        </div>
      </header>

      <WorkspaceTabs tabs={tabs} activeId={activeTabId} explorerVisible={explorerVisible}
        toggleExplorer={() => activeAnalysis ? setAnalysisExplorer((v) => !v) : setQueryExplorer((v) => !v)}
        select={selectTab} close={(id) => void closeTabs({ type: "close", id })}
        newQuery={newQuery} menu={(tab, x, y) => setTabCtxMenu({ tab, x, y })}>
        <button className="btn btn-ghost" title={shortcut("Open SQL / DAX File (⌘O)")} onClick={() => void handleOpenSqlFile()}>
          <FolderOpen size={14} />
        </button>
        {activeTab && <>
          <button className="btn btn-ghost"
            title={activeTab.definitionPreview ? "Save a local copy of this definition" : shortcut("Save SQL / DAX File (⌘S, ⇧⌘S Save As)")}
            onClick={() => void handleSaveSqlFile(false)}>
            <Save size={14} />
          </button>
          {!activeTab.definitionPreview && (
            <button className="btn btn-ghost" title={activeConn?.engine === "power_bi" || activeTab.title.toLowerCase().endsWith(".dax")
              ? shortcut("Format DAX Offline (⇧⌥F)") : shortcut("Format SQL (⇧⌥F)")} onClick={handleFormatSql}>
              <AlignLeft size={14} /> Format
            </button>
          )}
        </>}
      </WorkspaceTabs>

      {!!daxTools.length && !activeAnalysis && (
        <nav className="dax-ribbon" aria-label="DAX shortcuts">
          <span className="badge badge-power_bi">DAX</span>
          {daxTools.filter((tool) => tool.pinned).map(({ label, icon: Icon, hint, run, disabled }) => (
            <button key={label} className="btn btn-ghost" onClick={run} title={hint ?? label} disabled={disabled}>
              <Icon size={14} /> {label}
            </button>
          ))}
          <ToolMenu label="More DAX" tools={[...daxTools, ...fileTools]} />
        </nav>
      )}

      {/* Main Split Workspace */}
      <div className={`workspace${explorerVisible || !current ? "" : " explorer-hidden"}`}>
        <ObjectExplorer
          width={sidebarWidth}
          connections={connections}
          activeConnectionId={activeConn?.id ?? null}
          activeDatabase={activeDb || null}
          onSelectConnection={(c) => {
            setSelectedConnId(c.id);
            setSelectedDb(c.database);
            if (activeTab && !activeTab.definitionPreview && !activeTab.dirty && !activeTab.running) {
              updateTab(activeTab.id, { connectionId: c.id, database: c.database });
            }
          }}
          onNewConnection={() => {
            setEditingConn(null);
            setShowConnModal(true);
          }}
          onEditConnection={(c) => {
            setEditingConn(c);
            setShowConnModal(true);
          }}
          onDeleteConnection={handleDeleteConnection}
          onMoveConnectionToGroup={handleMoveConnectionToGroup}
          onRenameGroup={handleRenameConnectionGroup}
          onToast={showToast}
          onSelectTop1000={handleSelectTop1000}
          onCountRows={handleCountRows}
          onProfileObject={handleProfileObject}
          onDiagramObject={(profile, database, obj) => openAnalysis({
            kind: "diagram", profile, database, focus: obj.schema ? `${obj.schema}.${obj.name}` : obj.name,
          })}
          onScriptObject={handleScriptObject}
          onNewQueryInDb={handleNewQueryInDb}
          onVertipaqDatabase={(profile, database) => openAnalysis({
            kind: "vertipaq", profile: modelForDatabase(profile, database), database,
          })}
          onQueryBuilderDatabase={(conn, db) => modelTool("builder", conn, db)}
          onAllQueriesDatabase={(conn, db) => modelTool("queries", conn, db)}
          onExportDataDatabase={(conn, db, table) => modelTool("export", conn, db, table)}
          onBpaDatabase={(conn, db) => modelTool("bpa", conn, db)}
          onRefreshHistoryDatabase={(conn, db) => modelTool("refresh", conn, db)}
          onLineageMeasure={(profile, database, focus) => openAnalysis({
            kind: "measures", profile: modelForDatabase(profile, database), database, focus,
          })}
          onE2eTrace={(profile, database, focus, autoAttachSql) => openAnalysis({
            kind: "trace", profile: modelForDatabase(profile, database), database, focus,
            autoRun: database === "__ALL__" || !!focus?.startsWith("code:fabric_"), autoAttachSql,
          })}
          onFabricModels={(id, models) => setModelWorkspaces((prev) => ({ ...prev, [id]: models }))}
          loadDatabases={loadDatabases}
          savedConnection={savedConnection}
          onSelectDatabase={(conn, db) => {
            setSelectedConnId(conn.id);
            setSelectedDb(db);
            if (activeTab && !activeTab.definitionPreview && !activeTab.dirty && !activeTab.running) {
              updateTab(activeTab.id, { connectionId: conn.id, database: db });
            }
          }}
          onCopyText={(text, label) => {
            navigator.clipboard.writeText(text);
            showToast(`Copied ${label}: ${text}`);
          }}
          onSchemaLoaded={(conn, db, objs) => {
            schemas.current.set(JSON.stringify([conn.id, db]), objs);
            if (activeConnRef.current?.id !== conn.id || activeDbRef.current !== db) return;
            schemaObjectsRef.current = objs;
            setSchemaVersion((v) => v + 1);
          }}
        />

        <div
          className={`resizer-v ${draggingAxis === "v" ? "dragging" : ""}`}
          onMouseDown={() => setDraggingAxis("v")}
          title="Drag to resize Object Explorer"
        />

        <main className="main-pane" ref={mainPaneRef}>
          {tabs.filter(isAnalysis).map((tab) => (
            <section key={tab.id} id={tab.id} role="tabpanel" aria-labelledby={`tab-${tab.id}`}
              className={`analysis-panel analysis-${tab.kind}`} hidden={tab.id !== activeTabId}>
              <AnalysisPanel tab={tab} connections={connections} dispatch={dispatch}
                loadDatabases={loadDatabases} onEditMeasure={setMeasureEditTarget}
                onOpenQuery={openFromAnalysis} onToast={showToast} />
            </section>
          ))}
          {activeAnalysis ? null : !activeTab ? (
            <div className="empty-workspace">
              <button
                type="button"
                className="welcome-brand"
                title="Visit streamlineanalytics.ai/streamline-studio"
                onClick={() => {
                  void invoke("open_website").catch((err) => showToast(String(err)));
                }}
              >
                <span className="welcome-icon" aria-hidden="true">
                  <img src={studioIcon} width="88" height="88" alt="" draggable={false} />
                  <span className="welcome-bars"><i /><i /><i /></span>
                </span>
                <span className="welcome-title">Streamline Studio</span>
                <span className="welcome-site">
                  streamlineanalytics.ai/streamline-studio <ExternalLink size={12} aria-hidden="true" />
                </span>
              </button>
              <p className="welcome-hint">
                Explore a connection, start a query or trace a report back to its sources.
              </p>
              <div className="empty-workspace-actions">
                <button
                  className="btn btn-primary"
                  onClick={() => {
                    newQuery();
                  }}
                >
                  <Plus size={13} /> New {activeConn?.engine === "power_bi" ? "DAX" : "SQL"} Query
                </button>
                <button className="btn" onClick={() => void handleOpenSqlFile()}>
                  <FolderOpen size={13} /> Open File
                </button>
                <button
                  className="btn"
                  onClick={() => void handleOpenVpaxOffline()}
                  title="Open an existing .vpax VertiPaq archive offline (Streamline Studio, DAX Studio, or Bravo)"
                >
                  <Gauge size={13} /> Open .vpax
                </button>
                <button
                  className="btn"
                  onClick={() => void handleOpenTmdlOffline()}
                  title="Run Best Practice Analyzer & Measure Lineage offline on a local Git PBIP / .SemanticModel TMDL folder"
                >
                  <FileCode2 size={13} /> Open PBIP / TMDL
                </button>
                <button className="btn trace-launch" onClick={openTrace}
                  title="Trace a model, table or report across Fabric, SQL and Athena">
                  <Workflow size={14} /> Trace lineage
                </button>
                <button
                  className="btn"
                  onClick={() => {
                    setEditingConn(null);
                    setShowConnModal(true);
                  }}
                >
                  <Plus size={13} /> Add Connection
                </button>
              </div>
            </div>
          ) : (
            <section className="query-workspace" id="query-workspace" role="tabpanel" aria-labelledby={`tab-${activeTab.id}`}>
              {/* Monaco SQL Editor (lazy-loaded selective core — L02) */}
              <div className="editor-pane" style={{ height: `${editorPct}%` }}>
                <Suspense
                  fallback={
                    <div style={{ height: "100%", display: "flex", alignItems: "center", justifyContent: "center", color: "var(--text-muted)", fontSize: 12 }}>
                      Loading editor...
                    </div>
                  }
                >
                  <SqlCodeEditor
                    tabId={activeTab.id}
                    height="100%"
                    language={
                      activeTab.definitionPreview === "py"
                        ? "python"
                        : activeTab.definitionPreview === "json"
                        ? "json"
                        : activeConn?.engine === "power_bi" || activeTab.title.toLowerCase().endsWith(".dax")
                        ? "msdax"
                        : "sql"
                    }
                    theme={resolvedTheme === "light" ? "vs" : "vs-dark"}
                    value={activeTab.sql}
                    onChange={(val) => {
                      if (!activeTab.definitionPreview && activeTab.id === activeTabIdRef.current) {
                        updateTab(activeTab.id, { sql: val ?? "", dirty: true });
                      }
                    }}
                    onMount={handleEditorMount}
                    options={{
                      readOnly: !!activeTab.definitionPreview,
                      // Nested JSON can pin several headings over the lines being inspected.
                      stickyScroll: { enabled: !activeTab.definitionPreview },
                      // Monaco 0.52 cancels pending cursor highlights on model changes
                      // with an unhandled rejection. Keep selection highlighting.
                      occurrencesHighlight: "off",
                      selectionHighlight: true,
                      fontSize: settings.editorFontSize,
                      fontFamily: '"SF Mono", "JetBrains Mono", Menlo, monospace',
                      minimap: { enabled: settings.minimap },
                      lineNumbers: settings.lineNumbers ? "on" : "off",
                      scrollBeyondLastLine: false,
                      automaticLayout: true,
                      wordWrap: settings.wordWrap ? "on" : "off",
                      quickSuggestions: settings.intellisense,
                      suggestOnTriggerCharacters: settings.intellisense,
                      padding: { top: 10 },
                      renderLineHighlight: "all",
                    }}
                  />
                </Suspense>
              </div>

              <div
                className={`resizer-h ${draggingAxis === "h" ? "dragging" : ""}`}
                onMouseDown={() => setDraggingAxis("h")}
                title="Drag to resize Editor / Results"
              />

              {/* Bottom Results / Messages / Plan Pane */}
              <section className="output-pane">
            <div className="output-header">
              <button
                className={`output-tab ${activeTab?.activeOutputTab === "results" ? "active" : ""}`}
                onClick={() => activeTab && updateTab(activeTab.id, { activeOutputTab: "results" })}
              >
                <Table2 size={13} /> Results
                {activeGrid && (
                  <span style={{ color: "var(--text-muted)", fontSize: 11 }}>
                    ({activeGrid.total_rows_read.toLocaleString()})
                  </span>
                )}
              </button>

              <button
                className={`output-tab ${activeTab?.activeOutputTab === "messages" ? "active" : ""}`}
                onClick={() => activeTab && updateTab(activeTab.id, { activeOutputTab: "messages" })}
              >
                <Terminal size={13} /> Messages
              </button>

              <button
                className={`output-tab ${activeTab?.activeOutputTab === "plan" ? "active" : ""}`}
                onClick={() => activeTab && updateTab(activeTab.id, { activeOutputTab: "plan" })}
              >
                <GitBranch size={13} /> Execution Plan
              </button>

              {(activeConn?.engine === "power_bi" || activeTab?.result?.server_timings) && (
                <button
                  className={`output-tab ${activeTab?.activeOutputTab === "timings" ? "active" : ""}`}
                  onClick={() => activeTab && updateTab(activeTab.id, { activeOutputTab: "timings" })}
                >
                  <Gauge size={13} /> Server Timings
                  {activeTab?.result?.server_timings && (
                    <span style={{ color: "var(--accent-power_bi)", fontSize: 11, marginLeft: 4 }}>
                      ({activeTab.result.server_timings.total_ms}ms)
                    </span>
                  )}
                </button>
              )}

              {activeTab?.result && activeTab.result.result_sets.length > 1 && (
                <select
                  className="select-input"
                  style={{ height: 24, marginLeft: 8 }}
                  value={activeTab.activeResultSetIdx}
                  onChange={(e) =>
                    updateTab(activeTab.id, { activeResultSetIdx: Number(e.target.value) })
                  }
                >
                  {activeTab.result.result_sets.map((rs, i) => (
                    <option key={i} value={i}>
                      Result Set {i + 1} ({rs.total_rows_read.toLocaleString()} rows)
                    </option>
                  ))}
                </select>
              )}

              {activeTab?.activeOutputTab === "results" && activeGrid && (
                <div style={{ marginLeft: "auto", display: "flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
                  <input
                    className="text-input"
                    style={{ height: 24, width: 145 }}
                    placeholder="Filter rows..."
                    value={gridFilter}
                    onChange={(e) => setGridFilter(e.target.value)}
                  />
                  <button
                    className="btn"
                    style={{ height: 24, padding: "0 8px" }}
                    onClick={() => void handleProfileGrid()}
                    title="Profile every column (null %, distincts, min/max/avg, top-5 distributions)"
                  >
                    <BarChart3 size={11} /> Profile
                  </button>
                  {activeConn?.engine !== "power_bi" && (
                    <button
                      className={`btn ${gridEditMode ? "btn-primary" : ""}`}
                      style={{ height: 24, padding: "0 8px" }}
                      onClick={() => {
                        const next = !gridEditMode;
                        setGridEditMode(next);
                        setEditingCell(null);
                        if (next) {
                          setEditTargetTable(inferFromTableFromSql(activeTab?.sql || ""));
                          setEditKeyCol(activeGrid.columns[0]?.name || "");
                        } else {
                          setGridEdits({});
                        }
                      }}
                      title="Inline Grid Editor (stage cell edits and preview safe UPDATE SQL)"
                    >
                      <Pencil size={11} /> {gridEditMode ? "Editing" : "Edit"}
                    </button>
                  )}
                  <button className="btn" style={{ height: 24, padding: "0 8px" }} onClick={copyGridWithHeaders} title="Copy grid with headers (TSV)">
                    <Copy size={11} /> Copy
                  </button>
                  <button
                    className="btn"
                    style={{ height: 24, padding: "0 8px" }}
                    onClick={() => handleExport("xlsx")}
                    title="Export Results to Excel (.xlsx)"
                  >
                    <Download size={11} /> XLSX
                  </button>
                  <button
                    className="btn"
                    style={{ height: 24, padding: "0 8px" }}
                    onClick={() => handleExport("csv")}
                    title="Export Results to CSV"
                  >
                    CSV
                  </button>
                  <button
                    className="btn"
                    style={{ height: 24, padding: "0 8px" }}
                    onClick={() => handleExport("parquet")}
                    title="Export Results to Apache Parquet"
                  >
                    Parquet
                  </button>
                </div>
              )}
            </div>

            {activeTab?.activeOutputTab === "results" && (
              <div className="grid-wrap">
                {gridEditMode && activeGrid && (
                  <div className="grid-edit-bar">
                    <span style={{ fontSize: 11, fontWeight: 600 }}>Inline Edit Mode:</span>
                    <input
                      className="text-input"
                      style={{ height: 24, width: 170, fontFamily: "var(--font-mono)", fontSize: 11 }}
                      value={editTargetTable}
                      onChange={(e) => setEditTargetTable(e.target.value)}
                      placeholder="Target table (e.g. dbo.orders)"
                    />
                    <input
                      className="text-input"
                      style={{ height: 24, width: 110, fontFamily: "var(--font-mono)", fontSize: 11 }}
                      value={editKeyCol}
                      onChange={(e) => setEditKeyCol(e.target.value)}
                      placeholder="Key col (PK)"
                    />
                    <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
                      Double-click a cell to edit · {Object.keys(gridEdits).length} staged
                    </span>
                    <div style={{ marginLeft: "auto", display: "flex", gap: 6 }}>
                      <button
                        className="btn"
                        style={{ height: 24, fontSize: 11 }}
                        disabled={Object.keys(gridEdits).length === 0}
                        onClick={() => setGridEdits({})}
                      >
                        Discard
                      </button>
                      <button
                        className="btn btn-primary"
                        style={{ height: 24, fontSize: 11 }}
                        disabled={Object.keys(gridEdits).length === 0}
                        onClick={() => setEditPreviewSql(buildStagedUpdateSql())}
                      >
                        Preview UPDATE SQL ({Object.keys(gridEdits).length})
                      </button>
                    </div>
                  </div>
                )}
                {activeGrid ? (
                  <table className="data-grid">
                    <thead>
                      <tr>
                        <th className="row-num">#</th>
                        {activeGrid.columns.map((c, idx) => (
                          <th key={idx}>
                            {c.name}
                            <span className="col-type">{c.data_type}</span>
                          </th>
                        ))}
                      </tr>
                    </thead>
                    <tbody>
                      {filteredRows.slice(0, 2000).map((row, rIdx) => (
                        <tr key={rIdx}>
                          <td className="row-num">{rIdx + 1}</td>
                          {row.map((cell, cIdx) => {
                            const editKey = `${rIdx}:${cIdx}`;
                            const isDirty = Object.prototype.hasOwnProperty.call(gridEdits, editKey);
                            const displayVal = isDirty ? gridEdits[editKey] : cell;
                            const isEditingThis = editingCell?.r === rIdx && editingCell?.c === cIdx;
                            return (
                              <td
                                key={cIdx}
                                className={isDirty ? "cell-dirty" : undefined}
                                title={displayVal ?? "NULL"}
                                onClick={() => {
                                  if (!gridEditMode) {
                                    navigator.clipboard.writeText(displayVal ?? "NULL");
                                    showToast("Copied cell value");
                                  }
                                }}
                                onDoubleClick={() => {
                                  if (gridEditMode) {
                                    setEditingCell({ r: rIdx, c: cIdx, val: displayVal ?? "" });
                                  }
                                }}
                              >
                                {isEditingThis ? (
                                  <input
                                    autoFocus
                                    className="text-input"
                                    style={{ height: 22, width: "100%", padding: "0 4px", fontSize: 12 }}
                                    value={editingCell.val}
                                    onChange={(e) => setEditingCell({ ...editingCell, val: e.target.value })}
                                    onBlur={() => {
                                      setGridEdits((prev) => ({
                                        ...prev,
                                        [editKey]: editingCell.val === "NULL" ? null : editingCell.val,
                                      }));
                                      setEditingCell(null);
                                    }}
                                    onKeyDown={(e) => {
                                      if (e.key === "Enter") {
                                        setGridEdits((prev) => ({
                                          ...prev,
                                          [editKey]: editingCell.val === "NULL" ? null : editingCell.val,
                                        }));
                                        setEditingCell(null);
                                      } else if (e.key === "Escape") {
                                        setEditingCell(null);
                                      }
                                    }}
                                  />
                                ) : displayVal === null ? (
                                  <span className="null-pill">NULL</span>
                                ) : (
                                  displayVal
                                )}
                              </td>
                            );
                          })}
                        </tr>
                      ))}
                    </tbody>
                  </table>
                ) : (
                  <div style={{ padding: 20, color: "var(--text-muted)" }}>
                    {activeTab?.definitionPreview
                      ? "Read-only Fabric definition. Copy text or save a local copy."
                      : activeTab?.running
                      ? "Executing query..."
                      : shortcut("Press ⌘↵ or F5 to execute query (runs selected text if highlighted).")}
                  </div>
                )}
                {filteredRows.length > 2000 && (
                  <div style={{ padding: 10, color: "var(--text-secondary)", fontSize: 12 }}>
                    Showing first 2,000 of {filteredRows.length.toLocaleString()} loaded rows in grid. Use{" "}
                    <strong>XLSX / CSV / Parquet</strong> export to save all{" "}
                    {activeGrid?.rows.length.toLocaleString()} rows.
                  </div>
                )}
              </div>
            )}

            {activeTab?.activeOutputTab === "messages" && (
              <div className="messages-pane">
                {activeTab.error && (
                  <div className="msg-error" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10, flexWrap: "wrap" }}>
                    <span>ERROR: {activeTab.error}</span>
                    {(() => {
                      const failedConn =
                        (activeTab.failedRequest &&
                          connectionById(activeTab.failedRequest.connectionId)) ||
                        activeConn;
                      if (
                        !failedConn ||
                        !/sso token|sso session|aws sso login|token expired|expired token|expiredtoken|token has expired|has been expired|requestexpired|missing or expired|unauthorized|http 401|401 unauthorized|invalid_grant|invalid_token|interaction_required|login_required|aadsts|re-authenticate|sign-in was cancelled|sign in again|session expired|390114/i.test(
                          activeTab.error
                        )
                      ) {
                        return null;
                      }
                      return (
                        <button
                          className="btn"
                          style={{
                            height: 24,
                            fontSize: 11,
                            borderColor: "var(--accent-warn)",
                            color: "var(--accent-warn)",
                          }}
                          disabled={authBusy}
                          onClick={async () => {
                            const capturedReq = activeTab.failedRequest;
                            if (!capturedReq) return;
                            const capturedConn = failedConn;
                            const capturedTabId = activeTab.id;
                            const capturedRunId = capturedReq.runId;
                            const capturedDb = capturedReq.database || activeTab.database || capturedConn.database || "";
                            const capturedSql = capturedReq.sql;
                            const capturedPlanMode = capturedReq.planMode;
                            const capturedScalar = Boolean(capturedReq.scalarPreview);
                            const frozenReplay = {
                              effectiveEstPlan: capturedReq.effectiveEstPlan,
                              effectiveActPlan: capturedReq.effectiveActPlan,
                              maxRows: capturedReq.maxRows,
                            };
                            setAuthBusy(true);
                            showToast(`Signing in to ${capturedConn.name}...`);
                            try {
                              const msg = await invoke<string>("reauthenticate_connection", {
                                profile: capturedConn,
                              });
                              showToast(msg);
                              const liveTab = tabsRef.current.find((t) => t.id === capturedTabId);
                              const liveDb = liveTab?.database || capturedConn.database || "";
                              // C03 & N06: Replay immutable payload ONCE only if tab is still active, idle,
                              // destination unchanged, AND the original failure generation is still current!
                              if (
                                liveTab &&
                                activeTabIdRef.current === capturedTabId &&
                                !liveTab.running &&
                                liveTab.failedRequest?.runId === capturedRunId &&
                                liveTab.connectionId === capturedConn.id &&
                                liveDb === capturedDb &&
                                capturedSql.trim()
                              ) {
                                void runQueryRef.current(
                                  capturedPlanMode,
                                  capturedSql,
                                  { ...liveTab, database: capturedDb, connectionId: capturedConn.id },
                                  capturedConn,
                                  capturedScalar,
                                  true,
                                  frozenReplay
                                );
                              } else {
                                showToast(
                                  `Signed in to ${capturedConn.name}. Tab state changed or a newer run started, so the previous query was not auto-replayed.`
                                );
                              }
                            } catch (e) {
                              showToast(String(e));
                            } finally {
                              setAuthBusy(false);
                            }
                          }}
                        >
                          <LogIn size={11} /> {authBusy ? "Signing in..." : `Sign In to ${failedConn.name} & Retry`}
                        </button>
                      );
                    })()}
                  </div>
                )}
                {activeTab.result?.messages.map((m, i) => (
                  <div key={i} className={`msg-${m.level}`}>
                    {m.text}
                  </div>
                ))}
                {!activeTab.error && !activeTab.result && (
                  <div style={{ color: "var(--text-muted)" }}>No messages yet.</div>
                )}
              </div>
            )}

            {activeTab?.activeOutputTab === "timings" && (
              <DaxTimingsView
                tabId={activeTab.id}
                preferredSubTab={activeTab.preferredTimingsSubTab}
                timings={activeTab.result?.server_timings}
                daxPlan={activeTab.result?.dax_plan}
                messages={activeTab.result?.messages}
                onToast={showToast}
                onOptimizeWithAi={() => {
                  setShowAiPanel(true);
                  setAiSeedRequest({
                    id: Date.now(),
                    prompt:
                      "Analyze these DAX Server Timings (FE/SE split, CALLBACKDATAID, xmSQL scans) and rewrite my DAX query / measure for maximum VertiPaq Storage Engine pushdown.",
                    planSummary: activePlanSummary,
                  });
                }}
              />
            )}

            {activeTab?.activeOutputTab === "plan" && (
              <PlanView
                tree={activeTab.result?.plan_tree ?? null}
                xml={activeTab.result?.plan_xml ?? null}
                mode={activeTab.result?.plan_mode ?? null}
                missingIndexes={activeTab.result?.missing_indexes}
                onOpenSql={(title, sql) => {
                  const nt = createTab(activeConn, title, sql, activeTab.database);
                  openQuery(nt);
                }}
                onExplainPlan={(summary) => {
                  setShowAiPanel(true);
                  setAiSeedRequest({
                    id: Date.now(),
                    prompt:
                      "Explain the bottlenecks in this execution plan and suggest concrete SQL or index optimizations.",
                    planSummary: summary,
                  });
                }}
              />
            )}
          </section>
            </section>
          )}
        </main>

        {showAiPanel && (
          <AiPanel
            activeConn={activeConn}
            activeDatabase={activeDb}
            currentSql={activeTab?.definitionPreview ? "" : activeTab?.sql || ""}
            lastError={activeLastError}
            planSummary={activePlanSummary}
            schemaContext={aiSchemaContext}
            aiConfig={aiConfig}
            seedRequest={aiSeedRequest}
            onInsertSql={(sql) => insertQuery(sql, activeConn?.engine === "power_bi" ? "AI_Query.dax" : "AI_Query.sql")}
            onOpenNewTab={(sql) => {
              const nt = createTab(
                activeConn,
                activeConn?.engine === "power_bi" ? "AI_Query.dax" : "AI_Query.sql",
                sql,
                activeDb
              );
              openQuery(nt);
            }}
            onRunSql={(sql, planMode) =>
              insertQuery(sql, activeConn?.engine === "power_bi" ? "AI_Query.dax" : "AI_Query.sql", planMode)
            }
            onOpenSettings={() => {
              setSettingsInitialTab("ai");
              setShowSettingsModal(true);
            }}
            onToast={showToast}
            onClose={() => setShowAiPanel(false)}
          />
        )}
      </div>

      {/* Bottom Status Bar */}
      <footer className="statusbar">
        <div
          style={{
            display: "flex",
            alignItems: "center",
            gap: 10,
            minWidth: 0,
            overflow: "hidden",
          }}
        >
          {activeConn ? (
            <>
              <span className={`badge badge-${activeConn.engine}`} style={{ flexShrink: 0 }}>
                {activeConn.engine === "sql_server"
                  ? "SQL SERVER"
                  : activeConn.engine === "power_bi"
                  ? "DAX"
                  : activeConn.engine}
              </span>
              <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                {activeConn.name}
                {activeDb ? ` · ${activeDb}` : ""}
              </span>
            </>
          ) : (
            <span>Disconnected</span>
          )}
        </div>
        <div style={{ display: "flex", gap: 12, fontFamily: "var(--font-mono)", flexShrink: 0 }}>
          {activeTab?.running && <span style={{ color: "var(--accent-fabric)" }}>Running...</span>}
          {activeTab?.result && (
            <>
              <span>{(activeTab.result.execution_ms / 1000).toFixed(2)}s</span>
              {activeGrid && (
                <span>
                  {activeGrid.total_rows_read.toLocaleString()} rows × {activeGrid.columns.length} cols
                </span>
              )}
              {activeTab.result.data_scanned_bytes != null && (
                <span>
                  Scanned: {(activeTab.result.data_scanned_bytes / (1024 * 1024)).toFixed(2)} MB
                </span>
              )}
            </>
          )}
          <span className="shortcut-hint">{activeAnalysis ? shortcut("Ctrl+Tab Switch tabs · ⌘⇧P Tools") :
            activeTab?.definitionPreview ? shortcut("Read-only definition · ⌘S Save copy") :
            activeTab ? shortcut("⌘↵ / F5 Execute · ⌘F9 Scalar · ⌘/ Comment") : shortcut("⌘T New query · ⌘O Open · ⌘⇧P Tools")}</span>
          <span
            style={{
              cursor: "pointer",
              color: updateInfo?.update_available ? "var(--accent-green)" : "var(--text-muted)",
              fontWeight: updateInfo?.update_available ? 700 : 400,
            }}
            title="Click to check for updates or view release notes"
            onClick={() => setShowUpdateModal(true)}
          >
            {updateInfo?.update_available
              ? `↑ v${updateInfo.latest_version} available`
              : updateInfo
              ? `v${updateInfo.current_version}`
              : "Check Updates"}
          </span>
        </div>
      </footer>

      <Suspense fallback={null}>
      {showConnModal && (
        <ConnectionModal
          initial={editingConn}
          existingGroups={connectionGroups}
          existingConnections={connections}
          onSave={handleSaveConnection}
          onSaveMany={handleSaveManyConnections}
          onClose={() => setShowConnModal(false)}
        />
      )}

      {showImportModal && activeConn && (
        <ImportModal
          profile={activeConn}
          database={activeTab?.database || activeConn.database}
          onClose={() => setShowImportModal(false)}
          onImported={(msg) => showToast(msg)}
        />
      )}

      {showSettingsModal && (
        <SettingsModal
          settings={settings}
          initialTab={settingsInitialTab}
          updateInfo={updateInfo}
          onCheckUpdate={() => void checkAppUpdate(false)}
          onOpenUpdateModal={() => {
            setShowSettingsModal(false);
            setShowUpdateModal(true);
          }}
          onChange={setSettings}
          onAiSaved={(cfg) => setAiConfig(cfg)}
          onClose={() => setShowSettingsModal(false)}
        />
      )}

      {showUpdateModal && (
        <UpdateModal
          info={updateInfo}
          onRefresh={() => checkAppUpdate(false)}
          onToast={showToast}
          onClose={() => setShowUpdateModal(false)}
        />
      )}

      {showHistoryModal && (
        <HistoryModal
          entries={history}
          onLoadCurrent={(entry) => {
            if (!activeTab || activeTab.definitionPreview) {
              const conn = entry.connectionId ? connectionById(entry.connectionId) : activeConn;
              const nt = createTab(conn, undefined, entry.sql, entry.database);
              openQuery(nt);
            } else {
              updateTab(activeTab.id, {
                sql: entry.sql,
                connectionId: entry.connectionId || activeTab.connectionId,
                database: entry.database || activeTab.database,
                dirty: true,
              });
            }
          }}
          onOpenNewTab={(entry) => {
            const conn = entry.connectionId ? connectionById(entry.connectionId) : activeConn;
            const nt = createTab(conn, undefined, entry.sql, entry.database);
            openQuery(nt);
          }}
          onClear={() => {
            setHistory([]);
            showToast("Cleared query history");
          }}
          onClose={() => setShowHistoryModal(false)}
        />
      )}

      {showActivityModal && activeConn && (
        <ActivityModal
          profile={activeConn}
          database={activeTab?.database || activeConn.database}
          onClose={() => setShowActivityModal(false)}
          onToast={showToast}
        />
      )}

      {profileReport && (
        <ProfilerModal report={profileReport} onClose={() => setProfileReport(null)} />
      )}

      {showDiffModal && (
        <DiffModal
          connections={connections}
          defaultConnId={activeConn?.id}
          defaultDb={activeTab?.database || activeConn?.database || ""}
          onOpenSql={(title, sql) => {
            const nt = createTab(activeConn, title, sql, activeTab?.database);
            openQuery(nt);
          }}
          onClose={() => setShowDiffModal(false)}
        />
      )}

      {showFederationModal && (
        <FederationModal
          connections={connections}
          onResult={(title, sql, payload) => {
            const nt = createTab(activeConn, title, sql, activeTab?.database);
            nt.result = payload;
            nt.activeOutputTab = "results";
            openQuery(nt);
            showToast("Cross-engine DuckDB federation query complete");
          }}
          onClose={() => setShowFederationModal(false)}
        />
      )}

      {showSnippetsModal && (
        <SnippetsModal
          onInsertSql={(sql) => insertQuery(sql)}
          onRunSql={(sql) => insertQuery(sql, undefined, "none")}
          onToast={showToast}
          onClose={() => setShowSnippetsModal(false)}
        />
      )}

      {editPreviewSql !== null && (
        <div
          className="modal-backdrop"
          onMouseDown={(e) => {
            if (e.target === e.currentTarget) setEditPreviewSql(null);
          }}
        >
          <div className="modal" onMouseDown={(e) => e.stopPropagation()}>
            <h3 style={{ marginTop: 0 }}>Preview Staged UPDATE SQL</h3>
            <p style={{ fontSize: 12, color: "var(--text-secondary)", marginTop: 0 }}>
              Review the exact statements generated from your inline grid edits before executing:
            </p>
            <pre className="history-sql" style={{ maxHeight: 260 }}>{editPreviewSql}</pre>
            <div className="modal-footer">
              <button className="btn btn-ghost" onClick={() => setEditPreviewSql(null)}>
                Cancel
              </button>
              <div style={{ display: "flex", gap: 8 }}>
                <button
                  className="btn"
                  onClick={() => {
                    const nt = createTab(activeConn, "Staged_Updates.sql", editPreviewSql, activeTab?.database);
                    openQuery(nt);
                    setEditPreviewSql(null);
                  }}
                >
                  Open in Editor
                </button>
                <button
                  className="btn btn-danger"
                  onClick={() => {
                    const sqlToCommit = editPreviewSql;
                    setEditPreviewSql(null);
                    setGridEdits({});
                    setGridEditMode(false);
                    if (activeTab) {
                      void runQuery("none", sqlToCommit, activeTab, activeConn || undefined);
                    }
                  }}
                >
                  Commit Changes
                </button>
              </div>
            </div>
          </div>
        </div>
      )}

      {modelAction?.tool === "builder" && modelAction.profile && (
        <DaxQueryBuilderModal
          profile={modelAction.profile}
          database={modelAction.database}
          disableCommentsByDefault={!!settings.disableQueryBuilderComments}
          onInsertDax={(dax) => insertBuilderQuery(dax)}
          onRunDax={(dax) => insertBuilderQuery(dax, true)}
          onToast={showToast}
          onClose={() => setModelAction(null)}
        />
      )}

      {modelAction?.tool === "queries" && modelAction.profile && (
        <DaxAllQueriesModal
          profile={modelAction.profile}
          database={modelAction.database}
          onOpenInTab={(dax, title) => openQuery(createTab(
            modelAction.profile, title || "Traced_Query.dax", dax, modelAction.database
          ))}
          onToast={showToast}
          onClose={() => setModelAction(null)}
        />
      )}

      {modelAction?.tool === "export" && modelAction.profile && (
        <DaxExportModal
          profile={modelAction.profile}
          database={modelAction.database}
          allConnections={connections}
          preselectTable={modelAction.table}
          onToast={showToast}
          onClose={() => setModelAction(null)}
        />
      )}

      {modelAction?.tool === "bpa" && (
        <DaxBpaModal
          profile={modelAction.profile}
          database={modelAction.database}
          initialTmdlPath={modelAction.path}
          onToast={showToast}
          onOpenLineageFromTmdl={(path) => {
            setModelAction(null);
            openAnalysis({ kind: "measures", profile: null, database: "", path });
          }}
          onClose={() => setModelAction(null)}
        />
      )}

      {showDaxLoadTest && activeConn && activeConn.engine === "power_bi" && (
        <DaxLoadTestModal
          profile={activeConn}
          database={activeDb}
          initialQuery={activeTab?.definitionPreview ? undefined : activeTab?.sql}
          onToast={showToast}
          onClose={() => setShowDaxLoadTest(false)}
        />
      )}

      {measureEditTarget && (
        <MeasureAuthoringModal
          profile={measureEditTarget.profile}
          database={measureEditTarget.database}
          initialTmdlPath={measureEditTarget.tmdlPath ?? null}
          initialTable={measureEditTarget.tableName ?? ""}
          initialMeasure={measureEditTarget.measureName ?? ""}
          initialExpression={measureEditTarget.expression ?? ""}
          initialDescription={measureEditTarget.description ?? ""}
          onSaved={() => setSchemaVersion((v) => v + 1)}
          onToast={showToast}
          onClose={() => setMeasureEditTarget(null)}
        />
      )}

      {modelAction?.tool === "refresh" && modelAction.profile && (
        <DaxRefreshHistoryModal
          profile={modelAction.profile}
          database={modelAction.database}
          onToast={showToast}
          onClose={() => setModelAction(null)}
        />
      )}

      {daxParamsPrompt && (
        <DaxParamsModal
          query={daxParamsPrompt.query}
          paramNames={daxParamsPrompt.paramNames}
          isSelection={!!daxParamsPrompt.selectionRange}
          onRunBound={(boundDax) => {
            const p = daxParamsPrompt;
            setDaxParamsPrompt(null);
            void runQuery(p.planMode, boundDax, p.tab, p.conn, p.scalarPreview, true);
          }}
          onInsertBound={(boundDax) => {
            const ed = editorRef.current;
            const model = ed?.getModel();
            if (ed && model && activeTabIdRef.current === daxParamsPrompt.tab.id) {
              const targetRange = daxParamsPrompt.selectionRange ?? model.getFullModelRange();
              ed.pushUndoStop();
              ed.executeEdits("bind-dax-params", [{ range: targetRange, text: boundDax }]);
              ed.pushUndoStop();
            } else if (!daxParamsPrompt.selectionRange) {
              updateTab(daxParamsPrompt.tab.id, { sql: boundDax, dirty: true });
            }
            showToast(
              daxParamsPrompt.selectionRange
                ? "Replaced selection with parameter-bound DAX."
                : "Inserted parameter-bound DAX into editor."
            );
          }}
          onClose={() => setDaxParamsPrompt(null)}
        />
      )}
      </Suspense>

      {tabCtxMenu && (
        <div className="ctx-menu"
          style={{
            left: Math.max(8, Math.min(tabCtxMenu.x, window.innerWidth - 265)),
            top: Math.max(8, Math.min(tabCtxMenu.y, window.innerHeight - 210)),
          }} onClick={(e) => e.stopPropagation()}>
          {!isAnalysis(tabCtxMenu.tab) && <>
            <button className="ctx-item" onClick={() => duplicateQuery(tabCtxMenu.tab, false)}>
              <Plus size={13} /> Duplicate Tab (Connection Only)
            </button>
            <button className="ctx-item" onClick={() => duplicateQuery(tabCtxMenu.tab, true)}>
              <Copy size={13} /> Duplicate Tab (With Query)
            </button>
            <div className="ctx-sep" />
          </>}
          <button className="ctx-item" onClick={() => void closeTabs({ type: "close", id: tabCtxMenu.tab.id })}>
            <X size={13} /> Close Tab
          </button>
          {tabs.length > 1 && <>
            <button className="ctx-item" onClick={() => void closeTabs({ type: "closeOthers", id: tabCtxMenu.tab.id })}>
              <X size={13} /> Close Other Tabs
            </button>
            <button className="ctx-item" onClick={() => void closeTabs({ type: "closeAll" })}>
              <X size={13} /> Close All Tabs
            </button>
          </>}
        </div>
      )}

      {daxBenchReport && (
        <div
          className="modal-backdrop"
          onMouseDown={(e) => {
            if (e.target === e.currentTarget) setDaxBenchReport(null);
          }}
        >
          <div className="modal dax-select-text" style={{ width: "min(780px, 94vw)", maxWidth: "94vw" }} onMouseDown={(e) => e.stopPropagation()}>
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", marginBottom: 6 }}>
              <h3 style={{ margin: 0, display: "flex", alignItems: "center", gap: 8 }}>
                <span className="badge badge-power_bi">DAX</span>
                <span>DAX Benchmark — {daxBenchReport.query_name}</span>
              </h3>
              <button className="btn btn-ghost" onClick={() => setDaxBenchReport(null)} title="Close">
                <X size={15} />
              </button>
            </div>
            <p style={{ fontSize: 12, color: "var(--text-secondary)", marginTop: 0 }}>
              Model: <strong>{daxBenchReport.model}</strong> · Cache cleared: {daxBenchReport.cache_cleared ? "Yes" : "No"}
            </p>
            <div className="grid-wrap" style={{ overflowX: "auto", marginBottom: 12, border: "1px solid var(--border)", borderRadius: 6 }}>
              <table className="data-grid" style={{ width: "100%" }}>
              <thead>
                <tr>
                  <th>Mode</th>
                  <th>Runs</th>
                  <th>Min</th>
                  <th>Median</th>
                  <th>P95</th>
                  <th>Max</th>
                  <th>Avg FE</th>
                  <th>Avg SE</th>
                  <th>CALLBACK</th>
                </tr>
              </thead>
              <tbody>
                {daxBenchReport.cold_stats && (
                  <tr>
                    <td><strong>Cold</strong></td>
                    <td>{daxBenchReport.cold_stats.count}</td>
                    <td>{daxBenchReport.cold_stats.min_ms} ms</td>
                    <td><strong>{daxBenchReport.cold_stats.median_ms.toFixed(1)} ms</strong></td>
                    <td>{daxBenchReport.cold_stats.p95_ms.toFixed(1)} ms</td>
                    <td>{daxBenchReport.cold_stats.max_ms} ms</td>
                    <td>{daxBenchReport.cold_stats.avg_fe_ms != null ? `${daxBenchReport.cold_stats.avg_fe_ms.toFixed(1)} ms` : "—"}</td>
                    <td>{daxBenchReport.cold_stats.avg_se_ms != null ? `${daxBenchReport.cold_stats.avg_se_ms.toFixed(1)} ms` : "—"}</td>
                    <td>{daxBenchReport.cold_stats.callback_data_id_runs}</td>
                  </tr>
                )}
                {daxBenchReport.warm_stats && (
                  <tr>
                    <td><strong>Warm</strong></td>
                    <td>{daxBenchReport.warm_stats.count}</td>
                    <td>{daxBenchReport.warm_stats.min_ms} ms</td>
                    <td><strong>{daxBenchReport.warm_stats.median_ms.toFixed(1)} ms</strong></td>
                    <td>{daxBenchReport.warm_stats.p95_ms.toFixed(1)} ms</td>
                    <td>{daxBenchReport.warm_stats.max_ms} ms</td>
                    <td>{daxBenchReport.warm_stats.avg_fe_ms != null ? `${daxBenchReport.warm_stats.avg_fe_ms.toFixed(1)} ms` : "—"}</td>
                    <td>{daxBenchReport.warm_stats.avg_se_ms != null ? `${daxBenchReport.warm_stats.avg_se_ms.toFixed(1)} ms` : "—"}</td>
                    <td>{daxBenchReport.warm_stats.callback_data_id_runs}</td>
                  </tr>
                )}
              </tbody>
            </table>
            </div>
            {daxBenchReport.warnings.length > 0 && (
              <div style={{ fontSize: 12, color: "var(--dax-warn)", marginBottom: 10 }}>
                {daxBenchReport.warnings.join(" | ")}
              </div>
            )}
            <div className="modal-footer" style={{ justifyContent: "flex-end", gap: 8 }}>
              <button
                className="btn"
                onClick={async () => {
                  const rows = [
                    `| Mode | Runs | Min | Median | P95 | Max | Avg FE | Avg SE | CALLBACK |`,
                    `|---|---:|---:|---:|---:|---:|---:|---:|---:|`,
                  ];
                  const fmt = (label: string, s: BenchmarkReport["cold_stats"]) =>
                    s
                      ? `| ${label} | ${s.count} | ${s.min_ms} ms | ${s.median_ms.toFixed(1)} ms | ${s.p95_ms.toFixed(1)} ms | ${s.max_ms} ms | ${s.avg_fe_ms != null ? `${s.avg_fe_ms.toFixed(1)} ms` : "—"} | ${s.avg_se_ms != null ? `${s.avg_se_ms.toFixed(1)} ms` : "—"} | ${s.callback_data_id_runs} |`
                      : null;
                  const cRow = fmt("Cold", daxBenchReport.cold_stats);
                  const wRow = fmt("Warm", daxBenchReport.warm_stats);
                  if (cRow) rows.push(cRow);
                  if (wRow) rows.push(wRow);
                  try {
                    await navigator.clipboard.writeText(rows.join("\n"));
                    showToast("Copied benchmark Markdown table to clipboard.");
                  } catch (e) {
                    showToast(`Clipboard copy failed: ${String(e)}`);
                  }
                }}
              >
                <Copy size={13} /> Copy Markdown
              </button>
              <button className="btn btn-primary" onClick={() => setDaxBenchReport(null)}>Close</button>
            </div>
          </div>
        </div>
      )}

      {toast && <div className="toast">{toast}</div>}
    </div>
  );
};
