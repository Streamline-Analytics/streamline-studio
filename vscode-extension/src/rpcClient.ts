import * as cp from "child_process";
import * as fs from "fs";
import * as path from "path";
import * as readline from "readline";
import * as vscode from "vscode";

export interface ConnectionProfile {
  id: string;
  name: string;
  group?: string;
  engine: string;
  auth_mode: string;
  host: string;
  port: number;
  database: string;
  catalog?: string;
  warehouse?: string;
  tenant_id?: string;
  username?: string;
  project_id?: string;
  file_path?: string;
  [key: string]: unknown;
}

export interface ObjectItem {
  item_id?: string;
  item_type?: string;
  lineage_id?: string | null;
  schema: string;
  name: string;
  kind: string;
}

export interface AppUpdateInfo {
  current_version: string;
  latest_version: string;
  update_available: boolean;
  release_url: string;
  release_notes: string;
  published_at: string;
  asset_name: string | null;
  asset_url: string | null;
  brew_command: string | null;
  platform_label: string;
}

export interface AllQueriesEvent {
  start_time: string;
  end_time: string;
  duration_ms: number;
  cpu_ms: number;
  event_class: string;
  event_subclass: string;
  user: string;
  application: string;
  database_name: string;
  session_id: string;
  query_text: string;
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

export interface StorageEngineEvent {
  line: number;
  subclass: string;
  duration_ms: number;
  cpu_ms: number;
  parallelism: number;
  estimated_rows?: number | null;
  estimated_kb?: number | null;
  cache_hit: boolean;
  has_callback_data_id: boolean;
  query_text: string;
}

export interface ServerTimings {
  total_ms: number;
  fe_ms: number;
  fe_pct: number;
  se_ms: number;
  se_pct: number;
  se_cpu_ms: number;
  se_parallelism: number;
  se_queries: number;
  se_cache_hits: number;
  dq_ms: number;
  dq_queries: number;
  callback_data_id_count: number;
  events: StorageEngineEvent[];
}

export interface VertiPaqReport {
  summary: {
    model_name: string;
    collected_at_utc: string;
    total_size_bytes: number;
    table_count: number;
    column_count: number;
    measure_count: number;
    relationship_count: number;
    max_table_rows: number;
    dmv_only: boolean;
    collection_ms: number;
  };
  tables: {
    table_name: string;
    row_count: number;
    columns_count: number;
    data_size_bytes: number;
    dictionary_size_bytes: number;
    hierarchy_size_bytes: number;
    total_size_bytes: number;
    pct_of_model: number;
    ri_violations: number;
  }[];
  columns: {
    table_name: string;
    column_name: string;
    data_type: string;
    encoding: string;
    cardinality: number;
    data_size_bytes: number;
    dictionary_size_bytes: number;
    hierarchy_size_bytes: number;
    total_size_bytes: number;
    pct_of_table: number;
    pct_of_model: number;
    is_available_in_mdx: boolean;
  }[];
  relationships: {
    name: string;
    from_table: string;
    from_column: string;
    to_table: string;
    to_column: string;
    is_active: boolean;
    cross_filtering: string;
    from_cardinality: number;
    to_cardinality: number;
    missing_keys: number;
  }[];
  diagnostics: {
    severity: string;
    category: string;
    object: string;
    message: string;
    recommendation: string;
  }[];
}

export interface BenchmarkReport {
  query_name: string;
  model: string;
  cache_cleared: boolean;
  cold_stats?: {
    count: number;
    min_ms: number;
    median_ms: number;
    avg_ms: number;
    p95_ms: number;
    max_ms: number;
    avg_fe_ms?: number | null;
    avg_se_ms?: number | null;
    avg_dq_ms?: number | null;
    callback_data_id_runs: number;
  } | null;
  warm_stats?: {
    count: number;
    min_ms: number;
    median_ms: number;
    avg_ms: number;
    p95_ms: number;
    max_ms: number;
    avg_fe_ms?: number | null;
    avg_se_ms?: number | null;
    avg_dq_ms?: number | null;
    callback_data_id_runs: number;
  } | null;
  warnings: string[];
}

export interface LocalPbiInstance {
  port: number;
  workspace_dir: string;
  instance_name: string;
  pid?: number | null;
}

export interface VpaxDiffReport {
  summary: {
    before_model: string;
    after_model: string;
    before_collected_at: string;
    after_collected_at: string;
    before_size_bytes: number;
    after_size_bytes: number;
    size_delta_bytes: number;
    size_delta_pct: number;
    before_table_count: number;
    after_table_count: number;
    table_count_delta: number;
    before_column_count: number;
    after_column_count: number;
    column_count_delta: number;
    before_measure_count: number;
    after_measure_count: number;
    measure_count_delta: number;
    before_relationship_count: number;
    after_relationship_count: number;
    relationship_count_delta: number;
    ri_violations_before: number;
    ri_violations_after: number;
    ri_violations_delta: number;
    diagnostics_resolved: number;
    diagnostics_added: number;
  };
  tables: {
    table_name: string;
    status: string;
    before_rows: number;
    after_rows: number;
    rows_delta: number;
    before_bytes: number;
    after_bytes: number;
    bytes_delta: number;
    bytes_delta_pct: number;
    data_delta_bytes: number;
    dict_delta_bytes: number;
    hier_delta_bytes: number;
  }[];
  columns: {
    table_name: string;
    column_name: string;
    status: string;
    before_cardinality: number;
    after_cardinality: number;
    cardinality_delta: number;
    before_bytes: number;
    after_bytes: number;
    bytes_delta: number;
    before_encoding: string;
    after_encoding: string;
    encoding_changed: boolean;
  }[];
  measures: {
    table_name: string;
    measure_name: string;
    status: string;
    before_expression: string;
    after_expression: string;
  }[];
  diagnostics: {
    resolved: VertiPaqReport["diagnostics"];
    added: VertiPaqReport["diagnostics"];
    persisting_count: number;
  };
}

export interface BpaReport {
  model_name: string;
  source_kind: string;
  analyzed_at_utc: string;
  health_score: number;
  total_rules_evaluated: number;
  error_count: number;
  warning_count: number;
  info_count: number;
  rules_summary: {
    rule_id: string;
    rule_name: string;
    category: string;
    severity: string;
    count: number;
  }[];
  findings: {
    rule_id: string;
    rule_name: string;
    category: string;
    severity: string;
    object_type: string;
    object_name: string;
    message: string;
    recommendation: string;
  }[];
}

export interface LoadTestReport {
  model: string;
  virtual_users: number;
  total_executions: number;
  succeeded: number;
  failed: number;
  throttled_429: number;
  timeouts: number;
  cancelled: boolean;
  elapsed_ms: number;
  queries_per_sec: number;
  min_ms: number;
  p50_ms: number;
  p90_ms: number;
  p95_ms: number;
  p99_ms: number;
  max_ms: number;
  avg_ms: number;
  histogram: { label: string; min_ms: number; max_ms: number; count: number }[];
  per_query: {
    query_name: string;
    executions: number;
    successes: number;
    errors: number;
    min_ms: number;
    p50_ms: number;
    p95_ms: number;
    max_ms: number;
  }[];
  sample_errors: string[];
}

export interface MeasureLineageGraph {
  model_name: string;
  focus_measure: string | null;
  total_measures: number;
  upstream_count: number;
  downstream_count: number;
  has_cycles: boolean;
  nodes: {
    id: string;
    label: string;
    table_name: string;
    node_type: string;
    role: string;
    depth: number;
    expression: string;
    description?: string;
    upstream_count: number;
    downstream_count: number;
  }[];
  edges: { from_id: string; to_id: string; kind: string }[];
  mermaid: string;
}

export interface RefreshHistoryEntry {
  request_id: string;
  id: string;
  refresh_type: string;
  status: string;
  start_time: string;
  end_time: string;
  duration_secs: number | null;
  error_message: string;
  service_exception_json: string;
}

export interface ReportVisualRect {
  x: number;
  y: number;
  width: number;
  height: number;
  page_width: number;
  page_height: number;
  page_id: string;
  visual_type: string;
  is_hidden?: boolean;
  title?: string;
}

export interface ReportVisualWireframeItem {
  node_id: string;
  visual_id: string;
  title: string;
  visual_type: string;
  x: number;
  y: number;
  width: number;
  height: number;
  is_hidden?: boolean;
  measure_bindings: [string, string][];
  column_bindings: [string, string][];
}

export interface ReportPageLayout {
  node_id: string;
  report_name: string;
  page_id: string;
  page_name: string;
  visibility: string;
  width: number;
  height: number;
  page_filter_measures: string[];
  page_filter_columns: string[];
  visuals: ReportVisualWireframeItem[];
}

export interface UnusedObjectItem {
  model_name: string;
  table_name: string;
  name: string;
  object_type: string;
  data_type?: string;
  is_hidden?: boolean;
  reason: string;
}

export interface UnusedModelAudit {
  reports_scanned: number;
  total_measures: number;
  used_measures: number;
  unused_measures: UnusedObjectItem[];
  total_columns: number;
  used_columns: number;
  unused_columns: UnusedObjectItem[];
  note: string;
}

export interface MeasureEditSpec {
  table_name: string;
  measure_name: string;
  new_name?: string | null;
  expression: string;
  description?: string | null;
  format_string?: string | null;
  display_folder?: string | null;
  is_hidden?: boolean | null;
  expected_revision?: string | null;
}

export interface MeasureEditPreview {
  target_kind: string;
  target_location: string;
  is_new_measure: boolean;
  before_text: string;
  after_text: string;
  unified_diff: string;
  tmsl_payload: string;
  bpa_before_score: number;
  bpa_after_score: number;
  bpa_new_findings: BpaReport["findings"];
  bpa_resolved_findings: BpaReport["findings"];
  base_revision?: string;
}

export interface MeasureEditApplyResult {
  target_kind: string;
  target_location: string;
  measure_name: string;
  table_name: string;
  message: string;
  bpa_after_score: number;
  bpa_new_errors: number;
}

export interface ModelDriftSnapshot {
  id: string;
  model_name: string;
  connection_name: string;
  captured_at_utc: string;
  total_size_bytes: number;
  table_count: number;
  column_count: number;
  measure_count: number;
  relationship_count: number;
  ri_violations: number;
  bpa_health_score?: number | null;
  bpa_error_count: number;
  bpa_warning_count: number;
}

export interface ModelDriftDiff {
  before_id: string;
  after_id: string;
  model_name: string;
  before_captured_at: string;
  after_captured_at: string;
  before_size_bytes: number;
  after_size_bytes: number;
  size_delta_bytes: number;
  size_delta_pct: number;
  bpa_score_delta?: number | null;
  table_drifts: {
    table_name: string;
    status: string;
    before_bytes: number;
    after_bytes: number;
    bytes_delta: number;
    before_rows: number;
    after_rows: number;
    rows_delta: number;
  }[];
  schema_drifts: {
    object_type: string;
    table_name: string;
    name: string;
    status: string;
    detail: string;
  }[];
}

export interface CiGateViolation {
  gate: string;
  message: string;
}

export interface CiGateReport {
  passed: boolean;
  model_name: string;
  evaluated_at_utc: string;
  violations: CiGateViolation[];
  bpa: BpaReport;
  lineage?: E2eLineageGraph | null;
  vpax_diff?: VpaxDiffReport | null;
  markdown_summary: string;
}

export interface ColumnLineageEdge {
  from_node_id: string;
  from_column: string;
  to_node_id: string;
  to_column: string;
  transform: string;
  confidence: string;
}

export interface AuthExpiredHint {
  conn_id: string;
  conn_name: string;
  engine: string;
  auth_mode: string;
  aws_profile: string;
  message: string;
}

export interface ExplorerOrder {
  revision?: number;
  folder_order: string[];
  connection_order: Record<string, string[]>;
}

export interface FabricCoverage {
  total_items: number;
  definitions_loaded: number;
  unlinked_items: number;
  unresolved_calls: number;
  copy_destinations: number;
  maintenance_only: number;
  no_consumer: number;
  gaps: Record<string, "definition_unavailable" | "no_static_links" | "maintenance_only" | "no_consumer">;
}

export interface E2eLineageGraph {
  fabric_coverage?: FabricCoverage;
  title: string;
  focus_node: string | null;
  sql_engine: string | null;
  sql_database: string | null;
  model_name: string;
  report_name: string | null;
  total_nodes: number;
  upstream_count: number;
  downstream_count: number;
  nodes: {
    sql_database?: string;
    sql_reference_only?: boolean;
    sql_origin?: import("./sqlPreview").SqlOrigin;
    id: string;
    stage: string;
    label: string;
    subtitle: string;
    engine: string;
    role: string;
    depth: number;
    upstream_count: number;
    downstream_count: number;
    detail_code: string;
    description?: string;
    metadata: string[];
    page_visibility?: string | null;
    is_hidden?: boolean;
    binding_roles?: string[];
    visual_rect?: ReportVisualRect | null;
  }[];
  edges: {
    from_id: string;
    to_id: string;
    edge_type: string;
    label: string;
  }[];
  stage_counts: Record<string, number>;
  report_pages?: ReportPageLayout[];
  unused_audit?: UnusedModelAudit | null;
  column_lineage?: ColumnLineageEdge[];
  auto_attached_sql_sources?: string[];
  runtime_lineage_sources?: string[];
  auth_expired_connections?: AuthExpiredHint[];
  warnings: string[];
  mermaid: string;
}

export interface DaxPlanNode {
  line: number;
  indent: number;
  operator: string;
  detail: string;
  records?: number | null;
  children: DaxPlanNode[];
}

export interface DaxQueryPlan {
  logical_plan?: DaxPlanNode[];
  physical_plan?: DaxPlanNode[];
  raw_logical?: string;
  raw_physical?: string;
}

export interface QueryResultPayload {
  result_sets: ResultSetGrid[];
  messages: { level: string; text: string }[];
  execution_ms: number;
  data_scanned_bytes?: number | null;
  plan_xml?: string | null;
  plan_tree?: PlanOperator | null;
  plan_mode?: string | null;
  server_timings?: ServerTimings | null;
  dax_plan?: DaxQueryPlan | null;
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
  warnings?: string[];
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

const LONG_RUNNING_RPC_METHODS = new Set([
  "execute_query",
  "export_data",
  "import_data",
  "dax_e2e_lineage",
  "list_fabric_workspace_items",
  "list_explorer_workspace_items",
  "list_fabric_workspace_choices",
  "dax_all_queries",
  "dax_load_test",
  "dax_benchmark",
  "dax_benchmark_group",
  "dax_vertipaq",
  "dax_bpa",
  "reauthenticate_connection",
  "entra_sso_login",
  "google_sso_login",
  "aws_sso_login",
  "compare_tables",
  "profile_table",
  "schema_graph",
]);
const DEFAULT_RPC_TIMEOUT_MS = 90_000;
const LONG_RPC_TIMEOUT_MS = 600_000;

export class StreamlineRpcClient {
  private proc: cp.ChildProcessWithoutNullStreams | null = null;
  private rl: readline.Interface | null = null;
  private pending = new Map<
    number,
    { resolve: (v: unknown) => void; reject: (e: Error) => void; timer: NodeJS.Timeout }
  >();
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
        clearTimeout(entry.timer);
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
        clearTimeout(p.timer);
        p.reject(new Error(errMsg));
      }
      this.pending.clear();
      this.proc = null;
    });

    child.on("error", (err) => {
      this.rl?.close();
      this.rl = null;
      for (const [, p] of this.pending) {
        clearTimeout(p.timer);
        p.reject(err);
      }
      this.pending.clear();
      this.proc = null;
    });

    this.proc = child;
    return child;
  }

  public call<T>(method: string, params: Record<string, unknown> = {}, timeoutMs?: number): Promise<T> {
    return new Promise<T>((resolve, reject) => {
      const id = this.nextId++;
      const deadlineMs =
        timeoutMs ?? (LONG_RUNNING_RPC_METHODS.has(method) ? LONG_RPC_TIMEOUT_MS : DEFAULT_RPC_TIMEOUT_MS);
      let timer: NodeJS.Timeout | null = null;
      try {
        const proc = this.ensureStarted();
        timer = setTimeout(() => {
          const entry = this.pending.get(id);
          if (!entry) return;
          this.pending.delete(id);
          entry.reject(
            new Error(
              `RPC '${method}' timed out after ${Math.round(deadlineMs / 1000)}s. You can retry or cancel long-running operations.`
            )
          );
        }, deadlineMs);
        this.pending.set(id, {
          resolve: (v) => resolve(v as T),
          reject,
          timer,
        });
        const payload = JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n";
        proc.stdin.write(payload, (writeErr) => {
          if (writeErr) {
            const entry = this.pending.get(id);
            if (entry) {
              clearTimeout(entry.timer);
              this.pending.delete(id);
              entry.reject(new Error(`RPC '${method}' write failed: ${writeErr.message}`));
            }
          }
        });
      } catch (err) {
        if (timer) clearTimeout(timer);
        this.pending.delete(id);
        reject(err instanceof Error ? err : new Error(String(err)));
      }
    });
  }

  public dispose(): void {
    for (const [, p] of this.pending) {
      clearTimeout(p.timer);
      p.reject(new Error("Streamline RPC client disposed."));
    }
    this.pending.clear();
    this.rl?.close();
    this.rl = null;
    if (this.proc && !this.proc.killed) {
      this.proc.kill();
    }
    this.proc = null;
  }
}
