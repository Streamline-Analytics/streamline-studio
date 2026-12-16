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
  | "sqlite";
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
  | "none";

export interface ConnectionProfile {
  id: string;
  name: string;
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
  plan_mode?: "estimated" | "actual" | null;
  missing_indexes?: MissingIndexHint[];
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
  kind: "TABLE" | "VIEW" | "PROCEDURE" | "FUNCTION";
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
  title: string;
  filePath?: string | null;
  dirty?: boolean;
  connectionId: string | null;
  database: string;
  sql: string;
  running: boolean;
  result: QueryResultPayload | null;
  error: string | null;
  activeOutputTab: "results" | "messages" | "plan";
  activeResultSetIdx: number;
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
}

export const DEFAULT_SETTINGS: AppSettings = {
  theme: "light",
  editorFontSize: 13,
  maxRows: 50000,
  wordWrap: false,
  lineNumbers: true,
  minimap: false,
  intellisense: true,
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
  database: string;
  nodes: ErNode[];
  edges: ErEdge[];
  mermaid_er: string;
  mermaid_lineage: string;
}

export interface SavedSnippet {
  id: string;
  name: string;
  description: string;
  engine: string;
  sql: string;
}
