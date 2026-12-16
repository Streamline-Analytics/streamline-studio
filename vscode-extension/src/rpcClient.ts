import * as cp from "child_process";
import * as fs from "fs";
import * as path from "path";
import * as readline from "readline";
import * as vscode from "vscode";

export interface ConnectionProfile {
  id: string;
  name: string;
  engine: string;
  auth_mode: string;
  host: string;
  port: number;
  database: string;
  catalog?: string;
  project_id?: string;
  file_path?: string;
  [key: string]: unknown;
}

export interface ObjectItem {
  schema: string;
  name: string;
  kind: string;
}

export interface ColumnItem {
  name: string;
  data_type: string;
  nullable: boolean;
  is_primary_key: boolean;
}

export interface PlanOperator {
  id: string;
  physical_op: string;
  logical_op: string;
  estimated_cost_pct: number;
  subtree_cost: number;
  estimated_rows: number;
  actual_rows?: number | null;
  actual_elapsed_ms?: number | null;
  object_name?: string | null;
  children: PlanOperator[];
}

export interface ResultSetGrid {
  columns: { name: string; data_type: string }[];
  rows: (string | null)[][];
  truncated: boolean;
  total_rows_read: number;
}

export interface QueryResultPayload {
  result_sets: ResultSetGrid[];
  messages: { level: string; text: string }[];
  execution_ms: number;
  data_scanned_bytes?: number | null;
  plan_xml?: string | null;
  plan_tree?: PlanOperator | null;
  plan_mode?: string | null;
}

export function resolveStreamlineBinary(extensionPath: string): string {
  const custom = vscode.workspace
    .getConfiguration("streamline")
    .get<string>("binaryPath", "")
    .trim();
  if (custom && fs.existsSync(custom)) {
    return custom;
  }

  const exeName = process.platform === "win32" ? "streamline.exe" : "streamline";
  const bundled = path.join(extensionPath, "bin", exeName);
  if (fs.existsSync(bundled)) {
    return bundled;
  }

  // Fallback to sibling repo target during local dev or system PATH
  const devRelease = path.join(extensionPath, "..", "target", "release", exeName);
  if (fs.existsSync(devRelease)) {
    return devRelease;
  }
  const devDebug = path.join(extensionPath, "..", "target", "debug", exeName);
  if (fs.existsSync(devDebug)) {
    return devDebug;
  }
  return exeName;
}

export class StreamlineRpcClient {
  private proc: cp.ChildProcessWithoutNullStreams | null = null;
  private pending = new Map<number, { resolve: (v: unknown) => void; reject: (e: Error) => void }>();
  private nextId = 1;

  constructor(private readonly extensionPath: string) {}

  private ensureStarted(): cp.ChildProcessWithoutNullStreams {
    if (this.proc && !this.proc.killed && this.proc.exitCode === null) {
      return this.proc;
    }
    const bin = resolveStreamlineBinary(this.extensionPath);
    const child = cp.spawn(bin, ["rpc"], {
      stdio: ["pipe", "pipe", "pipe"],
      env: process.env,
    });

    const rl = readline.createInterface({ input: child.stdout });
    rl.on("line", (line) => {
      const trimmed = line.trim();
      if (!trimmed) return;
      try {
        const msg = JSON.parse(trimmed);
        const entry = this.pending.get(msg.id);
        if (!entry) return;
        this.pending.delete(msg.id);
        if (msg.error) {
          entry.reject(new Error(msg.error.message || JSON.stringify(msg.error)));
        } else {
          entry.resolve(msg.result);
        }
      } catch {
        // ignore non-JSON diagnostic lines
      }
    });

    child.on("exit", (code) => {
      for (const [, p] of this.pending) {
        p.reject(new Error(`streamline RPC process exited (code ${code})`));
      }
      this.pending.clear();
      this.proc = null;
    });

    child.on("error", (err) => {
      for (const [, p] of this.pending) {
        p.reject(err);
      }
      this.pending.clear();
      this.proc = null;
    });

    this.proc = child;
    return child;
  }

  public call<T>(method: string, params: Record<string, unknown> = {}): Promise<T> {
    return new Promise<T>((resolve, reject) => {
      try {
        const proc = this.ensureStarted();
        const id = this.nextId++;
        this.pending.set(id, {
          resolve: (v) => resolve(v as T),
          reject,
        });
        proc.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
      } catch (err) {
        reject(err instanceof Error ? err : new Error(String(err)));
      }
    });
  }

  public dispose(): void {
    if (this.proc && !this.proc.killed) {
      this.proc.kill();
    }
    this.proc = null;
  }
}
