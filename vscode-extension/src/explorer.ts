import { fabricModelProfiles, type FabricModels } from "./fabricModels";
import { ExplorerInventory, fabricExplorerItems, workspaceAction, workspaceFolders } from "./fabricExplorer";
import * as vscode from "vscode";
import { ColumnItem, ConnectionProfile, ExplorerOrder, ObjectItem, StreamlineRpcClient } from "./rpcClient";

const EXPLORER_DND_MIME = "application/vnd.code.tree.streamline.explorer";

export type ExplorerNode =
  | { kind: "connGroup"; group: string; conns: ConnectionProfile[] }
  | { kind: "connection"; conn: ConnectionProfile }
  | { kind: "database"; conn: ConnectionProfile; db: string; fabricLabel?: string; detail?: string }
  | { kind: "catalogEmpty"; total: number; filter: string }
  | { kind: "workspaceNotice"; conn: ConnectionProfile; notice: string }
  | {
      kind: "folder";
      conn: ConnectionProfile;
      db: string;
      folderKind: "TABLE" | "VIEW" | "ROUTINE" | "CALC_GROUP" | "NOTEBOOK" | "PIPELINE" | "COPY_JOB" | "FABRIC_ITEM";
      label?: string;
      models?: string[];
      modelTargets?: FabricModels;
      items: ObjectItem[];
      totalCount: number;
    }
  | { kind: "object"; conn: ConnectionProfile; db: string; obj: ObjectItem }
  | { kind: "column"; conn: ConnectionProfile; db: string; obj: ObjectItem; col: ColumnItem };

export class StreamlineExplorerProvider
  implements vscode.TreeDataProvider<ExplorerNode>, vscode.TreeDragAndDropController<ExplorerNode>
{
  private _onDidChangeTreeData = new vscode.EventEmitter<ExplorerNode | undefined | void>();
  readonly onDidChangeTreeData = this._onDidChangeTreeData.event;

  readonly dropMimeTypes = [EXPLORER_DND_MIME];
  readonly dragMimeTypes = [EXPLORER_DND_MIME];

  private connectionsCache: ConnectionProfile[] = [];
  private explorerOrder: ExplorerOrder = { folder_order: [], connection_order: {} };
  private objectsCache = new Map<string, ObjectItem[]>();
  private columnsCache = new Map<string, ColumnItem[]>();
  private filterText = "";
  private connectNext = new Set<string>();

  constructor(private readonly rpc: StreamlineRpcClient) {}

  handleDrag(
    source: readonly ExplorerNode[],
    dataTransfer: vscode.DataTransfer
  ): void {
    const first = source[0];
    if (!first) return;
    if (first.kind === "connGroup") {
      dataTransfer.set(
        EXPLORER_DND_MIME,
        new vscode.DataTransferItem(JSON.stringify({ kind: "folder", folderName: first.group }))
      );
    } else if (first.kind === "connection") {
      dataTransfer.set(
        EXPLORER_DND_MIME,
        new vscode.DataTransferItem(JSON.stringify({ kind: "conn", connId: first.conn.id }))
      );
    }
  }

  async handleDrop(
    target: ExplorerNode | undefined,
    dataTransfer: vscode.DataTransfer
  ): Promise<void> {
    const raw = dataTransfer.get(EXPLORER_DND_MIME)?.value;
    if (typeof raw !== "string") return;
    let payload: { kind: "folder"; folderName: string } | { kind: "conn"; connId: string };
    try {
      payload = JSON.parse(raw);
    } catch {
      return;
    }

    const order: ExplorerOrder = {
      revision: this.explorerOrder.revision ?? 0,
      folder_order: [...(this.explorerOrder.folder_order || [])],
      connection_order: { ...(this.explorerOrder.connection_order || {}) },
    };

    if (payload.kind === "folder") {
      // Only allow dropping a folder onto another folder or onto empty tree root (undefined)
      if (target && target.kind !== "connGroup") return;
      if (target?.kind === "connGroup" && target.group === payload.folderName) return;
      const allFolders = Array.from(
        new Set([
          ...(order.folder_order || []).map((f) => f.trim()).filter(Boolean),
          ...this.connectionsCache.map((c) => (c.group || "").trim()).filter(Boolean),
        ])
      );
      const rank = new Map<string, number>();
      order.folder_order.forEach((f, i) => rank.set(f, i));
      const sortedFolders = allFolders.sort((a, b) => {
        const ra = rank.has(a) ? rank.get(a)! : Number.MAX_SAFE_INTEGER;
        const rb = rank.has(b) ? rank.get(b)! : Number.MAX_SAFE_INTEGER;
        return ra !== rb ? ra - rb : a.localeCompare(b);
      });
      const list = sortedFolders.filter((f) => f !== payload.folderName);
      if (target && target.kind === "connGroup") {
        const idx = list.indexOf(target.group);
        list.splice(idx >= 0 ? idx : list.length, 0, payload.folderName);
      } else {
        list.push(payload.folderName);
      }
      order.folder_order = list;
      try {
        const resp = await this.rpc.call<{ ok?: boolean; order?: ExplorerOrder }>("save_explorer_order", { order });
        this.explorerOrder = resp?.order || order;
      } catch (err) {
        vscode.window.showWarningMessage(`Could not save folder order: ${String(err)}`);
      }
      this._onDidChangeTreeData.fire();
      return;
    }

    if (payload.kind === "conn") {
      const dragged = this.connectionsCache.find((c) => c.id === payload.connId);
      if (!dragged) return;
      const oldGroup = (dragged.group || "").trim();
      let targetGroup = "";
      let beforeConnId: string | null = null;
      if (!target) {
        targetGroup = "";
      } else if (target.kind === "connGroup") {
        targetGroup = target.group.trim();
      } else if (target.kind === "connection") {
        if (target.conn.id === dragged.id) return;
        targetGroup = (target.conn.group || "").trim();
        beforeConnId = target.conn.id;
      } else {
        return;
      }

      if (oldGroup !== targetGroup) {
        // M16: Commit membership + order atomically in ONE backend transaction so partial failure cannot split state
        try {
          const res = await this.rpc.call<{ connections: ConnectionProfile[]; order: ExplorerOrder }>(
            "move_connection_with_order",
            { connId: dragged.id, targetGroup, beforeConnId }
          );
          if (Array.isArray(res?.connections)) this.connectionsCache = res.connections;
          if (res?.order) this.explorerOrder = res.order;
        } catch (err) {
          vscode.window.showErrorMessage(`Could not move connection atomically: ${String(err)}`);
        }
        this.refresh(false);
        return;
      }
      const siblings = this.sortConnsInGroup(
        this.connectionsCache.filter(
          (c) => (c.group || "").trim() === targetGroup && c.id !== dragged.id
        ),
        targetGroup
      ).map((c) => c.id);
      if (beforeConnId) {
        const idx = siblings.indexOf(beforeConnId);
        siblings.splice(idx >= 0 ? idx : siblings.length, 0, dragged.id);
      } else {
        siblings.push(dragged.id);
      }
      order.connection_order[targetGroup] = siblings;
      try {
        const resp = await this.rpc.call<{ ok?: boolean; order?: ExplorerOrder }>("save_explorer_order", { order });
        this.explorerOrder = resp?.order || order;
      } catch (err) {
        vscode.window.showWarningMessage(`Could not save connection order: ${String(err)}`);
      }
      this.refresh(false);
    }
  }

  private sortConnsInGroup(list: ConnectionProfile[], groupKey: string): ConnectionProfile[] {
    const ids = this.explorerOrder.connection_order?.[groupKey] || [];
    if (ids.length === 0) return list;
    const rank = new Map<string, number>();
    ids.forEach((id, i) => rank.set(id, i));
    return [...list].sort((a, b) => {
      const ra = rank.has(a.id) ? rank.get(a.id)! : Number.MAX_SAFE_INTEGER;
      const rb = rank.has(b.id) ? rank.get(b.id)! : Number.MAX_SAFE_INTEGER;
      return ra !== rb ? ra - rb : 0;
    });
  }

  async resolveWorkspace(conn: ConnectionProfile, notice: string): Promise<void> {
    // Run sign-in or a workspace change only in response to an explicit click.
    const action = workspaceAction(conn.engine, conn.auth_mode, notice);
    if (action === "Choose workspace") {
      const rows = await this.rpc.call<{ id: string; display_name: string }[]>(
        "list_fabric_workspace_choices", { profile: conn }
      );
      if (!rows.length) {
        void vscode.window.showInformationMessage("No Fabric workspaces are visible to this account.");
        return;
      }
      const selection = await vscode.window.showQuickPick(
        rows.map(row => ({ label: row.display_name, description: row.id })),
        { placeHolder: `Set the Fabric workspace for ${conn.name}`, matchOnDescription: true },
      );
      if (!selection) return;
      const latest = (await this.rpc.call<ConnectionProfile[]>("get_connections", {}))
        .find(p => p.id === conn.id);
      if (!latest || JSON.stringify(latest) !== JSON.stringify(conn)) {
        this.refresh();
        throw new Error("This connection changed. Choose a workspace again on the refreshed connection.");
      }
      await this.rpc.call("save_connection", { profile: { ...latest, warehouse: selection.description } });
    } else if (action === "Connect Fabric") {
      this.connectNext.add(conn.id);
    }
    this.refresh(action === "Choose workspace");
  }

  refresh(clearCaches = true): void {
    if (clearCaches) {
      this.objectsCache.clear();
      this.columnsCache.clear();
    }
    this._onDidChangeTreeData.fire();
  }

  getFilter(): string {
    return this.filterText;
  }

  setFilter(text: string): void {
    this.filterText = text.trim().toLowerCase();
    this._onDidChangeTreeData.fire();
  }

  getCachedConnections(): ConnectionProfile[] {
    return this.connectionsCache;
  }

  getCachedObjects(connId: string, db: string): ObjectItem[] | undefined {
    return this.objectsCache.get(`${connId}::${db}`);
  }

  getCachedColumns(connId: string, db: string, schema: string, table: string): ColumnItem[] | undefined {
    return this.columnsCache.get(`${connId}::${db}::${schema}.${table}`.toLowerCase());
  }

  async loadObjectsCached(conn: ConnectionProfile, db: string): Promise<ObjectItem[]> {
    const key = `${conn.id}::${db}`;
    const existing = this.objectsCache.get(key);
    if (existing) return existing;
    const objs = await this.rpc.call<ObjectItem[]>("list_objects", {
      profile: conn,
      database: db,
    });
    this.objectsCache.set(key, objs);
    return objs;
  }

  async loadColumnsCached(
    conn: ConnectionProfile,
    db: string,
    schema: string,
    table: string
  ): Promise<ColumnItem[]> {
    const key = `${conn.id}::${db}::${schema}.${table}`.toLowerCase();
    const existing = this.columnsCache.get(key);
    if (existing) return existing;
    const cols = await this.rpc.call<ColumnItem[]>("list_columns", {
      profile: conn,
      database: db,
      schema,
      table,
    });
    this.columnsCache.set(key, cols);
    return cols;
  }

  getTreeItem(node: ExplorerNode): vscode.TreeItem {
    switch (node.kind) {
      case "connGroup": {
        const item = new vscode.TreeItem(
          node.group,
          vscode.TreeItemCollapsibleState.Expanded
        );
        item.description = `${node.conns.length}`;
        item.tooltip = `Connection folder: ${node.group} (${node.conns.length} connections)`;
        item.contextValue = "connGroup";
        item.iconPath = new vscode.ThemeIcon("folder-library");
        return item;
      }
      case "connection": {
        const item = new vscode.TreeItem(
          node.conn.name,
          vscode.TreeItemCollapsibleState.Collapsed
        );
        const engineLabel =
          node.conn.engine === "power_bi" ? "DAX" : node.conn.engine.toUpperCase();
        item.description = engineLabel;
        item.tooltip = `${node.conn.name} (${engineLabel}) — ${
          node.conn.host || node.conn.file_path || node.conn.database || "local"
        }`;
        item.contextValue =
          node.conn.engine === "power_bi" ? "connection.power_bi" : "connection";
        item.iconPath = new vscode.ThemeIcon("database");
        return item;
      }
      case "catalogEmpty": {
        const filtered = !!node.filter && !!node.total;
        const item = new vscode.TreeItem(filtered ? `No matches (0/${node.total})` : "No objects visible", vscode.TreeItemCollapsibleState.None);
        item.iconPath = new vscode.ThemeIcon(filtered ? "filter" : "info");
        if (filtered) {
          item.description = "Clear filter";
          item.tooltip = `No matches for “${node.filter}”. Click to clear the filter.`;
          item.command = { command: "streamline.clearExplorerFilter", title: "Clear filter" };
        }
        return item;
      }
      case "workspaceNotice": {
        const action = workspaceAction(node.conn.engine, node.conn.auth_mode, node.notice);
        const item = new vscode.TreeItem(action, vscode.TreeItemCollapsibleState.None);
        item.description = node.notice;
        item.tooltip = node.notice;
        item.iconPath = new vscode.ThemeIcon("info");
        item.command = { command: "streamline.resolveWorkspace", title: action, arguments: [node] };
        return item;
      }
      case "database": {
        const item = new vscode.TreeItem(node.db, vscode.TreeItemCollapsibleState.Collapsed);
        item.contextValue =
          node.conn.engine === "power_bi" ? "database.power_bi" : "database";
        item.tooltip =
          node.conn.engine === "power_bi"
            ? `Semantic Model: ${node.db} on ${node.conn.name}`
            : `Database: ${node.db} on ${node.conn.name}`;
        if (node.fabricLabel) item.description = node.fabricLabel;
        if (node.detail) item.tooltip += " · " + node.detail;
        item.iconPath = new vscode.ThemeIcon("server");
        return item;
      }
      case "folder": {
        const label = node.label ?? (
          node.folderKind === "TABLE"
            ? "Tables"
            : node.folderKind === "VIEW"
            ? "Views"
            : node.folderKind === "CALC_GROUP"
            ? "Calculation Groups"
            : node.folderKind === "NOTEBOOK"
            ? "Notebooks"
            : node.folderKind === "PIPELINE"
            ? "Data Pipelines"
            : node.folderKind === "COPY_JOB"
            ? "Copy Jobs"
            : node.folderKind === "FABRIC_ITEM"
            ? "Other Fabric Items"
            : node.conn.engine === "power_bi"
            ? "Measures"
            : "Programmability");
        const count = node.items.length + (node.models?.length ?? 0);
        const countLabel =
          this.filterText && count !== node.totalCount
            ? `${count}/${node.totalCount}`
            : `${count}`;
        const item = new vscode.TreeItem(
          `${label} (${countLabel})`,
          this.filterText || node.models?.length
            ? vscode.TreeItemCollapsibleState.Expanded
            : vscode.TreeItemCollapsibleState.Collapsed
        );
        item.iconPath = new vscode.ThemeIcon("folder");
        return item;
      }
      case "object": {
        const isPowerBi = node.conn.engine === "power_bi";
        const isRoutine = node.obj.kind === "PROCEDURE" || node.obj.kind === "FUNCTION";
        const isCalcGroup = node.obj.kind === "CALC_GROUP";
        const isNotebook = node.obj.kind === "NOTEBOOK";
        const isPipeline = node.obj.kind === "PIPELINE";
        if (node.obj.kind === "FABRIC_ITEM") {
          const item = new vscode.TreeItem(node.obj.name, vscode.TreeItemCollapsibleState.None);
          item.description = node.obj.item_type;
          item.iconPath = new vscode.ThemeIcon("layers");
          item.contextValue = "fabricItem";
          return item;
        }
        const isCopyJob = node.obj.kind === "COPY_JOB";
        const isFabricCode = isNotebook || isPipeline || isCopyJob;
        const label = isFabricCode
          ? node.obj.name
          : isPowerBi
          ? isRoutine
            ? `[${node.obj.name}]`
            : node.obj.name
          : node.obj.schema && node.obj.schema !== node.db
          ? `${node.obj.schema}.${node.obj.name}`
          : node.obj.name;
        const item = new vscode.TreeItem(
          label,
          isRoutine || isCalcGroup || isFabricCode
            ? vscode.TreeItemCollapsibleState.None
            : vscode.TreeItemCollapsibleState.Collapsed
        );
        if ((isPowerBi && (isRoutine || isCalcGroup) && node.obj.schema) || (isFabricCode && node.obj.schema)) {
          item.description = node.obj.schema;
        }
        item.contextValue =
          isPowerBi && isRoutine
            ? "measure"
            : isCalcGroup || isRoutine || isFabricCode
            ? "routine"
            : node.obj.kind.toLowerCase();
        item.tooltip = `${isPowerBi && isRoutine ? "MEASURE" : node.obj.kind}: ${label} (${node.conn.name} / ${node.db})`;
        item.iconPath = new vscode.ThemeIcon(
          node.obj.kind === "VIEW"
            ? "eye"
            : isNotebook
            ? "notebook"
            : isCopyJob
            ? "copy"
            : isPipeline
            ? "symbol-event"
            : isCalcGroup
            ? "layers"
            : isRoutine
            ? "symbol-method"
            : "table"
        );
        return item;
      }
      case "column": {
        const isPbiMeasure = node.conn.engine === "power_bi" && node.col.data_type === "measure";
        const item = new vscode.TreeItem(node.col.name, vscode.TreeItemCollapsibleState.None);
        item.description = `${node.col.data_type}${node.col.is_primary_key ? " PK" : ""}${
          node.col.nullable ? "" : " NOT NULL"
        }`;
        item.contextValue = isPbiMeasure ? "measure" : "column";
        item.iconPath = new vscode.ThemeIcon(
          node.col.is_primary_key ? "key" : isPbiMeasure ? "symbol-method" : "symbol-field"
        );
        return item;
      }
    }
  }

  async getChildren(node?: ExplorerNode): Promise<ExplorerNode[]> {
    try {
      if (!node) {
        this.connectionsCache = await this.rpc.call<ConnectionProfile[]>("get_connections");
        this.explorerOrder = await this.rpc
          .call<ExplorerOrder>("get_explorer_order")
          .catch(() => ({ folder_order: [], connection_order: {} }));
        const grouped = new Map<string, ConnectionProfile[]>();
        const ungrouped: ConnectionProfile[] = [];
        for (const f of this.explorerOrder.folder_order || []) {
          const cleanF = (f || "").trim();
          if (cleanF && !grouped.has(cleanF)) {
            grouped.set(cleanF, []);
          }
        }
        for (const c of this.connectionsCache) {
          const g = (c.group || "").trim();
          if (g) {
            const list = grouped.get(g) ?? [];
            list.push(c);
            grouped.set(g, list);
          } else {
            ungrouped.push(c);
          }
        }
        const rank = new Map<string, number>();
        (this.explorerOrder.folder_order || []).forEach((f, idx) => rank.set(f, idx));
        const sortedGroups = Array.from(grouped.keys()).sort((a, b) => {
          const ra = rank.has(a) ? rank.get(a)! : Number.MAX_SAFE_INTEGER;
          const rb = rank.has(b) ? rank.get(b)! : Number.MAX_SAFE_INTEGER;
          return ra !== rb ? ra - rb : a.localeCompare(b);
        });
        const roots: ExplorerNode[] = [];
        for (const g of sortedGroups) {
          roots.push({
            kind: "connGroup",
            group: g,
            conns: this.sortConnsInGroup(grouped.get(g)!, g),
          });
        }
        for (const conn of this.sortConnsInGroup(ungrouped, "")) {
          roots.push({ kind: "connection", conn });
        }
        return roots;
      }
      if (node.kind === "connGroup") {
        return node.conns.map((conn) => ({ kind: "connection", conn }));
      }
      if (node.kind === "connection") {
        const { conn } = node;
        const connectFabric = this.connectNext.delete(conn.id);
        let denied = false;
        const dbs = await this.rpc.call<string[]>("list_databases", { profile: conn }).catch((error) => {
          if (conn.engine !== "power_bi") throw error;
          denied = /keychain|sign.in was cancel+ed/i.test(String(error));
          void vscode.window.showWarningMessage(`Semantic models unavailable for ${conn.name}. ${String(error)}`);
          return [] as string[];
        });
        const out: ExplorerNode[] = [];
        let inventory: ExplorerInventory<ObjectItem> = { items: [] };
        if (!denied && (conn.engine === "fabric" || conn.engine === "power_bi")) {
          try {
            inventory = await this.rpc.call<ExplorerInventory<ObjectItem>>("list_explorer_workspace_items", {
              profile: conn, databases: dbs, connectFabric,
            });
          } catch (error) {
            inventory.notice = String(error);
          }
          if (inventory.notice) out.push({ kind: "workspaceNotice", conn, notice: inventory.notice });
        }
        const workspace = fabricExplorerItems(conn.engine, dbs, inventory.items);
        const modelTargets = fabricModelProfiles(conn, inventory.workspace_id, workspace.items, inventory.model_identity);
        const userDb = (db: string) => !/^(master|tempdb|model|msdb)$/i.test(db);
        const primaryDb = (dbs.includes(conn.database) && userDb(conn.database) ? conn.database : dbs.find(userDb)) || dbs[0] || "";
        for (const folder of workspaceFolders(conn.engine, dbs, workspace.items, this.filterText, modelTargets)) {
          out.push({
            kind: "folder", conn, db: primaryDb, folderKind: folder.kind, label: folder.label,
            items: folder.items, models: folder.models, modelTargets, totalCount: folder.totalCount,
          });
        }
        if (conn.engine !== "power_bi") {
          for (const db of dbs) {
            const info = workspace.byDatabase.get(db);
            out.push({ kind: "database", conn, db, fabricLabel: info?.label, detail: info?.detail });
          }
        }
        return out;
      }
      if (node.kind === "database") {
        const objs = await this.loadObjectsCached(node.conn, node.db);
        const matchesFilter = (o: ObjectItem) => {
          if (!this.filterText) return true;
          const fq = `${o.schema}.${o.name}`.toLowerCase();
          return fq.includes(this.filterText) || o.name.toLowerCase().includes(this.filterText);
        };
        const allTables = objs.filter((o) => o.kind === "TABLE");
        const allViews = objs.filter((o) => o.kind === "VIEW");
        const allRoutines = objs.filter((o) => o.kind === "PROCEDURE" || o.kind === "FUNCTION");
        const allCalcGroups = objs.filter((o) => o.kind === "CALC_GROUP");
        const allNotebooks = objs.filter((o) => o.kind === "NOTEBOOK");
        const allPipelines = objs.filter((o) => o.kind === "PIPELINE");
        const tables = allTables.filter(matchesFilter);
        const views = allViews.filter(matchesFilter);
        const routines = allRoutines.filter(matchesFilter);
        const calcGroups = allCalcGroups.filter(matchesFilter);
        const notebooks = allNotebooks.filter(matchesFilter);
        const pipelines = allPipelines.filter(matchesFilter);

        const folders: ExplorerNode[] = [];
        if (tables.length > 0) {
          folders.push({
            kind: "folder",
            conn: node.conn,
            db: node.db,
            folderKind: "TABLE",
            items: tables,
            totalCount: allTables.length,
          });
        }
        if (views.length > 0) {
          folders.push({
            kind: "folder",
            conn: node.conn,
            db: node.db,
            folderKind: "VIEW",
            items: views,
            totalCount: allViews.length,
          });
        }
        if (notebooks.length > 0) {
          folders.push({
            kind: "folder",
            conn: node.conn,
            db: node.db,
            folderKind: "NOTEBOOK",
            items: notebooks,
            totalCount: allNotebooks.length,
          });
        }
        if (pipelines.length > 0) {
          folders.push({
            kind: "folder",
            conn: node.conn,
            db: node.db,
            folderKind: "PIPELINE",
            items: pipelines,
            totalCount: allPipelines.length,
          });
        }
        if (routines.length > 0) {
          folders.push({
            kind: "folder",
            conn: node.conn,
            db: node.db,
            folderKind: "ROUTINE",
            items: routines,
            totalCount: allRoutines.length,
          });
        }
        if (calcGroups.length > 0) {
          folders.push({
            kind: "folder",
            conn: node.conn,
            db: node.db,
            folderKind: "CALC_GROUP",
            items: calcGroups,
            totalCount: allCalcGroups.length,
          });
        }
        if (!folders.length) folders.push({ kind: "catalogEmpty", total: objs.length, filter: this.filterText });
        return folders;
      }
      if (node.kind === "folder") {
        return [
          ...(node.models ?? []).map(db => ({ kind: "database" as const, conn: node.conn, db })),
          ...node.items.map((obj): ExplorerNode => {
            const target = obj.item_id && node.modelTargets?.get(obj.item_id);
            return target ? { kind: "database", conn: target, db: obj.name }
              : { kind: "object", conn: node.conn, db: node.db, obj };
          }),
        ];
      }
      if (node.kind === "object") {
        if (node.obj.item_id) return [];
        const cols = await this.loadColumnsCached(node.conn, node.db, node.obj.schema, node.obj.name);
        return cols.map((col) => ({
          kind: "column",
          conn: node.conn,
          db: node.db,
          obj: node.obj,
          col,
        }));
      }
    } catch (err) {
      const errMsg = err instanceof Error ? err.message : String(err);
      const isAuthErr =
        /sso token|sso session|aws sso login|token expired|expired token|expiredtoken|token has expired|has been expired|requestexpired|missing or expired|unauthorized|http 401|invalid_grant|invalid_token|interaction_required|login_required|aadsts|re-authenticate|sign in again|session expired|390114/i.test(
          errMsg
        );
      const errConn =
        node && "conn" in node ? (node as { conn: ConnectionProfile }).conn : null;
      if (isAuthErr && errConn) {
        void vscode.window
          .showErrorMessage(`Streamline Explorer: ${errMsg}`, `Sign In to ${errConn.name} & Retry`)
          .then(async (choice) => {
            if (!choice) return;
            try {
              const msg = await vscode.window.withProgress(
                {
                  location: vscode.ProgressLocation.Notification,
                  title: `Signing in to ${errConn.name}...`,
                },
                () => this.rpc.call<string>("reauthenticate_connection", { profile: errConn })
              );
              vscode.window.showInformationMessage(msg);
              this.refresh(true);
            } catch (reErr) {
              vscode.window.showErrorMessage(`Sign-in failed: ${String(reErr)}`);
            }
          });
      } else {
        vscode.window.showErrorMessage(`Streamline Explorer: ${errMsg}`);
      }
    }
    return [];
  }
}
