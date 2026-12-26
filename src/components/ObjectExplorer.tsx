import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  ChevronRight,
  ChevronDown,
  Database,
  Folder,
  FolderOpen,
  FolderPlus,
  FolderInput,
  Table2,
  Eye,
  Code2,
  KeyRound,
  Columns3,
  Plus,
  RefreshCw,
  Pencil,
  Trash2,
  Play,
  FileCode2,
  Hash,
  Copy,
  BarChart3,
  Network,
  Gauge,
  Download,
  Radio,
  Blocks,
  GitBranch,
  Layers,
  ShieldCheck,
  History,
  Workflow,
  GripVertical,
  LogIn,
  Link2,
  X,
} from "lucide-react";
import { fabricModelProfiles, type FabricModels } from "../../vscode-extension/src/fabricModels";
import { ColumnItem, ConnectionProfile, ExplorerOrder, ObjectItem } from "../types";
import { ExplorerInventory, fabricExplorerItems, workspaceAction, workspaceFolders } from "../../vscode-extension/src/fabricExplorer";

function isAuthExpiredText(msg: string): boolean {
  const low = msg.toLowerCase();
  return (
    low.includes("sso token") ||
    low.includes("sso session") ||
    low.includes("aws sso login") ||
    low.includes("token expired") ||
    low.includes("expired token") ||
    low.includes("expiredtoken") ||
    low.includes("token has expired") ||
    low.includes("has been expired") ||
    low.includes("requestexpired") ||
    low.includes("missing or expired") ||
    low.includes("unauthorized") ||
    low.includes("http 401") ||
    low.includes("401 unauthorized") ||
    low.includes("invalid_grant") ||
    low.includes("invalid_token") ||
    low.includes("interaction_required") ||
    low.includes("login_required") ||
    low.includes("aadsts") ||
    low.includes("re-authenticate") ||
    low.includes("sign-in was cancelled") ||
    low.includes("sign in again") ||
    low.includes("session expired") ||
    low.includes("390114")
  );
}

interface Props {
  width: number;
  connections: ConnectionProfile[];
  onFabricModels: (id: string, models: FabricModels) => void;
  activeConnectionId: string | null;
  activeDatabase?: string | null;
  onSelectConnection: (conn: ConnectionProfile) => void;
  onNewConnection: () => void;
  onEditConnection: (conn: ConnectionProfile) => void;
  onDeleteConnection: (id: string) => void;
  onMoveConnectionToGroup?: (
    conn: ConnectionProfile,
    group: string,
    beforeConnId?: string | null
  ) => Promise<ExplorerOrder | void> | ExplorerOrder | void;
  onRenameGroup?: (oldGroup: string, newGroup: string) => Promise<ExplorerOrder | void> | ExplorerOrder | void;
  onSelectTop1000: (conn: ConnectionProfile, db: string, obj: ObjectItem) => void;
  onCountRows: (conn: ConnectionProfile, db: string, obj: ObjectItem) => void;
  onProfileObject?: (conn: ConnectionProfile, db: string, obj: ObjectItem) => void;
  onDiagramObject?: (conn: ConnectionProfile, db: string, obj: ObjectItem) => void;
  onScriptObject: (conn: ConnectionProfile, db: string, obj: ObjectItem, asAlter?: boolean) => void;
  onNewQueryInDb: (conn: ConnectionProfile, db: string) => void;
  onVertipaqDatabase?: (conn: ConnectionProfile, db: string) => void;
  onQueryBuilderDatabase?: (conn: ConnectionProfile, db: string) => void;
  onAllQueriesDatabase?: (conn: ConnectionProfile, db: string) => void;
  onExportDataDatabase?: (conn: ConnectionProfile, db: string, preselectTable?: string) => void;
  onBpaDatabase?: (conn: ConnectionProfile, db: string) => void;
  onRefreshHistoryDatabase?: (conn: ConnectionProfile, db: string) => void;
  onLineageMeasure?: (conn: ConnectionProfile, db: string, measureName?: string) => void;
  onE2eTrace?: (conn: ConnectionProfile, db: string, focusObj?: string, autoAttachSql?: boolean) => void;
  loadDatabases: (conn: ConnectionProfile, refresh?: boolean) => Promise<string[]>;
  savedConnection: { id: string } | null;
  onSelectDatabase?: (conn: ConnectionProfile, db: string) => void;
  onCopyText: (text: string, label: string) => void;
  onSchemaLoaded?: (connection: ConnectionProfile, database: string, objects: ObjectItem[]) => void;
  onToast?: (msg: string) => void;
}

type ContextTarget =
  | { kind: "object"; x: number; y: number; conn: ConnectionProfile; db: string; obj: ObjectItem }
  | { kind: "column"; x: number; y: number; conn: ConnectionProfile; db: string; table: ObjectItem; col: ColumnItem }
  | { kind: "database"; x: number; y: number; conn: ConnectionProfile; db: string }
  | { kind: "connection"; x: number; y: number; conn: ConnectionProfile }
  | { kind: "folder"; x: number; y: number; folderName: string };

type FolderPromptState =
  | { mode: "new"; conn?: ConnectionProfile }
  | { mode: "rename"; oldName: string };

type WorkspaceState = ReturnType<typeof fabricExplorerItems<ObjectItem>> & { notice?: string | null; models?: FabricModels };

interface FolderGroup {
  id: string;
  label: string;
  color: string;
  items: ObjectItem[];
}

export const ObjectExplorer: React.FC<Props> = ({
  width,
  connections,
  onFabricModels,
  activeConnectionId,
  activeDatabase,
  onSelectConnection,
  onNewConnection,
  onEditConnection,
  onDeleteConnection,
  onMoveConnectionToGroup,
  onRenameGroup,
  onSelectTop1000,
  onCountRows,
  onProfileObject,
  onDiagramObject,
  onScriptObject,
  onNewQueryInDb,
  onVertipaqDatabase,
  onQueryBuilderDatabase,
  onAllQueriesDatabase,
  onExportDataDatabase,
  onBpaDatabase,
  onRefreshHistoryDatabase,
  onLineageMeasure,
  onE2eTrace,
  loadDatabases,
  savedConnection,
  onSelectDatabase,
  onCopyText,
  onSchemaLoaded,
  onToast,
}) => {
  const [filter, setFilter] = useState("");
  const [expanded, setExpanded] = useState<Record<string, boolean>>({});
  const [loading, setLoading] = useState<Record<string, boolean>>({});
  const [databases, setDatabases] = useState<Record<string, string[]>>({});
  const connectionRequests = useRef(new Map<string, number>());
  // Avoid reusing a delayed response after changing the workspace behind a profile.
  const catalogRequests = useRef(new Map<string, symbol>());
  const beginCatalogRequest = (key: string) => {
    const token = Symbol();
    catalogRequests.current.set(key, token);
    return () => catalogRequests.current.get(key) === token;
  };
  const [workspaces, setWorkspaces] = useState<Record<string, WorkspaceState | undefined>>({});
  const [objects, setObjects] = useState<Record<string, ObjectItem[]>>({});
  const [columns, setColumns] = useState<Record<string, ColumnItem[]>>({});
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [ctxMenu, setCtxMenu] = useState<ContextTarget | null>(null);
  const ctxMenuRef = useRef<HTMLDivElement | null>(null);
  const [ctxPos, setCtxPos] = useState<{ left: number; top: number } | null>(null);

  // Connection Folders (persisted custom folders + collapsed state + inline folder prompt + drag & drop)
  const [customFolders, setCustomFolders] = useState<string[]>(() => {
    try {
      const raw = localStorage.getItem("streamline_conn_folders");
      const parsed = raw ? JSON.parse(raw) : [];
      return Array.isArray(parsed) ? parsed.filter((x) => typeof x === "string" && x.trim()) : [];
    } catch {
      return [];
    }
  });
  const [collapsedFolders, setCollapsedFolders] = useState<Record<string, boolean>>(() => {
    try {
      const raw = localStorage.getItem("streamline_conn_folders_collapsed");
      const parsed = raw ? JSON.parse(raw) : {};
      return parsed && typeof parsed === "object" ? parsed : {};
    } catch {
      return {};
    }
  });
  const [folderPrompt, setFolderPrompt] = useState<FolderPromptState | null>(null);
  const [folderInput, setFolderInput] = useState("");

  // v1.1.0 Persistent custom Explorer ordering + Pointer-based Drag-and-Drop (rock-solid on macOS WKWebView, Windows & Linux!)
  const [explorerOrder, setExplorerOrder] = useState<ExplorerOrder>({
    folder_order: [],
    connection_order: {},
  });
  const explorerOrderRef = useRef<ExplorerOrder>(explorerOrder);
  explorerOrderRef.current = explorerOrder;

  type DragState =
    | { kind: "folder"; folderName: string; x: number; y: number }
    | { kind: "conn"; connId: string; connName: string; x: number; y: number };
  type DropIndicator =
    | { kind: "folder_pos"; folderName: string; position: "before" | "after" }
    | { kind: "folder_into"; folderName: string }
    | { kind: "conn_pos"; connId: string; group: string; position: "before" | "after" }
    | { kind: "ungrouped" };

  const [dragState, setDragState] = useState<DragState | null>(null);
  const [dropIndicator, setDropIndicator] = useState<DropIndicator | null>(null);
  const didPointerDragRef = useRef(false);
  const pointerCleanupRef = useRef<(() => void) | null>(null);
  const dragResetTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const connectionsRef = useRef<ConnectionProfile[]>(connections);
  connectionsRef.current = connections;
  const folderNamesRef = useRef<string[]>([]);

  useEffect(() => {
    invoke<ExplorerOrder>("get_explorer_order")
      .then((ord) => {
        if (ord && typeof ord === "object") {
          setExplorerOrder({
            revision: typeof ord.revision === "number" ? ord.revision : 0,
            folder_order: Array.isArray(ord.folder_order) ? ord.folder_order : [],
            connection_order:
              ord.connection_order && typeof ord.connection_order === "object"
                ? ord.connection_order
                : {},
          });
        }
      })
      .catch((e) => {
        onToast?.(`Failed loading explorer order: ${String(e)}`);
      });
    return () => {
      pointerCleanupRef.current?.();
      pointerCleanupRef.current = null;
      if (dragResetTimerRef.current) {
        clearTimeout(dragResetTimerRef.current);
        dragResetTimerRef.current = null;
      }
    };
  }, []);

  const orderSaveSeqRef = useRef(0);
  const orderSaveChainRef = useRef<Promise<void>>(Promise.resolve());

  const persistOrder = async (next: ExplorerOrder): Promise<boolean> => {
    const seq = ++orderSaveSeqRef.current;
    const payload: ExplorerOrder = {
      revision: explorerOrderRef.current.revision ?? 0,
      folder_order: next.folder_order,
      connection_order: next.connection_order,
    };
    setExplorerOrder(payload);
    explorerOrderRef.current = payload;

    // M15: Serialize reorder writes and version completions so an earlier slow/failed write
    // can NEVER revert a newer succeeded reorder. Reload authoritative state on conflict/error.
    let ok = false;
    const run = async () => {
      try {
        const saved = await invoke<ExplorerOrder>("save_explorer_order", { order: payload });
        ok = true;
        if (seq === orderSaveSeqRef.current && saved && typeof saved === "object") {
          setExplorerOrder(saved);
          explorerOrderRef.current = saved;
        }
      } catch (e) {
        ok = false;
        onToast?.(`Failed saving explorer order: ${String(e)}`);
        if (seq === orderSaveSeqRef.current) {
          try {
            const auth = await invoke<ExplorerOrder>("get_explorer_order");
            if (seq === orderSaveSeqRef.current && auth && typeof auth === "object") {
              setExplorerOrder(auth);
              explorerOrderRef.current = auth;
            }
          } catch {
            // keep error visible via toast
          }
        }
      }
    };
    const nextChain = orderSaveChainRef.current.then(run, run);
    orderSaveChainRef.current = nextChain;
    await nextChain;
    return ok;
  };

  useEffect(() => {
    try {
      localStorage.setItem("streamline_conn_folders", JSON.stringify(customFolders));
    } catch {
      // ignore storage quota errors
    }
  }, [customFolders]);

  useEffect(() => {
    try {
      localStorage.setItem("streamline_conn_folders_collapsed", JSON.stringify(collapsedFolders));
    } catch {
      // ignore
    }
  }, [collapsedFolders]);

  const folderNames = useMemo(() => {
    // M18: Include explorerOrder.folder_order so empty folders persisted in explorer_order.json
    // sync two-way between Desktop, VS Code, and Cursor!
    const set = new Set<string>(customFolders.map((f) => f.trim()).filter(Boolean));
    for (const f of explorerOrder.folder_order || []) {
      const clean = (f || "").trim();
      if (clean) set.add(clean);
    }
    for (const c of connections) {
      const g = (c.group || "").trim();
      if (g) set.add(g);
    }
    const all = Array.from(set);
    const rank = new Map<string, number>();
    explorerOrder.folder_order.forEach((name, idx) => rank.set(name, idx));
    return all.sort((a, b) => {
      const ra = rank.has(a) ? rank.get(a)! : Number.MAX_SAFE_INTEGER;
      const rb = rank.has(b) ? rank.get(b)! : Number.MAX_SAFE_INTEGER;
      if (ra !== rb) return ra - rb;
      return a.localeCompare(b);
    });
  }, [connections, customFolders, explorerOrder.folder_order]);
  folderNamesRef.current = folderNames;

  const sortConnsInGroup = (
    list: ConnectionProfile[],
    groupKey: string,
    ordOverride?: ExplorerOrder
  ): ConnectionProfile[] => {
    const ord = ordOverride ?? explorerOrderRef.current;
    const orderIds = ord.connection_order[groupKey] || [];
    if (orderIds.length === 0) return list;
    const rank = new Map<string, number>();
    orderIds.forEach((id, idx) => rank.set(id, idx));
    return [...list].sort((a, b) => {
      const ra = rank.has(a.id) ? rank.get(a.id)! : Number.MAX_SAFE_INTEGER;
      const rb = rank.has(b.id) ? rank.get(b.id)! : Number.MAX_SAFE_INTEGER;
      if (ra !== rb) return ra - rb;
      return 0;
    });
  };

  const startPointerDrag = (
    e: React.PointerEvent,
    payload: { kind: "folder"; folderName: string } | { kind: "conn"; conn: ConnectionProfile }
  ) => {
    if (e.button !== 0) return;
    // M17: Ignore a second pointer while a drag is already active instead of hijacking/cancelling pointer #1
    if (pointerCleanupRef.current) return;
    const targetEl = e.target as HTMLElement | null;
    if (targetEl?.closest(".tree-actions, button, input")) return;

    if (dragResetTimerRef.current) {
      clearTimeout(dragResetTimerRef.current);
      dragResetTimerRef.current = null;
    }
    const startX = e.clientX;
    const startY = e.clientY;
    const activePointerId = e.pointerId;
    let active = false;
    let prevUserSelect = "";
    let latestDrop: DropIndicator | null = null;

    const hitTest = (cx: number, cy: number): DropIndicator | null => {
      const els = document.elementsFromPoint(cx, cy);
      if (payload.kind === "folder") {
        for (const el of els) {
          const fNode = (el as HTMLElement).closest?.("[data-explorer-folder-header]") as HTMLElement | null;
          if (fNode) {
            const fname = fNode.dataset.explorerFolderHeader || "";
            if (fname === payload.folderName) return null;
            if (fname) {
              const rect = fNode.getBoundingClientRect();
              const pos: "before" | "after" = cy < rect.top + rect.height / 2 ? "before" : "after";
              return { kind: "folder_pos", folderName: fname, position: pos };
            }
          }
        }
        return null;
      }

      // Dragging a connection: check conn row -> folder container -> ungrouped tree
      for (const el of els) {
        const cNode = (el as HTMLElement).closest?.("[data-explorer-conn-id]") as HTMLElement | null;
        if (cNode) {
          const cid = cNode.dataset.explorerConnId || "";
          const grp = cNode.dataset.explorerConnGroup ?? "";
          if (cid === payload.conn.id) return null;
          if (cid) {
            const rect = cNode.getBoundingClientRect();
            const pos: "before" | "after" = cy < rect.top + rect.height / 2 ? "before" : "after";
            return { kind: "conn_pos", connId: cid, group: grp, position: pos };
          }
        }
      }
      for (const el of els) {
        const fWrap = (el as HTMLElement).closest?.("[data-explorer-folder-drop]") as HTMLElement | null;
        if (fWrap) {
          const fname = fWrap.dataset.explorerFolderDrop || "";
          if (fname) return { kind: "folder_into", folderName: fname };
        }
      }
      for (const el of els) {
        if ((el as HTMLElement).dataset?.explorerUngrouped === "true") {
          return { kind: "ungrouped" };
        }
      }
      return null;
    };

    const onMove = (ev: PointerEvent) => {
      if (ev.pointerId !== activePointerId) return;
      const dx = ev.clientX - startX;
      const dy = ev.clientY - startY;
      if (!active && Math.hypot(dx, dy) < 6) return;
      if (!active) {
        active = true;
        didPointerDragRef.current = true;
        prevUserSelect = document.body.style.userSelect;
        document.body.style.userSelect = "none";
      }
      setDragState(
        payload.kind === "folder"
          ? { kind: "folder", folderName: payload.folderName, x: ev.clientX, y: ev.clientY }
          : { kind: "conn", connId: payload.conn.id, connName: payload.conn.name, x: ev.clientX, y: ev.clientY }
      );
      latestDrop = hitTest(ev.clientX, ev.clientY);
      setDropIndicator(latestDrop);
    };

    const finish = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onCancel);
      window.removeEventListener("blur", onWindowBlur);
      window.removeEventListener("keydown", onKeyDown);
      pointerCleanupRef.current = null;
      if (active) {
        document.body.style.userSelect = prevUserSelect;
      }
      setDragState(null);
      setDropIndicator(null);
      if (active) {
        // Clear drag-click suppression after the synthetic click tick
        dragResetTimerRef.current = setTimeout(() => {
          didPointerDragRef.current = false;
          dragResetTimerRef.current = null;
        }, 60);
      }
    };

    const onCancel = (ev: PointerEvent) => {
      if (ev.pointerId !== activePointerId) return;
      finish();
    };

    const onWindowBlur = () => {
      finish();
    };

    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        finish();
      }
    };

    const onUp = async (ev: PointerEvent) => {
      if (ev.pointerId !== activePointerId) return;
      const drop = latestDrop;
      const wasActive = active;
      finish();
      if (!wasActive || !drop) return;

      const curOrd = explorerOrderRef.current;
      const latestConns = connectionsRef.current;
      const latestFolders = folderNamesRef.current;
      if (payload.kind === "folder" && drop.kind === "folder_pos") {
        const list = latestFolders.filter((f) => f !== payload.folderName);
        const idx = list.indexOf(drop.folderName);
        if (idx >= 0) {
          const insertAt = drop.position === "before" ? idx : idx + 1;
          list.splice(insertAt, 0, payload.folderName);
          void persistOrder({
            folder_order: list,
            connection_order: curOrd.connection_order,
          });
        }
      } else if (payload.kind === "conn") {
        const dragged = payload.conn;
        const oldGroup = (dragged.group || "").trim();
        if (drop.kind === "folder_into") {
          const targetGroup = drop.folderName;
          if (oldGroup === targetGroup) return;
          setCollapsedFolders((prev) => ({ ...prev, [targetGroup]: false }));
          if (onMoveConnectionToGroup) {
            try {
              const savedOrd = await onMoveConnectionToGroup(dragged, targetGroup, null);
              if (savedOrd) {
                setExplorerOrder(savedOrd);
                explorerOrderRef.current = savedOrd;
              }
            } catch {
              return;
            }
          }
        } else if (drop.kind === "conn_pos") {
          const targetGroup = drop.group.trim();
          if (targetGroup) {
            setCollapsedFolders((prev) => ({ ...prev, [targetGroup]: false }));
          }
          const siblings = sortConnsInGroup(
            latestConns.filter((c) => (c.group || "").trim() === targetGroup && c.id !== dragged.id),
            targetGroup,
            curOrd
          ).map((c) => c.id);
          const tIdx = siblings.indexOf(drop.connId);
          const insertAt = tIdx >= 0 ? (drop.position === "before" ? tIdx : tIdx + 1) : siblings.length;
          const beforeId = insertAt < siblings.length ? siblings[insertAt] : null;
          if (oldGroup !== targetGroup && onMoveConnectionToGroup) {
            try {
              const savedOrd = await onMoveConnectionToGroup(dragged, targetGroup, beforeId);
              if (savedOrd) {
                setExplorerOrder(savedOrd);
                explorerOrderRef.current = savedOrd;
              }
            } catch {
              return;
            }
          } else {
            const nextMap = { ...curOrd.connection_order };
            siblings.splice(insertAt, 0, dragged.id);
            nextMap[targetGroup] = siblings;
            void persistOrder({ folder_order: curOrd.folder_order, connection_order: nextMap });
          }
        } else if (drop.kind === "ungrouped") {
          if (oldGroup && onMoveConnectionToGroup) {
            try {
              const savedOrd = await onMoveConnectionToGroup(dragged, "", null);
              if (savedOrd) {
                setExplorerOrder(savedOrd);
                explorerOrderRef.current = savedOrd;
              }
            } catch {
              return;
            }
          }
        }
      }
    };

    pointerCleanupRef.current = finish;
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onCancel);
    window.addEventListener("blur", onWindowBlur);
    window.addEventListener("keydown", onKeyDown);
  };

  const toggleConnFolder = (name: string) => {
    setCollapsedFolders((prev) => ({ ...prev, [name]: !prev[name] }));
  };

  const commitFolderPrompt = async () => {
    if (!folderPrompt) return;
    const clean = folderInput.trim();
    if (!clean) {
      setFolderPrompt(null);
      setFolderInput("");
      return;
    }
    if (folderPrompt.mode === "new") {
      if (folderPrompt.conn && onMoveConnectionToGroup) {
        try {
          const savedOrd = await onMoveConnectionToGroup(folderPrompt.conn, clean, null);
          if (savedOrd) {
            setExplorerOrder(savedOrd);
            explorerOrderRef.current = savedOrd;
          } else {
            const curOrd = explorerOrderRef.current;
            const oldG = (folderPrompt.conn.group || "").trim();
            const nextMap = { ...curOrd.connection_order };
            nextMap[oldG] = (nextMap[oldG] || []).filter((id) => id !== folderPrompt.conn!.id);
            nextMap[clean] = [...(nextMap[clean] || []).filter((id) => id !== folderPrompt.conn!.id), folderPrompt.conn.id];
            const ok = await persistOrder({
              folder_order: curOrd.folder_order.includes(clean)
                ? curOrd.folder_order
                : [...curOrd.folder_order, clean],
              connection_order: nextMap,
            });
            if (!ok) {
              setFolderPrompt(null);
              setFolderInput("");
              return;
            }
          }
        } catch {
          setFolderPrompt(null);
          setFolderInput("");
          return;
        }
        setCustomFolders((prev) => (prev.includes(clean) ? prev : [...prev, clean]));
        setCollapsedFolders((prev) => ({ ...prev, [clean]: false }));
      } else {
        // M15 & M18: Persist empty folders to explorer_order.json FIRST; only update local state if write succeeds
        const curOrd = explorerOrderRef.current;
        const ok = curOrd.folder_order.includes(clean)
          ? true
          : await persistOrder({
              folder_order: [...curOrd.folder_order, clean],
              connection_order: curOrd.connection_order,
            });
        if (ok) {
          setCustomFolders((prev) => (prev.includes(clean) ? prev : [...prev, clean]));
          setCollapsedFolders((prev) => ({ ...prev, [clean]: false }));
        }
      }
    } else if (folderPrompt.mode === "rename") {
      const oldName = folderPrompt.oldName;
      if (clean !== oldName) {
        let returnedOrder: ExplorerOrder | void = undefined;
        if (onRenameGroup) {
          try {
            returnedOrder = await onRenameGroup(oldName, clean);
          } catch {
            setFolderPrompt(null);
            setFolderInput("");
            return;
          }
        }
        setCustomFolders((prev) => {
          const next = prev.filter((f) => f !== oldName);
          return next.includes(clean) ? next : [...next, clean];
        });
        setCollapsedFolders((prev) => {
          const next = { ...prev };
          next[clean] = prev[oldName] ?? false;
          delete next[oldName];
          return next;
        });
        if (returnedOrder) {
          // M16: Use the authoritative ExplorerOrder returned atomically by Rust rename_connection_group
          setExplorerOrder(returnedOrder);
          explorerOrderRef.current = returnedOrder;
        } else {
          const curOrd = explorerOrderRef.current;
          const nextFolderOrder = Array.from(
            new Set(curOrd.folder_order.map((f) => (f === oldName ? clean : f)))
          );
          const nextMap = { ...curOrd.connection_order };
          if (nextMap[oldName]) {
            nextMap[clean] = Array.from(new Set([...(nextMap[clean] || []), ...nextMap[oldName]]));
            delete nextMap[oldName];
          }
          await persistOrder({ folder_order: nextFolderOrder, connection_order: nextMap });
        }
      }
    }
    setFolderPrompt(null);
    setFolderInput("");
  };

  const handleUngroupFolder = async (folderName: string) => {
    let returnedOrder: ExplorerOrder | void = undefined;
    if (onRenameGroup) {
      try {
        returnedOrder = await onRenameGroup(folderName, "");
      } catch {
        return;
      }
    }
    setCustomFolders((prev) => prev.filter((f) => f !== folderName));
    if (returnedOrder) {
      // M16: Use the authoritative ExplorerOrder returned atomically by Rust rename_connection_group
      setExplorerOrder(returnedOrder);
      explorerOrderRef.current = returnedOrder;
    } else {
      const curOrd = explorerOrderRef.current;
      const nextMap = { ...curOrd.connection_order };
      const movedIds = nextMap[folderName] || [];
      delete nextMap[folderName];
      if (movedIds.length > 0) {
        nextMap[""] = Array.from(new Set([...(nextMap[""] || []), ...movedIds]));
      }
      await persistOrder({
        folder_order: curOrd.folder_order.filter((f) => f !== folderName),
        connection_order: nextMap,
      });
    }
  };

  useLayoutEffect(() => {
    if (!ctxMenu) {
      setCtxPos(null);
      return;
    }
    const el = ctxMenuRef.current;
    const w = el ? el.offsetWidth : 260;
    const h = el ? el.offsetHeight : 260;
    const left = Math.max(8, Math.min(ctxMenu.x, window.innerWidth - w - 8));
    const top = Math.max(8, Math.min(ctxMenu.y, window.innerHeight - h - 8));
    setCtxPos({ left, top });
  }, [ctxMenu]);

  useEffect(() => {
    if (!ctxMenu) return;
    const close = () => setCtxMenu(null);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setCtxMenu(null);
    };
    window.addEventListener("click", close);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("click", close);
      window.removeEventListener("keydown", onKey);
    };
  }, [ctxMenu]);

  const toggleKey = (key: string) => {
    setExpanded((e) => ({ ...e, [key]: !e[key] }));
  };

  const loadWorkspace = async (conn: ConnectionProfile, dbs: string[], seq: number, connectFabric = false) => {
    const key = `ws:${conn.id}`;
    const current = () => connectionRequests.current.get(conn.id) === seq;
    setLoading((prev) => ({ ...prev, [key]: true }));
    try {
      const { items, notice, workspace_id, model_identity } = await invoke<ExplorerInventory<ObjectItem>>("list_explorer_workspace_items", {
        profile: conn, databases: dbs, connectFabric,
      });
      if (!current()) return;
      const workspace = fabricExplorerItems(conn.engine, dbs, items);
      const models = fabricModelProfiles(conn, workspace_id, items, model_identity);
      if (conn.engine === "fabric" && (!notice || models.size)) onFabricModels(conn.id, models);
      setWorkspaces((prev) => ({ ...prev, [conn.id]: { ...workspace, notice, models } }));
    } catch (err) {
      if (!current()) return;
      // A Fabric listing failure must never discard a usable SQL or Power BI catalog.
      setWorkspaces((prev) => ({
        ...prev, [conn.id]: {
          ...(prev[conn.id] ?? fabricExplorerItems<ObjectItem>(conn.engine, dbs, [])), notice: String(err),
        },
      }));
    } finally {
      if (current()) setLoading((prev) => ({ ...prev, [key]: false }));
    }
  };

  const toggleConn = async (conn: ConnectionProfile, forceReload = false, select = true) => {
    if (select) onSelectConnection(conn);
    const key = `conn:${conn.id}`;
    const willOpen = forceReload || !expanded[key];
    setExpanded((e) => ({ ...e, [key]: willOpen }));
    if (willOpen && (forceReload || (!loading[key] && (!databases[conn.id] || errors[key])))) {
      const seq = (connectionRequests.current.get(conn.id) ?? 0) + 1;
      connectionRequests.current.set(conn.id, seq);
      const current = () => connectionRequests.current.get(conn.id) === seq;
      setLoading((l) => ({ ...l, [key]: true }));
      setErrors((er) => ({ ...er, [key]: "" }));
      const fabric = conn.engine === "fabric" || conn.engine === "power_bi";
      if (fabric) setWorkspaces((prev) => ({ ...prev, [conn.id]: undefined }));
      let dbs: string[] = [];
      let authDenied = false;
      try {
        dbs = await loadDatabases(conn, forceReload);
        if (!current()) return;
        setDatabases((d) => ({ ...d, [conn.id]: dbs }));
        // Display the default catalog immediately. A slower workspace request
        // must never select it again after the user switches to a different one.
        if (conn.database && dbs.includes(conn.database)) {
          void toggleDb(conn, conn.database, true, false);
        }
      } catch (err) {
        if (!current()) return;
        setDatabases((d) => ({ ...d, [conn.id]: [] }));
        setErrors((er) => ({ ...er, [key]: String(err) }));
        authDenied = /keychain|sign.in was cancelled|sign.in was canceled/i.test(String(err));
      }
      setLoading((l) => ({ ...l, [key]: false, [`ws:${conn.id}`]: false }));
      // A model-less workspace can still contain notebooks and jobs.
      if (fabric && !authDenied) await loadWorkspace(conn, dbs, seq);
    }
  };

  useEffect(() => {
    if (!savedConnection) return;
    const { id } = savedConnection;
    const conn = connectionsRef.current.find(c => c.id === id);
    if (!conn) return;
    connectionRequests.current.set(id, (connectionRequests.current.get(id) ?? 0) + 1);
    setDatabases(prev => {
      const next = { ...prev };
      delete next[id];
      return next;
    });
    setWorkspaces(prev => ({ ...prev, [id]: undefined }));
    const other = (key: string) => !key.startsWith(`db:${id}:`) && !key.startsWith(`obj:${id}:`);
    for (const key of catalogRequests.current.keys()) {
      if (!other(key)) catalogRequests.current.delete(key);
    }
    setObjects(prev => Object.fromEntries(Object.entries(prev).filter(([key]) => other(key))));
    setColumns(prev => Object.fromEntries(Object.entries(prev).filter(([key]) => other(key))));
    setExpanded(prev => Object.fromEntries(Object.entries(prev).filter(([key]) => other(key))));
    setErrors(prev => Object.fromEntries(Object.entries(prev).filter(([key]) => other(key))));
    setLoading(prev => ({
      ...Object.fromEntries(Object.entries(prev).filter(([key]) => other(key))),
      [`conn:${id}`]: false, [`ws:${id}`]: false,
    }));
    if (expanded[`conn:${id}`]) void toggleConn(conn, true, false);
  }, [savedConnection]);

  const toggleDb = async (conn: ConnectionProfile, db: string, forceOpen = false, select = true) => {
    if (select) onSelectDatabase?.(conn, db);
    const key = `db:${conn.id}:${db}`;
    const willOpen = forceOpen || !expanded[key];
    setExpanded((e) => ({ ...e, [key]: willOpen }));
    if (!willOpen) {
      setErrors((er) => (er[key] ? { ...er, [key]: "" } : er));
    }
    if (willOpen && (forceOpen || (!objects[key] && !loading[key]))) {
      const current = beginCatalogRequest(key);
      setLoading((l) => ({ ...l, [key]: true }));
      setErrors((er) => ({ ...er, [key]: "" }));
      try {
        const objs = await invoke<ObjectItem[]>("list_objects", { profile: conn, database: db });
        if (!current()) return;
        setObjects((o) => ({ ...o, [key]: objs }));
        onSchemaLoaded?.(conn, db, objs);
      } catch (err) {
        if (current()) setErrors((er) => ({ ...er, [key]: String(err) }));
      } finally {
        if (current()) {
          catalogRequests.current.delete(key);
          setLoading((l) => ({ ...l, [key]: false }));
        }
      }
    }
  };

  const toggleObject = async (conn: ConnectionProfile, db: string, obj: ObjectItem) => {
    onSelectDatabase?.(conn, db);
    const key = `obj:${conn.id}:${db}:${obj.kind}:${obj.schema}.${obj.name}`;
    setSelectedKey(key);
    if (
      (conn.engine === "power_bi" && (obj.kind === "FUNCTION" || obj.kind === "CALC_GROUP")) ||
      obj.kind === "NOTEBOOK" ||
      obj.kind === "PIPELINE"
    ) {
      onScriptObject(conn, db, obj);
      return;
    }
    const willOpen = !expanded[key];
    setExpanded((e) => ({ ...e, [key]: willOpen }));
    if (willOpen && !columns[key] && !loading[key] && (obj.kind === "TABLE" || obj.kind === "VIEW")) {
      const current = beginCatalogRequest(key);
      setLoading((l) => ({ ...l, [key]: true }));
      try {
        const cols = await invoke<ColumnItem[]>("list_columns", {
          profile: conn,
          database: db,
          schema: obj.schema,
          table: obj.name,
        });
        if (current()) setColumns((c) => ({ ...c, [key]: cols }));
      } catch {
        // ignore column error
      } finally {
        if (current()) {
          catalogRequests.current.delete(key);
          setLoading((l) => ({ ...l, [key]: false }));
        }
      }
    }
  };

  const q = filter.trim().toLowerCase();

  return (
    <aside className="sidebar" style={{ width }}>
      <div className="sidebar-header">
        <span className="tree-label" title="Object Explorer">Object Explorer</span>
        <div style={{ display: "flex", alignItems: "center", gap: 2 }}>
          <button
            className="btn btn-ghost"
            style={{ height: 22, padding: "0 5px" }}
            onClick={() => {
              setFolderPrompt({ mode: "new" });
              setFolderInput("");
            }}
            title="New Connection Folder (group connections by client or environment)"
          >
            <FolderPlus size={13} />
          </button>
          <button
            className="btn btn-ghost"
            style={{ height: 22, padding: "0 6px" }}
            onClick={onNewConnection}
            title="New Connection"
          >
            <Plus size={14} />
          </button>
        </div>
      </div>
      <div className={`sidebar-search${q ? " filtering" : ""}`}>
        <input
          className="text-input"
          aria-label="Filter Object Explorer"
          placeholder="Filter tables, views, procs..."
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
          onKeyDown={(e) => { if (e.key === "Escape") setFilter(""); }}
        />
        {filter && <button type="button" className="btn btn-ghost" aria-label="Clear explorer filter"
          title="Clear filter (Esc)" onClick={() => setFilter("")}><X size={14} /></button>}
      </div>

      {folderPrompt && (
        <div
          style={{
            margin: "0 8px 6px",
            padding: "6px 8px",
            borderRadius: 6,
            border: "1px solid var(--accent-sql)",
            background: "var(--bg-elevated)",
            display: "flex",
            flexDirection: "column",
            gap: 5,
          }}
        >
          <div style={{ fontSize: 10.5, fontWeight: 700, color: "var(--text-secondary)" }}>
            {folderPrompt.mode === "rename"
              ? `Rename folder "${folderPrompt.oldName}"`
              : folderPrompt.conn
              ? `New folder for "${folderPrompt.conn.name}"`
              : "New connection folder"}
          </div>
          <div style={{ display: "flex", gap: 4 }}>
            <input
              autoFocus
              className="text-input"
              style={{ flex: 1, height: 24, fontSize: 11.5 }}
              placeholder="e.g. Contoso, Production, Finance..."
              value={folderInput}
              onChange={(e) => setFolderInput(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") void commitFolderPrompt();
                if (e.key === "Escape") {
                  setFolderPrompt(null);
                  setFolderInput("");
                }
              }}
            />
            <button
              className="btn btn-primary"
              style={{ height: 24, padding: "0 8px", fontSize: 11 }}
              onClick={() => void commitFolderPrompt()}
            >
              Save
            </button>
            <button
              className="btn"
              style={{ height: 24, padding: "0 6px", fontSize: 11 }}
              onClick={() => {
                setFolderPrompt(null);
                setFolderInput("");
              }}
            >
              ×
            </button>
          </div>
        </div>
      )}

      <div
        className="sidebar-tree"
        data-explorer-ungrouped="true"
        style={{
          outline:
            dropIndicator?.kind === "ungrouped" ? "1px dashed var(--accent-sql)" : undefined,
        }}
      >
        {connections.length === 0 && folderNames.length === 0 && (
          <div style={{ padding: 14, color: "var(--text-muted)", fontSize: 12, lineHeight: 1.5 }}>
            No connections yet. Click <strong>+</strong> to add Fabric, SQL Server, Athena, Snowflake, Databricks, PostgreSQL, BigQuery, DuckDB, MySQL, ClickHouse, Trino, or SQLite.
          </div>
        )}

        {(() => {
          const renderConnection = (conn: ConnectionProfile, nested = false) => {
            const cKey = `conn:${conn.id}`;
            const cOpen = !!expanded[cKey];
            const dbs = databases[conn.id] || [];
            const workspace = workspaces[conn.id];
            const owner = conn;
            const renderDatabase = (db: string, conn = owner) => {
              const dbKey = `db:${conn.id}:${db}`;
              const dbOpen = !!expanded[dbKey];
              const fabricDb = conn === owner ? workspace?.byDatabase.get(db) : undefined;
              const catalog = objects[dbKey];
              const allObjs = q ? (catalog ?? []).filter(
                (o) => `${o.schema}.${o.name}`.toLowerCase().includes(q)
              ) : catalog ?? [];
              const paired = fabricDb?.items.some((item) => item.item_type?.toLowerCase() === "sqlendpoint");

              const tableItems = allObjs.filter((o) => o.kind === "TABLE");
              const viewItems = allObjs.filter((o) => o.kind === "VIEW");
              const procItems = allObjs.filter((o) => o.kind === "PROCEDURE");
              const funcItems = allObjs.filter((o) => o.kind === "FUNCTION");
              const calcGroupItems = allObjs.filter((o) => o.kind === "CALC_GROUP");
              const notebookItems = allObjs.filter((o) => o.kind === "NOTEBOOK");
              const pipelineItems = allObjs.filter((o) => o.kind === "PIPELINE");

              const folders: FolderGroup[] =
                conn.engine === "power_bi"
                  ? [
                      { id: "tables", label: "Tables", color: "var(--accent-power_bi)", items: tableItems },
                      { id: "funcs", label: "Measures", color: "var(--dax-fe)", items: funcItems },
                      ...(calcGroupItems.length > 0
                        ? [{ id: "calc_groups", label: "Calculation Groups", color: "#a855f7", items: calcGroupItems }]
                        : []),
                    ]
                  : [
                      { id: "tables", label: "Tables", color: "var(--accent-sql)", items: tableItems },
                      { id: "views", label: "Views", color: "var(--accent-fabric)", items: viewItems },
                    ];
              if (notebookItems.length > 0) {
                folders.push({
                  id: "notebooks",
                  label: "Notebooks",
                  color: "#f97316",
                  items: notebookItems,
                });
              }
              if (pipelineItems.length > 0) {
                folders.push({
                  id: "pipelines",
                  label: "Data Pipelines",
                  color: "#6366f1",
                  items: pipelineItems,
                });
              }
              if (
                conn.engine !== "power_bi" &&
                (procItems.length > 0 || (conn.engine !== "athena" && conn.engine !== "databricks"))
              ) {
                folders.push({
                  id: "procs",
                  label: "Stored Procedures",
                  color: "var(--accent-athena)",
                  items: procItems,
                });
              }
              if (conn.engine !== "power_bi" && (funcItems.length > 0 || conn.engine !== "athena")) {
                folders.push({
                  id: "funcs",
                  label: "Functions",
                  color: "#7c3aed",
                  items: funcItems,
                });
              }

              const isActiveDb = activeConnectionId === conn.id && activeDatabase === db;
              return (
                <div key={dbKey} style={{ paddingLeft: 12 }}>
                  <div
                    className={`tree-row ${isActiveDb ? "active" : ""}`}
                    title={conn !== owner ? `${db} · Semantic model · ${owner.name}` : fabricDb ? `${db} · ${fabricDb.detail}` : db}
                    onClick={() => toggleDb(conn, db)}
                    onContextMenu={(e) => {
                      e.preventDefault();
                      e.stopPropagation();
                      setCtxMenu({ kind: "database", x: e.clientX, y: e.clientY, conn, db });
                    }}
                  >
                    {dbOpen ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                    <Database size={13} color="var(--accent-snowflake)" />
                    <span className="tree-label">{db}</span>
                    {fabricDb && conn.engine !== "power_bi" && <span className="tree-meta tree-detail tree-db-type">{fabricDb.label}</span>}
                    {paired && <span className="endpoint-link" title="SQL endpoint attached" aria-label="SQL endpoint attached">
                      <Link2 size={13} aria-hidden />
                    </span>}
                    {catalog && <span className={`tree-meta${q ? " filtered-count" : ""}`}
                      title={q ? `${allObjs.length} of ${catalog.length} objects match the filter` : `${catalog.length} objects`}>
                      {q ? `${allObjs.length}/${catalog.length}` : catalog.length}
                    </span>}
                  </div>

                  {loading[dbKey] && (
                    <div style={{ padding: "3px 22px", fontSize: 11, color: "var(--text-muted)" }}>
                      Loading objects...
                    </div>
                  )}
                  {dbOpen && errors[dbKey] && (
                    <div style={{ padding: "3px 22px", fontSize: 11, color: "var(--accent-red)", wordBreak: "break-word" }}>
                      <div>{errors[dbKey]}</div>
                      {isAuthExpiredText(errors[dbKey]) && (
                        <button
                          className="btn"
                          style={{
                            marginTop: 6,
                            height: 24,
                            fontSize: 11,
                            borderColor: "var(--accent-warn)",
                            color: "var(--accent-warn)",
                          }}
                          onClick={async (e) => {
                            e.stopPropagation();
                            setLoading((l) => ({ ...l, [dbKey]: true }));
                            setErrors((er) => ({ ...er, [dbKey]: "" }));
                            try {
                              await invoke<string>("reauthenticate_connection", { profile: conn });
                              await toggleDb(conn, db, true);
                            } catch (err) {
                              setErrors((er) => ({ ...er, [dbKey]: String(err) }));
                            } finally {
                              setLoading((l) => ({ ...l, [dbKey]: false }));
                            }
                          }}
                        >
                          <LogIn size={11} /> Sign In &amp; Retry
                        </button>
                      )}
                    </div>
                  )}

                  {dbOpen && !loading[dbKey] && !errors[dbKey] && catalog && !allObjs.length && (
                    <div className="catalog-empty">
                      {q && catalog.length ? <>
                        <span>No matches for “{filter.trim()}”</span>
                        <button className="btn btn-ghost" onClick={() => setFilter("")}>Clear filter</button>
                      </> : <>
                        <span>No objects visible.</span>
                        <button className="btn btn-ghost" onClick={() => void toggleDb(conn, db, true, false)}>Refresh</button>
                      </>}
                    </div>
                  )}
                  {dbOpen &&
                    objects[dbKey] &&
                    folders.map((folder) => {
                      // Hide empty folders while actively filtering
                      if (q && folder.items.length === 0) return null;
                      const fKey = `folder:${dbKey}:${folder.id}`;
                      // Auto-expand matching folders during search
                      const fOpen = q ? folder.items.length > 0 : !!expanded[fKey];

                      return (
                        <div key={fKey} style={{ paddingLeft: 14 }}>
                          <div className="tree-row" onClick={() => toggleKey(fKey)}>
                            {fOpen ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
                            {fOpen ? (
                              <FolderOpen size={13} color={folder.color} />
                            ) : (
                              <Folder size={13} color={folder.color} />
                            )}
                            <span className="tree-label" title={folder.label} style={{ color: "var(--text-primary)", fontWeight: 600 }}>
                              {folder.label}
                            </span>
                            <span className="tree-meta">{folder.items.length}</span>
                          </div>

                          {fOpen && folder.items.length === 0 && (
                            <div
                              style={{
                                padding: "3px 28px",
                                fontSize: 11,
                                color: "var(--text-muted)",
                                fontStyle: "italic",
                              }}
                            >
                              (none)
                            </div>
                          )}

                          {fOpen &&
                            folder.items.map((obj) => {
                              const oKey = `obj:${conn.id}:${db}:${obj.kind}:${obj.schema}.${obj.name}`;
                              const oOpen = !!expanded[oKey];
                              const cols = columns[oKey] || [];
                              const isPbiMeasure =
                                conn.engine === "power_bi" && obj.kind === "FUNCTION";
                              const isFabricCode =
                                obj.kind === "NOTEBOOK" || obj.kind === "PIPELINE";
                              const display = isFabricCode
                                ? obj.name
                                : conn.engine === "power_bi"
                                ? isPbiMeasure
                                  ? `[${obj.name}]`
                                  : obj.name
                                : conn.engine === "athena"
                                ? obj.name
                                : `${obj.schema}.${obj.name}`;
                              return (
                                <div key={oKey} style={{ paddingLeft: 14 }}>
                                  <div
                                    className={`tree-row ${selectedKey === oKey ? "active" : ""}`}
                                    onClick={() => toggleObject(conn, db, obj)}
                                    onContextMenu={(e) => {
                                      e.preventDefault();
                                      e.stopPropagation();
                                      setSelectedKey(oKey);
                                      setCtxMenu({
                                        kind: "object",
                                        x: e.clientX,
                                        y: e.clientY,
                                        conn,
                                        db,
                                        obj,
                                      });
                                    }}
                                  >
                                    {obj.kind === "TABLE" || obj.kind === "VIEW" ? (
                                      oOpen ? (
                                        <ChevronDown size={12} />
                                      ) : (
                                        <ChevronRight size={12} />
                                      )
                                    ) : (
                                      <span style={{ width: 12 }} />
                                    )}
                                    {obj.kind === "TABLE" && <Table2 size={13} color="var(--accent-sql)" />}
                                    {obj.kind === "VIEW" && <Eye size={13} color="var(--accent-fabric)" />}
                                    {(obj.kind === "PROCEDURE" || obj.kind === "FUNCTION") && (
                                      <Code2 size={13} color="var(--accent-athena)" />
                                    )}
                                    {obj.kind === "CALC_GROUP" && (
                                      <Layers size={13} color="#a855f7" />
                                    )}
                                    {obj.kind === "NOTEBOOK" && (
                                      <FileCode2 size={13} color="#f97316" />
                                    )}
                                    {obj.kind === "PIPELINE" && (
                                      <Workflow size={13} color="#6366f1" />
                                    )}
                                    <span
                                      className="tree-label"
                                      title={
                                        isPbiMeasure && obj.schema
                                          ? `${obj.schema}[${obj.name}]`
                                          : isFabricCode && obj.schema
                                          ? `${obj.name} (${obj.schema})`
                                          : display
                                      }
                                    >
                                      {display}
                                    </span>
                                    {(isPbiMeasure || isFabricCode) && obj.schema && (
                                      <span className="tree-meta tree-detail hide-on-hover" title={obj.schema}>
                                        {obj.schema}
                                      </span>
                                    )}
                                    <span
                                      className="tree-actions"
                                      onClick={(e) => e.stopPropagation()}
                                    >
                                      {(obj.kind === "TABLE" || obj.kind === "VIEW") && (
                                        <button
                                          className="mini-btn"
                                          title={
                                            conn.engine === "power_bi"
                                              ? "Evaluate Top 1000 Rows (DAX)"
                                              : "Select Top 1000 Rows"
                                          }
                                          onClick={() => onSelectTop1000(conn, db, obj)}
                                        >
                                          Top
                                        </button>
                                      )}
                                      <button
                                        className="mini-btn"
                                        title={
                                          conn.engine === "power_bi"
                                            ? isPbiMeasure
                                              ? "Script / Evaluate DAX Measure"
                                              : "Inspect Table Schema & DAX"
                                            : "Script as CREATE"
                                        }
                                        onClick={() => onScriptObject(conn, db, obj)}
                                      >
                                        {conn.engine === "power_bi" ? "DAX" : "DDL"}
                                      </button>
                                    </span>
                                  </div>

                                  {oOpen &&
                                    cols.map((col) => (
                                      <div
                                        key={col.name}
                                        className="tree-row"
                                        style={{
                                          paddingLeft: 26,
                                          fontSize: 11,
                                          color: "var(--text-secondary)",
                                        }}
                                        onContextMenu={(e) => {
                                          if (conn.engine !== "power_bi") return;
                                          e.preventDefault();
                                          e.stopPropagation();
                                          setCtxMenu({
                                            kind: "column",
                                            x: e.clientX,
                                            y: e.clientY,
                                            conn,
                                            db,
                                            table: obj,
                                            col,
                                          });
                                        }}
                                        onClick={() => {
                                          if (conn.engine === "power_bi" && col.data_type === "measure") {
                                            const mName = col.name.replace(/^\[/, "").replace(/\]$/, "");
                                            onScriptObject(conn, db, { schema: obj.name, name: mName, kind: "FUNCTION" });
                                          }
                                        }}
                                      >
                                        {col.is_primary_key ? (
                                          <KeyRound size={11} color="var(--accent-warn)" />
                                        ) : col.data_type === "measure" ? (
                                          <Code2 size={11} color="var(--dax-fe)" />
                                        ) : (
                                          <Columns3 size={11} color="var(--text-muted)" />
                                        )}
                                        <span className="tree-label" title={col.name}>{col.name}</span>
                                        <span className="tree-meta tree-detail" title={col.data_type}>{col.data_type}</span>
                                      </div>
                                    ))}
                                </div>
                              );
                            })}
                        </div>
                      );
                    })}
                </div>
              );
            };
            const connGroup = (conn.group || "").trim();
            const isBeingDragged = dragState?.kind === "conn" && dragState.connId === conn.id;
            const dropPos =
              dropIndicator?.kind === "conn_pos" && dropIndicator.connId === conn.id
                ? dropIndicator.position
                : null;
            return (
              <div key={conn.id} style={nested ? { paddingLeft: 12 } : undefined}>
                <div
                  className={`tree-row ${activeConnectionId === conn.id ? "active" : ""}`}
                  data-explorer-conn-id={conn.id}
                  data-explorer-conn-group={connGroup}
                  style={{
                    opacity: isBeingDragged ? 0.45 : 1,
                    borderTop: dropPos === "before" ? "2px solid var(--accent-sql)" : undefined,
                    borderBottom: dropPos === "after" ? "2px solid var(--accent-sql)" : undefined,
                  }}
                  onPointerDown={(e) => startPointerDrag(e, { kind: "conn", conn })}
                  onClick={() => {
                    if (didPointerDragRef.current) return;
                    toggleConn(conn);
                  }}
                  onContextMenu={(e) => {
                    e.preventDefault();
                    e.stopPropagation();
                    setCtxMenu({ kind: "connection", x: e.clientX, y: e.clientY, conn });
                  }}
                >
                {cOpen ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                <span className={`badge badge-${conn.engine}`}>
                  {conn.engine === "sql_server"
                    ? "SQL"
                    : conn.engine === "power_bi"
                    ? "DAX"
                    : conn.engine === "databricks"
                    ? "DBX"
                    : conn.engine === "snowflake"
                    ? "SNOW"
                    : conn.engine === "postgres"
                    ? "PG"
                    : conn.engine === "bigquery"
                    ? "BQ"
                    : conn.engine === "duckdb"
                    ? "DUCK"
                    : conn.engine === "clickhouse"
                    ? "CH"
                    : conn.engine}
                </span>
                <span className="tree-label" title={conn.name} style={{ fontWeight: 600 }}>
                  {conn.name}
                </span>
                <span className="tree-actions" onClick={(e) => e.stopPropagation()}>
                  <button className="mini-btn" title="Refresh" onClick={() => toggleConn(conn, true)}>
                    <RefreshCw size={10} />
                  </button>
                  <button className="mini-btn" title="Edit" onClick={() => onEditConnection(conn)}>
                    <Pencil size={10} />
                  </button>
                  <button className="mini-btn" title="Delete" onClick={() => onDeleteConnection(conn.id)}>
                    <Trash2 size={10} />
                  </button>
                </span>
              </div>

              {loading[cKey] && (
                <div style={{ padding: "4px 24px", fontSize: 11, color: "var(--text-muted)" }}>
                  Connecting...
                </div>
              )}
              {cOpen && errors[cKey] && (
                <div style={{ padding: "4px 24px", fontSize: 11, color: "var(--accent-red)", wordBreak: "break-word" }}>
                  <div>{errors[cKey]}</div>
                  {isAuthExpiredText(errors[cKey]) && (
                    <button
                      className="btn"
                      style={{
                        marginTop: 6,
                        height: 24,
                        fontSize: 11,
                        borderColor: "var(--accent-warn)",
                        color: "var(--accent-warn)",
                      }}
                      onClick={async (e) => {
                        e.stopPropagation();
                        setLoading((l) => ({ ...l, [cKey]: true }));
                        setErrors((er) => ({ ...er, [cKey]: "" }));
                        try {
                          await invoke<string>("reauthenticate_connection", { profile: conn });
                          await toggleConn(conn, true);
                        } catch (err) {
                          setErrors((er) => ({ ...er, [cKey]: String(err) }));
                        } finally {
                          setLoading((l) => ({ ...l, [cKey]: false }));
                        }
                      }}
                    >
                      <LogIn size={11} /> Sign In &amp; Retry
                    </button>
                  )}
                </div>
              )}

              {cOpen && loading[`ws:${conn.id}`] && (
                <div className="workspace-notice" role="status">Loading Fabric items…</div>
              )}
              {cOpen && workspace?.notice && !loading[`ws:${conn.id}`] && (() => {
                const action = workspaceAction(conn.engine, conn.auth_mode, workspace.notice);
                return (
                  <div className="workspace-notice" role="status">
                    <span>{workspace.notice}</span>
                    <button type="button" className="mini-btn" onClick={() => {
                      if (action === "Choose workspace") return onEditConnection(conn);
                      const seq = (connectionRequests.current.get(conn.id) ?? 0) + 1;
                      connectionRequests.current.set(conn.id, seq);
                      void loadWorkspace(conn, dbs, seq, action === "Connect Fabric");
                    }}>
                      {action}
                    </button>
                  </div>
                );
              })()}

              {cOpen && (conn.engine === "fabric" || conn.engine === "power_bi") && (() => {
                const wsFolders = workspaceFolders(conn.engine, dbs, workspace?.items ?? [], q, workspace?.models);
                if (wsFolders.length === 0) return null;
                const primaryDb =
                  (conn.database && dbs.includes(conn.database) && !/^(master|tempdb|model|msdb)$/i.test(conn.database)
                    ? conn.database
                    : dbs.find((d) => !/^(master|tempdb|model|msdb)$/i.test(d))) ||
                  dbs[0] ||
                  "";
                return wsFolders.map((folder) => {
                  const fKey = `wsfolder:${conn.id}:${folder.id}`;
                  const defaultOpen = folder.models.length > 0;
                  const fOpen = !!q || (expanded[fKey] ?? defaultOpen);
                  const count = folder.items.length + folder.models.length;
                  const color = folder.kind === "NOTEBOOK" ? "var(--accent-warn)"
                    : folder.kind === "COPY_JOB" ? "var(--accent-fabric)"
                    : folder.kind === "PIPELINE" ? "var(--accent-sql)"
                    : folder.label === "Semantic Models" ? "var(--accent-power_bi)" : "var(--text-muted)";
                  const wsLabel = folder.items[0]?.schema;
                  return (
                    <div key={fKey} style={{ paddingLeft: 12 }}>
                      <div
                        className="tree-row"
                        onClick={() => setExpanded(prev => ({ ...prev, [fKey]: !(prev[fKey] ?? defaultOpen) }))}
                        title={wsLabel ? `Fabric Workspace: ${wsLabel}` : folder.label}
                      >
                        {fOpen ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
                        {fOpen ? (
                          <FolderOpen size={13} color={color} />
                        ) : (
                          <Folder size={13} color={color} />
                        )}
                        <span className="tree-label" title={folder.label} style={{ color: "var(--text-primary)", fontWeight: 600 }}>
                          {folder.label}
                        </span>
                        <span className="tree-meta">{count < folder.totalCount ? `${count}/${folder.totalCount}` : count}</span>
                      </div>
                      {fOpen && folder.models.map((db) => renderDatabase(db))}
                      {fOpen &&
                        folder.items.map((obj) => {
                          const oKey = `wsobj:${conn.id}:${obj.kind}:${obj.item_id || obj.name}`;
                          if (obj.kind === "FABRIC_ITEM") {
                            const model = obj.item_id && workspace?.models?.get(obj.item_id);
                            if (model) return renderDatabase(obj.name, model);
                            return (
                              <div key={oKey} className="tree-row" style={{ paddingLeft: 26 }}
                                title={`${obj.item_type} · ${obj.name}`}>
                                {folder.label === "Reports" ? <BarChart3 size={13} /> :
                                  folder.label === "Semantic Models" ? <Database size={13} /> :
                                  <Layers size={13} color="var(--text-muted)" />}
                                <span className="tree-label">{obj.name}</span>
                                <button className="mini-btn tree-actions" title="Copy item name"
                                  onClick={() => onCopyText(obj.name, "item name")}><Copy size={11} /></button>
                              </div>
                            );
                          }
                          return (
                            <div key={oKey} style={{ paddingLeft: 14 }}>
                              <div
                                className={`tree-row ${selectedKey === oKey ? "active" : ""}`}
                                onClick={() => {
                                  setSelectedKey(oKey);
                                  onScriptObject(conn, primaryDb, obj);
                                }}
                                onContextMenu={(e) => {
                                  e.preventDefault();
                                  e.stopPropagation();
                                  setSelectedKey(oKey);
                                  setCtxMenu({
                                    kind: "object",
                                    x: e.clientX,
                                    y: e.clientY,
                                    conn,
                                    db: primaryDb,
                                    obj,
                                  });
                                }}
                              >
                                <span style={{ width: 12 }} />
                                {obj.kind === "NOTEBOOK" ? (
                                  <FileCode2 size={13} color={color} />
                                ) : obj.kind === "COPY_JOB" ? (
                                  <Copy size={13} color={color} />
                                ) : (
                                  <Workflow size={13} color={color} />
                                )}
                                <span
                                  className="tree-label"
                                  title={obj.schema ? `${obj.name} (${obj.schema})` : obj.name}
                                >
                                  {obj.name}
                                </span>
                                <span
                                  className="tree-actions"
                                  onClick={(e) => e.stopPropagation()}
                                >
                                  <button
                                    className="mini-btn"
                                    title={obj.kind === "NOTEBOOK" ? "View Notebook Code" : obj.kind === "COPY_JOB" ? "View Copy Job JSON" : "View Pipeline JSON"}
                                    onClick={() => onScriptObject(conn, primaryDb, obj)}
                                  >
                                    Code
                                  </button>
                                </span>
                              </div>
                            </div>
                          );
                        })}
                    </div>
                  );
                });
              })()}

              {cOpen && conn.engine !== "power_bi" && dbs.map((db) => renderDatabase(db))}
              </div>
            );
          };

          const ungrouped = sortConnsInGroup(
            connections.filter((c) => !(c.group || "").trim()),
            ""
          );
          return (
            <>
              {folderNames.map((fname) => {
                const members = sortConnsInGroup(
                  connections.filter((c) => (c.group || "").trim() === fname),
                  fname
                );
                const isOpen = !!q || !collapsedFolders[fname];
                const isDropInto = dropIndicator?.kind === "folder_into" && dropIndicator.folderName === fname;
                const folderDropPos =
                  dropIndicator?.kind === "folder_pos" && dropIndicator.folderName === fname
                    ? dropIndicator.position
                    : null;
                const isDraggingFolder = dragState?.kind === "folder" && dragState.folderName === fname;
                return (
                  <div
                    key={`folder:${fname}`}
                    data-explorer-folder-drop={fname}
                    style={{
                      opacity: isDraggingFolder ? 0.45 : 1,
                      borderTop: folderDropPos === "before" ? "2px solid var(--accent-sql)" : undefined,
                      borderBottom: folderDropPos === "after" ? "2px solid var(--accent-sql)" : undefined,
                    }}
                  >
                    <div
                      className="tree-row"
                      data-explorer-folder-header={fname}
                      style={{
                        fontWeight: 700,
                        background: isDropInto ? "rgba(56, 189, 248, 0.16)" : undefined,
                        outline: isDropInto ? "1px dashed var(--accent-sql)" : undefined,
                        borderRadius: 6,
                      }}
                      onPointerDown={(e) => startPointerDrag(e, { kind: "folder", folderName: fname })}
                      onClick={() => {
                        if (didPointerDragRef.current) return;
                        toggleConnFolder(fname);
                      }}
                      onContextMenu={(e) => {
                        e.preventDefault();
                        e.stopPropagation();
                        setCtxMenu({ kind: "folder", x: e.clientX, y: e.clientY, folderName: fname });
                      }}
                      title="Drag folder to reorder · Drop connections here to group"
                    >
                      <GripVertical size={11} style={{ color: "var(--text-muted)", opacity: 0.55 }} />
                      {isOpen ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                      {isOpen ? (
                        <FolderOpen size={13} color="var(--accent-sql)" />
                      ) : (
                        <Folder size={13} color="var(--accent-sql)" />
                      )}
                      <span className="tree-label" title={fname}>{fname}</span>
                      <span className="tree-meta">{members.length}</span>
                    </div>
                    {isOpen && (
                      <div style={{ borderLeft: "1px solid var(--border)", marginLeft: 13 }}>
                        {members.length === 0 ? (
                          <div style={{ padding: "4px 16px", fontSize: 11, color: "var(--text-muted)", fontStyle: "italic" }}>
                            Drag connections here or right-click a connection → Move to Folder
                          </div>
                        ) : (
                          members.map((c) => renderConnection(c, true))
                        )}
                      </div>
                    )}
                  </div>
                );
              })}

              {ungrouped.map((c) => renderConnection(c, false))}

              {dragState && (
                <div
                  style={{
                    position: "fixed",
                    left: dragState.x + 12,
                    top: dragState.y + 10,
                    zIndex: 9999,
                    pointerEvents: "none",
                    padding: "4px 10px",
                    borderRadius: 6,
                    background: "var(--bg-elevated)",
                    border: "1px solid var(--accent-sql)",
                    boxShadow: "0 6px 20px rgba(0,0,0,0.25)",
                    fontSize: 11.5,
                    fontWeight: 600,
                    color: "var(--text-primary)",
                    display: "flex",
                    alignItems: "center",
                    gap: 6,
                  }}
                >
                  {dragState.kind === "folder" ? (
                    <>
                      <Folder size={12} color="var(--accent-sql)" />
                      <span>{dragState.folderName}</span>
                    </>
                  ) : (
                    <>
                      <Database size={12} color="var(--accent-sql)" />
                      <span>{dragState.connName}</span>
                    </>
                  )}
                </div>
              )}
            </>
          );
        })()}
      </div>

      {ctxMenu && (
        <div
          ref={ctxMenuRef}
          className="ctx-menu"
          style={{
            left: ctxPos ? ctxPos.left : Math.max(8, Math.min(ctxMenu.x, window.innerWidth - 280)),
            top: ctxPos ? ctxPos.top : Math.max(8, Math.min(ctxMenu.y, window.innerHeight - 280)),
          }}
          onClick={(e) => e.stopPropagation()}
        >
          {ctxMenu.kind === "connection" ? (
            <>
              <div className="ctx-header" title={ctxMenu.conn.name}>
                <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>{ctxMenu.conn.name}</span>
                <span style={{ fontWeight: 500, opacity: 0.75, flexShrink: 0 }}>
                  {ctxMenu.conn.engine.toUpperCase()}
                </span>
              </div>
              <button
                className="ctx-item"
                onClick={() => {
                  toggleConn(ctxMenu.conn, true);
                  setCtxMenu(null);
                }}
              >
                <RefreshCw size={12} /> {ctxMenu.conn.engine === "power_bi" ? "Refresh Workspace" : "Refresh Databases"}
              </button>
              {onE2eTrace && ctxMenu.conn.engine === "power_bi" && (
                <button className="ctx-item" onClick={() => {
                  onE2eTrace(ctxMenu.conn, "__ALL__");
                  setCtxMenu(null);
                }}>
                  <Workflow size={12} /> Trace Workspace End-to-End
                </button>
              )}
              <button
                className="ctx-item"
                onClick={() => {
                  onEditConnection(ctxMenu.conn);
                  setCtxMenu(null);
                }}
              >
                <Pencil size={12} /> Edit Connection
              </button>
              {onMoveConnectionToGroup && (
                <>
                  <div className="ctx-sep" />
                  {folderNames
                    .filter((f) => f !== (ctxMenu.conn.group || "").trim())
                    .map((f) => (
                      <button
                        key={f}
                        className="ctx-item"
                        onClick={async () => {
                          const targetConn = ctxMenu.conn;
                          const oldG = (targetConn.group || "").trim();
                          setCollapsedFolders((prev) => ({ ...prev, [f]: false }));
                          setCtxMenu(null);
                          try {
                            await onMoveConnectionToGroup(targetConn, f);
                          } catch {
                            return;
                          }
                          const curOrd = explorerOrderRef.current;
                          const nextMap = { ...curOrd.connection_order };
                          nextMap[oldG] = (nextMap[oldG] || []).filter((id) => id !== targetConn.id);
                          nextMap[f] = [...(nextMap[f] || []).filter((id) => id !== targetConn.id), targetConn.id];
                          persistOrder({ folder_order: curOrd.folder_order, connection_order: nextMap });
                        }}
                      >
                        <FolderInput size={12} /> Move to &ldquo;{f}&rdquo;
                      </button>
                    ))}
                  <button
                    className="ctx-item"
                    onClick={() => {
                      setFolderPrompt({ mode: "new", conn: ctxMenu.conn });
                      setFolderInput("");
                      setCtxMenu(null);
                    }}
                  >
                    <FolderPlus size={12} /> Move to New Folder...
                  </button>
                  {(ctxMenu.conn.group || "").trim() && (
                    <button
                      className="ctx-item"
                      onClick={async () => {
                        const targetConn = ctxMenu.conn;
                        const oldG = (targetConn.group || "").trim();
                        setCtxMenu(null);
                        try {
                          await onMoveConnectionToGroup(targetConn, "");
                        } catch {
                          return;
                        }
                        const curOrd = explorerOrderRef.current;
                        const nextMap = { ...curOrd.connection_order };
                        nextMap[oldG] = (nextMap[oldG] || []).filter((id) => id !== targetConn.id);
                        nextMap[""] = [...(nextMap[""] || []).filter((id) => id !== targetConn.id), targetConn.id];
                        persistOrder({ folder_order: curOrd.folder_order, connection_order: nextMap });
                      }}
                    >
                      <Folder size={12} /> Remove from Folder
                    </button>
                  )}
                </>
              )}
              <div className="ctx-sep" />
              <button
                className="ctx-item"
                style={{ color: "var(--accent-red)" }}
                onClick={() => {
                  onDeleteConnection(ctxMenu.conn.id);
                  setCtxMenu(null);
                }}
              >
                <Trash2 size={12} /> Delete Connection
              </button>
            </>
          ) : ctxMenu.kind === "folder" ? (
            <>
              <div className="ctx-header" title={ctxMenu.folderName}>
                <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>{ctxMenu.folderName}</span>
                <span style={{ fontWeight: 500, opacity: 0.75, flexShrink: 0 }}>FOLDER</span>
              </div>
              <button
                className="ctx-item"
                onClick={() => {
                  setFolderPrompt({ mode: "rename", oldName: ctxMenu.folderName });
                  setFolderInput(ctxMenu.folderName);
                  setCtxMenu(null);
                }}
              >
                <Pencil size={12} /> Rename Folder...
              </button>
              <button
                className="ctx-item"
                onClick={() => {
                  void handleUngroupFolder(ctxMenu.folderName);
                  setCtxMenu(null);
                }}
              >
                <Folder size={12} /> Ungroup &amp; Remove Folder
              </button>
            </>
          ) : ctxMenu.kind === "database" ? (
            <>
              <div className="ctx-header" title={`${ctxMenu.conn.name} · ${ctxMenu.db}`}>
                <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>{ctxMenu.db}</span>
                <span style={{ fontWeight: 500, opacity: 0.75, flexShrink: 0 }}>
                  {ctxMenu.conn.engine === "power_bi" ? "MODEL" : "DB"}
                </span>
              </div>
              <button
                className="ctx-item"
                onClick={() => {
                  onNewQueryInDb(ctxMenu.conn, ctxMenu.db);
                  setCtxMenu(null);
                }}
              >
                <Plus size={12} /> New {ctxMenu.conn.engine === "power_bi" ? "DAX" : "SQL"} Query
              </button>
              {ctxMenu.conn.engine === "power_bi" && onVertipaqDatabase && (
                <button
                  className="ctx-item"
                  onClick={() => {
                    onVertipaqDatabase(ctxMenu.conn, ctxMenu.db);
                    setCtxMenu(null);
                  }}
                >
                  <Gauge size={13} /> VertiPaq Analyzer
                </button>
              )}
              {ctxMenu.conn.engine === "power_bi" && onQueryBuilderDatabase && (
                <button
                  className="ctx-item"
                  onClick={() => {
                    onQueryBuilderDatabase(ctxMenu.conn, ctxMenu.db);
                    setCtxMenu(null);
                  }}
                >
                  <Blocks size={13} /> Visual DAX Query Builder
                </button>
              )}
              {ctxMenu.conn.engine === "power_bi" && onAllQueriesDatabase && (
                <button
                  className="ctx-item"
                  onClick={() => {
                    onAllQueriesDatabase(ctxMenu.conn, ctxMenu.db);
                    setCtxMenu(null);
                  }}
                >
                  <Radio size={13} /> All Queries Live Trace
                </button>
              )}
              {ctxMenu.conn.engine === "power_bi" && onExportDataDatabase && (
                <button
                  className="ctx-item"
                  onClick={() => {
                    onExportDataDatabase(ctxMenu.conn, ctxMenu.db);
                    setCtxMenu(null);
                  }}
                >
                  <Download size={13} /> Export Model Data...
                </button>
              )}
              {ctxMenu.conn.engine === "power_bi" && onBpaDatabase && (
                <button
                  className="ctx-item"
                  onClick={() => {
                    onBpaDatabase(ctxMenu.conn, ctxMenu.db);
                    setCtxMenu(null);
                  }}
                >
                  <ShieldCheck size={13} /> Best Practice Analyzer (BPA)
                </button>
              )}
              {ctxMenu.conn.engine === "power_bi" && onLineageMeasure && (
                <button
                  className="ctx-item"
                  onClick={() => {
                    onLineageMeasure(ctxMenu.conn, ctxMenu.db);
                    setCtxMenu(null);
                  }}
                >
                  <GitBranch size={12} /> Measure Dependency Graph
                </button>
              )}
              {onE2eTrace && ctxMenu.conn.engine === "power_bi" && (
                <button
                  className="ctx-item"
                  onClick={() => {
                    onE2eTrace(ctxMenu.conn, ctxMenu.db, undefined, true);
                    setCtxMenu(null);
                  }}
                >
                  <Workflow size={12} /> Trace Model End-to-End (Auto-Attach SQL)
                </button>
              )}
              {onE2eTrace && (
                <button
                  className="ctx-item"
                  onClick={() => {
                    onE2eTrace(ctxMenu.conn, ctxMenu.db);
                    setCtxMenu(null);
                  }}
                >
                  <Workflow size={12} /> End-to-End Lineage (SQL → Report)
                </button>
              )}
              {ctxMenu.conn.engine === "power_bi" && onRefreshHistoryDatabase && (
                <button
                  className="ctx-item"
                  onClick={() => {
                    onRefreshHistoryDatabase(ctxMenu.conn, ctxMenu.db);
                    setCtxMenu(null);
                  }}
                >
                  <History size={13} /> Refresh History
                </button>
              )}
              <button
                className="ctx-item"
                onClick={() => {
                  toggleDb(ctxMenu.conn, ctxMenu.db, true);
                  setCtxMenu(null);
                }}
              >
                <RefreshCw size={13} /> Refresh Objects
              </button>
            </>
          ) : ctxMenu.kind === "column" ? (
            <>
              <div className="ctx-header" title={`${ctxMenu.db} · ${ctxMenu.table.name} · ${ctxMenu.col.name}`}>
                <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>
                  {ctxMenu.col.data_type === "measure"
                    ? ctxMenu.col.name
                    : `${ctxMenu.table.name}[${ctxMenu.col.name}]`}
                </span>
                <span style={{ fontWeight: 500, opacity: 0.75, flexShrink: 0 }}>{ctxMenu.db}</span>
              </div>
              {ctxMenu.col.data_type === "measure" ? (
                <>
                  <button
                    className="ctx-item"
                    onClick={() => {
                      const mName = ctxMenu.col.name.replace(/^\[/, "").replace(/\]$/, "");
                      onScriptObject(ctxMenu.conn, ctxMenu.db, {
                        schema: ctxMenu.table.name,
                        name: mName,
                        kind: "FUNCTION",
                      });
                      setCtxMenu(null);
                    }}
                  >
                    <FileCode2 size={13} /> Define Measure (DAX)
                  </button>
                  <button
                    className="ctx-item"
                    onClick={() => {
                      const mName = ctxMenu.col.name.replace(/^\[/, "").replace(/\]$/, "");
                      onScriptObject(ctxMenu.conn, ctxMenu.db, {
                        schema: ctxMenu.table.name,
                        name: mName,
                        kind: "MEASURE_DEPS",
                      });
                      setCtxMenu(null);
                    }}
                  >
                    <GitBranch size={13} /> Define Measure + All Dependencies
                  </button>
                  {onLineageMeasure && (
                    <button
                      className="ctx-item"
                      onClick={() => {
                        const mName = ctxMenu.col.name.replace(/^\[/, "").replace(/\]$/, "");
                        onLineageMeasure(ctxMenu.conn, ctxMenu.db, mName);
                        setCtxMenu(null);
                      }}
                    >
                      <Network size={13} /> View Dependency &amp; Blast-Radius Graph
                    </button>
                  )}
                </>
              ) : (
                <button
                  className="ctx-item"
                  onClick={() => {
                    onScriptObject(ctxMenu.conn, ctxMenu.db, {
                      schema: ctxMenu.table.name,
                      name: `${ctxMenu.table.name}[${ctxMenu.col.name}]`,
                      kind: "CALC_COLUMN",
                    });
                    setCtxMenu(null);
                  }}
                >
                  <FileCode2 size={13} /> Script / Define Column (DAX)
                </button>
              )}
              <div className="ctx-sep" />
              <button
                className="ctx-item"
                onClick={() => {
                  const ref =
                    ctxMenu.col.data_type === "measure"
                      ? `[${ctxMenu.col.name.replace(/^\[/, "").replace(/\]$/, "").replace(/\]/g, "]]")}]`
                      : `'${ctxMenu.table.name.replace(/'/g, "''")}'[${ctxMenu.col.name.replace(/\]/g, "]]")}]`;
                  onCopyText(ref, "DAX reference");
                  setCtxMenu(null);
                }}
              >
                <Copy size={13} /> Copy Full Reference
              </button>
            </>
          ) : (
            <>
              <div className="ctx-header" title={`${ctxMenu.db} · ${ctxMenu.obj.schema ? `${ctxMenu.obj.schema}.` : ""}${ctxMenu.obj.name}`}>
                <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>
                  {ctxMenu.conn.engine === "power_bi" && ctxMenu.obj.kind === "FUNCTION"
                    ? `[${ctxMenu.obj.name}]`
                    : ctxMenu.obj.name}
                </span>
                <span style={{ fontWeight: 500, opacity: 0.75, flexShrink: 0 }}>{ctxMenu.db}</span>
              </div>
              {(ctxMenu.obj.kind === "TABLE" || ctxMenu.obj.kind === "VIEW") && (
                <button
                  className="ctx-item"
                  onClick={() => {
                    onSelectTop1000(ctxMenu.conn, ctxMenu.db, ctxMenu.obj);
                    setCtxMenu(null);
                  }}
                >
                  <Play size={13} />{" "}
                  {ctxMenu.conn.engine === "power_bi"
                    ? "Evaluate Top 1000 Rows (DAX)"
                    : "Select Top 1000 Rows"}
                </button>
              )}
              <button
                className="ctx-item"
                onClick={() => {
                  onScriptObject(ctxMenu.conn, ctxMenu.db, ctxMenu.obj, false);
                  setCtxMenu(null);
                }}
              >
                <FileCode2 size={13} />{" "}
                {ctxMenu.obj.kind === "COPY_JOB"
                  ? "View Copy Job Definition (JSON)"
                  : ctxMenu.obj.kind === "NOTEBOOK"
                  ? "View Notebook Code (PySpark / SQL)"
                  : ctxMenu.obj.kind === "PIPELINE"
                  ? "View Pipeline Definition (JSON)"
                  : ctxMenu.conn.engine === "power_bi"
                  ? ctxMenu.obj.kind === "TABLE"
                    ? "Inspect Table Schema / Calc Table (DAX)"
                    : ctxMenu.obj.kind === "CALC_GROUP"
                    ? "Script Calculation Group (DAX)"
                    : "Define Measure (DAX)"
                  : ctxMenu.obj.kind === "VIEW"
                  ? "View Definition (CREATE)"
                  : ctxMenu.obj.kind === "TABLE"
                  ? "Script Table as CREATE"
                  : "Script as CREATE"}
              </button>
              {ctxMenu.conn.engine === "power_bi" && ctxMenu.obj.kind === "FUNCTION" && (
                <>
                  <button
                    className="ctx-item"
                    onClick={() => {
                      onScriptObject(
                        ctxMenu.conn,
                        ctxMenu.db,
                        { ...ctxMenu.obj, kind: "MEASURE_DEPS" },
                        false
                      );
                      setCtxMenu(null);
                    }}
                  >
                    <GitBranch size={13} /> Define Measure + All Dependencies
                  </button>
                  {onLineageMeasure && (
                    <button
                      className="ctx-item"
                      onClick={() => {
                        onLineageMeasure(ctxMenu.conn, ctxMenu.db, ctxMenu.obj.name);
                        setCtxMenu(null);
                      }}
                    >
                      <Network size={13} /> View Dependency &amp; Blast-Radius Graph
                    </button>
                  )}
                </>
              )}
              {ctxMenu.conn.engine === "power_bi" && ctxMenu.obj.kind === "TABLE" && onExportDataDatabase && (
                <button
                  className="ctx-item"
                  onClick={() => {
                    onExportDataDatabase(ctxMenu.conn, ctxMenu.db, ctxMenu.obj.name);
                    setCtxMenu(null);
                  }}
                >
                  <Download size={13} /> Export Table Data...
                </button>
              )}
              {ctxMenu.obj.kind !== "TABLE" &&
                ctxMenu.obj.kind !== "NOTEBOOK" &&
                ctxMenu.obj.kind !== "PIPELINE" &&
                ctxMenu.obj.kind !== "COPY_JOB" &&
                (ctxMenu.conn.engine === "fabric" || ctxMenu.conn.engine === "sql_server") && (
                <button
                  className="ctx-item"
                  onClick={() => {
                    onScriptObject(ctxMenu.conn, ctxMenu.db, ctxMenu.obj, true);
                    setCtxMenu(null);
                  }}
                >
                  <Code2 size={13} /> Script as CREATE OR ALTER
                </button>
              )}
              {(ctxMenu.obj.kind === "TABLE" || ctxMenu.obj.kind === "VIEW") && (
                <>
                  <div className="ctx-sep" />
                  <button
                    className="ctx-item"
                    onClick={() => {
                      onCountRows(ctxMenu.conn, ctxMenu.db, ctxMenu.obj);
                      setCtxMenu(null);
                    }}
                  >
                    <Hash size={13} /> Count Rows
                  </button>
                  {onProfileObject && (
                    <button
                      className="ctx-item"
                      onClick={() => {
                        onProfileObject(ctxMenu.conn, ctxMenu.db, ctxMenu.obj);
                        setCtxMenu(null);
                      }}
                    >
                      <BarChart3 size={13} /> Profile Table (Top 5k)
                    </button>
                  )}
                  {onDiagramObject && (
                    <button
                      className="ctx-item"
                      onClick={() => {
                        onDiagramObject(ctxMenu.conn, ctxMenu.db, ctxMenu.obj);
                        setCtxMenu(null);
                      }}
                    >
                      <Network size={12} /> ER Diagram &amp; Lineage
                    </button>
                  )}
                  {onE2eTrace && (
                    <button
                      className="ctx-item"
                      onClick={() => {
                        const focus =
                          ctxMenu.conn.engine === "power_bi"
                            ? ctxMenu.obj.name
                            : ctxMenu.obj.schema
                            ? `${ctxMenu.obj.schema}.${ctxMenu.obj.name}`
                            : ctxMenu.obj.name;
                        onE2eTrace(ctxMenu.conn, ctxMenu.db, focus);
                        setCtxMenu(null);
                      }}
                    >
                      <Workflow size={12} /> Trace End-to-End (SQL → Report)
                    </button>
                  )}
                </>
              )}
              {(ctxMenu.obj.kind === "NOTEBOOK" || ctxMenu.obj.kind === "PIPELINE" || ctxMenu.obj.kind === "COPY_JOB") && onE2eTrace && (
                <>
                  <div className="ctx-sep" />
                  <button
                    className="ctx-item"
                    onClick={() => {
                      onE2eTrace(ctxMenu.conn, ctxMenu.conn.engine === "power_bi" ? "__ALL__" : ctxMenu.db,
                        ctxMenu.obj.lineage_id || ctxMenu.obj.name);
                      setCtxMenu(null);
                    }}
                  >
                    <Workflow size={12} /> Trace Fabric Item End-to-End
                  </button>
                </>
              )}
              <div className="ctx-sep" />
              <button
                className="ctx-item"
                onClick={() => {
                  const qualified =
                    ctxMenu.obj.kind === "NOTEBOOK" || ctxMenu.obj.kind === "PIPELINE" || ctxMenu.obj.kind === "COPY_JOB"
                      ? ctxMenu.obj.name
                      : ctxMenu.conn.engine === "power_bi"
                      ? ctxMenu.obj.kind === "FUNCTION"
                        ? `[${ctxMenu.obj.name.replace(/\]/g, "]]")}]`
                        : `'${ctxMenu.obj.name.replace(/'/g, "''")}'`
                      : ctxMenu.conn.engine === "athena"
                      ? `"${ctxMenu.db}"."${ctxMenu.obj.name}"`
                      : ctxMenu.conn.engine === "snowflake"
                      ? `"${ctxMenu.db}"."${ctxMenu.obj.schema}"."${ctxMenu.obj.name}"`
                      : ctxMenu.conn.engine === "databricks"
                      ? ctxMenu.conn.catalog
                        ? `\`${ctxMenu.conn.catalog}\`.\`${ctxMenu.db}\`.\`${ctxMenu.obj.name}\``
                        : `\`${ctxMenu.db}\`.\`${ctxMenu.obj.name}\``
                      : `[${ctxMenu.obj.schema}].[${ctxMenu.obj.name}]`;
                  onCopyText(qualified, "object name");
                  setCtxMenu(null);
                }}
              >
                <Copy size={13} /> Copy Full Name
              </button>
            </>
          )}
        </div>
      )}
    </aside>
  );
};
