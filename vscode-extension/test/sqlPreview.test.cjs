const test = require("node:test");
const assert = require("node:assert/strict");
const { quoteObject, sqlPreviewTarget } = require("../dist/sqlPreview");

const east = { id: "east", engine: "fabric", database: "Sales" };
const west = { id: "west", engine: "fabric", database: "Sales" };
const node = {
  engine: "fabric",
  stage: "sql_view",
  label: "sales.Orders",
  sql_origin: { connection_id: "west", database: "Sales.Q1", schema: "sales", name: "Orders" },
};

test("lineage preview uses the original catalog, schema and raw object name", () => {
  const target = sqlPreviewTarget(node, [east, west]);
  assert.equal(target.conn, west);
  assert.equal(target.db, "Sales.Q1");
  assert.equal(target.sql, "SELECT TOP 100 *\nFROM [sales].[Orders];\n");
});

test("unresolved, deleted, ambiguous and mismatched sources cannot run", () => {
  assert.equal(sqlPreviewTarget({ ...node, sql_reference_only: true }, [east, west]), null);
  assert.equal(sqlPreviewTarget({ ...node, sql_origin: undefined }, [east, west]), null);
  assert.equal(sqlPreviewTarget(node, [east]), null);
  assert.equal(sqlPreviewTarget(node, [west, west]), null);
  assert.equal(sqlPreviewTarget(node, [{ ...west, engine: "postgres" }]), null);
  assert.equal(sqlPreviewTarget({ ...node, stage: "upstream_code" }, [west]), null);
});

test("identifier delimiters belong to the name on both desktop and VS Code", () => {
  const obj = { schema: "order]s", name: "Q1] sales", kind: "TABLE" };
  assert.equal(quoteObject(west, "Sales", obj), "[order]]s].[Q1]] sales]");
  assert.equal(quoteObject({ engine: "postgres" }, "", { ...obj, name: 'Q1" sales' }), '"order]s"."Q1"" sales"');
  assert.equal(quoteObject({ engine: "power_bi" }, "", { ...obj, name: "O'Brien" }), "'O''Brien'");
});
