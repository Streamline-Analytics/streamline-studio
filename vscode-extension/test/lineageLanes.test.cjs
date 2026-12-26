const assert = require("node:assert/strict");
const test = require("node:test");
const { dependencyRanks, lineageLanes } = require("../dist/lineageLanes.js");

const table = (id, db) => ({ id, stage: "sql_table", sql_database: db, subtitle: "FABRIC · Bronze.dbo" });
const code = id => ({ id, stage: "upstream_code" });
const edge = (from_id, to_id, edge_type) => ({ from_id, to_id, edge_type });
const ids = lanes => lanes.map(l => l.nodes.map(n => n.id).sort());

test("shared workspace, dotted database and unresolved references never borrow a Bronze header", () => {
  const nodes = [
    ...Array.from({ length: 20 }, (_, i) => table("b" + i, "Bronze")),
    { ...table("s", "Bronze"), sql_origin: { database: "Silver.main", connection_id: "same" } },
    table("u"), table("t", "silver.MAIN"),
  ];
  const lanes = lineageLanes(nodes, []);
  assert.deepEqual(lanes.map(l => l.label), ["BRONZE · TABLES", "SILVER.MAIN · TABLES", "TABLES · DB UNSPECIFIED"]);
  assert.deepEqual(ids(lanes).slice(1), [["s", "t"], ["u"]]);
  assert.equal(new Set(lanes.map(l => l.key)).size, lanes.length);
  assert.equal(lanes[0].nodes.length, 20);
});

test("dependencies win over tier names, while inference, maintenance and FKs cannot move a lane", () => {
  const nodes = [table("b", "Bronze"), code("n"), code("p"), table("s", "Silver")];
  const edges = [edge("s", "n", "code_reads_table"), edge("p", "n", "code_calls_code"), edge("n", "b", "code_writes_table")];
  const lanes = lineageLanes(nodes, edges);
  assert.deepEqual(ids(lanes), [["p"], ["s"], ["n"], ["b"]]);
  for (const type of ["sql_inferred", "code_maintains_table", "sql_fk", "visual_binding"]) {
    assert.deepEqual(ids(lineageLanes(nodes, [...edges, edge("b", "s", type)])), ids(lanes));
  }
});

test("collapse only genuine loops, preserve exits and handle self/missing edges", () => {
  const nodes = [code("x"), table("a", "Bronze"), code("y"), code("z"), table("b", "Silver")];
  const edges = [edge("a", "x", "code_reads_table"), edge("x", "y", "code_calls_code"),
    edge("y", "x", "code_calls_code"), edge("y", "z", "code_calls_code"), edge("z", "b", "code_writes_table"),
    edge("a", "a", "sql_lineage"), edge("outside", "x", "code_calls_code")];
  assert.deepEqual(ids(lineageLanes(nodes, edges)), [["a"], ["x", "y"], ["z"], ["b"]]);
  assert.deepEqual(ids(lineageLanes([...nodes].reverse(), [...edges].reverse())), [["a"], ["x", "y"], ["z"], ["b"]]);
  assert.equal(dependencyRanks(nodes, edges).get("b"), 3);
});

test("deep chains are stack safe, uncapped and independent of input order", () => {
  const nodes = Array.from({ length: 15001 }, (_, i) => code(String(i)));
  const edges = nodes.slice(1).map((n, i) => edge(nodes[i].id, n.id, "code_calls_code"));
  assert.equal(dependencyRanks(nodes, edges).get("15000"), 15000);
  const short = nodes.slice(0, 55).reverse();
  const lanes = lineageLanes(short, edges.slice(0, 54).reverse());
  assert.deepEqual(lanes.map(l => l.nodes[0].id), nodes.slice(0, 55).map(n => n.id));
  assert.equal(new Set(lanes.map(l => l.key)).size, 55);
});
