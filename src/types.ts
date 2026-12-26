export type EngineKind =
  | "fabric"
  | "sql_server"
  | "athena"
  | "snowflake"
  | "databricks"
  | "postgres"
  | "bigquery"
  | "duckdb"
  | "mysql"
  | "clickhouse"
  | "trino"
  | "sqlite"
  | "power_bi";
export type AuthMode =
  | "entra_sso"
  | "azure_cli"
  | "sql_auth"
  | "access_token"
  | "aws_sso"
  | "aws_profile"
  | "aws_keys"
  | "pat"
  | "external_browser"
  | "databricks_cli"
  | "google_sso"
  | "service_account"
  | "gcloud_cli"
  | "local_file"
  | "mother_duck"
  | "local_desktop"
  | "none";

export interface ConnectionProfile {
  id: string;
  name: string;
  group?: string;
  engine: EngineKind;
  auth_mode: AuthMode;
  host: string;
  port: number;
  database: string;
  username: string;
  password: string;
  access_token: string;
  trust_server_certificate: boolean;
  aws_profile: string;
  aws_region: string;
  catalog: string;
  workgroup: string;
  s3_output_location: string;
  result_fetcher: string;
  account: string;
  warehouse: string;
  role: string;
  schema_name: string;
  http_path: string;
  tenant_id: string;
  aws_sso_start_url: string;
  aws_sso_region: string;
  aws_sso_account_id: string;
  aws_sso_role_name: string;
  file_path?: string;
  project_id?: string;
  location?: string;
  service_account_json?: string;
  google_client_id?: string;
  google_client_secret?: string;
  ssl_mode?: string;
  ssh_enabled?: boolean;
  ssh_host?: string;
  ssh_port?: number;
  ssh_user?: string;
  ssh_password?: string;
  ssh_key_path?: string;
  ssh_passphrase?: string;
}

export interface ColumnDef {
  name: string;
  data_type: string;
}

export interface ResultSetGrid {
  columns: ColumnDef[];
  rows: (string | null)[][];
  truncated: boolean;
  total_rows_read: number;
}

export interface QueryMessage {
  level: "info" | "warning" | "error";
  text: string;
  line: number | null;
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
  actual_cpu_ms?: number | null;
  object_name: string | null;
  children: PlanOperator[];
}

export interface MissingIndexHint {
  impact_pct: number;
  database: string;
  schema: string;
  table: string;
  equality_cols: string[];
  inequality_cols: string[];
  include_cols: string[];
  create_sql: string;
}

export interface QueryResultPayload {
  result_sets: ResultSetGrid[];
  messages: QueryMessage[];
  execution_ms: number;
  engine_ms: number | null;
  data_scanned_bytes: number | null;
  plan_xml: string | null;
  plan_tree: PlanOperator | null;
  plan_mode?: "estimated" | "actual" | "cost_estimated" | "pipeline" | "logical" | null;
  missing_indexes?: MissingIndexHint[];
  server_timings?: ServerTimings | null;
  dax_plan?: DaxQueryPlan | null;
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
  start_time?: string;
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

export interface DaxPlanNode {
  line: number;
  indent: number;
  operator: string;
  detail: string;
  records?: number | null;
  children: DaxPlanNode[];
}

export interface DaxQueryPlan {
  logical_plan: DaxPlanNode[];
  physical_plan: DaxPlanNode[];
  raw_logical: string;
  raw_physical: string;
}

export interface VertiPaqSummary {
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
}

export interface VertiPaqTableMetric {
  table_name: string;
  row_count: number;
  columns_count: number;
  partitions_count: number;
  data_size_bytes: number;
  dictionary_size_bytes: number;
  hierarchy_size_bytes: number;
  relationships_size_bytes: number;
  total_size_bytes: number;
  pct_of_model: number;
  ri_violations: number;
}

export interface VertiPaqColumnMetric {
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
  segments_count: number;
  is_available_in_mdx: boolean;
  is_hidden: boolean;
  column_type: string;
}

export interface VertiPaqRelationshipMetric {
  name: string;
  from_table: string;
  from_column: string;
  to_table: string;
  to_column: string;
  is_active: boolean;
  cross_filtering: string;
  from_cardinality: number;
  to_cardinality: number;
  used_size_bytes: number;
  missing_keys: number;
  invalid_rows: number;
}

export interface VertiPaqDiagnostic {
  severity: string;
  category: string;
  object: string;
  message: string;
  recommendation: string;
}

export interface VertiPaqReport {
  summary: VertiPaqSummary;
  tables: VertiPaqTableMetric[];
  columns: VertiPaqColumnMetric[];
  relationships: VertiPaqRelationshipMetric[];
  diagnostics: VertiPaqDiagnostic[];
  measures?: ModelMeasure[];
}

export interface VpaxDiffSummary {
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
}

export interface VpaxTableDiff {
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
}

export interface VpaxColumnDiff {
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
}

export interface VpaxMeasureDiff {
  table_name: string;
  measure_name: string;
  status: string;
  before_expression: string;
  after_expression: string;
}

export interface VpaxDiagnosticDiff {
  resolved: VertiPaqDiagnostic[];
  added: VertiPaqDiagnostic[];
  persisting_count: number;
}

export interface VpaxDiffReport {
  summary: VpaxDiffSummary;
  tables: VpaxTableDiff[];
  columns: VpaxColumnDiff[];
  measures: VpaxMeasureDiff[];
  diagnostics: VpaxDiagnosticDiff;
}

export interface BpaFinding {
  rule_id: string;
  rule_name: string;
  category: string;
  severity: string;
  object_type: string;
  object_name: string;
  message: string;
  recommendation: string;
}

export interface BpaRuleSummary {
  rule_id: string;
  rule_name: string;
  category: string;
  severity: string;
  count: number;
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
  rules_summary: BpaRuleSummary[];
  findings: BpaFinding[];
}

export interface LoadTestConfig {
  virtual_users: number;
  iterations_per_user: number;
  max_duration_secs: number;
  ramp_up_ms: number;
  clear_cache_before: boolean;
  max_rows: number;
  queries: { name: string; query: string }[];
}

export interface LoadTestLatencyBucket {
  label: string;
  min_ms: number;
  max_ms: number;
  count: number;
}

export interface LoadTestQuerySummary {
  query_name: string;
  executions: number;
  successes: number;
  errors: number;
  min_ms: number;
  p50_ms: number;
  p95_ms: number;
  max_ms: number;
}

export interface LoadTestReport {
  model: string;
  executed_at_utc: string;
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
  histogram: LoadTestLatencyBucket[];
  per_query: LoadTestQuerySummary[];
  sample_errors: string[];
}

export interface DaxParameterValue {
  name: string;
  value: string;
  data_type: string;
}

export interface MeasureLineageNode {
  id: string;
  label: string;
  table_name: string;
  node_type: string;
  role: string;
  depth: number;
  expression: string;
  format_string: string;
  description?: string;
  upstream_count: number;
  downstream_count: number;
}

export interface MeasureLineageEdge {
  from_id: string;
  to_id: string;
  kind: string;
}

export interface MeasureLineageGraph {
  model_name: string;
  focus_measure: string | null;
  total_measures: number;
  upstream_count: number;
  downstream_count: number;
  has_cycles: boolean;
  nodes: MeasureLineageNode[];
  edges: MeasureLineageEdge[];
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

export interface AuditHtmlReportInput {
  title: string;
  model_name: string;
  generated_at_utc: string;
  vertipaq?: VertiPaqReport | null;
  bpa?: BpaReport | null;
  vpax_diff?: VpaxDiffReport | null;
}

export interface TmdlBundle {
  schema: ModelSchema;
  vertipaq: VertiPaqReport;
  bpa: BpaReport;
  lineage: MeasureLineageGraph;
}

export interface TimingSummaryStats {
  count: number;
  min_ms: number;
  median_ms: number;
  avg_ms: number;
  p95_ms: number;
  max_ms: number;
  avg_fe_ms?: number | null;
  avg_se_ms?: number | null;
  avg_dq_ms?: number | null;
  avg_se_queries?: number | null;
  callback_data_id_runs: number;
}

export interface BenchmarkReport {
  query_name: string;
  model: string;
  cache_cleared: boolean;
  cold_stats?: TimingSummaryStats | null;
  warm_stats?: TimingSummaryStats | null;
  warnings: string[];
}

export interface LocalPbiInstance {
  port: number;
  workspace_dir: string;
  instance_name: string;
  pid?: number | null;
  database_name?: string | null;
}

export interface AllQueriesEvent {
  event_class: string;
  event_subclass: string;
  start_time: string;
  end_time: string;
  duration_ms: number;
  cpu_ms: number;
  user: string;
  application: string;
  database_name: string;
  session_id: string;
  query_text: string;
}

export interface DaxExportTableSpec {
  table_name: string;
  columns: string[];
  target_table_name?: string | null;
}

export interface DaxExportTableOutcome {
  table_name: string;
  rows_exported: number;
  destination: string;
  elapsed_ms: number;
  error: string | null;
}

export interface ModelTable {
  name: string;
  description: string;
  is_hidden: boolean;
  is_private: boolean;
  data_category: string;
  row_count?: number | null;
}

export interface ModelColumn {
  table_name: string;
  name: string;
  data_type: string;
  is_hidden: boolean;
  is_key: boolean;
  column_type: string;
  expression: string;
  format_string: string;
  description: string;
}

export interface ModelMeasure {
  table_name: string;
  name: string;
  expression: string;
  format_string: string;
  display_folder: string;
  is_hidden: boolean;
  description: string;
}

export interface ModelRelationship {
  name: string;
  from_table: string;
  from_column: string;
  to_table: string;
  to_column: string;
  is_active: boolean;
  cross_filtering: string;
}

export interface ModelCalculationGroup {
  table_name: string;
  precedence: number;
  items: { name: string; expression: string; ordinal: number }[];
}

export interface ModelSchema {
  database_name: string;
  tables: ModelTable[];
  columns: ModelColumn[];
  measures: ModelMeasure[];
  relationships: ModelRelationship[];
  calculation_groups: ModelCalculationGroup[];
}

export interface LaunchArgs {
  server: string | null;
  database: string | null;
  vpax_path?: string | null;
}

export interface ActiveSessionItem {
  session_id: string;
  status: string;
  login_name: string;
  database_name: string;
  command: string;
  wait_type: string;
  blocking_session_id: string;
  cpu_ms: number;
  elapsed_ms: number;
  sql_text: string;
}

export interface QueryHistoryEntry {
  id: string;
  timestamp: number;
  connectionId: string;
  connectionName: string;
  engine: EngineKind;
  database: string;
  sql: string;
  durationMs: number;
  rowCount: number;
  status: "ok" | "error";
}

export interface ObjectItem {
  schema: string;
  name: string;
  kind:
    | "TABLE"
    | "VIEW"
    | "PROCEDURE"
    | "FUNCTION"
    | "CALC_GROUP"
    | "CALC_COLUMN"
    | "MEASURE_DEPS"
    | "NOTEBOOK"
    | "PIPELINE"
    | "COPY_JOB"
    | "FABRIC_ITEM";
  item_id?: string;
  item_type?: string;
  lineage_id?: string | null;
}

export interface ColumnItem {
  name: string;
  data_type: string;
  nullable: boolean;
  is_primary_key: boolean;
}

export interface ImportColumnSpec {
  name: string;
  inferred_sql_type: string;
  nullable: boolean;
}

export interface ImportPreview {
  file_path: string;
  suggested_table: string;
  columns: ImportColumnSpec[];
  sample_rows: (string | null)[][];
  total_rows: number;
}

export interface QueryTab {
  id: string;
  starter?: boolean;
  title: string;
  definitionPreview?: "py" | "json";
  filePath?: string | null;
  dirty?: boolean;
  connectionId: string | null;
  database: string;
  sql: string;
  running: boolean;
  result: QueryResultPayload | null;
  error: string | null;
  activeOutputTab: "results" | "messages" | "plan" | "timings";
  preferredTimingsSubTab?: "se" | "physical" | "logical";
  activeResultSetIdx: number;
  failedRequest?: {
    runId: number;
    connectionId: string;
    database: string;
    sql: string;
    planMode: "none" | "estimated" | "actual";
    effectiveEstPlan: boolean;
    effectiveActPlan: boolean;
    maxRows: number;
    scalarPreview: boolean;
  } | null;
}

export type ThemeMode = "dark" | "light" | "system";

export interface AppSettings {
  theme: ThemeMode;
  editorFontSize: number;
  maxRows: number;
  wordWrap: boolean;
  lineNumbers: boolean;
  minimap: boolean;
  intellisense: boolean;
  defaultDaxTimings?: boolean;
  defaultDaxPlan?: boolean;
  disableQueryBuilderComments?: boolean;
}

export const DEFAULT_SETTINGS: AppSettings = {
  theme: "light",
  editorFontSize: 13,
  maxRows: 50000,
  wordWrap: false,
  lineNumbers: true,
  minimap: false,
  intellisense: true,
  defaultDaxTimings: false,
  defaultDaxPlan: false,
  disableQueryBuilderComments: false,
};

export type AiProviderKind = "openai" | "gemini" | "azure_openai" | "openai_compatible";

export interface AiConfig {
  provider: AiProviderKind;
  endpoint: string;
  model: string;
  api_key: string;
  tenant_id: string;
  use_entra_sso: boolean;
  auto_dry_run: boolean;
}

export interface AiChatTurn {
  role: "user" | "assistant";
  content: string;
}

export interface AiSqlResponse {
  explanation: string;
  sql: string | null;
  is_read_only: boolean;
  model_used: string;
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
  min_val: string | null;
  max_val: string | null;
  avg_val: number | null;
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

export interface SchemaDiffCol {
  column: string;
  status: "same" | "added" | "removed" | "modified";
  source_type: string | null;
  target_type: string | null;
  source_nullable: boolean | null;
  target_nullable: boolean | null;
}

export interface DataDiffCell {
  key: string;
  column: string;
  source_val: string | null;
  target_val: string | null;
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

export interface ErNode {
  id: string;
  schema: string;
  name: string;
  kind: "TABLE" | "VIEW";
  columns: ColumnItem[];
}

export interface ErEdge {
  from_id: string;
  to_id: string;
  kind: "fk" | "lineage";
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
  visibility: "Visible" | "Hidden" | "Tooltip" | "Drillthrough" | string;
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
  object_type: "measure" | "column" | string;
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

export interface E2eLineageNode {
  sql_database?: string;
  sql_reference_only?: boolean;
  sql_origin?: import("../vscode-extension/src/sqlPreview").SqlOrigin;
  id: string;
  stage:
    | "source_system"
    | "upstream_code"
    | "sql_table"
    | "sql_view"
    | "upstream_model"
    | "pbi_table"
    | "dax_measure"
    | "report_page"
    | "report_visual"
    | string;
  label: string;
  subtitle: string;
  engine: string;
  role: "focus" | "upstream" | "downstream" | "both" | "model" | string;
  depth: number;
  upstream_count: number;
  downstream_count: number;
  detail_code: string;
  description?: string;
  metadata: string[];
  page_visibility?: string | null;
  is_hidden?: boolean | null;
  binding_roles?: string[];
  visual_rect?: ReportVisualRect | null;
}

export interface E2eLineageEdge {
  from_id: string;
  to_id: string;
  edge_type:
    | "source_to_code"
    | "code_writes_table"
    | "code_reads_table"
    | "code_calls_code"
    | "code_maintains_table"
    | "sql_inferred"
    | "sql_lineage"
    | "sql_fk"
    | "partition_source"
    | "table_measure"
    | "measure_dep"
    | "page_uses"
    | "page_contains"
    | "visual_binding"
    | string;
  label: string;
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
  nodes: E2eLineageNode[];
  edges: E2eLineageEdge[];
  stage_counts: Record<string, number>;
  warnings: string[];
  mermaid: string;
  report_pages?: ReportPageLayout[];
  unused_audit?: UnusedModelAudit | null;
  column_lineage?: ColumnLineageEdge[];
  auto_attached_sql_sources?: string[];
  runtime_lineage_sources?: string[];
  auth_expired_connections?: AuthExpiredHint[];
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
  target_kind: "tmdl" | "xmla" | string;
  target_location: string;
  is_new_measure: boolean;
  before_text: string;
  after_text: string;
  unified_diff: string;
  tmsl_payload: string;
  bpa_before_score: number;
  bpa_after_score: number;
  bpa_new_findings: BpaFinding[];
  bpa_resolved_findings: BpaFinding[];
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
  bpa_health_score: number | null;
  bpa_error_count: number;
  bpa_warning_count: number;
}

export interface TableDriftItem {
  table_name: string;
  status: "added" | "removed" | "changed" | string;
  before_bytes: number;
  after_bytes: number;
  bytes_delta: number;
  before_rows: number;
  after_rows: number;
  rows_delta: number;
}

export interface SchemaDriftItem {
  object_type: "column" | "measure" | string;
  table_name: string;
  name: string;
  status: "added" | "removed" | "modified" | string;
  detail: string;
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
  bpa_score_delta: number | null;
  table_drifts: TableDriftItem[];
  schema_drifts: SchemaDriftItem[];
}

export interface SavedSnippet {
  id: string;
  name: string;
  description: string;
  engine: string;
  sql: string;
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
