// Pure TypeScript shared by the desktop and extension. Keep this module free of VS Code APIs.
interface QueryConnection {
  id: string;
  engine: string;
  catalog?: string;
  project_id?: string;
}

interface QueryObject {
  schema: string;
  name: string;
  kind: string;
}

export interface SqlOrigin {
  connection_id: string;
  database: string;
  schema: string;
  name: string;
}

interface CatalogNode {
  sql_reference_only?: boolean;
  sql_origin?: SqlOrigin;
  label: string;
  stage: string;
  engine: string;
}

export function sqlPreviewTarget<T extends QueryConnection>(node: CatalogNode, connections: readonly T[]) {
  const origin = node.sql_origin;
  if (node.sql_reference_only || !origin?.connection_id || !origin.name || (node.stage !== "sql_table" && node.stage !== "sql_view")) return null;
  const matches = connections.filter(
    c => c.id === origin.connection_id && c.engine === node.engine && c.engine !== "power_bi"
  );
  if (matches.length !== 1) return null;
  const conn = matches[0];
  const obj = { schema: origin.schema, name: origin.name, kind: node.stage === "sql_view" ? "VIEW" : "TABLE" };
  return { conn, db: origin.database, sql: buildSelectTopSql(conn, origin.database, obj, 100) };
}

function quoteDouble(s: string): string {
  return `"${s.replace(/"/g, '""')}"`;
}

function quoteBracket(s: string): string {
  return `[${s.replace(/\]/g, "]]")}]`;
}

function quoteBacktick(s: string): string {
  return `\`${s.replace(/`/g, "``")}\``;
}

function quoteBigQueryParts(parts: string[]): string {
  const safe = parts.filter(Boolean).map((p) => p.replace(/[`\r\n]/g, ""));
  return `\`${safe.join(".")}\``;
}

export function quoteObject(conn: QueryConnection, db: string, obj: QueryObject): string {
  switch (conn.engine) {
    case "athena":
      return `${quoteDouble(db || obj.schema)}.${quoteDouble(obj.name)}`;
    case "snowflake":
      return `${quoteDouble(db)}.${quoteDouble(obj.schema)}.${quoteDouble(obj.name)}`;
    case "databricks":
      return conn.catalog
        ? `${quoteBacktick(String(conn.catalog))}.${quoteBacktick(db)}.${quoteBacktick(obj.name)}`
        : `${quoteBacktick(db)}.${quoteBacktick(obj.name)}`;
    case "bigquery":
      return quoteBigQueryParts([String(conn.project_id || ""), db, obj.name]);
    case "postgres":
    case "duckdb":
    case "trino":
      return obj.schema
        ? `${quoteDouble(obj.schema)}.${quoteDouble(obj.name)}`
        : quoteDouble(obj.name);
    case "mysql":
    case "clickhouse":
      return `${quoteBacktick(db || obj.schema)}.${quoteBacktick(obj.name)}`;
    case "sqlite":
      return quoteDouble(obj.name);
    case "power_bi":
      return obj.kind === "FUNCTION"
        ? `[${obj.name.replace(/\]/g, "]]")}]`
        : `'${obj.name.replace(/'/g, "''")}'`;
    default:
      return obj.schema
        ? `${quoteBracket(obj.schema)}.${quoteBracket(obj.name)}`
        : quoteBracket(obj.name);
  }
}

export function buildSelectTopSql(
  conn: QueryConnection,
  db: string,
  obj: QueryObject,
  limit: number
): string {
  const target = quoteObject(conn, db, obj);
  if (conn.engine === "power_bi") {
    return `EVALUATE\nTOPN(${limit}, ${target})\n`;
  }
  return conn.engine === "fabric" || conn.engine === "sql_server"
    ? `SELECT TOP ${limit} *\nFROM ${target};\n`
    : `SELECT *\nFROM ${target}\nLIMIT ${limit};\n`;
}
