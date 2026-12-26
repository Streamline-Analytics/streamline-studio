// The desktop and VS Code explorers both receive a complete workspace inventory.
// Only combine rows for display. Item IDs and lineage never depend on this match.
interface WorkspaceItem {
  kind: string;
  name: string;
  item_type?: string;
  item_id?: string;
}

export interface FabricDatabase<T> {
  label: string;
  detail: string;
  items: T[];
}

const sqlTypes = new Map([
  ["lakehouse", "Lakehouse"],
  ["warehouse", "Warehouse"],
  ["mirroreddatabase", "Mirrored database"],
  ["sqldatabase", "SQL database"],
  ["sqlendpoint", "SQL endpoint"],
]);
const modelTypes = new Map([["semanticmodel", "Semantic model"], ["dataset", "Semantic model"]]);
const key = (s: string) => s.trim().toLowerCase();

export function fabricExplorerItems<T extends WorkspaceItem>(
  engine: string,
  databases: readonly string[],
  inventory: readonly T[],
) {
  const byDatabase = new Map<string, FabricDatabase<T>>();
  const types = engine === "fabric" ? sqlTypes : engine === "power_bi" ? modelTypes : undefined;
  if (!types || !databases.length) return { items: inventory, byDatabase };

  // A SQL endpoint often shares its display name with its storage item.
  // Multiple catalogs, storage items or endpoints with the same name are ambiguous.
  const names = new Map<string, string | null>();
  for (const db of databases) {
    const name = key(db);
    if (!name || (engine === "fabric" && /^(master|tempdb|model|msdb)$/.test(name))) continue;
    names.set(name, names.has(name) ? null : db);
  }
  const candidates = new Map<string, T[]>();
  for (const item of inventory) {
    if (item.kind !== "FABRIC_ITEM" || !types.has(key(item.item_type ?? ""))) continue;
    const db = names.get(key(item.name));
    if (!db) continue;
    const group = candidates.get(db);
    if (group) group.push(item);
    else candidates.set(db, [item]);
  }

  const attached = new Set<T>();
  for (const [db, items] of candidates) {
    const labels = items.map(item => types.get(key(item.item_type!))!);
    const sources = labels.filter(label => label !== "SQL endpoint");
    const endpoints = labels.length - sources.length;
    if (sources.length > 1 || endpoints > 1) continue;
    const label = sources[0] ?? "SQL endpoint";
    const detail = endpoints && sources.length ? `${label} · SQL endpoint` : label;
    byDatabase.set(db, { label, detail, items });
    for (const item of items) attached.add(item);
  }
  return { items: inventory.filter(item => !attached.has(item)), byDatabase };
}

export interface ExplorerInventory<T> {
  workspace_id?: string | null;
  model_identity?: { tenant_id: string; username: string };
  items: T[];
  notice?: string | null;
}

type ItemKind = "COPY_JOB" | "PIPELINE" | "NOTEBOOK" | "FABRIC_ITEM";

export interface WorkspaceFolder<T> {
  id: string;
  label: string;
  kind: ItemKind;
  items: T[];
  models: string[];
  totalCount: number;
}

const codeFolders = new Map<string, string>([
  ["COPY_JOB", "Copy Jobs"],
  ["PIPELINE", "Data Pipelines"],
  ["NOTEBOOK", "Notebooks"],
]);

// Display the service's item type. Never infer an ML workload from a notebook name.
const itemFolders = new Map<string, string>([
  ["report", "Reports"],
  ["paginatedreport", "Paginated Reports"],
  ["semanticmodel", "Semantic Models"],
  ["dataset", "Semantic Models"],
  ["dashboard", "Dashboards"],
  ["mlmodel", "ML Models"],
  ["mlexperiment", "ML Experiments"],
  ["mlnotebook", "ML Notebooks"],
  ["environment", "Environments"],
  ["dataflow", "Dataflows"],
  ["dataflowgen2", "Dataflows Gen2"],
  ["lakehouse", "Lakehouses"],
  ["warehouse", "Warehouses"],
  ["mirroreddatabase", "Mirrored Databases"],
  ["sqldatabase", "SQL Databases"],
  ["sqlendpoint", "SQL Endpoints"],
  ["userdatafunctions", "User Data Functions"],
  ["eventhouse", "Eventhouses"],
  ["eventstream", "Eventstreams"],
  ["kqldatabase", "KQL Databases"],
  ["kqlqueryset", "KQL Querysets"],
  ["sparkjobdefinition", "Spark Job Definitions"],
  ["reflex", "Activators"],
  ["variablelibrary", "Variable Libraries"],
  ["mounteddatafactory", "Mounted Data Factories"],
  ["graphqlapi", "GraphQL APIs"],
]);

const folderOrder = [...new Set([...codeFolders.values(), ...itemFolders.values()])];

function labelForType(type: string) {
  return itemFolders.get(key(type)) ?? (type.trim()
    .replace(/([a-z0-9])([A-Z])/g, "$1 $2")
    .replace(/([A-Z])([A-Z][a-z])/g, "$1 $2")
    .replace(/[_-]+/g, " ") || "Other Fabric Items");
}

export function workspaceFolders<T extends WorkspaceItem & { schema: string }>(
  engine: string, databases: readonly string[], items: readonly T[], filter = "",
  modelTargets?: ReadonlyMap<string, unknown>,
) {
  const groups = new Map<string, WorkspaceFolder<T>>();
  function group(label: string, kind: ItemKind) {
    const id = kind + "/" + label;
    let folder = groups.get(id);
    if (!folder) {
      folder = { id, label, kind, items: [], models: [], totalCount: 0 };
      groups.set(id, folder);
    }
    return folder;
  }
  // Models already loaded over Power BI keep their original database actions.
  // Expandable models stay visible so that nested tables can match a filter.
  if (engine === "power_bi" && databases.length) {
    const folder = group("Semantic Models", "FABRIC_ITEM");
    folder.models = [...databases];
    folder.totalCount = databases.length;
  }
  const q = filter.trim().toLowerCase();
  for (const item of items) {
    const code = codeFolders.get(item.kind);
    const label = code ?? labelForType(item.item_type ?? "");
    const folder = group(label, code ? item.kind as ItemKind : "FABRIC_ITEM");
    folder.totalCount++;
    if (!q || (item.item_id && modelTargets?.has(item.item_id)) ||
        `${item.schema}.${item.name} ${item.item_type ?? ""} ${label}`.toLowerCase().includes(q)) {
      folder.items.push(item);
    }
  }
  const rank = (label: string) => {
    const index = folderOrder.indexOf(label);
    return index < 0 ? folderOrder.length : index;
  };
  return [...groups.values()]
    .filter(folder => folder.items.length || folder.models.length)
    .sort((a, b) => rank(a.label) - rank(b.label) || a.label.localeCompare(b.label));
}

export function workspaceAction(engine: string, authMode: string, notice: string) {
  if (engine === "fabric" && /Edit Connection|workspace ID/i.test(notice)) return "Choose workspace";
  return authMode === "entra_sso" ? "Connect Fabric" : "Retry Fabric";
}
