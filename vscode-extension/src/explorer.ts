import * as vscode from "vscode";
import { ColumnItem, ConnectionProfile, ObjectItem, StreamlineRpcClient } from "./rpcClient";

export type ExplorerNode =
  | { kind: "connection"; conn: ConnectionProfile }
  | { kind: "database"; conn: ConnectionProfile; db: string }
  | { kind: "folder"; conn: ConnectionProfile; db: string; folderKind: "TABLE" | "VIEW" | "ROUTINE"; items: ObjectItem[] }
  | { kind: "object"; conn: ConnectionProfile; db: string; obj: ObjectItem }
  | { kind: "column"; col: ColumnItem };

export class StreamlineExplorerProvider implements vscode.TreeDataProvider<ExplorerNode> {
  private _onDidChangeTreeData = new vscode.EventEmitter<ExplorerNode | undefined | void>();
  readonly onDidChangeTreeData = this._onDidChangeTreeData.event;

  private connectionsCache: ConnectionProfile[] = [];

  constructor(private readonly rpc: StreamlineRpcClient) {}

  refresh(): void {
    this._onDidChangeTreeData.fire();
  }

  getCachedConnections(): ConnectionProfile[] {
    return this.connectionsCache;
  }

  getTreeItem(node: ExplorerNode): vscode.TreeItem {
    switch (node.kind) {
      case "connection": {
        const item = new vscode.TreeItem(
          node.conn.name,
          vscode.TreeItemCollapsibleState.Collapsed
        );
        item.description = node.conn.engine.toUpperCase();
        item.contextValue = "connection";
        item.iconPath = new vscode.ThemeIcon("database");
        return item;
      }
      case "database": {
        const item = new vscode.TreeItem(node.db, vscode.TreeItemCollapsibleState.Collapsed);
        item.contextValue = "database";
        item.iconPath = new vscode.ThemeIcon("server");
        return item;
      }
      case "folder": {
        const label =
          node.folderKind === "TABLE"
            ? "Tables"
            : node.folderKind === "VIEW"
            ? "Views"
            : "Programmability";
        const item = new vscode.TreeItem(
          `${label} (${node.items.length})`,
          vscode.TreeItemCollapsibleState.Collapsed
        );
        item.iconPath = new vscode.ThemeIcon("folder");
        return item;
      }
      case "object": {
        const label =
          node.obj.schema && node.obj.schema !== node.db
            ? `${node.obj.schema}.${node.obj.name}`
            : node.obj.name;
        const isRoutine = node.obj.kind === "PROCEDURE" || node.obj.kind === "FUNCTION";
        const item = new vscode.TreeItem(
          label,
          isRoutine
            ? vscode.TreeItemCollapsibleState.None
            : vscode.TreeItemCollapsibleState.Collapsed
        );
        item.contextValue = isRoutine ? "routine" : node.obj.kind.toLowerCase();
        item.iconPath = new vscode.ThemeIcon(
          node.obj.kind === "VIEW" ? "eye" : isRoutine ? "symbol-method" : "table"
        );
        return item;
      }
      case "column": {
        const item = new vscode.TreeItem(node.col.name, vscode.TreeItemCollapsibleState.None);
        item.description = `${node.col.data_type}${node.col.is_primary_key ? " PK" : ""}`;
        item.iconPath = new vscode.ThemeIcon(node.col.is_primary_key ? "key" : "symbol-field");
        return item;
      }
    }
  }

  async getChildren(node?: ExplorerNode): Promise<ExplorerNode[]> {
    try {
      if (!node) {
        this.connectionsCache = await this.rpc.call<ConnectionProfile[]>("get_connections");
        return this.connectionsCache.map((conn) => ({ kind: "connection", conn }));
      }
      if (node.kind === "connection") {
        const dbs = await this.rpc.call<string[]>("list_databases", { profile: node.conn });
        return dbs.map((db) => ({ kind: "database", conn: node.conn, db }));
      }
      if (node.kind === "database") {
        const objs = await this.rpc.call<ObjectItem[]>("list_objects", {
          profile: node.conn,
          database: node.db,
        });
        const tables = objs.filter((o) => o.kind === "TABLE");
        const views = objs.filter((o) => o.kind === "VIEW");
        const routines = objs.filter((o) => o.kind === "PROCEDURE" || o.kind === "FUNCTION");
        const folders: ExplorerNode[] = [];
        if (tables.length > 0) {
          folders.push({ kind: "folder", conn: node.conn, db: node.db, folderKind: "TABLE", items: tables });
        }
        if (views.length > 0) {
          folders.push({ kind: "folder", conn: node.conn, db: node.db, folderKind: "VIEW", items: views });
        }
        if (routines.length > 0) {
          folders.push({ kind: "folder", conn: node.conn, db: node.db, folderKind: "ROUTINE", items: routines });
        }
        return folders;
      }
      if (node.kind === "folder") {
        return node.items.map((obj) => ({ kind: "object", conn: node.conn, db: node.db, obj }));
      }
      if (node.kind === "object") {
        const cols = await this.rpc.call<ColumnItem[]>("list_columns", {
          profile: node.conn,
          database: node.db,
          schema: node.obj.schema,
          table: node.obj.name,
        });
        return cols.map((col) => ({ kind: "column", col }));
      }
    } catch (err) {
      vscode.window.showErrorMessage(`Streamline Explorer: ${err instanceof Error ? err.message : String(err)}`);
    }
    return [];
  }
}
