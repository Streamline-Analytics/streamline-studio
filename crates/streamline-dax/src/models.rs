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
    pub summarize_by: String,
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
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
    /// M11: Explicit RI check state ("checked" | "skipped" | "failed" | "unchecked")
    #[serde(default)]
    pub ri_check_status: String,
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

fn default_true_flag() -> bool {
    true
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
    /// M12: False when one or more storage DMVs failed or returned absent rowsets
    #[serde(default = "default_true_flag")]
    pub storage_metrics_complete: bool,
    #[serde(default)]
    pub ri_checked_count: usize,
    #[serde(default)]
    pub ri_skipped_count: usize,
    #[serde(default)]
    pub ri_failed_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VertiPaqReport {
    pub summary: VertiPaqSummary,
    pub tables: Vec<VertiPaqTableMetric>,
    pub columns: Vec<VertiPaqColumnMetric>,
    pub relationships: Vec<VertiPaqRelationshipMetric>,
    pub diagnostics: Vec<VertiPaqDiagnostic>,
    #[serde(default)]
    pub measures: Vec<ModelMeasure>,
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

// ---------------- v0.8.0: .vpax Before vs After Diff ----------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VpaxDiffSummary {
    pub before_model: String,
    pub after_model: String,
    pub before_collected_at: String,
    pub after_collected_at: String,
    pub before_size_bytes: u64,
    pub after_size_bytes: u64,
    pub size_delta_bytes: i64,
    pub size_delta_pct: f64,
    pub before_table_count: usize,
    pub after_table_count: usize,
    pub table_count_delta: i64,
    pub before_column_count: usize,
    pub after_column_count: usize,
    pub column_count_delta: i64,
    pub before_measure_count: usize,
    pub after_measure_count: usize,
    pub measure_count_delta: i64,
    pub before_relationship_count: usize,
    pub after_relationship_count: usize,
    pub relationship_count_delta: i64,
    pub ri_violations_before: u64,
    pub ri_violations_after: u64,
    pub ri_violations_delta: i64,
    pub diagnostics_resolved: usize,
    pub diagnostics_added: usize,
    /// M12: True when either before or after VertiPaq capture had incomplete storage DMV metrics
    #[serde(default)]
    pub storage_metrics_incomplete: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VpaxTableDiff {
    pub table_name: String,
    /// "added" | "removed" | "changed" | "unchanged"
    pub status: String,
    pub before_rows: u64,
    pub after_rows: u64,
    pub rows_delta: i64,
    pub before_bytes: u64,
    pub after_bytes: u64,
    pub bytes_delta: i64,
    pub bytes_delta_pct: f64,
    pub data_delta_bytes: i64,
    pub dict_delta_bytes: i64,
    pub hier_delta_bytes: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VpaxColumnDiff {
    pub table_name: String,
    pub column_name: String,
    /// "added" | "removed" | "changed" | "unchanged"
    pub status: String,
    pub before_cardinality: u64,
    pub after_cardinality: u64,
    pub cardinality_delta: i64,
    pub before_bytes: u64,
    pub after_bytes: u64,
    pub bytes_delta: i64,
    pub before_encoding: String,
    pub after_encoding: String,
    pub encoding_changed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VpaxMeasureDiff {
    pub table_name: String,
    pub measure_name: String,
    /// "added" | "removed" | "modified"
    pub status: String,
    pub before_expression: String,
    pub after_expression: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VpaxDiagnosticDiff {
    pub resolved: Vec<VertiPaqDiagnostic>,
    pub added: Vec<VertiPaqDiagnostic>,
    pub persisting_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VpaxDiffReport {
    pub summary: VpaxDiffSummary,
    pub tables: Vec<VpaxTableDiff>,
    pub columns: Vec<VpaxColumnDiff>,
    pub measures: Vec<VpaxMeasureDiff>,
    pub diagnostics: VpaxDiagnosticDiff,
}

// ---------------- v0.8.0: Best Practice Analyzer (BPA) ----------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BpaFinding {
    pub rule_id: String,
    pub rule_name: String,
    /// "Performance" | "DAX Expressions" | "Formatting & UX" | "Maintenance" | "Error Prevention"
    pub category: String,
    /// "error" | "warning" | "info"
    pub severity: String,
    /// "Table" | "Column" | "Measure" | "Relationship" | "Model"
    pub object_type: String,
    pub object_name: String,
    pub message: String,
    pub recommendation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BpaRuleSummary {
    pub rule_id: String,
    pub rule_name: String,
    pub category: String,
    pub severity: String,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BpaReport {
    pub model_name: String,
    /// "live" | "vpax" | "tmdl"
    pub source_kind: String,
    pub analyzed_at_utc: String,
    /// 0..=100 overall model health score
    pub health_score: u8,
    pub total_rules_evaluated: usize,
    pub error_count: usize,
    pub warning_count: usize,
    pub info_count: usize,
    pub rules_summary: Vec<BpaRuleSummary>,
    pub findings: Vec<BpaFinding>,
}

// ---------------- v0.8.0: Concurrent Load Tester ----------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoadTestConfig {
    /// Virtual concurrent users (clamped 1..=32)
    pub virtual_users: usize,
    /// Iterations per user (clamped 1..=100)
    pub iterations_per_user: usize,
    /// Hard wall-clock ceiling in seconds (clamped 5..=180)
    #[serde(default = "default_load_max_secs")]
    pub max_duration_secs: u64,
    /// Optional stagger between spawning each virtual user in ms (0..=5000)
    #[serde(default)]
    pub ramp_up_ms: u64,
    /// Optional ClearCache before starting load test (default false — safe for Prod)
    #[serde(default)]
    pub clear_cache_before: bool,
    /// Row cap per query execution (clamped 1..=5000)
    #[serde(default = "default_load_max_rows")]
    pub max_rows: usize,
    /// Single query or multi-visual playlist
    pub queries: Vec<QueryGroupItem>,
}

fn default_load_max_secs() -> u64 {
    60
}

fn default_load_max_rows() -> usize {
    500
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoadTestLatencyBucket {
    pub label: String,
    pub min_ms: u64,
    pub max_ms: u64,
    pub count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoadTestQuerySummary {
    pub query_name: String,
    pub executions: usize,
    pub successes: usize,
    pub errors: usize,
    pub min_ms: u64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub max_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoadTestReport {
    pub model: String,
    pub executed_at_utc: String,
    pub virtual_users: usize,
    pub total_executions: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub throttled_429: usize,
    pub timeouts: usize,
    pub cancelled: bool,
    pub elapsed_ms: u64,
    pub queries_per_sec: f64,
    pub min_ms: u64,
    pub p50_ms: f64,
    pub p90_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub max_ms: u64,
    pub avg_ms: f64,
    pub histogram: Vec<LoadTestLatencyBucket>,
    pub per_query: Vec<LoadTestQuerySummary>,
    #[serde(default)]
    pub sample_errors: Vec<String>,
}

// ---------------- v0.8.0: Parameterized DAX (@param) ----------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaxParameterValue {
    pub name: String,
    pub value: String,
    /// "string" | "integer" | "decimal" | "boolean" | "date" | "raw"
    #[serde(default = "default_param_type")]
    pub data_type: String,
}

fn default_param_type() -> String {
    "string".to_string()
}

// ---------------- v0.8.0: DAX Measure Dependency & Blast-Radius Graph ----------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeasureLineageNode {
    pub id: String,
    pub label: String,
    pub table_name: String,
    /// "measure" | "column"
    pub node_type: String,
    /// "focus" | "upstream" | "downstream" | "both" | "model"
    pub role: String,
    pub depth: usize,
    #[serde(default)]
    pub expression: String,
    #[serde(default)]
    pub format_string: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub upstream_count: usize,
    #[serde(default)]
    pub downstream_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeasureLineageEdge {
    pub from_id: String,
    pub to_id: String,
    /// "uses_measure" | "uses_column"
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeasureLineageGraph {
    pub model_name: String,
    pub focus_measure: Option<String>,
    pub total_measures: usize,
    pub upstream_count: usize,
    pub downstream_count: usize,
    pub has_cycles: bool,
    pub nodes: Vec<MeasureLineageNode>,
    pub edges: Vec<MeasureLineageEdge>,
    pub mermaid: String,
}

// ---------------- v0.8.0: Semantic Model Refresh History ----------------

/// A submission receipt is separate from a history entry. HTTP 202 says
/// nothing about whether Power BI has started or completed the refresh.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefreshReceipt {
    pub request_id: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefreshHistoryEntry {
    pub request_id: String,
    pub id: String,
    /// "Scheduled" | "OnDemand" | "ViaApi" | "ViaEnhancedApi" | etc.
    pub refresh_type: String,
    /// "Completed" | "Failed" | "Unknown" | "Disabled"
    pub status: String,
    pub start_time: String,
    pub end_time: String,
    pub duration_secs: Option<u64>,
    #[serde(default)]
    pub error_message: String,
    /// Selected diagnostic fields only. The original may contain connection strings.
    #[serde(default)]
    pub service_exception_json: String,
}

// ---------------- v0.8.0: Unified Executive HTML Health Report ----------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditHtmlReportInput {
    pub title: String,
    pub model_name: String,
    pub generated_at_utc: String,
    #[serde(default)]
    pub vertipaq: Option<VertiPaqReport>,
    #[serde(default)]
    pub bpa: Option<BpaReport>,
    #[serde(default)]
    pub vpax_diff: Option<VpaxDiffReport>,
}

// ---------------- v0.8.0–v1.0.0: End-to-End Cross-Stack Lineage ----------------

/// Optional SQL-layer node fed from Tier 1 / Tier 2 SQL ER & View Lineage into E2E Lineage.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalSqlNode {
    pub id: String,
    pub schema: String,
    pub name: String,
    /// "TABLE" | "VIEW"
    pub kind: String,
    pub engine: String,
    pub database: String,
    #[serde(default)]
    pub columns: Vec<String>,
    #[serde(default)]
    pub ddl: String,
}

/// Optional SQL-layer edge (`lineage` or `fk`) fed from SQL ER & View Lineage into E2E Lineage.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalSqlEdge {
    pub from_id: String,
    pub to_id: String,
    /// "lineage" | "fk"
    pub kind: String,
    pub label: String,
}

/// Upstream Source System or Notebook / Pipeline / Stored Procedure / Task node (v1.0.0).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalUpstreamNode {
    pub id: String,
    /// "source_system" | "upstream_code"
    pub stage: String,
    pub label: String,
    pub subtitle: String,
    /// e.g. "fabric" | "databricks" | "snowflake" | "athena" | "sql_server" | "bigquery" |
    /// "postgres" | "mysql" | "clickhouse" | "trino" | "duckdb" | "sqlite" | "dbt" | "pyspark" | "rest_api" | "s3" | "adls" | "kafka"
    pub engine: String,
    #[serde(default)]
    pub detail_code: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub metadata: Vec<String>,
}

/// Directed edge from Source System → Notebook/Pipeline/Proc → SQL Table/View (v1.0.0).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExternalUpstreamEdge {
    pub from_id: String,
    pub to_id: String,
    /// Target matching hints when `to_id` or `from_id` refers to an external SQL table (`db`, `schema`, `table`).
    #[serde(default)]
    pub target_db: String,
    #[serde(default)]
    pub target_schema: String,
    #[serde(default)]
    pub target_table: String,
    /// "source_to_code" | "code_writes_table" | "code_reads_table" | "code_maintains_table" | "code_calls_code"
    pub edge_type: String,
    #[serde(default)]
    pub label: String,
}

/// Canvas bounding box & metadata for a visual on a Power BI Report Page (v0.9.0 Mini Wireframe).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportVisualRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub page_width: f64,
    pub page_height: f64,
    pub page_id: String,
    pub visual_type: String,
    #[serde(default)]
    pub is_hidden: bool,
    #[serde(default)]
    pub title: String,
}

/// Single visual slot inside a Report Page Wireframe (v0.9.0).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportVisualWireframeItem {
    pub node_id: String,
    pub visual_id: String,
    pub title: String,
    pub visual_type: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    #[serde(default)]
    pub is_hidden: bool,
    /// `(measure_name, binding_role)`
    #[serde(default)]
    pub measure_bindings: Vec<(String, String)>,
    /// `(table.column, binding_role)`
    #[serde(default)]
    pub column_bindings: Vec<(String, String)>,
}

/// Complete page geometry + visual layout for rendering the interactive Mini Report Page Wireframe (v0.9.0).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportPageLayout {
    pub node_id: String,
    pub report_name: String,
    pub page_id: String,
    pub page_name: String,
    /// "Visible" | "Hidden" | "Tooltip" | "Drillthrough"
    pub visibility: String,
    pub width: f64,
    pub height: f64,
    #[serde(default)]
    pub page_filter_measures: Vec<String>,
    #[serde(default)]
    pub page_filter_columns: Vec<String>,
    #[serde(default)]
    pub visuals: Vec<ReportVisualWireframeItem>,
}

/// Unused measure or orphan column discovered across traced Semantic Models + Reports (v0.9.0).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnusedObjectItem {
    pub model_name: String,
    pub table_name: String,
    pub name: String,
    /// "measure" | "column"
    pub object_type: String,
    #[serde(default)]
    pub data_type: String,
    #[serde(default)]
    pub is_hidden: bool,
    #[serde(default)]
    pub reason: String,
}

/// Measure Killer-style Unused Measures & Orphan Columns Audit summary (v0.9.0).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnusedModelAudit {
    pub reports_scanned: usize,
    pub total_measures: usize,
    pub used_measures: usize,
    pub unused_measures: Vec<UnusedObjectItem>,
    pub total_columns: usize,
    pub used_columns: usize,
    pub unused_columns: Vec<UnusedObjectItem>,
    pub note: String,
}

/// Local routing information for an object retrieved from a SQL catalog.
/// Synthetic references, imported diagrams and offline exports have no route.
#[derive(Debug, Clone, Serialize)]
pub struct SqlNodeOrigin {
    pub connection_id: String,
    pub database: String,
    pub schema: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct E2eLineageNode {
    pub id: String,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub sql_origin: Option<SqlNodeOrigin>,
    /// Display-only database/lakehouse, also available on qualified references and offline exports.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sql_database: String,
    /// This object is mentioned in code, DDL or model metadata but absent from the loaded catalog.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sql_reference_only: bool,
    /// "source_system" | "upstream_code" | "sql_table" | "sql_view" | "upstream_model" |
    /// "pbi_table" | "dax_measure" | "report_page" | "report_visual"
    pub stage: String,
    pub label: String,
    pub subtitle: String,
    /// e.g. "fabric" | "databricks" | "snowflake" | "sql_server" | "athena" | "postgres" | "power_bi" | "pbip_report"
    pub engine: String,
    /// "focus" | "upstream" | "downstream" | "both" | "model"
    pub role: String,
    pub depth: i32,
    pub upstream_count: usize,
    pub downstream_count: usize,
    #[serde(default)]
    pub detail_code: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub metadata: Vec<String>,
    /// For `report_page` nodes: "Visible" | "Hidden" | "Tooltip" | "Drillthrough"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_visibility: Option<String>,
    /// For `report_visual` / `report_page` nodes: whether visual/page is hidden
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_hidden: Option<bool>,
    /// For `report_visual` / `report_page` nodes: binding roles e.g. ["Values/Axis", "Tooltip", "Visual Filter", "Conditional Formatting"]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub binding_roles: Vec<String>,
    /// For `report_visual` nodes: exact canvas position for Mini Report Page Wireframe
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual_rect: Option<ReportVisualRect>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct E2eLineageEdge {
    pub from_id: String,
    pub to_id: String,
    /// "source_to_code" | "code_writes_table" | "code_reads_table" | "code_maintains_table" | "code_calls_code" |
    /// "sql_lineage" | "sql_fk" | "partition_source" | "table_measure" | "measure_dep" |
    /// "page_uses" | "page_contains" | "visual_binding"
    pub edge_type: String,
    pub label: String,
}

/// Column-to-column lineage edge across SQL tables, SQL views, Semantic Model tables,
/// DAX measures, and Report visuals (v1.1.0).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnLineageEdge {
    pub from_node_id: String,
    pub from_column: String,
    pub to_node_id: String,
    pub to_column: String,
    /// "direct" | "rename" | "expression" | "measure_ref" | "visual_binding" | "runtime"
    #[serde(default)]
    pub transform: String,
    /// "runtime" | "exact" | "inferred"
    #[serde(default)]
    pub confidence: String,
}

/// Raw external column-to-column lineage edge emitted by runtime catalog collectors
/// (Databricks `system.access.column_lineage`, Snowflake `ACCESS_HISTORY`, OpenLineage `columnLineage`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExternalColumnLineageEdge {
    #[serde(default)]
    pub source_db: String,
    #[serde(default)]
    pub source_schema: String,
    pub source_table: String,
    pub source_column: String,
    #[serde(default)]
    pub target_db: String,
    #[serde(default)]
    pub target_schema: String,
    pub target_table: String,
    pub target_column: String,
    #[serde(default)]
    pub transform: String,
}

/// Structured expired/missing SSO connection hint so UI surfaces can offer one-click `Sign In & Retry`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthExpiredHint {
    pub conn_id: String,
    pub conn_name: String,
    pub engine: String,
    pub auth_mode: String,
    #[serde(default)]
    pub aws_profile: String,
    pub message: String,
}

/// Coverage is measured across the whole trace before narrowing the diagram.
/// Only node IDs present in the returned graph are included in `gaps`.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct FabricCoverage {
    pub total_items: usize,
    pub definitions_loaded: usize,
    pub unlinked_items: usize,
    pub unresolved_calls: usize,
    pub copy_destinations: usize,
    pub maintenance_only: usize,
    pub no_consumer: usize,
    pub gaps: std::collections::BTreeMap<String, FabricCoverageGap>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FabricCoverageGap {
    DefinitionUnavailable,
    NoStaticLinks,
    MaintenanceOnly,
    NoConsumer,
}

impl FabricCoverage {
    pub fn summary(&self) -> String {
        format!(
            "Fabric · {}/{} definitions loaded · {} items without static links · {} unresolved calls · {} copy destinations ({} maintenance only, {} without a known consumer)",
            self.definitions_loaded, self.total_items, self.unlinked_items, self.unresolved_calls,
            self.copy_destinations, self.maintenance_only, self.no_consumer
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct E2eLineageGraph {
    pub title: String,
    pub focus_node: Option<String>,
    pub sql_engine: Option<String>,
    pub sql_database: Option<String>,
    pub model_name: String,
    pub report_name: Option<String>,
    pub total_nodes: usize,
    pub upstream_count: usize,
    pub downstream_count: usize,
    pub nodes: Vec<E2eLineageNode>,
    pub edges: Vec<E2eLineageEdge>,
    pub stage_counts: std::collections::HashMap<String, usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fabric_coverage: Option<FabricCoverage>,
    #[serde(default)]
    pub warnings: Vec<String>,
    pub mermaid: String,
    /// Interactive Mini Report Page Wireframe layouts for all scanned reports (v0.9.0)
    #[serde(default)]
    pub report_pages: Vec<ReportPageLayout>,
    /// Unused Measures & Orphan Columns Audit across all traced models + reports (v0.9.0)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unused_audit: Option<UnusedModelAudit>,
    /// Column-level end-to-end lineage edges across SQL, Semantic Models, DAX, and Reports (v1.1.0)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub column_lineage: Vec<ColumnLineageEdge>,
    /// Labels of saved SQL sources auto-attached from Semantic Model partitions (v1.1.0)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auto_attached_sql_sources: Vec<String>,
    /// Runtime catalog lineage sources that contributed verified edges (v1.1.0)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runtime_lineage_sources: Vec<String>,
    /// Expired/missing SSO connections detected during trace for inline one-click Sign In & Retry (v1.1.0)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auth_expired_connections: Vec<AuthExpiredHint>,
}

// ---------------- v1.0.0: Cross-Platform TMDL & Live XMLA Authoring Lite ----------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeasureEditSpec {
    pub table_name: String,
    pub measure_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_name: Option<String>,
    pub expression: String,
    /// `None` preserves existing description untouched; `Some("")` explicitly clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// `None` preserves existing formatString untouched; `Some("")` explicitly clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_string: Option<String>,
    /// `None` preserves existing displayFolder untouched; `Some("")` explicitly clears it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_folder: Option<String>,
    /// `None` preserves existing visibility untouched; `Some(bool)` sets/clears `isHidden`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_hidden: Option<bool>,
    /// Required optimistic-concurrency fingerprint from `MeasureEditPreview.base_revision` on Apply.
    /// Apply rejects missing or stale revisions if the underlying TMDL file or live measure changed since preview.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_revision: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeasureEditPreview {
    /// "tmdl" | "xmla"
    pub target_kind: String,
    pub target_location: String,
    pub is_new_measure: bool,
    pub before_text: String,
    pub after_text: String,
    pub unified_diff: String,
    #[serde(default)]
    pub tmsl_payload: String,
    #[serde(default)]
    pub base_revision: String,
    pub bpa_before_score: u8,
    pub bpa_after_score: u8,
    pub bpa_new_findings: Vec<BpaFinding>,
    pub bpa_resolved_findings: Vec<BpaFinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeasureEditApplyResult {
    pub target_kind: String,
    pub target_location: String,
    pub measure_name: String,
    pub table_name: String,
    pub message: String,
    pub bpa_after_score: u8,
    pub bpa_new_errors: usize,
}

// ---------------- v1.0.0: CI Quality Gate & Model Drift Snapshots ----------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CiGateConfig {
    #[serde(default)]
    pub max_bpa_errors: usize,
    #[serde(default = "default_ci_max_warnings")]
    pub max_bpa_warnings: usize,
    #[serde(default = "default_ci_min_health")]
    pub min_health_score: u8,
    #[serde(default = "default_ci_max_growth_pct")]
    pub max_size_growth_pct: f64,
    #[serde(default)]
    pub fail_on_unused_measures: bool,
}

fn default_ci_max_warnings() -> usize {
    25
}
fn default_ci_min_health() -> u8 {
    70
}
fn default_ci_max_growth_pct() -> f64 {
    25.0
}

impl Default for CiGateConfig {
    fn default() -> Self {
        Self {
            max_bpa_errors: 0,
            max_bpa_warnings: 25,
            min_health_score: 70,
            max_size_growth_pct: 25.0,
            fail_on_unused_measures: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CiGateViolation {
    pub gate: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CiGateReport {
    pub passed: bool,
    pub model_name: String,
    pub evaluated_at_utc: String,
    pub violations: Vec<CiGateViolation>,
    pub bpa: BpaReport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lineage: Option<E2eLineageGraph>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vpax_diff: Option<VpaxDiffReport>,
    pub markdown_summary: String,
}
