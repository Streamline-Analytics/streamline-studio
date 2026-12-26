const assert = require("node:assert/strict");
const test = require("node:test");
const { fabricExplorerItems, workspaceFolders, workspaceAction } = require("../dist/fabricExplorer.js");
function item(name, item_type, kind = "FABRIC_ITEM") {
  return { name, item_type, kind, schema: "Demo", item_id: item_type + ":" + name };
}

test("fold only matching database objects and SQL endpoints, retaining every item ID", () => {
  const dbs = ["Lake", "master", "Finance"];
  const items = [item("lake", "Lakehouse"), item("LAKE", "SQLEndpoint"), item("Lake", "Report"),
    item("Finance", "SQLDatabase"), item("Finance", "Notebook", "NOTEBOOK"), item("master", "Warehouse")];
  const { items: rest, byDatabase } = fabricExplorerItems("fabric", dbs, items);
  assert.equal(byDatabase.get("Lake").detail, "Lakehouse · SQL endpoint");
  assert.equal(byDatabase.get("Finance").label, "SQL database");
  assert.deepEqual(rest.map(i => i.item_type), ["Report", "Notebook", "Warehouse"]);
  const all = rest.concat(...[...byDatabase.values()].map(g => g.items));
  assert.deepEqual(all.map(i => i.item_id).sort(), items.map(i => i.item_id).sort());
});

test("ambiguous, unknown, and unlisted catalogs remain visible", () => {
  const entries = [item("Same", "Warehouse"), item("Same", "Lakehouse"), item("Same", "SQLEndpoint"),
    item("Test", "Warehouse"), item("Master", "SemanticModel"), item("Test", "OtherType")];
  const { items, byDatabase } = fabricExplorerItems("fabric", ["Same", "Test", "test"], entries);
  assert.equal(byDatabase.size, 0);
  assert.deepEqual(items, entries);
  assert.deepEqual(fabricExplorerItems("power_bi", [], entries).items, entries);
});

test("models keep their actions in one folder alongside typed reports, ML and code", () => {
  const dbs = ["Model"];
  const inventory = [item("Model", "SemanticModel"), item("Extra", "Dataset"), item("Model", "Report"),
    item("ML training", "Notebook", "NOTEBOOK"), item("ML", "MLNotebook"), item("Forecast", "MLModel"),
    item("Copy", "CopyJob", "COPY_JOB"), item("Load", "DataPipeline", "PIPELINE"), item("New", "NewWorkload")];
  const { items } = fabricExplorerItems("power_bi", dbs, inventory);
  const folders = workspaceFolders("power_bi", dbs, items);
  assert.deepEqual(folders.map(f => f.label), ["Copy Jobs", "Data Pipelines", "Notebooks", "Reports", "Semantic Models", "ML Models", "ML Notebooks", "New Workload"]);
  const models = folders.find(f => f.label === "Semantic Models");
  assert.deepEqual(models.models, dbs);
  assert.deepEqual(models.items.map(o => o.name), ["Extra"]);
  assert.equal(models.totalCount, 2);
  assert.deepEqual(workspaceFolders("power_bi", dbs, [])[0].models, dbs);
  assert.deepEqual(workspaceFolders("fabric", [], items, "forecast").map(f => f.label), ["ML Models"]);
});

test("an ambiguous SQL workspace offers a picker, while connecting Fabric is explicit", () => {
  assert.equal(workspaceAction("fabric", "entra_sso", "Choose the Fabric workspace in Edit Connection."), "Choose workspace");
  assert.equal(workspaceAction("power_bi", "entra_sso", "HTTP 404"), "Connect Fabric");
  assert.equal(workspaceAction("power_bi", "azure_cli", "HTTP 404"), "Retry Fabric");
});
