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

export interface TopValueItem {
  value: string;
  count: number;
  pct: number;
}

export interface ColumnProfileStats {
  name: string;
  data_type: string;
  total_rows: number;
  null_count: number;
  null_pct: number;
  distinct_count: number;
  min_val?: string | null;
  max_val?: string | null;
  avg_val?: number | null;
  min_len: number;
  max_len: number;
  top_values: TopValueItem[];
}

export interface TableProfileReport {
  title: string;
  row_count: number;
  column_count: number;
  truncated: boolean;
  columns: ColumnProfileStats[];
}

export interface ErNode {
  id: string;
  schema: string;
  name: string;
  kind: string;
  columns: ColumnItem[];
}

export interface ErEdge {
  from_id: string;
  to_id: string;
  kind: string;
  label: string;
}

export interface ErGraph {
  database: string;
  nodes: ErNode[];
  edges: ErEdge[];
  mermaid_er: string;
  mermaid_lineage: string;
}

export interface SchemaDiffCol {
  column: string;
  status: string;
  source_type?: string | null;
  target_type?: string | null;
  source_nullable?: boolean | null;
  target_nullable?: boolean | null;
}

export interface DataDiffCell {
  key: string;
  column: string;
  source_val?: string | null;
  target_val?: string | null;
}

export interface DiffReport {
  schema_diffs: SchemaDiffCol[];
  migration_sql: string;
  source_row_count: number;
  target_row_count: number;
  key_columns_used: string[];
  only_in_source_keys: string[];
  only_in_target_keys: string[];
  changed_cells: DataDiffCell[];
  matched_rows: number;
}

export interface ActivitySession {
  session_id: string;
  status: string;
  login_name: string;
  database_name: string;
  elapsed_ms: number;
  cpu_ms: number;
  wait_type: string;
  sql_text: string;
}

export interface SavedSnippet {
  id: string;
  name: string;
  description: string;
  engine: string;
  sql: string;
  created_at: string;
}

export interface AiSqlResponse {
  sql: string | null;
  explanation: string;
  is_read_only: boolean;
  model_used: string;
}

export interface AiConfigSummary {
  provider: "openai" | "gemini" | "azure_openai" | "openai_compatible";
  endpoint: string;
  model: string;
  tenant_id: string;
  use_entra_sso: boolean;
  auto_dry_run: boolean;
  has_api_key: boolean;
}

export function resolveStreamlineBinary(extensionPath: string): string {
  const custom = vscode.workspace
    .getConfiguration("streamline")
    .get<string>("binaryPath", "")
    .trim();
  if (custom) {
    try {
      if (fs.statSync(custom).isFile()) {
        return custom;
      }
    } catch {
      // ignore missing/unreadable custom path
    }
  }

  const exeName = process.platform === "win32" ? "streamline.exe" : "streamline";
  const bundled = path.join(extensionPath, "bin", exeName);
  if (fs.existsSync(bundled)) {
    return bundled;
  }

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

function redactStderrSecrets(text: string): string {
  return text
    .replace(/(password|pwd|secret|token|authorization|bearer|api[_-]?key)\s*[:=]\s*[^\s;,'"]+/gi, "$1=[REDACTED]")
    .replace(/eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}/g, "[REDACTED_JWT]");
}

export class StreamlineRpcClient {
  private proc: cp.ChildProcessWithoutNullStreams | null = null;
  private rl: readline.Interface | null = null;
  private pending = new Map<number, { resolve: (v: unknown) => void; reject: (e: Error) => void }>();
  private nextId = 1;
  private stderrTail = "";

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
    this.stderrTail = "";

    child.stdin.on("error", () => {
      // Prevent uncaught EPIPE when child exits mid-write
    });

    // Drain stderr cleanly so child processes never deadlock on full pipe buffers
    child.stderr.on("data", (chunk: Buffer) => {
      this.stderrTail = (this.stderrTail + chunk.toString("utf8")).slice(-4096);
    });

    const rl = readline.createInterface({ input: child.stdout });
    this.rl = rl;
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
      this.rl?.close();
      this.rl = null;
      const detail = redactStderrSecrets(this.stderrTail.trim());
      const errMsg = detail
        ? `streamline RPC exited (code ${code}): ${detail.slice(-300)}`
        : `streamline RPC process exited (code ${code})`;
      for (const [, p] of this.pending) {
        p.reject(new Error(errMsg));
      }
      this.pending.clear();
      this.proc = null;
    });

    child.on("error", (err) => {
      this.rl?.close();
      this.rl = null;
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
    this.rl?.close();
    this.rl = null;
    if (this.proc && !this.proc.killed) {
      this.proc.kill();
    }
    this.proc = null;
  }
}
