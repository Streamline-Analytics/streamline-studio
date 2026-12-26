import { lazy, memo, Suspense, useMemo, type ComponentProps, type Dispatch } from "react";
import type { ConnectionProfile } from "../types";
import { analysisTab, type AnalysisTab, type workspaceReducer } from "../utils/workspaceTabs";

const Diagram = lazy(() => import("./DiagramModal").then((m) => ({ default: m.DiagramModal })));
const VertiPaq = lazy(() => import("./VertiPaqModal").then((m) => ({ default: m.VertiPaqModal })));
const Measures = lazy(() => import("./DaxLineageModal").then((m) => ({ default: m.DaxLineageModal })));
const Trace = lazy(() => import("./E2eLineageModal").then((m) => ({ default: m.E2eLineageModal })));

interface Props {
  tab: AnalysisTab;
  connections: ConnectionProfile[];
  dispatch: Dispatch<Parameters<typeof workspaceReducer>[1]>;
  loadDatabases: ComponentProps<typeof Trace>["loadDatabases"];
  onEditMeasure: ComponentProps<typeof Trace>["onEditMeasure"];
  onOpenQuery: (profile: ConnectionProfile | null, db: string, code: string, title: string, run?: boolean) => void;
  onToast: (message: string) => void;
}

// Keep the expensive graph and view state mounted until explicitly closed.
// Query keystrokes should not re-render the analyses behind the editor.
export const AnalysisPanel = memo(function AnalysisPanel({
  tab, connections, dispatch, loadDatabases, onEditMeasure, onOpenQuery, onToast,
}: Props) {
  const { id, profile, database } = tab;
  const targets = useMemo(() => {
    if (!profile || profile.engine !== "power_bi" || connections.some((p) => p.id === profile.id)) return connections;
    // Include the current Fabric model as a Power BI source only in this tab.
    // Do not include it twice for a multi-workspace trace.
    return [profile, ...connections.filter((p) => p.engine !== "power_bi" || !profile.warehouse ||
      p.warehouse.toLowerCase() !== profile.warehouse.toLowerCase())];
  }, [profile, connections]);
  const common = { tabId: id, onToast, onClose: () => dispatch({ type: "close", id }) };
  const body = () => {
    switch (tab.kind) {
      case "diagram":
        return <Diagram {...common} profile={tab.profile} database={database} initialFocus={tab.focus}
          onOpenSql={(code, title) => onOpenQuery(profile, database, code, title)}
          onFabricTrace={(conn, db, focus) => dispatch({ type: "open", tab: analysisTab({
            kind: "trace", profile: conn, database: db || (conn.engine === "power_bi" ? "__ALL__" : ""),
            focus, autoRun: true,
          }) })} />;
      case "vertipaq":
        return <VertiPaq {...common} profile={profile} database={database} initialVpaxPath={tab.path} />;
      case "measures":
        return <Measures {...common} profile={profile} database={database}
          initialTmdlPath={tab.path} initialFocusMeasure={tab.focus}
          onOpenDax={(code, title) => onOpenQuery(profile, database, code, title)} />;
      case "trace": {
        const isPbi = profile?.engine === "power_bi";
        return <Trace {...common} allConnections={targets} loadDatabases={loadDatabases}
          initialPbiProfile={isPbi ? profile : null} initialPbiDatabase={isPbi ? database : ""}
          initialSqlProfile={isPbi ? null : profile} initialSqlDatabase={isPbi ? "" : database}
          initialFocusNode={tab.focus} initialAutoRun={tab.autoRun} initialAutoAttachSql={tab.autoAttachSql}
          onLabel={(label) => dispatch({ type: "label", id, label })}
          onOpenCode={(code, title, isDax, opts) => {
            const conn = opts && "conn" in opts ? opts.conn ?? null : isDax === isPbi ? profile : null;
            const db = opts?.database ?? (conn && database !== "__ALL__" ? database : "");
            onOpenQuery(conn, db, code, title, opts?.autoRun);
          }}
          onEditMeasure={onEditMeasure} />;
      }
    }
  };
  return <Suspense fallback={<div className="analysis-loading" role="status">Opening {tab.title}…</div>}>
    {body()}
  </Suspense>;
});
