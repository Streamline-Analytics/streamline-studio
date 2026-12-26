use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EngineKind {
    Fabric,
    #[default]
    SqlServer,
    Athena,
    Snowflake,
    Databricks,
    // Tier 1
    Postgres,
    Bigquery,
    Duckdb,
    // Tier 2
    Mysql,
    Clickhouse,
    Trino,
    Sqlite,
    // Semantic Models (DAX / XMLA / VertiPaq / Local PBI Desktop)
    PowerBi,
}

impl EngineKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            EngineKind::Fabric => "fabric",
            EngineKind::SqlServer => "sql_server",
            EngineKind::Athena => "athena",
            EngineKind::Snowflake => "snowflake",
            EngineKind::Databricks => "databricks",
            EngineKind::Postgres => "postgres",
            EngineKind::Bigquery => "bigquery",
            EngineKind::Duckdb => "duckdb",
            EngineKind::Mysql => "mysql",
            EngineKind::Clickhouse => "clickhouse",
            EngineKind::Trino => "trino",
            EngineKind::Sqlite => "sqlite",
            EngineKind::PowerBi => "power_bi",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    EntraSso,
    AzureCli,
    SqlAuth,
    AccessToken,
    AwsSso,
    AwsProfile,
    AwsKeys,
    Pat,
    ExternalBrowser,
    DatabricksCli,
    // New Tier 1 / Tier 2 auth modes
    GoogleSso,
    ServiceAccount,
    GcloudCli,
    LocalFile,
    MotherDuck,
    LocalDesktop,
    #[default]
    None,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ConnectionProfile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub group: String,
    pub engine: EngineKind,
    pub auth_mode: AuthMode,
    // Host / Port / DB / User / Password / Token
    #[serde(default)]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default)]
    pub database: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub trust_server_certificate: bool,
    // Amazon Athena fields
    #[serde(default)]
    pub aws_profile: String,
    #[serde(default)]
    pub aws_region: String,
    #[serde(default)]
    pub catalog: String,
    #[serde(default)]
    pub workgroup: String,
    #[serde(default)]
    pub s3_output_location: String,
    #[serde(default)]
    pub result_fetcher: String,
    // Snowflake & Databricks fields
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub warehouse: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub schema_name: String,
    #[serde(default)]
    pub http_path: String,
    #[serde(default)]
    pub tenant_id: String,
    // Native pure-Rust AWS IAM Identity Center (SSO) fields
    #[serde(default)]
    pub aws_sso_start_url: String,
    #[serde(default)]
    pub aws_sso_region: String,
    #[serde(default)]
    pub aws_sso_account_id: String,
    #[serde(default)]
    pub aws_sso_role_name: String,
    // DuckDB / SQLite local file path (empty or ":memory:" for in-memory)
    #[serde(default)]
    pub file_path: String,
    // Google BigQuery fields
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub service_account_json: String,
    #[serde(default)]
    pub google_client_id: String,
    #[serde(default)]
    pub google_client_secret: String,
    // Postgres / MySQL / ClickHouse / Trino TLS flag ("disable" | "prefer" | "require")
    #[serde(default)]
    pub ssl_mode: String,
    // Pure-Rust SSH Bastion Tunnel (russh) — works on VPC Postgres, MySQL, SQL Server, ClickHouse, Trino
    #[serde(default)]
    pub ssh_enabled: bool,
    #[serde(default)]
    pub ssh_host: String,
    #[serde(default = "default_ssh_port")]
    pub ssh_port: u16,
    #[serde(default)]
    pub ssh_user: String,
    #[serde(default)]
    pub ssh_password: String,
    #[serde(default)]
    pub ssh_key_path: String,
    #[serde(default)]
    pub ssh_passphrase: String,
}

fn default_port() -> u16 {
    1433
}

fn default_ssh_port() -> u16 {
    22
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnDef {
    pub name: String,
    pub data_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResultSetGrid {
    pub columns: Vec<ColumnDef>,
    pub rows: Vec<Vec<Option<String>>>,
    pub truncated: bool,
    pub total_rows_read: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryMessage {
    pub level: String, // "info" | "warning" | "error"
    pub text: String,
    pub line: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanOperator {
    pub id: String,
    pub physical_op: String,
    pub logical_op: String,
    pub estimated_cost_pct: f64,
    pub subtree_cost: f64,
    pub estimated_rows: f64,
    #[serde(default)]
    pub actual_rows: Option<f64>,
    #[serde(default)]
    pub actual_elapsed_ms: Option<f64>,
    #[serde(default)]
    pub actual_cpu_ms: Option<f64>,
    pub object_name: Option<String>,
    pub children: Vec<PlanOperator>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MissingIndexHint {
    pub impact_pct: f64,
    pub database: String,
    pub schema: String,
    pub table: String,
    pub equality_cols: Vec<String>,
    pub inequality_cols: Vec<String>,
    pub include_cols: Vec<String>,
    pub create_sql: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryResultPayload {
    pub result_sets: Vec<ResultSetGrid>,
    pub messages: Vec<QueryMessage>,
    pub execution_ms: u64,
    pub engine_ms: Option<i64>,
    pub data_scanned_bytes: Option<i64>,
    pub plan_xml: Option<String>,
    pub plan_tree: Option<PlanOperator>,
    #[serde(default)]
    pub plan_mode: Option<String>, // "estimated" | "actual"
    #[serde(default)]
    pub missing_indexes: Vec<MissingIndexHint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_timings: Option<streamline_dax::models::ServerTimings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dax_plan: Option<streamline_dax::models::DaxQueryPlan>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveSessionItem {
    pub session_id: String,
    pub status: String,
    pub login_name: String,
    pub database_name: String,
    pub command: String,
    pub wait_type: String,
    pub blocking_session_id: String,
    pub cpu_ms: i64,
    pub elapsed_ms: i64,
    pub sql_text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObjectItem {
    pub schema: String,
    pub name: String,
    pub kind: String, // "TABLE" | "VIEW" | "PROCEDURE" | "FUNCTION"
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnItem {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub is_primary_key: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportColumnSpec {
    pub name: String,
    pub inferred_sql_type: String,
    pub nullable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportPreview {
    pub file_path: String,
    pub suggested_table: String,
    pub columns: Vec<ImportColumnSpec>,
    pub sample_rows: Vec<Vec<Option<String>>>,
    pub total_rows: usize,
}

// ---------- Power-User Feature Models (v0.5.0) ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TopValueItem {
    pub value: String,
    pub count: usize,
    pub pct: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnProfileStats {
    pub name: String,
    pub data_type: String,
    pub total_rows: usize,
    pub null_count: usize,
    pub null_pct: f64,
    pub distinct_count: usize,
    pub min_val: Option<String>,
    pub max_val: Option<String>,
    pub avg_val: Option<f64>,
    pub min_len: usize,
    pub max_len: usize,
    pub top_values: Vec<TopValueItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableProfileReport {
    pub title: String,
    pub row_count: usize,
    pub column_count: usize,
    pub truncated: bool,
    pub columns: Vec<ColumnProfileStats>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchemaDiffCol {
    pub column: String,
    pub status: String, // "same" | "added" | "removed" | "modified"
    pub source_type: Option<String>,
    pub target_type: Option<String>,
    pub source_nullable: Option<bool>,
    pub target_nullable: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DataDiffCell {
    pub key: String,
    pub column: String,
    pub source_val: Option<String>,
    pub target_val: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffTarget {
    pub profile: ConnectionProfile,
    pub database: String,
    pub schema: String,
    pub table: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffRequest {
    pub source: DiffTarget,
    pub target: DiffTarget,
    #[serde(default)]
    pub key_columns: Vec<String>,
    #[serde(default = "default_diff_limit")]
    pub sample_limit: usize,
}

fn default_diff_limit() -> usize {
    2000
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffReport {
    pub schema_diffs: Vec<SchemaDiffCol>,
    pub migration_sql: String,
    pub source_row_count: usize,
    pub target_row_count: usize,
    pub key_columns_used: Vec<String>,
    pub only_in_source_keys: Vec<String>,
    pub only_in_target_keys: Vec<String>,
    pub changed_cells: Vec<DataDiffCell>,
    pub matched_rows: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErNode {
    pub id: String,
    pub schema: String,
    pub name: String,
    pub kind: String, // "TABLE" | "VIEW"
    pub columns: Vec<ColumnItem>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ddl: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SqlLineageSource {
    pub profile: ConnectionProfile,
    #[serde(default)]
    pub database: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct E2eTraceOptions {
    #[serde(default)]
    pub include_live_reports: bool,
    #[serde(default)]
    pub include_upstream_code: bool,
    #[serde(default)]
    pub force_refresh_cache: bool,
    #[serde(default)]
    pub repo_path: Option<String>,
    /// Automatically resolve and attach matching saved SQL connections from Semantic Model partitions (v1.1.0)
    #[serde(default)]
    pub auto_attach_sql: bool,
}

/// Persisted custom Object Explorer ordering for folders and connections across Desktop, VS Code, and Cursor (v1.1.0).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExplorerOrder {
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub folder_order: Vec<String>,
    /// Maps folder name (`""` for ungrouped root) -> ordered list of connection IDs
    #[serde(default)]
    pub connection_order: std::collections::HashMap<String, Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErEdge {
    pub from_id: String,
    pub to_id: String,
    pub kind: String, // "fk" | "lineage"
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErGraph {
    pub database: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    pub nodes: Vec<ErNode>,
    pub edges: Vec<ErEdge>,
    pub mermaid_er: String,
    pub mermaid_lineage: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FederationSource {
    pub alias: String,
    pub profile: ConnectionProfile,
    #[serde(default)]
    pub database: String,
    pub sql: String,
    #[serde(default = "default_fed_rows")]
    pub max_rows: usize,
}

fn default_fed_rows() -> usize {
    25_000
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FederationRequest {
    pub sources: Vec<FederationSource>,
    pub federated_sql: String,
    #[serde(default = "default_fed_rows")]
    pub max_rows: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedSnippet {
    pub id: String,
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub engine: String, // "" = all engines
    pub sql: String,
}
