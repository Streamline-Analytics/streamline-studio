import * as vscode from "vscode";
import { StreamlineExplorerProvider } from "./explorer";
import { ConnectionProfile } from "./rpcClient";

export interface ActiveContextGetter {
  (): { conn: ConnectionProfile | null; db: string };
}

function escapeRegExp(s: string): string {
  return s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function escapeMarkdownCode(s: string): string {
  return String(s ?? "").replace(/[`|\\]/g, "\\$&");
}

export function registerSqlIntelliSense(
  explorer: StreamlineExplorerProvider,
  getActive: ActiveContextGetter
): vscode.Disposable[] {
  const completionProvider = vscode.languages.registerCompletionItemProvider(
    [{ language: "sql" }, { language: "dax" }],
    {
      async provideCompletionItems(document, position) {
        const { conn, db } = getActive();
        if (!conn) return [];
        const targetDb = db || conn.database || "";
        if (!targetDb) return [];

        const objs = explorer.getCachedObjects(conn.id, targetDb);
        if (!objs || objs.length === 0) return [];

        const linePrefix = document
          .lineAt(position)
          .text.slice(0, position.character);
        const tail = linePrefix.slice(-256);

        const items: vscode.CompletionItem[] = [];

        // Bounded, anchored match prevents O(n^2) ReDoS on long lines
        const dotMatch = tail.match(/(?:^|[^A-Za-z0-9_\[\]"`])([A-Za-z0-9_\[\]"`]{1,128})\.$/);
        if (dotMatch) {
          const ident = dotMatch[1].replace(/[\[\]"`]/g, "").trim().toLowerCase();
          if (!ident) return [];

          // Bound alias search to +/- 32 KB around the cursor
          const offset = document.offsetAt(position);
          const startPos = document.positionAt(Math.max(0, offset - 32_768));
          const endPos = document.positionAt(offset + 32_768);
          const windowText = document.getText(new vscode.Range(startPos, endPos));

          let resolvedName = ident;
          const safeIdent = escapeRegExp(ident);
          const aliasRegex = new RegExp(
            `(?:FROM|JOIN)\\s+([A-Za-z0-9_\\[\\]"\`\\.]{1,180})\\s+(?:AS\\s+)?${safeIdent}\\b`,
            "i"
          );
          const aliasHit = windowText.match(aliasRegex);
          if (aliasHit) {
            resolvedName = aliasHit[1].replace(/[\[\]"`]/g, "").toLowerCase();
          }

          const matchedObj = objs.find(
            (o) =>
              o.name.toLowerCase() === resolvedName ||
              `${o.schema}.${o.name}`.toLowerCase() === resolvedName
          );
          if (matchedObj) {
            try {
              const cols = await explorer.loadColumnsCached(
                conn,
                targetDb,
                matchedObj.schema,
                matchedObj.name
              );
              for (const col of cols) {
                const ci = new vscode.CompletionItem(col.name, vscode.CompletionItemKind.Field);
                ci.detail = `${col.data_type}${col.is_primary_key ? " (PK)" : ""}${
                  col.nullable ? "" : " NOT NULL"
                }`;
                ci.sortText = `0_${col.name}`;
                items.push(ci);
              }
              return items;
            } catch {
              // ignore transient column load error
            }
          }

          // Match schema prefix (e.g. `dim.` -> all objects in schema `dim`)
          const schemaObjs = objs.filter((o) => o.schema.toLowerCase() === ident);
          if (schemaObjs.length > 0) {
            for (const o of schemaObjs) {
              const ci = new vscode.CompletionItem(
                o.name,
                o.kind === "VIEW"
                  ? vscode.CompletionItemKind.Interface
                  : vscode.CompletionItemKind.Struct
              );
              ci.detail = `${o.kind} · ${o.schema}.${o.name}`;
              ci.sortText = `0_${o.name}`;
              items.push(ci);
            }
            return items;
          }
        }

        // General table / view / measure completions
        for (const o of objs) {
          const isPowerBi = conn.engine === "power_bi";
          const label = isPowerBi
            ? o.kind === "FUNCTION"
              ? `[${o.name}]`
              : `'${o.name}'`
            : o.schema && o.schema !== targetDb
            ? `${o.schema}.${o.name}`
            : o.name;
          const ci = new vscode.CompletionItem(
            label,
            o.kind === "VIEW"
              ? vscode.CompletionItemKind.Interface
              : o.kind === "TABLE"
              ? vscode.CompletionItemKind.Struct
              : vscode.CompletionItemKind.Function
          );
          ci.detail = isPowerBi && o.kind === "FUNCTION"
            ? `MEASURE · ${o.schema} (${conn.name} · ${targetDb})`
            : `${o.kind} (${conn.name} · ${targetDb})`;
          items.push(ci);
        }

        return items;
      },
    },
    "."
  );

  const hoverProvider = vscode.languages.registerHoverProvider(
    [{ language: "sql" }, { language: "dax" }],
    {
      async provideHover(document, position) {
        const { conn, db } = getActive();
        if (!conn) return null;
        const targetDb = db || conn.database || "";
        if (!targetDb) return null;

        const objs = explorer.getCachedObjects(conn.id, targetDb);
        if (!objs || objs.length === 0) return null;

        const wordRange = document.getWordRangeAtPosition(position, /[A-Za-z0-9_.\[\]"`]{1,180}/);
        if (!wordRange) return null;
        const raw = document.getText(wordRange).replace(/[\[\]"`]/g, "").toLowerCase();
        if (!raw) return null;

        const obj = objs.find(
          (o) =>
            o.name.toLowerCase() === raw ||
            `${o.schema}.${o.name}`.toLowerCase() === raw
        );
        if (!obj) return null;

        try {
          const cols = await explorer.loadColumnsCached(conn, targetDb, obj.schema, obj.name);
          const md = new vscode.MarkdownString();
          md.appendMarkdown(
            `**${escapeMarkdownCode(obj.kind)}** \`${escapeMarkdownCode(
              obj.schema
            )}.${escapeMarkdownCode(obj.name)}\` *(${escapeMarkdownCode(
              conn.name
            )} · ${escapeMarkdownCode(targetDb)})*\n\n`
          );
          const preview = cols.slice(0, 30);
          md.appendMarkdown("| Column | Type | Null |\n|---|---|---|\n");
          for (const c of preview) {
            md.appendMarkdown(
              `| \`${escapeMarkdownCode(c.name)}\`${c.is_primary_key ? " **PK**" : ""} | \`${escapeMarkdownCode(
                c.data_type
              )}\` | ${c.nullable ? "NULL" : "NOT NULL"} |\n`
            );
          }
          if (cols.length > 30) {
            md.appendMarkdown(`\n*…and ${cols.length - 30} more columns*`);
          }
          return new vscode.Hover(md, wordRange);
        } catch {
          return null;
        }
      },
    }
  );

  return [completionProvider, hoverProvider];
}
