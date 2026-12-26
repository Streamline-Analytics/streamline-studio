//! Pure-Rust End-to-End Cross-Stack Data Lineage Engine (v0.8.0).
//!
//! Traces full multi-layer blast radius in one unified graph:
//!   Tier 1 & Tier 2 SQL Tables & Views (Fabric / SQL Server / Databricks / Snowflake /
//!     Athena / Postgres / BigQuery / DuckDB / MySQL / ClickHouse / Trino / SQLite)
//!     ──► Semantic Model Partitions (Power Query M + DirectLake + Native SQL)
//!       ──► Semantic Model Tables & Columns
//!         ──► DAX Measures & KPIs
//!           ──► Power BI Report Visuals & Report Pages (PBIP PBIR + Classic report.json)
//!
//! Works 100% offline on Git PBIP repos, live on Power BI + SQL connections, or hybrid!

use crate::dmv::extract_dax_references_detailed;
use crate::models::{
    ColumnLineageEdge, E2eLineageEdge, E2eLineageGraph, E2eLineageNode,
    ExternalColumnLineageEdge, ExternalSqlEdge, ExternalSqlNode, ExternalUpstreamEdge,
    ExternalUpstreamNode, ModelSchema, ReportPageLayout, ReportVisualRect,
    ReportVisualWireframeItem, UnusedModelAudit, UnusedObjectItem,
};
use crate::safety::validate_report_input_path;
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

const MAX_REPORT_FILES: usize = 512;
const MAX_REPORT_VISITED_DIRS: usize = 1024;
const MAX_REPORT_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_TOTAL_REPORT_BYTES: u64 = 48 * 1024 * 1024;
const MAX_PBIX_ARCHIVE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_PBIX_LAYOUT_BYTES: u64 = 32 * 1024 * 1024;

/// Upstream source table/view parsed from a Power Query M or DirectLake partition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionSourceRef {
    pub engine: String,
    pub host: String,
    pub database: String,
    pub schema: String,
    pub table: String,
    pub mode: String,
}

/// Measure or column binding on a Power BI visual, page filter, or report filter with explicit role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportFieldBinding {
    pub entity: String,
    pub property: String,
    /// "Values/Axis" | "Tooltip" | "Visual Filter" | "Page Filter" | "Report Filter" | "Conditional Formatting"
    pub role: String,
}

/// Parsed Power BI Report Page metadata (visibility, canvas size, page-level filters).
#[derive(Debug, Clone)]
pub struct ReportPageInfo {
    pub page_id: String,
    pub display_name: String,
    /// "Visible" | "Hidden" | "Tooltip" | "Drillthrough"
    pub visibility: String,
    pub width: f64,
    pub height: f64,
    pub page_filter_measures: Vec<ReportFieldBinding>,
    pub page_filter_columns: Vec<ReportFieldBinding>,
}

/// Visual field binding parsed from a PBIP `.Report` folder, `.pbix`, or Fabric `getDefinition`.
#[derive(Debug, Clone)]
pub struct ReportVisualBinding {
    pub page_id: String,
    pub page_name: String,
    pub visual_id: String,
    pub visual_type: String,
    pub visual_title: String,
    pub is_hidden: bool,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub measures: Vec<ReportFieldBinding>,
    pub columns: Vec<ReportFieldBinding>,
}

impl ReportVisualBinding {
    // The title shown in the wireframe is also a valid focus search term.
    fn display_title(&self) -> String {
        if !self.visual_title.is_empty() {
            self.visual_title.clone()
        } else if let Some(m) = self.measures.first() {
            format!("{} · {}", pretty_visual_type(&self.visual_type), m.property)
        } else if let Some(c) = self.columns.first() {
            format!(
                "{} · {}[{}]",
                pretty_visual_type(&self.visual_type),
                c.entity,
                c.property
            )
        } else {
            pretty_visual_type(&self.visual_type)
        }
    }
}

/// Parsed Power BI `.Report` / `.pbix` metadata.
#[derive(Debug, Clone, Default)]
pub struct ParsedPbipReport {
    pub report_name: String,
    /// Optional target semantic model name (e.g. `"Sales Analytics / Executive"` or `"Executive"`)
    /// so multi-model traces strictly bind each report's visuals/measures to its own Semantic Model!
    pub model_name: Option<String>,
    pub pages: Vec<ReportPageInfo>,
    pub visuals: Vec<ReportVisualBinding>,
    pub report_filter_measures: Vec<ReportFieldBinding>,
    pub report_filter_columns: Vec<ReportFieldBinding>,
}

fn report_prefix(index: usize, count: usize) -> String {
    if count > 1 {
        format!("r{index}:")
    } else {
        String::new()
    }
}

impl ParsedPbipReport {
    /// Check report ownership before routing a focus request to the SQL catalog.
    /// Copied pages and reports can reuse a visual ID, so compare the full path.
    pub fn matches_focus(&self, focus: &str, index: usize, count: usize) -> bool {
        if let Some((kind, path)) = focus.split_once(':') {
            let prefix = report_prefix(index, count);
            if kind.eq_ignore_ascii_case("visual") {
                return self
                    .visuals
                    .iter()
                    .any(|v| format!("{prefix}{}:{}", v.page_id, v.visual_id).eq_ignore_ascii_case(path));
            }
            if kind.eq_ignore_ascii_case("page") {
                return self
                    .pages
                    .iter()
                    .any(|p| format!("{prefix}{}", p.page_id).eq_ignore_ascii_case(path));
            }
        }
        self.pages
            .iter()
            .any(|p| p.display_name.eq_ignore_ascii_case(focus) || p.page_id.eq_ignore_ascii_case(focus))
            || self.visuals.iter().any(|v| {
                v.visual_id.eq_ignore_ascii_case(focus) || v.display_title().eq_ignore_ascii_case(focus)
            })
    }
}

/// Parse upstream SQL / Lakehouse / Warehouse sources from a partition definition
/// (Power Query M, Native SQL inside M, or DirectLake `entityName` + `expressionSource`).
pub fn extract_partition_sources(
    query_def: &str,
    partition_mode: &str,
    shared_expressions: &HashMap<String, String>,
) -> Vec<PartitionSourceRef> {
    let mut results: Vec<PartitionSourceRef> = Vec::new();
    let mut seen: HashSet<(String, String, String)> = HashSet::new();

    if query_def.trim().is_empty() {
        return results;
    }

    // 1. DirectLake entity partition (`entityName: ...`, `schemaName: ...`, `expressionSource: ...`)
    let mut dl_entity = String::new();
    let mut dl_schema = String::new();
    let mut dl_expr_src = String::new();
    for line in query_def.lines() {
        let t = line.trim();
        if let Some(v) = strip_kv_ci(t, "entityName:") {
            dl_entity = unquote(v);
        } else if let Some(v) = strip_kv_ci(t, "schemaName:") {
            dl_schema = unquote(v);
        } else if let Some(v) = strip_kv_ci(t, "expressionSource:") {
            dl_expr_src = unquote(v);
        }
    }

    // Combine partition M text with referenced shared expression (e.g. `DatabaseQuery`) if any
    let mut combined_m = query_def.to_string();
    if !dl_expr_src.is_empty() {
        if let Some(shared) = shared_expressions
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&dl_expr_src))
            .map(|(_, v)| v.as_str())
        {
            combined_m.push('\n');
            combined_m.push_str(shared);
        }
    } else {
        // Also inline any shared expression whose exact name is referenced in the M script
        for (k, v) in shared_expressions {
            if k.len() >= 3 && query_def.contains(k.as_str()) {
                combined_m.push('\n');
                combined_m.push_str(v);
            }
        }
    }

    let (engine, host, database) = detect_m_connector(&combined_m, partition_mode);

    if !dl_entity.is_empty() {
        let is_composite_as = engine == "power_bi_model"
            || strip_kv_ci(&dl_expr_src, "directquery to as").is_some();
        if is_composite_as {
            let upstream_model = if !database.is_empty() {
                database.clone()
            } else if let Some(rest) = strip_kv_ci(&dl_expr_src, "directquery to as -") {
                rest.trim().to_string()
            } else {
                dl_expr_src.clone()
            };
            let upstream_ws = if !dl_schema.is_empty() {
                dl_schema
            } else {
                extract_powerbi_workspace_from_url(&host)
            };
            let key = (
                upstream_model.to_ascii_lowercase(),
                upstream_ws.to_ascii_lowercase(),
                dl_entity.to_ascii_lowercase(),
            );
            if seen.insert(key) {
                results.push(PartitionSourceRef {
                    engine: "power_bi_model".to_string(),
                    host: host.clone(),
                    database: upstream_model,
                    schema: upstream_ws,
                    table: dl_entity,
                    mode: format_composite_mode(partition_mode),
                });
            }
            return results;
        }

        let sch = if dl_schema.is_empty() {
            "dbo".to_string()
        } else {
            dl_schema
        };
        let key = (
            database.to_ascii_lowercase(),
            sch.to_ascii_lowercase(),
            dl_entity.to_ascii_lowercase(),
        );
        if seen.insert(key) {
            results.push(PartitionSourceRef {
                engine: if engine == "sql" {
                    "fabric".to_string()
                } else {
                    engine.clone()
                },
                host: host.clone(),
                database: database.clone(),
                schema: sch,
                table: dl_entity,
                mode: "DirectLake".to_string(),
            });
        }
        return results;
    }

    // 1b. Power BI Gen1 / Fabric Gen2 Dataflows (`PowerBI.Dataflows(...)` / `PowerPlatform.Dataflows(...)`)
    let low_m = combined_m.to_ascii_lowercase();
    if low_m.contains("powerbi.dataflows")
        || low_m.contains("powerplatform.dataflows")
        || low_m.contains("dataflow.contents")
    {
        for r in extract_m_dataflow_refs(&combined_m, partition_mode) {
            let key = (
                format!("{}:{}", r.engine, r.database.to_ascii_lowercase()),
                r.schema.to_ascii_lowercase(),
                r.table.to_ascii_lowercase(),
            );
            if seen.insert(key) {
                results.push(r);
            }
        }
    }

    // 1c. Chained / Composite Semantic Models (`AnalysisServices.Database(...)` / `AnalysisServices.Databases(...)`)
    if low_m.contains("analysisservices.database")
        || low_m.contains("analysisservices.databases")
        || low_m.contains("powerbi://api.powerbi.com")
        || low_m.contains("asazure://")
    {
        let (as_host, as_db) = extract_connector_host_db(
            &combined_m,
            &["AnalysisServices.Database(", "AnalysisServices.Databases("],
        );
        let eff_as_host = if !as_host.is_empty() { as_host } else { host.clone() };
        let eff_as_db = if !as_db.is_empty() { as_db } else { database.clone() };
        for r in extract_m_analysis_services_refs(&combined_m, &eff_as_host, &eff_as_db, partition_mode) {
            let key = (
                format!("{}:{}", r.engine, r.database.to_ascii_lowercase()),
                r.schema.to_ascii_lowercase(),
                r.table.to_ascii_lowercase(),
            );
            if seen.insert(key) {
                results.push(r);
            }
        }
    }

    // 1d. Excel Workbooks (Local, UNC, OneDrive, SharePoint, Web URL) with Sheet / Table / DefinedName chaining
    let mut consumed_urls: HashSet<String> = HashSet::new();
    let mut consumed_files: HashSet<String> = HashSet::new();
    if low_m.contains("excel.workbook") {
        for r in extract_m_excel_refs(&combined_m, partition_mode, &mut consumed_urls, &mut consumed_files) {
            let key = (
                format!("{}:{}", r.engine, r.database.to_ascii_lowercase()),
                r.schema.to_ascii_lowercase(),
                r.table.to_ascii_lowercase(),
            );
            if seen.insert(key) {
                results.push(r);
            }
        }
    }

    // 1e. Files & Cloud Storage (CSV, Parquet, JSON, XML, Local Folder, SharePoint Files, ADLS Gen2 / Blob)
    if low_m.contains("csv.document")
        || low_m.contains("parquet.document")
        || low_m.contains("json.document")
        || low_m.contains("xml.tables")
        || low_m.contains("xml.document")
        || low_m.contains("file.contents")
        || low_m.contains("folder.files")
        || low_m.contains("folder.contents")
        || low_m.contains("sharepoint.files")
        || low_m.contains("sharepoint.contents")
        || low_m.contains("azurestorage.blobs")
        || low_m.contains("azurestorage.datalake")
    {
        for r in extract_m_file_and_storage_refs(&combined_m, partition_mode, &mut consumed_urls, &mut consumed_files) {
            let key = (
                format!("{}:{}", r.engine, r.database.to_ascii_lowercase()),
                r.schema.to_ascii_lowercase(),
                r.table.to_ascii_lowercase(),
            );
            if seen.insert(key) {
                results.push(r);
            }
        }
    }

    // 1f. SharePoint Lists, OData Feeds, REST APIs (Web.Contents), Dataverse, Salesforce
    if low_m.contains("sharepoint.tables")
        || low_m.contains("sharepoint.lists")
        || low_m.contains("odata.feed")
        || low_m.contains("web.contents")
        || low_m.contains("commondataservice.database")
        || low_m.contains("salesforce.data")
        || low_m.contains("salesforce.reports")
    {
        for r in extract_m_saas_and_web_refs(&combined_m, partition_mode, &consumed_urls) {
            let key = (
                format!("{}:{}", r.engine, r.database.to_ascii_lowercase()),
                r.schema.to_ascii_lowercase(),
                r.table.to_ascii_lowercase(),
            );
            if seen.insert(key) {
                results.push(r);
            }
        }
    }

    // 2-4. SQL / Lakehouse / Warehouse / ODBC / Native SQL connectors
    // (Only run when an actual SQL/Lakehouse/Warehouse connector is present, or no non-SQL source was matched)
    if has_sql_connector(&low_m) || results.is_empty() {
        let sql_eng = if engine == "power_bi_model" || engine == "dataflow" {
            detect_sql_engine(&low_m, partition_mode).to_string()
        } else {
            engine.clone()
        };
        // 2. Power Query M record-lookup patterns:
        //    `{[Schema="gold", Item="vw_balance_sheet"]}` or `{[Schema="dbo", Name="FactSales"]}`
        for (sch, tbl) in extract_m_schema_item_lookups(&combined_m) {
            let key = (
                database.to_ascii_lowercase(),
                sch.to_ascii_lowercase(),
                tbl.to_ascii_lowercase(),
            );
            if seen.insert(key) {
                results.push(PartitionSourceRef {
                    engine: sql_eng.clone(),
                    host: host.clone(),
                    database: database.clone(),
                    schema: sch,
                    table: tbl,
                    mode: partition_mode.to_string(),
                });
            }
        }

        // 3. Multi-level M navigation chains (Databricks / Snowflake / BigQuery / Athena / Postgres):
        //    `Catalog{[Name="prod",Kind="Database"]}[Data]` -> `{[Name="silver",Kind="Schema"]}` -> `{[Name="fact_sales",Kind="Table"]}`
        let (nav_db, nav_sch, nav_tables) = extract_m_name_kind_chain(&combined_m);
        let eff_db = if !nav_db.is_empty() {
            nav_db
        } else {
            database.clone()
        };
        for (sch, tbl) in nav_tables {
            let eff_sch = if !sch.is_empty() { sch } else { nav_sch.clone() };
            let key = (
                eff_db.to_ascii_lowercase(),
                eff_sch.to_ascii_lowercase(),
                tbl.to_ascii_lowercase(),
            );
            if seen.insert(key) {
                results.push(PartitionSourceRef {
                    engine: sql_eng.clone(),
                    host: host.clone(),
                    database: eff_db.clone(),
                    schema: eff_sch,
                    table: tbl,
                    mode: partition_mode.to_string(),
                });
            }
        }

        // 4. Embedded native SQL inside M (`Value.NativeQuery(..., "SELECT ...")`, `[Query="SELECT ..."]`, `Odbc.Query(...)`)
        for sql_snippet in extract_embedded_sql_strings(&combined_m) {
            for (sch, tbl) in extract_sql_from_join_tables(&sql_snippet) {
                let key = (
                    database.to_ascii_lowercase(),
                    sch.to_ascii_lowercase(),
                    tbl.to_ascii_lowercase(),
                );
                if seen.insert(key) {
                    results.push(PartitionSourceRef {
                        engine: sql_eng.clone(),
                        host: host.clone(),
                        database: database.clone(),
                        schema: sch,
                        table: tbl,
                        mode: format!("{} (Native SQL)", partition_mode),
                    });
                }
            }
        }
    }

    // 5. Power BI "Enter Data" static embedded table fallback
    if results.is_empty()
        && low_m.contains("table.fromrows")
        && (low_m.contains("binary.decompress") || low_m.contains("binary.fromtext"))
    {
        results.push(PartitionSourceRef {
            engine: "enter_data".to_string(),
            host: String::new(),
            database: "Power BI".to_string(),
            schema: "Static".to_string(),
            table: "Enter Data (Embedded)".to_string(),
            mode: "Enter Data".to_string(),
        });
    }

    // Power Query presents AwsDataCatalog as a database and its Glue
    // databases as schemas. The Athena collector uses the Glue database
    // for both coordinates. Keep explicit non-default catalogs distinct.
    for source in &mut results {
        if source.engine == "athena"
            && !source.schema.is_empty()
            && (source.database.is_empty() || source.database.eq_ignore_ascii_case("AwsDataCatalog"))
        {
            source.database.clone_from(&source.schema);
        }
    }
    results
}

fn detect_m_connector(m: &str, mode: &str) -> (String, String, String) {
    let low = m.to_ascii_lowercase();
    let engine = if low.contains("analysisservices.database")
        || low.contains("analysisservices.databases")
        || low.contains("powerbi://api.powerbi.com")
        || low.contains("asazure://")
    {
        "power_bi_model"
    } else if low.contains("powerbi.dataflows")
        || low.contains("powerplatform.dataflows")
        || low.contains("dataflow.contents")
    {
        "dataflow"
    } else if low.contains("databricks.catalogs") || low.contains("databricks.query") || low.contains("azuredatabricks.net") || low.contains("databricks.com") {
        "databricks"
    } else if low.contains("snowflake.databases") || low.contains("snowflakecomputing.com") {
        "snowflake"
    } else if low.contains("googlebigquery.database") {
        "bigquery"
    } else if low.contains("amazonathena.") || low.contains("athena.") {
        "athena"
    } else if low.contains("amazonredshift.database") || low.contains("redshift.amazonaws.com") {
        "postgres"
    } else if low.contains("postgresql.database") {
        "postgres"
    } else if low.contains("mysql.database") {
        "mysql"
    } else if low.contains("clickhouse") {
        "clickhouse"
    } else if low.contains("trino") || low.contains("starburst") {
        "trino"
    } else if low.contains("duckdb") {
        "duckdb"
    } else if low.contains("sqlite") {
        "sqlite"
    } else if low.contains("oracle.database") {
        "oracle"
    } else if low.contains("saphana.database") || low.contains("sapbusinesswarehouse.") {
        "sap"
    } else if low.contains("teradata.database") {
        "teradata"
    } else if low.contains("db2.database") {
        "db2"
    } else if low.contains("sybase.database") {
        "sybase"
    } else if low.contains("fabric.microsoft.com")
        || low.contains("lakehouse.contents")
        || low.contains("fabric.warehouse")
        || low.contains("onelake.dfs.fabric.microsoft.com")
        || mode.eq_ignore_ascii_case("directlake")
    {
        "fabric"
    } else if low.contains("sql.database") || low.contains("sql.databases") || low.contains("database.windows.net") {
        "sql_server"
    } else {
        "sql"
    };

    // Extract first two string literals after the connector function call (typically host, database/model)
    let connector_calls = [
        "Sql.Database(",
        "Sql.Databases(",
        "Databricks.Catalogs(",
        "Databricks.Query(",
        "Snowflake.Databases(",
        "PostgreSQL.Database(",
        "AmazonRedshift.Database(",
        "MySQL.Database(",
        "GoogleBigQuery.Database(",
        "AmazonAthena.Databases(",
        "Oracle.Database(",
        "SapHana.Database(",
        "Teradata.Database(",
        "DB2.Database(",
        "Sybase.Database(",
        "Odbc.DataSource(",
        "Odbc.Query(",
        "OleDb.DataSource(",
        "OleDb.Query(",
        "AnalysisServices.Database(",
        "AnalysisServices.Databases(",
    ];
    let (host, db) = extract_connector_host_db(m, &connector_calls);

    (engine.to_string(), host, db)
}

fn extract_connector_host_db(m: &str, connector_calls: &[&str]) -> (String, String) {
    let mut host = String::new();
    let mut db = String::new();
    for call in connector_calls {
        if let Some(pos) = find_ascii_ci(m, call) {
            let after = &m[pos + call.len()..];
            let lits = extract_m_string_literals_before_close_paren(after, 2);
            if let Some(h) = lits.first() {
                host = crate::upstream_parser::sanitize_endpoint_for_display(h);
            }
            if let Some(d) = lits.get(1) {
                if !d.starts_with('/') && !d.to_ascii_lowercase().starts_with("select ") {
                    db = d.clone();
                }
            }
            break;
        }
    }
    (host, db)
}

fn has_sql_connector(low: &str) -> bool {
    low.contains("sql.database")
        || low.contains("sql.databases")
        || low.contains("databricks.")
        || low.contains("snowflake.")
        || low.contains("googlebigquery.")
        || low.contains("amazonathena.")
        || low.contains("athena.")
        || low.contains("amazonredshift.")
        || low.contains("postgresql.")
        || low.contains("mysql.")
        || low.contains("clickhouse")
        || low.contains("trino")
        || low.contains("starburst")
        || low.contains("duckdb")
        || low.contains("sqlite")
        || low.contains("oracle.database")
        || low.contains("saphana.database")
        || low.contains("sapbusinesswarehouse.")
        || low.contains("teradata.database")
        || low.contains("db2.database")
        || low.contains("sybase.database")
        || low.contains("odbc.")
        || low.contains("oledb.")
        || low.contains("value.nativequery")
        || low.contains("lakehouse.contents")
        || low.contains("fabric.warehouse")
        || low.contains("fabric.microsoft.com")
        || low.contains("database.windows.net")
}

fn extract_m_string_literals_before_close_paren(s: &str, max_count: usize) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut depth = 1usize;
    while i < bytes.len() && out.len() < max_count && depth > 0 {
        match bytes[i] {
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                depth -= 1;
                i += 1;
            }
            b'"' => {
                let (val, next_i) = read_m_quoted_string(s, i);
                out.push(val);
                i = next_i;
            }
            _ => {
                i += s[i..].chars().next().map_or(1, char::len_utf8);
            }
        }
    }
    out
}

fn read_m_quoted_string(s: &str, open_idx: usize) -> (String, usize) {
    let bytes = s.as_bytes();
    let mut i = open_idx + 1;
    let mut out = String::new();
    while i < bytes.len() {
        if bytes[i] == b'"' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                out.push('"');
                i += 2;
                continue;
            }
            return (out, i + 1);
        }
        let Some(ch) = s[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    (out, bytes.len())
}

fn extract_m_schema_item_lookups(m: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let bytes = m.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            // Find matching `]` outside quotes
            let start = i + 1;
            let mut j = start;
            let mut in_q = false;
            while j < bytes.len() {
                if bytes[j] == b'"' {
                    in_q = !in_q;
                } else if !in_q && bytes[j] == b']' {
                    break;
                }
                j += 1;
            }
            if j < bytes.len() {
                let inside = &m[start..j];
                let schema = extract_m_record_field(inside, "Schema")
                    .or_else(|| extract_m_record_field(inside, "schema"));
                let item = extract_m_record_field(inside, "Item")
                    .or_else(|| extract_m_record_field(inside, "Name"));
                if let (Some(sch), Some(tbl)) = (schema, item) {
                    if !tbl.is_empty() {
                        out.push((sch, tbl));
                    }
                }
                i = j + 1;
                continue;
            }
        }
        i += m[i..].chars().next().map_or(1, char::len_utf8);
    }
    out
}

fn extract_m_name_kind_chain(m: &str) -> (String, String, Vec<(String, String)>) {
    let mut db = String::new();
    let mut schema = String::new();
    let mut tables: Vec<(String, String)> = Vec::new();
    let bytes = m.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            let start = i + 1;
            let mut j = start;
            let mut in_q = false;
            while j < bytes.len() {
                if bytes[j] == b'"' {
                    in_q = !in_q;
                } else if !in_q && bytes[j] == b']' {
                    break;
                }
                j += 1;
            }
            if j < bytes.len() {
                let inside = &m[start..j];
                if let (Some(name), Some(kind)) = (
                    extract_m_record_field(inside, "Name"),
                    extract_m_record_field(inside, "Kind"),
                ) {
                    match kind.to_ascii_lowercase().as_str() {
                        "database" | "catalog" => db = name,
                        "schema" => schema = name,
                        "table" | "view" => tables.push((schema.clone(), name)),
                        _ => {}
                    }
                }
                i = j + 1;
                continue;
            }
        }
        i += m[i..].chars().next().map_or(1, char::len_utf8);
    }
    (db, schema, tables)
}

fn extract_m_record_field(record: &str, key: &str) -> Option<String> {
    let low = record.to_ascii_lowercase();
    let klow = key.to_ascii_lowercase();
    let bytes = record.as_bytes();
    let mut offset = 0usize;
    while offset < low.len() {
        let Some(rel) = low[offset..].find(&klow) else {
            break;
        };
        let pos = offset + rel;
        let boundary_ok = pos == 0
            || !bytes[pos - 1].is_ascii_alphanumeric() && bytes[pos - 1] != b'_';
        let after_key = &record[pos + klow.len()..];
        if boundary_ok {
            let trimmed = after_key.trim_start();
            if let Some(rest) = trimmed.strip_prefix('=') {
                let val_part = rest.trim_start();
                if val_part.starts_with('"') {
                    let (v, _) = read_m_quoted_string(val_part, 0);
                    return Some(v);
                }
            }
        }
        offset = pos + klow.len();
    }
    None
}

fn collect_m_bracket_records(m: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = m.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            let start = i + 1;
            let mut j = start;
            let mut in_q = false;
            while j < bytes.len() {
                if bytes[j] == b'"' {
                    if in_q && j + 1 < bytes.len() && bytes[j + 1] == b'"' {
                        j += 2;
                        continue;
                    }
                    in_q = !in_q;
                } else if !in_q && bytes[j] == b']' {
                    break;
                }
                j += 1;
            }
            if j < bytes.len() {
                out.push(&m[start..j]);
                i = j + 1;
                continue;
            }
        }
        i += m[i..].chars().next().map_or(1, char::len_utf8);
    }
    out
}

fn format_composite_mode(partition_mode: &str) -> String {
    let m = partition_mode.trim();
    if m.is_empty() {
        "Composite Model".to_string()
    } else if m.eq_ignore_ascii_case("directquery") {
        "DirectQuery (Composite Model)".to_string()
    } else if m.to_ascii_lowercase().contains("composite") {
        m.to_string()
    } else {
        format!("{} (Composite Model)", m)
    }
}

fn extract_powerbi_workspace_from_url(host: &str) -> String {
    let trimmed = host.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return String::new();
    }
    let low = trimmed.to_ascii_lowercase();
    if !low.starts_with("powerbi://") && !low.starts_with("asazure://") {
        return String::new();
    }
    let Some(last) = trimmed.rsplit('/').next() else {
        return String::new();
    };
    let last_low = last.to_ascii_lowercase();
    if last.is_empty()
        || matches!(
            last_low.as_str(),
            "myorg" | "v1.0" | "api.powerbi.com" | "api.fabric.microsoft.com"
        )
    {
        return String::new();
    }
    percent_decode_utf8(last)
}

fn percent_decode_utf8(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn extract_m_dataflow_refs(m: &str, partition_mode: &str) -> Vec<PartitionSourceRef> {
    let mut workspace = String::new();
    let mut dataflow = String::new();
    let mut entities: Vec<(String, String, String)> = Vec::new();

    for rec in collect_m_bracket_records(m) {
        if let Some(ws) = extract_m_record_field(rec, "workspaceName")
            .or_else(|| extract_m_record_field(rec, "workspaceId"))
        {
            if !ws.is_empty() {
                workspace = ws;
            }
        }
        if let Some(df) = extract_m_record_field(rec, "dataflowName")
            .or_else(|| extract_m_record_field(rec, "dataflowId"))
        {
            if !df.is_empty() {
                dataflow = df;
            }
        }
        if let Some(ent) = extract_m_record_field(rec, "entity")
            .or_else(|| extract_m_record_field(rec, "entityName"))
        {
            if !ent.is_empty() {
                entities.push((workspace.clone(), dataflow.clone(), ent));
            }
        }
    }

    let mode_lbl = {
        let pm = partition_mode.trim();
        if pm.is_empty() {
            "Dataflow".to_string()
        } else if pm.to_ascii_lowercase().contains("dataflow") {
            pm.to_string()
        } else {
            format!("{} (Dataflow)", pm)
        }
    };

    if entities.is_empty() && !dataflow.is_empty() {
        entities.push((workspace.clone(), dataflow.clone(), dataflow.clone()));
    }

    entities
        .into_iter()
        .map(|(ws, df, ent)| PartitionSourceRef {
            engine: "dataflow".to_string(),
            host: ws.clone(),
            database: df,
            schema: ws,
            table: ent,
            mode: mode_lbl.clone(),
        })
        .collect()
}

fn extract_m_analysis_services_refs(
    m: &str,
    host: &str,
    database: &str,
    partition_mode: &str,
) -> Vec<PartitionSourceRef> {
    let upstream_ws = extract_powerbi_workspace_from_url(host);
    let mut upstream_model = database.to_string();
    let mut tables: Vec<String> = Vec::new();
    let mode_lbl = format_composite_mode(partition_mode);

    for rec in collect_m_bracket_records(m) {
        let kind = extract_m_record_field(rec, "Kind")
            .unwrap_or_default()
            .to_ascii_lowercase();
        let val = extract_m_record_field(rec, "Id")
            .or_else(|| extract_m_record_field(rec, "Name"))
            .unwrap_or_default();
        if val.is_empty() {
            continue;
        }
        let vlow = val.to_ascii_lowercase();
        if matches!(vlow.as_str(), "model" | "cube") || kind == "cube" {
            continue;
        }
        if upstream_model.is_empty() || matches!(kind.as_str(), "database" | "catalog") {
            upstream_model = val;
            continue;
        }
        if !val.eq_ignore_ascii_case(&upstream_model) {
            tables.push(val);
        }
    }

    // Also inspect Cube.AddAndExpandDimensionColumn(..., "[TableName]") or [Query="EVALUATE 'TableName'"]
    if tables.is_empty() {
        for rec in extract_dax_query_tables_in_m(m) {
            if !rec.eq_ignore_ascii_case(&upstream_model) {
                tables.push(rec);
            }
        }
    }

    if tables.is_empty() && !upstream_model.is_empty() {
        tables.push(upstream_model.clone());
    }

    tables
        .into_iter()
        .map(|tbl| PartitionSourceRef {
            engine: "power_bi_model".to_string(),
            host: host.to_string(),
            database: upstream_model.clone(),
            schema: upstream_ws.clone(),
            table: tbl,
            mode: mode_lbl.clone(),
        })
        .collect()
}

fn extract_dax_query_tables_in_m(m: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = m.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let (lit, next_i) = read_m_quoted_string(m, i);
            let trimmed = lit.trim();
            // Cube.AddAndExpandDimensionColumn(..., "[FactSales]", ...)
            if trimmed.starts_with('[') && trimmed.ends_with(']') && trimmed.len() > 2 && !trimmed.contains('.') {
                let inner = trimmed[1..trimmed.len() - 1].trim();
                if !inner.is_empty() && !inner.eq_ignore_ascii_case("model") {
                    out.push(inner.to_string());
                }
            } else if trimmed.to_ascii_uppercase().contains("EVALUATE ") {
                // Parse simple `EVALUATE 'Fact Sales'` or `EVALUATE FactSales`
                if let Some(pos) = find_ascii_ci(trimmed, "evaluate ") {
                    let after = trimmed[pos + "evaluate ".len()..].trim_start();
                    if after.starts_with('\'') {
                        if let Some(end_q) = after[1..].find('\'') {
                            let name = after[1..1 + end_q].trim();
                            if !name.is_empty() {
                                out.push(name.to_string());
                            }
                        }
                    } else {
                        let tok: String = after
                            .chars()
                            .take_while(|c| c.is_alphanumeric() || *c == '_')
                            .collect();
                        if !tok.is_empty()
                            && !matches!(
                                tok.to_ascii_uppercase().as_str(),
                                "SUMMARIZECOLUMNS" | "SUMMARIZE" | "CALCULATETABLE" | "FILTER" | "SELECTCOLUMNS" | "TOPN" | "ROW"
                            )
                        {
                            out.push(tok);
                        }
                    }
                }
            }
            i = next_i;
            continue;
        }
        i += m[i..].chars().next().map_or(1, char::len_utf8);
    }
    out
}

fn detect_sql_engine(low: &str, mode: &str) -> &'static str {
    if low.contains("databricks.catalogs") || low.contains("databricks.query") || low.contains("azuredatabricks.net") || low.contains("databricks.com") {
        "databricks"
    } else if low.contains("snowflake.databases") || low.contains("snowflakecomputing.com") {
        "snowflake"
    } else if low.contains("googlebigquery.database") {
        "bigquery"
    } else if low.contains("amazonathena.") || low.contains("athena.") {
        "athena"
    } else if low.contains("amazonredshift.database") || low.contains("redshift.amazonaws.com") || low.contains("postgresql.database") {
        "postgres"
    } else if low.contains("mysql.database") {
        "mysql"
    } else if low.contains("clickhouse") {
        "clickhouse"
    } else if low.contains("trino") || low.contains("starburst") {
        "trino"
    } else if low.contains("duckdb") {
        "duckdb"
    } else if low.contains("sqlite") {
        "sqlite"
    } else if low.contains("oracle.database") {
        "oracle"
    } else if low.contains("saphana.database") || low.contains("sapbusinesswarehouse.") {
        "sap"
    } else if low.contains("teradata.database") {
        "teradata"
    } else if low.contains("db2.database") {
        "db2"
    } else if low.contains("sybase.database") {
        "sybase"
    } else if low.contains("fabric.microsoft.com")
        || low.contains("lakehouse.contents")
        || low.contains("fabric.warehouse")
        || low.contains("onelake.dfs.fabric.microsoft.com")
        || mode.eq_ignore_ascii_case("directlake")
    {
        "fabric"
    } else if low.contains("sql.database") || low.contains("sql.databases") || low.contains("database.windows.net") {
        "sql_server"
    } else {
        "sql"
    }
}

fn short_id_label(s: &str) -> String {
    // Shorten 36-char GUIDs like `12345678-1234-1234-1234-1234567890ab` cleanly while keeping friendly names intact
    if s.len() == 36
        && s.as_bytes().get(8) == Some(&b'-')
        && s.as_bytes().get(13) == Some(&b'-')
        && s.as_bytes().get(18) == Some(&b'-')
        && s.as_bytes().get(23) == Some(&b'-')
    {
        format!("{}…", s.chars().take(8).collect::<String>())
    } else {
        s.to_string()
    }
}

fn sanitize_url_for_display(raw: &str) -> String {
    let trimmed = raw.trim();
    let no_query = trimmed.split(&['?', '#'][..]).next().unwrap_or(trimmed);
    if let Some(scheme_end) = no_query.find("://") {
        let after_scheme = &no_query[scheme_end + 3..];
        let path_start = after_scheme.find('/').unwrap_or(after_scheme.len());
        let authority = &after_scheme[..path_start];
        if let Some(at_pos) = authority.rfind('@') {
            return format!(
                "{}://{}{}",
                &no_query[..scheme_end],
                &authority[at_pos + 1..],
                &after_scheme[path_start..]
            );
        }
    }
    no_query.to_string()
}

fn extract_url_host(url: &str) -> String {
    let clean = sanitize_url_for_display(url);
    if let Some(scheme_end) = clean.find("://") {
        let after = &clean[scheme_end + 3..];
        let end = after.find('/').unwrap_or(after.len());
        after[..end].to_string()
    } else {
        String::new()
    }
}

fn extract_sharepoint_site(url: &str) -> String {
    let clean = sanitize_url_for_display(url);
    let low = clean.to_ascii_lowercase();
    for marker in ["/sites/", "/teams/", "/personal/"] {
        if let Some(pos) = low.find(marker) {
            let after = &clean[pos + marker.len()..];
            let seg = after.split('/').next().unwrap_or("").trim();
            if !seg.is_empty() {
                return percent_decode_utf8(seg);
            }
        }
    }
    extract_url_host(&clean)
}

fn extract_filename_from_path_or_url(raw: &str) -> String {
    let clean = sanitize_url_for_display(raw);
    let trimmed = clean.trim().trim_end_matches(&['/', '\\'][..]);
    let last = trimmed.rsplit(&['/', '\\'][..]).next().unwrap_or(trimmed).trim();
    percent_decode_utf8(last)
}

fn describe_source_location(url_or_path: &str) -> String {
    let clean = sanitize_url_for_display(url_or_path);
    let low = clean.to_ascii_lowercase();
    if low.contains("sharepoint.com") {
        let site = extract_sharepoint_site(&clean);
        if site.is_empty() {
            "SharePoint".to_string()
        } else {
            format!("SharePoint · {}", site)
        }
    } else if low.contains("onedrive") || low.contains("1drv.ms") || low.contains("-my.sharepoint.com") {
        "OneDrive".to_string()
    } else if low.contains("onelake.dfs.fabric.microsoft.com") {
        "OneLake".to_string()
    } else if low.contains("dfs.core.windows.net") || low.contains("blob.core.windows.net") {
        let host = extract_url_host(&clean);
        let acct = host.split('.').next().unwrap_or(&host);
        format!("Azure Storage · {}", acct)
    } else if low.starts_with("http://") || low.starts_with("https://") {
        let host = extract_url_host(&clean);
        if host.is_empty() {
            "Web".to_string()
        } else {
            host
        }
    } else if clean.starts_with("\\\\") {
        "Network Share".to_string()
    } else {
        "Local File".to_string()
    }
}

fn extract_all_call_first_string_args(m: &str, call_prefix: &str) -> Vec<String> {
    let mut out = Vec::new();
    let low = m.to_ascii_lowercase();
    let clow = call_prefix.to_ascii_lowercase();
    let mut offset = 0usize;
    while offset < low.len() {
        let Some(rel) = low[offset..].find(&clow) else {
            break;
        };
        let start = offset + rel + clow.len();
        let lits = extract_m_string_literals_before_close_paren(&m[start..], 1);
        if let Some(first) = lits.into_iter().next() {
            if !first.trim().is_empty() {
                out.push(first);
            }
        }
        offset = start;
    }
    out
}

fn is_excel_filename(s: &str) -> bool {
    let low = sanitize_url_for_display(s).to_ascii_lowercase();
    low.ends_with(".xlsx")
        || low.ends_with(".xlsm")
        || low.ends_with(".xlsb")
        || low.ends_with(".xls")
}

fn format_tagged_mode(partition_mode: &str, tag: &str) -> String {
    let pm = partition_mode.trim();
    if pm.is_empty() {
        tag.to_string()
    } else if pm.to_ascii_lowercase().contains(&tag.to_ascii_lowercase()) {
        pm.to_string()
    } else {
        format!("{} ({})", pm, tag)
    }
}

fn extract_m_excel_refs(
    m: &str,
    partition_mode: &str,
    consumed_urls: &mut HashSet<String>,
    consumed_files: &mut HashSet<String>,
) -> Vec<PartitionSourceRef> {
    let mut workbooks: Vec<(String, String, String)> = Vec::new(); // (filename, location_label, sanitized_raw)

    // 1. Direct File.Contents / Web.Contents / AzureStorage.DataLake URLs pointing to .xlsx/.xlsm/.xlsb/.xls
    for call in ["File.Contents(", "Web.Contents(", "AzureStorage.DataLake(", "AzureStorage.Blobs("] {
        for raw in extract_all_call_first_string_args(m, call) {
            if is_excel_filename(&raw) {
                let clean = sanitize_url_for_display(&raw);
                let fname = extract_filename_from_path_or_url(&clean);
                let loc = describe_source_location(&clean);
                consumed_urls.insert(clean.to_ascii_lowercase());
                consumed_files.insert(fname.to_ascii_lowercase());
                workbooks.push((fname, loc, clean));
            }
        }
    }

    // 2. SharePoint.Files / Folder.Files followed by `{[Name="Budget.xlsx", ...]}`
    let sp_urls = extract_all_call_first_string_args(m, "SharePoint.Files(")
        .into_iter()
        .chain(extract_all_call_first_string_args(m, "SharePoint.Contents("))
        .collect::<Vec<_>>();
    let folder_paths = extract_all_call_first_string_args(m, "Folder.Files(")
        .into_iter()
        .chain(extract_all_call_first_string_args(m, "Folder.Contents("))
        .collect::<Vec<_>>();
    let container_loc = sp_urls
        .first()
        .or_else(|| folder_paths.first())
        .map(|s| (describe_source_location(s), sanitize_url_for_display(s)));

    let mut sheets: Vec<(String, String)> = Vec::new(); // (sheet_or_table_name, kind_label)
    for rec in collect_m_bracket_records(m) {
        if let Some(name) = extract_m_record_field(rec, "Name") {
            if is_excel_filename(&name) {
                let fname = extract_filename_from_path_or_url(&name);
                if !consumed_files.contains(&fname.to_ascii_lowercase()) {
                    let folder_path = extract_m_record_field(rec, "Folder Path").unwrap_or_default();
                    let (loc, raw_loc) = if !folder_path.is_empty() {
                        (describe_source_location(&folder_path), sanitize_url_for_display(&folder_path))
                    } else if let Some((l, r)) = container_loc.clone() {
                        (l, r)
                    } else {
                        ("File".to_string(), fname.clone())
                    };
                    consumed_files.insert(fname.to_ascii_lowercase());
                    if let Some(sp) = sp_urls.first() {
                        consumed_urls.insert(sanitize_url_for_display(sp).to_ascii_lowercase());
                    }
                    workbooks.push((fname, loc, raw_loc));
                }
            }
        }

        if let Some(kind) = extract_m_record_field(rec, "Kind") {
            let klow = kind.to_ascii_lowercase();
            if matches!(klow.as_str(), "sheet" | "table" | "definedname") {
                if let Some(item) = extract_m_record_field(rec, "Item")
                    .or_else(|| extract_m_record_field(rec, "Name"))
                {
                    if !item.is_empty() {
                        let klabel = match klow.as_str() {
                            "sheet" => "Excel Sheet",
                            "table" => "Excel Table",
                            _ => "Excel Range",
                        };
                        sheets.push((item, klabel.to_string()));
                    }
                }
            }
        }
    }

    if workbooks.is_empty() {
        let (loc, raw_loc) = container_loc.unwrap_or_else(|| ("Excel".to_string(), String::new()));
        workbooks.push(("Excel Workbook".to_string(), loc, raw_loc));
    }

    let mut out = Vec::new();
    for (wb, loc, raw_loc) in workbooks {
        if sheets.is_empty() {
            out.push(PartitionSourceRef {
                engine: "excel".to_string(),
                host: raw_loc,
                database: wb.clone(),
                schema: loc,
                table: wb,
                mode: format_tagged_mode(partition_mode, "Excel"),
            });
        } else {
            for (sh, klabel) in &sheets {
                out.push(PartitionSourceRef {
                    engine: "excel".to_string(),
                    host: raw_loc.clone(),
                    database: wb.clone(),
                    schema: loc.clone(),
                    table: sh.clone(),
                    mode: format_tagged_mode(partition_mode, klabel),
                });
            }
        }
    }
    out
}

fn infer_file_engine(fname: &str, low_m: &str) -> (&'static str, &'static str) {
    let fl = fname.to_ascii_lowercase();
    if fl.ends_with(".csv") || fl.ends_with(".tsv") || low_m.contains("csv.document") {
        ("csv", "CSV")
    } else if fl.ends_with(".parquet") || low_m.contains("parquet.document") {
        ("parquet", "Parquet")
    } else if fl.ends_with(".json") || fl.ends_with(".jsonl") || low_m.contains("json.document") {
        ("json", "JSON")
    } else if fl.ends_with(".xml") || low_m.contains("xml.tables") || low_m.contains("xml.document") {
        ("xml", "XML")
    } else {
        ("file", "File")
    }
}

fn extract_m_file_and_storage_refs(
    m: &str,
    partition_mode: &str,
    consumed_urls: &mut HashSet<String>,
    consumed_files: &mut HashSet<String>,
) -> Vec<PartitionSourceRef> {
    let mut out = Vec::new();
    let low_m = m.to_ascii_lowercase();

    // 1. Explicit File.Contents(...)
    for raw in extract_all_call_first_string_args(m, "File.Contents(") {
        let clean = sanitize_url_for_display(&raw);
        let fname = extract_filename_from_path_or_url(&clean);
        if fname.is_empty() || consumed_files.contains(&fname.to_ascii_lowercase()) {
            continue;
        }
        consumed_files.insert(fname.to_ascii_lowercase());
        consumed_urls.insert(clean.to_ascii_lowercase());
        let (eng, tag) = infer_file_engine(&fname, &low_m);
        out.push(PartitionSourceRef {
            engine: eng.to_string(),
            host: clean.clone(),
            database: describe_source_location(&clean),
            schema: tag.to_string(),
            table: fname,
            mode: format_tagged_mode(partition_mode, tag),
        });
    }

    // 2. Web.Contents(...) wrapped in Csv.Document / Parquet.Document / Json.Document / Xml.Tables
    let has_doc_wrapper = low_m.contains("csv.document")
        || low_m.contains("parquet.document")
        || (low_m.contains("json.document") && !low_m.contains("binary.decompress"))
        || low_m.contains("xml.tables")
        || low_m.contains("xml.document");
    if has_doc_wrapper {
        for raw in extract_all_call_first_string_args(m, "Web.Contents(") {
            let clean = sanitize_url_for_display(&raw);
            if consumed_urls.contains(&clean.to_ascii_lowercase()) {
                continue;
            }
            consumed_urls.insert(clean.to_ascii_lowercase());
            let fname = extract_filename_from_path_or_url(&clean);
            let label = if fname.is_empty() { extract_url_host(&clean) } else { fname };
            let (eng, tag) = infer_file_engine(&label, &low_m);
            out.push(PartitionSourceRef {
                engine: eng.to_string(),
                host: clean.clone(),
                database: describe_source_location(&clean),
                schema: tag.to_string(),
                table: label,
                mode: format_tagged_mode(partition_mode, tag),
            });
        }
    }

    // 3. AzureStorage.DataLake(...) / AzureStorage.Blobs(...)
    for call in ["AzureStorage.DataLake(", "AzureStorage.Blobs("] {
        for raw in extract_all_call_first_string_args(m, call) {
            let clean = sanitize_url_for_display(&raw);
            if consumed_urls.contains(&clean.to_ascii_lowercase()) {
                continue;
            }
            consumed_urls.insert(clean.to_ascii_lowercase());
            let fname = extract_filename_from_path_or_url(&clean);
            let (_, tag) = infer_file_engine(&fname, &low_m);
            let eng = if low_m.contains("parquet.document") || fname.to_ascii_lowercase().ends_with(".parquet") {
                "parquet"
            } else {
                "adls"
            };
            out.push(PartitionSourceRef {
                engine: eng.to_string(),
                host: clean.clone(),
                database: describe_source_location(&clean),
                schema: tag.to_string(),
                table: if fname.is_empty() { extract_url_host(&clean) } else { fname },
                mode: format_tagged_mode(partition_mode, if eng == "parquet" { "Parquet / ADLS" } else { "Azure Storage" }),
            });
        }
    }

    // 4. Folder.Files(...) / Folder.Contents(...)
    for call in ["Folder.Files(", "Folder.Contents("] {
        for raw in extract_all_call_first_string_args(m, call) {
            let clean = sanitize_url_for_display(&raw);
            if consumed_urls.contains(&clean.to_ascii_lowercase()) {
                continue;
            }
            consumed_urls.insert(clean.to_ascii_lowercase());
            let folder_name = extract_filename_from_path_or_url(&clean);
            out.push(PartitionSourceRef {
                engine: "folder".to_string(),
                host: clean.clone(),
                database: describe_source_location(&clean),
                schema: "Folder".to_string(),
                table: if folder_name.is_empty() { clean } else { folder_name },
                mode: format_tagged_mode(partition_mode, "Folder"),
            });
        }
    }

    // 5. SharePoint.Files(...) / SharePoint.Contents(...) (non-Excel files or library)
    for call in ["SharePoint.Files(", "SharePoint.Contents("] {
        for raw in extract_all_call_first_string_args(m, call) {
            let clean = sanitize_url_for_display(&raw);
            if consumed_urls.contains(&clean.to_ascii_lowercase()) {
                continue;
            }
            consumed_urls.insert(clean.to_ascii_lowercase());
            let site = extract_sharepoint_site(&clean);
            let mut matched_file = false;
            for rec in collect_m_bracket_records(m) {
                if let Some(name) = extract_m_record_field(rec, "Name") {
                    if !name.is_empty() && !consumed_files.contains(&name.to_ascii_lowercase()) {
                        consumed_files.insert(name.to_ascii_lowercase());
                        out.push(PartitionSourceRef {
                            engine: "sharepoint".to_string(),
                            host: clean.clone(),
                            database: site.clone(),
                            schema: "SharePoint".to_string(),
                            table: name,
                            mode: format_tagged_mode(partition_mode, "SharePoint File"),
                        });
                        matched_file = true;
                    }
                }
            }
            if !matched_file {
                out.push(PartitionSourceRef {
                    engine: "sharepoint".to_string(),
                    host: clean.clone(),
                    database: site.clone(),
                    schema: "SharePoint Files".to_string(),
                    table: if site.is_empty() { "SharePoint Library".to_string() } else { format!("{} (Files)", site) },
                    mode: format_tagged_mode(partition_mode, "SharePoint"),
                });
            }
        }
    }

    out
}

fn extract_m_saas_and_web_refs(
    m: &str,
    partition_mode: &str,
    consumed_urls: &HashSet<String>,
) -> Vec<PartitionSourceRef> {
    let mut out = Vec::new();
    let records = collect_m_bracket_records(m);

    // 1. SharePoint Lists (`SharePoint.Tables` / `SharePoint.Lists`)
    for call in ["SharePoint.Tables(", "SharePoint.Lists("] {
        for raw in extract_all_call_first_string_args(m, call) {
            let clean = sanitize_url_for_display(&raw);
            let site = extract_sharepoint_site(&clean);
            let mut list_names = Vec::new();
            for rec in &records {
                if let Some(n) = extract_m_record_field(rec, "Title")
                    .or_else(|| extract_m_record_field(rec, "Name"))
                    .or_else(|| extract_m_record_field(rec, "Id"))
                {
                    if !n.is_empty() {
                        list_names.push(n);
                    }
                }
            }
            if list_names.is_empty() {
                list_names.push(if site.is_empty() { "SharePoint List".to_string() } else { site.clone() });
            }
            for ln in list_names {
                out.push(PartitionSourceRef {
                    engine: "sharepoint".to_string(),
                    host: clean.clone(),
                    database: site.clone(),
                    schema: "SharePoint List".to_string(),
                    table: ln,
                    mode: format_tagged_mode(partition_mode, "SharePoint List"),
                });
            }
        }
    }

    // 2. OData Feeds (`OData.Feed("https://...")`)
    for raw in extract_all_call_first_string_args(m, "OData.Feed(") {
        let clean = sanitize_url_for_display(&raw);
        let host = extract_url_host(&clean);
        let mut entities = Vec::new();
        for rec in &records {
            if let Some(n) = extract_m_record_field(rec, "Name")
                .or_else(|| extract_m_record_field(rec, "Item"))
            {
                if !n.is_empty() {
                    entities.push(n);
                }
            }
        }
        if entities.is_empty() {
            let seg = extract_filename_from_path_or_url(&clean);
            entities.push(if seg.is_empty() { host.clone() } else { seg });
        }
        for ent in entities {
            out.push(PartitionSourceRef {
                engine: "odata".to_string(),
                host: clean.clone(),
                database: host.clone(),
                schema: "OData".to_string(),
                table: ent,
                mode: format_tagged_mode(partition_mode, "OData"),
            });
        }
    }

    // 3. Dataverse (`CommonDataService.Database("org.crm.dynamics.com")`)
    for raw in extract_all_call_first_string_args(m, "CommonDataService.Database(") {
        let clean = sanitize_url_for_display(&raw);
        let mut entities = Vec::new();
        for rec in &records {
            if let Some(n) = extract_m_record_field(rec, "Item")
                .or_else(|| extract_m_record_field(rec, "Name"))
            {
                if !n.is_empty() {
                    entities.push(n);
                }
            }
        }
        if entities.is_empty() {
            entities.push(clean.clone());
        }
        for ent in entities {
            out.push(PartitionSourceRef {
                engine: "dataverse".to_string(),
                host: clean.clone(),
                database: clean.clone(),
                schema: "Dataverse".to_string(),
                table: ent,
                mode: format_tagged_mode(partition_mode, "Dataverse"),
            });
        }
    }

    // 4. Salesforce (`Salesforce.Data` / `Salesforce.Reports`)
    let low_m = m.to_ascii_lowercase();
    if low_m.contains("salesforce.data") || low_m.contains("salesforce.reports") {
        let mut objs = Vec::new();
        for rec in &records {
            if let Some(n) = extract_m_record_field(rec, "Name")
                .or_else(|| extract_m_record_field(rec, "Id"))
            {
                if !n.is_empty() {
                    objs.push(n);
                }
            }
        }
        if objs.is_empty() {
            objs.push("Salesforce".to_string());
        }
        for obj in objs {
            out.push(PartitionSourceRef {
                engine: "salesforce".to_string(),
                host: "salesforce.com".to_string(),
                database: "Salesforce".to_string(),
                schema: "CRM".to_string(),
                table: obj,
                mode: format_tagged_mode(partition_mode, "Salesforce"),
            });
        }
    }

    // 5. Generic Web / REST API (`Web.Contents("https://...")` not already consumed by Excel/CSV/Parquet/JSON/XML)
    for raw in extract_all_call_first_string_args(m, "Web.Contents(") {
        let clean = sanitize_url_for_display(&raw);
        if consumed_urls.contains(&clean.to_ascii_lowercase()) {
            continue;
        }
        let host = extract_url_host(&clean);
        let endpoint = extract_filename_from_path_or_url(&clean);
        let label = if !endpoint.is_empty() && !endpoint.eq_ignore_ascii_case(&host) {
            format!("/{}", endpoint)
        } else if !host.is_empty() {
            host.clone()
        } else {
            clean.clone()
        };
        out.push(PartitionSourceRef {
            engine: "web_api".to_string(),
            host: clean,
            database: host,
            schema: "REST API".to_string(),
            table: label,
            mode: format_tagged_mode(partition_mode, "Web / API"),
        });
    }

    out
}

fn extract_embedded_sql_strings(m: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = m.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let (lit, next_i) = read_m_quoted_string(m, i);
            let unescaped = lit
                .replace("#(lf)", "\n")
                .replace("#(cr)", "\r")
                .replace("#(tab)", " ");
            let up = unescaped.to_ascii_uppercase();
            if (up.contains("SELECT ") || up.contains("SELECT\n") || up.contains("WITH "))
                && up.contains("FROM ")
            {
                out.push(unescaped);
            }
            i = next_i;
            continue;
        }
        i += m[i..].chars().next().map_or(1, char::len_utf8);
    }
    out
}

fn extract_sql_from_join_tables(sql: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut ctes: HashSet<String> = HashSet::new();
    let tokens: Vec<&str> = sql
        .split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ',' | ';'))
        .filter(|t| !t.is_empty())
        .collect();

    for i in 0..tokens.len().saturating_sub(1) {
        if tokens[i + 1].eq_ignore_ascii_case("AS")
            && i > 0
            && (tokens[i - 1].eq_ignore_ascii_case("WITH")
                || tokens[i - 1].eq_ignore_ascii_case("RECURSIVE"))
        {
            let name = tokens[i]
                .trim_matches(|c: char| matches!(c, '[' | ']' | '"' | '`'))
                .to_ascii_lowercase();
            if !name.is_empty() {
                ctes.insert(name);
            }
        }
    }

    for i in 0..tokens.len() {
        let up = tokens[i].to_ascii_uppercase();
        if matches!(up.as_str(), "FROM" | "JOIN") {
            if let Some(raw_next) = tokens.get(i + 1) {
                let cleaned = raw_next.trim_matches(|c: char| matches!(c, '[' | ']' | '"' | '`' | ';'));
                let low = cleaned.to_ascii_lowercase();
                if low.is_empty()
                    || matches!(low.as_str(), "select" | "lateral" | "unnest" | "values")
                {
                    continue;
                }
                let parts: Vec<String> = cleaned
                    .split('.')
                    .map(|p| p.trim_matches(|c: char| matches!(c, '[' | ']' | '"' | '`')).to_string())
                    .filter(|p| !p.is_empty())
                    .collect();
                if let Some(tbl) = parts.last() {
                    if ctes.contains(&tbl.to_ascii_lowercase()) {
                        continue;
                    }
                    let sch = if parts.len() >= 2 {
                        parts[parts.len() - 2].clone()
                    } else {
                        String::new()
                    };
                    out.push((sch, tbl.clone()));
                }
            }
        }
    }
    out
}

/// Discover and parse a PBIP Power BI `.Report` directory OR a direct `.pbix` archive
/// (auto-detects `.pbix` files, `*.Report` folders, or sibling `*.Report` next to `.pbip` / `*.SemanticModel`).
pub fn discover_and_parse_pbip_report(path: &Path) -> Result<Option<ParsedPbipReport>, String> {
    validate_report_input_path(path)?;
    if path.is_file()
        && path
            .extension()
            .and_then(|s| s.to_str())
            .map(|e| e.eq_ignore_ascii_case("pbix"))
            .unwrap_or(false)
    {
        return parse_pbix_file(path).map(Some);
    }
    let Some(report_dir) = resolve_report_dir(path) else {
        return Ok(None);
    };
    parse_report_dir(&report_dir).map(Some)
}

/// Parse a `.pbix` Power BI Desktop file directly from disk (bounded against ZIP bombs).
pub fn parse_pbix_file(path: &Path) -> Result<ParsedPbipReport, String> {
    validate_report_input_path(path)?;
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| format!("Cannot inspect '{}': {}", path.display(), e))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(format!("Refused non-regular or symlink .pbix '{}'.", path.display()));
    }
    if meta.len() > MAX_PBIX_ARCHIVE_BYTES {
        return Err(format!(
            "Refused .pbix archive '{}' exceeding 128 MB safety limit.",
            path.display()
        ));
    }
    let file = std::fs::File::open(path)
        .map_err(|e| format!("Cannot open '{}': {}", path.display(), e))?;
    let mut bytes = Vec::with_capacity(meta.len().min(MAX_PBIX_ARCHIVE_BYTES) as usize);
    file.take(MAX_PBIX_ARCHIVE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Failed reading .pbix '{}': {}", path.display(), e))?;
    if bytes.len() as u64 > MAX_PBIX_ARCHIVE_BYTES {
        return Err(format!(
            "Refused .pbix archive '{}' exceeding 128 MB safety limit.",
            path.display()
        ));
    }
    let report_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("Power BI Report");
    parse_pbix_bytes(&bytes, report_name)
}

/// Parse a `.pbix` ZIP archive completely in memory (extracting `Report/Layout` UTF-16LE or UTF-8 JSON).
pub fn parse_pbix_bytes(bytes: &[u8], report_name: &str) -> Result<ParsedPbipReport, String> {
    const MAX_PBIX_ENTRIES: usize = 4096;
    if bytes.len() as u64 > MAX_PBIX_ARCHIVE_BYTES {
        return Err("Refused .pbix payload exceeding 128 MB safety limit.".to_string());
    }
    let reader = Cursor::new(bytes);
    let mut archive = zip::ZipArchive::new(reader)
        .map_err(|e| format!("Invalid .pbix ZIP archive '{}': {}", report_name, e))?;
    if archive.len() > MAX_PBIX_ENTRIES {
        return Err(format!(
            "Refused .pbix archive '{}' with {} entries (exceeds {} entry limit).",
            report_name,
            archive.len(),
            MAX_PBIX_ENTRIES
        ));
    }

    let layout_name: Option<String> = archive
        .file_names()
        .filter_map(|r| r.ok())
        .find(|ename| {
            let norm = ename.replace('\\', "/").to_ascii_lowercase();
            norm == "report/layout" || norm.ends_with("/report/layout")
        })
        .map(|ename| ename.into_owned());
    let ename = layout_name.ok_or_else(|| {
        format!(
            "Archive '{}' does not contain a Report/Layout entry (may be encrypted, Live Connect-only, or not a valid .pbix).",
            report_name
        )
    })?;
    let entry = archive
        .by_name(&ename)
        .map_err(|e| format!("Failed reading Report/Layout from '{}': {}", report_name, e))?;
    if entry.size() > MAX_PBIX_LAYOUT_BYTES {
        return Err(format!(
            "Refused Report/Layout in '{}' exceeding 32 MB uncompressed limit.",
            report_name
        ));
    }
    let mut raw = Vec::with_capacity((entry.size().min(MAX_PBIX_LAYOUT_BYTES)) as usize);
    entry
        .take(MAX_PBIX_LAYOUT_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|e| format!("Failed decompressing Report/Layout: {}", e))?;
    if raw.len() as u64 > MAX_PBIX_LAYOUT_BYTES {
        return Err("Refused Report/Layout exceeding 32 MB uncompressed limit.".to_string());
    }

    let text = decode_pbix_layout_text(&raw)?;
    let root: Value = serde_json::from_str(&text)
        .map_err(|e| format!("Invalid JSON in Report/Layout for '{}': {}", report_name, e))?;
    let mut parsed = ParsedPbipReport {
        report_name: report_name.trim().to_string(),
        ..Default::default()
    };
    parse_classic_report_json(&root, &mut parsed);
    Ok(parsed)
}

fn decode_pbix_layout_text(raw: &[u8]) -> Result<String, String> {
    if raw.is_empty() {
        return Err("Report/Layout is empty.".to_string());
    }
    // UTF-16LE BOM (0xFF 0xFE)
    if raw.len() >= 2 && raw[0] == 0xFF && raw[1] == 0xFE {
        let u16s: Vec<u16> = raw[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return Ok(String::from_utf16_lossy(&u16s).trim_start_matches('\u{FEFF}').to_string());
    }
    // UTF-16BE BOM (0xFE 0xFF)
    if raw.len() >= 2 && raw[0] == 0xFE && raw[1] == 0xFF {
        let u16s: Vec<u16> = raw[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return Ok(String::from_utf16_lossy(&u16s).trim_start_matches('\u{FEFF}').to_string());
    }
    // UTF-16LE without BOM (standard Power BI .pbix: `{` followed by `\0`)
    if raw.len() >= 4 && raw[1] == 0 && (raw[0] == b'{' || raw[0] == b' ' || raw[0] == b'\r' || raw[0] == b'\n') {
        let u16s: Vec<u16> = raw
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return Ok(String::from_utf16_lossy(&u16s).trim_start_matches('\u{FEFF}').to_string());
    }
    // UTF-8 fallback (with optional UTF-8 BOM)
    let s = String::from_utf8(raw.to_vec())
        .map_err(|e| format!("Report/Layout is neither UTF-16LE nor valid UTF-8: {}", e))?;
    Ok(s.trim_start_matches('\u{FEFF}').to_string())
}

/// Parse a Power BI PBIR or classic `report.json` report from in-memory `(relative_path, json_text)` pairs
/// (used by Microsoft Fabric `getDefinition` REST API responses!).
pub fn parse_pbir_files_from_memory(
    report_name: &str,
    files: &[(String, String)],
) -> ParsedPbipReport {
    let mut parsed = ParsedPbipReport {
        report_name: report_name.trim().to_string(),
        ..Default::default()
    };

    // Normalize paths to lowercase forward-slash lookup
    let mut page_jsons: HashMap<String, Value> = HashMap::new();
    let mut visual_jsons: HashMap<String, Vec<(String, Value)>> = HashMap::new();
    let mut classic_root: Option<Value> = None;
    let mut pbir_report_root: Option<Value> = None;

    for (raw_path, content) in files {
        let norm = raw_path.replace('\\', "/").trim_start_matches('/').to_string();
        let low = norm.to_ascii_lowercase();
        if !low.ends_with(".json") {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(content) else {
            continue;
        };
        if low == "definition/report.json" || low.ends_with("/definition/report.json") {
            pbir_report_root = Some(val);
            continue;
        }
        if low == "report.json" || (low.ends_with("/report.json") && !low.contains("/definition/")) {
            classic_root = Some(val);
            continue;
        }
        // Match `.../pages/<page_id>/page.json` and `.../pages/<page_id>/visuals/<visual_id>/visual.json`
        if let Some(after_pages) = low.split("/pages/").nth(1).or_else(|| low.strip_prefix("pages/")) {
            let orig_after = norm
                .split_once("/pages/")
                .or_else(|| norm.split_once("/Pages/"))
                .map(|(_, r)| r)
                .unwrap_or(after_pages);
            let segs: Vec<&str> = orig_after.split('/').collect();
            if segs.len() == 2 && segs[1].eq_ignore_ascii_case("page.json") {
                page_jsons.insert(segs[0].to_string(), val);
            } else if segs.len() == 4
                && segs[1].eq_ignore_ascii_case("visuals")
                && segs[3].eq_ignore_ascii_case("visual.json")
            {
                visual_jsons
                    .entry(segs[0].to_string())
                    .or_default()
                    .push((segs[2].to_string(), val));
            }
        }
    }

    if let Some(ref rep_root) = pbir_report_root {
        let alias_map: HashMap<String, String> = HashMap::new();
        let mut seen_m = HashSet::new();
        let mut seen_c = HashSet::new();
        if let Some(fc) = rep_root.get("filterConfig") {
            collect_visual_fields_with_role(
                fc,
                &alias_map,
                "Report Filter",
                &mut parsed.report_filter_measures,
                &mut parsed.report_filter_columns,
                &mut seen_m,
                &mut seen_c,
                0,
            );
        }
    }

    if !page_jsons.is_empty() || !visual_jsons.is_empty() {
        let mut page_ids: Vec<String> = page_jsons
            .keys()
            .chain(visual_jsons.keys())
            .cloned()
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        page_ids.sort();
        for pid in page_ids {
            let pval = page_jsons.get(&pid);
            let page_info = extract_pbir_page_info(&pid, pval);
            let page_name = page_info.display_name.clone();
            parsed.pages.push(page_info);

            if let Some(mut vlist) = visual_jsons.remove(&pid) {
                vlist.sort_by(|a, b| a.0.cmp(&b.0));
                for (fallback_vid, vval) in vlist {
                    if let Some(binding) =
                        parse_pbir_visual_value(&pid, &page_name, &fallback_vid, &vval)
                    {
                        parsed.visuals.push(binding);
                    }
                }
            }
        }
        return parsed;
    }

    if let Some(root) = classic_root {
        parse_classic_report_json(&root, &mut parsed);
    }
    parsed
}

fn resolve_report_dir(path: &Path) -> Option<PathBuf> {
    let fname = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if path.is_dir() && fname.ends_with(".report") {
        return Some(path.to_path_buf());
    }
    // Check inside directory (PBIP root folder containing *.Report)
    if path.is_dir() {
        if let Some(found) = find_child_report_dir(path) {
            return Some(found);
        }
    }
    // Check sibling folder (when user passed MyProject.pbip or MyModel.SemanticModel)
    if let Some(parent) = path.parent() {
        if let Some(found) = find_child_report_dir(parent) {
            return Some(found);
        }
    }
    None
}

fn find_child_report_dir(dir: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if let Ok(meta) = std::fs::symlink_metadata(&p) {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                continue;
            }
        }
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if name.ends_with(".report") {
            return Some(p);
        }
    }
    None
}

fn parse_report_dir(report_dir: &Path) -> Result<ParsedPbipReport, String> {
    let report_name = report_dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Power BI Report")
        .trim_end_matches(".Report")
        .trim_end_matches(".report")
        .to_string();

    let mut parsed = ParsedPbipReport {
        report_name,
        ..Default::default()
    };

    // 1. Modern PBIR format: `<report>/definition/pages/<page_id>/page.json` + `visuals/<vid>/visual.json`
    let pbir_def = report_dir.join("definition");
    let def_safe = std::fs::symlink_metadata(&pbir_def)
        .map(|m| !m.file_type().is_symlink() && m.is_dir())
        .unwrap_or(false);
    if def_safe {
        let pbir_rep_json = pbir_def.join("report.json");
        if pbir_rep_json.is_file() {
            if let Ok(raw) = read_json_file_bounded(&pbir_rep_json) {
                if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                    if let Some(fc) = v.get("filterConfig") {
                        let alias_map = HashMap::new();
                        let mut seen_m = HashSet::new();
                        let mut seen_c = HashSet::new();
                        collect_visual_fields_with_role(
                            fc,
                            &alias_map,
                            "Report Filter",
                            &mut parsed.report_filter_measures,
                            &mut parsed.report_filter_columns,
                            &mut seen_m,
                            &mut seen_c,
                            0,
                        );
                    }
                }
            }
        }
    }
    let pbir_pages = pbir_def.join("pages");
    if def_safe && pbir_pages.is_dir() {
        let meta = std::fs::symlink_metadata(&pbir_pages)
            .map_err(|e| format!("Cannot inspect PBIR pages directory: {}", e))?;
        if !meta.file_type().is_symlink() {
            parse_pbir_pages(&pbir_pages, &mut parsed)?;
            if !parsed.pages.is_empty() || !parsed.visuals.is_empty() {
                return Ok(parsed);
            }
        }
    }

    // 2. Classic PBIP format: `<report>/report.json`
    let classic = report_dir.join("report.json");
    if classic.is_file() {
        let raw = read_json_file_bounded(&classic)?;
        if let Ok(root) = serde_json::from_str::<Value>(&raw) {
            parse_classic_report_json(&root, &mut parsed);
        }
    }

    Ok(parsed)
}

fn extract_pbir_page_info(page_id: &str, page_val: Option<&Value>) -> ReportPageInfo {
    let mut display_name = page_id.to_string();
    let mut visibility = "Visible".to_string();
    let mut width = 1280.0_f64;
    let mut height = 720.0_f64;
    let mut page_filter_measures = Vec::new();
    let mut page_filter_columns = Vec::new();

    if let Some(v) = page_val {
        if let Some(dn) = v.get("displayName").and_then(|x| x.as_str()) {
            if !dn.trim().is_empty() {
                display_name = dn.trim().to_string();
            }
        }
        if let Some(w) = v.get("width").and_then(|x| x.as_f64()).filter(|w| *w > 0.0) {
            width = w;
        }
        if let Some(h) = v.get("height").and_then(|x| x.as_f64()).filter(|h| *h > 0.0) {
            height = h;
        }

        // Detect Tooltip, Drillthrough, Hidden, or Visible
        let page_type = v
            .get("type")
            .and_then(|x| x.as_str())
            .or_else(|| v.pointer("/pageBinding/type").and_then(|x| x.as_str()))
            .unwrap_or("");
        let vis_str = v.get("visibility").and_then(|x| x.as_str()).unwrap_or("");
        if page_type.eq_ignore_ascii_case("Tooltip") {
            visibility = "Tooltip".to_string();
        } else if page_type.eq_ignore_ascii_case("Drillthrough") {
            visibility = "Drillthrough".to_string();
        } else if vis_str.eq_ignore_ascii_case("HiddenInViewMode")
            || vis_str.eq_ignore_ascii_case("Hidden")
        {
            visibility = "Hidden".to_string();
        }

        // Page-level filters
        if let Some(fc) = v.get("filterConfig") {
            let alias_map = HashMap::new();
            let mut seen_m = HashSet::new();
            let mut seen_c = HashSet::new();
            collect_visual_fields_with_role(
                fc,
                &alias_map,
                "Page Filter",
                &mut page_filter_measures,
                &mut page_filter_columns,
                &mut seen_m,
                &mut seen_c,
                0,
            );
        }
    }

    ReportPageInfo {
        page_id: page_id.to_string(),
        display_name,
        visibility,
        width,
        height,
        page_filter_measures,
        page_filter_columns,
    }
}

fn parse_pbir_visual_value(
    page_id: &str,
    page_name: &str,
    fallback_vid: &str,
    v: &Value,
) -> Option<ReportVisualBinding> {
    let visual_id = v
        .get("name")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| fallback_vid.to_string());
    let visual_type = v
        .pointer("/visual/visualType")
        .and_then(|x| x.as_str())
        .unwrap_or("visual")
        .to_string();
    let visual_title = extract_pbir_visual_title(v).unwrap_or_default();
    let is_hidden = v
        .get("isHidden")
        .and_then(|x| x.as_bool())
        .or_else(|| v.pointer("/visual/isHidden").and_then(|x| x.as_bool()))
        .unwrap_or(false);
    let pos = v.get("position");
    let x = pos.and_then(|p| p.get("x")).and_then(|n| n.as_f64()).unwrap_or(0.0);
    let y = pos.and_then(|p| p.get("y")).and_then(|n| n.as_f64()).unwrap_or(0.0);
    let width = pos.and_then(|p| p.get("width")).and_then(|n| n.as_f64()).unwrap_or(280.0);
    let height = pos.and_then(|p| p.get("height")).and_then(|n| n.as_f64()).unwrap_or(180.0);

    let mut measures: Vec<ReportFieldBinding> = Vec::new();
    let mut columns: Vec<ReportFieldBinding> = Vec::new();
    let mut seen_m: HashSet<(String, String, String)> = HashSet::new();
    let mut seen_c: HashSet<(String, String, String)> = HashSet::new();
    let alias_map: HashMap<String, String> = HashMap::new();

    // 1. Query state buckets (Values/Axis vs Tooltip)
    if let Some(qs) = v.pointer("/visual/query/queryState").and_then(|x| x.as_object()) {
        for (bucket, bucket_val) in qs {
            let role = if bucket.to_ascii_lowercase().contains("tooltip") {
                "Tooltip"
            } else {
                "Values/Axis"
            };
            collect_visual_fields_with_role(
                bucket_val,
                &alias_map,
                role,
                &mut measures,
                &mut columns,
                &mut seen_m,
                &mut seen_c,
                0,
            );
        }
    }

    // 2. Visual-level filters
    if let Some(fc) = v.get("filterConfig") {
        collect_visual_fields_with_role(
            fc,
            &alias_map,
            "Visual Filter",
            &mut measures,
            &mut columns,
            &mut seen_m,
            &mut seen_c,
            0,
        );
    }

    // 3. Conditional formatting & dynamic titles/subtitles inside `objects` / `visualContainerObjects`
    for ptr in ["/visual/objects", "/visual/visualContainerObjects"] {
        if let Some(obj) = v.pointer(ptr) {
            collect_visual_fields_with_role(
                obj,
                &alias_map,
                "Conditional Formatting",
                &mut measures,
                &mut columns,
                &mut seen_m,
                &mut seen_c,
                0,
            );
        }
    }

    // 4. Fallback sweep for any fields elsewhere in the visual payload
    if measures.is_empty() && columns.is_empty() {
        collect_visual_fields_with_role(
            v,
            &alias_map,
            "Values/Axis",
            &mut measures,
            &mut columns,
            &mut seen_m,
            &mut seen_c,
            0,
        );
    }

    if measures.is_empty() && columns.is_empty() {
        return None;
    }

    Some(ReportVisualBinding {
        page_id: page_id.to_string(),
        page_name: page_name.to_string(),
        visual_id,
        visual_type,
        visual_title,
        is_hidden,
        x,
        y,
        width,
        height,
        measures,
        columns,
    })
}

fn parse_pbir_pages(pages_dir: &Path, out: &mut ParsedPbipReport) -> Result<(), String> {
    let mut files_read = 0usize;
    let mut dirs_visited = 0usize;
    let mut total_bytes = 0u64;

    let mut page_dirs: Vec<PathBuf> = std::fs::read_dir(pages_dir)
        .map_err(|e| format!("Failed reading PBIR pages: {}", e))?
        .flatten()
        .map(|e| e.path())
        .collect();
    page_dirs.sort();

    for pdir in page_dirs {
        dirs_visited += 1;
        if dirs_visited > MAX_REPORT_VISITED_DIRS
            || files_read >= MAX_REPORT_FILES
            || total_bytes >= MAX_TOTAL_REPORT_BYTES
        {
            break;
        }
        let Ok(meta) = std::fs::symlink_metadata(&pdir) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        let page_id = pdir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("page")
            .to_string();

        let mut page_val: Option<Value> = None;
        let page_json = pdir.join("page.json");
        if page_json.is_file() {
            if let Ok(raw) = read_json_file_bounded(&page_json) {
                total_bytes = total_bytes.saturating_add(raw.len() as u64);
                files_read += 1;
                if total_bytes > MAX_TOTAL_REPORT_BYTES {
                    break;
                }
                page_val = serde_json::from_str::<Value>(&raw).ok();
            }
        }
        let page_info = extract_pbir_page_info(&page_id, page_val.as_ref());
        let page_name = page_info.display_name.clone();
        out.pages.push(page_info);

        let visuals_dir = pdir.join("visuals");
        let vis_dir_safe = std::fs::symlink_metadata(&visuals_dir)
            .map(|m| !m.file_type().is_symlink() && m.is_dir())
            .unwrap_or(false);
        if !vis_dir_safe {
            continue;
        }
        let mut vdirs: Vec<PathBuf> = std::fs::read_dir(&visuals_dir)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect();
        vdirs.sort();

        for vdir in vdirs {
            dirs_visited += 1;
            if dirs_visited > MAX_REPORT_VISITED_DIRS
                || files_read >= MAX_REPORT_FILES
                || total_bytes >= MAX_TOTAL_REPORT_BYTES
            {
                break;
            }
            let Ok(vmeta) = std::fs::symlink_metadata(&vdir) else {
                continue;
            };
            if vmeta.file_type().is_symlink() || !vmeta.is_dir() {
                continue;
            }
            let vjson = vdir.join("visual.json");
            if !vjson.is_file() {
                continue;
            }
            let Ok(raw) = read_json_file_bounded(&vjson) else {
                continue;
            };
            total_bytes = total_bytes.saturating_add(raw.len() as u64);
            files_read += 1;
            if total_bytes > MAX_TOTAL_REPORT_BYTES {
                break;
            }
            let Ok(v) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            let fallback_vid = vdir
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("visual");
            if let Some(binding) = parse_pbir_visual_value(&page_id, &page_name, fallback_vid, &v) {
                out.visuals.push(binding);
            }
        }
    }
    Ok(())
}

fn parse_classic_report_json(root: &Value, out: &mut ParsedPbipReport) {
    // Report-level filters (`root.filters`)
    if let Some(flt_val) = parse_json_or_value(root.get("filters")) {
        let alias_map = HashMap::new();
        let mut seen_m = HashSet::new();
        let mut seen_c = HashSet::new();
        collect_visual_fields_with_role(
            &flt_val,
            &alias_map,
            "Report Filter",
            &mut out.report_filter_measures,
            &mut out.report_filter_columns,
            &mut seen_m,
            &mut seen_c,
            0,
        );
    }

    let Some(sections) = root.get("sections").and_then(|s| s.as_array()) else {
        return;
    };
    for (s_idx, sec) in sections.iter().enumerate() {
        let page_id = sec
            .get("name")
            .and_then(|x| x.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("page_{}", s_idx + 1));
        let page_name = sec
            .get("displayName")
            .and_then(|x| x.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|| page_id.clone());
        let width = sec.get("width").and_then(|x| x.as_f64()).filter(|w| *w > 0.0).unwrap_or(1280.0);
        let height = sec.get("height").and_then(|x| x.as_f64()).filter(|h| *h > 0.0).unwrap_or(720.0);

        let sec_cfg = parse_json_or_value(sec.get("config")).unwrap_or(Value::Null);
        let mut visibility = "Visible".to_string();
        let is_tooltip = sec_cfg
            .pointer("/objects/pageInformation/0/properties/type/expr/Literal/Value")
            .and_then(|v| v.as_str())
            .map(|s| s.to_ascii_lowercase().contains("tooltip"))
            .unwrap_or(false)
            || sec_cfg
                .get("type")
                .and_then(|v| v.as_i64())
                .map(|t| t == 1)
                .unwrap_or(false)
            || sec_cfg
                .get("tooltip")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
        let is_drillthrough = sec_cfg
            .get("isDrillthrough")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || sec
                .get("filters")
                .and_then(|v| v.as_str())
                .map(|s| s.to_ascii_lowercase().contains("drillthrough"))
                .unwrap_or(false);
        let is_hidden_sec = sec_cfg
            .get("visibility")
            .and_then(|v| v.as_i64())
            .map(|n| n == 1)
            .unwrap_or(false)
            || sec_cfg
                .get("visibility")
                .and_then(|v| v.as_str())
                .map(|s| s.eq_ignore_ascii_case("HiddenInViewMode") || s.eq_ignore_ascii_case("Hidden"))
                .unwrap_or(false);

        if is_tooltip {
            visibility = "Tooltip".to_string();
        } else if is_drillthrough {
            visibility = "Drillthrough".to_string();
        } else if is_hidden_sec {
            visibility = "Hidden".to_string();
        }

        let mut page_filter_measures = Vec::new();
        let mut page_filter_columns = Vec::new();
        if let Some(sec_flt) = parse_json_or_value(sec.get("filters")) {
            let alias_map = HashMap::new();
            let mut seen_m = HashSet::new();
            let mut seen_c = HashSet::new();
            collect_visual_fields_with_role(
                &sec_flt,
                &alias_map,
                "Page Filter",
                &mut page_filter_measures,
                &mut page_filter_columns,
                &mut seen_m,
                &mut seen_c,
                0,
            );
        }

        out.pages.push(ReportPageInfo {
            page_id: page_id.clone(),
            display_name: page_name.clone(),
            visibility,
            width,
            height,
            page_filter_measures,
            page_filter_columns,
        });

        let Some(vcs) = sec.get("visualContainers").and_then(|v| v.as_array()) else {
            continue;
        };
        for (v_idx, vc) in vcs.iter().enumerate() {
            let cfg_val: Value = parse_json_or_value(vc.get("config")).unwrap_or(Value::Null);
            let visual_id = cfg_val
                .get("name")
                .and_then(|x| x.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("{}_v{}", page_id, v_idx + 1));
            let visual_type = cfg_val
                .pointer("/singleVisual/visualType")
                .and_then(|x| x.as_str())
                .unwrap_or("visual")
                .to_string();
            let visual_title = extract_classic_visual_title(&cfg_val).unwrap_or_default();
            let is_hidden = cfg_val
                .pointer("/singleVisual/display/mode")
                .and_then(|x| x.as_str())
                .map(|m| m.eq_ignore_ascii_case("hidden"))
                .unwrap_or(false)
                || cfg_val.get("isHidden").and_then(|x| x.as_bool()).unwrap_or(false);

            let layout_pos = cfg_val.pointer("/layouts/0/position");
            let x = vc
                .get("x")
                .and_then(|n| n.as_f64())
                .or_else(|| layout_pos.and_then(|p| p.get("x")).and_then(|n| n.as_f64()))
                .unwrap_or(0.0);
            let y = vc
                .get("y")
                .and_then(|n| n.as_f64())
                .or_else(|| layout_pos.and_then(|p| p.get("y")).and_then(|n| n.as_f64()))
                .unwrap_or(0.0);
            let vw = vc
                .get("width")
                .and_then(|n| n.as_f64())
                .or_else(|| layout_pos.and_then(|p| p.get("width")).and_then(|n| n.as_f64()))
                .unwrap_or(280.0);
            let vh = vc
                .get("height")
                .and_then(|n| n.as_f64())
                .or_else(|| layout_pos.and_then(|p| p.get("height")).and_then(|n| n.as_f64()))
                .unwrap_or(180.0);

            // Build alias -> Entity map from `prototypeQuery.From` (`{ Name: "f", Entity: "Fact Sales" }`)
            let mut alias_map: HashMap<String, String> = HashMap::new();
            if let Some(from_arr) = cfg_val
                .pointer("/singleVisual/prototypeQuery/From")
                .and_then(|f| f.as_array())
            {
                for item in from_arr {
                    if let (Some(alias), Some(ent)) = (
                        item.get("Name").and_then(|x| x.as_str()),
                        item.get("Entity").and_then(|x| x.as_str()),
                    ) {
                        alias_map.insert(alias.to_string(), ent.to_string());
                    }
                }
            }

            // Detect tooltip queryRefs from `singleVisual.projections.Tooltips`
            let mut tooltip_refs: HashSet<String> = HashSet::new();
            if let Some(projs) = cfg_val
                .pointer("/singleVisual/projections")
                .and_then(|p| p.as_object())
            {
                for (bucket, arr) in projs {
                    if bucket.to_ascii_lowercase().contains("tooltip") {
                        if let Some(items) = arr.as_array() {
                            for item in items {
                                if let Some(qr) = item.get("queryRef").and_then(|x| x.as_str()) {
                                    tooltip_refs.insert(qr.to_ascii_lowercase());
                                }
                            }
                        }
                    }
                }
            }

            let mut measures: Vec<ReportFieldBinding> = Vec::new();
            let mut columns: Vec<ReportFieldBinding> = Vec::new();
            let mut seen_m: HashSet<(String, String, String)> = HashSet::new();
            let mut seen_c: HashSet<(String, String, String)> = HashSet::new();

            // 1. Prototype query select items (Values/Axis vs Tooltip)
            if let Some(select_arr) = cfg_val
                .pointer("/singleVisual/prototypeQuery/Select")
                .and_then(|s| s.as_array())
            {
                for item in select_arr {
                    let qname = item
                        .get("Name")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let role = if tooltip_refs.contains(&qname) {
                        "Tooltip"
                    } else {
                        "Values/Axis"
                    };
                    collect_visual_fields_with_role(
                        item,
                        &alias_map,
                        role,
                        &mut measures,
                        &mut columns,
                        &mut seen_m,
                        &mut seen_c,
                        0,
                    );
                }
            }

            // 2. Conditional formatting & dynamic titles inside objects / vcObjects
            for ptr in ["/singleVisual/objects", "/singleVisual/vcObjects"] {
                if let Some(obj) = cfg_val.pointer(ptr) {
                    collect_visual_fields_with_role(
                        obj,
                        &alias_map,
                        "Conditional Formatting",
                        &mut measures,
                        &mut columns,
                        &mut seen_m,
                        &mut seen_c,
                        0,
                    );
                }
            }

            // 3. Visual-level filters (`vc.filters`)
            if let Some(flt_val) = parse_json_or_value(vc.get("filters")) {
                collect_visual_fields_with_role(
                    &flt_val,
                    &alias_map,
                    "Visual Filter",
                    &mut measures,
                    &mut columns,
                    &mut seen_m,
                    &mut seen_c,
                    0,
                );
            }

            // 4. Fallback sweep if nothing matched structured buckets
            if measures.is_empty() && columns.is_empty() {
                collect_visual_fields_with_role(
                    &cfg_val,
                    &alias_map,
                    "Values/Axis",
                    &mut measures,
                    &mut columns,
                    &mut seen_m,
                    &mut seen_c,
                    0,
                );
            }

            if !measures.is_empty() || !columns.is_empty() {
                out.visuals.push(ReportVisualBinding {
                    page_id: page_id.clone(),
                    page_name: page_name.clone(),
                    visual_id,
                    visual_type,
                    visual_title,
                    is_hidden,
                    x,
                    y,
                    width: vw,
                    height: vh,
                    measures,
                    columns,
                });
            }
        }
    }
}

fn parse_json_or_value(opt: Option<&Value>) -> Option<Value> {
    match opt {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok(),
        Some(v) if !v.is_null() => Some(v.clone()),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_visual_fields_with_role(
    val: &Value,
    alias_map: &HashMap<String, String>,
    role: &str,
    measures: &mut Vec<ReportFieldBinding>,
    columns: &mut Vec<ReportFieldBinding>,
    seen_m: &mut HashSet<(String, String, String)>,
    seen_c: &mut HashSet<(String, String, String)>,
    depth: usize,
) {
    if depth > 24 {
        return;
    }
    match val {
        Value::Object(map) => {
            if let Some(m_obj) = map.get("Measure").and_then(|v| v.as_object()) {
                if let Some((ent, prop)) = extract_entity_property(m_obj, alias_map) {
                    let key = (
                        ent.to_ascii_lowercase(),
                        prop.to_ascii_lowercase(),
                        role.to_ascii_lowercase(),
                    );
                    if seen_m.insert(key) {
                        measures.push(ReportFieldBinding {
                            entity: ent,
                            property: prop,
                            role: role.to_string(),
                        });
                    }
                }
            }
            if let Some(c_obj) = map.get("Column").and_then(|v| v.as_object()) {
                if let Some((ent, prop)) = extract_entity_property(c_obj, alias_map) {
                    let key = (
                        ent.to_ascii_lowercase(),
                        prop.to_ascii_lowercase(),
                        role.to_ascii_lowercase(),
                    );
                    if seen_c.insert(key) {
                        columns.push(ReportFieldBinding {
                            entity: ent,
                            property: prop,
                            role: role.to_string(),
                        });
                    }
                }
            }
            for child in map.values() {
                collect_visual_fields_with_role(
                    child, alias_map, role, measures, columns, seen_m, seen_c, depth + 1,
                );
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_visual_fields_with_role(
                    item, alias_map, role, measures, columns, seen_m, seen_c, depth + 1,
                );
            }
        }
        _ => {}
    }
}

fn extract_entity_property(
    obj: &serde_json::Map<String, Value>,
    alias_map: &HashMap<String, String>,
) -> Option<(String, String)> {
    let prop = obj.get("Property")?.as_str()?.trim().to_string();
    if prop.is_empty() {
        return None;
    }
    let src_ref = obj
        .get("Expression")
        .and_then(|e| e.get("SourceRef"))
        .and_then(|s| s.as_object())?;
    let entity = if let Some(ent) = src_ref.get("Entity").and_then(|x| x.as_str()) {
        ent.trim().to_string()
    } else if let Some(alias) = src_ref.get("Source").and_then(|x| x.as_str()) {
        alias_map
            .get(alias)
            .cloned()
            .unwrap_or_else(|| alias.trim().to_string())
    } else {
        return None;
    };
    if entity.is_empty() {
        return None;
    }
    Some((entity, prop))
}

fn extract_pbir_visual_title(v: &Value) -> Option<String> {
    let arr = v
        .pointer("/visual/visualContainerObjects/title")
        .and_then(|x| x.as_array())?;
    for item in arr {
        if let Some(raw) = item
            .pointer("/properties/text/expr/Literal/Value")
            .and_then(|x| x.as_str())
        {
            let cleaned = raw.trim().trim_matches('\'').trim().to_string();
            if !cleaned.is_empty() {
                return Some(cleaned);
            }
        }
    }
    None
}

fn extract_classic_visual_title(cfg: &Value) -> Option<String> {
    let arr = cfg
        .pointer("/singleVisual/vcObjects/title")
        .and_then(|x| x.as_array())?;
    for item in arr {
        if let Some(raw) = item
            .pointer("/properties/text/expr/Literal/Value")
            .and_then(|x| x.as_str())
        {
            let cleaned = raw.trim().trim_matches('\'').trim().to_string();
            if !cleaned.is_empty() {
                return Some(cleaned);
            }
        }
    }
    None
}

fn read_json_file_bounded(path: &Path) -> Result<String, String> {
    use std::io::Read;
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| format!("Cannot read '{}': {}", path.display(), e))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(format!("Refused non-regular or symlink file '{}'.", path.display()));
    }
    if meta.len() > MAX_REPORT_FILE_BYTES {
        return Err(format!(
            "Refused report JSON '{}' larger than 16 MB.",
            path.display()
        ));
    }
    let file = std::fs::File::open(path)
        .map_err(|e| format!("Open failed '{}': {}", path.display(), e))?;
    let fmeta = file
        .metadata()
        .map_err(|e| format!("Metadata failed '{}': {}", path.display(), e))?;
    if !fmeta.is_file() || fmeta.len() > MAX_REPORT_FILE_BYTES {
        return Err(format!(
            "Refused report JSON '{}' exceeding size or file-type policy.",
            path.display()
        ));
    }
    let mut buf = Vec::with_capacity(fmeta.len().min(MAX_REPORT_FILE_BYTES) as usize);
    file.take(MAX_REPORT_FILE_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("Read failed '{}': {}", path.display(), e))?;
    if buf.len() as u64 > MAX_REPORT_FILE_BYTES {
        return Err(format!(
            "Refused report JSON '{}' larger than 16 MB.",
            path.display()
        ));
    }
    String::from_utf8(buf).map_err(|e| format!("Invalid UTF-8 in '{}': {}", path.display(), e))
}

/// Extract 1-part, 2-part (`schema.table`), or 3-part (`database.schema.table`) table/view references
/// from SQL DDL/queries (handles `--` and `/* */` comments, CTE exclusions, and `[]` / `""` / `` `` `` quoting).
pub fn extract_qualified_sql_table_refs(sql: &str) -> Vec<(String, String, String)> {
    // Strip `--` line comments and `/* ... */` block comments cleanly
    let mut cleaned = String::with_capacity(sql.len());
    let chars: Vec<char> = sql.chars().collect();
    let mut i = 0;
    let mut in_sq = false;
    while i < chars.len() {
        if !in_sq && i + 1 < chars.len() && chars[i] == '-' && chars[i + 1] == '-' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            cleaned.push(' ');
            continue;
        }
        if !in_sq && i + 1 < chars.len() && chars[i] == '/' && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(chars.len());
            cleaned.push(' ');
            continue;
        }
        if chars[i] == '\'' {
            in_sq = !in_sq;
        }
        cleaned.push(chars[i]);
        i += 1;
    }

    let mut out = Vec::new();
    let mut seen: HashSet<(String, String, String)> = HashSet::new();
    let mut ctes: HashSet<String> = HashSet::new();
    let tokens: Vec<&str> = cleaned
        .split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ',' | ';'))
        .filter(|t| !t.is_empty())
        .collect();

    // Detect ALL CTE names including comma-separated CTEs:
    // `WITH cte1 AS (...), cte2 AS (...), cte3 (c1, c2) AS MATERIALIZED (...)`
    let mut raw_toks: Vec<String> = Vec::new();
    let mut cur = String::new();
    for ch in cleaned.chars() {
        if matches!(ch, '(' | ')' | ',' | ';') {
            if !cur.is_empty() {
                raw_toks.push(std::mem::take(&mut cur));
            }
            raw_toks.push(ch.to_string());
        } else if ch.is_whitespace() {
            if !cur.is_empty() {
                raw_toks.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        raw_toks.push(cur);
    }
    for idx in 0..raw_toks.len() {
        let prev_ok = idx > 0
            && (raw_toks[idx - 1].eq_ignore_ascii_case("WITH")
                || raw_toks[idx - 1].eq_ignore_ascii_case("RECURSIVE")
                || raw_toks[idx - 1] == ",");
        if !prev_ok {
            continue;
        }
        let cand = raw_toks[idx]
            .trim_matches(|c: char| matches!(c, '[' | ']' | '"' | '`'))
            .to_ascii_lowercase();
        if cand.is_empty()
            || matches!(
                cand.as_str(),
                "select" | "from" | "where" | "with" | "recursive" | "(" | ")" | "," | ";"
            )
        {
            continue;
        }
        // Skip optional CTE column list `(col1, col2)` before `AS (`
        let mut next_i = idx + 1;
        if raw_toks.get(next_i).map(String::as_str) == Some("(") {
            let mut depth = 1usize;
            next_i += 1;
            while next_i < raw_toks.len() && depth > 0 {
                if raw_toks[next_i] == "(" {
                    depth += 1;
                } else if raw_toks[next_i] == ")" {
                    depth -= 1;
                }
                next_i += 1;
            }
        }
        if raw_toks
            .get(next_i)
            .map(|t| t.eq_ignore_ascii_case("AS"))
            .unwrap_or(false)
        {
            let mut after_as = next_i + 1;
            if raw_toks
                .get(after_as)
                .map(|t| t.eq_ignore_ascii_case("NOT"))
                .unwrap_or(false)
            {
                after_as += 1;
            }
            if raw_toks
                .get(after_as)
                .map(|t| t.eq_ignore_ascii_case("MATERIALIZED"))
                .unwrap_or(false)
            {
                after_as += 1;
            }
            if raw_toks.get(after_as).map(String::as_str) == Some("(") {
                ctes.insert(cand);
            }
        }
    }

    for idx in 0..tokens.len() {
        let up = tokens[idx].to_ascii_uppercase();
        if matches!(up.as_str(), "FROM" | "JOIN") {
            if let Some(raw_next) = tokens.get(idx + 1) {
                let trimmed = raw_next.trim_matches(|c: char| matches!(c, ';'));
                let parts: Vec<String> = trimmed
                    .split('.')
                    .map(|p| {
                        p.trim_matches(|c: char| matches!(c, '[' | ']' | '"' | '`'))
                            .trim()
                            .to_string()
                    })
                    .filter(|p| !p.is_empty())
                    .collect();
                if let Some(tbl) = parts.last() {
                    let tlow = tbl.to_ascii_lowercase();
                    if tlow.is_empty()
                        || ctes.contains(&tlow)
                        || matches!(tlow.as_str(), "select" | "lateral" | "unnest" | "values" | "openjson")
                    {
                        continue;
                    }
                    let (db, sch) = match parts.len() {
                        0 | 1 => (String::new(), String::new()),
                        2 => (String::new(), parts[0].clone()),
                        n => (parts[n - 3].clone(), parts[n - 2].clone()),
                    };
                    let key = (db.to_ascii_lowercase(), sch.to_ascii_lowercase(), tlow);
                    if seen.insert(key) {
                        out.push((db, sch, tbl.clone()));
                    }
                }
            }
        }
    }
    out
}

/// Build the unified End-to-End Cross-Stack Lineage graph combining:
/// - Optional Tier 1 / Tier 2 SQL ER & View Lineage (`sql_nodes`, `sql_edges`)
/// - Semantic Model Schema (`schema`, including M / DirectLake partitions & DAX measures)
/// - Optional shared `expressions.tmdl` definitions
/// - Optional PBIP Power BI `.Report` visuals & pages
/// - Optional `focus_node` (matches by node ID, label, `schema.table`, or measure name)
pub fn build_e2e_lineage(
    schema: &ModelSchema,
    shared_expressions: &HashMap<String, String>,
    report: Option<&ParsedPbipReport>,
    sql_nodes: &[ExternalSqlNode],
    sql_edges: &[ExternalSqlEdge],
    sql_engine: Option<String>,
    sql_database: Option<String>,
    focus_node: Option<&str>,
) -> E2eLineageGraph {
    build_e2e_lineage_multi(
        std::slice::from_ref(schema),
        None,
        shared_expressions,
        report,
        sql_nodes,
        sql_edges,
        sql_engine,
        sql_database,
        focus_node,
    )
}

/// Multi-Model variant of `build_e2e_lineage` supporting an entire Power BI Workspace
/// (all Semantic Models in one unified cross-stack graph without table/measure ID collisions).
#[allow(clippy::too_many_arguments)]
pub fn build_e2e_lineage_multi(
    schemas: &[ModelSchema],
    workspace_label: Option<&str>,
    shared_expressions: &HashMap<String, String>,
    report: Option<&ParsedPbipReport>,
    sql_nodes: &[ExternalSqlNode],
    sql_edges: &[ExternalSqlEdge],
    sql_engine: Option<String>,
    sql_database: Option<String>,
    focus_node: Option<&str>,
) -> E2eLineageGraph {
    let reps: Vec<ParsedPbipReport> = report.cloned().into_iter().collect();
    build_e2e_lineage_full(
        schemas,
        workspace_label,
        shared_expressions,
        &reps,
        sql_nodes,
        sql_edges,
        &[],
        &[],
        sql_engine,
        sql_database,
        focus_node,
    )
}

/// Full v0.9.0 / v1.0.0 End-to-End Cross-Stack Lineage builder supporting:
/// - Upstream Source Systems → Notebooks / Pipelines / Stored Procs / Tasks (Tier 1 & Tier 2 + Local Repo)
/// - Multi-Workspace SQL Tables & Views
/// - Multi-Model / Multi-Workspace Semantic Models (Partitions, Tables, Columns, DAX Measures)
/// - Multi-Report Local PBIP / `.pbix` + Live Power BI / Fabric Service Reports
///   with flipped `DAX MEASURES → REPORT PAGES → REPORT VISUALS`, Mini Report Wireframes & Unused Audit.
#[allow(clippy::too_many_arguments)]
pub fn build_e2e_lineage_full(
    schemas: &[ModelSchema],
    workspace_label: Option<&str>,
    shared_expressions: &HashMap<String, String>,
    reports: &[ParsedPbipReport],
    sql_nodes: &[ExternalSqlNode],
    sql_edges: &[ExternalSqlEdge],
    upstream_nodes: &[ExternalUpstreamNode],
    upstream_edges: &[ExternalUpstreamEdge],
    sql_engine: Option<String>,
    sql_database: Option<String>,
    focus_node: Option<&str>,
) -> E2eLineageGraph {
    build_e2e_lineage_v2(
        schemas,
        workspace_label,
        shared_expressions,
        reports,
        sql_nodes,
        sql_edges,
        upstream_nodes,
        upstream_edges,
        &[],
        sql_engine,
        sql_database,
        focus_node,
    )
}

fn split_sql_dot_parts(s: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in s.chars() {
        match quote {
            Some(q) => {
                cur.push(ch);
                if ch == q {
                    quote = None;
                }
            }
            None => match ch {
                '[' => {
                    quote = Some(']');
                    cur.push(ch);
                }
                '"' | '`' => {
                    quote = Some(ch);
                    cur.push(ch);
                }
                '.' => {
                    let p = strip_sql_ident_quotes(&cur);
                    if !p.is_empty() {
                        parts.push(p);
                    }
                    cur.clear();
                }
                _ => cur.push(ch),
            },
        }
    }
    let p = strip_sql_ident_quotes(&cur);
    if !p.is_empty() {
        parts.push(p);
    }
    parts
}

/// Normalize `(db, schema, table)` SQL references, also splitting dotted qualified table paths
/// like `dbo.Orders`, `public.Orders`, or `dw.dbo.Orders` when `schema` is empty.
fn split_qualified_sql_ref(raw_db: &str, raw_schema: &str, raw_table: &str) -> (String, String, String) {
    let mut db = strip_sql_ident_quotes(raw_db.trim());
    let mut sch = strip_sql_ident_quotes(raw_schema.trim());
    let tbl_raw = raw_table.trim();
    if tbl_raw.is_empty() {
        return (db, sch, String::new());
    }
    if sch.is_empty()
        && tbl_raw.contains('.')
        && !tbl_raw.contains(':')
        && !tbl_raw.contains('/')
        && !tbl_raw.contains('\\')
    {
        let parts = split_sql_dot_parts(tbl_raw);
        let is_file_ext = parts.last().is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "parquet" | "csv" | "json" | "xlsx" | "xls" | "txt" | "tsv" | "avro" | "orc" | "xml" | "delta"
            )
        });
        if !is_file_ext {
            if parts.len() >= 3 && db.is_empty() {
                db = parts[parts.len() - 3].clone();
                sch = parts[parts.len() - 2].clone();
                return (db, sch, parts[parts.len() - 1].clone());
            } else if parts.len() >= 2 {
                sch = parts[parts.len() - 2].clone();
                return (db, sch, parts[parts.len() - 1].clone());
            }
        }
    }
    (db, sch, strip_sql_ident_quotes(tbl_raw))
}

fn parse_sql_node_id_coords(nid: &str) -> (String, String) {
    let Some(rest) = nid.strip_prefix("sql:") else {
        return (String::new(), String::new());
    };
    let (node_db, obj_part) = match rest.split_once("::").or_else(|| rest.split_once(':')) {
        Some((d, o)) => (d.trim().to_ascii_lowercase(), o),
        None => (String::new(), rest),
    };
    let node_sch = obj_part
        .rsplit_once('.')
        .map(|(s, _)| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    (node_db, node_sch)
}

fn sql_db_and_schema_compatible(
    nid: &str,
    db_low: &str,
    sch_low: &str,
    coords: &HashMap<String, (String, String)>,
) -> bool {
    if !nid.starts_with("sql:") {
        return false;
    }
    let (node_db, node_sch) = coords
        .get(nid)
        .cloned()
        .unwrap_or_else(|| parse_sql_node_id_coords(nid));
    if !db_low.is_empty() && !node_db.is_empty() && node_db != "inferred" && db_low != node_db {
        return false;
    }
    // H06: Every explicitly supplied schema (including `dbo` and `public`) requires an exact schema match.
    if !sch_low.is_empty() && sch_low != node_sch {
        return false;
    }
    true
}

// Power Query identifies an engine, unlike a bare SQL identifier in a
// notebook. Keep all candidates until the connector and scope are known.
struct PartitionTable<'a> {
    id: String,
    engine: &'a str,
    name: String,
}

fn partition_table_id(
    tables: &HashMap<String, Vec<PartitionTable<'_>>>,
    coords: &HashMap<String, (String, String)>,
    engine: &str,
    db: &str,
    schema: &str,
    name: &str,
) -> Option<String> {
    let key = normalize_ident(name);
    let candidates = tables.get(&key)?;
    let compatible = |t: &&PartitionTable<'_>| {
        let same_connector = engine == "sql"
            || t.engine.eq_ignore_ascii_case(engine)
            || matches!(
                (engine, t.engine),
                ("fabric", "sql_server") | ("sql_server", "fabric")
            );
        same_connector && sql_db_and_schema_compatible(&t.id, db, schema, coords)
    };
    let mut matches = candidates.iter().filter(compatible).filter(|t| t.name == name);
    if let Some(first) = matches.next() {
        return matches.next().is_none().then(|| first.id.clone());
    }
    if !schema.is_empty() || key.is_empty() {
        return None;
    }
    // Only use a normalized name if it identifies one unambiguous source.
    let mut similar = candidates.iter().filter(compatible);
    let first = similar.next()?;
    similar.next().is_none().then(|| first.id.clone())
}

/// v1.1.0 End-to-End Cross-Stack Lineage builder with Runtime Catalog Column-Level Lineage
/// (`external_column_edges`) merged cleanly with SQL View projections, Power Query M renames,
/// DAX measure column references, and Report Visual field bindings.
#[allow(clippy::too_many_arguments)]
pub fn build_e2e_lineage_v2(
    schemas: &[ModelSchema],
    workspace_label: Option<&str>,
    shared_expressions: &HashMap<String, String>,
    reports: &[ParsedPbipReport],
    sql_nodes: &[ExternalSqlNode],
    sql_edges: &[ExternalSqlEdge],
    upstream_nodes: &[ExternalUpstreamNode],
    upstream_edges: &[ExternalUpstreamEdge],
    external_column_edges: &[ExternalColumnLineageEdge],
    sql_engine: Option<String>,
    sql_database: Option<String>,
    focus_node: Option<&str>,
) -> E2eLineageGraph {
    let multi_model = schemas.len() > 1;
    let primary_model_name = if multi_model {
        let ws = workspace_label
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Power BI Workspace");
        format!("{} ({} models)", ws, schemas.len())
    } else {
        schemas
            .first()
            .map(|s| s.database_name.clone())
            .unwrap_or_default()
    };
    let mut nodes_by_id: HashMap<String, E2eLineageNode> = HashMap::new();
    let mut edges: Vec<E2eLineageEdge> = Vec::new();
    let mut seen_edges: HashSet<(String, String, String)> = HashSet::new();
    let mut col_edges: Vec<ColumnLineageEdge> = Vec::new();
    let mut seen_col_edges: HashSet<(String, String, String, String)> = HashSet::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut structured_node_cols: HashMap<String, Vec<String>> = HashMap::new();

    let mut add_col_edge = |from_node_id: String, from_column: String, to_node_id: String, to_column: String, transform: &str| {
        let fc = from_column.trim();
        let tc = to_column.trim();
        if from_node_id.is_empty()
            || to_node_id.is_empty()
            || from_node_id == to_node_id
            || fc.is_empty()
            || tc.is_empty()
        {
            return;
        }
        let key = (
            from_node_id.clone(),
            fc.to_ascii_lowercase(),
            to_node_id.clone(),
            tc.to_ascii_lowercase(),
        );
        if seen_col_edges.insert(key) {
            let confidence = match transform {
                "runtime" => "runtime",
                "Fabric Copy" | "dax" | "dax_measure" | "renamed" | "Values/Axis" | "Tooltip" | "Visual Filter"
                | "Page Filter" | "Report Filter" | "Conditional Formatting" => "exact",
                _ => "inferred",
            };
            col_edges.push(ColumnLineageEdge {
                from_node_id,
                from_column: fc.to_string(),
                to_node_id,
                to_column: tc.to_string(),
                transform: transform.to_string(),
                confidence: confidence.to_string(),
            });
        }
    };

    let mut add_edge = |from_id: String, to_id: String, edge_type: &str, label: String| {
        if from_id == to_id || from_id.is_empty() || to_id.is_empty() {
            return;
        }
        // SQL dependencies are collected before any name-based suggestions.
        if edge_type == "sql_inferred"
            && (seen_edges.contains(&(from_id.clone(), to_id.clone(), "sql_lineage".to_string()))
                || seen_edges.contains(&(to_id.clone(), from_id.clone(), "sql_lineage".to_string())))
        {
            return;
        }
        let key = (from_id.clone(), to_id.clone(), edge_type.to_string());
        if seen_edges.insert(key) {
            edges.push(E2eLineageEdge {
                from_id,
                to_id,
                edge_type: edge_type.to_string(),
                label,
            });
        }
    };

    // -------------------------------------------------------------------------
    // Stage 1 & 2: External SQL Tables & Views (Single or Multi-Workspace / Multi-DB!)
    // -------------------------------------------------------------------------
    let mut sql_node_coords: HashMap<String, (String, String)> = HashMap::new(); // sql_node_id -> (db_low, schema_low)
    let mut partition_tables: HashMap<String, Vec<PartitionTable<'_>>> = HashMap::new();
    let mut sql_lookup_db_schema_name: HashMap<String, String> = HashMap::new(); // db.schema.name -> node_id (upstream-first)
    let mut sql_lookup_db_schema_name_last: HashMap<String, String> = HashMap::new(); // db.schema.name -> node_id (downstream-last)
    let mut sql_lookup_db_name: HashMap<String, String> = HashMap::new(); // db.name -> node_id (upstream-first)
    let mut sql_lookup_db_name_last: HashMap<String, String> = HashMap::new(); // db.name -> node_id (downstream-last)
    let mut sql_lookup_db_norm: HashMap<String, String> = HashMap::new(); // db.norm -> node_id (upstream-first)
    let mut sql_lookup_db_norm_last: HashMap<String, String> = HashMap::new(); // db.norm -> node_id (downstream-last)
    let mut sql_lookup_full: HashMap<String, String> = HashMap::new(); // schema.name -> node_id (upstream-first)
    let mut sql_lookup_name: HashMap<String, String> = HashMap::new(); // bare name -> node_id (upstream-first)
    let mut sql_lookup_norm: HashMap<String, String> = HashMap::new(); // normalized alnum -> node_id (upstream-first)
    let mut sql_lookup_full_last: HashMap<String, String> = HashMap::new(); // schema.name -> node_id (downstream-last)
    let mut sql_lookup_name_last: HashMap<String, String> = HashMap::new(); // bare name -> node_id (downstream-last)
    let mut sql_lookup_norm_last: HashMap<String, String> = HashMap::new(); // normalized alnum -> node_id (downstream-last)

    for sn in sql_nodes {
        let nid = format!("sql:{}", sn.id);
        let stage = if sn.kind.eq_ignore_ascii_case("VIEW") {
            "sql_view"
        } else {
            "sql_table"
        };
        let subtitle = if !sn.database.is_empty() && !sn.schema.is_empty() {
            format!("{} · {}.{}", sn.engine.to_uppercase(), sn.database, sn.schema)
        } else if !sn.schema.is_empty() {
            format!("{} · {}.{}", sn.engine.to_uppercase(), sn.schema, sn.name)
        } else {
            format!("{} · {}", sn.engine.to_uppercase(), sn.database)
        };
        nodes_by_id.insert(
            nid.clone(),
            E2eLineageNode {
                id: nid.clone(),
                stage: stage.to_string(),
                label: sn.name.clone(),
                sql_database: sn.database.clone(),
                subtitle,
                engine: sn.engine.clone(),
                role: "model".to_string(),
                depth: 0,
                upstream_count: 0,
                downstream_count: 0,
                detail_code: sn.ddl.clone(),
                description: String::new(),
                metadata: sn.columns.clone(),
                ..Default::default()
            },
        );
        let (id_db, id_sch) = parse_sql_node_id_coords(&nid);
        let (norm_db, norm_sch, norm_name) = split_qualified_sql_ref(&sn.database, &sn.schema, &sn.name);
        let db_low = if !norm_db.is_empty() {
            norm_db.to_ascii_lowercase()
        } else {
            id_db
        };
        let sch_low = if !norm_sch.is_empty() {
            norm_sch.to_ascii_lowercase()
        } else {
            id_sch
        };
        let name_low = if !norm_name.is_empty() {
            norm_name.to_ascii_lowercase()
        } else {
            sn.name.to_ascii_lowercase()
        };
        sql_node_coords.insert(nid.clone(), (db_low.clone(), sch_low.clone()));
        if !db_low.is_empty() && !sch_low.is_empty() {
            let key = format!("{}.{}.{}", db_low, sch_low, name_low);
            sql_lookup_db_schema_name
                .entry(key.clone())
                .or_insert_with(|| nid.clone());
            sql_lookup_db_schema_name_last.insert(key, nid.clone());
        }
        if !db_low.is_empty() {
            let key = format!("{}.{}", db_low, name_low);
            sql_lookup_db_name
                .entry(key.clone())
                .or_insert_with(|| nid.clone());
            sql_lookup_db_name_last.insert(key, nid.clone());
        }
        if !sch_low.is_empty() {
            let fq = format!("{}.{}", sch_low, name_low);
            sql_lookup_full
                .entry(fq.clone())
                .or_insert_with(|| nid.clone());
            sql_lookup_full_last.insert(fq, nid.clone());
        }
        sql_lookup_name
            .entry(name_low.clone())
            .or_insert_with(|| nid.clone());
        let norm = normalize_ident(&norm_name);
        if !schemas.is_empty() || sn.engine.eq_ignore_ascii_case("athena") {
            partition_tables.entry(norm.clone()).or_default().push(PartitionTable {
                id: nid.clone(), engine: &sn.engine, name: name_low.clone(),
            });
        }
        sql_lookup_name_last.insert(name_low, nid.clone());
        if !norm.is_empty() {
            if !db_low.is_empty() {
                let db_norm_key = format!("{}.{}", db_low, norm);
                sql_lookup_db_norm
                    .entry(db_norm_key.clone())
                    .or_insert_with(|| nid.clone());
                sql_lookup_db_norm_last.insert(db_norm_key, nid.clone());
            }
            sql_lookup_norm.entry(norm.clone()).or_insert_with(|| nid.clone());
            sql_lookup_norm_last.insert(norm, nid.clone());
        }
    }

    for se in sql_edges {
        let fid = format!("sql:{}", se.from_id);
        let tid = format!("sql:{}", se.to_id);
        if nodes_by_id.contains_key(&fid) && nodes_by_id.contains_key(&tid) {
            let etype = if se.kind == "fk" {
                "sql_fk"
            } else {
                "sql_lineage"
            };
            add_edge(fid, tid, etype, se.label.clone());
        }
    }

    // A two-part reference belongs to the view's own connection. Duplicate
    // database labels get an explicit source prefix from the SQL collector.
    let mut ddl_sources: HashMap<(String, String), Vec<&ExternalSqlNode>> = HashMap::new();
    for sn in sql_nodes {
        ddl_sources.entry((sn.database.to_ascii_lowercase(), sn.name.to_ascii_lowercase()))
            .or_default().push(sn);
    }
    let mut ambiguous_refs = 0usize;
    for sn in sql_nodes {
        if !sn.kind.eq_ignore_ascii_case("VIEW") || sn.ddl.trim().is_empty() {
            continue;
        }
        let view_nid = format!("sql:{}", sn.id);
        for (ref_db, ref_sch, ref_tbl) in extract_qualified_sql_table_refs(&sn.ddl) {
            // Only needed when cross-database (3-part) or matching a node from another attached workspace
            let rdb_low = ref_db.to_ascii_lowercase();
            let rsch_low = ref_sch.to_ascii_lowercase();
            let rtbl_low = ref_tbl.to_ascii_lowercase();

            let local = ref_db.is_empty() || ref_db.eq_ignore_ascii_case(&sn.database);
            let db = if local { sn.database.to_ascii_lowercase() } else { rdb_low.clone() };
            let prefix = sn.id.split_once("::").map(|(p, _)| p);
            let mut candidates = ddl_sources.get(&(db, rtbl_low.clone()))
                .into_iter().flatten().filter(|source| {
                    (rsch_low.is_empty() || source.schema.eq_ignore_ascii_case(&rsch_low))
                        && (!local || prefix == source.id.split_once("::").map(|(p, _)| p))
                });
            let matched = candidates.next().map(|source| format!("sql:{}", source.id));
            if candidates.next().is_some() {
                ambiguous_refs += 1;
                continue;
            }
            if let Some(src_nid) = matched {
                if src_nid != view_nid {
                    let lbl = if !ref_db.is_empty() && !ref_db.eq_ignore_ascii_case(&sn.database) {
                        format!("cross-db ({})", ref_db)
                    } else {
                        "reads".to_string()
                    };
                    add_edge(src_nid, view_nid.clone(), "sql_lineage", lbl);
                }
            } else if !ref_db.is_empty() && !ref_db.eq_ignore_ascii_case(&sn.database) {
                // Synthesize an external cross-workspace SQL node (lowercased canonical ID to deduplicate casing)
                let ext_key = if rsch_low.is_empty() {
                    format!("{}:{}", rdb_low, rtbl_low)
                } else {
                    format!("{}:{}.{}", rdb_low, rsch_low, rtbl_low)
                };
                let ext_nid = format!("sql:{}", ext_key);
                let looks_view = rtbl_low.starts_with("vw_") || rtbl_low.starts_with("v_");
                nodes_by_id.entry(ext_nid.clone()).or_insert_with(|| E2eLineageNode {
                    id: ext_nid.clone(),
                    stage: if looks_view { "sql_view" } else { "sql_table" }.to_string(),
                    label: ref_tbl.clone(),
                    sql_database: ref_db.clone(),
                    sql_reference_only: true,
                    subtitle: format!(
                        "{} · {}{} (Cross-Workspace)",
                        sn.engine.to_uppercase(),
                        ref_db,
                        if ref_sch.is_empty() { String::new() } else { format!(".{}", ref_sch) }
                    ),
                    engine: sn.engine.clone(),
                    role: "model".to_string(),
                    depth: 0,
                    upstream_count: 0,
                    downstream_count: 0,
                    detail_code: format!(
                        "-- Referenced via 3-part SQL name from {}.{}:\n-- [{}].[{}].[{}]\n-- Attach '{}' as an Upstream SQL Source to expand its internals.",
                        sn.database, sn.name, ref_db, ref_sch, ref_tbl, ref_db
                    ),
                    description: String::new(),
                    metadata: vec![format!("External Database: {}", ref_db)],
                    ..Default::default()
                });
                sql_node_coords
                    .entry(ext_nid.clone())
                    .or_insert_with(|| (rdb_low.clone(), rsch_low.clone()));
                add_edge(ext_nid, view_nid.clone(), "sql_lineage", format!("cross-db ({})", ref_db));
            }
        }
    }

    drop(ddl_sources);
    if ambiguous_refs > 0 {
        warnings.push(format!(
            "Skipped {ambiguous_refs} ambiguous SQL view references. Use a unique database and schema to identify the source."
        ));
    }

    // Ordered Medallion Cross-Lakehouse Table Stitching (e.g. Bronze -> SilverLakehouse -> Gold):
    // When multiple SQL Lakehouses/Databases are attached in upstream -> downstream order,
    // stitch matching tables from an earlier attached Lakehouse into a later attached Lakehouse!
    let mut db_order_rank: HashMap<String, usize> = HashMap::new();
    for sn in sql_nodes {
        let dl = sn.database.trim().to_ascii_lowercase();
        if !dl.is_empty() && !db_order_rank.contains_key(&dl) {
            let next_rank = db_order_rank.len();
            db_order_rank.insert(dl, next_rank);
        }
    }
    if db_order_rank.len() >= 2 {
        // A second candidate invalidates this key. In particular, the catalog
        // iteration order must never choose between live.Orders and archive.Orders.
        type RankIndex = HashMap<(usize, String), Option<String>>;
        fn remember(index: &mut RankIndex, rank: usize, name: String, id: &str) {
            index.entry((rank, name))
                .and_modify(|current| {
                    if current.as_deref() != Some(id) {
                        *current = None;
                    }
                })
                .or_insert_with(|| Some(id.to_owned()));
        }
        let mut by_rank_schema_name = RankIndex::new();
        let mut by_rank_name = RankIndex::new();
        let mut by_rank_norm = RankIndex::new();
        let mut by_rank_stem = RankIndex::new();

        for sn in sql_nodes {
            let dl = sn.database.trim().to_ascii_lowercase();
            let Some(&rank) = db_order_rank.get(&dl) else { continue };
            let nid = format!("sql:{}", sn.id);
            let sch_low = sn.schema.to_ascii_lowercase();
            let name_low = sn.name.to_ascii_lowercase();
            if !sch_low.is_empty() {
                remember(&mut by_rank_schema_name, rank, format!("{sch_low}.{name_low}"), &nid);
            }
            remember(&mut by_rank_name, rank, name_low, &nid);
            let norm = normalize_ident(&sn.name);
            if !norm.is_empty() {
                remember(&mut by_rank_norm, rank, norm, &nid);
            }
            let stem = medallion_core_stem(&sn.name);
            if stem.len() >= 4 {
                remember(&mut by_rank_stem, rank, stem, &nid);
            }
        }

        for sn in sql_nodes {
            let dl = sn.database.trim().to_ascii_lowercase();
            let Some(&down_rank) = db_order_rank.get(&dl) else { continue };
            if down_rank == 0 {
                continue;
            }
            let down_nid = format!("sql:{}", sn.id);
            let sch_low = sn.schema.to_ascii_lowercase();
            let name_low = sn.name.to_ascii_lowercase();
            let norm = normalize_ident(&sn.name);
            let stem = medallion_core_stem(&sn.name);

            for up_rank in (0..down_rank).rev() {
                let matched = by_rank_schema_name.get(&(up_rank, format!("{sch_low}.{name_low}")))
                    .or_else(|| by_rank_name.get(&(up_rank, name_low.clone())))
                    .or_else(|| by_rank_norm.get(&(up_rank, norm.clone())))
                    .or_else(|| by_rank_stem.get(&(up_rank, stem.clone())));

                // Never fall through to a weaker key or more distant source once
                // we have seen a matching but ambiguous name.
                if let Some(candidate) = matched {
                    if let Some(up_nid) = candidate {
                        // A shared table name across AWS and another engine is
                        // not evidence of a copy. Explicit job links still apply.
                        if nodes_by_id.get(up_nid).is_some_and(|up| {
                            up.engine.eq_ignore_ascii_case("athena") != sn.engine.eq_ignore_ascii_case("athena")
                        }) {
                            continue;
                        }
                        add_edge(up_nid.clone(), down_nid.clone(), "sql_inferred", "inferred flow (name match)".to_string());
                    }
                    break;
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // Stage 3 & 4: Semantic Model Tables, Partitions & DAX Measures (Single or All Models in Workspace!)
    // -------------------------------------------------------------------------
    let mut global_pbi_table_lookup: HashMap<String, String> = HashMap::new();
    let mut global_measure_lookup: HashMap<String, String> = HashMap::new();
    let mut pbi_table_lookup_by_model: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut measure_lookup_by_model: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut attached_sql_matches = 0usize;

    for schema in schemas {
        let model_name = schema.database_name.as_str();
        let mut cols_by_table: HashMap<String, Vec<String>> = HashMap::new();
        let mut raw_cols_by_table: HashMap<String, Vec<String>> = HashMap::new();
        for c in &schema.columns {
            let desc = c.description.trim();
            let entry = if desc.is_empty() {
                format!("{} ({})", c.name, c.data_type)
            } else {
                format!("{} ({}) — {}", c.name, c.data_type, desc)
            };
            cols_by_table
                .entry(c.table_name.to_ascii_lowercase())
                .or_default()
                .push(entry);
            raw_cols_by_table
                .entry(c.table_name.to_ascii_lowercase())
                .or_default()
                .push(c.name.clone());
        }
        let mut parts_by_table: HashMap<String, Vec<&crate::models::ModelPartition>> = HashMap::new();
        for p in &schema.partitions {
            parts_by_table
                .entry(p.table_name.to_ascii_lowercase())
                .or_default()
                .push(p);
        }

        let mut pbi_table_lookup: HashMap<String, String> = HashMap::new();

        for t in &schema.tables {
            if t.is_private || t.name.starts_with("LocalDateTable_") || t.name.starts_with("DateTableTemplate_") {
                continue;
            }
            let tid = if multi_model {
                format!("pbi_table:{}:{}", model_name, t.name)
            } else {
                format!("pbi_table:{}", t.name)
            };
            let tlow = t.name.to_ascii_lowercase();
            if let Some(raw_cols) = raw_cols_by_table.get(&tlow) {
                structured_node_cols.insert(tid.clone(), raw_cols.clone());
            }
            pbi_table_lookup.insert(tlow.clone(), tid.clone());
            global_pbi_table_lookup
                .entry(tlow.clone())
                .or_insert_with(|| tid.clone());

            let parts = parts_by_table.get(&tlow).cloned().unwrap_or_default();
            let mode_label = parts
                .first()
                .map(|p| p.mode.clone())
                .unwrap_or_else(|| "Model Table".to_string());
            let combined_part_code = parts
                .iter()
                .filter(|p| !p.query_definition.trim().is_empty())
                .map(|p| format!("// Partition: {} ({})\n{}", p.name, p.mode, p.query_definition))
                .collect::<Vec<_>>()
                .join("\n\n");

            nodes_by_id.insert(
                tid.clone(),
                E2eLineageNode {
                    id: tid.clone(),
                    stage: "pbi_table".to_string(),
                    label: t.name.clone(),
                    subtitle: format!("{} · {}", model_name, mode_label),
                    engine: "power_bi".to_string(),
                    role: "model".to_string(),
                    depth: 0,
                    upstream_count: 0,
                    downstream_count: 0,
                    detail_code: combined_part_code,
                    description: t.description.trim().to_string(),
                    metadata: cols_by_table.get(&tlow).cloned().unwrap_or_default(),
                    ..Default::default()
                },
            );

            let mut matched_any_sql = false;
            for p in &parts {
                let srcs = extract_partition_sources(&p.query_definition, &p.mode, shared_expressions);
                for src in srcs {
                    let db_low = src.database.to_ascii_lowercase();
                    let tbl_low = src.table.to_ascii_lowercase();

                    if src.engine == "power_bi_model" || src.engine == "dataflow" {
                        let is_model = src.engine == "power_bi_model";
                        let prefix = if is_model { "pbi_model" } else { "dataflow" };
                        let synth_key = if db_low.is_empty() {
                            tbl_low.clone()
                        } else {
                            format!("{}:{}", db_low, tbl_low)
                        };
                        let uid = format!("{}:{}", prefix, synth_key);
                        let subtitle = if is_model {
                            match (!src.database.is_empty(), !src.schema.is_empty()) {
                                (true, true) => format!("POWER BI MODEL · {} ({})", src.database, src.schema),
                                (true, false) => format!("POWER BI MODEL · {}", src.database),
                                (false, true) => format!("POWER BI MODEL · {}", src.schema),
                                (false, false) => "POWER BI MODEL".to_string(),
                            }
                        } else {
                            let df_lbl = short_id_label(&src.database);
                            let ws_lbl = short_id_label(&src.host);
                            match (!df_lbl.is_empty(), !ws_lbl.is_empty()) {
                                (true, true) => format!("DATAFLOW · {} ({})", df_lbl, ws_lbl),
                                (true, false) => format!("DATAFLOW · {}", df_lbl),
                                (false, true) => format!("DATAFLOW · {}", ws_lbl),
                                (false, false) => "DATAFLOW".to_string(),
                            }
                        };
                        let mut meta = vec![format!("Mode: {}", src.mode)];
                        if is_model {
                            if !src.database.is_empty() {
                                meta.push(format!("Upstream Model: {}", src.database));
                            }
                            if !src.schema.is_empty() {
                                meta.push(format!("Workspace: {}", src.schema));
                            }
                        } else {
                            if !src.database.is_empty() {
                                meta.push(format!("Dataflow: {}", src.database));
                            }
                            if !src.host.is_empty() {
                                meta.push(format!("Workspace: {}", src.host));
                            }
                        }
                        let detail_code = if is_model {
                            format!(
                                "-- Upstream Chained Semantic Model\n-- Endpoint: {}\n-- Workspace: {}\n-- Model: {}\n-- Entity: {}",
                                src.host, src.schema, src.database, src.table
                            )
                        } else {
                            format!(
                                "-- Upstream Power BI / Fabric Dataflow\n-- Workspace: {}\n-- Dataflow: {}\n-- Entity: {}",
                                src.host, src.database, src.table
                            )
                        };
                        nodes_by_id.entry(uid.clone()).or_insert_with(|| E2eLineageNode {
                            id: uid.clone(),
                            stage: "upstream_model".to_string(),
                            label: src.table.clone(),
                            subtitle,
                            engine: src.engine.clone(),
                            role: "model".to_string(),
                            depth: 0,
                            upstream_count: 0,
                            downstream_count: 0,
                            detail_code,
                            description: String::new(),
                            metadata: meta,
                            ..Default::default()
                        });
                        add_edge(uid, tid.clone(), "partition_source", src.mode.clone());
                        matched_any_sql = true;
                        continue;
                    }

                    if src.engine == "excel" {
                        let wb_id = format!("excel_file:{}", db_low);
                        let wb_sub = if src.schema.is_empty() {
                            "EXCEL WORKBOOK".to_string()
                        } else {
                            format!("EXCEL WORKBOOK · {}", src.schema)
                        };
                        nodes_by_id.entry(wb_id.clone()).or_insert_with(|| E2eLineageNode {
                            id: wb_id.clone(),
                            stage: "sql_table".to_string(),
                            label: src.database.clone(),
                            subtitle: wb_sub,
                            engine: "excel".to_string(),
                            role: "model".to_string(),
                            depth: 0,
                            upstream_count: 0,
                            downstream_count: 0,
                            detail_code: format!(
                                "-- Excel Workbook Source\n-- Workbook: {}\n-- Location: {}\n-- Path/URL: {}",
                                src.database, src.schema, src.host
                            ),
                            description: String::new(),
                            metadata: vec![
                                format!("Workbook: {}", src.database),
                                format!("Location: {}", src.schema),
                            ],
                            ..Default::default()
                        });
                        if !src.table.is_empty() && !src.table.eq_ignore_ascii_case(&src.database) {
                            let sh_id = format!("excel_sheet:{}:{}", db_low, tbl_low);
                            let kind_badge = if src.mode.to_ascii_lowercase().contains("table") {
                                "EXCEL TABLE"
                            } else if src.mode.to_ascii_lowercase().contains("range") {
                                "EXCEL RANGE"
                            } else {
                                "EXCEL SHEET"
                            };
                            nodes_by_id.entry(sh_id.clone()).or_insert_with(|| E2eLineageNode {
                                id: sh_id.clone(),
                                stage: "upstream_model".to_string(),
                                label: src.table.clone(),
                                subtitle: format!("{} · {}", kind_badge, src.database),
                                engine: "excel".to_string(),
                                role: "model".to_string(),
                                depth: 0,
                                upstream_count: 0,
                                downstream_count: 0,
                                detail_code: format!(
                                    "-- {} in {}\n-- Location: {}\n-- Object: {}",
                                    kind_badge, src.database, src.schema, src.table
                                ),
                                description: String::new(),
                                metadata: vec![
                                    format!("Mode: {}", src.mode),
                                    format!("Workbook: {}", src.database),
                                ],
                                ..Default::default()
                            });
                            add_edge(wb_id, sh_id.clone(), "sql_lineage", "contains".to_string());
                            add_edge(sh_id, tid.clone(), "partition_source", src.mode.clone());
                        } else {
                            add_edge(wb_id, tid.clone(), "partition_source", src.mode.clone());
                        }
                        matched_any_sql = true;
                        continue;
                    }

                    if matches!(
                        src.engine.as_str(),
                        "csv" | "parquet" | "json" | "xml" | "file" | "folder" | "adls" | "sharepoint" | "odata" | "web_api" | "dataverse" | "salesforce" | "enter_data"
                    ) {
                        let ext_id = if src.engine == "enter_data" {
                            if multi_model {
                                format!("ext:enter_data:{}:{}", model_name.to_ascii_lowercase(), tlow)
                            } else {
                                format!("ext:enter_data:{}", tlow)
                            }
                        } else if db_low.is_empty() {
                            format!("ext:{}:{}", src.engine, tbl_low)
                        } else {
                            format!("ext:{}:{}:{}", src.engine, db_low, tbl_low)
                        };
                        let engine_badge = match src.engine.as_str() {
                            "csv" => "CSV FILE",
                            "parquet" => "PARQUET",
                            "json" => "JSON",
                            "xml" => "XML",
                            "folder" => "FOLDER",
                            "adls" => "AZURE STORAGE",
                            "sharepoint" => "SHAREPOINT",
                            "odata" => "ODATA",
                            "web_api" => "REST API",
                            "dataverse" => "DATAVERSE",
                            "salesforce" => "SALESFORCE",
                            "enter_data" => "ENTER DATA",
                            _ => "FILE",
                        };
                        let subtitle = if !src.database.is_empty() {
                            format!("{} · {}", engine_badge, short_id_label(&src.database))
                        } else {
                            engine_badge.to_string()
                        };
                        let label = if src.engine == "enter_data" {
                            format!("{} (Static)", t.name)
                        } else {
                            src.table.clone()
                        };
                        nodes_by_id.entry(ext_id.clone()).or_insert_with(|| E2eLineageNode {
                            id: ext_id.clone(),
                            stage: "sql_table".to_string(),
                            label,
                            subtitle,
                            engine: src.engine.clone(),
                            role: "model".to_string(),
                            depth: 0,
                            upstream_count: 0,
                            downstream_count: 0,
                            detail_code: if !src.host.is_empty() {
                                format!(
                                    "-- External {} Source\n-- Location: {}\n-- Object: {}",
                                    engine_badge, src.host, src.table
                                )
                            } else {
                                format!("-- Embedded Power BI static table (Enter Data) for '{}'", t.name)
                            },
                            description: String::new(),
                            metadata: vec![
                                format!("Mode: {}", src.mode),
                                format!("Connector: {}", engine_badge),
                            ],
                            ..Default::default()
                        });
                        add_edge(ext_id, tid.clone(), "partition_source", src.mode.clone());
                        matched_any_sql = true;
                        continue;
                    }

                    let (norm_db, norm_sch, norm_tbl) =
                        split_qualified_sql_ref(&src.database, &src.schema, &src.table);
                    let db_low = norm_db.to_ascii_lowercase();
                    let sch_low = norm_sch.to_ascii_lowercase();
                    let tbl_low = norm_tbl.to_ascii_lowercase();
                    let existing_sql_id = partition_table_id(
                        &partition_tables, &sql_node_coords, &src.engine, &db_low, &sch_low, &tbl_low,
                    );
                    let sql_node_id = if let Some(eid) = existing_sql_id {
                        attached_sql_matches += 1;
                        eid
                    } else {
                        // Create a synthetic upstream SQL source node (include database + lowercase for canonical uniqueness)
                        let synth_key = match (db_low.is_empty(), sch_low.is_empty()) {
                            (false, false) => format!("{}:{}.{}", db_low, sch_low, tbl_low),
                            (false, true) => format!("{}:{}", db_low, tbl_low),
                            (true, false) => format!("{}.{}", sch_low, tbl_low),
                            (true, true) => tbl_low.clone(),
                        };
                        let mut sid = format!("sql:{}", synth_key);
                        // Do not turn a missing source into a real table from
                        // another connection just because it has the same path.
                        if nodes_by_id.get(&sid).is_some_and(|n| !n.sql_reference_only || n.engine != src.engine) {
                            sid = format!("sql:ref:{}:{synth_key}", src.engine);
                        }
                        let synth_label = if norm_tbl.is_empty() { src.table.clone() } else { norm_tbl.clone() };
                        let looks_like_view = tbl_low.starts_with("vw_") || tbl_low.starts_with("v_");
                        nodes_by_id.entry(sid.clone()).or_insert_with(|| E2eLineageNode {
                            id: sid.clone(),
                            stage: if looks_like_view {
                                "sql_view".to_string()
                            } else {
                                "sql_table".to_string()
                            },
                            label: synth_label,
                            sql_database: norm_db.clone(),
                            sql_reference_only: true,
                            subtitle: format!(
                                "{}{}",
                                src.engine.to_uppercase(),
                                if !norm_db.is_empty() {
                                    format!(" · {}", norm_db)
                                } else if !norm_sch.is_empty() {
                                    format!(" · {}", norm_sch)
                                } else {
                                    String::new()
                                }
                            ),
                            engine: src.engine.clone(),
                            role: "model".to_string(),
                            depth: 0,
                            upstream_count: 0,
                            downstream_count: 0,
                            detail_code: if !src.host.is_empty() {
                                format!("-- Source Host: {}\n-- Database: {}\n-- Object: {}", src.host, norm_db, synth_key)
                            } else {
                                String::new()
                            },
                            description: String::new(),
                            metadata: vec![format!("Mode: {}", src.mode)],
                            ..Default::default()
                        });
                        sql_node_coords
                            .entry(sid.clone())
                            .or_insert_with(|| (db_low.clone(), sch_low.clone()));
                        sid
                    };
                    add_edge(sql_node_id, tid.clone(), "partition_source", src.mode.clone());
                    matched_any_sql = true;
                }
            }

            // Fallback name-stitching when a live SQL Warehouse/Lakehouse connection is attached
            // and the Power BI workspace is Pro/REST-only (where TMSCHEMA_PARTITIONS isn't exposed).
            if !matched_any_sql && !sql_nodes.is_empty() {
                if let Some(eid) = partition_table_id(&partition_tables, &sql_node_coords, "sql", "", "", &tlow) {
                    add_edge(eid, tid.clone(), "partition_source", "matched by name".to_string());
                    attached_sql_matches += 1;
                }
            }
        }

        // Stage 4 (per-model scoped): DAX Measures & Table → Measure / Measure → Measure Dependencies
        let mut measure_lookup: HashMap<String, String> = HashMap::new(); // lower(name) -> node_id
        for m in &schema.measures {
            let mid = if multi_model {
                format!("measure:{}:{}", model_name, m.name)
            } else {
                format!("measure:{}", m.name)
            };
            measure_lookup.insert(m.name.to_ascii_lowercase(), mid.clone());
            global_measure_lookup
                .entry(m.name.to_ascii_lowercase())
                .or_insert_with(|| mid.clone());
            let mut meta = Vec::new();
            if multi_model && !model_name.is_empty() {
                meta.push(format!("Model: {}", model_name));
            }
            if !m.table_name.is_empty() {
                meta.push(format!("Table: {}", m.table_name));
            }
            if !m.display_folder.is_empty() {
                meta.push(format!("Folder: {}", m.display_folder));
            }
            if !m.format_string.is_empty() {
                meta.push(format!("Format: {}", m.format_string));
            }
            let measure_subtitle = if multi_model {
                if m.table_name.is_empty() {
                    model_name.to_string()
                } else {
                    format!("{} · {}", model_name, m.table_name)
                }
            } else if m.table_name.is_empty() {
                "DAX Measure".to_string()
            } else {
                m.table_name.clone()
            };
            nodes_by_id.insert(
                mid.clone(),
                E2eLineageNode {
                    id: mid,
                    stage: "dax_measure".to_string(),
                    label: format!("[{}]", m.name),
                    subtitle: measure_subtitle,
                    engine: "power_bi".to_string(),
                    role: "model".to_string(),
                    depth: 0,
                    upstream_count: 0,
                    downstream_count: 0,
                    detail_code: m.expression.clone(),
                    description: m.description.trim().to_string(),
                    metadata: meta,
                    ..Default::default()
                },
            );
        }

        let mut all_col_keys: HashSet<(String, String)> = HashSet::new();
        for c in &schema.columns {
            all_col_keys.insert((c.table_name.to_ascii_lowercase(), c.name.to_ascii_lowercase()));
        }

        for m in &schema.measures {
            let mid = if multi_model {
                format!("measure:{}:{}", model_name, m.name)
            } else {
                format!("measure:{}", m.name)
            };
            let refs = extract_dax_references_detailed(&m.expression);
            for (tbl_opt, ref_name) in refs {
                let ref_low = ref_name.to_ascii_lowercase();
                // Check qualified table column reference BEFORE measure_lookup so `'Sales'[Amount]`
                // is never shadowed by a same-named measure `[Amount]`.
                if let Some(ref tbl) = tbl_opt {
                    let tlow = tbl.to_ascii_lowercase();
                    if all_col_keys.contains(&(tlow.clone(), ref_low.clone())) {
                        if let Some(pbi_tid) = pbi_table_lookup.get(&tlow) {
                            add_edge(pbi_tid.clone(), mid.clone(), "table_measure", ref_name.clone());
                            add_col_edge(
                                pbi_tid.clone(),
                                ref_name,
                                mid.clone(),
                                m.name.clone(),
                                "dax",
                            );
                            continue;
                        }
                    }
                }
                if let Some(target_mid) = measure_lookup.get(&ref_low) {
                    if target_mid != &mid {
                        add_edge(target_mid.clone(), mid.clone(), "measure_dep", "uses".to_string());
                        let target_mname = nodes_by_id
                            .get(target_mid)
                            .map(|n| n.label.trim_start_matches('[').trim_end_matches(']').to_string())
                            .unwrap_or_else(|| ref_name.clone());
                        add_col_edge(
                            target_mid.clone(),
                            target_mname,
                            mid.clone(),
                            m.name.clone(),
                            "dax_measure",
                        );
                        continue;
                    }
                }
                if let Some(tbl) = tbl_opt {
                    if let Some(pbi_tid) = pbi_table_lookup.get(&tbl.to_ascii_lowercase()) {
                        add_edge(pbi_tid.clone(), mid.clone(), "table_measure", ref_name.clone());
                        add_col_edge(
                            pbi_tid.clone(),
                            ref_name,
                            mid.clone(),
                            m.name.clone(),
                            "dax",
                        );
                    }
                }
            }
            // Also catch bare table-only DAX refs like `COUNTROWS('dim_person')`, `ALL(Dim_Date)`, `FILTER('Fact', ...)`
            for pbi_tid in extract_dax_bare_table_refs(&m.expression, &pbi_table_lookup) {
                add_edge(pbi_tid, mid.clone(), "table_measure", "table ref".to_string());
            }
        }

        let mkey = model_name.trim().to_ascii_lowercase();
        if !mkey.is_empty() {
            pbi_table_lookup_by_model.insert(mkey.clone(), pbi_table_lookup.clone());
            measure_lookup_by_model.insert(mkey.clone(), measure_lookup.clone());
            if let Some((_, bare)) = mkey.rsplit_once(" / ") {
                let b = bare.trim().to_string();
                if !b.is_empty() {
                    pbi_table_lookup_by_model.entry(b.clone()).or_insert_with(|| pbi_table_lookup.clone());
                    measure_lookup_by_model.entry(b).or_insert_with(|| measure_lookup.clone());
                }
            }
        }
    }

    if !sql_nodes.is_empty() && !schemas.iter().all(|s| s.tables.is_empty()) && attached_sql_matches == 0 && focus_node.map(str::trim).filter(|s| !s.is_empty()).is_none() {
        warnings.push(format!(
            "No Semantic Model tables in '{}' matched the attached SQL workspace(s) by partition query or table name.",
            primary_model_name
        ));
    }

    let pbi_table_lookup = global_pbi_table_lookup;
    let measure_lookup = global_measure_lookup;

    // -------------------------------------------------------------------------
    // Stage 0: Upstream Source Systems → Notebooks / Pipelines / Stored Procs / Tasks (v1.0.0)
    // -------------------------------------------------------------------------
    for un in upstream_nodes {
        let stage = if un.stage == "source_system" {
            "source_system"
        } else {
            "upstream_code"
        };
        nodes_by_id.entry(un.id.clone()).or_insert_with(|| E2eLineageNode {
            id: un.id.clone(),
            stage: stage.to_string(),
            label: un.label.clone(),
            subtitle: un.subtitle.clone(),
            engine: un.engine.clone(),
            role: "model".to_string(),
            depth: 0,
            upstream_count: 0,
            downstream_count: 0,
            detail_code: un.detail_code.clone(),
            description: un.description.clone(),
            metadata: un.metadata.clone(),
            ..Default::default()
        });
    }

    // Process `code_writes_table` edges FIRST (registering any newly synthesized Bronze/Silver tables
    // into `sql_lookup_*`), THEN `code_reads_table` and `source_to_code`/`code_calls_code`, so
    // `Bronze Notebook -> Bronze Table -> Silver Notebook -> Silver Table` ALWAYS connects regardless
    // of notebook ordering — even when a Bronze table was outside the SQL ER cap!
    let mut ordered_upstream_edges: Vec<&ExternalUpstreamEdge> = Vec::with_capacity(upstream_edges.len());
    for ue in upstream_edges {
        if ue.edge_type == "code_writes_table" {
            ordered_upstream_edges.push(ue);
        }
    }
    for ue in upstream_edges {
        if ue.edge_type != "code_writes_table" {
            ordered_upstream_edges.push(ue);
        }
    }

    let mut unresolved_calls = 0usize;
    for ue in ordered_upstream_edges {
        if matches!(ue.edge_type.as_str(), "code_writes_table" | "code_reads_table" | "code_maintains_table") {
            let (norm_db, norm_sch, norm_tbl) =
                split_qualified_sql_ref(&ue.target_db, &ue.target_schema, &ue.target_table);
            let db_low = norm_db.to_ascii_lowercase();
            let sch_low = norm_sch.to_ascii_lowercase();
            let tbl_low = norm_tbl.to_ascii_lowercase();
            let norm = normalize_ident(&norm_tbl);

            // When multiple Lakehouses are attached (e.g. Bronze -> Silver), notebook writes (`code_writes_table`)
            // without an explicit DB match prefer the downstream Lakehouse (Silver/Gold), while reads (`code_reads_table`)
            // prefer the upstream Lakehouse (Bronze) so `Bronze -> Notebook -> Silver` chains stay intact!
            let is_write = ue.edge_type == "code_writes_table";
            let db_schema_map = if is_write {
                &sql_lookup_db_schema_name_last
            } else {
                &sql_lookup_db_schema_name
            };
            let db_name_map = if is_write { &sql_lookup_db_name_last } else { &sql_lookup_db_name };
            let db_norm_map = if is_write { &sql_lookup_db_norm_last } else { &sql_lookup_db_norm };
            let full_map = if is_write { &sql_lookup_full_last } else { &sql_lookup_full };
            let name_map = if is_write { &sql_lookup_name_last } else { &sql_lookup_name };
            let norm_map = if is_write { &sql_lookup_norm_last } else { &sql_lookup_norm };

            let db_and_schema_compatible = |nid: &str| -> bool {
                sql_db_and_schema_compatible(nid, &db_low, &sch_low, &sql_node_coords)
            };
            // H06: Every explicitly supplied schema (including `dbo` and `public`) requires an exact schema match.
            let has_explicit_schema = !sch_low.is_empty();

            // Glue storage descriptors point at Athena tables, regardless of
            // where Athena appears in the list of attached SQL sources.
            let code_ref_id = if is_write { &ue.from_id } else { &ue.to_id };
            let glue_target = code_ref_id.starts_with("src:s3:glue:")
                || (code_ref_id.starts_with("code:aws_glue:") && (sch_low == db_low || sch_low.is_empty()));
            let matched_sql = if glue_target {
                partition_table_id(&partition_tables, &sql_node_coords, "athena", &db_low, &sch_low, &tbl_low)
            } else if !tbl_low.is_empty() {
                if has_explicit_schema {
                    (!db_low.is_empty())
                        .then(|| db_schema_map.get(&format!("{}.{}.{}", db_low, sch_low, tbl_low)).cloned())
                        .flatten()
                        .or_else(|| {
                            full_map
                                .get(&format!("{}.{}", sch_low, tbl_low))
                                .cloned()
                                .filter(|nid| db_and_schema_compatible(nid))
                        })
                        .or_else(|| {
                            // Also match synthetic sql:* nodes created from Semantic Model partitions,
                            // strictly enforcing explicit database and exact schema boundaries (deterministic tie-break by ID).
                            let mut cands: Vec<&String> = nodes_by_id
                                .values()
                                .filter(|n| {
                                    (n.stage == "sql_table" || n.stage == "sql_view")
                                        && db_and_schema_compatible(&n.id)
                                        && n.label
                                            .rsplit('.')
                                            .next()
                                            .unwrap_or(&n.label)
                                            .eq_ignore_ascii_case(&norm_tbl)
                                })
                                .map(|n| &n.id)
                                .collect();
                            cands.sort();
                            cands.into_iter().next().cloned()
                        })
                } else {
                    (!db_low.is_empty())
                        .then(|| db_name_map.get(&format!("{}.{}", db_low, tbl_low)).cloned())
                        .flatten()
                        .or_else(|| {
                            (!db_low.is_empty() && !norm.is_empty())
                                .then(|| db_norm_map.get(&format!("{}.{}", db_low, norm)).cloned())
                                .flatten()
                        })
                        .or_else(|| name_map.get(&tbl_low).cloned().filter(|nid| db_and_schema_compatible(nid)))
                        .or_else(|| {
                            (!norm.is_empty())
                                .then(|| norm_map.get(&norm).cloned())
                                .flatten()
                                .filter(|nid| db_and_schema_compatible(nid))
                        })
                        .or_else(|| {
                            // Also match synthetic sql:* nodes created from Semantic Model partitions or Bronze notebooks,
                            // while strictly respecting explicit database boundaries (deterministic tie-break by ID)!
                            let mut cands: Vec<&String> = nodes_by_id
                                .values()
                                .filter(|n| {
                                    let bare = n.label.rsplit('.').next().unwrap_or(&n.label);
                                    (n.stage == "sql_table" || n.stage == "sql_view")
                                        && db_and_schema_compatible(&n.id)
                                        && (bare.eq_ignore_ascii_case(&norm_tbl)
                                            || (!norm.is_empty() && normalize_ident(bare) == norm))
                                })
                                .map(|n| &n.id)
                                .collect();
                            cands.sort();
                            cands.into_iter().next().cloned()
                        })
                }
            } else {
                None
            };

            if let Some(sql_nid) = matched_sql {
                if is_write {
                    if nodes_by_id.contains_key(&ue.from_id) {
                        let lbl = if ue.label.is_empty() { "writes".to_string() } else { ue.label.clone() };
                        add_edge(ue.from_id.clone(), sql_nid, "code_writes_table", lbl);
                    }
                } else if nodes_by_id.contains_key(&ue.to_id) {
                    let lbl = if ue.label.is_empty() { "reads".to_string() } else { ue.label.clone() };
                    add_edge(sql_nid, ue.to_id.clone(), &ue.edge_type, lbl);
                }
            } else if !tbl_low.is_empty()
                && ((is_write && nodes_by_id.contains_key(&ue.from_id))
                    || (!is_write && nodes_by_id.contains_key(&ue.to_id)))
            {
                // Synthesize missing target/source SQL table node (e.g. a Bronze table outside SQL cap)
                // and index it in `sql_lookup_*` so Bronze Notebook -> Bronze Table -> Silver Notebook links seamlessly!
                let synth_key = match (db_low.is_empty(), sch_low.is_empty()) {
                    (false, false) => format!("{}:{}.{}", db_low, sch_low, tbl_low),
                    (false, true) => format!("{}:{}", db_low, tbl_low),
                    (true, false) => format!("{}.{}", sch_low, tbl_low),
                    (true, true) => tbl_low.clone(),
                };
                let mut sid = format!("sql:{}", synth_key);
                let eng = if glue_target {
                    if nodes_by_id.get(&sid).is_some_and(|n| !n.sql_reference_only || n.engine != "athena") {
                        sid = format!("sql:ref:athena:{synth_key}");
                    }
                    "athena".to_string()
                } else {
                    nodes_by_id.get(code_ref_id).map(|n| n.engine.clone()).unwrap_or_else(|| "sql".to_string())
                };
                nodes_by_id.entry(sid.clone()).or_insert_with(|| E2eLineageNode {
                    id: sid.clone(),
                    stage: "sql_table".to_string(),
                    label: norm_tbl.clone(),
                    sql_database: norm_db.clone(),
                    sql_reference_only: true,
                    subtitle: format!(
                        "{}{}{}",
                        eng.to_uppercase(),
                        if !norm_db.is_empty() {
                            format!(" · {}", norm_db)
                        } else {
                            String::new()
                        },
                        if !norm_sch.is_empty() {
                            if !norm_db.is_empty() {
                                format!(".{}", norm_sch)
                            } else {
                                format!(" · {}", norm_sch)
                            }
                        } else {
                            String::new()
                        }
                    ),
                    engine: eng,
                    role: "model".to_string(),
                    metadata: vec![if is_write {
                        "Materialized by upstream job/notebook".to_string()
                    } else {
                        "Referenced by upstream job/notebook".to_string()
                    }],
                    ..Default::default()
                });
                sql_node_coords
                    .entry(sid.clone())
                    .or_insert_with(|| (db_low.clone(), sch_low.clone()));
                // Index the synthesized table so subsequent read/write & column edges link to it!
                if !db_low.is_empty() && !sch_low.is_empty() {
                    let key = format!("{}.{}.{}", db_low, sch_low, tbl_low);
                    sql_lookup_db_schema_name
                        .entry(key.clone())
                        .or_insert_with(|| sid.clone());
                    sql_lookup_db_schema_name_last
                        .entry(key)
                        .or_insert_with(|| sid.clone());
                }
                if !db_low.is_empty() {
                    let key = format!("{}.{}", db_low, tbl_low);
                    sql_lookup_db_name
                        .entry(key.clone())
                        .or_insert_with(|| sid.clone());
                    sql_lookup_db_name_last
                        .entry(key)
                        .or_insert_with(|| sid.clone());
                    if !norm.is_empty() {
                        let nkey = format!("{}.{}", db_low, norm);
                        sql_lookup_db_norm
                            .entry(nkey.clone())
                            .or_insert_with(|| sid.clone());
                        sql_lookup_db_norm_last
                            .entry(nkey)
                            .or_insert_with(|| sid.clone());
                    }
                }
                if !sch_low.is_empty() {
                    let key = format!("{}.{}", sch_low, tbl_low);
                    sql_lookup_full
                        .entry(key.clone())
                        .or_insert_with(|| sid.clone());
                    sql_lookup_full_last
                        .entry(key)
                        .or_insert_with(|| sid.clone());
                }
                sql_lookup_name.entry(tbl_low.clone()).or_insert_with(|| sid.clone());
                sql_lookup_name_last.entry(tbl_low.clone()).or_insert_with(|| sid.clone());
                if !norm.is_empty() {
                    sql_lookup_norm.entry(norm.clone()).or_insert_with(|| sid.clone());
                    sql_lookup_norm_last.entry(norm.clone()).or_insert_with(|| sid.clone());
                }

                if is_write {
                    let lbl = if ue.label.is_empty() { "writes".to_string() } else { ue.label.clone() };
                    add_edge(ue.from_id.clone(), sid, "code_writes_table", lbl);
                } else {
                    let lbl = if ue.label.is_empty() { "reads".to_string() } else { ue.label.clone() };
                    add_edge(sid, ue.to_id.clone(), &ue.edge_type, lbl);
                }
            }
        } else if nodes_by_id.contains_key(&ue.from_id) && nodes_by_id.contains_key(&ue.to_id) {
            let lbl = if ue.label.is_empty() {
                if ue.edge_type == "source_to_code" { "ingests".to_string() } else { "calls".to_string() }
            } else {
                ue.label.clone()
            };
            add_edge(ue.from_id.clone(), ue.to_id.clone(), &ue.edge_type, lbl);
        } else if ue.edge_type == "code_calls_code" && ue.from_id.starts_with("code:fabric_") {
            unresolved_calls += 1;
        }
    }
    if unresolved_calls > 0 {
        let calls = if unresolved_calls == 1 { "call" } else { "calls" };
        warnings.push(format!("{unresolved_calls} Fabric {calls} could not be linked. Check the referenced workspaces, item names and permissions."));
    }

    // -------------------------------------------------------------------------
    // Stage 7 & 8 (v0.9.0 Flipped Order):
    //   DAX MEASURES → REPORT PAGES (Visible / Hidden / Tooltip / Drillthrough) → REPORT VISUALS (Exact Chart + Binding Role)
    // -------------------------------------------------------------------------
    let report_name = if reports.is_empty() {
        None
    } else if reports.len() == 1 {
        Some(reports[0].report_name.clone())
    } else {
        Some(format!("{} Reports", reports.len()))
    };

    let mut report_page_layouts: Vec<ReportPageLayout> = Vec::new();
    // Track which measures & columns are bound anywhere across all scanned reports, scoped by model key (H07)
    let mut report_used_measures: HashSet<(Option<String>, String)> = HashSet::new();
    let mut report_used_columns: HashSet<(Option<String>, String, String)> = HashSet::new();
    let mut reports_per_model: HashMap<String, usize> = HashMap::new();
    let mut unscoped_reports_count: usize = 0;
    // Track direct measure/table -> visual bindings for exact-chart BFS blast-radius!
    let mut direct_visual_targets: HashMap<String, Vec<String>> = HashMap::new();
    let mut direct_visual_sources: HashMap<String, Vec<String>> = HashMap::new();
    let mut visual_parent_page: HashMap<String, String> = HashMap::new();

    for (r_idx, rep) in reports.iter().enumerate() {
        let rep_prefix = report_prefix(r_idx, reports.len());

        // Strictly scope this report's measure & table lookups to its OWN Semantic Model so two models
        // that share a common measure name (like `[Revenue]` in both `Finance` and `Sales Analytics`)
        // NEVER cross-contaminate each other's report visuals!
        let matched_model_key: Option<String> = rep
            .model_name
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|k| measure_lookup_by_model.contains_key(k) || pbi_table_lookup_by_model.contains_key(k))
            .or_else(|| {
                rep.model_name
                    .as_deref()
                    .and_then(|s| s.rsplit_once(" / ").map(|(_, b)| b.trim().to_ascii_lowercase()))
                    .filter(|k| measure_lookup_by_model.contains_key(k) || pbi_table_lookup_by_model.contains_key(k))
            })
            .or_else(|| {
                if schemas.len() <= 1 {
                    return None;
                }
                // Local PBIP/PBIX without explicit dataset_id: infer best-matching model by overlap score
                let mut best_k: Option<String> = None;
                let mut best_score = 0usize;
                for schema in schemas {
                    let mk = schema.database_name.trim().to_ascii_lowercase();
                    let m_map = measure_lookup_by_model.get(&mk);
                    let t_map = pbi_table_lookup_by_model.get(&mk);
                    let mut score = 0usize;
                    for v in &rep.visuals {
                        for mb in &v.measures {
                            if m_map.map(|m| m.contains_key(&mb.property.to_ascii_lowercase())).unwrap_or(false) {
                                score += 3;
                            }
                            if t_map.map(|t| t.contains_key(&mb.entity.to_ascii_lowercase())).unwrap_or(false) {
                                score += 1;
                            }
                        }
                        for cb in &v.columns {
                            if t_map.map(|t| t.contains_key(&cb.entity.to_ascii_lowercase())).unwrap_or(false) {
                                score += 2;
                            }
                        }
                    }
                    if score > best_score {
                        best_score = score;
                        best_k = Some(mk);
                    }
                }
                best_k
            });
        let rep_measure_lookup: &HashMap<String, String> = matched_model_key
            .as_deref()
            .and_then(|k| measure_lookup_by_model.get(k))
            .unwrap_or(&measure_lookup);
        let rep_table_lookup: &HashMap<String, String> = matched_model_key
            .as_deref()
            .and_then(|k| pbi_table_lookup_by_model.get(k))
            .unwrap_or(&pbi_table_lookup);

        if let Some(ref mk) = matched_model_key {
            *reports_per_model.entry(mk.clone()).or_insert(0) += 1;
        } else {
            unscoped_reports_count += 1;
        }
        // Report-level filters count as used fields across all pages (scoped to matched model)
        for m in &rep.report_filter_measures {
            report_used_measures.insert((matched_model_key.clone(), m.property.to_ascii_lowercase()));
        }
        for c in &rep.report_filter_columns {
            report_used_columns.insert((matched_model_key.clone(), c.entity.to_ascii_lowercase(), c.property.to_ascii_lowercase()));
        }

        let mut page_dims: HashMap<String, (f64, f64, String)> = HashMap::new();
        let mut page_wireframe_visuals: HashMap<String, Vec<ReportVisualWireframeItem>> = HashMap::new();

        for page in &rep.pages {
            let page_nid = format!("page:{}{}", rep_prefix, page.page_id);
            page_dims.insert(
                page.page_id.clone(),
                (page.width, page.height, page.visibility.clone()),
            );

            let mut page_roles: Vec<String> = Vec::new();
            let mut page_detail_lines: Vec<String> = Vec::new();
            for m in &page.page_filter_measures {
                report_used_measures.insert((matched_model_key.clone(), m.property.to_ascii_lowercase()));
                if !page_roles.iter().any(|r| r == "Page Filter") {
                    page_roles.push("Page Filter".to_string());
                }
                page_detail_lines.push(format!("[Page Filter] Measure: '{}'[{}]", m.entity, m.property));
                if let Some(mid) = rep_measure_lookup.get(&m.property.to_ascii_lowercase()) {
                    add_edge(mid.clone(), page_nid.clone(), "page_uses", "Page Filter".to_string());
                    add_col_edge(mid.clone(), m.property.clone(), page_nid.clone(), m.property.clone(), "Page Filter");
                } else if let Some(tid) = rep_table_lookup.get(&m.entity.to_ascii_lowercase()) {
                    add_edge(tid.clone(), page_nid.clone(), "page_uses", "Page Filter".to_string());
                    add_col_edge(tid.clone(), m.property.clone(), page_nid.clone(), m.property.clone(), "Page Filter");
                }
            }
            for c in &page.page_filter_columns {
                report_used_columns.insert((matched_model_key.clone(), c.entity.to_ascii_lowercase(), c.property.to_ascii_lowercase()));
                if !page_roles.iter().any(|r| r == "Page Filter") {
                    page_roles.push("Page Filter".to_string());
                }
                page_detail_lines.push(format!("[Page Filter] Column: '{}'[{}]", c.entity, c.property));
                if let Some(tid) = rep_table_lookup.get(&c.entity.to_ascii_lowercase()) {
                    add_edge(tid.clone(), page_nid.clone(), "page_uses", "Page Filter".to_string());
                    add_col_edge(tid.clone(), c.property.clone(), page_nid.clone(), c.property.clone(), "Page Filter");
                }
            }
            for m in &rep.report_filter_measures {
                if !page_roles.iter().any(|r| r == "Report Filter") {
                    page_roles.push("Report Filter".to_string());
                }
                if let Some(mid) = rep_measure_lookup.get(&m.property.to_ascii_lowercase()) {
                    add_edge(mid.clone(), page_nid.clone(), "page_uses", "Report Filter".to_string());
                    add_col_edge(mid.clone(), m.property.clone(), page_nid.clone(), m.property.clone(), "Report Filter");
                }
            }
            for c in &rep.report_filter_columns {
                if !page_roles.iter().any(|r| r == "Report Filter") {
                    page_roles.push("Report Filter".to_string());
                }
                if let Some(tid) = rep_table_lookup.get(&c.entity.to_ascii_lowercase()) {
                    add_edge(tid.clone(), page_nid.clone(), "page_uses", "Report Filter".to_string());
                    add_col_edge(tid.clone(), c.property.clone(), page_nid.clone(), c.property.clone(), "Report Filter");
                }
            }

            let vis_is_hidden = page.visibility != "Visible";
            nodes_by_id.insert(
                page_nid.clone(),
                E2eLineageNode {
                    id: page_nid,
                    sql_origin: None,
                    sql_database: String::new(),
                    sql_reference_only: false,
                    stage: "report_page".to_string(),
                    label: page.display_name.clone(),
                    subtitle: format!("{} · {}", page.visibility, rep.report_name),
                    engine: "pbip_report".to_string(),
                    role: "model".to_string(),
                    depth: 0,
                    upstream_count: 0,
                    downstream_count: 0,
                    detail_code: page_detail_lines.join("\n"),
                    description: String::new(),
                    metadata: vec![
                        format!("Report: {}", rep.report_name),
                        format!("Visibility: {}", page.visibility),
                        format!("Canvas: {}×{}", page.width.round() as i64, page.height.round() as i64),
                        format!("Page ID: {}", page.page_id),
                    ],
                    page_visibility: Some(page.visibility.clone()),
                    is_hidden: Some(vis_is_hidden),
                    binding_roles: page_roles,
                    visual_rect: None,
                },
            );
        }

        for vis in &rep.visuals {
            let vis_nid = format!("visual:{}{}:{}", rep_prefix, vis.page_id, vis.visual_id);
            let page_nid = format!("page:{}{}", rep_prefix, vis.page_id);
            let (pw, ph, _pvis) = page_dims
                .get(&vis.page_id)
                .cloned()
                .unwrap_or((1280.0, 720.0, "Visible".to_string()));

            let display_title = vis.display_title();

            let mut binding_lines = Vec::new();
            let mut binding_roles: Vec<String> = Vec::new();
            let mut wf_measures: Vec<(String, String)> = Vec::new();
            let mut wf_columns: Vec<(String, String)> = Vec::new();

            for mb in &vis.measures {
                report_used_measures.insert((matched_model_key.clone(), mb.property.to_ascii_lowercase()));
                if !binding_roles.contains(&mb.role) {
                    binding_roles.push(mb.role.clone());
                }
                wf_measures.push((mb.property.clone(), mb.role.clone()));
                binding_lines.push(format!("[{}] Measure: '{}'[{}]", mb.role, mb.entity, mb.property));
            }
            for cb in &vis.columns {
                report_used_columns.insert((matched_model_key.clone(), cb.entity.to_ascii_lowercase(), cb.property.to_ascii_lowercase()));
                if !binding_roles.contains(&cb.role) {
                    binding_roles.push(cb.role.clone());
                }
                wf_columns.push((format!("{}.{}", cb.entity, cb.property), cb.role.clone()));
                binding_lines.push(format!("[{}] Column:  '{}'[{}]", cb.role, cb.entity, cb.property));
            }

            let hidden_tag = if vis.is_hidden { " · Hidden" } else { "" };
            let mut meta = vec![
                format!("Visual Type: {}", pretty_visual_type(&vis.visual_type)),
                format!("Page: {}", vis.page_name),
                format!("Report: {}", rep.report_name),
                format!("Visibility: {}", if vis.is_hidden { "Hidden Visual" } else { "Visible" }),
                format!("Position: ({:.0}, {:.0}) {:.0}×{:.0}", vis.x, vis.y, vis.width, vis.height),
                format!("Measures: {}", vis.measures.len()),
                format!("Columns: {}", vis.columns.len()),
            ];
            if !binding_roles.is_empty() {
                meta.push(format!("Roles: {}", binding_roles.join(", ")));
            }

            nodes_by_id.insert(
                vis_nid.clone(),
                E2eLineageNode {
                    id: vis_nid.clone(),
                    sql_origin: None,
                    sql_database: String::new(),
                    sql_reference_only: false,
                    stage: "report_visual".to_string(),
                    label: display_title.clone(),
                    subtitle: format!(
                        "{} · {}{}",
                        pretty_visual_type(&vis.visual_type),
                        vis.page_name,
                        hidden_tag
                    ),
                    engine: "pbip_report".to_string(),
                    role: "model".to_string(),
                    depth: 0,
                    upstream_count: 0,
                    downstream_count: 0,
                    detail_code: binding_lines.join("\n"),
                    description: String::new(),
                    metadata: meta,
                    page_visibility: None,
                    is_hidden: Some(vis.is_hidden),
                    binding_roles: binding_roles.clone(),
                    visual_rect: Some(ReportVisualRect {
                        x: vis.x,
                        y: vis.y,
                        width: vis.width,
                        height: vis.height,
                        page_width: pw,
                        page_height: ph,
                        page_id: format!("{}{}", rep_prefix, vis.page_id),
                        visual_type: vis.visual_type.clone(),
                        is_hidden: vis.is_hidden,
                        title: display_title.clone(),
                    }),
                },
            );

            page_wireframe_visuals
                .entry(vis.page_id.clone())
                .or_default()
                .push(ReportVisualWireframeItem {
                    node_id: vis_nid.clone(),
                    visual_id: vis.visual_id.clone(),
                    title: display_title,
                    visual_type: vis.visual_type.clone(),
                    x: vis.x,
                    y: vis.y,
                    width: vis.width,
                    height: vis.height,
                    is_hidden: vis.is_hidden,
                    measure_bindings: wf_measures,
                    column_bindings: wf_columns,
                });

            // Connect DAX Measures / Model Tables → Report Page → Report Visual (clean left-to-right!)
            // AND record exact `visual_binding` edges for precise chart-level blast radius!
            let has_page = nodes_by_id.contains_key(&page_nid);
            if has_page {
                visual_parent_page.insert(vis_nid.clone(), page_nid.clone());
                let role_lbl = if binding_roles.is_empty() {
                    "contains".to_string()
                } else {
                    binding_roles.join(", ")
                };
                add_edge(page_nid.clone(), vis_nid.clone(), "page_contains", role_lbl);
            }

            for mb in &vis.measures {
                let src_nid = rep_measure_lookup
                    .get(&mb.property.to_ascii_lowercase())
                    .cloned()
                    .or_else(|| rep_table_lookup.get(&mb.entity.to_ascii_lowercase()).cloned());
                if let Some(sid) = src_nid {
                    direct_visual_targets.entry(sid.clone()).or_default().push(vis_nid.clone());
                    direct_visual_sources.entry(vis_nid.clone()).or_default().push(sid.clone());
                    add_edge(sid.clone(), vis_nid.clone(), "visual_binding", mb.role.clone());
                    add_col_edge(
                        sid.clone(),
                        mb.property.clone(),
                        vis_nid.clone(),
                        mb.property.clone(),
                        &mb.role,
                    );
                    if has_page {
                        add_edge(sid, page_nid.clone(), "page_uses", mb.role.clone());
                    }
                }
            }
            for cb in &vis.columns {
                if let Some(tid) = rep_table_lookup.get(&cb.entity.to_ascii_lowercase()) {
                    direct_visual_targets.entry(tid.clone()).or_default().push(vis_nid.clone());
                    direct_visual_sources.entry(vis_nid.clone()).or_default().push(tid.clone());
                    add_edge(tid.clone(), vis_nid.clone(), "visual_binding", cb.role.clone());
                    add_col_edge(
                        tid.clone(),
                        cb.property.clone(),
                        vis_nid.clone(),
                        cb.property.clone(),
                        &cb.role,
                    );
                    if has_page {
                        add_edge(tid.clone(), page_nid.clone(), "page_uses", cb.role.clone());
                    }
                }
            }
        }

        for page in &rep.pages {
            let page_nid = format!("page:{}{}", rep_prefix, page.page_id);
            report_page_layouts.push(ReportPageLayout {
                node_id: page_nid,
                report_name: rep.report_name.clone(),
                page_id: format!("{}{}", rep_prefix, page.page_id),
                page_name: page.display_name.clone(),
                visibility: page.visibility.clone(),
                width: page.width,
                height: page.height,
                page_filter_measures: page
                    .page_filter_measures
                    .iter()
                    .map(|m| m.property.clone())
                    .collect(),
                page_filter_columns: page
                    .page_filter_columns
                    .iter()
                    .map(|c| format!("{}.{}", c.entity, c.property))
                    .collect(),
                visuals: page_wireframe_visuals.remove(&page.page_id).unwrap_or_default(),
            });
        }
    }

    // -------------------------------------------------------------------------
    // Column-Level End-to-End Lineage (v1.1.0):
    //   1) External Runtime Catalog column edges (Databricks / Snowflake / OpenLineage)
    //   2) SQL Table -> SQL View column projections (from View DDL + alias/SELECT * resolution)
    //   3) SQL Table/View -> Semantic Model Table columns (honoring M Table.RenameColumns)
    //   (Model Column -> DAX Measure -> Report Visual edges were already recorded above!)
    // -------------------------------------------------------------------------
    {
        // Augment SQL lookups with inferred SQL nodes created from M partitions, dbt manifests, or OpenLineage
        let mut all_sql_db_schema_name: HashMap<String, String> = sql_lookup_db_schema_name.clone();
        let mut all_sql_db_schema_name_last: HashMap<String, String> = sql_lookup_db_schema_name_last.clone();
        let mut all_sql_db_name: HashMap<String, String> = sql_lookup_db_name.clone();
        let mut all_sql_db_name_last: HashMap<String, String> = sql_lookup_db_name_last.clone();
        let mut all_sql_db_norm: HashMap<String, String> = sql_lookup_db_norm.clone();
        let mut all_sql_db_norm_last: HashMap<String, String> = sql_lookup_db_norm_last.clone();
        let mut all_sql_full: HashMap<String, String> = sql_lookup_full.clone();
        let mut all_sql_name: HashMap<String, String> = sql_lookup_name.clone();
        let mut all_sql_norm: HashMap<String, String> = sql_lookup_norm.clone();
        let mut all_sql_full_last: HashMap<String, String> = sql_lookup_full_last.clone();
        let mut all_sql_name_last: HashMap<String, String> = sql_lookup_name_last.clone();
        let mut all_sql_norm_last: HashMap<String, String> = sql_lookup_norm_last.clone();

        let mut extra_sql_nids: Vec<&String> = nodes_by_id
            .iter()
            .filter(|(nid, node)| {
                nid.starts_with("sql:") && matches!(node.stage.as_str(), "sql_table" | "sql_view")
            })
            .map(|(nid, _)| nid)
            .collect();
        extra_sql_nids.sort();
        for nid in extra_sql_nids {
            let Some(node) = nodes_by_id.get(nid) else { continue };
            let lbl_low = node.label.trim().to_ascii_lowercase();
            if lbl_low.is_empty() {
                continue;
            }
            let (node_db, node_sch) = sql_node_coords
                .get(nid)
                .cloned()
                .unwrap_or_else(|| parse_sql_node_id_coords(nid));
            let (lbl_sch, bare) = match lbl_low.rsplit_once('.') {
                Some((s, t)) => (s.trim().to_string(), t.trim().to_string()),
                None => (String::new(), lbl_low.clone()),
            };
            let eff_sch = if !node_sch.is_empty() { node_sch } else { lbl_sch };
            let norm = normalize_ident(&bare);
            if !node_db.is_empty() && !eff_sch.is_empty() {
                let k = format!("{}.{}.{}", node_db, eff_sch, bare);
                all_sql_db_schema_name.entry(k.clone()).or_insert_with(|| nid.clone());
                all_sql_db_schema_name_last.entry(k).or_insert_with(|| nid.clone());
            }
            if !node_db.is_empty() {
                let k = format!("{}.{}", node_db, bare);
                all_sql_db_name.entry(k.clone()).or_insert_with(|| nid.clone());
                all_sql_db_name_last.entry(k).or_insert_with(|| nid.clone());
                if !norm.is_empty() {
                    let nk = format!("{}.{}", node_db, norm);
                    all_sql_db_norm.entry(nk.clone()).or_insert_with(|| nid.clone());
                    all_sql_db_norm_last.entry(nk).or_insert_with(|| nid.clone());
                }
            }
            if !eff_sch.is_empty() {
                let fq = format!("{}.{}", eff_sch, bare);
                all_sql_full.entry(fq.clone()).or_insert_with(|| nid.clone());
                all_sql_full_last.entry(fq).or_insert_with(|| nid.clone());
            }
            all_sql_name.entry(bare.clone()).or_insert_with(|| nid.clone());
            all_sql_name_last.entry(bare).or_insert_with(|| nid.clone());
            if !norm.is_empty() {
                all_sql_norm.entry(norm.clone()).or_insert_with(|| nid.clone());
                all_sql_norm_last.entry(norm).or_insert_with(|| nid.clone());
            }
        }

        let resolve_sql_node_for_col = |db: &str, sch: &str, tbl: &str, is_target: bool| -> Option<String> {
            let (norm_db, norm_sch, norm_tbl) = split_qualified_sql_ref(db, sch, tbl);
            let db_low = norm_db.to_ascii_lowercase();
            let sch_low = norm_sch.to_ascii_lowercase();
            let tbl_low = norm_tbl.to_ascii_lowercase();
            if tbl_low.is_empty() {
                return None;
            }
            let norm = normalize_ident(&norm_tbl);
            let db_schema_map = if is_target {
                &all_sql_db_schema_name_last
            } else {
                &all_sql_db_schema_name
            };
            let db_name_map = if is_target { &all_sql_db_name_last } else { &all_sql_db_name };
            let db_norm_map = if is_target { &all_sql_db_norm_last } else { &all_sql_db_norm };
            let full_map = if is_target { &all_sql_full_last } else { &all_sql_full };
            let name_map = if is_target { &all_sql_name_last } else { &all_sql_name };
            let norm_map = if is_target { &all_sql_norm_last } else { &all_sql_norm };

            let compat = |nid: &str| sql_db_and_schema_compatible(nid, &db_low, &sch_low, &sql_node_coords);

            let has_explicit_schema = !sch_low.is_empty();
            if has_explicit_schema {
                (!db_low.is_empty())
                    .then(|| db_schema_map.get(&format!("{}.{}.{}", db_low, sch_low, tbl_low)).cloned())
                    .flatten()
                    .or_else(|| {
                        full_map
                            .get(&format!("{}.{}", sch_low, tbl_low))
                            .cloned()
                            .filter(|nid| compat(nid))
                    })
            } else {
                (!db_low.is_empty())
                    .then(|| db_name_map.get(&format!("{}.{}", db_low, tbl_low)).cloned())
                    .flatten()
                    .or_else(|| {
                        (!db_low.is_empty() && !norm.is_empty())
                            .then(|| db_norm_map.get(&format!("{}.{}", db_low, norm)).cloned())
                            .flatten()
                    })
                    .or_else(|| name_map.get(&tbl_low).cloned().filter(|nid| compat(nid)))
                    .or_else(|| {
                        (!norm.is_empty())
                            .then(|| norm_map.get(&norm).cloned().filter(|nid| compat(nid)))
                            .flatten()
                    })
            }
        };

        // 1) External Runtime Catalog column lineage edges
        for ec in external_column_edges {
            // External Copy Job sources are explicit graph nodes, not SQL aliases.
            let source = if ec.source_table.starts_with("src:fabric_copy:") {
                nodes_by_id.get(&ec.source_table).map(|n| n.id.clone())
            } else {
                resolve_sql_node_for_col(&ec.source_db, &ec.source_schema, &ec.source_table, false)
            };
            if let (Some(fnid), Some(tnid)) = (
                source,
                resolve_sql_node_for_col(&ec.target_db, &ec.target_schema, &ec.target_table, true),
            ) {
                let tf = if ec.transform.trim().is_empty() { "runtime" } else { ec.transform.trim() };
                add_col_edge(fnid, ec.source_column.clone(), tnid, ec.target_column.clone(), tf);
            }
        }

        // Helper: use structured schema column names first (preserving parens like `Revenue (AUD)`),
        // falling back to right-anchored metadata extraction for external/SQL nodes (H09).
        let mut node_col_names: HashMap<String, Vec<String>> = HashMap::new();
        for (nid, node) in &nodes_by_id {
            if matches!(node.stage.as_str(), "sql_table" | "sql_view" | "pbi_table") {
                if let Some(raw_cols) = structured_node_cols.get(nid) {
                    if !raw_cols.is_empty() {
                        node_col_names.insert(nid.clone(), raw_cols.clone());
                        continue;
                    }
                }
                let cols = extract_column_names_from_metadata(&node.metadata);
                if !cols.is_empty() {
                    node_col_names.insert(nid.clone(), cols);
                }
            }
        }

        // 2) SQL Table/View -> SQL View & Cross-Lakehouse SQL column edges
        let mut sql_upstream_by_target: HashMap<String, Vec<String>> = HashMap::new();
        for e in &edges {
            if e.edge_type == "sql_lineage" {
                sql_upstream_by_target
                    .entry(e.to_id.clone())
                    .or_default()
                    .push(e.from_id.clone());
            }
        }
        for (target_nid, up_nids) in &sql_upstream_by_target {
            let Some(target_node) = nodes_by_id.get(target_nid) else { continue };
            let target_cols = node_col_names.get(target_nid).cloned().unwrap_or_default();
            let mut matched_view_ddl = false;
            if target_node.stage == "sql_view" && !target_node.detail_code.trim().is_empty() {
                let mut up_infos: Vec<(&str, &str, Vec<String>)> = Vec::new();
                for unid in up_nids {
                    if let Some(unode) = nodes_by_id.get(unid) {
                        let ucols = node_col_names.get(unid).cloned().unwrap_or_default();
                        up_infos.push((unid.as_str(), unode.label.as_str(), ucols));
                    }
                }
                let projected = extract_sql_view_column_lineage(
                    &target_node.detail_code,
                    &up_infos,
                    &target_cols,
                );
                for (src_nid, src_col, dst_col, tf) in projected {
                    matched_view_ddl = true;
                    add_col_edge(src_nid, src_col, target_nid.clone(), dst_col, &tf);
                }
            }
            // Fallback for SELECT * / lakehouse-to-lakehouse table flow: match exact or normalized column names
            if !matched_view_ddl && !target_cols.is_empty() {
                for unid in up_nids {
                    if let Some(ucols) = node_col_names.get(unid) {
                        let u_by_low: HashMap<String, &String> = ucols
                            .iter()
                            .map(|c| (c.to_ascii_lowercase(), c))
                            .collect();
                        for tc in &target_cols {
                            if let Some(uc) = u_by_low.get(&tc.to_ascii_lowercase()) {
                                add_col_edge(
                                    unid.clone(),
                                    (*uc).clone(),
                                    target_nid.clone(),
                                    tc.clone(),
                                    "direct",
                                );
                            }
                        }
                    }
                }
            }
        }

        // 3) SQL Table/View -> Semantic Model Table column edges (honoring Power Query M Table.RenameColumns)
        let partition_edges: Vec<(String, String)> = edges
            .iter()
            .filter(|e| e.edge_type == "partition_source")
            .map(|e| (e.from_id.clone(), e.to_id.clone()))
            .collect();
        for (sql_nid, pbi_nid) in partition_edges {
            let Some(pbi_node) = nodes_by_id.get(&pbi_nid) else { continue };
            let pbi_cols = node_col_names.get(&pbi_nid).cloned().unwrap_or_default();
            if pbi_cols.is_empty() {
                continue;
            }
            let renames = extract_m_column_renames(&pbi_node.detail_code); // new_low -> old_name
            let sql_cols = node_col_names.get(&sql_nid).cloned().unwrap_or_default();
            let sql_by_low: HashMap<String, String> = sql_cols
                .iter()
                .map(|c| (c.to_ascii_lowercase(), c.clone()))
                .collect();
            let sql_by_norm: HashMap<String, String> = sql_cols
                .iter()
                .map(|c| (normalize_ident(c), c.clone()))
                .collect();

            for pc in &pbi_cols {
                let pclow = pc.to_ascii_lowercase();
                if let Some(old_name) = renames.get(&pclow) {
                    let src_col = sql_by_low
                        .get(&old_name.to_ascii_lowercase())
                        .cloned()
                        .unwrap_or_else(|| old_name.clone());
                    add_col_edge(sql_nid.clone(), src_col, pbi_nid.clone(), pc.clone(), "renamed");
                } else if let Some(sc) = sql_by_low.get(&pclow) {
                    add_col_edge(sql_nid.clone(), sc.clone(), pbi_nid.clone(), pc.clone(), "direct");
                } else {
                    let pnorm = normalize_ident(pc);
                    if !pnorm.is_empty() {
                        if let Some(sc) = sql_by_norm.get(&pnorm) {
                            add_col_edge(sql_nid.clone(), sc.clone(), pbi_nid.clone(), pc.clone(), "direct");
                        }
                    }
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // Unused Measures & Orphan Columns Audit (v0.9.0 — Measure Killer style)
    // -------------------------------------------------------------------------
    let unused_audit = compute_unused_model_audit(
        schemas,
        reports.len(),
        &reports_per_model,
        unscoped_reports_count,
        &report_used_measures,
        &report_used_columns,
    );

    let inferred = edges.iter().filter(|e| e.edge_type == "sql_inferred").count();
    if inferred > 0 {
        warnings.push(format!(
            "{inferred} inferred cross-database links use table names and source order. Impact counts exclude them. Check the SQL or runtime metadata to confirm."
        ));
    }

    // Compute upstream/downstream adjacency for counts and exact-chart focus blast-radius
    let mut adj_out: HashMap<String, Vec<String>> = HashMap::new();
    let mut adj_in: HashMap<String, Vec<String>> = HashMap::new();
    for e in &edges {
        if matches!(e.edge_type.as_str(), "sql_fk" | "sql_inferred" | "code_maintains_table") {
            continue;
        }
        adj_out.entry(e.from_id.clone()).or_default().push(e.to_id.clone());
        adj_in.entry(e.to_id.clone()).or_default().push(e.from_id.clone());
    }
    for (nid, node) in nodes_by_id.iter_mut() {
        node.upstream_count = adj_in.get(nid).map_or(0, |v| v.len());
        node.downstream_count = adj_out.get(nid).map_or(0, |v| v.len());
        if nid.starts_with("code:fabric_") && node.upstream_count == 0 && node.downstream_count == 0
            && node.description != crate::upstream_parser::fabric::UNAVAILABLE_DESCRIPTION
        {
            node.metadata.push("No static data-flow links detected. Runtime parameters may determine the inputs or outputs.".into());
        }
    }

    let total_nodes = nodes_by_id.len();
    let mut upstream_count = 0usize;
    let mut downstream_count = 0usize;

    // Resolve optional focus node deterministically by exact id, then sorted label/bare name (H12)
    let mut fabric_coverage = crate::upstream_parser::fabric::coverage(&nodes_by_id, &edges, unresolved_calls);
    let requested_focus = focus_node.map(|s| s.trim()).filter(|s| !s.is_empty());
    let resolved_focus = requested_focus.and_then(|needle| {
        let nl = needle.to_ascii_lowercase();
        let nb = nl.trim_start_matches('[').trim_end_matches(']');
        if let Some(exact) = nodes_by_id.get(needle) {
            return Some(exact.id.clone());
        }
        if let Some(exact) = nodes_by_id
            .values()
            .find(|n| n.id.eq_ignore_ascii_case(needle))
        {
            return Some(exact.id.clone());
        }
        // A stale visual ID must never fall back to a different chart by name.
        if nl.starts_with("visual:") {
            return None;
        }
        let mut matches: Vec<&E2eLineageNode> = nodes_by_id
            .values()
            .filter(|n| {
                let lbl = n.label.to_ascii_lowercase();
                let lbl_b = lbl.trim_start_matches('[').trim_end_matches(']');
                lbl == nl || lbl_b == nb || n.id.to_ascii_lowercase().ends_with(&format!(":{}", nb))
            })
            .collect();
        matches.sort_by(|a, b| a.id.cmp(&b.id));
        if matches.len() > 1 && matches.iter().all(|n| n.stage == "report_visual") {
            let page = report_page_layouts.iter().find(|p| {
                p.visuals.iter().any(|v| v.node_id == matches[0].id)
            });
            let location = page.map(|p| format!(" on “{}” in “{}”", p.page_name, p.report_name))
                .unwrap_or_default();
            warnings.push(format!(
                "{} visuals match “{}”. Showing the first match{}.",
                matches.len(), matches[0].label, location
            ));
        } else if matches.len() > 1 {
            let preview_ids: Vec<String> = matches.iter().take(4).map(|n| n.id.clone()).collect();
            warnings.push(format!(
                "Focus target '{}' matched {} nodes ({}{}) — deterministically focused '{}'. Pass an exact node ID to disambiguate.",
                needle,
                matches.len(),
                preview_ids.join(", "),
                if matches.len() > 4 { ", ..." } else { "" },
                matches[0].id
            ));
        }
        matches.first().map(|n| n.id.clone())
    });
    if let Some(req) = requested_focus {
        if resolved_focus.is_none() && req.to_ascii_lowercase().starts_with("visual:") {
            warnings.push("The selected visual is no longer in the loaded reports. Showing the full diagram. Choose another visual to focus the trace.".into());
        } else if resolved_focus.is_none() {
            warnings.push(format!(
                "Focus target '{}' was not found in the attached workspaces — showing full overview instead.",
                req
            ));
        }
    }

    let (mut final_nodes, final_edges): (Vec<E2eLineageNode>, Vec<E2eLineageEdge>) =
        if let Some(ref fid) = resolved_focus {
            let focus_stage = nodes_by_id
                .get(fid)
                .map(|n| n.stage.as_str())
                .unwrap_or("");
            let mut up_depth: HashMap<String, i32> = HashMap::new();
            let mut down_depth: HashMap<String, i32> = HashMap::new();

            // When a job is focused, include the inputs to its called activities.
            // Starting at the caller alone would reach outputs but miss sources
            // entering the activities (and drop their column mappings). Traverse
            // calls only here so a shared notebook never pulls in other callers.
            let mut invoked = HashSet::new();
            if focus_stage == "upstream_code" {
                let mut calls: HashMap<&str, Vec<&str>> = HashMap::new();
                for edge in edges.iter().filter(|e| e.edge_type == "code_calls_code") {
                    calls.entry(&edge.from_id).or_default().push(&edge.to_id);
                }
                let mut pending = vec![fid.as_str()];
                while let Some(id) = pending.pop() {
                    if invoked.insert(id) {
                        pending.extend(calls.get(id).into_iter().flatten().copied());
                    }
                }
            }

            // Upstream BFS: from a `report_visual`, follow ONLY its exact `visual_binding` sources
            // (and include its parent `report_page` without fanning out to unrelated measures on that page!)
            let mut q: VecDeque<(String, i32)> = VecDeque::new();
            q.push_back((fid.clone(), 0));
            if !invoked.is_empty() {
                for e in &edges {
                    if matches!(e.edge_type.as_str(), "code_reads_table" | "source_to_code")
                        && invoked.contains(e.to_id.as_str()) && e.from_id != *fid
                        && up_depth.insert(e.from_id.clone(), 1).is_none()
                    {
                        q.push_back((e.from_id.clone(), 1));
                    }
                }
            }
            while let Some((cur, d)) = q.pop_front() {
                let cur_stage = nodes_by_id.get(&cur).map(|n| n.stage.as_str()).unwrap_or("");
                if cur_stage == "report_visual" {
                    if let Some(parent_pg) = visual_parent_page.get(&cur) {
                        if parent_pg != fid && !up_depth.contains_key(parent_pg) {
                            up_depth.insert(parent_pg.clone(), d + 1);
                            // Do NOT push parent_pg into upstream queue when coming from a specific visual!
                        }
                    }
                    for prev in direct_visual_sources.get(&cur).into_iter().flatten() {
                        if prev != fid && !up_depth.contains_key(prev) {
                            up_depth.insert(prev.clone(), d + 1);
                            q.push_back((prev.clone(), d + 1));
                        }
                    }
                    continue;
                }
                for prev in adj_in.get(&cur).into_iter().flatten() {
                    if prev == fid {
                        continue;
                    }
                    if !up_depth.contains_key(prev) {
                        up_depth.insert(prev.clone(), d + 1);
                        q.push_back((prev.clone(), d + 1));
                    }
                }
            }

            // Downstream BFS: when traversing through a `report_page` from an upstream node (e.g. a Measure),
            // do NOT fan out through `page_contains` to unrelated charts on that page — exact bound charts
            // are reached directly via `visual_binding`! Only follow `page_contains` if focus IS that page.
            q.push_back((fid.clone(), 0));
            while let Some((cur, d)) = q.pop_front() {
                let cur_stage = nodes_by_id.get(&cur).map(|n| n.stage.as_str()).unwrap_or("");
                if cur_stage == "report_page" && focus_stage != "report_page" {
                    continue;
                }
                for nxt in adj_out.get(&cur).into_iter().flatten() {
                    if nxt == fid {
                        continue;
                    }
                    if !down_depth.contains_key(nxt) {
                        down_depth.insert(nxt.clone(), d + 1);
                        q.push_back((nxt.clone(), d + 1));
                    }
                }
                // Ensure parent page of any reached bound visual is also included in downstream
                // (except when focusing a leaf report_visual directly — its parent page belongs in upstream only!)
                if cur_stage == "report_visual" && focus_stage != "report_visual" {
                    if let Some(pg) = visual_parent_page.get(&cur) {
                        if pg != fid && !down_depth.contains_key(pg) {
                            down_depth.insert(pg.clone(), d);
                        }
                    }
                }
            }
            // Also make sure direct_visual_targets from any downstream/focus node pulls in parent page
            let mut extra_pages: Vec<(String, i32)> = Vec::new();
            for (nid, &dd) in &down_depth {
                if let Some(pg) = visual_parent_page.get(nid) {
                    if pg != fid && !down_depth.contains_key(pg) {
                        extra_pages.push((pg.clone(), dd.saturating_sub(1).max(1)));
                    }
                }
            }
            for (pg, dd) in extra_pages {
                down_depth.entry(pg).or_insert(dd);
            }

            let mut keep: HashSet<String> = HashSet::new();
            keep.insert(fid.clone());
            keep.extend(up_depth.keys().cloned());
            keep.extend(down_depth.keys().cloned());
            // Display direct maintenance context without counting it as data flow.
            for e in edges.iter().filter(|e| e.edge_type == "code_maintains_table") {
                if e.from_id == *fid { keep.insert(e.to_id.clone()); }
                if e.to_id == *fid { keep.insert(e.from_id.clone()); }
            }

            let mut out_nodes = Vec::new();
            for id in &keep {
                if let Some(mut n) = nodes_by_id.get(id).cloned() {
                    if id == fid {
                        n.role = "focus".to_string();
                        n.depth = 0;
                    } else if up_depth.contains_key(id) && down_depth.contains_key(id) {
                        n.role = "both".to_string();
                        n.depth = -up_depth[id];
                        upstream_count += 1;
                        downstream_count += 1;
                    } else if let Some(&ud) = up_depth.get(id) {
                        n.role = "upstream".to_string();
                        n.depth = -ud;
                        upstream_count += 1;
                    } else if let Some(&dd) = down_depth.get(id) {
                        n.role = "downstream".to_string();
                        n.depth = dd;
                        downstream_count += 1;
                    }
                    out_nodes.push(n);
                }
            }
            let out_edges: Vec<E2eLineageEdge> = edges
                .into_iter()
                .filter(|e| keep.contains(&e.from_id) && keep.contains(&e.to_id))
                .collect();
            (out_nodes, out_edges)
        } else {
            // The viewport controls rendering. Dropping low-degree nodes here would
            // also delete their table mappings, search results and exported lineage.
            let mut all: Vec<_> = nodes_by_id.into_values().collect();
            all.sort_by_cached_key(|n| (
                std::cmp::Reverse(n.upstream_count + n.downstream_count),
                stage_order(&n.stage),
                n.label.to_ascii_lowercase(),
                n.id.clone(),
            ));
            (all, edges)
        };

    let mut stage_counts: HashMap<String, usize> = HashMap::new();
    for n in &final_nodes {
        *stage_counts.entry(n.stage.clone()).or_insert(0) += 1;
    }

    // Clear, explicit user feedback when a focused SQL object has no downstream Model / DAX / Report impact!
    if let Some(ref fid) = resolved_focus {
        let focus_is_sql = fid.starts_with("sql:");
        let has_model_attached = !schemas.is_empty() && !schemas.iter().all(|s| s.tables.is_empty());
        let pbi_cnt = stage_counts.get("pbi_table").copied().unwrap_or(0);
        let dax_cnt = stage_counts.get("dax_measure").copied().unwrap_or(0);
        let vis_cnt = stage_counts.get("report_visual").copied().unwrap_or(0);
        let focus_lbl = final_nodes
            .iter()
            .find(|n| &n.id == fid)
            .map(|n| n.label.as_str())
            .unwrap_or(fid.as_str());

        if focus_is_sql && has_model_attached && pbi_cnt == 0 && dax_cnt == 0 && vis_cnt == 0 {
            warnings.push(format!(
                "No downstream Semantic Model tables, DAX measures, or Report visuals in '{}' reference '{}'.",
                primary_model_name, focus_lbl
            ));
        } else if has_model_attached && pbi_cnt > 0 && dax_cnt == 0 && vis_cnt == 0 {
            warnings.push(format!(
                "No downstream DAX measures or Report visuals in '{}' reference '{}'.",
                primary_model_name, focus_lbl
            ));
        } else if !has_model_attached && reports.is_empty() && focus_is_sql {
            warnings.push(
                "SQL-only trace (no Semantic Model or PBIP .Report attached).".to_string(),
            );
        }
    }

    // Disambiguate any SQL table/view nodes that share the exact same bare label across different
    // schemas (e.g. `sf.dim_product` vs `dim.dim_product`) so all 4 surfaces show exact schema names.
    {
        let mut sql_label_counts: HashMap<String, usize> = HashMap::new();
        for n in &final_nodes {
            if n.stage == "sql_table" || n.stage == "sql_view" {
                *sql_label_counts.entry(n.label.to_ascii_lowercase()).or_insert(0) += 1;
            }
        }
        for n in &mut final_nodes {
            if (n.stage == "sql_table" || n.stage == "sql_view")
                && !n.label.contains('.')
                && sql_label_counts
                    .get(&n.label.to_ascii_lowercase())
                    .copied()
                    .unwrap_or(0)
                    > 1
            {
                if let Some(rest) = n.id.strip_prefix("sql:") {
                    let obj_part = rest.split_once("::").or_else(|| rest.split_once(':')).map(|(_, o)| o).unwrap_or(rest);
                    if let Some((sch, _)) = obj_part.rsplit_once('.') {
                        if !sch.is_empty() {
                            n.label = format!("{}.{}", sch, n.label);
                        }
                    }
                }
            }
        }
    }

    let mermaid = build_e2e_mermaid(&final_nodes, &final_edges);
    let model_empty = primary_model_name.trim().is_empty();
    let title = match (&sql_database, &report_name, model_empty) {
        (Some(db), Some(rep), false) if !db.is_empty() => format!("{} → {} → {}", db, primary_model_name, rep),
        (Some(db), None, false) if !db.is_empty() => format!("{} → {}", db, primary_model_name),
        (Some(db), _, true) if !db.is_empty() => db.clone(),
        (_, Some(rep), false) => format!("{} → {}", primary_model_name, rep),
        (_, Some(rep), true) => rep.clone(),
        _ => primary_model_name.clone(),
    };

    // Keep every mapping in scope. Filtering in place avoids a second full
    // column graph allocation for large workspaces.
    if resolved_focus.is_some() {
        let ids: HashSet<_> = final_nodes.iter().map(|n| n.id.as_str()).collect();
        col_edges.retain(|e| ids.contains(e.from_node_id.as_str()) && ids.contains(e.to_node_id.as_str()));
        if let Some(summary) = &mut fabric_coverage {
            summary.gaps.retain(|id, _| ids.contains(id.as_str()));
        }
    }
    E2eLineageGraph {
        title,
        focus_node: resolved_focus,
        sql_engine,
        sql_database,
        model_name: primary_model_name,
        report_name,
        total_nodes,
        upstream_count,
        downstream_count,
        nodes: final_nodes,
        edges: final_edges,
        stage_counts,
        fabric_coverage,
        warnings,
        mermaid,
        report_pages: report_page_layouts,
        unused_audit,
        column_lineage: col_edges,
        auto_attached_sql_sources: Vec::new(),
        runtime_lineage_sources: Vec::new(),
        auth_expired_connections: Vec::new(),
    }
}

/// Returns true if `token` looks like a SQL / DAX / Fabric data type suffix (e.g. `int`, `decimal`,
/// `varchar(50)`, `datetime2`, `whole number`, `boolean`), rather than a business label like `AUD` or `USD` (H09).
fn looks_like_column_data_type(token: &str) -> bool {
    let t = token.trim().to_ascii_lowercase();
    if t.is_empty() {
        return false;
    }
    let base = t.split('(').next().unwrap_or(&t).trim();
    matches!(
        base,
        "int"
            | "int2"
            | "int4"
            | "int8"
            | "int16"
            | "int32"
            | "int64"
            | "integer"
            | "bigint"
            | "smallint"
            | "tinyint"
            | "decimal"
            | "numeric"
            | "number"
            | "double"
            | "float"
            | "float4"
            | "float8"
            | "real"
            | "money"
            | "smallmoney"
            | "currency"
            | "string"
            | "varchar"
            | "nvarchar"
            | "char"
            | "nchar"
            | "bpchar"
            | "text"
            | "ntext"
            | "clob"
            | "date"
            | "datetime"
            | "datetime2"
            | "smalldatetime"
            | "datetimeoffset"
            | "timestamp"
            | "timestamptz"
            | "timestamp_ntz"
            | "timestamp_ltz"
            | "timestamp_tz"
            | "time"
            | "bool"
            | "boolean"
            | "bit"
            | "uuid"
            | "uniqueidentifier"
            | "binary"
            | "varbinary"
            | "bytea"
            | "blob"
            | "json"
            | "jsonb"
            | "variant"
            | "object"
            | "array"
            | "struct"
            | "map"
            | "xml"
            | "whole number"
            | "decimal number"
            | "fixed decimal number"
            | "true/false"
            | "date/time"
            | "date/time/timezone"
            | "duration"
            | "measure"
            | "calculated"
            | "unknown"
            | "any"
    ) || base.starts_with("array<")
        || base.starts_with("struct<")
        || base.starts_with("map<")
        || base.starts_with("timestamp ")
        || base.starts_with("character ")
        || base.starts_with("double ")
}

/// Extract bare column names from node metadata strings such as:
/// `"PK OrderId (int)"`, `"NetAmount (decimal) — Total net order revenue"`,
/// `"Revenue (AUD)"` (untyped — keeps `(AUD)`!), or `"Net — Gross (decimal) — Desc"` (keeps `Net — Gross`!) (H09).
fn extract_column_names_from_metadata(meta: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in meta {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("Mode:")
            || trimmed.starts_with("Connector:")
            || trimmed.starts_with("External Database:")
            || trimmed.starts_with("Workbook:")
            || trimmed.starts_with("Location:")
            || trimmed.starts_with("Materialized by")
            || trimmed.starts_with("Referenced by")
        {
            continue;
        }
        let body = trimmed
            .strip_prefix("PK ")
            .or_else(|| trimmed.strip_prefix("FK "))
            .unwrap_or(trimmed);

        // H09: Only strip ` — <description>` when a recognized ` (DataType)` precedes it so a column
        // name containing an em dash (e.g. `Revenue — AUD`) is NEVER truncated!
        let mut candidate = body;
        let mut found_typed_desc = false;
        for (dash_idx, _) in body.match_indices(" — ") {
            let prefix = body[..dash_idx].trim();
            if prefix.ends_with(')') {
                if let Some((head, type_with_close)) = prefix.rsplit_once(" (") {
                    let type_tok = type_with_close.strip_suffix(')').unwrap_or("");
                    if looks_like_column_data_type(type_tok) {
                        candidate = head.trim();
                        found_typed_desc = true;
                        break;
                    }
                }
            }
        }
        let col = if found_typed_desc {
            candidate
        } else if candidate.ends_with(')') {
            if let Some((head, type_with_close)) = candidate.rsplit_once(" (") {
                let type_tok = type_with_close.strip_suffix(')').unwrap_or("");
                if looks_like_column_data_type(type_tok) {
                    head.trim()
                } else {
                    candidate
                }
            } else {
                candidate
            }
        } else {
            candidate
        };
        if !col.is_empty() && !col.contains(':') && seen.insert(col.to_ascii_lowercase()) {
            out.push(col.to_string());
        }
    }
    out
}

/// Extract `{ "old", "new" }` rename pairs from the arguments inside a single `Table.RenameColumns(...)` call.
fn extract_rename_pairs_from_call(inner: &str) -> Vec<(String, String)> {
    let mut step_pairs: Vec<(String, String)> = Vec::new();
    let ib = inner.as_bytes();
    let mut k = 0usize;
    while k < ib.len() {
        if ib[k] == b'{' {
            let mut m = k + 1;
            let mut m_in_str = false;
            let mut has_nested_brace = false;
            let mut close_pos: Option<usize> = None;
            while m < ib.len() {
                if ib[m] == b'"' {
                    if m_in_str && m + 1 < ib.len() && ib[m + 1] == b'"' {
                        m += 2;
                        continue;
                    }
                    m_in_str = !m_in_str;
                } else if !m_in_str {
                    if ib[m] == b'{' {
                        has_nested_brace = true;
                        break;
                    } else if ib[m] == b'}' {
                        close_pos = Some(m);
                        break;
                    }
                }
                m += 1;
            }
            if !has_nested_brace {
                if let Some(cp) = close_pos {
                    let pair_str = &inner[k + 1..cp];
                    let lits = extract_m_string_literals_before_close_paren(pair_str, 2);
                    if lits.len() == 2 {
                        let old_c = lits[0].trim();
                        let new_c = lits[1].trim();
                        if !old_c.is_empty() && !new_c.is_empty() {
                            step_pairs.push((old_c.to_string(), new_c.to_string()));
                        }
                    }
                    k = cp + 1;
                    continue;
                }
            }
        }
        k += 1;
    }
    step_pairs
}

/// Parse an M identifier at the start of `s` (either `#"Quoted Step"` or bare `Step_Name`).
fn parse_m_step_ident(s: &str) -> Option<(String, usize)> {
    let trimmed_start = s.len() - s.trim_start().len();
    let rest = &s[trimmed_start..];
    if let Some(after_hash) = rest.strip_prefix("#\"") {
        let mut name = String::new();
        let bytes = after_hash.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i] == b'"' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                    name.push('"');
                    i += 2;
                    continue;
                }
                return Some((name, trimmed_start + 2 + i + 1));
            }
            let ch = after_hash[i..].chars().next()?;
            name.push(ch);
            i += ch.len_utf8();
        }
        return None;
    }
    let mut end = 0usize;
    for (idx, ch) in rest.char_indices() {
        if idx == 0 {
            if ch.is_alphabetic() || ch == '_' {
                end = ch.len_utf8();
            } else {
                return None;
            }
        } else if ch.is_alphanumeric() || ch == '_' || ch == '.' {
            end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 {
        None
    } else {
        Some((rest[..end].to_string(), trimmed_start + end))
    }
}

/// Parse Power Query M `let ... in <returned_step>` expressions into a step dependency graph and
/// compose `Table.RenameColumns(...)` ONLY along the returned branch (H10).
/// Independent sibling branches reading from `Source` never contaminate each other!
fn extract_m_column_renames(m_code: &str) -> HashMap<String, String> {
    let apply_step_pairs = |map: &mut HashMap<String, String>, step_pairs: &[(String, String)]| {
        if step_pairs.is_empty() {
            return;
        }
        let prev = map.clone();
        for (old_c, new_c) in step_pairs {
            let old_low = old_c.to_ascii_lowercase();
            let new_low = new_c.to_ascii_lowercase();
            let orig = prev.get(&old_low).cloned().unwrap_or_else(|| old_c.clone());
            if old_low != new_low && !step_pairs.iter().any(|(_, n)| n.eq_ignore_ascii_case(old_c)) {
                map.remove(&old_low);
            }
            map.insert(new_low, orig);
        }
    };

    // Locate top-level `let ... in <ret>` block
    let bytes = m_code.as_bytes();
    let low = m_code.to_ascii_lowercase();
    let lb = low.as_bytes();
    let is_word_at = |pos: usize, word: &[u8]| -> bool {
        if lb.get(pos..pos + word.len()) != Some(word) {
            return false;
        }
        let prev_ok = pos == 0 || (!bytes[pos - 1].is_ascii_alphanumeric() && bytes[pos - 1] != b'_');
        let next_ok = pos + word.len() == bytes.len()
            || (!bytes[pos + word.len()].is_ascii_alphanumeric() && bytes[pos + word.len()] != b'_');
        prev_ok && next_ok
    };

    let mut let_pos: Option<usize> = None;
    let mut in_pos: Option<usize> = None;
    {
        let mut depth = 0i32;
        let mut in_str = false;
        let mut i = 0usize;
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'"' {
                if in_str && i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                    i += 2;
                    continue;
                }
                in_str = !in_str;
            } else if !in_str {
                if b == b'(' || b == b'{' || b == b'[' {
                    depth += 1;
                } else if b == b')' || b == b'}' || b == b']' {
                    depth = (depth - 1).max(0);
                } else if depth == 0 {
                    if let_pos.is_none() && is_word_at(i, b"let") {
                        let_pos = Some(i + 3);
                    } else if let_pos.is_some() && is_word_at(i, b"in") {
                        in_pos = Some(i);
                    }
                }
            }
            i += 1;
        }
    }

    if let (Some(lp), Some(ip)) = (let_pos, in_pos) {
        if ip > lp {
            let body = &m_code[lp..ip];
            let ret_expr = m_code[ip + 2..].trim();
            // Split top-level step assignments by commas at depth 0
            let mut steps: HashMap<String, String> = HashMap::new();
            let mut step_start = 0usize;
            let bb = body.as_bytes();
            let mut depth = 0i32;
            let mut in_str = false;
            let mut j = 0usize;
            while j <= bb.len() {
                let at_end = j == bb.len();
                let is_comma = !at_end && !in_str && depth == 0 && bb[j] == b',';
                if !at_end && !is_comma {
                    let b = bb[j];
                    if b == b'"' {
                        if in_str && j + 1 < bb.len() && bb[j + 1] == b'"' {
                            j += 2;
                            continue;
                        }
                        in_str = !in_str;
                    } else if !in_str {
                        if b == b'(' || b == b'{' || b == b'[' {
                            depth += 1;
                        } else if b == b')' || b == b'}' || b == b']' {
                            depth = (depth - 1).max(0);
                        }
                    }
                }
                if at_end || is_comma {
                    let chunk = body[step_start..j].trim();
                    if let Some((sname, consumed)) = parse_m_step_ident(chunk) {
                        let rest = chunk[consumed..].trim_start();
                        if let Some(expr) = rest.strip_prefix('=') {
                            steps.insert(sname.to_ascii_lowercase(), expr.trim().to_string());
                        }
                    }
                    step_start = j + 1;
                }
                j += 1;
            }

            // Walk backward from the returned step ONLY along its actual input dependency chain (H10)
            if let Some((ret_step, _)) = parse_m_step_ident(ret_expr) {
                let mut chain_exprs: Vec<String> = Vec::new();
                let mut visited: HashSet<String> = HashSet::new();
                let mut cur_key = ret_step.to_ascii_lowercase();
                while visited.insert(cur_key.clone()) {
                    let Some(expr) = steps.get(&cur_key) else {
                        break;
                    };
                    chain_exprs.push(expr.clone());
                    // Find which previous step this expression references as its first/primary table argument
                    let mut next_step: Option<String> = None;
                    if let Some(open_p) = expr.find('(') {
                        let args_part = expr[open_p + 1..].trim_start();
                        if let Some((arg_ident, _)) = parse_m_step_ident(args_part) {
                            let arg_low = arg_ident.to_ascii_lowercase();
                            if steps.contains_key(&arg_low) {
                                next_step = Some(arg_low);
                            }
                        }
                    }
                    if next_step.is_none() {
                        // Also check bare step reference (`Alias = PrevStep`)
                        if let Some((bare_ident, consumed)) = parse_m_step_ident(expr) {
                            if expr[consumed..].trim().is_empty() {
                                let bare_low = bare_ident.to_ascii_lowercase();
                                if steps.contains_key(&bare_low) {
                                    next_step = Some(bare_low);
                                }
                            }
                        }
                    }
                    match next_step {
                        Some(nk) => cur_key = nk,
                        None => break,
                    }
                }
                if !chain_exprs.is_empty() {
                    chain_exprs.reverse();
                    let mut map: HashMap<String, String> = HashMap::new();
                    for expr in &chain_exprs {
                        let elow = expr.to_ascii_lowercase();
                        if let Some(rel) = elow.find("table.renamecolumns") {
                            let start = rel + "table.renamecolumns".len();
                            let slice = &expr[start..];
                            if let Some(open_p) = slice.find('(') {
                                let inner = &slice[open_p + 1..];
                                let pairs = extract_rename_pairs_from_call(inner);
                                apply_step_pairs(&mut map, &pairs);
                            }
                        }
                    }
                    return map;
                }
            }
        }
    }

    // Fallback for standalone `Table.RenameColumns(...)` expression without a `let ... in` wrapper
    let mut map: HashMap<String, String> = HashMap::new();
    let mut search_from = 0usize;
    while let Some(rel) = low[search_from..].find("table.renamecolumns") {
        let start = search_from + rel + "table.renamecolumns".len();
        let slice = &m_code[start..];
        let Some(open_p) = slice.find('(') else {
            break;
        };
        let sb = slice.as_bytes();
        let mut depth = 0i32;
        let mut in_str = false;
        let mut end_p = sb.len();
        let mut i = open_p;
        while i < sb.len() {
            let b = sb[i];
            if b == b'"' {
                if in_str && i + 1 < sb.len() && sb[i + 1] == b'"' {
                    i += 2;
                    continue;
                }
                in_str = !in_str;
            } else if !in_str {
                if b == b'(' {
                    depth += 1;
                } else if b == b')' {
                    depth -= 1;
                    if depth == 0 {
                        end_p = i;
                        break;
                    }
                }
            }
            i += 1;
        }
        let inner = &slice[open_p + 1..end_p];
        let pairs = extract_rename_pairs_from_call(inner);
        apply_step_pairs(&mut map, &pairs);
        search_from = start + end_p.min(slice.len());
    }
    map
}

/// Extract column-level projections from a SQL View DDL (`CREATE VIEW ... AS [WITH cte(cols) AS (...)] SELECT ... FROM ...`)
/// resolving CTE chains AND optional CTE output column lists (`WITH base(net) AS (SELECT amount FROM dbo.sales)`) (H08).
fn extract_sql_view_column_lineage(
    ddl: &str,
    upstream_tables: &[(&str, &str, Vec<String>)], // (node_id, table_label, columns)
    view_cols: &[String],
) -> Vec<(String, String, String, String)> {
    if upstream_tables.is_empty() {
        return Vec::new();
    }
    let clean = strip_sql_comments_for_cols(ddl);
    // 1. Parse any leading `WITH [RECURSIVE] cte1[(col1, col2)] AS (...), cte2 AS (...)` definitions
    let mut cte_projections: HashMap<String, Vec<(String, Vec<(String, String, String)>)>> = HashMap::new();
    let cte_defs = extract_cte_definitions_for_cols(&clean);
    for (cte_name, cte_output_cols, cte_body) in cte_defs {
        let resolved = extract_select_projections_with_ctes(
            &cte_body,
            upstream_tables,
            &cte_projections,
            &cte_output_cols,
        );
        // Preserve insertion order while grouping multiple upstream columns contributing to one CTE output column
        let mut ordered_keys: Vec<String> = Vec::new();
        let mut by_col: HashMap<String, (String, Vec<(String, String, String)>)> = HashMap::new();
        for (src_nid, src_col, dst_col, tf) in resolved {
            let key = dst_col.to_ascii_lowercase();
            if !by_col.contains_key(&key) {
                ordered_keys.push(key.clone());
            }
            let entry = by_col
                .entry(key)
                .or_insert_with(|| (dst_col.clone(), Vec::new()));
            entry.1.push((src_nid, src_col, tf));
        }
        // H08: Apply positional CTE output column list `(net, ...)` if supplied and not already mapped by alias
        let mut cols_vec: Vec<(String, Vec<(String, String, String)>)> = Vec::new();
        for (idx, key) in ordered_keys.into_iter().enumerate() {
            if let Some((orig_name, srcs)) = by_col.remove(&key) {
                let effective_name = cte_output_cols
                    .get(idx)
                    .filter(|s| !s.trim().is_empty())
                    .cloned()
                    .unwrap_or(orig_name);
                cols_vec.push((effective_name, srcs));
            }
        }
        cte_projections.insert(cte_name.to_ascii_lowercase(), cols_vec);
    }
    // 2. Evaluate the outermost SELECT against both physical upstream tables and resolved CTEs
    extract_select_projections_with_ctes(&clean, upstream_tables, &cte_projections, view_cols)
}

/// Extract `(cte_name, optional_output_col_list, cte_inner_sql)` triples from a leading `WITH [RECURSIVE] ...` block.
fn extract_cte_definitions_for_cols(clean_sql: &str) -> Vec<(String, Vec<String>, String)> {
    let mut out = Vec::new();
    let upper = clean_sql.to_ascii_uppercase();
    let up_b = upper.as_bytes();
    let b = clean_sql.as_bytes();

    // Find top-level WITH keyword before the outermost SELECT
    let mut with_pos: Option<usize> = None;
    let mut depth = 0i32;
    let mut in_sq = false;
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'\'' {
            in_sq = !in_sq;
        } else if !in_sq {
            if b[i] == b'(' {
                depth += 1;
            } else if b[i] == b')' {
                depth = (depth - 1).max(0);
            } else if depth == 0 {
                if up_b.get(i..i + 4) == Some(b"WITH") {
                    let prev_ok = i == 0 || (!b[i - 1].is_ascii_alphanumeric() && b[i - 1] != b'_');
                    let next_ok = i + 4 == b.len() || (!b[i + 4].is_ascii_alphanumeric() && b[i + 4] != b'_');
                    if prev_ok && next_ok {
                        with_pos = Some(i + 4);
                        break;
                    }
                } else if up_b.get(i..i + 6) == Some(b"SELECT") {
                    let prev_ok = i == 0 || (!b[i - 1].is_ascii_alphanumeric() && b[i - 1] != b'_');
                    let next_ok = i + 6 == b.len() || (!b[i + 6].is_ascii_alphanumeric() && b[i + 6] != b'_');
                    if prev_ok && next_ok {
                        return out;
                    }
                }
            }
        }
        i += 1;
    }
    let Some(mut pos) = with_pos else {
        return out;
    };

    let skip_ws = |s: &[u8], mut p: usize| -> usize {
        while p < s.len() && s[p].is_ascii_whitespace() {
            p += 1;
        }
        p
    };
    pos = skip_ws(b, pos);
    if up_b.get(pos..pos + 9) == Some(b"RECURSIVE")
        && (pos + 9 == b.len() || !b[pos + 9].is_ascii_alphanumeric())
    {
        pos = skip_ws(b, pos + 9);
    }

    while pos < b.len() && out.len() < 32 {
        pos = skip_ws(b, pos);
        // Stop if we reached the outer SELECT
        if up_b.get(pos..pos + 6) == Some(b"SELECT")
            && (pos + 6 == b.len() || (!b[pos + 6].is_ascii_alphanumeric() && b[pos + 6] != b'_'))
        {
            break;
        }
        // Parse CTE name (quoted or bare)
        let name_start = pos;
        if pos < b.len() && (b[pos] == b'"' || b[pos] == b'[' || b[pos] == b'`') {
            let close = if b[pos] == b'[' { b']' } else { b[pos] };
            pos += 1;
            while pos < b.len() && b[pos] != close {
                pos += 1;
            }
            if pos < b.len() {
                pos += 1;
            }
        } else {
            while pos < b.len() && (b[pos].is_ascii_alphanumeric() || b[pos] == b'_') {
                pos += 1;
            }
        }
        let cte_name = strip_sql_ident_quotes(clean_sql[name_start..pos].trim());
        if cte_name.is_empty() {
            break;
        }
        pos = skip_ws(b, pos);
        // Optional CTE column output list `(col1, col2)` (H08)
        let mut cte_output_cols: Vec<String> = Vec::new();
        if pos < b.len() && b[pos] == b'(' {
            let list_start = pos + 1;
            let mut list_end = list_start;
            let mut d = 0i32;
            while pos < b.len() {
                if b[pos] == b'(' {
                    d += 1;
                } else if b[pos] == b')' {
                    d -= 1;
                    if d == 0 {
                        list_end = pos;
                        pos += 1;
                        break;
                    }
                }
                pos += 1;
            }
            for col_tok in split_top_level_commas(&clean_sql[list_start..list_end]) {
                let c = strip_sql_ident_quotes(col_tok.trim());
                if !c.is_empty() {
                    cte_output_cols.push(c);
                }
            }
            pos = skip_ws(b, pos);
        }
        // Expect AS [MATERIALIZED | NOT MATERIALIZED] (...)
        if up_b.get(pos..pos + 2) != Some(b"AS")
            || (pos + 2 < b.len() && (b[pos + 2].is_ascii_alphanumeric() || b[pos + 2] == b'_'))
        {
            break;
        }
        pos = skip_ws(b, pos + 2);
        if up_b.get(pos..pos + 3) == Some(b"NOT") && pos + 3 < b.len() && b[pos + 3].is_ascii_whitespace() {
            pos = skip_ws(b, pos + 3);
        }
        if up_b.get(pos..pos + 12) == Some(b"MATERIALIZED") {
            pos = skip_ws(b, pos + 12);
        }
        if pos >= b.len() || b[pos] != b'(' {
            break;
        }
        let body_start = pos + 1;
        let mut d = 0i32;
        let mut sq = false;
        let mut body_end = None;
        while pos < b.len() {
            if b[pos] == b'\'' {
                sq = !sq;
            } else if !sq {
                if b[pos] == b'(' {
                    d += 1;
                } else if b[pos] == b')' {
                    d -= 1;
                    if d == 0 {
                        body_end = Some(pos);
                        pos += 1;
                        break;
                    }
                }
            }
            pos += 1;
        }
        let Some(be) = body_end else { break };
        out.push((cte_name, cte_output_cols, clean_sql[body_start..be].trim().to_string()));
        pos = skip_ws(b, pos);
        if pos < b.len() && b[pos] == b',' {
            pos += 1;
        } else {
            break;
        }
    }
    out
}

fn extract_select_projections_with_ctes(
    clean: &str,
    upstream_tables: &[(&str, &str, Vec<String>)],
    cte_projections: &HashMap<String, Vec<(String, Vec<(String, String, String)>)>>,
    view_cols: &[String],
) -> Vec<(String, String, String, String)> {
    let mut out = Vec::new();
    let upper = clean.to_ascii_uppercase();
    let up_bytes = upper.as_bytes();
    let bytes = clean.as_bytes();

    // Locate the outermost SELECT at paren depth 0 (skips CTE bodies `WITH cte AS (SELECT ...) SELECT ...`)
    let mut sel_pos: Option<usize> = None;
    {
        let mut depth = 0i32;
        let mut in_sq = false;
        let mut i = 0usize;
        while i < up_bytes.len() {
            if bytes[i] == b'\'' {
                in_sq = !in_sq;
            } else if !in_sq {
                if bytes[i] == b'(' {
                    depth += 1;
                } else if bytes[i] == b')' {
                    depth = (depth - 1).max(0);
                } else if depth == 0 && up_bytes.get(i..i + 6) == Some(b"SELECT") {
                    let prev_ok = i == 0 || (!bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_');
                    let next_ok = i + 6 == up_bytes.len() || (!bytes[i + 6].is_ascii_alphanumeric() && bytes[i + 6] != b'_');
                    if prev_ok && next_ok {
                        sel_pos = Some(i);
                        break;
                    }
                }
            }
            i += 1;
        }
    }
    let Some(sel_pos) = sel_pos else {
        return out;
    };
    let select_body_start = sel_pos + "SELECT".len();
    let mut depth = 0i32;
    let mut in_sq = false;
    let mut from_pos = None;
    let mut i = select_body_start;
    while i < bytes.len() {
        if bytes[i] == b'\'' {
            in_sq = !in_sq;
        } else if !in_sq {
            if bytes[i] == b'(' {
                depth += 1;
            } else if bytes[i] == b')' {
                depth = (depth - 1).max(0);
            } else if depth == 0 && up_bytes.get(i..i + 4) == Some(b"FROM") {
                let prev_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_';
                let next_ok = i + 4 == bytes.len() || !bytes[i + 4].is_ascii_alphanumeric() && bytes[i + 4] != b'_';
                if prev_ok && next_ok {
                    from_pos = Some(i);
                    break;
                }
            }
        }
        i += 1;
    }
    let Some(fpos) = from_pos else {
        return out;
    };

    let select_list = clean[select_body_start..fpos].trim();
    let from_clause = &clean[fpos..];

    #[derive(Clone)]
    enum SourceBinding {
        Table(usize),
        Cte(String),
    }

    // Build table/CTE alias -> source binding lookup from FROM/JOIN clauses
    let mut alias_to_src: HashMap<String, SourceBinding> = HashMap::new();
    for (idx, (_, lbl, _)) in upstream_tables.iter().enumerate() {
        let low = lbl.to_ascii_lowercase();
        alias_to_src.insert(low.clone(), SourceBinding::Table(idx));
        if let Some((_, bare)) = low.rsplit_once('.') {
            alias_to_src.insert(bare.to_string(), SourceBinding::Table(idx));
        }
    }
    for cte_key in cte_projections.keys() {
        alias_to_src.insert(cte_key.clone(), SourceBinding::Cte(cte_key.clone()));
    }
    let mut referenced_ctes: Vec<String> = Vec::new();
    for (tbl_tok, alias_tok) in parse_sql_from_aliases(from_clause) {
        let tlow = tbl_tok.to_ascii_lowercase();
        let bare = tlow.rsplit('.').next().unwrap_or(&tlow);
        if let Some(binding) = alias_to_src.get(&tlow).or_else(|| alias_to_src.get(bare)).cloned() {
            if let SourceBinding::Cte(ref ck) = binding {
                if !referenced_ctes.contains(ck) {
                    referenced_ctes.push(ck.clone());
                }
            }
            alias_to_src.insert(alias_tok.to_ascii_lowercase(), binding);
        }
    }
    // Also detect unaliased `FROM cte_name` / `JOIN cte_name` references (H08)
    if !cte_projections.is_empty() {
        let mut fc_toks = from_clause
            .split(|c: char| c.is_whitespace() || c == ',' || c == '(' || c == ')' || c == ';')
            .filter(|s| !s.is_empty())
            .peekable();
        while let Some(tok) = fc_toks.next() {
            if tok.eq_ignore_ascii_case("FROM") || tok.eq_ignore_ascii_case("JOIN") {
                if let Some(next_tok) = fc_toks.next() {
                    let clean_tok = strip_sql_ident_quotes(next_tok).to_ascii_lowercase();
                    let bare = clean_tok.rsplit('.').next().unwrap_or(&clean_tok).to_string();
                    if cte_projections.contains_key(&bare) && !referenced_ctes.contains(&bare) {
                        referenced_ctes.push(bare);
                    }
                }
            }
        }
    }

    // Helper: resolve (SourceBinding, col_name) -> Vec<(src_node_id, src_col)>
    let resolve_from_binding = |binding: &SourceBinding, col_name: &str| -> Vec<(String, String)> {
        match binding {
            SourceBinding::Table(idx) => {
                let (unid, _, ucols) = &upstream_tables[*idx];
                let exact = ucols
                    .iter()
                    .find(|c| c.eq_ignore_ascii_case(col_name))
                    .cloned()
                    .unwrap_or_else(|| col_name.to_string());
                vec![((*unid).to_string(), exact)]
            }
            SourceBinding::Cte(ck) => {
                if let Some(cols) = cte_projections.get(ck) {
                    if let Some((_, srcs)) = cols.iter().find(|(cname, _)| cname.eq_ignore_ascii_case(col_name)) {
                        return srcs.iter().map(|(nid, scol, _)| (nid.clone(), scol.clone())).collect();
                    }
                }
                Vec::new()
            }
        }
    };

    // Build column-name -> upstream sources map for unqualified column lookups (preferring referenced CTEs)
    let mut col_to_sources: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for ck in &referenced_ctes {
        if let Some(cols) = cte_projections.get(ck) {
            for (cname, srcs) in cols {
                let entry = col_to_sources.entry(cname.to_ascii_lowercase()).or_default();
                for (nid, scol, _) in srcs {
                    entry.push((nid.clone(), scol.clone()));
                }
            }
        }
    }
    for (unid, _, ucols) in upstream_tables {
        for c in ucols {
            col_to_sources
                .entry(c.to_ascii_lowercase())
                .or_default()
                .push(((*unid).to_string(), c.clone()));
        }
    }

    // Split SELECT list on top-level commas
    let items = split_top_level_commas(select_list);
    for raw_item in items {
        let mut item = raw_item.trim();
        // Strip leading DISTINCT / ALL / TOP (N) / TOP N (UTF-8 safe byte prefix checks)
        loop {
            let mut changed = false;
            for prefix in [b"DISTINCT ".as_slice(), b"ALL ".as_slice()] {
                if item
                    .as_bytes()
                    .get(..prefix.len())
                    .is_some_and(|b| b.eq_ignore_ascii_case(prefix))
                {
                    item = item[prefix.len()..].trim();
                    changed = true;
                }
            }
            if item
                .as_bytes()
                .get(..4)
                .is_some_and(|b| b.eq_ignore_ascii_case(b"TOP "))
                || item
                    .as_bytes()
                    .get(..4)
                    .is_some_and(|b| b.eq_ignore_ascii_case(b"TOP("))
            {
                let rest = item[3..].trim_start();
                if let Some(after_open) = rest.strip_prefix('(') {
                    if let Some(close_idx) = after_open.find(')') {
                        let mut after_top = after_open[close_idx + 1..].trim_start();
                        if after_top
                            .as_bytes()
                            .get(..8)
                            .is_some_and(|b| b.eq_ignore_ascii_case(b"PERCENT "))
                        {
                            after_top = after_top[8..].trim_start();
                        }
                        item = after_top;
                        changed = true;
                    }
                } else if let Some(ws_idx) = rest.find(|c: char| c.is_whitespace()) {
                    let mut after_top = rest[ws_idx..].trim_start();
                    if after_top
                        .as_bytes()
                        .get(..8)
                        .is_some_and(|b| b.eq_ignore_ascii_case(b"PERCENT "))
                    {
                        after_top = after_top[8..].trim_start();
                    }
                    item = after_top;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        if item.is_empty() {
            continue;
        }
        // Handle `*` or `alias.*`
        if item == "*" {
            if !referenced_ctes.is_empty() {
                for ck in &referenced_ctes {
                    if let Some(cols) = cte_projections.get(ck) {
                        for (cname, srcs) in cols {
                            if view_cols.is_empty() || view_cols.iter().any(|vc| vc.eq_ignore_ascii_case(cname)) {
                                for (nid, scol, tf) in srcs {
                                    out.push((nid.clone(), scol.clone(), cname.clone(), tf.clone()));
                                }
                            }
                        }
                    }
                }
            } else {
                for (unid, _, ucols) in upstream_tables {
                    for uc in ucols {
                        if view_cols.is_empty() || view_cols.iter().any(|vc| vc.eq_ignore_ascii_case(uc)) {
                            out.push(((*unid).to_string(), uc.clone(), uc.clone(), "direct".to_string()));
                        }
                    }
                }
            }
            continue;
        }
        if let Some(prefix) = item.strip_suffix(".*") {
            let alias = strip_sql_ident_quotes(prefix.trim()).to_ascii_lowercase();
            if let Some(binding) = alias_to_src.get(&alias) {
                match binding {
                    SourceBinding::Table(idx) => {
                        let (unid, _, ucols) = &upstream_tables[*idx];
                        for uc in ucols {
                            if view_cols.is_empty() || view_cols.iter().any(|vc| vc.eq_ignore_ascii_case(uc)) {
                                out.push(((*unid).to_string(), uc.clone(), uc.clone(), "direct".to_string()));
                            }
                        }
                    }
                    SourceBinding::Cte(ck) => {
                        if let Some(cols) = cte_projections.get(ck) {
                            for (cname, srcs) in cols {
                                if view_cols.is_empty() || view_cols.iter().any(|vc| vc.eq_ignore_ascii_case(cname)) {
                                    for (nid, scol, tf) in srcs {
                                        out.push((nid.clone(), scol.clone(), cname.clone(), tf.clone()));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            continue;
        }

        let (expr_part, alias_opt) = split_select_alias(item);
        let expr_trim = expr_part.trim();
        let simple_ident = parse_simple_qualified_col(expr_trim);
        let out_col = alias_opt
            .clone()
            .or_else(|| simple_ident.as_ref().map(|(_, c)| c.clone()))
            .unwrap_or_default();
        if out_col.is_empty() {
            continue;
        }

        if let Some((qual_opt, col_name)) = simple_ident {
            let tf = if alias_opt
                .as_deref()
                .map(|a| !a.eq_ignore_ascii_case(&col_name))
                .unwrap_or(false)
            {
                "alias"
            } else {
                "direct"
            };
            if let Some(q) = qual_opt {
                if let Some(binding) = alias_to_src.get(&q.to_ascii_lowercase()) {
                    let resolved = resolve_from_binding(binding, &col_name);
                    if !resolved.is_empty() {
                        for (nid, scol) in resolved {
                            out.push((nid, scol, out_col.clone(), tf.to_string()));
                        }
                        continue;
                    }
                }
            }
            if let Some(cands) = col_to_sources.get(&col_name.to_ascii_lowercase()) {
                if let Some((nid, orig_col)) = cands.first() {
                    out.push((nid.clone(), orig_col.clone(), out_col, tf.to_string()));
                }
            } else if upstream_tables.len() == 1 && referenced_ctes.is_empty() {
                let (unid, _, _) = &upstream_tables[0];
                out.push(((*unid).to_string(), col_name, out_col, tf.to_string()));
            }
        } else {
            // Expression like `SUM(s.net_amount - s.discount) AS gross_margin` -> scan for `alias.col` or known column identifiers
            let mut matched_any = false;
            for (qual, col_name) in extract_qualified_col_refs_from_expr(expr_trim) {
                if let Some(binding) = alias_to_src.get(&qual.to_ascii_lowercase()) {
                    for (nid, scol) in resolve_from_binding(binding, &col_name) {
                        out.push((nid, scol, out_col.clone(), "expression".to_string()));
                        matched_any = true;
                    }
                }
            }
            if !matched_any {
                for tok in extract_bare_ident_tokens(expr_trim) {
                    if let Some(cands) = col_to_sources.get(&tok.to_ascii_lowercase()) {
                        if let Some((nid, orig_col)) = cands.first() {
                            out.push((nid.clone(), orig_col.clone(), out_col.clone(), "expression".to_string()));
                        }
                    }
                }
            }
        }
    }
    out
}

fn strip_sql_comments_for_cols(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len());
    let b = sql.as_bytes();
    let mut i = 0;
    let mut in_sq = false;
    while i < b.len() {
        if !in_sq && i + 1 < b.len() && b[i] == b'-' && b[i + 1] == b'-' {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            out.push(' ');
            continue;
        }
        if !in_sq && i + 1 < b.len() && b[i] == b'/' && b[i + 1] == b'*' {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(b.len());
            out.push(' ');
            continue;
        }
        if b[i] == b'\'' {
            in_sq = !in_sq;
        }
        let ch = sql[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn strip_sql_ident_quotes(s: &str) -> String {
    let t = s.trim();
    if (t.starts_with('[') && t.ends_with(']'))
        || (t.starts_with('"') && t.ends_with('"'))
        || (t.starts_with('`') && t.ends_with('`'))
    {
        t[1..t.len() - 1].trim().to_string()
    } else {
        t.to_string()
    }
}

fn parse_sql_from_aliases(from_clause: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let toks: Vec<&str> = from_clause
        .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
        .filter(|t| !t.is_empty())
        .collect();
    let mut i = 0;
    while i < toks.len() {
        let up = toks[i].to_ascii_uppercase();
        if matches!(up.as_str(), "FROM" | "JOIN") && i + 1 < toks.len() {
            let tbl_raw = toks[i + 1];
            if tbl_raw.starts_with('(') {
                i += 1;
                continue;
            }
            let tbl = tbl_raw
                .split('.')
                .map(strip_sql_ident_quotes)
                .collect::<Vec<_>>()
                .join(".");
            let mut alias_idx = i + 2;
            if alias_idx < toks.len() && toks[alias_idx].eq_ignore_ascii_case("AS") {
                alias_idx += 1;
            }
            if alias_idx < toks.len() {
                let cand = strip_sql_ident_quotes(toks[alias_idx]);
                let cu = cand.to_ascii_uppercase();
                if !cand.is_empty()
                    && !matches!(
                        cu.as_str(),
                        "ON" | "WHERE" | "GROUP" | "ORDER" | "HAVING" | "INNER" | "LEFT" | "RIGHT"
                            | "FULL" | "CROSS" | "OUTER" | "JOIN" | "UNION" | "LIMIT" | "QUALIFY"
                            | "WINDOW" | "SET" | "WITH" | "USING"
                    )
                {
                    out.push((tbl, cand));
                }
            }
        }
        i += 1;
    }
    out
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut in_sq = false;
    let mut start = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '\'' => in_sq = !in_sq,
            '(' if !in_sq => depth += 1,
            ')' if !in_sq => depth = (depth - 1).max(0),
            ',' if !in_sq && depth == 0 => {
                parts.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if start < s.len() {
        parts.push(&s[start..]);
    }
    parts
}

fn split_select_alias(item: &str) -> (&str, Option<String>) {
    let trimmed = item.trim();
    // Look for top-level ` AS <alias>` from the right
    let mut depth = 0i32;
    let mut in_sq = false;
    let mut last_as: Option<usize> = None;
    let bytes = trimmed.as_bytes();
    let up = trimmed.to_ascii_uppercase();
    let up_bytes = up.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\'' {
            in_sq = !in_sq;
        } else if !in_sq {
            if bytes[i] == b'(' {
                depth += 1;
            } else if bytes[i] == b')' {
                depth = (depth - 1).max(0);
            } else if depth == 0 && up_bytes.get(i..i + 2) == Some(b"AS") {
                let prev_ok = i > 0 && (bytes[i - 1].is_ascii_whitespace() || bytes[i - 1] == b')');
                let next_ok = i + 2 < bytes.len() && bytes[i + 2].is_ascii_whitespace();
                if prev_ok && next_ok {
                    last_as = Some(i);
                }
            }
        }
        i += 1;
    }
    if let Some(pos) = last_as {
        let alias = strip_sql_ident_quotes(trimmed[pos + 2..].trim());
        if !alias.is_empty() {
            return (trimmed[..pos].trim(), Some(alias));
        }
    }
    // Check trailing space-separated alias (e.g. `s.amount total_amount` or `SUM(x) total_x`)
    let mut last_ws: Option<usize> = None;
    depth = 0;
    in_sq = false;
    for (idx, ch) in trimmed.char_indices() {
        match ch {
            '\'' => in_sq = !in_sq,
            '(' if !in_sq => depth += 1,
            ')' if !in_sq => depth = (depth - 1).max(0),
            c if c.is_whitespace() && !in_sq && depth == 0 => last_ws = Some(idx),
            _ => {}
        }
    }
    if let Some(ws) = last_ws {
        let lhs = trimmed[..ws].trim();
        let rhs = strip_sql_ident_quotes(trimmed[ws..].trim());
        let ru = rhs.to_ascii_uppercase();
        if !lhs.is_empty()
            && !rhs.is_empty()
            && !lhs.ends_with(&['+', '-', '*', '/', '=', ',', '('][..])
            && !matches!(ru.as_str(), "END" | "NULL" | "AND" | "OR" | "THEN" | "ELSE" | "DESC" | "ASC")
            && rhs.chars().all(|c| c.is_alphanumeric() || c == '_' || c == ' ')
        {
            return (lhs, Some(rhs));
        }
    }
    (trimmed, None)
}

fn parse_simple_qualified_col(expr: &str) -> Option<(Option<String>, String)> {
    let t = expr.trim();
    if t.is_empty() || t.contains('(') || t.contains(' ') {
        // Allow bracketed or double-quoted single identifier containing spaces like `[Net Amount]`
        if (t.starts_with('[') && t.ends_with(']') && t.matches('[').count() == 1)
            || (t.starts_with('"') && t.ends_with('"') && t.matches('"').count() == 2)
        {
            return Some((None, strip_sql_ident_quotes(t)));
        }
        return None;
    }
    let parts: Vec<String> = t.split('.').map(strip_sql_ident_quotes).collect();
    match parts.len() {
        1 => {
            let c = &parts[0];
            if !c.is_empty() && c.chars().all(|ch| ch.is_alphanumeric() || ch == '_') {
                Some((None, c.clone()))
            } else {
                None
            }
        }
        2 => {
            let (q, c) = (&parts[0], &parts[1]);
            if !q.is_empty() && !c.is_empty() {
                Some((Some(q.clone()), c.clone()))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn extract_qualified_col_refs_from_expr(expr: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let bytes = expr.as_bytes();
    let mut i = 0;
    let mut in_sq = false;
    while i < bytes.len() {
        if bytes[i] == b'\'' {
            in_sq = !in_sq;
            i += 1;
            continue;
        }
        if !in_sq && bytes[i] == b'.' && i > 0 && i + 1 < bytes.len() {
            // Walk left for qualifier
            let mut l = i;
            while l > 0 && (bytes[l - 1].is_ascii_alphanumeric() || bytes[l - 1] == b'_' || bytes[l - 1] == b']' || bytes[l - 1] == b'"' || bytes[l - 1] == b'`' || bytes[l - 1] == b'[') {
                l -= 1;
            }
            let mut r = i + 1;
            while r < bytes.len() && (bytes[r].is_ascii_alphanumeric() || bytes[r] == b'_' || bytes[r] == b'[' || bytes[r] == b']' || bytes[r] == b'"' || bytes[r] == b'`') {
                r += 1;
            }
            let qual = strip_sql_ident_quotes(&expr[l..i]);
            let col = strip_sql_ident_quotes(&expr[i + 1..r]);
            if !qual.is_empty()
                && !col.is_empty()
                && !qual.chars().all(|c| c.is_ascii_digit())
                && !col.chars().all(|c| c.is_ascii_digit())
            {
                out.push((qual, col));
            }
            i = r;
            continue;
        }
        i += 1;
    }
    out
}

fn extract_bare_ident_tokens(expr: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_sq = false;
    for ch in expr.chars() {
        if ch == '\'' {
            in_sq = !in_sq;
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if !in_sq && (ch.is_alphanumeric() || ch == '_') {
            cur.push(ch);
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Measure Killer-style audit across all traced Semantic Models + Reports.
/// Propagates measure-to-measure dependencies transitively so helper measures referenced by
/// a report-bound KPI are accurately marked USED, while completely unreferenced measures &
/// orphan columns (not in visuals, filters, measures, relationships, or keys) are flagged.
fn compute_unused_model_audit(
    schemas: &[ModelSchema],
    reports_scanned: usize,
    reports_per_model: &HashMap<String, usize>,
    unscoped_reports_count: usize,
    report_used_measures: &HashSet<(Option<String>, String)>,
    report_used_columns: &HashSet<(Option<String>, String, String)>,
) -> Option<UnusedModelAudit> {
    if schemas.is_empty() || schemas.iter().all(|s| s.measures.is_empty() && s.columns.is_empty()) {
        return None;
    }

    let mut total_measures = 0usize;
    let mut used_measures_count = 0usize;
    let mut unused_measures: Vec<UnusedObjectItem> = Vec::new();
    let mut total_columns = 0usize;
    let mut used_columns_count = 0usize;
    let mut unused_columns: Vec<UnusedObjectItem> = Vec::new();

    // H07: Count bare model names across all traced workspaces so duplicate names (e.g. `WS1 / Revenue`
    // and `WS2 / Revenue`) NEVER cross-contaminate via a bare `Revenue` key, and unscoped reports are
    // NEVER applied blindly to every model when multiple models are traced!
    let mut bare_key_counts: HashMap<String, usize> = HashMap::new();
    for s in schemas {
        let mk = s.database_name.trim().to_ascii_lowercase();
        if let Some((_, b)) = mk.rsplit_once(" / ") {
            let bclean = b.trim().to_string();
            if !bclean.is_empty() && bclean != mk {
                *bare_key_counts.entry(bclean).or_insert(0) += 1;
            }
        }
    }
    let multi_model = schemas.len() > 1;

    for schema in schemas {
        let model_name = schema.database_name.clone();
        let model_key = model_name.trim().to_ascii_lowercase();
        let bare_model_key: Option<String> = model_key
            .rsplit_once(" / ")
            .map(|(_, b)| b.trim().to_string())
            .filter(|b| {
                !b.is_empty()
                    && b != &model_key
                    && bare_key_counts.get(b).copied().unwrap_or(0) == 1
            });
        let allow_unscoped = !multi_model;
        let model_reports_scanned = reports_per_model.get(&model_key).copied().unwrap_or(0)
            + bare_model_key
                .as_ref()
                .and_then(|bk| reports_per_model.get(bk).copied())
                .unwrap_or(0)
            + if allow_unscoped { unscoped_reports_count } else { 0 };
        let matches_this_model = |mk_opt: &Option<String>| -> bool {
            match mk_opt.as_deref() {
                None => allow_unscoped,
                Some(k) => k == model_key.as_str() || bare_model_key.as_deref() == Some(k),
            }
        };
        let is_measure_used_in_model_reports = |mlow: &str| -> bool {
            report_used_measures.contains(&(Some(model_key.clone()), mlow.to_string()))
                || bare_model_key
                    .as_ref()
                    .is_some_and(|bk| report_used_measures.contains(&(Some(bk.clone()), mlow.to_string())))
                || (allow_unscoped && report_used_measures.contains(&(None, mlow.to_string())))
        };
        // Build reverse measure dependency graph: measure_low -> referenced measure_lows & (table_low, col_low)
        let mut measure_deps: HashMap<String, Vec<String>> = HashMap::new();
        let mut measure_col_refs: HashMap<String, Vec<(String, String)>> = HashMap::new();
        let mut all_measure_lows: HashSet<String> = HashSet::new();
        for m in &schema.measures {
            all_measure_lows.insert(m.name.to_ascii_lowercase());
        }
        let mut all_col_keys: HashSet<(String, String)> = HashSet::new();
        for c in &schema.columns {
            all_col_keys.insert((c.table_name.to_ascii_lowercase(), c.name.to_ascii_lowercase()));
        }
        for m in &schema.measures {
            let mlow = m.name.to_ascii_lowercase();
            let refs = extract_dax_references_detailed(&m.expression);
            for (tbl_opt, ref_name) in refs {
                let rlow = ref_name.to_ascii_lowercase();
                if let Some(ref tbl) = tbl_opt {
                    let tlow = tbl.to_ascii_lowercase();
                    if all_col_keys.contains(&(tlow.clone(), rlow.clone())) {
                        measure_col_refs
                            .entry(mlow.clone())
                            .or_default()
                            .push((tlow, rlow.clone()));
                        continue;
                    }
                }
                if all_measure_lows.contains(&rlow) && rlow != mlow {
                    measure_deps.entry(mlow.clone()).or_default().push(rlow);
                } else if let Some(tbl) = tbl_opt {
                    measure_col_refs
                        .entry(mlow.clone())
                        .or_default()
                        .push((tbl.to_ascii_lowercase(), rlow));
                }
            }
        }

        // Seed used measures (strictly scoped to THIS model's reports so two models sharing `[Revenue]`
        // never cross-contaminate each other's Unused Audit! — H07)
        let mut used_m: HashSet<String> = HashSet::new();
        let mut mq: VecDeque<String> = VecDeque::new();
        if model_reports_scanned > 0 {
            for m in &schema.measures {
                let mlow = m.name.to_ascii_lowercase();
                if is_measure_used_in_model_reports(&mlow) && used_m.insert(mlow.clone()) {
                    mq.push_back(mlow);
                }
            }
            while let Some(cur) = mq.pop_front() {
                if let Some(deps) = measure_deps.get(&cur) {
                    for dep in deps {
                        if used_m.insert(dep.clone()) {
                            mq.push_back(dep.clone());
                        }
                    }
                }
            }
        } else {
            // Model-only fallback: any measure referenced by another measure is used internally
            for deps in measure_deps.values() {
                for dep in deps {
                    used_m.insert(dep.clone());
                }
            }
        }

        for m in &schema.measures {
            total_measures += 1;
            let mlow = m.name.to_ascii_lowercase();
            if used_m.contains(&mlow) {
                used_measures_count += 1;
            } else {
                unused_measures.push(UnusedObjectItem {
                    model_name: model_name.clone(),
                    table_name: m.table_name.clone(),
                    name: m.name.clone(),
                    object_type: "measure".to_string(),
                    data_type: "Measure".to_string(),
                    is_hidden: m.is_hidden,
                    reason: if model_reports_scanned > 0 {
                        format!(
                            "Not bound in any visual, tooltip, filter, or conditional format across {} scanned report(s) for '{}', and not referenced by any used measure.",
                            model_reports_scanned, model_name
                        )
                    } else {
                        "Not referenced by any other DAX measure (attach PBIP/.pbix or enable Live Reports to verify visual bindings).".to_string()
                    },
                });
            }
        }

        // Collect used columns (scoped strictly to this model's reports — H07)
        let mut used_c: HashSet<(String, String)> = HashSet::new();
        for (mk_opt, ent, col) in report_used_columns {
            if matches_this_model(mk_opt) {
                used_c.insert((ent.clone(), col.clone()));
            }
        }
        for rel in &schema.relationships {
            used_c.insert((rel.from_table.to_ascii_lowercase(), rel.from_column.to_ascii_lowercase()));
            used_c.insert((rel.to_table.to_ascii_lowercase(), rel.to_column.to_ascii_lowercase()));
        }
        for (mlow, cols) in &measure_col_refs {
            if model_reports_scanned == 0 || used_m.contains(mlow) {
                for pair in cols {
                    used_c.insert(pair.clone());
                }
            }
        }
        for c in &schema.columns {
            if !c.expression.trim().is_empty() {
                for (tbl_opt, ref_name) in extract_dax_references_detailed(&c.expression) {
                    let tbl = tbl_opt.unwrap_or_else(|| c.table_name.clone());
                    used_c.insert((tbl.to_ascii_lowercase(), ref_name.to_ascii_lowercase()));
                }
            }
            if c.is_key {
                used_c.insert((c.table_name.to_ascii_lowercase(), c.name.to_ascii_lowercase()));
            }
        }

        let private_tables: HashSet<String> = schema
            .tables
            .iter()
            .filter(|t| t.is_private || t.name.starts_with("LocalDateTable_") || t.name.starts_with("DateTableTemplate_"))
            .map(|t| t.name.to_ascii_lowercase())
            .collect();

        for c in &schema.columns {
            let tlow = c.table_name.to_ascii_lowercase();
            if private_tables.contains(&tlow) || c.name.starts_with("RowNumber-") {
                continue;
            }
            total_columns += 1;
            let key = (tlow, c.name.to_ascii_lowercase());
            if used_c.contains(&key) {
                used_columns_count += 1;
            } else {
                unused_columns.push(UnusedObjectItem {
                    model_name: model_name.clone(),
                    table_name: c.table_name.clone(),
                    name: c.name.clone(),
                    object_type: "column".to_string(),
                    data_type: c.data_type.clone(),
                    is_hidden: c.is_hidden,
                    reason: if model_reports_scanned > 0 {
                        "Not used in any relationship, DAX measure, calculated column, or scanned report visual/filter.".to_string()
                    } else {
                        "Not used in any relationship, DAX measure, or calculated column (attach reports to confirm visual usage).".to_string()
                    },
                });
            }
        }
    }

    unused_measures.sort_by(|a, b| {
        a.model_name
            .cmp(&b.model_name)
            .then_with(|| a.table_name.cmp(&b.table_name))
            .then_with(|| a.name.cmp(&b.name))
    });
    unused_columns.sort_by(|a, b| {
        a.model_name
            .cmp(&b.model_name)
            .then_with(|| a.table_name.cmp(&b.table_name))
            .then_with(|| a.name.cmp(&b.name))
    });

    let note = if reports_scanned > 0 {
        format!(
            "Audited {} measure(s) & {} column(s) across {} scanned report(s). Removing confirmed orphan columns reduces VertiPaq RAM & refresh duration.",
            total_measures, total_columns, reports_scanned
        )
    } else {
        format!(
            "Model-internal audit across {} measure(s) & {} column(s) (0 reports attached). Attach a PBIP/.pbix report or enable Live Reports to confirm unused visual bindings.",
            total_measures, total_columns
        )
    };

    Some(UnusedModelAudit {
        reports_scanned,
        total_measures,
        used_measures: used_measures_count,
        unused_measures,
        total_columns,
        used_columns: used_columns_count,
        unused_columns,
        note,
    })
}

fn stage_order(stage: &str) -> u8 {
    match stage {
        "source_system" => 0,
        "upstream_code" => 1,
        "sql_table" => 2,
        "sql_view" => 3,
        "upstream_model" => 4,
        "pbi_table" => 5,
        "dax_measure" => 6,
        "report_page" => 7,
        "report_visual" => 8,
        _ => 9,
    }
}

fn build_e2e_mermaid(nodes: &[E2eLineageNode], edges: &[E2eLineageEdge]) -> String {
    let mut out = String::from("flowchart LR\n");
    let mut id_map: HashMap<String, String> = HashMap::new();
    for (idx, n) in nodes.iter().enumerate() {
        let mid = format!("N{}", idx + 1);
        id_map.insert(n.id.clone(), mid);
    }

    let stages = [
        ("source_system", "Source_Systems", "Source Systems"),
        ("upstream_code", "Notebooks_Pipelines", "Copy Jobs, Notebooks, Pipelines & Procs"),
        ("sql_table", "SQL_Sources", "Tables & Lakehouses"),
        ("sql_view", "SQL_Views", "SQL Views"),
        ("upstream_model", "Upstream_Models", "Upstream Models, Dataflows & Sheets"),
        ("pbi_table", "Semantic_Tables", "Semantic Model Tables"),
        ("dax_measure", "DAX_Measures", "DAX Measures"),
        ("report_page", "Report_Pages", "Report Pages"),
        ("report_visual", "Report_Visuals", "Report Visuals"),
    ];
    for (stage_key, sg_id, sg_title) in stages {
        let stage_nodes: Vec<&E2eLineageNode> = nodes.iter().filter(|n| n.stage == stage_key).collect();
        if stage_nodes.is_empty() {
            continue;
        }
        out.push_str(&format!("  subgraph {}[\"{}\"]\n", sg_id, sg_title));
        for n in stage_nodes {
            let mid = &id_map[&n.id];
            let safe_lbl = escape_mermaid_label(&n.label);
            out.push_str(&format!("    {}[\"{}\"]\n", mid, safe_lbl));
        }
        out.push_str("  end\n");
    }

    for e in edges {
        // Keep Mermaid diagram clean: prefer `page_uses` + `page_contains` for Page→Visual flow
        // (skip duplicate direct `visual_binding` shortcut when both page_uses & page_contains exist)
        if e.edge_type == "visual_binding" {
            continue;
        }
        if let (Some(a), Some(b)) = (id_map.get(&e.from_id), id_map.get(&e.to_id)) {
            let link = match e.edge_type.as_str() {
                "sql_fk" => "-. FK .->",
                "sql_inferred" => "-. inferred .->",
                "code_maintains_table" => "-. maintenance .->",
                _ => "-->",
            };
            out.push_str(&format!("  {a} {link} {b}\n"));
        }
    }
    out
}

fn escape_mermaid_label(s: &str) -> String {
    s.replace('"', "'")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\n', " ")
        .replace('\r', "")
}

fn pretty_visual_type(raw: &str) -> String {
    match raw.to_ascii_lowercase().as_str() {
        "card" | "cardvisual" => "KPI Card".to_string(),
        "kpi" => "KPI".to_string(),
        "clusteredcolumnchart" => "Column Chart".to_string(),
        "clusteredbarchart" => "Bar Chart".to_string(),
        "linechart" => "Line Chart".to_string(),
        "lineclusteredcolumncombochart" => "Combo Chart".to_string(),
        "pivotTable" | "pivottable" => "Matrix".to_string(),
        "tableex" => "Table".to_string(),
        "slicer" => "Slicer".to_string(),
        "donutchart" => "Donut Chart".to_string(),
        "piechart" => "Pie Chart".to_string(),
        "treemap" => "Treemap".to_string(),
        "waterfallchart" => "Waterfall".to_string(),
        other => other.to_string(),
    }
}

fn extract_dax_bare_table_refs(
    expr: &str,
    pbi_table_lookup: &HashMap<String, String>,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let bytes = expr.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // Skip string literals "..."
        if bytes[i] == b'"' {
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'"' {
                    i += 1;
                    if i < bytes.len() && bytes[i] == b'"' {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += expr[i..].chars().next().map_or(1, char::len_utf8);
            }
            continue;
        }
        // Skip line comments // or --
        if i + 1 < bytes.len() && ((bytes[i] == b'/' && bytes[i + 1] == b'/') || (bytes[i] == b'-' && bytes[i + 1] == b'-')) {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Quoted table name: 'Table Name'
        if bytes[i] == b'\'' {
            let start = i + 1;
            i += 1;
            let mut name = String::new();
            while i < bytes.len() {
                if bytes[i] == b'\'' {
                    if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                        name.push('\'');
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                let Some(ch) = expr[i..].chars().next() else { break };
                name.push(ch);
                i += ch.len_utf8();
            }
            let _ = start;
            if let Some(tid) = pbi_table_lookup.get(&name.to_ascii_lowercase()) {
                if seen.insert(tid.clone()) {
                    out.push(tid.clone());
                }
            }
            continue;
        }
        // Unquoted identifier (skip if inside [...] column/measure brackets)
        if bytes[i] == b'[' {
            while i < bytes.len() && bytes[i] != b']' {
                i += expr[i..].chars().next().map_or(1, char::len_utf8);
            }
            if i < bytes.len() {
                i += 1;
            }
            continue;
        }
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let tok = &expr[start..i];
            if let Some(tid) = pbi_table_lookup.get(&tok.to_ascii_lowercase()) {
                if seen.insert(tid.clone()) {
                    out.push(tid.clone());
                }
            }
            continue;
        }
        i += expr[i..].chars().next().map_or(1, char::len_utf8);
    }
    out
}

fn normalize_ident(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// Strip common Medallion / warehouse prefixes (`dim_`, `fact_`, `raw_`, `stg_`, `brz_`, `slv_`, `gld_`, `vw_`, `tbl_`)
/// to stitch Bronze tables into Silver/Gold tables cleanly.
pub fn medallion_core_stem(s: &str) -> String {
    let mut low = s.trim().to_ascii_lowercase();
    for p in ["dim_", "fact_", "raw_", "stg_", "stage_", "brz_", "bronze_", "slv_", "silver_", "gld_", "gold_", "vw_", "v_", "tbl_"] {
        if let Some(rest) = low.strip_prefix(p) {
            low = rest.to_string();
            break;
        }
    }
    normalize_ident(&low)
}

fn strip_kv_ci<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let kb = key.as_bytes();
    if line
        .as_bytes()
        .get(..kb.len())
        .map(|prefix| prefix.eq_ignore_ascii_case(kb))
        .unwrap_or(false)
    {
        Some(line[kb.len()..].trim())
    } else {
        None
    }
}

fn unquote(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2 && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\''))) {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

fn find_ascii_ci(haystack: &str, needle: &str) -> Option<usize> {
    haystack
        .to_ascii_lowercase()
        .find(&needle.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tmdl::{load_tmdl_expressions, load_tmdl_folder};

    #[test]
    fn extracts_fabric_directlake_databricks_snowflake_and_native_sql_sources() {
        let mut shared = HashMap::new();
        shared.insert(
            "DatabaseQuery".to_string(),
            r#"let
                database = Sql.Database("xyz.datawarehouse.fabric.microsoft.com", "ContosoSilverLakehouse")
            in database"#
                .to_string(),
        );

        let dl = extract_partition_sources(
            "entityName: fact_finance_gl\nschemaName: dbo\nexpressionSource: DatabaseQuery",
            "DirectLake",
            &shared,
        );
        assert_eq!(dl.len(), 1);
        assert_eq!(dl[0].engine, "fabric");
        assert_eq!(dl[0].database, "ContosoSilverLakehouse");
        assert_eq!(dl[0].schema, "dbo");
        assert_eq!(dl[0].table, "fact_finance_gl");

        let dbx = extract_partition_sources(
            r#"let
                Source = Databricks.Catalogs("adb-123.azuredatabricks.net", "/sql/1.0/warehouses/wh1"),
                prod_Database = Source{[Name="prod",Kind="Database"]}[Data],
                gold_Schema = prod_Database{[Name="gold",Kind="Schema"]}[Data],
                sales_Table = gold_Schema{[Name="fact_sales",Kind="Table"]}[Data]
            in sales_Table"#,
            "Import",
            &HashMap::new(),
        );
        assert_eq!(dbx.len(), 1);
        assert_eq!(dbx[0].engine, "databricks");
        assert_eq!(dbx[0].database, "prod");
        assert_eq!(dbx[0].schema, "gold");
        assert_eq!(dbx[0].table, "fact_sales");

        let native = extract_partition_sources(
            r#"let
                Source = Snowflake.Databases("acct.snowflakecomputing.com", "COMPUTE_WH"),
                Q = Value.NativeQuery(Source, "SELECT * FROM gold.vw_revenue JOIN dim.customers ON 1=1")
            in Q"#,
            "DirectQuery",
            &HashMap::new(),
        );
        assert_eq!(native.len(), 2);
        assert_eq!(native[0].engine, "snowflake");
        assert!(native.iter().any(|r| r.schema == "gold" && r.table == "vw_revenue"));
        assert!(native.iter().any(|r| r.schema == "dim" && r.table == "customers"));
    }

    #[test]
    fn athena_and_fabric_partitions_use_their_own_catalog_in_either_order() {
        let mut model = ModelSchema {
            database_name: "Sales".into(),
            ..Default::default()
        };
        for (name, query) in [
            (
                "CloudOrders",
                r#"let
                Source = AmazonAthena.Databases("SalesDSN", null, []),
                Catalog = Source{[Name="AwsDataCatalog", Kind="Database"]}[Data],
                Db = Catalog{[Name="sales", Kind="Schema"]}[Data],
                Orders = Db{[Name="orders", Kind="Table"]}[Data]
            in Orders"#,
            ),
            (
                "LakeOrders",
                r#"let
                Source = Sql.Database("test.fabric.microsoft.com", "sales"),
                Orders = Source{[Schema="sales", Item="orders"]}[Data]
            in Orders"#,
            ),
        ] {
            model.tables.push(crate::models::ModelTable {
                id: name.into(),
                name: name.into(),
                description: String::new(),
                is_hidden: false,
                data_category: String::new(),
                is_private: false,
            });
            model.partitions.push(crate::models::ModelPartition {
                id: name.into(),
                name: name.into(),
                table_name: name.into(),
                mode: "Import".into(),
                state: "Ready".into(),
                query_definition: query.into(),
            });
        }
        let source = |engine: &str, index: usize| ExternalSqlNode {
            id: format!("sales#{index}::sales.orders"),
            engine: engine.into(),
            database: "sales".into(),
            schema: "sales".into(),
            name: "orders".into(),
            kind: "TABLE".into(),
            ddl: String::new(),
            columns: vec![],
        };
        let mut sources = [source("fabric", 1), source("athena", 2)];
        let storage = ExternalUpstreamNode {
            id: "src:s3:glue:fixture".into(),
            stage: "source_system".into(),
            engine: "s3".into(),
            label: "Landing".into(),
            subtitle: String::new(),
            detail_code: String::new(),
            description: String::new(),
            metadata: vec![],
        };
        let edge = ExternalUpstreamEdge {
            from_id: storage.id.clone(),
            to_id: String::new(),
            target_db: "sales".into(),
            target_schema: "sales".into(),
            target_table: "orders".into(),
            edge_type: "code_writes_table".into(),
            label: "S3 location".into(),
        };
        for _ in 0..2 {
            let g = build_e2e_lineage_v2(
                std::slice::from_ref(&model),
                None,
                &HashMap::new(),
                &[],
                &sources,
                &[],
                std::slice::from_ref(&storage),
                std::slice::from_ref(&edge),
                &[],
                None,
                None,
                None,
            );
            let targets: Vec<_> = g
                .edges
                .iter()
                .filter(|e| e.from_id == storage.id)
                .map(|e| e.to_id.as_str())
                .collect();
            assert_eq!(targets, ["sql:sales#2::sales.orders"]);
            for (table, index) in [("CloudOrders", 2), ("LakeOrders", 1)] {
                let actual: Vec<_> = g
                    .edges
                    .iter()
                    .filter(|e| e.edge_type == "partition_source" && e.to_id == format!("pbi_table:{table}"))
                    .map(|e| e.from_id.as_str())
                    .collect();
                assert_eq!(actual, [format!("sql:sales#{index}::sales.orders")], "{table}");
            }
            sources.reverse();
        }

        // A missing AWS source must not adopt a live table or preview from Fabric.
        let mut lake = source("fabric", 1);
        lake.id = "sales:sales.orders".into();
        let only_lake = build_e2e_lineage(&model, &HashMap::new(), None, &[lake], &[], None, None, None);
        let missing = only_lake
            .edges
            .iter()
            .find(|e| e.to_id == "pbi_table:CloudOrders")
            .unwrap();
        assert!(only_lake
            .nodes
            .iter()
            .any(|n| { n.id == missing.from_id && n.engine == "athena" && n.sql_reference_only }));

        // The same Glue database may exist in two accounts. Don't guess.
        let mut other = source("fabric", 3);
        other.database = "other".into();
        other.id = "other:sales.orders".into();
        let both = build_e2e_lineage(
            &model,
            &HashMap::new(),
            None,
            &[source("athena", 1), source("athena", 2), other],
            &[],
            None,
            None,
            None,
        );
        assert!(!both.edges.iter().any(|e| e.edge_type == "sql_inferred"));
        let ambiguous = both
            .edges
            .iter()
            .find(|e| e.to_id == "pbi_table:CloudOrders")
            .unwrap();
        assert!(both
            .nodes
            .iter()
            .any(|n| { n.id == ambiguous.from_id && n.engine == "athena" && n.sql_reference_only }));
    }

    #[test]
    fn traces_end_to_end_sql_to_tmdl_to_dax_to_pbip_report() {
        let dir = std::env::temp_dir().join(format!("streamline_e2e_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sm_def = dir.join("BoardPack.SemanticModel").join("definition");
        let tables_dir = sm_def.join("tables");
        let page_dir = dir
            .join("BoardPack.Report")
            .join("definition")
            .join("pages")
            .join("page_exec");
        let vis_dir = page_dir.join("visuals").join("vis_card_1");
        std::fs::create_dir_all(&tables_dir).unwrap();
        std::fs::create_dir_all(&vis_dir).unwrap();

        std::fs::write(sm_def.join("model.tmdl"), "model BoardPack\n").unwrap();
        std::fs::write(
            sm_def.join("expressions.tmdl"),
            "expression DatabaseQuery =\n\tlet\n\t\tdatabase = Sql.Database(\"ws.datawarehouse.fabric.microsoft.com\", \"SilverLakehouse\")\n\tin\n\t\tdatabase\n",
        )
        .unwrap();
        std::fs::write(
            tables_dir.join("fact_finance_gl.tmdl"),
            r#"table fact_finance_gl
	column signed_amount
		dataType: double

	measure 'Closing Balance' = SUM('fact_finance_gl'[signed_amount])
	measure 'Assets to Equity' = DIVIDE([Closing Balance], 100)

	partition fact_finance_gl = entity
		mode: directLake
		source
			entityName: vw_balance_sheet
			schemaName: gold
			expressionSource: DatabaseQuery
"#,
        )
        .unwrap();

        std::fs::write(
            page_dir.join("page.json"),
            r#"{"name": "page_exec", "displayName": "Executive Summary"}"#,
        )
        .unwrap();
        std::fs::write(
            vis_dir.join("visual.json"),
            r#"{
              "name": "vis_card_1",
              "visual": {
                "visualType": "cardVisual",
                "visualContainerObjects": {
                  "title": [{"properties": {"text": {"expr": {"Literal": {"Value": "'Assets to Equity KPI'"}}}}}]
                },
                "query": {
                  "queryState": {
                    "Data": {
                      "projections": [
                        {"field": {"Measure": {"Expression": {"SourceRef": {"Entity": "fact_finance_gl"}}, "Property": "Assets to Equity"}}}
                      ]
                    }
                  }
                }
              }
            }"#,
        )
        .unwrap();

        let (schema, _) = load_tmdl_folder(&dir.join("BoardPack.SemanticModel")).unwrap();
        let exprs = load_tmdl_expressions(&dir.join("BoardPack.SemanticModel"));
        let rep = discover_and_parse_pbip_report(&dir.join("BoardPack.SemanticModel"))
            .unwrap()
            .expect("should auto-discover sibling .Report");

        let sql_nodes = vec![
            ExternalSqlNode {
                id: "bronze.gl_entries".into(),
                schema: "bronze".into(),
                name: "gl_entries".into(),
                kind: "TABLE".into(),
                engine: "fabric".into(),
                database: "SilverLakehouse".into(),
                columns: vec!["signed_amount (decimal)".into()],
                ddl: String::new(),
            },
            ExternalSqlNode {
                id: "gold.vw_balance_sheet".into(),
                schema: "gold".into(),
                name: "vw_balance_sheet".into(),
                kind: "VIEW".into(),
                engine: "fabric".into(),
                database: "SilverLakehouse".into(),
                columns: vec!["signed_amount (decimal)".into()],
                ddl: "CREATE VIEW gold.vw_balance_sheet AS SELECT * FROM bronze.gl_entries".into(),
            },
        ];
        let sql_edges = vec![ExternalSqlEdge {
            from_id: "bronze.gl_entries".into(),
            to_id: "gold.vw_balance_sheet".into(),
            kind: "lineage".into(),
            label: "reads".into(),
        }];

        // Focus on the Bronze SQL table and trace ALL THE WAY to the Power BI Report Page!
        let graph = build_e2e_lineage(
            &schema,
            &exprs,
            Some(&rep),
            &sql_nodes,
            &sql_edges,
            Some("fabric".into()),
            Some("SilverLakehouse".into()),
            Some("gl_entries"),
        );

        assert_eq!(graph.focus_node.as_deref(), Some("sql:bronze.gl_entries"));
        assert!(graph.nodes.iter().any(|n| n.stage == "sql_table" && n.label == "gl_entries"));
        assert!(graph.nodes.iter().any(|n| n.stage == "sql_view" && n.label == "vw_balance_sheet"));
        assert!(graph.nodes.iter().any(|n| n.stage == "pbi_table" && n.label == "fact_finance_gl"));
        assert!(graph.nodes.iter().any(|n| n.stage == "dax_measure" && n.label == "[Closing Balance]"));
        assert!(graph.nodes.iter().any(|n| n.stage == "dax_measure" && n.label == "[Assets to Equity]"));
        assert!(graph.nodes.iter().any(|n| n.stage == "report_visual" && n.label == "Assets to Equity KPI"));
        assert!(graph.nodes.iter().any(|n| n.stage == "report_page" && n.label == "Executive Summary"));
        assert!(graph.downstream_count >= 6);
        assert!(graph.mermaid.contains("flowchart LR"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cross_database_name_hints_require_unique_candidates_and_never_duplicate_ddl() {
        let table = |db: &str, schema: &str| ExternalSqlNode {
            id: format!("{db}:{schema}.orders"),
            schema: schema.into(),
            name: "orders".into(),
            kind: "TABLE".into(),
            engine: "fabric".into(),
            database: db.into(),
            columns: vec![],
            ddl: String::new(),
        };
        let build = |nodes: &[ExternalSqlNode]| {
            build_e2e_lineage_v2(&[], None, &HashMap::new(), &[], nodes, &[], &[], &[], &[], None, None, None)
        };
        let mut nodes = vec![table("bronze", "live"), table("bronze", "archive"), table("silver", "curated")];
        assert!(!build(&nodes).edges.iter().any(|e| e.edge_type == "sql_inferred"));
        nodes.swap(0, 1);
        assert!(!build(&nodes).edges.iter().any(|e| e.edge_type == "sql_inferred"));

        nodes[2] = table("silver", "live");
        let graph = build(&nodes);
        assert_eq!(graph.edges.len(), 1);
        assert_eq!(graph.edges[0].from_id, "sql:bronze:live.orders");
        assert_eq!(graph.edges[0].edge_type, "sql_inferred");
        assert!(graph.mermaid.contains("-. inferred .->"));
        assert!(graph.nodes.iter().all(|n| n.downstream_count == 0 && n.upstream_count == 0));

        nodes[2].kind = "VIEW".into();
        nodes[2].ddl = "CREATE VIEW live.orders AS SELECT * FROM [bronze].[live].[orders]".into();
        let graph = build(&nodes);
        assert_eq!(graph.edges.len(), 1);
        assert_eq!(graph.edges[0].edge_type, "sql_lineage");
        assert!(!graph.warnings.iter().any(|w| w.contains("inferred cross-database")));
    }

    #[test]
    fn traces_multi_workspace_bronze_silver_gold_and_handles_utf8_m_comments() {
        // UTF-8 safety regression: multi-byte chars crossing byte offsets 11 & 17 must never panic
        let utf8_m = "// 日本語コメント éééééé\nlet\n  Source = Sql.Database(\"ws.fabric.microsoft.com\", \"GoldLH\"),\n  T = Source{[Schema=\"gold\",Item=\"vw_board\"]}[Data]\nin T";
        let srcs = extract_partition_sources(utf8_m, "Import", &HashMap::new());
        assert_eq!(srcs.len(), 1);
        assert_eq!(srcs[0].database, "GoldLH");
        assert_eq!(srcs[0].table, "vw_board");

        // Multi-workspace Bronze -> Silver -> Gold 3-part SQL view stitching + external unattached DB detection
        let schema = ModelSchema {
            database_name: "BoardModel".into(),
            tables: vec![crate::models::ModelTable {
                id: "t1".into(),
                name: "BoardBS".into(),
                description: String::new(),
                is_hidden: false,
                data_category: String::new(),
                is_private: false,
            }],
            columns: vec![],
            measures: vec![crate::models::ModelMeasure {
                id: "m1".into(),
                table_id: "t1".into(),
                table_name: "BoardBS".into(),
                name: "Total Assets".into(),
                expression: "SUM('BoardBS'[Amount])".into(),
                format_string: String::new(),
                display_folder: String::new(),
                is_hidden: false,
                description: String::new(),
            }],
            relationships: vec![],
            partitions: vec![crate::models::ModelPartition {
                id: "p1".into(),
                table_name: "BoardBS".into(),
                name: "BoardBS".into(),
                mode: "DirectLake".into(),
                state: "Ready".into(),
                query_definition: utf8_m.to_string(),
            }],
            calculation_groups: vec![],
        };

        let sql_nodes = vec![
            ExternalSqlNode {
                id: "BronzeLH:dbo.gl_raw".into(),
                schema: "dbo".into(),
                name: "gl_raw".into(),
                kind: "TABLE".into(),
                engine: "fabric".into(),
                database: "BronzeLH".into(),
                columns: vec![],
                ddl: String::new(),
            },
            ExternalSqlNode {
                id: "SilverLH:silver.vw_gl_clean".into(),
                schema: "silver".into(),
                name: "vw_gl_clean".into(),
                kind: "VIEW".into(),
                engine: "fabric".into(),
                database: "SilverLH".into(),
                columns: vec![],
                ddl: "CREATE VIEW silver.vw_gl_clean AS SELECT * FROM [BronzeLH].[dbo].[gl_raw] JOIN [ExternalERP].[dbo].[accounts] a ON 1=1".into(),
            },
            ExternalSqlNode {
                id: "GoldLH:gold.vw_board".into(),
                schema: "gold".into(),
                name: "vw_board".into(),
                kind: "VIEW".into(),
                engine: "fabric".into(),
                database: "GoldLH".into(),
                columns: vec![],
                ddl: "CREATE VIEW gold.vw_board AS SELECT * FROM [SilverLH].[silver].[vw_gl_clean]".into(),
            },
        ];

        let graph = build_e2e_lineage(
            &schema,
            &HashMap::new(),
            None,
            &sql_nodes,
            &[],
            Some("fabric".into()),
            Some("BronzeLH, SilverLH, GoldLH".into()),
            Some("gl_raw"),
        );

        assert_eq!(graph.focus_node.as_deref(), Some("sql:BronzeLH:dbo.gl_raw"));
        assert!(graph.nodes.iter().any(|n| n.id == "sql:SilverLH:silver.vw_gl_clean"));
        assert!(graph.nodes.iter().any(|n| n.id == "sql:GoldLH:gold.vw_board"));
        assert!(graph.nodes.iter().any(|n| n.id == "pbi_table:BoardBS"));
        assert!(graph.nodes.iter().any(|n| n.id == "measure:Total Assets"));
        assert_eq!(graph.downstream_count, 4);

        // Full unfocused view also surfaces ExternalERP.dbo.accounts as a cross-workspace synthetic node!
        let full = build_e2e_lineage(
            &schema,
            &HashMap::new(),
            None,
            &sql_nodes,
            &[],
            Some("fabric".into()),
            Some("BronzeLH, SilverLH, GoldLH".into()),
            None,
        );
        assert!(full.nodes.iter().any(|n| n.label == "accounts" && n.subtitle.contains("Cross-Workspace")));
    }

    #[test]
    fn traces_chained_composite_semantic_models_and_dataflows() {
        // 1. DirectQuery-to-AS entity partition referencing shared expression (Composite Semantic Model)
        let mut shared = HashMap::new();
        shared.insert(
            "DirectQuery to AS - Core_Finance".to_string(),
            r#"let
                Source = AnalysisServices.Database("powerbi://api.powerbi.com/v1.0/myorg/Finance%20Workspace", "Core_Finance"),
                Cubes = Table.Combine(Source[Data]),
                Cube = Cubes{[Id="Model", Kind="Cube"]}[Data]
            in Cube"#
                .to_string(),
        );
        let dq_as = extract_partition_sources(
            "entityName: Fact_GL\nexpressionSource: 'DirectQuery to AS - Core_Finance'",
            "directQuery",
            &shared,
        );
        assert_eq!(dq_as.len(), 1);
        assert_eq!(dq_as[0].engine, "power_bi_model");
        assert_eq!(dq_as[0].database, "Core_Finance");
        assert_eq!(dq_as[0].schema, "Finance Workspace");
        assert_eq!(dq_as[0].table, "Fact_GL");
        assert_eq!(dq_as[0].mode, "DirectQuery (Composite Model)");

        // 2. DirectQuery-to-AS fallback even when shared expressions.tmdl isn't loaded
        let dq_fallback = extract_partition_sources(
            "entityName: Dim_Account\nexpressionSource: 'DirectQuery to AS - Core_Finance'",
            "directQuery",
            &HashMap::new(),
        );
        assert_eq!(dq_fallback.len(), 1);
        assert_eq!(dq_fallback[0].engine, "power_bi_model");
        assert_eq!(dq_fallback[0].database, "Core_Finance");
        assert_eq!(dq_fallback[0].table, "Dim_Account");

        // 3. Explicit M AnalysisServices.Database + cube navigation + UTF-8 comments
        let m_as = extract_partition_sources(
            r#"// 日本語 Composite Model éé
            let
                Source = AnalysisServices.Database("powerbi://api.powerbi.com/v1.0/myorg/Enterprise%20Core", "Core_Sales", [Implementation="2.0"]),
                Model = Source{[Id="Model"]}[Data],
                Fact = Model{[Id="Fact_Orders"]}[Data]
            in Fact"#,
            "directQuery",
            &HashMap::new(),
        );
        assert_eq!(m_as.len(), 1);
        assert_eq!(m_as[0].engine, "power_bi_model");
        assert_eq!(m_as[0].database, "Core_Sales");
        assert_eq!(m_as[0].schema, "Enterprise Core");
        assert_eq!(m_as[0].table, "Fact_Orders");

        // 4. AnalysisServices.Databases + embedded DAX EVALUATE query
        let m_as_dax = extract_partition_sources(
            r#"let
                Source = AnalysisServices.Databases("powerbi://api.powerbi.com/v1.0/myorg/CoreWS"),
                DB = Source{[Name="Core_HR"]}[Data],
                Q = AnalysisServices.Database("powerbi://api.powerbi.com/v1.0/myorg/CoreWS", "Core_HR", [Query="EVALUATE 'Fact Headcount'"])
            in Q"#,
            "import",
            &HashMap::new(),
        );
        assert_eq!(m_as_dax.len(), 1);
        assert_eq!(m_as_dax[0].database, "Core_HR");
        assert_eq!(m_as_dax[0].table, "Fact Headcount");

        // 5. Power BI Gen1 Dataflow with friendly names
        let df_gen1 = extract_partition_sources(
            r#"let
                Source = PowerBI.Dataflows(null),
                WS = Source{[workspaceName="Finance WS"]}[Data],
                DF = WS{[dataflowName="DF_GL_Transform"]}[Data],
                Ent = DF{[entity="fact_gl", version=""]}[Data]
            in Ent"#,
            "import",
            &HashMap::new(),
        );
        assert_eq!(df_gen1.len(), 1);
        assert_eq!(df_gen1[0].engine, "dataflow");
        assert_eq!(df_gen1[0].host, "Finance WS");
        assert_eq!(df_gen1[0].database, "DF_GL_Transform");
        assert_eq!(df_gen1[0].table, "fact_gl");
        assert_eq!(df_gen1[0].mode, "import (Dataflow)");

        // 6. Fabric Dataflow Gen2 (`PowerPlatform.Dataflows`) with GUIDs + E2E lineage graph build
        let df_gen2_m = r#"// データフロー Gen2
        let
            Source = PowerPlatform.Dataflows(null),
            Workspaces = Source{[Id="Workspaces"]}[Data],
            WS = Workspaces{[workspaceId="12345678-1234-1234-1234-1234567890ab"]}[Data],
            DF = WS{[dataflowId="abcdef12-3456-7890-abcd-ef1234567890"]}[Data],
            Ent = DF{[entity="dim_cost_centre", version=""]}[Data]
        in Ent"#;
        let schema = ModelSchema {
            database_name: "Exec_Composite_Model".into(),
            tables: vec![
                crate::models::ModelTable {
                    id: "t1".into(),
                    name: "Fact_GL".into(),
                    description: String::new(),
                    is_hidden: false,
                    data_category: String::new(),
                    is_private: false,
                },
                crate::models::ModelTable {
                    id: "t2".into(),
                    name: "Dim_Cost_Centre".into(),
                    description: String::new(),
                    is_hidden: false,
                    data_category: String::new(),
                    is_private: false,
                },
            ],
            columns: vec![],
            measures: vec![crate::models::ModelMeasure {
                id: "m1".into(),
                table_id: "t1".into(),
                table_name: "Fact_GL".into(),
                name: "Net Spend".into(),
                expression: "CALCULATE(SUM('Fact_GL'[Amount]), 'Dim_Cost_Centre'[Active] = TRUE())".into(),
                format_string: String::new(),
                display_folder: String::new(),
                is_hidden: false,
                description: String::new(),
            }],
            relationships: vec![],
            partitions: vec![
                crate::models::ModelPartition {
                    id: "p1".into(),
                    table_name: "Fact_GL".into(),
                    name: "Fact_GL".into(),
                    mode: "directQuery".into(),
                    state: "Ready".into(),
                    query_definition: "entityName: Fact_GL\nexpressionSource: 'DirectQuery to AS - Core_Finance'".into(),
                },
                crate::models::ModelPartition {
                    id: "p2".into(),
                    table_name: "Dim_Cost_Centre".into(),
                    name: "Dim_Cost_Centre".into(),
                    mode: "import".into(),
                    state: "Ready".into(),
                    query_definition: df_gen2_m.to_string(),
                },
            ],
            calculation_groups: vec![],
        };

        let graph = build_e2e_lineage(&schema, &shared, None, &[], &[], None, None, Some("Net Spend"));
        assert_eq!(graph.focus_node.as_deref(), Some("measure:Net Spend"));
        assert!(graph.nodes.iter().any(|n| n.id == "pbi_model:core_finance:fact_gl"
            && n.stage == "upstream_model"
            && n.subtitle == "POWER BI MODEL · Core_Finance (Finance Workspace)"));
        assert!(graph.nodes.iter().any(|n| n.id == "dataflow:abcdef12-3456-7890-abcd-ef1234567890:dim_cost_centre"
            && n.stage == "upstream_model"
            && n.subtitle.contains("DATAFLOW · abcdef12… (12345678…)")));
        assert!(graph.mermaid.contains("Upstream_Models[\"Upstream Models, Dataflows & Sheets\"]"));
        assert_eq!(graph.upstream_count, 4); // 2 model tables + 1 chained AS model + 1 Gen2 dataflow
    }

    #[test]
    fn chains_excel_workbooks_sharepoint_files_apis_saas_and_strips_url_secrets() {
        // 1. Excel Workbook via SharePoint.Files + Sheet/Table chaining
        let sp_excel_m = r#"let
            Source = SharePoint.Files("https://contoso.sharepoint.com/sites/Finance", [ApiVersion = 15]),
            File = Source{[Name="FY26_Budget.xlsx",#"Folder Path"="https://contoso.sharepoint.com/sites/Finance/Shared Documents/"]}[Content],
            WB = Excel.Workbook(File, null, true),
            Sheet = WB{[Item="Revenue_Plan",Kind="Sheet"]}[Data]
        in Sheet"#;
        let sp_refs = extract_partition_sources(sp_excel_m, "import", &HashMap::new());
        assert_eq!(sp_refs.len(), 1);
        assert_eq!(sp_refs[0].engine, "excel");
        assert_eq!(sp_refs[0].database, "FY26_Budget.xlsx");
        assert_eq!(sp_refs[0].schema, "SharePoint · Finance");
        assert_eq!(sp_refs[0].table, "Revenue_Plan");

        // 2. Multi-source partition joining Fabric SQL + Local Excel Workbook in ONE M query!
        let hybrid_m = r#"let
            SqlSrc = Sql.Database("ws.datawarehouse.fabric.microsoft.com", "GoldLH"),
            Actuals = SqlSrc{[Schema="gold",Item="vw_actuals"]}[Data],
            ExcelSrc = Excel.Workbook(File.Contents("C:\Finance\FY26_Budget.xlsx"), null, true),
            OpEx = ExcelSrc{[Item="tbl_OpEx",Kind="Table"]}[Data],
            Merged = Table.NestedJoin(Actuals, {"Acct"}, OpEx, {"Acct"}, "B", JoinKind.LeftOuter)
        in Merged"#;
        let hybrid = extract_partition_sources(hybrid_m, "import", &HashMap::new());
        assert!(hybrid.iter().any(|r| r.engine == "excel" && r.database == "FY26_Budget.xlsx" && r.table == "tbl_OpEx"));
        assert!(hybrid.iter().any(|r| r.engine == "fabric" && r.database == "GoldLH" && r.table == "vw_actuals"));

        // 3. ADLS Parquet + Web API with query-string secrets -> secrets MUST be stripped!
        let secret_adls = extract_partition_sources(
            r#"let
                Source = AzureStorage.DataLake("https://myacct.dfs.core.windows.net/gold/rates.parquet?sv=2024&sig=SUPER_SECRET_SAS"),
                P = Parquet.Document(Source)
            in P"#,
            "import",
            &HashMap::new(),
        );
        assert_eq!(secret_adls.len(), 1);
        assert_eq!(secret_adls[0].engine, "parquet");
        assert_eq!(secret_adls[0].table, "rates.parquet");
        assert!(!secret_adls[0].host.contains("SUPER_SECRET_SAS"));

        let api_refs = extract_partition_sources(
            r#"let
                Source = Web.Contents("https://user:pass@api.rba.gov.au/v1/fx_rates?api_key=TOP_SECRET")
            in Source"#,
            "import",
            &HashMap::new(),
        );
        assert_eq!(api_refs.len(), 1);
        assert_eq!(api_refs[0].engine, "web_api");
        assert_eq!(api_refs[0].database, "api.rba.gov.au");
        assert_eq!(api_refs[0].table, "/fx_rates");
        assert!(!api_refs[0].host.contains("TOP_SECRET"));
        assert!(!api_refs[0].host.contains("user:pass"));

        // 4. SharePoint List, OData, Dataverse, Salesforce, Enter Data
        let sp_list = extract_partition_sources(
            r#"let
                Source = SharePoint.Tables("https://contoso.sharepoint.com/sites/Ops"),
                L = Source{[Title="Cost Centres"]}[Items]
            in L"#,
            "import",
            &HashMap::new(),
        );
        assert!(sp_list.iter().any(|r| r.engine == "sharepoint" && r.table == "Cost Centres"));

        let odata = extract_partition_sources(
            r#"let
                Source = OData.Feed("https://api.businesscentral.dynamics.com/v2.0/prod/ODataV4"),
                GL = Source{[Name="G_LEntries"]}[Data]
            in GL"#,
            "import",
            &HashMap::new(),
        );
        assert!(odata.iter().any(|r| r.engine == "odata" && r.table == "G_LEntries"));

        let enter_data = extract_partition_sources(
            r#"let
                Source = Table.FromRows(Json.Document(Binary.Decompress(Binary.FromText("eJw=", BinaryEncoding.Base64), Compression.Deflate)))
            in Source"#,
            "import",
            &HashMap::new(),
        );
        assert_eq!(enter_data.len(), 1);
        assert_eq!(enter_data[0].engine, "enter_data");

        // 5. End-to-End Excel Workbook blast radius: FY26_Budget.xlsx -> 2 sheets -> 2 model tables -> 1 DAX measure!
        let schema = ModelSchema {
            database_name: "Budget_vs_Actuals".into(),
            tables: vec![
                crate::models::ModelTable {
                    id: "t1".into(),
                    name: "Fact_Revenue_Budget".into(),
                    description: String::new(),
                    is_hidden: false,
                    data_category: String::new(),
                    is_private: false,
                },
                crate::models::ModelTable {
                    id: "t2".into(),
                    name: "Fact_OpEx_Budget".into(),
                    description: String::new(),
                    is_hidden: false,
                    data_category: String::new(),
                    is_private: false,
                },
            ],
            columns: vec![],
            measures: vec![crate::models::ModelMeasure {
                id: "m1".into(),
                table_id: "t1".into(),
                table_name: "Fact_Revenue_Budget".into(),
                name: "Budget Net Margin".into(),
                expression: "SUM('Fact_Revenue_Budget'[Amt]) - SUM('Fact_OpEx_Budget'[Amt])".into(),
                format_string: String::new(),
                display_folder: String::new(),
                is_hidden: false,
                description: String::new(),
            }],
            relationships: vec![],
            partitions: vec![
                crate::models::ModelPartition {
                    id: "p1".into(),
                    table_name: "Fact_Revenue_Budget".into(),
                    name: "Fact_Revenue_Budget".into(),
                    mode: "import".into(),
                    state: "Ready".into(),
                    query_definition: sp_excel_m.to_string(),
                },
                crate::models::ModelPartition {
                    id: "p2".into(),
                    table_name: "Fact_OpEx_Budget".into(),
                    name: "Fact_OpEx_Budget".into(),
                    mode: "import".into(),
                    state: "Ready".into(),
                    query_definition: hybrid_m.to_string(),
                },
            ],
            calculation_groups: vec![],
        };

        // Focus on the single Excel workbook `FY26_Budget.xlsx` -> blasts out to BOTH sheets, BOTH tables, AND the DAX measure!
        let g = build_e2e_lineage(&schema, &HashMap::new(), None, &[], &[], None, None, Some("FY26_Budget.xlsx"));
        assert_eq!(g.focus_node.as_deref(), Some("excel_file:fy26_budget.xlsx"));
        assert!(g.nodes.iter().any(|n| n.id == "excel_sheet:fy26_budget.xlsx:revenue_plan" && n.stage == "upstream_model"));
        assert!(g.nodes.iter().any(|n| n.id == "excel_sheet:fy26_budget.xlsx:tbl_opex" && n.stage == "upstream_model"));
        assert!(g.nodes.iter().any(|n| n.id == "pbi_table:Fact_Revenue_Budget"));
        assert!(g.nodes.iter().any(|n| n.id == "pbi_table:Fact_OpEx_Budget"));
        assert!(g.nodes.iter().any(|n| n.id == "measure:Budget Net Margin"));
        assert_eq!(g.downstream_count, 5); // 2 Excel sheets + 2 model tables + 1 DAX measure
    }

    #[test]
    fn traces_all_models_in_workspace_from_single_shared_sql_view_without_collisions() {
        let make_model = |model_name: &str, measure_expr: &str| ModelSchema {
            database_name: model_name.into(),
            tables: vec![crate::models::ModelTable {
                id: "t1".into(),
                name: "dim_person".into(),
                description: String::new(),
                is_hidden: false,
                data_category: String::new(),
                is_private: false,
            }],
            columns: vec![],
            measures: vec![crate::models::ModelMeasure {
                id: "m1".into(),
                table_id: "t1".into(),
                table_name: "dim_person".into(),
                name: "Headcount".into(),
                expression: measure_expr.into(),
                format_string: String::new(),
                display_folder: String::new(),
                is_hidden: false,
                description: String::new(),
            }],
            relationships: vec![],
            partitions: vec![crate::models::ModelPartition {
                id: "p1".into(),
                table_name: "dim_person".into(),
                name: "dim_person".into(),
                mode: "Import".into(),
                state: "Ready".into(),
                query_definition: r#"let
                    Source = Sql.Database("ws.fabric.microsoft.com", "SilverLakehouse"),
                    T = Source{[Schema="hr",Item="vw_employee_summary"]}[Data]
                in T"#
                    .to_string(),
            }],
            calculation_groups: vec![],
        };

        let m1 = make_model("Finance_KPIs", "COUNTROWS('dim_person')");
        let m2 = make_model("Workforce_KPIs", "DISTINCTCOUNT('dim_person'[PersonKey])");
        let sql_nodes = vec![ExternalSqlNode {
            id: "hr.vw_employee_summary".into(),
            schema: "hr".into(),
            name: "vw_employee_summary".into(),
            kind: "VIEW".into(),
            engine: "fabric".into(),
            database: "SilverLakehouse".into(),
            columns: vec![],
            ddl: "CREATE VIEW hr.vw_employee_summary AS SELECT * FROM hr.dim_employee".into(),
        }];

        let g = build_e2e_lineage_multi(
            &[m1, m2],
            Some("Contoso Analytics"),
            &HashMap::new(),
            None,
            &sql_nodes,
            &[],
            Some("fabric".into()),
            Some("SilverLakehouse".into()),
            Some("hr.vw_employee_summary"),
        );

        assert_eq!(g.focus_node.as_deref(), Some("sql:hr.vw_employee_summary"));
        assert!(g.warnings.is_empty());
        assert!(g.nodes.iter().any(|n| n.id == "pbi_table:Finance_KPIs:dim_person"));
        assert!(g.nodes.iter().any(|n| n.id == "pbi_table:Workforce_KPIs:dim_person"));
        assert!(g.nodes.iter().any(|n| n.id == "measure:Finance_KPIs:Headcount" && n.subtitle == "Finance_KPIs · dim_person"));
        assert!(g.nodes.iter().any(|n| n.id == "measure:Workforce_KPIs:Headcount" && n.subtitle == "Workforce_KPIs · dim_person"));
        assert_eq!(g.downstream_count, 4); // 2 model tables + 2 measures across both models!
        assert!(g.title.contains("Contoso Analytics (2 models)"));

        // Focusing on a SQL view with an unrelated Semantic Model emits a clear warning!
        let unrelated = ModelSchema {
            database_name: "SurveyModel".into(),
            tables: vec![crate::models::ModelTable {
                id: "t99".into(),
                name: "Fact_Survey".into(),
                description: String::new(),
                is_hidden: false,
                data_category: String::new(),
                is_private: false,
            }],
            columns: vec![],
            measures: vec![],
            relationships: vec![],
            partitions: vec![],
            calculation_groups: vec![],
        };
        let no_match = build_e2e_lineage(
            &unrelated,
            &HashMap::new(),
            None,
            &sql_nodes,
            &[],
            Some("fabric".into()),
            Some("SilverLakehouse".into()),
            Some("hr.vw_employee_summary"),
        );
        assert!(
            no_match
                .warnings
                .iter()
                .any(|w| w.contains("No downstream Semantic Model tables, DAX measures, or Report visuals in 'SurveyModel' reference 'vw_employee_summary'")),
            "expected explicit no-downstream-model warning, got: {:?}",
            no_match.warnings
        );
    }

    #[test]
    fn parses_pbix_utf16le_visibility_roles_wireframe_exact_blast_radius_and_unused_audit() {
        use std::io::Write;
        // Build a realistic UTF-16LE Report/Layout JSON inside a synthetic .pbix ZIP archive
        let layout_json = serde_json::json!({
            "sections": [
                {
                    "name": "ReportSectionExec",
                    "displayName": "Executive Summary",
                    "width": 1280,
                    "height": 720,
                    "config": "{}",
                    "visualContainers": [
                        {
                            "x": 40.0, "y": 60.0, "width": 560.0, "height": 300.0,
                            "config": serde_json::json!({
                                "name": "vis_margin_trend",
                                "singleVisual": {
                                    "visualType": "lineClusteredColumnComboChart",
                                    "vcObjects": {
                                        "title": [{"properties": {"text": {"expr": {"Literal": {"Value": "'Revenue & Margin Trend'"}}}}}]
                                    },
                                    "projections": {
                                        "Y": [{"queryRef": "FactSales.Gross Margin %"}],
                                        "Tooltips": [{"queryRef": "FactSales.Net Revenue"}]
                                    },
                                    "prototypeQuery": {
                                        "From": [{"Name": "f", "Entity": "FactSales"}],
                                        "Select": [
                                            {"Name": "FactSales.Gross Margin %", "Measure": {"Expression": {"SourceRef": {"Source": "f"}}, "Property": "Gross Margin %"}},
                                            {"Name": "FactSales.Net Revenue", "Measure": {"Expression": {"SourceRef": {"Source": "f"}}, "Property": "Net Revenue"}}
                                        ]
                                    }
                                }
                            }).to_string()
                        },
                        {
                            "x": 640.0, "y": 60.0, "width": 560.0, "height": 300.0,
                            "config": serde_json::json!({
                                "name": "vis_unrelated_orders",
                                "singleVisual": {
                                    "visualType": "cardVisual",
                                    "display": {"mode": "hidden"},
                                    "vcObjects": {
                                        "title": [{"properties": {"text": {"expr": {"Literal": {"Value": "'Hidden Order Count Card'"}}}}}]
                                    },
                                    "prototypeQuery": {
                                        "From": [{"Name": "f", "Entity": "FactSales"}],
                                        "Select": [
                                            {"Name": "FactSales.Order Count", "Measure": {"Expression": {"SourceRef": {"Source": "f"}}, "Property": "Order Count"}}
                                        ]
                                    }
                                }
                            }).to_string()
                        }
                    ]
                },
                {
                    "name": "ReportSectionHiddenTooltip",
                    "displayName": "Margin Tooltip",
                    "width": 320,
                    "height": 240,
                    "config": "{\"visibility\":1,\"type\":1}",
                    "visualContainers": []
                }
            ]
        })
        .to_string();

        // Encode JSON as UTF-16LE (standard Power BI .pbix Report/Layout format)
        let mut utf16_bytes = Vec::with_capacity(layout_json.len() * 2);
        for u in layout_json.encode_utf16() {
            utf16_bytes.extend_from_slice(&u.to_le_bytes());
        }

        let mut zip_buf = Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut zip_buf);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("Report/Layout", opts).unwrap();
            zw.write_all(&utf16_bytes).unwrap();
            zw.finish().unwrap();
        }
        let rep = parse_pbix_bytes(&zip_buf.into_inner(), "Contoso_Board_Pack").unwrap();
        assert_eq!(rep.pages.len(), 2);
        assert_eq!(rep.pages[0].visibility, "Visible");
        assert_eq!(rep.pages[1].visibility, "Tooltip");
        assert_eq!(rep.visuals.len(), 2);
        assert!(!rep.visuals[0].is_hidden);
        assert!(rep.visuals[1].is_hidden);
        assert!(rep.visuals[0].measures.iter().any(|m| m.property == "Gross Margin %" && m.role == "Values/Axis"));
        assert!(rep.visuals[0].measures.iter().any(|m| m.property == "Net Revenue" && m.role == "Tooltip"));

        // Build schema with a used measure, a transitive helper measure, an unused measure, and an orphan column
        let schema = ModelSchema {
            database_name: "Contoso_Finance".into(),
            tables: vec![crate::models::ModelTable {
                id: "t1".into(),
                name: "FactSales".into(),
                description: String::new(),
                is_hidden: false,
                data_category: String::new(),
                is_private: false,
            }],
            columns: vec![
                crate::models::ModelColumn {
                    id: "c1".into(),
                    table_id: "t1".into(),
                    table_name: "FactSales".into(),
                    name: "Amount".into(),
                    data_type: "Double".into(),
                    is_hidden: false,
                    is_key: false,
                    is_available_in_mdx: true,
                    column_type: "Data".into(),
                    summarize_by: "Sum".into(),
                    format_string: String::new(),
                    display_folder: String::new(),
                    description: String::new(),
                    expression: String::new(),
                },
                crate::models::ModelColumn {
                    id: "c2".into(),
                    table_id: "t1".into(),
                    table_name: "FactSales".into(),
                    name: "Legacy_Orphan_Code".into(),
                    data_type: "String".into(),
                    is_hidden: false,
                    is_key: false,
                    is_available_in_mdx: true,
                    column_type: "Data".into(),
                    summarize_by: "None".into(),
                    format_string: String::new(),
                    display_folder: String::new(),
                    description: String::new(),
                    expression: String::new(),
                },
            ],
            measures: vec![
                crate::models::ModelMeasure {
                    id: "m1".into(),
                    table_id: "t1".into(),
                    table_name: "FactSales".into(),
                    name: "Base Revenue".into(),
                    expression: "SUM('FactSales'[Amount])".into(),
                    format_string: String::new(),
                    display_folder: String::new(),
                    description: String::new(),
                    is_hidden: true,
                },
                crate::models::ModelMeasure {
                    id: "m2".into(),
                    table_id: "t1".into(),
                    table_name: "FactSales".into(),
                    name: "Net Revenue".into(),
                    expression: "[Base Revenue] * 0.95".into(),
                    format_string: String::new(),
                    display_folder: String::new(),
                    description: String::new(),
                    is_hidden: false,
                },
                crate::models::ModelMeasure {
                    id: "m3".into(),
                    table_id: "t1".into(),
                    table_name: "FactSales".into(),
                    name: "Gross Margin %".into(),
                    expression: "DIVIDE([Net Revenue], [Base Revenue])".into(),
                    format_string: "0.0%".into(),
                    display_folder: String::new(),
                    description: String::new(),
                    is_hidden: false,
                },
                crate::models::ModelMeasure {
                    id: "m4".into(),
                    table_id: "t1".into(),
                    table_name: "FactSales".into(),
                    name: "Order Count".into(),
                    expression: "COUNTROWS('FactSales')".into(),
                    format_string: String::new(),
                    display_folder: String::new(),
                    description: String::new(),
                    is_hidden: false,
                },
                crate::models::ModelMeasure {
                    id: "m5".into(),
                    table_id: "t1".into(),
                    table_name: "FactSales".into(),
                    name: "Unused Legacy KPI".into(),
                    expression: "SUM('FactSales'[Amount]) * 2".into(),
                    format_string: String::new(),
                    display_folder: String::new(),
                    description: String::new(),
                    is_hidden: false,
                },
            ],
            relationships: vec![],
            partitions: vec![],
            calculation_groups: vec![],
        };

        // Focus strictly on [Gross Margin %] -> must highlight Executive Summary + Revenue & Margin Trend ONLY
        // and MUST NOT pull in the unrelated Hidden Order Count Card on the same page!
        let g = build_e2e_lineage_full(
            &[schema],
            None,
            &HashMap::new(),
            &[rep],
            &[],
            &[],
            &[],
            &[],
            None,
            None,
            Some("Gross Margin %"),
        );

        assert!(stage_order("dax_measure") < stage_order("report_page"));
        assert!(stage_order("report_page") < stage_order("report_visual"));
        assert!(g.nodes.iter().any(|n| n.stage == "report_page" && n.label == "Executive Summary"));
        assert!(g.nodes.iter().any(|n| n.stage == "report_visual" && n.label == "Revenue & Margin Trend"));
        assert!(
            !g.nodes.iter().any(|n| n.label == "Hidden Order Count Card"),
            "Focusing Gross Margin % must not leak unrelated sibling visuals on the same page!"
        );
        assert_eq!(g.report_pages.len(), 2);
        assert_eq!(g.report_pages[0].visuals.len(), 2);

        let audit = g.unused_audit.expect("unused audit should be computed");
        assert_eq!(audit.reports_scanned, 1);
        assert_eq!(audit.total_measures, 5);
        assert_eq!(audit.used_measures, 4); // Gross Margin %, Net Revenue, Base Revenue (transitive!), Order Count
        assert_eq!(audit.unused_measures.len(), 1);
        assert_eq!(audit.unused_measures[0].name, "Unused Legacy KPI");
        assert_eq!(audit.unused_columns.len(), 1);
        assert_eq!(audit.unused_columns[0].name, "Legacy_Orphan_Code");
    }

    #[test]
    fn column_level_e2e_lineage_traces_sql_to_view_to_m_rename_to_dax_to_visual() {
        let sql_nodes = vec![
            ExternalSqlNode {
                id: "dbo.fact_orders".into(),
                schema: "dbo".into(),
                name: "fact_orders".into(),
                kind: "TABLE".into(),
                engine: "fabric".into(),
                database: "ContosoDW".into(),
                columns: vec![
                    "PK order_id (bigint)".into(),
                    "net_amount (decimal)".into(),
                    "discount_amt (decimal)".into(),
                ],
                ddl: String::new(),
            },
            ExternalSqlNode {
                id: "dbo.vw_sales_kpi".into(),
                schema: "dbo".into(),
                name: "vw_sales_kpi".into(),
                kind: "VIEW".into(),
                engine: "fabric".into(),
                database: "ContosoDW".into(),
                columns: vec![
                    "order_id (bigint)".into(),
                    "revenue_usd (decimal)".into(),
                ],
                ddl: "CREATE VIEW dbo.vw_sales_kpi AS SELECT f.order_id, (f.net_amount - f.discount_amt) AS revenue_usd FROM dbo.fact_orders f".into(),
            },
        ];
        let sql_edges = vec![ExternalSqlEdge {
            from_id: "dbo.fact_orders".into(),
            to_id: "dbo.vw_sales_kpi".into(),
            kind: "view_ref".into(),
            label: "reads".into(),
        }];
        let schema = ModelSchema {
            database_name: "Contoso Sales".into(),
            tables: vec![crate::models::ModelTable {
                id: "t1".into(),
                name: "FactSales".into(),
                description: String::new(),
                is_hidden: false,
                is_private: false,
                data_category: String::new(),
            }],
            columns: vec![
                crate::models::ModelColumn {
                    id: "c1".into(),
                    table_id: "t1".into(),
                    table_name: "FactSales".into(),
                    name: "Net Revenue USD".into(),
                    data_type: "Decimal".into(),
                    is_hidden: false,
                    is_key: false,
                    is_available_in_mdx: true,
                    column_type: "Data".into(),
                    summarize_by: "Sum".into(),
                    format_string: String::new(),
                    display_folder: String::new(),
                    description: String::new(),
                    expression: String::new(),
                },
            ],
            measures: vec![
                crate::models::ModelMeasure {
                    id: "m1".into(),
                    table_id: "t1".into(),
                    table_name: "FactSales".into(),
                    name: "Total Revenue".into(),
                    expression: "SUM('FactSales'[Net Revenue USD])".into(),
                    format_string: String::new(),
                    display_folder: String::new(),
                    description: String::new(),
                    is_hidden: false,
                },
            ],
            relationships: vec![],
            partitions: vec![crate::models::ModelPartition {
                id: "p1".into(),
                table_name: "FactSales".into(),
                name: "FactSales".into(),
                mode: "Import".into(),
                state: "Ready".into(),
                query_definition: r#"let Source = Sql.Database("contoso.fabric.microsoft.com", "ContosoDW"), V = Source{[Schema="dbo",Item="vw_sales_kpi"]}[Data], Renamed = Table.RenameColumns(V, {{"revenue_usd", "Net Revenue USD"}}) in Renamed"#.into(),
            }],
            calculation_groups: vec![],
        };
        let rep = ParsedPbipReport {
            report_name: "Contoso Executive".into(),
            model_name: Some("Contoso Sales".into()),
            pages: vec![ReportPageInfo {
                page_id: "p1".into(),
                display_name: "Overview".into(),
                visibility: "Visible".into(),
                width: 1280.0,
                height: 720.0,
                page_filter_measures: vec![],
                page_filter_columns: vec![],
            }],
            visuals: vec![ReportVisualBinding {
                page_id: "p1".into(),
                page_name: "Overview".into(),
                visual_id: "v1".into(),
                visual_type: "card".into(),
                visual_title: "Revenue KPI".into(),
                is_hidden: false,
                x: 10.0,
                y: 10.0,
                width: 240.0,
                height: 120.0,
                measures: vec![ReportFieldBinding {
                    entity: "FactSales".into(),
                    property: "Total Revenue".into(),
                    role: "Values/Axis".into(),
                }],
                columns: vec![],
            }],
            report_filter_measures: vec![],
            report_filter_columns: vec![],
        };

        let g = build_e2e_lineage_v2(
            &[schema],
            None,
            &HashMap::new(),
            &[rep],
            &sql_nodes,
            &sql_edges,
            &[],
            &[],
            &[],
            Some("fabric".into()),
            Some("ContosoDW".into()),
            None,
        );

        assert!(
            g.column_lineage.iter().any(|e| {
                e.from_node_id == "sql:dbo.fact_orders"
                    && e.from_column.eq_ignore_ascii_case("net_amount")
                    && e.to_node_id == "sql:dbo.vw_sales_kpi"
                    && e.to_column.eq_ignore_ascii_case("revenue_usd")
            }),
            "Expected SQL Table -> View expression column edge, got: {:?}",
            g.column_lineage
        );
        assert!(
            g.column_lineage.iter().any(|e| {
                e.from_node_id == "sql:dbo.vw_sales_kpi"
                    && e.from_column.eq_ignore_ascii_case("revenue_usd")
                    && e.to_node_id == "pbi_table:FactSales"
                    && e.to_column == "Net Revenue USD"
                    && e.transform == "renamed"
            }),
            "Expected View -> Model renamed column edge, got: {:?}",
            g.column_lineage
        );
        assert!(
            g.column_lineage.iter().any(|e| {
                e.from_node_id == "pbi_table:FactSales"
                    && e.from_column == "Net Revenue USD"
                    && e.to_node_id == "measure:Total Revenue"
            }),
            "Expected Model Column -> DAX Measure edge"
        );
        assert!(
            g.column_lineage.iter().any(|e| {
                e.from_node_id == "measure:Total Revenue"
                    && e.to_node_id == "visual:p1:v1"
            }),
            "Expected DAX Measure -> Visual edge"
        );
    }

    #[test]
    fn sql_view_column_lineage_handles_utf8_ctes_top_n_and_m_brace_names() {
        let ddl = "CREATE VIEW dbo.vw_eur AS \
            WITH base AS (SELECT id, €_amount FROM dbo.fact_orders) \
            SELECT DISTINCT TOP (100) o.€_amount AS [Rev € — Net] FROM dbo.fact_orders o";
        let up = vec![(
            "sql:dbo.fact_orders",
            "dbo.fact_orders",
            vec!["id".to_string(), "€_amount".to_string()],
        )];
        let edges = extract_sql_view_column_lineage(ddl, &up, &["Rev € — Net".to_string()]);
        assert!(
            edges.iter().any(|(nid, sc, tc, _)| {
                nid == "sql:dbo.fact_orders" && sc == "€_amount" && tc == "Rev € — Net"
            }),
            "Expected UTF-8 CTE + TOP (100) projection, got: {:?}",
            edges
        );

        let m_expr = r#"let R = Table.RenameColumns(Source, {{"raw_col", "Sales {USD}"}}) in R"#;
        let renames = extract_m_column_renames(m_expr);
        assert_eq!(renames.get("sales {usd}").map(String::as_str), Some("raw_col"));
    }

    #[test]
    fn e2e_codex_p0_regressions_cte_parens_m_renames_multi_model_deep_chain_and_schema() {
        // 1. H08: CTE alias projection (both aliased `FROM base b` AND unaliased `FROM base`!)
        let cte_ddl = "CREATE VIEW dbo.vw_rev AS WITH base AS (SELECT s.amount AS net FROM dbo.sales s) SELECT b.net AS revenue FROM base b";
        let up = vec![("sql:dbo.sales", "dbo.sales", vec!["amount".to_string()])];
        let cte_edges = extract_sql_view_column_lineage(cte_ddl, &up, &["revenue".to_string()]);
        assert!(
            cte_edges.iter().any(|(nid, sc, tc, _)| nid == "sql:dbo.sales" && sc == "amount" && tc == "revenue"),
            "H08: Expected aliased CTE projection dbo.sales.amount -> revenue, got: {:?}",
            cte_edges
        );
        let unaliased_cte_ddl = "CREATE VIEW dbo.vw_rev2 AS WITH base AS (SELECT amount AS net FROM dbo.sales) SELECT net AS revenue FROM base";
        let unaliased_edges = extract_sql_view_column_lineage(unaliased_cte_ddl, &up, &["revenue".to_string()]);
        assert!(
            unaliased_edges.iter().any(|(nid, sc, tc, _)| nid == "sql:dbo.sales" && sc == "amount" && tc == "revenue"),
            "H08: Expected unaliased CTE projection dbo.sales.amount -> revenue, got: {:?}",
            unaliased_edges
        );

        // 2. H09: Columns containing parentheses (`Revenue (AUD)`, `Revenue (USD)`) must stay distinct!
        let meta = vec![
            "Revenue (AUD) (decimal) — Local currency".to_string(),
            "Revenue (USD) (decimal)".to_string(),
        ];
        let extracted = extract_column_names_from_metadata(&meta);
        assert_eq!(extracted, vec!["Revenue (AUD)", "Revenue (USD)"]);

        // 3. H10: Multi-step sequential M `Table.RenameColumns` composes transitively `raw -> mid -> final`
        let chained_m = r#"let
            S1 = Table.RenameColumns(Source, {{"raw_amt", "mid_amt"}}),
            S2 = Table.RenameColumns(S1, {{"mid_amt", "Final Amount"}})
        in S2"#;
        let chained = extract_m_column_renames(chained_m);
        assert_eq!(chained.get("final amount").map(String::as_str), Some("raw_amt"));
        assert!(!chained.contains_key("mid_amt"));

        // 4. H07: Multi-model Unused Audit scopes `[Revenue]` per model so Finance report never marks Sales `[Revenue]` as used
        use crate::models::{ModelColumn, ModelMeasure, ModelPartition, ModelTable};
        let mk_model = |name: &str, part_sql: &str| ModelSchema {
            database_name: name.to_string(),
            tables: vec![ModelTable {
                id: "t1".into(),
                name: "FactSales".into(),
                description: String::new(),
                is_hidden: false,
                data_category: String::new(),
                is_private: false,
            }],
            columns: vec![ModelColumn {
                id: "c1".into(),
                table_id: "t1".into(),
                table_name: "FactSales".into(),
                name: "Revenue (AUD)".into(),
                data_type: "decimal".into(),
                column_type: "Data".into(),
                expression: String::new(),
                format_string: String::new(),
                display_folder: String::new(),
                is_hidden: false,
                is_key: false,
                is_available_in_mdx: true,
                summarize_by: "Sum".into(),
                description: String::new(),
            }],
            measures: vec![ModelMeasure {
                id: "m1".into(),
                table_id: "t1".into(),
                table_name: "FactSales".into(),
                name: "Revenue".into(),
                expression: "SUM('FactSales'[Revenue (AUD)])".into(),
                format_string: String::new(),
                display_folder: String::new(),
                is_hidden: false,
                description: String::new(),
            }],
            partitions: vec![ModelPartition {
                id: "p1".into(),
                table_name: "FactSales".into(),
                name: "FactSales".into(),
                mode: "import".into(),
                query_definition: part_sql.to_string(),
                state: "Ready".into(),
            }],
            ..Default::default()
        };
        let fin_model = mk_model(
            "Finance",
            r#"let Source = Sql.Database("srv", "dw"), T = Source{[Schema="staging",Item="Orders"]}[Data] in T"#,
        );
        let sales_model = mk_model("Sales", "");
        let dbo_orders = ExternalSqlNode {
            id: "dw:dbo.orders".into(),
            engine: "sql_server".into(),
            database: "dw".into(),
            schema: "dbo".into(),
            name: "Orders".into(),
            kind: "TABLE".into(),
            ddl: String::new(),
            columns: vec!["Revenue (AUD) (decimal)".into()],
        };
        let fin_report = ParsedPbipReport {
            report_name: "Finance Board".into(),
            model_name: Some("Finance".into()),
            pages: vec![ReportPageInfo {
                page_id: "p1".into(),
                display_name: "Summary".into(),
                visibility: "Visible".into(),
                width: 1280.0,
                height: 720.0,
                page_filter_measures: vec![],
                page_filter_columns: vec![],
            }],
            visuals: vec![ReportVisualBinding {
                page_id: "p1".into(),
                page_name: "Summary".into(),
                visual_id: "v1".into(),
                visual_type: "card".into(),
                visual_title: "Revenue KPI".into(),
                is_hidden: false,
                x: 0.0,
                y: 0.0,
                width: 200.0,
                height: 100.0,
                measures: vec![ReportFieldBinding {
                    entity: "FactSales".into(),
                    property: "Revenue".into(),
                    role: "Values/Axis".into(),
                }],
                columns: vec![],
            }],
            report_filter_measures: vec![],
            report_filter_columns: vec![],
        };
        let g = build_e2e_lineage_v2(
            &[fin_model, sales_model],
            Some("WS"),
            &HashMap::new(),
            &[fin_report],
            &[dbo_orders],
            &[],
            &[],
            &[],
            &[],
            None,
            None,
            Some("Revenue"),
        );
        // H12: Ambiguous focus `"Revenue"` across 2 models must emit deterministic ambiguity warning
        assert!(
            g.warnings.iter().any(|w| w.contains("matched 2 nodes") && w.contains("deterministically focused")),
            "H12: Expected focus ambiguity warning, got: {:?}",
            g.warnings
        );
        // H06: Finance partition explicitly asked for `staging.Orders`, so it must NOT bind to `sql:dw:dbo.orders`!
        assert!(
            !g.edges.iter().any(|e| e.from_id == "sql:dw:dbo.orders" && e.to_id == "pbi_table:Finance:FactSales"),
            "H06: Explicit schema staging.Orders must NOT falsely bind to dbo.Orders"
        );
        // H07: Finance.[Revenue] is used, while Sales.[Revenue] remains unused!
        let audit = g.unused_audit.expect("unused audit present");
        assert!(
            !audit.unused_measures.iter().any(|u| u.model_name == "Finance" && u.name == "Revenue"),
            "H07: Finance.[Revenue] should be marked USED"
        );
        assert!(
            audit.unused_measures.iter().any(|u| u.model_name == "Sales" && u.name == "Revenue"),
            "H07: Sales.[Revenue] must remain UNUSED when only Finance report binds [Revenue]"
        );

        // 5. H11: Deep lineage > 14 hops (18-hop view chain) must reach hop 0 when focused on hop 18!
        let mut chain_nodes = Vec::new();
        let mut chain_edges = Vec::new();
        for i in 0..=18 {
            chain_nodes.push(ExternalSqlNode {
                id: format!("dw:dbo.t_{}", i),
                engine: "sql_server".into(),
                database: "dw".into(),
                schema: "dbo".into(),
                name: format!("t_{}", i),
                kind: if i == 0 { "TABLE" } else { "VIEW" }.into(),
                ddl: String::new(),
                columns: vec![],
            });
            if i > 0 {
                chain_edges.push(ExternalSqlEdge {
                    from_id: format!("dw:dbo.t_{}", i - 1),
                    to_id: format!("dw:dbo.t_{}", i),
                    kind: "view_reads".into(),
                    label: "reads".into(),
                });
            }
        }
        let deep = build_e2e_lineage_v2(
            &[],
            None,
            &HashMap::new(),
            &[],
            &chain_nodes,
            &chain_edges,
            &[],
            &[],
            &[],
            Some("sql_server".into()),
            Some("dw".into()),
            Some("sql:dw:dbo.t_18"),
        );
        assert!(
            deep.nodes.iter().any(|n| n.id == "sql:dw:dbo.t_0"),
            "H11: 18-hop deep chain must reach hop 0 without 14-hop cutoff (got {} nodes)",
            deep.nodes.len()
        );
    }

    #[test]
    fn codex_round2_regressions_h06_h07_h08_h09_h10_m03() {
        use crate::models::{ModelMeasure, ModelPartition, ModelTable};
        // H08: CTE column output list `WITH base(net) AS (SELECT amount FROM dbo.sales) SELECT b.net AS revenue FROM base b`
        let upstream = vec![("sql:dw:dbo.sales", "dbo.sales", vec!["amount".to_string()])];
        let ddl = "CREATE VIEW dbo.vw_rev AS WITH base(net) AS (SELECT amount FROM dbo.sales) SELECT b.net AS revenue FROM base b";
        let edges = extract_sql_view_column_lineage(ddl, &upstream, &["revenue".to_string()]);
        assert!(
            edges.iter().any(|(src, sc, dc, _)| src == "sql:dw:dbo.sales" && sc == "amount" && dc == "revenue"),
            "H08: CTE output column list must resolve amount -> revenue, got: {:?}",
            edges
        );

        // H09: Untyped `Revenue (AUD)` / `Revenue (USD)` and em-dash names must stay distinct
        let untyped = vec![
            "Revenue (AUD)".to_string(),
            "Revenue (USD)".to_string(),
            "Net — Gross".to_string(),
            "Net — Gross (decimal) — Total spread".to_string(),
        ];
        let cols = extract_column_names_from_metadata(&untyped);
        assert!(cols.contains(&"Revenue (AUD)".to_string()), "Lost (AUD): {:?}", cols);
        assert!(cols.contains(&"Revenue (USD)".to_string()), "Lost (USD): {:?}", cols);
        assert!(cols.contains(&"Net — Gross".to_string()), "Lost em-dash name: {:?}", cols);

        // H10: Independent M branches reading from Source must NOT merge into a fake chain!
        let branched_m = r#"
let
    Source = Sql.Database("srv", "dw"),
    A = Table.RenameColumns(Source, {{"raw", "mid"}}),
    B = Table.RenameColumns(Source, {{"mid", "final"}})
in
    B
"#;
        let renames = extract_m_column_renames(branched_m);
        assert_eq!(
            renames.get("final").map(String::as_str),
            Some("mid"),
            "H10: Independent branch B reads from Source so final must map to mid, NOT raw! Got: {:?}",
            renames
        );

        // Sequential branch MUST still resolve transitively
        let seq_m = r#"
let
    Source = Sql.Database("srv", "dw"),
    A = Table.RenameColumns(Source, {{"raw", "mid"}}),
    B = Table.RenameColumns(A, {{"mid", "final"}})
in
    B
"#;
        let seq_renames = extract_m_column_renames(seq_m);
        assert_eq!(seq_renames.get("final").map(String::as_str), Some("raw"));

        // H06: Explicit `dbo.Orders` must NOT match `archive.Orders` when `dbo.Orders` is absent
        let archive_only = ExternalSqlNode {
            id: "dw:archive.orders".into(),
            engine: "sql_server".into(),
            database: "dw".into(),
            schema: "archive".into(),
            name: "Orders".into(),
            kind: "TABLE".into(),
            ddl: String::new(),
            columns: vec!["Amount (decimal)".into()],
        };
        let mut model_dbo = ModelSchema::default();
        model_dbo.database_name = "Sales".into();
        model_dbo.tables.push(ModelTable {
            id: "t1".into(),
            name: "Orders".into(),
            is_hidden: false,
            description: String::new(),
            data_category: String::new(),
            is_private: false,
        });
        model_dbo.partitions.push(ModelPartition {
            id: "p1".into(),
            table_name: "Orders".into(),
            name: "Orders".into(),
            mode: "import".into(),
            query_definition: r#"let Source = Sql.Database("srv", "dw"), T = Source{[Schema="dbo",Item="Orders"]}[Data] in T"#.into(),
            state: "Ready".into(),
        });
        let g_dbo = build_e2e_lineage_v2(
            &[model_dbo],
            None,
            &HashMap::new(),
            &[],
            &[archive_only],
            &[],
            &[],
            &[],
            &[],
            None,
            None,
            None,
        );
        assert!(
            !g_dbo.edges.iter().any(|e| e.from_id == "sql:dw:archive.orders" && e.to_id == "pbi_table:Sales:Orders"),
            "H06: Explicit dbo.Orders must NOT bind to archive.Orders"
        );

        // H07: Duplicate model names across workspaces (`WS1 / Revenue` vs `WS2 / Revenue`) must not collide via bare `Revenue`
        let mk_ws_model = |full_name: &str| ModelSchema {
            database_name: full_name.into(),
            tables: vec![ModelTable {
                id: "t1".into(),
                name: "Fact".into(),
                is_hidden: false,
                description: String::new(),
                data_category: String::new(),
                is_private: false,
            }],
            measures: vec![ModelMeasure {
                id: "m1".into(),
                table_id: "t1".into(),
                table_name: "Fact".into(),
                name: "Sales".into(),
                expression: "SUM(Fact[A])".into(),
                format_string: String::new(),
                display_folder: String::new(),
                is_hidden: false,
                description: String::new(),
            }],
            ..Default::default()
        };
        let ws1 = mk_ws_model("WS1 / Revenue");
        let ws2 = mk_ws_model("WS2 / Revenue");
        let bare_rep = ParsedPbipReport {
            report_name: "Bare Report".into(),
            model_name: Some("Revenue".into()),
            pages: vec![],
            visuals: vec![],
            report_filter_measures: vec![ReportFieldBinding {
                entity: "Fact".into(),
                property: "Sales".into(),
                role: "Report Filter".into(),
            }],
            report_filter_columns: vec![],
        };
        let g_dup = build_e2e_lineage_v2(
            &[ws1, ws2],
            None,
            &HashMap::new(),
            &[bare_rep],
            &[],
            &[],
            &[],
            &[],
            &[],
            None,
            None,
            None,
        );
        let audit_dup = g_dup.unused_audit.expect("audit present");
        // Neither WS1 nor WS2 should have Sales falsely marked unused/used from an ambiguous bare key
        assert_eq!(audit_dup.used_measures, 0, "Ambiguous bare model name must not mark either workspace used");
    }

    #[test]
    fn h06_explicit_default_schemas_and_db_qualified_table_and_column_paths() {
        use crate::models::{ModelPartition, ModelTable};

        // Catalog has archive.Orders in `dw`, archive.Orders in `pg`, and dbo.Orders in `dw_a` (with an ID omitting `dw_a:`).
        let sql_nodes = vec![
            ExternalSqlNode {
                id: "dw:archive.orders".into(),
                engine: "fabric".into(),
                database: "dw".into(),
                schema: "archive".into(),
                name: "Orders".into(),
                kind: "TABLE".into(),
                ddl: String::new(),
                columns: vec!["amount (decimal)".into()],
            },
            ExternalSqlNode {
                id: "pg:archive.orders".into(),
                engine: "postgres".into(),
                database: "pg".into(),
                schema: "archive".into(),
                name: "Orders".into(),
                kind: "TABLE".into(),
                ddl: String::new(),
                columns: vec!["amount (decimal)".into()],
            },
            ExternalSqlNode {
                id: "dbo.orders".into(),
                engine: "fabric".into(),
                database: "dw_a".into(),
                schema: "dbo".into(),
                name: "Orders".into(),
                kind: "TABLE".into(),
                ddl: String::new(),
                columns: vec!["amount (decimal)".into()],
            },
        ];

        let upstream_nodes = vec![
            ExternalUpstreamNode {
                id: "src:fabric_copy:ext_orders".into(),
                stage: "source_system".into(),
                label: "ERP Orders".into(),
                subtitle: "External".into(),
                engine: "fabric".into(),
                detail_code: String::new(),
                description: String::new(),
                metadata: vec![],
            },
            ExternalUpstreamNode {
                id: "code:fabric_copy:copy_dbo".into(),
                stage: "upstream_code".into(),
                label: "Copy dbo Orders".into(),
                subtitle: "Copy Job".into(),
                engine: "fabric".into(),
                detail_code: String::new(),
                description: String::new(),
                metadata: vec![],
            },
            ExternalUpstreamNode {
                id: "code:fabric_nb:read_dbo".into(),
                stage: "upstream_code".into(),
                label: "Read dbo Orders".into(),
                subtitle: "Notebook".into(),
                engine: "fabric".into(),
                detail_code: String::new(),
                description: String::new(),
                metadata: vec![],
            },
            ExternalUpstreamNode {
                id: "code:fabric_copy:copy_public".into(),
                stage: "upstream_code".into(),
                label: "Copy public Orders".into(),
                subtitle: "Copy Job".into(),
                engine: "postgres".into(),
                detail_code: String::new(),
                description: String::new(),
                metadata: vec![],
            },
            ExternalUpstreamNode {
                id: "code:fabric_nb:read_public".into(),
                stage: "upstream_code".into(),
                label: "Read public Orders".into(),
                subtitle: "Notebook".into(),
                engine: "postgres".into(),
                detail_code: String::new(),
                description: String::new(),
                metadata: vec![],
            },
            ExternalUpstreamNode {
                id: "code:fabric_nb:read_pg_dbo_only".into(),
                stage: "upstream_code".into(),
                label: "Read pg dbo Orders".into(),
                subtitle: "Notebook".into(),
                engine: "postgres".into(),
                detail_code: String::new(),
                description: String::new(),
                metadata: vec![],
            },
            ExternalUpstreamNode {
                id: "code:fabric_nb:read_archive_vs_dbo".into(),
                stage: "upstream_code".into(),
                label: "Read staging Orders".into(),
                subtitle: "Notebook".into(),
                engine: "fabric".into(),
                detail_code: String::new(),
                description: String::new(),
                metadata: vec![],
            },
            ExternalUpstreamNode {
                id: "code:fabric_copy:copy_other_db".into(),
                stage: "upstream_code".into(),
                label: "Copy dw_b dbo Orders".into(),
                subtitle: "Copy Job".into(),
                engine: "fabric".into(),
                detail_code: String::new(),
                description: String::new(),
                metadata: vec![],
            },
            ExternalUpstreamNode {
                id: "code:fabric_nb:read_other_db_bare".into(),
                stage: "upstream_code".into(),
                label: "Read dw_c Orders".into(),
                subtitle: "Notebook".into(),
                engine: "fabric".into(),
                detail_code: String::new(),
                description: String::new(),
                metadata: vec![],
            },
        ];

        let upstream_edges = vec![
            // Explicit `dbo` write + read in `dw` (where only `dw:archive.orders` exists)
            ExternalUpstreamEdge {
                from_id: "code:fabric_copy:copy_dbo".into(),
                to_id: String::new(),
                edge_type: "code_writes_table".into(),
                label: "writes".into(),
                target_db: "dw".into(),
                target_schema: "dbo".into(),
                target_table: "Orders".into(),
            },
            ExternalUpstreamEdge {
                from_id: String::new(),
                to_id: "code:fabric_nb:read_dbo".into(),
                edge_type: "code_reads_table".into(),
                label: "reads".into(),
                target_db: "dw".into(),
                target_schema: "dbo".into(),
                target_table: "Orders".into(),
            },
            // Explicit `public` write + read in `pg` (where only `pg:archive.orders` exists)
            ExternalUpstreamEdge {
                from_id: "code:fabric_copy:copy_public".into(),
                to_id: String::new(),
                edge_type: "code_writes_table".into(),
                label: "writes".into(),
                target_db: "pg".into(),
                target_schema: "public".into(),
                target_table: "Orders".into(),
            },
            ExternalUpstreamEdge {
                from_id: String::new(),
                to_id: "code:fabric_nb:read_public".into(),
                edge_type: "code_reads_table".into(),
                label: "reads".into(),
                target_db: "".into(),
                target_schema: "".into(),
                target_table: "pg.public.Orders".into(),
            },
            // Standalone READ with explicit `dbo` in `pg` (no write synthesized it; only `pg:archive.orders` & `pg:public.orders` exist)
            ExternalUpstreamEdge {
                from_id: String::new(),
                to_id: "code:fabric_nb:read_pg_dbo_only".into(),
                edge_type: "code_reads_table".into(),
                label: "reads".into(),
                target_db: "pg".into(),
                target_schema: "dbo".into(),
                target_table: "Orders".into(),
            },
            // Explicit non-default `staging` in `dw_a` must NOT bind to `dw_a`'s `dbo.Orders`
            ExternalUpstreamEdge {
                from_id: String::new(),
                to_id: "code:fabric_nb:read_archive_vs_dbo".into(),
                edge_type: "code_reads_table".into(),
                label: "reads".into(),
                target_db: "dw_a".into(),
                target_schema: "staging".into(),
                target_table: "Orders".into(),
            },
            // Explicit database `dw_b` must NOT bind to `dw_a`'s `dbo.Orders` (even though `dw_a`'s ID omits `dw_a:`)
            ExternalUpstreamEdge {
                from_id: "code:fabric_copy:copy_other_db".into(),
                to_id: String::new(),
                edge_type: "code_writes_table".into(),
                label: "writes".into(),
                target_db: "dw_b".into(),
                target_schema: "dbo".into(),
                target_table: "Orders".into(),
            },
            // Explicit database `dw_c` without schema must NOT fall back to `dw_a` / `dw` / `pg`
            ExternalUpstreamEdge {
                from_id: String::new(),
                to_id: "code:fabric_nb:read_other_db_bare".into(),
                edge_type: "code_reads_table".into(),
                label: "reads".into(),
                target_db: "dw_c".into(),
                target_schema: String::new(),
                target_table: "Orders".into(),
            },
        ];

        // Column-level paths:
        // 1) Copy job external source -> synthesized `dw.dbo.Orders` (must NOT attach to `dw:archive.orders`)
        // 2) Dotted qualified `pg.public.Orders` -> `dw_b.dbo.Orders` (must attach to exact DB+schema nodes)
        // 3) Missing `dw_missing.dbo.Orders` -> `dw_a.dbo.Orders` (must NOT resolve `dw_missing` to `dw_a` or `dw`)
        // 4) Missing `dw.public.Orders` -> `dw.dbo.Orders` (must NOT resolve `dw.public.Orders` to `dw:archive.orders`)
        let external_col_edges = vec![
            ExternalColumnLineageEdge {
                source_db: String::new(),
                source_schema: String::new(),
                source_table: "src:fabric_copy:ext_orders".into(),
                source_column: "src_amt".into(),
                target_db: "dw".into(),
                target_schema: "dbo".into(),
                target_table: "Orders".into(),
                target_column: "amount".into(),
                transform: "Fabric Copy".into(),
            },
            ExternalColumnLineageEdge {
                source_db: String::new(),
                source_schema: String::new(),
                source_table: "pg.public.Orders".into(),
                source_column: "pg_amt".into(),
                target_db: String::new(),
                target_schema: String::new(),
                target_table: "dw_b.dbo.Orders".into(),
                target_column: "dw_b_amt".into(),
                transform: "runtime".into(),
            },
            ExternalColumnLineageEdge {
                source_db: "dw_missing".into(),
                source_schema: "dbo".into(),
                source_table: "Orders".into(),
                source_column: "ghost_col".into(),
                target_db: "dw_a".into(),
                target_schema: "dbo".into(),
                target_table: "Orders".into(),
                target_column: "amount".into(),
                transform: "runtime".into(),
            },
            ExternalColumnLineageEdge {
                source_db: "dw".into(),
                source_schema: "public".into(),
                source_table: "Orders".into(),
                source_column: "pub_ghost".into(),
                target_db: "dw".into(),
                target_schema: "dbo".into(),
                target_table: "Orders".into(),
                target_column: "amount".into(),
                transform: "runtime".into(),
            },
        ];

        // Partition targeting `dw_x.dbo.Orders` must NOT cross-bind to `dw_a`'s `dbo.Orders`
        let mut model = ModelSchema::default();
        model.database_name = "Sales".into();
        model.tables.push(ModelTable {
            id: "t1".into(),
            name: "OrdersOtherDb".into(),
            is_hidden: false,
            description: String::new(),
            data_category: String::new(),
            is_private: false,
        });
        model.partitions.push(ModelPartition {
            id: "p1".into(),
            table_name: "OrdersOtherDb".into(),
            name: "OrdersOtherDb".into(),
            mode: "import".into(),
            query_definition: r#"let Source = Sql.Database("srv", "dw_x"), T = Source{[Schema="dbo",Item="Orders"]}[Data] in T"#.into(),
            state: "Ready".into(),
        });

        let g = build_e2e_lineage_v2(
            &[model],
            None,
            &HashMap::new(),
            &[],
            &sql_nodes,
            &[],
            &upstream_nodes,
            &upstream_edges,
            &external_col_edges,
            None,
            None,
            None,
        );

        // 1) Explicit `dbo.Orders` write/read in `dw` must target `sql:dw:dbo.orders` and NEVER `sql:dw:archive.orders`
        assert!(
            g.edges.iter().any(|e| e.from_id == "code:fabric_copy:copy_dbo" && e.to_id == "sql:dw:dbo.orders"),
            "Expected explicit dbo.Orders write -> sql:dw:dbo.orders, got: {:?}",
            g.edges
        );
        assert!(
            !g.edges.iter().any(|e| e.from_id == "code:fabric_copy:copy_dbo" && e.to_id == "sql:dw:archive.orders"),
            "Explicit dbo.Orders write must NOT bind to sql:dw:archive.orders"
        );
        assert!(
            g.edges.iter().any(|e| e.from_id == "sql:dw:dbo.orders" && e.to_id == "code:fabric_nb:read_dbo"),
            "Expected explicit dbo.Orders read from sql:dw:dbo.orders, got: {:?}",
            g.edges
        );
        assert!(
            !g.edges.iter().any(|e| e.from_id == "sql:dw:archive.orders" && e.to_id == "code:fabric_nb:read_dbo"),
            "Explicit dbo.Orders read must NOT bind to sql:dw:archive.orders"
        );

        // 2) Explicit `public.Orders` write/read in `pg` must target `sql:pg:public.orders` and NEVER `sql:pg:archive.orders`
        assert!(
            g.edges.iter().any(|e| e.from_id == "code:fabric_copy:copy_public" && e.to_id == "sql:pg:public.orders"),
            "Expected explicit public.Orders write -> sql:pg:public.orders, got: {:?}",
            g.edges
        );
        assert!(
            g.edges.iter().any(|e| e.from_id == "sql:pg:public.orders" && e.to_id == "code:fabric_nb:read_public"),
            "Expected dotted pg.public.Orders read from sql:pg:public.orders, got: {:?}",
            g.edges
        );
        assert!(
            !g.edges.iter().any(|e| {
                e.edge_type != "sql_inferred"
                    && (e.to_id == "sql:pg:archive.orders" || e.from_id == "sql:pg:archive.orders")
            }),
            "Explicit public.Orders / dbo.Orders edges must NOT touch sql:pg:archive.orders, got: {:?}",
            g.edges
        );
        assert!(
            g.edges.iter().any(|e| e.from_id == "sql:pg:dbo.orders" && e.to_id == "code:fabric_nb:read_pg_dbo_only"),
            "Expected standalone explicit dbo.Orders read in pg -> sql:pg:dbo.orders, got: {:?}",
            g.edges
        );
        assert!(
            !g.edges.iter().any(|e| e.from_id == "sql:pg:public.orders" && e.to_id == "code:fabric_nb:read_pg_dbo_only"),
            "Explicit pg.dbo.Orders read must NOT bind to sql:pg:public.orders"
        );

        // 3) Explicit `staging` in `dw_a` must NOT bind to `dw_a`'s `dbo.Orders`
        assert!(
            g.edges.iter().any(|e| e.from_id == "sql:dw_a:staging.orders" && e.to_id == "code:fabric_nb:read_archive_vs_dbo"),
            "Expected explicit staging.Orders read from sql:dw_a:staging.orders, got: {:?}",
            g.edges
        );
        assert!(
            !g.edges.iter().any(|e| e.from_id == "sql:dbo.orders" && e.to_id == "code:fabric_nb:read_archive_vs_dbo"),
            "Explicit staging.Orders must NOT bind to dw_a's dbo.Orders"
        );

        // 4) Explicit database boundaries (`dw_b`, `dw_c`, `dw_x`) must NOT cross-bind to `dw_a`
        assert!(
            g.edges.iter().any(|e| e.from_id == "code:fabric_copy:copy_other_db" && e.to_id == "sql:dw_b:dbo.orders"),
            "Expected dw_b.dbo.Orders write -> sql:dw_b:dbo.orders, got: {:?}",
            g.edges
        );
        assert!(
            !g.edges.iter().any(|e| e.from_id == "code:fabric_copy:copy_other_db" && e.to_id == "sql:dbo.orders"),
            "Explicit dw_b.dbo.Orders must NOT cross-bind to dw_a's sql:dbo.orders"
        );
        assert!(
            g.edges.iter().any(|e| e.from_id == "sql:dw_c:orders" && e.to_id == "code:fabric_nb:read_other_db_bare"),
            "Expected dw_c.Orders read from sql:dw_c:orders, got: {:?}",
            g.edges
        );
        assert!(
            g.edges.iter().any(|e| e.from_id == "sql:dw_x:dbo.orders" && e.to_id == "pbi_table:OrdersOtherDb"),
            "Expected partition dw_x.dbo.Orders -> sql:dw_x:dbo.orders, got: {:?}",
            g.edges
        );
        assert!(
            !g.edges.iter().any(|e| e.from_id == "sql:dbo.orders" && e.to_id == "pbi_table:OrdersOtherDb"),
            "Partition dw_x.dbo.Orders must NOT cross-bind to dw_a's sql:dbo.orders"
        );

        // 5) Column-level paths respect explicit default schemas (`dbo`, `public`) and database boundaries
        assert!(
            g.column_lineage.iter().any(|c| {
                c.from_node_id == "src:fabric_copy:ext_orders"
                    && c.from_column == "src_amt"
                    && c.to_node_id == "sql:dw:dbo.orders"
                    && c.to_column == "amount"
            }),
            "Expected Copy Job column edge -> sql:dw:dbo.orders, got: {:?}",
            g.column_lineage
        );
        assert!(
            g.column_lineage.iter().any(|c| {
                c.from_node_id == "sql:pg:public.orders"
                    && c.from_column == "pg_amt"
                    && c.to_node_id == "sql:dw_b:dbo.orders"
                    && c.to_column == "dw_b_amt"
            }),
            "Expected dotted pg.public.Orders -> dw_b.dbo.Orders column edge, got: {:?}",
            g.column_lineage
        );
        assert!(
            !g.column_lineage.iter().any(|c| {
                c.from_node_id == "sql:dw:archive.orders"
                    || c.to_node_id == "sql:dw:archive.orders"
                    || c.from_node_id == "sql:pg:archive.orders"
                    || c.to_node_id == "sql:pg:archive.orders"
                    || c.from_column == "ghost_col"
                    || c.from_column == "pub_ghost"
            }),
            "Column lineage must NOT cross-bind to archive.orders or wrong database, got: {:?}",
            g.column_lineage
        );
    }
}
