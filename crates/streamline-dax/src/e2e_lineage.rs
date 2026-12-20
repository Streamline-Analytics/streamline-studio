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
    E2eLineageEdge, E2eLineageGraph, E2eLineageNode, ExternalSqlEdge, ExternalSqlNode,
    ModelSchema,
};
use crate::safety::validate_tmdl_input_path;
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

const MAX_REPORT_FILES: usize = 512;
const MAX_REPORT_VISITED_DIRS: usize = 1024;
const MAX_REPORT_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_TOTAL_REPORT_BYTES: u64 = 48 * 1024 * 1024;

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

/// Visual field binding parsed from a PBIP `.Report` folder.
#[derive(Debug, Clone)]
pub struct ReportVisualBinding {
    pub page_id: String,
    pub page_name: String,
    pub visual_id: String,
    pub visual_type: String,
    pub visual_title: String,
    /// `(table_entity, measure_name)`
    pub measures: Vec<(String, String)>,
    /// `(table_entity, column_name)`
    pub columns: Vec<(String, String)>,
}

/// Parsed Power BI `.Report` metadata.
#[derive(Debug, Clone, Default)]
pub struct ParsedPbipReport {
    pub report_name: String,
    pub pages: Vec<(String, String)>, // (page_id, display_name)
    pub visuals: Vec<ReportVisualBinding>,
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
                host = h.clone();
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

/// Discover and parse a PBIP Power BI `.Report` directory (auto-detects sibling `*.Report`
/// next to a `.pbip` file, PBIP root folder, or `*.SemanticModel` folder).
pub fn discover_and_parse_pbip_report(path: &Path) -> Result<Option<ParsedPbipReport>, String> {
    validate_tmdl_input_path(path)?;
    let Some(report_dir) = resolve_report_dir(path) else {
        return Ok(None);
    };
    parse_report_dir(&report_dir).map(Some)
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
        pages: Vec::new(),
        visuals: Vec::new(),
    };

    // 1. Modern PBIR format: `<report>/definition/pages/<page_id>/page.json` + `visuals/<vid>/visual.json`
    let pbir_def = report_dir.join("definition");
    let def_safe = std::fs::symlink_metadata(&pbir_def)
        .map(|m| !m.file_type().is_symlink() && m.is_dir())
        .unwrap_or(false);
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
        let mut page_name = page_id.clone();

        let page_json = pdir.join("page.json");
        if page_json.is_file() {
            if let Ok(raw) = read_json_file_bounded(&page_json) {
                total_bytes = total_bytes.saturating_add(raw.len() as u64);
                files_read += 1;
                if total_bytes > MAX_TOTAL_REPORT_BYTES {
                    break;
                }
                if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                    if let Some(dn) = v.get("displayName").and_then(|x| x.as_str()) {
                        if !dn.trim().is_empty() {
                            page_name = dn.trim().to_string();
                        }
                    }
                }
            }
        }
        out.pages.push((page_id.clone(), page_name.clone()));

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
            let visual_id = v
                .get("name")
                .and_then(|x| x.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| {
                    vdir.file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("visual")
                        .to_string()
                });
            let visual_type = v
                .pointer("/visual/visualType")
                .and_then(|x| x.as_str())
                .unwrap_or("visual")
                .to_string();
            let visual_title = extract_pbir_visual_title(&v).unwrap_or_default();

            let mut measures = Vec::new();
            let mut columns = Vec::new();
            let mut seen_m = HashSet::new();
            let mut seen_c = HashSet::new();
            let alias_map: HashMap<String, String> = HashMap::new();
            collect_visual_fields_recursive(
                &v,
                &alias_map,
                &mut measures,
                &mut columns,
                &mut seen_m,
                &mut seen_c,
                0,
            );
            if !measures.is_empty() || !columns.is_empty() {
                out.visuals.push(ReportVisualBinding {
                    page_id: page_id.clone(),
                    page_name: page_name.clone(),
                    visual_id,
                    visual_type,
                    visual_title,
                    measures,
                    columns,
                });
            }
        }
    }
    Ok(())
}

fn parse_classic_report_json(root: &Value, out: &mut ParsedPbipReport) {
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
        out.pages.push((page_id.clone(), page_name.clone()));

        let Some(vcs) = sec.get("visualContainers").and_then(|v| v.as_array()) else {
            continue;
        };
        for (v_idx, vc) in vcs.iter().enumerate() {
            let cfg_val: Value = match vc.get("config") {
                Some(Value::String(s)) => serde_json::from_str(s).unwrap_or(Value::Null),
                Some(v) => v.clone(),
                None => Value::Null,
            };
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

            let mut measures = Vec::new();
            let mut columns = Vec::new();
            let mut seen_m = HashSet::new();
            let mut seen_c = HashSet::new();
            collect_visual_fields_recursive(
                &cfg_val,
                &alias_map,
                &mut measures,
                &mut columns,
                &mut seen_m,
                &mut seen_c,
                0,
            );
            if let Some(Value::String(flt_str)) = vc.get("filters") {
                if let Ok(flt_val) = serde_json::from_str::<Value>(flt_str) {
                    collect_visual_fields_recursive(
                        &flt_val,
                        &alias_map,
                        &mut measures,
                        &mut columns,
                        &mut seen_m,
                        &mut seen_c,
                        0,
                    );
                }
            }
            if !measures.is_empty() || !columns.is_empty() {
                out.visuals.push(ReportVisualBinding {
                    page_id: page_id.clone(),
                    page_name: page_name.clone(),
                    visual_id,
                    visual_type,
                    visual_title,
                    measures,
                    columns,
                });
            }
        }
    }
}

fn collect_visual_fields_recursive(
    val: &Value,
    alias_map: &HashMap<String, String>,
    measures: &mut Vec<(String, String)>,
    columns: &mut Vec<(String, String)>,
    seen_m: &mut HashSet<(String, String)>,
    seen_c: &mut HashSet<(String, String)>,
    depth: usize,
) {
    if depth > 24 {
        return;
    }
    match val {
        Value::Object(map) => {
            if let Some(m_obj) = map.get("Measure").and_then(|v| v.as_object()) {
                if let Some((ent, prop)) = extract_entity_property(m_obj, alias_map) {
                    let key = (ent.to_ascii_lowercase(), prop.to_ascii_lowercase());
                    if seen_m.insert(key) {
                        measures.push((ent, prop));
                    }
                }
            }
            if let Some(c_obj) = map.get("Column").and_then(|v| v.as_object()) {
                if let Some((ent, prop)) = extract_entity_property(c_obj, alias_map) {
                    let key = (ent.to_ascii_lowercase(), prop.to_ascii_lowercase());
                    if seen_c.insert(key) {
                        columns.push((ent, prop));
                    }
                }
            }
            for child in map.values() {
                collect_visual_fields_recursive(
                    child,
                    alias_map,
                    measures,
                    columns,
                    seen_m,
                    seen_c,
                    depth + 1,
                );
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_visual_fields_recursive(
                    item,
                    alias_map,
                    measures,
                    columns,
                    seen_m,
                    seen_c,
                    depth + 1,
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

    for idx in 0..tokens.len().saturating_sub(1) {
        if tokens[idx + 1].eq_ignore_ascii_case("AS")
            && idx > 0
            && (tokens[idx - 1].eq_ignore_ascii_case("WITH")
                || tokens[idx - 1].eq_ignore_ascii_case("RECURSIVE"))
        {
            let name = tokens[idx]
                .trim_matches(|c: char| matches!(c, '[' | ']' | '"' | '`'))
                .to_ascii_lowercase();
            if !name.is_empty() {
                ctes.insert(name);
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
    let mut warnings: Vec<String> = Vec::new();

    let mut add_edge = |from_id: String, to_id: String, edge_type: &str, label: String| {
        if from_id == to_id || from_id.is_empty() || to_id.is_empty() {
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
    let mut sql_lookup_db_schema_name: HashMap<String, String> = HashMap::new(); // db.schema.name -> node_id
    let mut sql_lookup_db_name: HashMap<String, String> = HashMap::new(); // db.name -> node_id
    let mut sql_lookup_full: HashMap<String, String> = HashMap::new(); // schema.name -> node_id
    let mut sql_lookup_name: HashMap<String, String> = HashMap::new(); // bare name -> node_id
    let mut sql_lookup_norm: HashMap<String, String> = HashMap::new(); // normalized alnum -> node_id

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
                subtitle,
                engine: sn.engine.clone(),
                role: "model".to_string(),
                depth: 0,
                upstream_count: 0,
                downstream_count: 0,
                detail_code: sn.ddl.clone(),
                description: String::new(),
                metadata: sn.columns.clone(),
            },
        );
        let db_low = sn.database.to_ascii_lowercase();
        let sch_low = sn.schema.to_ascii_lowercase();
        let name_low = sn.name.to_ascii_lowercase();
        if !db_low.is_empty() && !sch_low.is_empty() {
            sql_lookup_db_schema_name.insert(format!("{}.{}.{}", db_low, sch_low, name_low), nid.clone());
        }
        if !db_low.is_empty() {
            sql_lookup_db_name
                .entry(format!("{}.{}", db_low, name_low))
                .or_insert_with(|| nid.clone());
        }
        if !sch_low.is_empty() {
            sql_lookup_full
                .entry(format!("{}.{}", sch_low, name_low))
                .or_insert_with(|| nid.clone());
        }
        sql_lookup_name
            .entry(name_low)
            .or_insert_with(|| nid.clone());
        let norm = normalize_ident(&sn.name);
        if !norm.is_empty() {
            sql_lookup_norm.entry(norm).or_insert_with(|| nid.clone());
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

    // Cross-Database / Cross-Workspace 3-Part SQL View Stitching!
    // e.g. Gold Lakehouse view reading `[SilverLakehouse].[silver].[vw_gl]` -> `[BronzeLakehouse].[dbo].[gl_entries]`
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

            let matched = if !rdb_low.is_empty() {
                (!rsch_low.is_empty())
                    .then(|| sql_lookup_db_schema_name.get(&format!("{}.{}.{}", rdb_low, rsch_low, rtbl_low)).cloned())
                    .flatten()
                    .or_else(|| sql_lookup_db_name.get(&format!("{}.{}", rdb_low, rtbl_low)).cloned())
            } else if !sn.database.is_empty() {
                // 2-part same-DB reference: strictly scope to the view's own database to avoid false cross-workspace edges
                let own_db = sn.database.to_ascii_lowercase();
                (!rsch_low.is_empty())
                    .then(|| sql_lookup_db_schema_name.get(&format!("{}.{}.{}", own_db, rsch_low, rtbl_low)).cloned())
                    .flatten()
                    .or_else(|| sql_lookup_db_name.get(&format!("{}.{}", own_db, rtbl_low)).cloned())
            } else {
                (!rsch_low.is_empty())
                    .then(|| sql_lookup_full.get(&format!("{}.{}", rsch_low, rtbl_low)).cloned())
                    .flatten()
            };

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
                });
                add_edge(ext_nid, view_nid.clone(), "sql_lineage", format!("cross-db ({})", ref_db));
            }
        }
    }

    // Ordered Medallion Cross-Lakehouse Table Stitching (e.g. Bronze -> SilverLakehouse_Prod -> Gold):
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
        let mut by_rank_schema_name: HashMap<(usize, String), String> = HashMap::new();
        let mut by_rank_name: HashMap<(usize, String), String> = HashMap::new();
        let mut by_rank_norm: HashMap<(usize, String), String> = HashMap::new();
        let mut by_rank_stem: HashMap<(usize, String), String> = HashMap::new();

        for sn in sql_nodes {
            let dl = sn.database.trim().to_ascii_lowercase();
            let Some(&rank) = db_order_rank.get(&dl) else { continue };
            let nid = format!("sql:{}", sn.id);
            let sch_low = sn.schema.to_ascii_lowercase();
            let name_low = sn.name.to_ascii_lowercase();
            if !sch_low.is_empty() {
                by_rank_schema_name
                    .entry((rank, format!("{}.{}", sch_low, name_low)))
                    .or_insert_with(|| nid.clone());
            }
            by_rank_name
                .entry((rank, name_low))
                .or_insert_with(|| nid.clone());
            let norm = normalize_ident(&sn.name);
            if !norm.is_empty() {
                by_rank_norm
                    .entry((rank, norm))
                    .or_insert_with(|| nid.clone());
            }
            let stem = medallion_core_stem(&sn.name);
            if stem.len() >= 4 {
                by_rank_stem
                    .entry((rank, stem))
                    .or_insert_with(|| nid.clone());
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
                let matched = (!sch_low.is_empty())
                    .then(|| by_rank_schema_name.get(&(up_rank, format!("{}.{}", sch_low, name_low))).cloned())
                    .flatten()
                    .or_else(|| by_rank_name.get(&(up_rank, name_low.clone())).cloned())
                    .or_else(|| (!norm.is_empty()).then(|| by_rank_norm.get(&(up_rank, norm.clone())).cloned()).flatten())
                    .or_else(|| (stem.len() >= 4).then(|| by_rank_stem.get(&(up_rank, stem.clone())).cloned()).flatten());

                if let Some(up_nid) = matched {
                    if up_nid != down_nid {
                        add_edge(up_nid, down_nid.clone(), "sql_lineage", "lakehouse flow".to_string());
                        break;
                    }
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // Stage 3 & 4: Semantic Model Tables, Partitions & DAX Measures (Single or All Models in Workspace!)
    // -------------------------------------------------------------------------
    let mut global_pbi_table_lookup: HashMap<String, String> = HashMap::new();
    let mut global_measure_lookup: HashMap<String, String> = HashMap::new();
    let mut attached_sql_matches = 0usize;

    for schema in schemas {
        let model_name = schema.database_name.as_str();
        let mut cols_by_table: HashMap<String, Vec<String>> = HashMap::new();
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
                },
            );

            let mut matched_any_sql = false;
            for p in &parts {
                let srcs = extract_partition_sources(&p.query_definition, &p.mode, shared_expressions);
                for src in srcs {
                    let db_low = src.database.to_ascii_lowercase();
                    let sch_low = src.schema.to_ascii_lowercase();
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
                        });
                        add_edge(ext_id, tid.clone(), "partition_source", src.mode.clone());
                        matched_any_sql = true;
                        continue;
                    }

                    let src_norm = normalize_ident(&src.table);
                    let existing_sql_id = (!db_low.is_empty() && !sch_low.is_empty())
                        .then(|| sql_lookup_db_schema_name.get(&format!("{}.{}.{}", db_low, sch_low, tbl_low)).cloned())
                        .flatten()
                        .or_else(|| {
                            (!db_low.is_empty())
                                .then(|| sql_lookup_db_name.get(&format!("{}.{}", db_low, tbl_low)).cloned())
                                .flatten()
                        })
                        .or_else(|| {
                            (!sch_low.is_empty())
                                .then(|| sql_lookup_full.get(&format!("{}.{}", sch_low, tbl_low)).cloned())
                                .flatten()
                        })
                        .or_else(|| sql_lookup_name.get(&tbl_low).cloned())
                        .or_else(|| (!src_norm.is_empty()).then(|| sql_lookup_norm.get(&src_norm).cloned()).flatten());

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
                        let sid = format!("sql:{}", synth_key);
                        let looks_like_view = src.table.to_ascii_lowercase().starts_with("vw_")
                            || src.table.to_ascii_lowercase().starts_with("v_");
                        nodes_by_id.entry(sid.clone()).or_insert_with(|| E2eLineageNode {
                            id: sid.clone(),
                            stage: if looks_like_view {
                                "sql_view".to_string()
                            } else {
                                "sql_table".to_string()
                            },
                            label: src.table.clone(),
                            subtitle: format!(
                                "{}{}",
                                src.engine.to_uppercase(),
                                if !src.database.is_empty() {
                                    format!(" · {}", src.database)
                                } else if !src.schema.is_empty() {
                                    format!(" · {}", src.schema)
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
                                format!("-- Source Host: {}\n-- Database: {}\n-- Object: {}", src.host, src.database, synth_key)
                            } else {
                                String::new()
                            },
                            description: String::new(),
                            metadata: vec![format!("Mode: {}", src.mode)],
                        });
                        sid
                    };
                    add_edge(sql_node_id, tid.clone(), "partition_source", src.mode.clone());
                    matched_any_sql = true;
                }
            }

            // Fallback name-stitching when a live SQL Warehouse/Lakehouse connection is attached
            // and the Power BI workspace is Pro/REST-only (where TMSCHEMA_PARTITIONS isn't exposed).
            if !matched_any_sql && !sql_nodes.is_empty() {
                let tnorm = normalize_ident(&t.name);
                if let Some(eid) = sql_lookup_name
                    .get(&tlow)
                    .or_else(|| (!tnorm.is_empty()).then(|| sql_lookup_norm.get(&tnorm)).flatten())
                {
                    add_edge(eid.clone(), tid.clone(), "partition_source", "matched by name".to_string());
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
                },
            );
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
                if let Some(target_mid) = measure_lookup.get(&ref_low) {
                    if target_mid != &mid {
                        add_edge(target_mid.clone(), mid.clone(), "measure_dep", "uses".to_string());
                        continue;
                    }
                }
                if let Some(tbl) = tbl_opt {
                    if let Some(pbi_tid) = pbi_table_lookup.get(&tbl.to_ascii_lowercase()) {
                        add_edge(pbi_tid.clone(), mid.clone(), "table_measure", ref_name);
                    }
                }
            }
            // Also catch bare table-only DAX refs like `COUNTROWS('dim_person')`, `ALL(Dim_Date)`, `FILTER('Fact', ...)`
            for pbi_tid in extract_dax_bare_table_refs(&m.expression, &pbi_table_lookup) {
                add_edge(pbi_tid, mid.clone(), "table_measure", "table ref".to_string());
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
    // Stage 5 & 6: Power BI Report Visuals & Report Pages (PBIP .Report)
    // -------------------------------------------------------------------------
    let report_name = report.map(|r| r.report_name.clone());
    if let Some(rep) = report {
        for (pid, pname) in &rep.pages {
            let page_nid = format!("page:{}", pid);
            nodes_by_id.insert(
                page_nid.clone(),
                E2eLineageNode {
                    id: page_nid,
                    stage: "report_page".to_string(),
                    label: pname.clone(),
                    subtitle: format!("Report Page · {}", rep.report_name),
                    engine: "pbip_report".to_string(),
                    role: "model".to_string(),
                    depth: 0,
                    upstream_count: 0,
                    downstream_count: 0,
                    detail_code: String::new(),
                    description: String::new(),
                    metadata: vec![format!("Page ID: {}", pid)],
                },
            );
        }

        for vis in &rep.visuals {
            let vis_nid = format!("visual:{}:{}", vis.page_id, vis.visual_id);
            let page_nid = format!("page:{}", vis.page_id);
            let display_title = if !vis.visual_title.is_empty() {
                vis.visual_title.clone()
            } else if let Some((_, first_m)) = vis.measures.first() {
                format!("{} · {}", pretty_visual_type(&vis.visual_type), first_m)
            } else if let Some((t, c)) = vis.columns.first() {
                format!("{} · {}[{}]", pretty_visual_type(&vis.visual_type), t, c)
            } else {
                pretty_visual_type(&vis.visual_type)
            };

            let mut binding_lines = Vec::new();
            for (ent, mname) in &vis.measures {
                binding_lines.push(format!("Measure: '{}'[{}]", ent, mname));
            }
            for (ent, cname) in &vis.columns {
                binding_lines.push(format!("Column:  '{}'[{}]", ent, cname));
            }

            nodes_by_id.insert(
                vis_nid.clone(),
                E2eLineageNode {
                    id: vis_nid.clone(),
                    stage: "report_visual".to_string(),
                    label: display_title,
                    subtitle: format!("{} · {}", pretty_visual_type(&vis.visual_type), vis.page_name),
                    engine: "pbip_report".to_string(),
                    role: "model".to_string(),
                    depth: 0,
                    upstream_count: 0,
                    downstream_count: 0,
                    detail_code: binding_lines.join("\n"),
                    description: String::new(),
                    metadata: vec![
                        format!("Visual Type: {}", vis.visual_type),
                        format!("Page: {}", vis.page_name),
                        format!("Measures: {}", vis.measures.len()),
                        format!("Columns: {}", vis.columns.len()),
                    ],
                },
            );

            for (ent, mname) in &vis.measures {
                if let Some(mid) = measure_lookup.get(&mname.to_ascii_lowercase()) {
                    add_edge(mid.clone(), vis_nid.clone(), "visual_binding", "displays".to_string());
                } else if let Some(tid) = pbi_table_lookup.get(&ent.to_ascii_lowercase()) {
                    add_edge(tid.clone(), vis_nid.clone(), "visual_binding", mname.clone());
                }
            }
            for (ent, cname) in &vis.columns {
                if let Some(tid) = pbi_table_lookup.get(&ent.to_ascii_lowercase()) {
                    add_edge(tid.clone(), vis_nid.clone(), "visual_binding", cname.clone());
                }
            }

            if nodes_by_id.contains_key(&page_nid) {
                add_edge(vis_nid, page_nid, "page_contains", "on page".to_string());
            }
        }
    }

    // Compute upstream/downstream adjacency for counts and focus blast-radius
    let mut adj_out: HashMap<String, Vec<String>> = HashMap::new();
    let mut adj_in: HashMap<String, Vec<String>> = HashMap::new();
    for e in &edges {
        if e.edge_type == "sql_fk" {
            continue;
        }
        adj_out.entry(e.from_id.clone()).or_default().push(e.to_id.clone());
        adj_in.entry(e.to_id.clone()).or_default().push(e.from_id.clone());
    }
    for (nid, node) in nodes_by_id.iter_mut() {
        node.upstream_count = adj_in.get(nid).map_or(0, |v| v.len());
        node.downstream_count = adj_out.get(nid).map_or(0, |v| v.len());
    }

    let total_nodes = nodes_by_id.len();
    let mut upstream_count = 0usize;
    let mut downstream_count = 0usize;

    // Resolve optional focus node (by exact id, label, bare name, or measure name)
    let requested_focus = focus_node.map(|s| s.trim()).filter(|s| !s.is_empty());
    let resolved_focus = requested_focus
        .and_then(|needle| {
            let nl = needle.to_ascii_lowercase();
            let nb = nl.trim_start_matches('[').trim_end_matches(']');
            nodes_by_id
                .values()
                .find(|n| n.id.to_ascii_lowercase() == nl)
                .or_else(|| {
                    nodes_by_id.values().find(|n| {
                        let lbl = n.label.to_ascii_lowercase();
                        let lbl_b = lbl.trim_start_matches('[').trim_end_matches(']');
                        lbl == nl || lbl_b == nb || n.id.to_ascii_lowercase().ends_with(&format!(":{}", nb))
                    })
                })
                .map(|n| n.id.clone())
        });
    if let Some(req) = requested_focus {
        if resolved_focus.is_none() {
            warnings.push(format!(
                "Focus target '{}' was not found in the attached workspaces — showing full overview instead.",
                req
            ));
        }
    }

    let (final_nodes, final_edges): (Vec<E2eLineageNode>, Vec<E2eLineageEdge>) =
        if let Some(ref fid) = resolved_focus {
            // Bidirectional BFS from focus across ALL 6 layers!
            let mut up_depth: HashMap<String, i32> = HashMap::new();
            let mut down_depth: HashMap<String, i32> = HashMap::new();

            let mut q: VecDeque<(String, i32)> = VecDeque::new();
            q.push_back((fid.clone(), 0));
            while let Some((cur, d)) = q.pop_front() {
                if d >= 12 {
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

            q.push_back((fid.clone(), 0));
            while let Some((cur, d)) = q.pop_front() {
                if d >= 12 {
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
            }

            let mut keep: HashSet<String> = HashSet::new();
            keep.insert(fid.clone());
            keep.extend(up_depth.keys().cloned());
            keep.extend(down_depth.keys().cloned());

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
            // Unfocused full cross-stack overview: prioritize connected cross-layer nodes (capped to 180)
            let mut all: Vec<E2eLineageNode> = nodes_by_id.into_values().collect();
            all.sort_by(|a, b| {
                let da = a.upstream_count + a.downstream_count;
                let db = b.upstream_count + b.downstream_count;
                db.cmp(&da)
                    .then_with(|| stage_order(&a.stage).cmp(&stage_order(&b.stage)))
                    .then_with(|| a.label.to_ascii_lowercase().cmp(&b.label.to_ascii_lowercase()))
            });
            if all.len() > 180 {
                all.truncate(180);
            }
            let keep: HashSet<String> = all.iter().map(|n| n.id.clone()).collect();
            let out_edges: Vec<E2eLineageEdge> = edges
                .into_iter()
                .filter(|e| keep.contains(&e.from_id) && keep.contains(&e.to_id))
                .collect();
            (all, out_edges)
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
        } else if !has_model_attached && report.is_none() && focus_is_sql {
            warnings.push(
                "SQL-only trace (no Semantic Model or PBIP .Report attached).".to_string(),
            );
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
        warnings,
        mermaid,
    }
}

fn stage_order(stage: &str) -> u8 {
    match stage {
        "sql_table" => 0,
        "sql_view" => 1,
        "upstream_model" => 2,
        "pbi_table" => 3,
        "dax_measure" => 4,
        "report_visual" => 5,
        "report_page" => 6,
        _ => 7,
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
        ("sql_table", "SQL_Sources", "External Sources & Tables"),
        ("sql_view", "SQL_Views", "SQL Views"),
        ("upstream_model", "Upstream_Models", "Upstream Models, Dataflows & Sheets"),
        ("pbi_table", "Semantic_Tables", "Semantic Model Tables"),
        ("dax_measure", "DAX_Measures", "DAX Measures"),
        ("report_visual", "Report_Visuals", "Power BI Visuals"),
        ("report_page", "Report_Pages", "Report Pages"),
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
        if let (Some(a), Some(b)) = (id_map.get(&e.from_id), id_map.get(&e.to_id)) {
            if e.edge_type == "sql_fk" {
                out.push_str(&format!("  {} -.-> {}\n", a, b));
            } else {
                out.push_str(&format!("  {} --> {}\n", a, b));
            }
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
                database = Sql.Database("xyz.datawarehouse.fabric.microsoft.com", "SilverLakehouse_Prod")
            in database"#
                .to_string(),
        );

        let dl = extract_partition_sources(
            "entityName: fact_board_bs\nschemaName: dbo\nexpressionSource: DatabaseQuery",
            "DirectLake",
            &shared,
        );
        assert_eq!(dl.len(), 1);
        assert_eq!(dl[0].engine, "fabric");
        assert_eq!(dl[0].database, "SilverLakehouse_Prod");
        assert_eq!(dl[0].schema, "dbo");
        assert_eq!(dl[0].table, "fact_board_bs");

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
            tables_dir.join("fact_board_bs.tmdl"),
            r#"table fact_board_bs
	column signed_amount
		dataType: double

	measure 'Closing Balance' = SUM('fact_board_bs'[signed_amount])
	measure 'Assets to Equity' = DIVIDE([Closing Balance], 100)

	partition fact_board_bs = entity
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
                        {"field": {"Measure": {"Expression": {"SourceRef": {"Entity": "fact_board_bs"}}, "Property": "Assets to Equity"}}}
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
        assert!(graph.nodes.iter().any(|n| n.stage == "pbi_table" && n.label == "fact_board_bs"));
        assert!(graph.nodes.iter().any(|n| n.stage == "dax_measure" && n.label == "[Closing Balance]"));
        assert!(graph.nodes.iter().any(|n| n.stage == "dax_measure" && n.label == "[Assets to Equity]"));
        assert!(graph.nodes.iter().any(|n| n.stage == "report_visual" && n.label == "Assets to Equity KPI"));
        assert!(graph.nodes.iter().any(|n| n.stage == "report_page" && n.label == "Executive Summary"));
        assert!(graph.downstream_count >= 6);
        assert!(graph.mermaid.contains("flowchart LR"));

        let _ = std::fs::remove_dir_all(&dir);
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
}
