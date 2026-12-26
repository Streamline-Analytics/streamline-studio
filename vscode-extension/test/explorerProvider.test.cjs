const test = require("node:test");
const assert = require("node:assert/strict");
const Module = require("node:module");

// Exercise the actual tree provider without starting a VS Code extension host.
const vscode = {
  EventEmitter: class { fire() {} },
  TreeItem: class { constructor(label, state) { this.label = label; this.collapsibleState = state; } },
  TreeItemCollapsibleState: { None: 0, Collapsed: 1, Expanded: 2 },
  ThemeIcon: class {},
  window: { showQuickPick: async rows => rows[1] },
};
const previous = Module._load;
let StreamlineExplorerProvider;
try {
  Module._load = (id, ...rest) => id === "vscode" ? vscode : previous.call(Module, id, ...rest);
  ({ StreamlineExplorerProvider } = require("../dist/explorer"));
} finally {
  Module._load = previous;
}

const conn = { id: "mock", name: "Demo", database: "", engine: "power_bi", auth_mode: "entra_sso" };
const item = (name, item_type) => ({ schema: "Demo", name, item_type, kind: "FABRIC_ITEM" });

test("Power BI models still expand after an inventory failure and a retry requests Fabric only once", async () => {
  const attempts = [];
  const provider = new StreamlineExplorerProvider({
    async call(method, args) {
      if (method === "list_databases") return ["Sales"];
      if (method === "list_explorer_workspace_items") {
        attempts.push(args.connectFabric);
        if (attempts.length === 1) throw new Error("HTTP 403");
        return { items: [item("Sales", "SemanticModel"), item("Sales", "Report")] };
      }
      throw new Error(method);
    },
  });
  const node = { kind: "connection", conn };
  const [notice, folder] = await provider.getChildren(node);
  assert.equal(provider.getTreeItem(notice).label, "Connect Fabric");
  assert.equal(provider.getTreeItem(folder).label, "Semantic Models (1)");
  assert.equal(provider.getTreeItem(folder).collapsibleState, 2);
  assert.deepEqual(await provider.getChildren(folder), [{ kind: "database", conn, db: "Sales" }]);
  await provider.resolveWorkspace(conn, notice.notice);
  const rows = await provider.getChildren(node);
  assert.deepEqual(rows.map(row => provider.getTreeItem(row).label), ["Reports (1)", "Semantic Models (1)"]);
  await provider.getChildren(node);
  assert.deepEqual(attempts, [false, true, false]);
});

test("workspace picker uses IDs even with duplicate labels and rejects a stale connection", async () => {
  const sql = { ...conn, engine: "fabric" };
  let saved;
  let latest = sql;
  const provider = new StreamlineExplorerProvider({
    async call(method, args) {
      if (method === "list_fabric_workspace_choices") return ["one", "two"].map(id => ({ id, display_name: "Same" }));
      if (method === "get_connections") return [latest];
      if (method === "save_connection") { saved = args.profile; return; }
      if (method === "list_databases") return ["Lake"];
      if (method === "list_explorer_workspace_items") return { items: [item("Lake", "Lakehouse"), item("Lake", "SQLEndpoint")] };
      throw new Error(method);
    },
  });
  const title = "Choose a workspace in Edit Connection.";
  await provider.resolveWorkspace(sql, title);
  assert.deepEqual(saved, { ...sql, warehouse: "two" });
  const rows = await provider.getChildren({ kind: "connection", conn: saved });
  assert.equal(rows.length, 1);
  assert.equal(provider.getTreeItem(rows[0]).description, "Lakehouse");
  saved = null;
  latest = { ...sql, host: "changed.invalid" };
  await assert.rejects(provider.resolveWorkspace(sql, title), /connection changed/);
  assert.equal(saved, null);
});

test("Fabric semantic models use Power BI commands, filter scopes, and independent cache keys", async () => {
  const ws = "00000000-0000-4000-8000-000000000001";
  const id = "00000000-0000-4000-8000-000000000002";
  const sql = { ...conn, engine: "fabric", auth_mode: "azure_cli", group: "North", ssh_enabled: true, host: "sql.invalid" };
  const objectRequests = [];
  const provider = new StreamlineExplorerProvider({
    async call(method, args) {
      if (method === "list_databases") return ["Sales"];
      if (method === "list_explorer_workspace_items") return { workspace_id: ws,
        items: [{ ...item("Sales", "SemanticModel"), item_id: id }, item("Sales", "Lakehouse"), item("Sales", "SQLEndpoint")] };
      if (method === "list_objects") {
        objectRequests.push(args);
        return [{ schema: "Demo", name: "Amount", kind: args.profile.engine === "power_bi" ? "FUNCTION" : "TABLE" }];
      }
      throw new Error(method);
    },
  });
  const parent = { kind: "connection", conn: sql };
  const [folder, database] = await provider.getChildren(parent);
  const [model] = await provider.getChildren(folder);
  assert.equal(provider.getTreeItem(model).contextValue, "database.power_bi");
  assert.equal(provider.getTreeItem(database).contextValue, "database");
  assert.equal(model.conn.host, ws);
  assert.equal(model.conn.warehouse, ws);
  assert.equal(model.conn.catalog, id);
  assert.equal(model.conn.auth_mode, "azure_cli");
  assert.equal(model.conn.ssh_enabled, undefined);
  assert.equal(model.conn.id, sql.id + ":model:" + ws + ":" + id);
  assert.equal((await provider.getChildren(model))[0].folderKind, "ROUTINE");
  assert.equal((await provider.getChildren(database))[0].folderKind, "TABLE");
  assert.deepEqual(objectRequests.map(x => x.profile.engine), ["power_bi", "fabric"]);
  provider.setFilter("missing");
  assert.equal((await provider.getChildren(parent))[0].label, "Semantic Models");
  const [empty] = await provider.getChildren(model);
  assert.equal(provider.getTreeItem(empty).label, "No matches (0/1)");
  assert.equal(provider.getTreeItem(empty).command.command, "streamline.clearExplorerFilter");
});
