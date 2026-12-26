import * as vscode from "vscode";
import type { ConnectionProfile, StreamlineRpcClient } from "./rpcClient";
import { glueIssue } from "./traceSources";

// A saved default is a choice, never evidence that discovery succeeded.
// Escape cancels the trace instead of running it against a different database.
export async function pickTraceDatabases(
  rpc: Pick<StreamlineRpcClient, "call">, conn: ConnectionProfile, included: Set<string>,
): Promise<string[] | undefined> {
  const glue = conn.engine === "athena";
  const saved = conn.database?.trim();
  let dbs: string[] = [];
  for (;;) {
    let issue = "";
    try {
      dbs = await rpc.call<string[]>("list_databases", { profile: conn });
    } catch (error) {
      issue = glue ? glueIssue(error) : "Couldn’t list databases.";
    }
    if (dbs.length) break;
    if (!glue && !issue) return [saved || ""];
    const signIn = "Sign in and retry";
    const useSaved = "Use saved database";
    const choices = ["Retry"];
    if (glue && issue && ["aws_profile", "aws_sso"].includes(conn.auth_mode)) choices.push(signIn);
    if (saved) choices.push(useSaved);
    const choice = await vscode.window.showWarningMessage(
      `${conn.name} · ${issue || "No Glue databases were returned."}`, ...choices,
    );
    if (!choice) return;
    if (choice === useSaved) { dbs = [saved]; break; }
    if (choice === signIn) {
      try {
        await rpc.call("reauthenticate_connection", { profile: conn });
      } catch {
        void vscode.window.showWarningMessage("AWS sign-in didn’t finish. Please try again.");
        return;
      }
    }
  }
  if (!glue && dbs.length === 1) return dbs;
  const picks = await vscode.window.showQuickPick(
    dbs.map((db) => ({
      label: db,
      description: included.has(`${conn.id}::${db.toLowerCase()}`) ? "Already included" : "",
      picked: db === saved && !included.has(`${conn.id}::${db.toLowerCase()}`),
    })),
    {
      canPickMany: true,
      placeHolder: glue ? `Select Glue databases in ${conn.name}` : `Select databases or lakehouses in ${conn.name}`,
    },
  );
  return picks?.map(p => p.label);
}
