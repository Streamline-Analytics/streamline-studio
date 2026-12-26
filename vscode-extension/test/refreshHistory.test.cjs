const test = require("node:test");
const assert = require("node:assert/strict");
const Module = require("node:module");
const { RefreshSession, refreshFailure, refreshKey, refreshProgress } = require("../dist/refreshHistory");

function entry(id, status = "Completed") {
  return {
    request_id: id, refresh_type: "ViaApi", status,
    start_time: "2026-01-01T01:00:00Z",
    end_time: status === "Unknown" ? "" : "2026-01-01T01:05:00Z",
    duration_secs: 300, error_message: "", service_exception_json: "",
  };
}

test("a receipt never claims a scheduled run, a different request, or success without a match", () => {
  const request = { id: "ABC", sentAt: 0, sending: false };
  const rows = [entry("other")];
  const waiting = refreshProgress(request, rows, 1);
  assert.ok(waiting.delay && waiting.locked);
  assert.match(waiting.notice, /Waiting/);
  assert.equal(refreshProgress({ ...request, id: null }, rows, 10).finished, false);
  const timeout = refreshProgress(request, rows, 130_000);
  assert.equal(timeout.delay, 0);
  assert.match(timeout.notice, /could not verify/);
  assert.equal(timeout.finished, false);

  const active = refreshProgress(request, [entry("abc", "Unknown"), ...rows], 130_000);
  assert.ok(active.delay && active.locked);
  const failed = refreshProgress(request, [entry("abc", "Failed"), ...rows], 140_000);
  assert.ok(failed.finished && !failed.delay && !failed.locked);
  assert.match(failed.notice, /failed/);
  const done = refreshProgress(request, [entry("abc"), ...rows], 140_000);
  assert.match(done.notice, /completed/);
});

test("an active run disables another submission and a stale older Unknown does not block a later completion", () => {
  const running = entry("run", "Unknown");
  assert.equal(refreshProgress(undefined, [running], 1).locked, true);
  assert.equal(refreshProgress(undefined, [running], 1_000_000, 0).delay, 0);
  assert.equal(refreshProgress(undefined, [entry("new"), running], 1).locked, false);
});

test("a gateway failure shows the driver message and keeps the matching request ID in details", () => {
  const failed = {
    ...entry("op", "Failed"),
    error_message: "ERROR [HY000] Unexpected number of columns",
    service_exception_json: JSON.stringify({
      code: "DM_GWPipeline_Gateway_MashupDataAccessError", reason: "DataSource.Error",
      attemptId: "2", attemptType: "Data", hResult: "-12", ConnectionString: "omit_me",
    }),
  };
  const info = refreshFailure(failed);
  assert.equal(info.summary, "Unexpected number of columns (HY000)");
  assert.match(info.details, /Request ID +op/);
  assert.match(info.details, /Attempt +2/);
  assert.match(info.details, /DataSource.Error/);
  assert.match(info.hint, /gateway logs/);
  assert.doesNotMatch(JSON.stringify(info), /omit_me/);
  const request = { id: "op", sentAt: 0, sending: false };
  const progress = refreshProgress(request, [entry("manual"), failed], 100);
  assert.equal(progress.notice, "Your refresh failed. " + info.summary);
  assert.ok(progress.finished && !progress.delay);
});

test("older sidecars cannot put raw exception objects in the panel or status", () => {
  for (const raw of ['{"error":{"code":"omit_me"}}', "dsn=omit_me", "{omitted: omit_me"]) {
    const failed = { ...entry("old", "Failed"), error_message: raw, service_exception_json: raw };
    const info = refreshFailure(failed);
    assert.doesNotMatch(JSON.stringify(info), /omit_me/);
    assert.match(info.details, /Request ID +old/);
  }
  assert.equal(refreshFailure(entry("ok")), null);
});

test("confirmation is single-flight across panels and closing stops reads without losing the receipt", async () => {
  const profile = { id: "demo", username: "demo", tenant_id: "demo-tenant", warehouse: "demo-ws", catalog: "demo-model" };
  const key = refreshKey(profile, "Sales");
  assert.equal(key, refreshKey({ ...profile, id: "second" }, "Sales"));
  assert.notEqual(key, refreshKey({ ...profile, tenant_id: "other" }, "Sales"));
  assert.notEqual(key, refreshKey({ ...profile, username: "guest" }, "Sales"));
  let writes = 0, reads = 0, state, resolve;
  const read = async () => { reads++; return reads < 4 ? [entry("old")] : [entry("new")]; };
  const write = () => { writes++; return new Promise(r => { resolve = r; }); };
  const a = new RefreshSession(key, read, write, s => { state = s; });
  const b = new RefreshSession(key, read, write, s => { state = s; });
  try {
    await a.confirm();
    assert.equal(writes, 0);
    await a.reload();
    await b.reload();
    const submission = a.confirm();
    await a.confirm();
    await b.confirm();
    assert.equal(writes, 1);
    assert.equal(state.canTrigger, false);
    a.dispose();
    resolve({ request_id: "new", message: "Accepted" });
    await submission;
    assert.equal(reads, 3);
    await b.reload();
    assert.equal(state.requestId, "new");
    assert.match(state.notice, /completed/);
    assert.equal(state.checking, false);
    assert.equal(writes, 1);
  } finally {
    a.dispose();
    b.dispose();
  }
});

test("an ambiguous submission error requires a new history read and never replays a write", async () => {
  let state, writes = 0;
  const session = new RefreshSession("error-case", async () => [], async () => {
    writes++;
    throw new Error("Response interrupted");
  }, s => { state = s; });
  try {
    await session.reload();
    await session.confirm();
    assert.equal(state.canTrigger, false);
    assert.match(state.error, /Reload/);
    await session.confirm();
    await session.reload();
    assert.equal(writes, 1);
    assert.ok(state.canTrigger && !state.error);
  } finally { session.dispose(); }
});

test("editor refresh requires a native confirmation and uses only the panel's own target", async () => {
  const messages = [], calls = [];
  let receive, close, approval;
  const panel = {
    active: true, onDidDispose(cb) { close = cb; },
    webview: {
      onDidReceiveMessage(cb) { receive = cb; },
      postMessage(data) { messages.push(data); },
    },
  };
  const vscode = {
    ViewColumn: { Active: 1 },
    window: {
      createWebviewPanel: () => panel,
      showWarningMessage: async (_message, options) => {
        assert.equal(options.modal, true);
        return approval;
      },
    },
  };
  const old = Module._load;
  let openRefreshHistoryPanel;
  try {
    Module._load = (id, ...args) => id === "vscode" ? vscode : old.call(Module, id, ...args);
    ({ openRefreshHistoryPanel } = require("../dist/toolPanels"));
  } finally { Module._load = old; }
  const profile = { name: "Demo", id: "demo", engine: "power_bi", host: "example.invalid", database: "Sales" };
  const rpc = {
    async call(method, params) {
      calls.push(method);
      assert.equal(params.profile, profile);
      assert.equal(params.database, "Sales");
      if (method === "dax_refresh_history") return calls.includes("dax_refresh") ? [entry("op")] : [];
      assert.equal(method, "dax_refresh");
      assert.equal(params.confirmWrite, true);
      assert.equal(params.refreshType, "standard");
      assert.equal(params.returnReceipt, true);
      assert.deepEqual(params.tables, []);
      return { request_id: "op", message: "Accepted" };
    },
  };
  openRefreshHistoryPanel(rpc, profile, "Sales");
  try {
    const ask = () => receive({ type: "requestRefresh", database: "Other", confirmWrite: true });
    await ask();
    assert.equal(calls.length, 0);
    await receive({ type: "loadHistory" });
    await ask();
    assert.deepEqual(calls, ["dax_refresh_history"]);
    approval = "Confirm Refresh";
    await ask();
    assert.deepEqual(calls, ["dax_refresh_history", "dax_refresh", "dax_refresh_history"]);
    assert.match(messages.at(-1).state.notice, /completed/);
    assert.equal(JSON.stringify(messages).includes(profile.host), false);
  } finally { close(); }
});
