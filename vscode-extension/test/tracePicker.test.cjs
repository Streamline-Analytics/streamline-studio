const test = require("node:test");
const assert = require("node:assert/strict");
const Module = require("node:module");
const { fabricModelProfiles, modelForDatabase } = require("../dist/fabricModels");
const { isUpstreamSource, traceLimit, glueIssue } = require("../dist/traceSources");
const previous = Module._load;
let pickTraceDatabases;
const window = {};
try {
  Module._load = (id, ...rest) => id === "vscode" ? { window } : previous.call(Module, id, ...rest);
  ({ pickTraceDatabases } = require("../dist/tracePicker"));
} finally {
  Module._load = previous;
}

const conn = { id: "1", engine: "athena", database: "silver", name: "Reporting", auth_mode: "aws_sso" };
test("Glue picker can sign in and retry and offers even a single database explicitly", async () => {
  const calls = [];
  window.showWarningMessage = async (text, ...choices) => {
    assert.match(text, /Sign in to AWS/);
    assert.doesNotMatch(text, /example.invalid/);
    return choices.find(c => c.startsWith("Sign in"));
  };
  window.showQuickPick = async (items, options) => {
    assert.match(options.placeHolder, /Glue databases/);
    assert.deepEqual(items.map(x => x.label), ["bronze"]);
    return items;
  };
  const result = await pickTraceDatabases({
    async call(method, args) {
      assert.equal(args.profile, conn);
      calls.push(method);
      if (calls.length === 1) throw Error("Expired SSO at example.invalid");
      return ["bronze"];
    },
  }, conn, new Set());
  assert.deepEqual(calls, ["list_databases", "reauthenticate_connection", "list_databases"]);
  assert.deepEqual(result, ["bronze"]);
});

test("empty or forbidden Glue discovery cannot silently attach the saved default", async () => {
  const rpc = { call: async () => [] };
  window.showWarningMessage = async () => undefined;
  assert.equal(await pickTraceDatabases(rpc, conn, new Set()), undefined);
  window.showWarningMessage = async () => "Use saved database";
  window.showQuickPick = async rows => rows;
  assert.deepEqual(await pickTraceDatabases(rpc, conn, new Set()), ["silver"]);
  assert.equal(glueIssue(Error("403 forbidden")), "This role can’t list Glue databases.");
});

test("source order uses the database layer and catalog defaults include all Fabric and Athena objects", () => {
  assert.equal(isUpstreamSource("data_silver", "Bronze"), false);
  assert.equal(isUpstreamSource("data_bronze", "Silver"), true);
  assert.equal(traceLimit(["fabric", "athena"], false), 0);
  assert.equal(traceLimit(["postgres"], true), 0);
  assert.equal(traceLimit(["athena"], false), 0);
  assert.equal(traceLimit(["postgres"], false), 80);
});

test("Fabric models drop SQL credentials and unpin a dataset when changing models", () => {
  const id = "00000000-0000-4000-8000-000000000004";
  const ws = "00000000-0000-4000-8000-000000000003";
  const source = { engine: "fabric", id: "parent", name: "Demo", auth_mode: "access_token",
    username: "unused", access_token: "unused", password: "unused", ssh_enabled: true, ssh_password: "unused" };
  const item = { item_type: "Dataset", item_id: id, kind: "FABRIC_ITEM", name: "Model" };
  const model = fabricModelProfiles(source, ws, [item]).get(id);
  assert.equal(model.auth_mode, "entra_sso");
  assert.equal(model.access_token + model.password + model.username, "");
  assert.equal(model.ssh_enabled, undefined);
  assert.equal(model.ssh_password, undefined);
  assert.equal(modelForDatabase(model, "Model").catalog, id);
  assert.equal(modelForDatabase(model, "__ALL__").catalog, "");
  assert.equal(modelForDatabase(model, "Second").catalog, "");
  assert.equal(fabricModelProfiles(source, "not-a-guid", [item]).size, 0);
  assert.equal(fabricModelProfiles(source, ws, [{ ...item, item_type: "Report" }]).size, 0);
});

test("Fabric models use the Entra tenant that returned the inventory without changing the SQL login", () => {
  const ws = "00000000-0000-4000-8000-000000000001";
  const id = "00000000-0000-4000-8000-000000000002";
  const tenant = "00000000-0000-4000-8000-000000000003";
  const source = { id: "sql", name: "Demo", engine: "fabric", auth_mode: "entra_sso",
    username: "alias@example.invalid", tenant_id: "", ssh_enabled: true };
  const items = [{ kind: "FABRIC_ITEM", item_type: "SemanticModel", name: "Sales", item_id: id }];
  const identity = { tenant_id: tenant, username: "guest@example.invalid" };
  const model = fabricModelProfiles(source, ws, items, identity).get(id);
  assert.equal(model.tenant_id, tenant);
  assert.equal(model.username, identity.username);
  assert.equal(model.catalog, id);
  assert.equal(model.warehouse, ws);
  assert.equal(model.ssh_enabled, undefined);
  assert.equal(source.tenant_id, "");
  assert.equal(source.username, "alias@example.invalid");
  for (const auth_mode of ["azure_cli", "access_token"]) {
    const other = fabricModelProfiles({ ...source, auth_mode }, ws, items, identity).get(id);
    assert.equal(other.tenant_id, "");
    assert.notEqual(other.username, identity.username);
  }
});

test("measure actions stay in the traced workspace even after another connection is selected", () => {
  const { measureTarget } = require("../dist/measureTarget");
  const one = { id: "1", name: "A", engine: "power_bi", database: "Model", catalog: "original" };
  const two = { ...one, id: "2", name: "B" };
  const node = { label: "[Total]", metadata: ["Model: B / Revenue", "Table: Sales · 2026"] };
  const resolved = measureTarget(node, "All", [one, two]);
  assert.equal(resolved.targetPbiConn.id, "2");
  assert.equal(resolved.targetPbiConn.catalog, "");
  assert.equal(resolved.targetModel, "Revenue");
  assert.equal(resolved.tableName, "Sales · 2026");
  assert.equal(measureTarget(node, "All", [two, { ...one, name: "B" }]).targetPbiConn, null);
  assert.equal(measureTarget(node, "All", []).targetPbiConn, null);
});
