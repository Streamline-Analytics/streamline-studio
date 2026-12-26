import { modelForDatabase } from "./fabricModels";

interface ModelConnection {
  id: string;
  name: string;
  engine: string;
  database: string;
  catalog?: string;
}

// Bind to the sources of the displayed graph. The setup form may already
// contain pending changes, and offline graphs have no live target.
export function measureTarget<T extends ModelConnection>(
  node: { label: string; metadata?: string[] },
  model: string | null | undefined,
  sources: readonly T[],
) {
  const rawName = node.label.replace(/^\[/, "").replace(/\]$/, "");
  const field = (prefix: string) => node.metadata?.find(s => s.startsWith(prefix))?.slice(prefix.length);
  const tableName = field("Table: ") || "Measures";
  let targetModel = field("Model: ") || model || "";
  let targetPbiConn: T | null = null;
  if (sources.length === 1) {
    targetPbiConn = sources[0];
  } else if (sources.length > 1) {
    const matches = sources.filter(p => targetModel.startsWith(p.name + " / "));
    if (matches.length === 1) {
      targetPbiConn = matches[0];
      targetModel = targetModel.slice(targetPbiConn.name.length + 3);
    }
  }
  if (!targetModel || targetModel === "__ALL__") targetPbiConn = null;
  if (targetPbiConn) targetPbiConn = modelForDatabase(targetPbiConn, targetModel);
  return { rawName, tableName, targetModel, targetPbiConn };
}
