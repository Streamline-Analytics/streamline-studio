//! Core data structures for `streamline-dax` (XMLA, DAX, DMVs, VertiPaq Analyzer,
//! Server Timings, Logical/Physical Query Plans, Benchmarking, and Local PBI Desktop).

use serde::{Deserialize, Serialize};

/// Connection target for executing DAX, DMVs, traces, or TMSL commands.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DaxTarget {
    /// Microsoft Fabric / Power BI Premium XMLA endpoint (`powerbi://api.powerbi.com/v1.0/myorg/<workspace>`)
    /// or direct cluster HTTPS URL (`https://wabi-...analysis.windows.net/xmla`).
    PowerBiXmla {
        /// Workspace name, `powerbi://...` URI, or resolved HTTPS XMLA endpoint.
        endpoint: String,
        /// Optional Workspace GUID (avoids workspace display-name ambiguity).
        #[serde(default)]
        workspace_id: Option<String>,
        /// Semantic Model (Catalog) name.
        #[serde(default)]
        model: String,
        /// Optional Dataset GUID (solves duplicate-dataset-name ambiguity inside a workspace).
        #[serde(default)]
        dataset_id: Option<String>,
    },
    /// Power BI REST API `executeQueries` fallback (works on Pro workspaces without XMLA).
    PowerBiRest {
        workspace_id: String,
        dataset_id: String,
        #[serde(default)]
        model: String,
    },
    /// Azure Analysis Services (`asazure://<region>.asazure.windows.net/<server>`).
    AzureAs {
        server: String,
        #[serde(default)]
        database: String,
    },
    /// Local Power BI Desktop `msmdsrv.exe` over TCP (`127.0.0.1:<port>` via `[MS-SSAS-T]` + `[MS-BINXML]`).
    LocalPbiDesktop {
        port: u16,
        #[serde(default)]
        database: String,
        #[serde(default)]
        instance_name: String,
    },
}

/// Discovered Semantic Model in a Power BI / Fabric workspace or Analysis Services server.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SemanticModelInfo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub workspace_name: String,
    #[serde(default)]
    pub xmla_endpoint: String,
    #[serde(default)]
    pub configured_by: String,
    #[serde(default)]
    pub is_refreshable: bool,
    /// True when multiple semantic models share the same display name in the workspace.
    #[serde(default)]
    pub duplicate_name: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaxColumn {
    pub name: String,
    pub data_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaxResultSet {
    pub columns: Vec<DaxColumn>,
    pub rows: Vec<Vec<Option<String>>>,
    pub truncated: bool,
    pub total_rows_read: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaxQueryResponse {
    pub result_sets: Vec<DaxResultSet>,
    /// Transport used: `"xmla_https"` | `"powerbi_rest"` | `"local_tcp_binxml"`
    pub transport: String,
    pub execution_ms: u64,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub server_timings: Option<ServerTimings>,
    #[serde(default)]
    pub query_plan: Option<DaxQueryPlan>,
}

// ---------------- Semantic Model Schema (DMVs) ----------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelTable {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub is_hidden: bool,
    #[serde(default)]
    pub data_category: String,
    #[serde(default)]
    pub is_private: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelColumn {
    pub id: String,
    pub table_id: String,
    pub table_name: String,
    pub name: String,
    pub data_type: String,
    #[serde(default)]
    pub column_type: String, // Data | Calculated | RowNumber | CalculatedTableColumn
    #[serde(default)]
    pub expression: String,
    #[serde(default)]
    pub format_string: String,
    #[serde(default)]
    pub display_folder: String,
    #[serde(default)]
    pub is_hidden: bool,
    #[serde(default)]
    pub is_key: bool,
    #[serde(default)]
    pub is_available_in_mdx: bool,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelMeasure {
    pub id: String,
    pub table_id: String,
    pub table_name: String,
    pub name: String,
    pub expression: String,
    #[serde(default)]
    pub format_string: String,
    #[serde(default)]
    pub display_folder: String,
    #[serde(default)]
    pub is_hidden: bool,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelRelationship {
    pub id: String,
    pub name: String,
    pub from_table: String,
    pub from_column: String,
    pub to_table: String,
    pub to_column: String,
    pub is_active: bool,
    /// SingleDirection | BothDirections
    pub cross_filtering: String,
    pub from_cardinality: String,
    pub to_cardinality: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelPartition {
    pub id: String,
    pub table_name: String,
    pub name: String,
    /// Import | DirectQuery | Dual | DirectLake
    pub mode: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub query_definition: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelCalculationGroup {
    pub table_name: String,
    pub precedence: i64,
    pub items: Vec<ModelCalculationItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelCalculationItem {
    pub name: String,
    pub ordinal: i64,
    pub expression: String,
    #[serde(default)]
    pub format_string_expression: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelSchema {
    pub database_name: String,
    pub tables: Vec<ModelTable>,
    pub columns: Vec<ModelColumn>,
    pub measures: Vec<ModelMeasure>,
    pub relationships: Vec<ModelRelationship>,
    pub partitions: Vec<ModelPartition>,
    pub calculation_groups: Vec<ModelCalculationGroup>,
}

// ---------------- VertiPaq Analyzer & .vpax ----------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VertiPaqOptions {
    /// If true, run optional batched DAX data queries (MIN/MAX/RI checks).
    /// Defaults to `false` (DMV-only: completes in <2s and never overloads Tabular).
    #[serde(default)]
    pub read_stats_from_data: bool,
    /// Number of columns per batch when `read_stats_from_data` is true.
    #[serde(default = "default_stats_batch_size")]
    pub stats_column_batch_size: usize,
    /// Sample limit for RI violation checks.
    #[serde(default = "default_ri_sample")]
    pub sample_referential_integrity_violations: usize,
}

fn default_stats_batch_size() -> usize {
    25
}

fn default_ri_sample() -> usize {
    5
}

impl Default for VertiPaqOptions {
    fn default() -> Self {
        Self {
            read_stats_from_data: false,
            stats_column_batch_size: default_stats_batch_size(),
            sample_referential_integrity_violations: default_ri_sample(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VertiPaqColumnMetric {
    pub table_name: String,
    pub column_name: String,
    pub data_type: String,
    pub encoding: String, // HASH | VALUE | UNKNOWN
    pub cardinality: u64,
    pub data_size_bytes: u64,
    pub dictionary_size_bytes: u64,
    pub hierarchy_size_bytes: u64,
    pub total_size_bytes: u64,
    pub pct_of_table: f64,
    pub pct_of_model: f64,
    pub segments_count: u64,
    pub is_available_in_mdx: bool,
    pub is_hidden: bool,
    pub column_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VertiPaqTableMetric {
    pub table_name: String,
    pub row_count: u64,
    pub columns_count: usize,
    pub partitions_count: usize,
    pub data_size_bytes: u64,
    pub dictionary_size_bytes: u64,
    pub hierarchy_size_bytes: u64,
    pub relationships_size_bytes: u64,
    pub total_size_bytes: u64,
    pub pct_of_model: f64,
    pub ri_violations: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VertiPaqRelationshipMetric {
    pub name: String,
    pub from_table: String,
    pub from_column: String,
    pub to_table: String,
    pub to_column: String,
    pub is_active: bool,
    pub cross_filtering: String,
    pub from_cardinality: u64,
    pub to_cardinality: u64,
    pub used_size_bytes: u64,
    pub missing_keys: u64,
    pub invalid_rows: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VertiPaqDiagnostic {
    /// "high" | "medium" | "info"
    pub severity: String,
    pub category: String,
    pub object: String,
    pub message: String,
    pub recommendation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VertiPaqSummary {
    pub model_name: String,
    pub collected_at_utc: String,
    pub total_size_bytes: u64,
    pub table_count: usize,
    pub column_count: usize,
    pub measure_count: usize,
    pub relationship_count: usize,
    pub max_table_rows: u64,
    pub dmv_only: bool,
    pub collection_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VertiPaqReport {
    pub summary: VertiPaqSummary,
    pub tables: Vec<VertiPaqTableMetric>,
    pub columns: Vec<VertiPaqColumnMetric>,
    pub relationships: Vec<VertiPaqRelationshipMetric>,
    pub diagnostics: Vec<VertiPaqDiagnostic>,
}

// ---------------- Phase 2: Server Timings & Query Plans ----------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StorageEngineEvent {
    pub line: usize,
    /// "VertiPaqScan" | "VertiPaqScanInternal" | "VertiPaqCacheMatch" | "DirectQuery"
    pub subclass: String,
    pub duration_ms: u64,
    pub cpu_ms: u64,
    pub parallelism: f64,
    pub estimated_rows: Option<u64>,
    pub estimated_kb: Option<u64>,
    pub cache_hit: bool,
    pub has_callback_data_id: bool,
    pub query_text: String,
    #[serde(default)]
    pub start_time: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerTimings {
    pub total_ms: u64,
    pub fe_ms: u64,
    pub fe_pct: f64,
    pub se_ms: u64,
    pub se_pct: f64,
    pub se_cpu_ms: u64,
    pub se_parallelism: f64,
    pub se_queries: usize,
    pub se_cache_hits: usize,
    pub dq_ms: u64,
    pub dq_queries: usize,
    pub callback_data_id_count: usize,
    pub events: Vec<StorageEngineEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaxPlanNode {
    pub line: usize,
    pub indent: usize,
    pub operator: String,
    pub detail: String,
    pub records: Option<u64>,
    pub children: Vec<DaxPlanNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaxQueryPlan {
    pub logical_plan: Vec<DaxPlanNode>,
    pub physical_plan: Vec<DaxPlanNode>,
    pub raw_logical: String,
    pub raw_physical: String,
}

// ---------------- Benchmarks (Single & Query-Group) ----------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkConfig {
    pub cold_runs: usize,
    pub warm_runs: usize,
    /// Whether to collect XMLA Trace Server Timings (FE/SE/DQ/CALLBACKDATAID) per run.
    #[serde(default = "default_true")]
    pub collect_server_timings: bool,
    /// Maximum rows to materialize per run (0 = count only / 1000 default).
    #[serde(default = "default_bench_max_rows")]
    pub max_rows: usize,
}

fn default_true() -> bool {
    true
}

fn default_bench_max_rows() -> usize {
    10_000
}

impl Default for BenchmarkConfig {
    fn default() -> Self {
        Self {
            cold_runs: 3,
            warm_runs: 5,
            collect_server_timings: true,
            max_rows: default_bench_max_rows(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkRunSample {
    pub iteration: usize,
    /// "cold" | "warm"
    pub cache_state: String,
    pub total_ms: u64,
    pub fe_ms: Option<u64>,
    pub se_ms: Option<u64>,
    pub se_cpu_ms: Option<u64>,
    pub se_queries: Option<usize>,
    pub se_cache_hits: Option<usize>,
    pub dq_ms: Option<u64>,
    pub callback_data_id_count: Option<usize>,
    pub rows_returned: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimingSummaryStats {
    pub count: usize,
    pub min_ms: u64,
    pub median_ms: f64,
    pub avg_ms: f64,
    pub p95_ms: f64,
    pub max_ms: u64,
    pub avg_fe_ms: Option<f64>,
    pub avg_se_ms: Option<f64>,
    pub avg_dq_ms: Option<f64>,
    pub avg_se_queries: Option<f64>,
    pub callback_data_id_runs: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkReport {
    pub query_name: String,
    pub model: String,
    pub cache_cleared: bool,
    pub cold_stats: Option<TimingSummaryStats>,
    pub warm_stats: Option<TimingSummaryStats>,
    pub samples: Vec<BenchmarkRunSample>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryGroupItem {
    pub name: String,
    pub query: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryGroupBenchmarkReport {
    pub model: String,
    pub executed_at_utc: String,
    pub total_queries: usize,
    pub results: Vec<BenchmarkReport>,
}

// ---------------- Phase 3: Local Power BI Desktop Discovery ----------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalPbiInstance {
    pub port: u16,
    pub workspace_dir: String,
    pub instance_name: String,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub database_name: Option<String>,
}

// ---------------- Phase 4: All Queries Multi-Session Trace ----------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AllQueriesEvent {
    pub start_time: String,
    pub end_time: String,
    pub duration_ms: u64,
    pub cpu_ms: u64,
    pub event_class: String,
    pub event_subclass: String,
    pub user: String,
    pub application: String,
    pub database_name: String,
    pub session_id: String,
    pub query_text: String,
}
