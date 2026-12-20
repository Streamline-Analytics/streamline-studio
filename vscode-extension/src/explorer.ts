import * as vscode from "vscode";
import { ColumnItem, ConnectionProfile, ObjectItem, StreamlineRpcClient } from "./rpcClient";

export type ExplorerNode =
  | { kind: "connGroup"; group: string; conns: ConnectionProfile[] }
  | { kind: "connection"; conn: ConnectionProfile }
  | { kind: "database"; conn: ConnectionProfile; db: string }
  | {
      kind: "folder";
      conn: ConnectionProfile;
      db: string;
      folderKind: "TABLE" | "VIEW" | "ROUTINE" | "CALC_GROUP" | "NOTEBOOK" | "PIPELINE";
      items: ObjectItem[];
      totalCount: number;
    }
  | { kind: "object"; conn: ConnectionProfile; db: string; obj: ObjectItem }
  | { kind: "column"; conn: ConnectionProfile; db: string; obj: ObjectItem; col: ColumnItem };

export class StreamlineExplorerProvider implements vscode.TreeDataProvider<ExplorerNode> {
  private _onDidChangeTreeData = new vscode.EventEmitter<ExplorerNode | undefined | void>();
  readonly onDidChangeTreeData = this._onDidChangeTreeData.event;

  private connectionsCache: ConnectionProfile[] = [];
  private objectsCache = new Map<string, ObjectItem[]>();
  private columnsCache = new Map<string, ColumnItem[]>();
  private filterText = "";

  constructor(private readonly rpc: StreamlineRpcClient) {}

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
      case "database": {
        const item = new vscode.TreeItem(node.db, vscode.TreeItemCollapsibleState.Collapsed);
        item.contextValue =
          node.conn.engine === "power_bi" ? "database.power_bi" : "database";
        item.tooltip =
          node.conn.engine === "power_bi"
            ? `Semantic Model: ${node.db} on ${node.conn.name}`
            : `Database: ${node.db} on ${node.conn.name}`;
        item.iconPath = new vscode.ThemeIcon("server");
        return item;
      }
      case "folder": {
        const label =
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
            : node.conn.engine === "power_bi"
            ? "Measures"
            : "Programmability";
        const countLabel =
          this.filterText && node.items.length !== node.totalCount
            ? `${node.items.length}/${node.totalCount}`
            : `${node.items.length}`;
        const item = new vscode.TreeItem(
          `${label} (${countLabel})`,
          this.filterText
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
        const isFabricCode = isNotebook || isPipeline;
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
        const grouped = new Map<string, ConnectionProfile[]>();
        const ungrouped: ConnectionProfile[] = [];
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
        const roots: ExplorerNode[] = [];
        for (const g of Array.from(grouped.keys()).sort((a, b) => a.localeCompare(b))) {
          roots.push({ kind: "connGroup", group: g, conns: grouped.get(g)! });
        }
        for (const conn of ungrouped) {
          roots.push({ kind: "connection", conn });
        }
        return roots;
      }
      if (node.kind === "connGroup") {
        return node.conns.map((conn) => ({ kind: "connection", conn }));
      }
      if (node.kind === "connection") {
        const dbs = await this.rpc.call<string[]>("list_databases", { profile: node.conn });
        const out: ExplorerNode[] = [];
        if (node.conn.engine === "fabric" || node.conn.engine === "power_bi") {
          try {
            const wsItems = await this.rpc.call<ObjectItem[]>("list_fabric_workspace_items", {
              profile: node.conn,
              databases: dbs,
            });
            const matchesFilter = (o: ObjectItem) => {
              if (!this.filterText) return true;
              const fq = `${o.schema}.${o.name}`.toLowerCase();
              return fq.includes(this.filterText) || o.name.toLowerCase().includes(this.filterText);
            };
            const primaryDb =
              (node.conn.database &&
              dbs.includes(node.conn.database) &&
              !/^(master|tempdb|model|msdb)$/i.test(node.conn.database)
                ? node.conn.database
                : dbs.find((d) => !/^(master|tempdb|model|msdb)$/i.test(d))) ||
              dbs[0] ||
              "";
            const allNotebooks = wsItems.filter((o) => o.kind === "NOTEBOOK");
            const allPipelines = wsItems.filter((o) => o.kind === "PIPELINE");
            const notebooks = allNotebooks.filter(matchesFilter);
            const pipelines = allPipelines.filter(matchesFilter);
            if (notebooks.length > 0) {
              out.push({
                kind: "folder",
                conn: node.conn,
                db: primaryDb,
                folderKind: "NOTEBOOK",
                items: notebooks,
                totalCount: allNotebooks.length,
              });
            }
            if (pipelines.length > 0) {
              out.push({
                kind: "folder",
                conn: node.conn,
                db: primaryDb,
                folderKind: "PIPELINE",
                items: pipelines,
                totalCount: allPipelines.length,
              });
            }
          } catch {
            // best-effort Fabric workspace notebooks & pipelines
          }
        }
        for (const db of dbs) {
          out.push({ kind: "database", conn: node.conn, db });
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
        return folders;
      }
      if (node.kind === "folder") {
        return node.items.map((obj) => ({ kind: "object", conn: node.conn, db: node.db, obj }));
      }
      if (node.kind === "object") {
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
      vscode.window.showErrorMessage(
        `Streamline Explorer: ${err instanceof Error ? err.message : String(err)}`
      );
    }
    return [];
  }
}
