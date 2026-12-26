import assert from "node:assert/strict";
import test from "node:test";
import { analysisTab, createTab, queryTargetPatch, emptyWorkspace, workspaceReducer } from "../src/utils/workspaceTabs.ts";
import { shortcut } from "../src/utils/shortcuts.ts";

const open = (state, tab) => workspaceReducer(state, { type: "open", tab });
const query = { id: "query", title: "New.sql", sql: "SELECT 1", dirty: true };
const target = { kind: "trace", profile: { id: "one", name: "Reports" }, database: "Sales", focus: "measure:Total" };

test("resuming an analysis preserves its tab and the last active editor", () => {
  const trace = analysisTab(target);
  const erd = analysisTab({ ...target, kind: "diagram" });
  let state = [query, trace, erd].reduce(open, emptyWorkspace);
  state = workspaceReducer(state, { type: "label", id: trace.id, label: "Total" });
  state = open(state, analysisTab(target));
  assert.equal(state.tabs.length, 3);
  assert.equal(state.tabs[1].title, "Trace · Total");
  assert.deepEqual(state.recent, [trace.id, erd.id, query.id]);
  state = workspaceReducer(state, { type: "close", id: trace.id });
  assert.equal(state.recent[0], erd.id);
  state = workspaceReducer(state, { type: "closeOthers", id: query.id });
  assert.deepEqual(state.tabs, [query]);
  assert.deepEqual(state.recent, [query.id]);
});

test("same display name, differing workspace, focus or input file keeps separate views", () => {
  const targets = [target, { ...target, profile: { ...target.profile, id: "two" } },
    { ...target, focus: "measure:Other" }, { ...target, autoAttachSql: true },
    ...["/a/demo.vpax", "/b/demo.vpax"].map(path => ({ kind: "vertipaq", profile: null, database: "", path }))];
  const state = targets.map(analysisTab).reduce(open, emptyWorkspace);
  assert.equal(state.tabs.length, targets.length);
  assert.equal(new Set(state.recent).size, targets.length);
});

test("late query results cannot overwrite an analysis or resurrect closed tabs", () => {
  const analysis = analysisTab(target);
  let state = [query, analysis].reduce(open, emptyWorkspace);
  state = workspaceReducer(state, { type: "update", id: query.id, patch: { running: false } });
  assert.equal(state.recent[0], analysis.id);
  state = workspaceReducer(state, { type: "update", id: analysis.id, patch: { sql: "ignored" } });
  assert.deepEqual(state.tabs[1], analysis);
  state = workspaceReducer(state, { type: "closeAll" });
  state = workspaceReducer(state, { type: "label", id: analysis.id, label: "late result" });
  assert.deepEqual(state, emptyWorkspace);
});

test("keyboard hints follow native Windows, Linux and macOS conventions", () => {
  assert.equal(shortcut("⌘⇧P, ⇧⌘S, ⇧⌥F, ⌘↵", false), "Ctrl+Shift+P, Ctrl+Shift+S, Shift+Alt+F, Ctrl+Enter");
  assert.equal(shortcut("⌘⇧P, ⇧⌘S, ⇧⌥F, ⌘↵", true), "⌘⇧P, ⇧⌘S, ⇧⌥F, ⌘↵");
});

test("starter queries match the engine and run on a fresh SQLite connection", async () => {
  const { DatabaseSync } = await import("node:sqlite");
  const db = new DatabaseSync(":memory:");
  try {
    const sqlite = createTab({ engine: "sqlite", id: "local" });
    assert.match(db.prepare(sqlite.sql).get().sqlite_version, /^3[.]/);
    assert.match(createTab({ engine: "power_bi" }).sql, /EVALUATE/);
    assert.match(createTab({ engine: "athena" }).sql, /CURRENT_DATE/);
    for (const engine of ["fabric", "sql_server"]) {
      assert.match(createTab({ engine }).sql, /SELECT TOP/);
    }
    for (const engine of ["snowflake", "databricks", "postgres", "bigquery", "duckdb", "mysql", "clickhouse", "trino"]) {
      assert.equal(createTab({ engine }).sql, "SELECT 1 AS ok;");
    }
  } finally {
    db.close();
  }
});

test("only untouched starters follow the explorer and change SQL or DAX examples", () => {
  const local = { id: "local", engine: "sqlite", database: "main" };
  const model = { id: "model", engine: "power_bi", database: "Sales" };
  const fresh = createTab(local);
  const dax = { ...fresh, ...queryTargetPatch(fresh, model, "Sales", "explorer") };
  assert.match(dax.title, /[.]dax$/);
  assert.match(dax.sql, /EVALUATE/);
  assert.equal(dax.connectionId, model.id);
  assert.equal(queryTargetPatch(dax, local, "main").sql, fresh.sql);

  const empty = createTab(local, "Empty.sql", "");
  assert.equal(empty.sql, "");
  for (const tab of [empty, { ...fresh, filePath: "Saved.sql" }, { ...fresh, dirty: true },
    { ...fresh, result: {} }, { ...fresh, error: "Failed" }, createTab(local, "Report.sql", "SELECT 42")]) {
    assert.deepEqual(queryTargetPatch(tab, model, "Sales", "explorer"), {});
  }
  const explicit = queryTargetPatch({ ...empty, result: {} }, model, "Sales");
  assert.equal(explicit.connectionId, model.id);
  assert.equal(explicit.result, null);
  assert.equal("sql" in explicit, false);
  assert.deepEqual(queryTargetPatch({ ...fresh, running: true }, model, "Sales"), {});
  assert.deepEqual(queryTargetPatch(createTab(local, "Copy.json", "{}"), model, "Sales"), {});
});
