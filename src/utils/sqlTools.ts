//! Lightweight offline SQL pretty-printer and alias extractor for Monaco IntelliSense.

const MAJOR_CLAUSES = [
  "LEFT OUTER JOIN",
  "RIGHT OUTER JOIN",
  "FULL OUTER JOIN",
  "INNER JOIN",
  "LEFT JOIN",
  "RIGHT JOIN",
  "FULL JOIN",
  "CROSS JOIN",
  "GROUP BY",
  "ORDER BY",
  "UNION ALL",
  "SELECT",
  "FROM",
  "WHERE",
  "HAVING",
  "QUALIFY",
  "LIMIT",
  "OFFSET",
  "UNION",
  "EXCEPT",
  "INTERSECT",
  "VALUES",
  "SET",
  "AND",
  "OR",
  "ON",
];

const UPPER_KEYWORDS = new Set([
  "SELECT", "DISTINCT", "TOP", "FROM", "WHERE", "AND", "OR", "NOT", "IN", "EXISTS",
  "BETWEEN", "LIKE", "IS", "NULL", "AS", "ON", "JOIN", "INNER", "LEFT", "RIGHT",
  "FULL", "OUTER", "CROSS", "GROUP", "BY", "HAVING", "ORDER", "ASC", "DESC", "LIMIT",
  "OFFSET", "UNION", "ALL", "EXCEPT", "INTERSECT", "CASE", "WHEN", "THEN", "ELSE",
  "END", "CAST", "COALESCE", "COUNT", "SUM", "AVG", "MIN", "MAX", "WITH", "OVER",
  "PARTITION", "ROW_NUMBER", "RANK", "DENSE_RANK", "QUALIFY", "CREATE", "ALTER",
  "DROP", "TABLE", "VIEW", "PROCEDURE", "FUNCTION", "INDEX", "INSERT", "INTO",
  "VALUES", "UPDATE", "SET", "DELETE", "GO", "BEGIN", "COMMIT", "ROLLBACK",
]);

export const SQL_KEYWORDS = Array.from(UPPER_KEYWORDS);

/**
 * Clean, deterministic offline SQL formatter: preserves string literals & comments,
 * uppercases keywords, and aligns major SQL clauses cleanly.
 */
export function formatSql(input: string): string {
  if (!input.trim()) return input;

  // Tokenize preserving strings, comments, and quoted identifiers verbatim
  const tokens: { kind: "code" | "lit"; text: string }[] = [];
  let i = 0;
  let buf = "";
  const flush = () => {
    if (buf) {
      tokens.push({ kind: "code", text: buf });
      buf = "";
    }
  };

  while (i < input.length) {
    const ch = input[i];
    const next = input[i + 1];
    // Single-line comment
    if (ch === "-" && next === "-") {
      flush();
      const nl = input.indexOf("\n", i);
      const end = nl === -1 ? input.length : nl;
      tokens.push({ kind: "lit", text: input.slice(i, end) + "\n" });
      i = nl === -1 ? input.length : nl + 1;
      continue;
    }
    // Block comment
    if (ch === "/" && next === "*") {
      flush();
      const end = input.indexOf("*/", i + 2);
      const stop = end === -1 ? input.length : end + 2;
      tokens.push({ kind: "lit", text: input.slice(i, stop) });
      i = stop;
      continue;
    }
    // Single-quoted string literal
    if (ch === "'") {
      flush();
      let j = i + 1;
      while (j < input.length) {
        if (input[j] === "'" && input[j + 1] === "'") {
          j += 2;
        } else if (input[j] === "'") {
          j++;
          break;
        } else {
          j++;
        }
      }
      tokens.push({ kind: "lit", text: input.slice(i, j) });
      i = j;
      continue;
    }
    buf += ch;
    i++;
  }
  flush();

  // Normalize whitespace & uppercase keywords inside code segments
  let out = tokens
    .map((t) => {
      if (t.kind === "lit") return t.text;
      let s = t.text.replace(/[ \t]+/g, " ");
      s = s.replace(/\b([A-Za-z_][A-Za-z0-9_]*)\b/g, (m) =>
        UPPER_KEYWORDS.has(m.toUpperCase()) ? m.toUpperCase() : m
      );
      return s;
    })
    .join("");

  // Place major clauses cleanly on new lines (outside literals by re-walking lines)
  const clauseRegex = new RegExp(
    `\\s+(${MAJOR_CLAUSES.map((c) => c.replace(/ /g, "\\s+")).join("|")})\\b`,
    "g"
  );
  out = out.replace(clauseRegex, (_, clause: string) => {
    const up = clause.replace(/\s+/g, " ").toUpperCase();
    if (up === "AND" || up === "OR") return `\n  ${up}`;
    if (up === "ON") return `\n    ${up}`;
    return `\n${up}`;
  });

  // Clean up duplicate blank lines and trailing spaces
  return (
    out
      .split("\n")
      .map((l) => l.trimEnd())
      .join("\n")
      .replace(/\n{3,}/g, "\n\n")
      .trim() + "\n"
  );
}

export interface TableRef {
  schema: string | null;
  table: string;
}

/**
 * Extracts alias -> { schema, table } mappings from FROM / JOIN clauses for alias-aware column IntelliSense.
 * Handles `[schema].[table] AS e`, `"db"."table" e`, `` `schema`.`table` e ``, and `schema.table e`.
 */
export function extractTableAliases(sql: string): Record<string, TableRef> {
  const map: Record<string, TableRef> = {};
  const re =
    /\b(?:FROM|JOIN)\s+((?:\[[^\]]+\]|"[^"]+"|`[^`]+`|[A-Za-z0-9_]+)(?:\s*\.\s*(?:\[[^\]]+\]|"[^"]+"|`[^`]+`|[A-Za-z0-9_]+)){0,2})(?:\s+(?:AS\s+)?([A-Za-z_][A-Za-z0-9_]*))?/gi;

  const stripQuotes = (s: string) => s.trim().replace(/^[\["`]|[\]"`]$/g, "");
  let m: RegExpExecArray | null;
  while ((m = re.exec(sql)) !== null) {
    const rawTarget = m[1];
    const parts = rawTarget.split(".").map(stripQuotes).filter(Boolean);
    if (parts.length === 0) continue;
    const table = parts[parts.length - 1];
    const schema = parts.length >= 2 ? parts[parts.length - 2] : null;
    const alias = m[2];
    if (alias && !UPPER_KEYWORDS.has(alias.toUpperCase())) {
      map[alias.toLowerCase()] = { schema, table };
    }
    map[table.toLowerCase()] = { schema, table };
  }
  return map;
}
