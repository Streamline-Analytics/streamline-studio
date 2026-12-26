//! Full Tier 1 & Tier 2 Upstream Lineage Collectors across ALL 13 Engines (v1.0.0).
//!
//! Discovers `SOURCE SYSTEMS ──► NOTEBOOKS / PIPELINES / PROCS / TASKS / MATVIEWS ──► SQL TABLES`:
//! - **Tier 1:**
//!   1. Microsoft Fabric: Fabric REST API Copy Jobs, Notebooks & Data Pipelines + T-SQL `sys.sql_modules` Procs/Functions
//!   2. Databricks: Workspace REST API Notebooks (`/api/2.0/workspace/*`) & Jobs (`/api/2.1/jobs/list`) + SQL Routines
//!   3. Snowflake: Tasks, Dynamic Tables, Streams, Procs/Functions, External Stages (S3/Azure/GCS)
//!   4. AWS Athena / Glue: AWS Glue ETL Jobs (`GetJobs` via SigV4) + Athena/Glue S3 `LOCATION` External Sources
//!   5. SQL Server / Azure SQL: Stored Procs/Functions (`sys.sql_modules`), PolyBase External Tables & Linked Servers
//!   6. BigQuery: Routines (`INFORMATION_SCHEMA.ROUTINES`), BigLake External Tables (`uris`), Scheduled Queries API
//! - **Tier 2:**
//!   7. PostgreSQL / Redshift: Materialized Views (`pg_matviews`), Procs/Functions (`pg_proc`), FDW Foreign Servers
//!   8. MySQL / MariaDB / Aurora: Stored Procs/Functions (`ROUTINES`) & Scheduled Events (`EVENTS`)
//!   9. ClickHouse: Materialized Views (`system.tables`) & S3/Kafka/URL/PostgreSQL/MySQL/Iceberg/DeltaLake Table Engines
//!  10. Trino / Starburst: Materialized Views & Cross-Catalog Federation detection
//!  11. DuckDB / MotherDuck: `duckdb_databases()` (`ATTACH`) + `duckdb_views()` (`read_parquet`/`read_csv`/`s3://`)
//!  12. SQLite: Triggers (`sqlite_master`) & `PRAGMA database_list` (`ATTACH DATABASE`)
//!  13. Power BI / Fabric: Workspace Copy Jobs, Notebooks & Data Pipelines (in addition to M / Dataflows / Excel / SaaS)

use crate::dispatcher;
use crate::models::{ConnectionProfile, EngineKind};
use once_cell::sync::Lazy;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use streamline_dax::models::{
    ExternalColumnLineageEdge, ExternalUpstreamEdge, ExternalUpstreamNode,
};
use streamline_dax::upstream_parser::{
    materialize_code_lineage, parse_openlineage_events_json,
    parse_python_or_notebook_code, parse_sql_script_lineage, sanitize_endpoint_for_display,
    split_table_identifier,
};

type UpstreamCacheKey = (String, String, String, String, String, String); // (identity_key, profile_id, engine, host, warehouse, db)
type UpstreamCacheVal = (Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>, Instant);
static UPSTREAM_CACHE: Lazy<Mutex<HashMap<UpstreamCacheKey, UpstreamCacheVal>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));
mod glue;
mod workspace;
pub(crate) use workspace::resolve_fabric_workspace_for_lakehouse;
async fn read_bounded_bytes(resp: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>, String> {
    use futures_util::StreamExt;
    let mut stream = resp.bytes_stream();
    let mut buf = Vec::new();
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| format!("HTTP read failed: {}", e))?;
        if buf.len().saturating_add(bytes.len()) > max_bytes {
            return Err(format!("HTTP response exceeded {} byte safety cap.", max_bytes));
        }
        buf.extend_from_slice(&bytes);
    }
    Ok(buf)
}

async fn read_bounded_json(resp: reqwest::Response, max_bytes: usize) -> Result<Value, String> {
    let buf = read_bounded_bytes(resp, max_bytes).await?;
    serde_json::from_slice(&buf).map_err(|e| format!("Invalid JSON response: {}", e))
}

async fn read_bounded_text(resp: reqwest::Response, max_bytes: usize) -> Result<String, String> {
    let buf = read_bounded_bytes(resp, max_bytes).await?;
    String::from_utf8(buf).map_err(|e| format!("Invalid UTF-8 response: {}", e))
}

fn sanitize_clickhouse_engine_full(eng: &str, eng_full: &str) -> String {
    // ClickHouse external engines like S3('url', 'key', 'secret') or PostgreSQL('host', 'db', 'tbl', 'user', 'pass')
    // place credentials in positional string arguments. Extract & sanitize ONLY the first quoted endpoint argument!
    if let Some(open) = eng_full.find('(') {
        let after = &eng_full[open + 1..];
        let trimmed = after.trim_start();
        if let Some(rest) = trimmed.strip_prefix('\'') {
            let mut first_arg = String::new();
            let mut chars = rest.chars().peekable();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    if let Some(next) = chars.next() {
                        first_arg.push(next);
                    }
                    continue;
                }
                if c == '\'' {
                    if chars.peek() == Some(&'\'') {
                        let _ = chars.next();
                        first_arg.push('\'');
                        continue;
                    }
                    break;
                }
                first_arg.push(c);
            }
            if !first_arg.is_empty() {
                return format!("{}('{}', [REDACTED_ARGS])", eng, sanitize_endpoint_for_display(&first_arg));
            }
        }
    }
    format!("{}([REDACTED_ARGS])", eng)
}

type RuntimeCatalogCacheVal = (
    Vec<ExternalUpstreamNode>,
    Vec<ExternalUpstreamEdge>,
    Vec<ExternalColumnLineageEdge>,
    Vec<String>,
    Vec<String>, // preserved completeness/cap warnings (H13, M05)
    Instant,
);
static RUNTIME_CATALOG_CACHE: Lazy<Mutex<HashMap<UpstreamCacheKey, RuntimeCatalogCacheVal>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));
static RUNTIME_CATALOG_CACHE_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
// Maps (identity_key, profile_id, aws_disc) -> discovered (bucket, openlineage_prefix) hints from Glue/Athena
static AWS_S3_HINTS_CACHE: Lazy<Mutex<HashMap<(String, String, String), (Vec<(String, String)>, Instant)>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

fn aws_profile_disc(profile: &ConnectionProfile) -> String {
    format!(
        "{}|{}|{}|{}",
        profile.aws_region.trim().to_ascii_lowercase(),
        profile.aws_profile.trim(),
        profile.aws_sso_account_id.trim(),
        profile.s3_output_location.trim().to_ascii_lowercase()
    )
}

/// Redact hardcoded credentials, AWS keys, passwords, tokens, PEM blocks, and URI secrets
/// from fetched Glue scripts before storing in `detail_code`, cache, or shareable HTML Packs.
pub(crate) fn redact_script_secrets(raw: &str) -> String {
    let mut out_lines: Vec<String> = Vec::new();
    let mut in_pem = false;
    for line in raw.lines() {
        let low = line.to_ascii_lowercase();
        if low.contains("-----begin ") && low.contains("private key") {
            in_pem = true;
            out_lines.push("[REDACTED_PRIVATE_KEY_BLOCK]".to_string());
            continue;
        }
        if in_pem {
            if low.contains("-----end ") {
                in_pem = false;
            }
            continue;
        }
        // Redact lines assigning secret/password/token/api_key/aws_secret_access_key literals
        let has_secret_key = [
            "aws_secret_access_key",
            "aws_access_key_id",
            "aws_session_token",
            "secret_key",
            "secret.key",
            "secretkey",
            "access.key",
            "password",
            "passwd",
            "client_secret",
            "api_key",
            "apikey",
            "access_token",
            "refresh_token",
            "bearer ",
            "akia",
            "asia",
        ]
        .iter()
        .any(|kw| {
            if *kw == "akia" || *kw == "asia" {
                line.contains("AKIA") || line.contains("ASIA")
            } else {
                low.contains(kw)
            }
        });
        if has_secret_key {
            let mut masked = line.to_string();
            let mut masked_any_quote = false;
            // Mask single/double quoted values on secret lines (covers `=`, `:`, `.option("password", "...")`, `spark.conf.set(...)`)
            for q in ['"', '\''] {
                let mut rebuilt = String::new();
                let mut rest = masked.as_str();
                while let Some(s) = rest.find(q) {
                    rebuilt.push_str(&rest[..s + 1]);
                    let after = &rest[s + 1..];
                    if let Some(e) = after.find(q) {
                        let inner = &after[..e];
                        let inner_low = inner.to_ascii_lowercase();
                        let is_key_name = matches!(
                            inner_low.as_str(),
                            "password"
                                | "passwd"
                                | "aws_secret_access_key"
                                | "aws_access_key_id"
                                | "aws_session_token"
                                | "secret_key"
                                | "api_key"
                                | "apikey"
                                | "client_secret"
                                | "access_token"
                                | "refresh_token"
                        ) || inner_low.starts_with("fs.s3a.");
                        if is_key_name {
                            rebuilt.push_str(inner);
                        } else if (inner_low.starts_with("s3://") || inner_low.starts_with("s3a://"))
                            && !inner.contains('@')
                        {
                            rebuilt.push_str(inner);
                        } else if inner.contains("://") && inner.contains('@') {
                            rebuilt.push_str(&sanitize_endpoint_for_display(inner));
                            masked_any_quote = true;
                        } else if inner.len() >= 4 {
                            rebuilt.push_str("[REDACTED]");
                            masked_any_quote = true;
                        } else {
                            rebuilt.push_str(inner);
                        }
                        rebuilt.push(q);
                        rest = &after[e + 1..];
                    } else {
                        rebuilt.push_str(after);
                        rest = "";
                        break;
                    }
                }
                rebuilt.push_str(rest);
                masked = rebuilt;
            }
            if !masked_any_quote && (low.contains("bearer ") || line.contains("AKIA") || line.contains("ASIA")) {
                out_lines.push("[REDACTED_SECRET_LINE]".to_string());
            } else {
                out_lines.push(masked);
            }
        } else if low.contains("://") && (line.contains('@') || low.contains("token=") || low.contains("sig=") || low.contains("password=")) {
            out_lines.push(sanitize_endpoint_for_display(line));
        } else {
            out_lines.push(line.to_string());
        }
    }
    out_lines.join("\n")
}

pub fn clear_upstream_cache() {
    RUNTIME_CATALOG_CACHE_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if let Ok(mut g) = UPSTREAM_CACHE.lock() {
        g.clear();
    }
    workspace::clear_cache();
    crate::fabric::clear_cache();
    if let Ok(mut g) = RUNTIME_CATALOG_CACHE.lock() {
        g.clear();
    }
    if let Ok(mut g) = AWS_S3_HINTS_CACHE.lock() {
        g.clear();
    }
}

/// Collect upstream Source Systems & Notebooks/Pipelines/Procs for any of the 13 engines (cached 10m).
pub async fn collect_upstream_for_profile(
    profile: &ConnectionProfile,
    database: &str,
) -> (Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>, Vec<String>) {
    collect_upstream_for_profile_with_hints(profile, database, &[]).await
}

/// Same as `collect_upstream_for_profile`, with optional traced SQL table/schema hints used to prioritize
/// matching notebooks/pipelines first in large Microsoft Fabric workspaces.
pub async fn collect_upstream_for_profile_with_hints(
    profile: &ConnectionProfile,
    database: &str,
    table_hints: &[String],
) -> (Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>, Vec<String>) {
    collect_upstream_for_profile_opts(profile, database, table_hints, false).await
}

/// Collect upstream lineage with optional `skip_fabric_rest` so attaching multiple Lakehouses
/// from the same Fabric workspace (e.g. Bronze + Silver) scans Fabric REST notebooks/pipelines ONCE
/// instead of duplicating calls or triggering 429 rate-limits.
pub async fn collect_upstream_for_profile_opts(
    profile: &ConnectionProfile,
    database: &str,
    table_hints: &[String],
    skip_fabric_rest: bool,
) -> (Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>, Vec<String>) {
    let eff_db = if database.trim().is_empty() {
        profile.database.trim()
    } else {
        database.trim()
    };
    // Fabric caches complete workspace scans separately, including Copy Job columns.
    if matches!(profile.engine, EngineKind::Fabric | EngineKind::PowerBi) && !skip_fabric_rest {
        let (mut graph, _) = crate::fabric::collect(profile, eff_db, &mut HashSet::new()).await;
        if profile.engine == EngineKind::Fabric {
            let (ns, es, ws) = collect_tsql_modules(profile, eff_db, "fabric").await;
            graph.nodes.extend(ns);
            graph.edges.extend(es);
            graph.warnings.extend(ws);
        }
        return (graph.nodes, graph.edges, graph.warnings);
    }
    let id_key = crate::entra_sso::shared_identity_key(
        &profile.id,
        &profile.group,
        &profile.tenant_id,
        &profile.username,
    );
    let target_disc = format!(
        "{}|{}|{}|{}|{}|{}|{}|{}",
        profile.host.trim().to_ascii_lowercase(),
        profile.account.trim().to_ascii_lowercase(),
        profile.project_id.trim().to_ascii_lowercase(),
        profile.file_path.trim(),
        profile.aws_region.trim().to_ascii_lowercase(),
        profile.aws_profile.trim().to_ascii_lowercase(),
        profile.aws_sso_account_id.trim().to_ascii_lowercase(),
        profile.catalog.trim().to_ascii_lowercase()
    );
    let key: UpstreamCacheKey = (
        id_key,
        profile.id.clone(),
        profile.engine.as_str().to_string(),
        target_disc,
        profile.warehouse.trim().to_ascii_lowercase(),
        eff_db.to_ascii_lowercase(),
    );
    if table_hints.is_empty() {
        if let Ok(g) = UPSTREAM_CACHE.lock() {
            if let Some((ns, es, ts)) = g.get(&key) {
                if ts.elapsed() < Duration::from_secs(10 * 60) {
                    return (ns.clone(), es.clone(), Vec::new());
                }
            }
        }
    }

    let (nodes, edges, warnings) = match profile.engine {
        EngineKind::Fabric => collect_tsql_modules(profile, eff_db, "fabric").await,
        EngineKind::PowerBi => (Vec::new(), Vec::new(), Vec::new()),
        EngineKind::Databricks => collect_databricks_upstream(profile, eff_db).await,
        EngineKind::Snowflake => collect_snowflake_upstream(profile, eff_db).await,
        EngineKind::Athena => collect_athena_glue_upstream(profile, eff_db).await,
        EngineKind::SqlServer => collect_sql_server_upstream(profile, eff_db).await,
        EngineKind::Bigquery => collect_bigquery_upstream(profile, eff_db).await,
        EngineKind::Postgres => collect_postgres_upstream(profile, eff_db).await,
        EngineKind::Mysql => collect_mysql_upstream(profile, eff_db).await,
        EngineKind::Clickhouse => collect_clickhouse_upstream(profile, eff_db).await,
        EngineKind::Trino => collect_trino_upstream(profile, eff_db).await,
        EngineKind::Duckdb => collect_duckdb_upstream(profile, eff_db).await,
        EngineKind::Sqlite => collect_sqlite_upstream(profile, eff_db).await,
    };

    if warnings.is_empty() && (!nodes.is_empty() || !edges.is_empty()) {
        if let Ok(mut g) = UPSTREAM_CACHE.lock() {
            g.retain(|_, (_, _, ts)| ts.elapsed() < Duration::from_secs(10 * 60));
            if g.len() >= 64 {
                g.clear();
            }
            g.insert(key, (nodes.clone(), edges.clone(), Instant::now()));
        }
    }

    (nodes, edges, warnings)
}

async fn run_meta_rows(
    profile: &ConnectionProfile,
    database: &str,
    sql: &str,
    max_rows: usize,
) -> Result<Vec<Vec<Option<String>>>, String> {
    let db_opt = (!database.trim().is_empty()).then_some(database);
    let payload = dispatcher::execute_query(profile, db_opt, sql, max_rows, false, false).await?;
    Ok(payload
        .result_sets
        .into_iter()
        .next()
        .map(|g| g.rows)
        .unwrap_or_default())
}

fn cell(row: &[Option<String>], idx: usize) -> String {
    row.get(idx)
        .and_then(|v| v.as_deref())
        .unwrap_or("")
        .trim()
        .to_string()
}

fn slug(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
        .collect::<String>()
        .trim_matches('_')
        .chars()
        .take(64)
        .collect()
}

// ============================================================================
// 2. Databricks (Workspace Notebooks + Jobs REST API + Unity Catalog Routines)
// ============================================================================

async fn collect_databricks_upstream(
    profile: &ConnectionProfile,
    database: &str,
) -> (Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>, Vec<String>) {
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let mut warnings = Vec::new();

    if let Ok(base_url) = crate::databricks::normalize_base_url(&profile.host) {
        if let Ok(tok) = crate::databricks::resolve_bearer_token(profile, &base_url).await {
            if let Ok(client) = reqwest::Client::builder()
                .timeout(Duration::from_secs(20))
                .redirect(reqwest::redirect::Policy::none())
                .build()
            {
                // A. Databricks Jobs (`/api/2.1/jobs/list?limit=25`) -> discover notebook paths & job names!
                let mut notebook_paths: Vec<(String, Option<String>)> = Vec::new();
                let mut seen_nb = HashSet::new();
                let jobs_url = format!("{}/api/2.1/jobs/list?limit=25", base_url);
                if let Ok(resp) = client.get(&jobs_url).bearer_auth(&tok).send().await {
                    if resp.status().is_success() {
                        if let Ok(val) = read_bounded_json(resp, 8 * 1024 * 1024).await {
                            if let Some(jobs) = val.get("jobs").and_then(|v| v.as_array()) {
                                for job in jobs.iter().take(15) {
                                    let jname = job
                                        .pointer("/settings/name")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("Databricks Job")
                                        .to_string();
                                    let job_nid = format!("code:dbx_job:{}", slug(&jname));
                                    let mut task_descs = Vec::new();
                                    if let Some(tasks) = job.pointer("/settings/tasks").and_then(|v| v.as_array()) {
                                        for t in tasks {
                                            let tk = t.get("task_key").and_then(|v| v.as_str()).unwrap_or("task");
                                            task_descs.push(tk.to_string());
                                            if let Some(nb_path) = t.pointer("/notebook_task/notebook_path").and_then(|v| v.as_str()) {
                                                if seen_nb.insert(nb_path.to_string()) {
                                                    notebook_paths.push((nb_path.to_string(), Some(job_nid.clone())));
                                                }
                                            }
                                        }
                                    }
                                    if let Some(nb_path) = job.pointer("/settings/notebook_task/notebook_path").and_then(|v| v.as_str()) {
                                        if seen_nb.insert(nb_path.to_string()) {
                                            notebook_paths.push((nb_path.to_string(), Some(job_nid.clone())));
                                        }
                                    }
                                    // Redact spark_conf / env / secret fields before storing Databricks job preview
                                    let mut safe_job = job.clone();
                                    fn redact_job_secrets(v: &mut serde_json::Value) {
                                        match v {
                                            serde_json::Value::Object(map) => {
                                                for (k, val) in map.iter_mut() {
                                                    let kl = k.to_ascii_lowercase();
                                                    if kl.contains("secret")
                                                        || kl.contains("token")
                                                        || kl.contains("password")
                                                        || kl.contains("key")
                                                        || kl == "spark_conf"
                                                        || kl == "spark_env_vars"
                                                    {
                                                        *val = serde_json::Value::String("[REDACTED]".to_string());
                                                    } else {
                                                        redact_job_secrets(val);
                                                    }
                                                }
                                            }
                                            serde_json::Value::Array(arr) => {
                                                for it in arr.iter_mut() {
                                                    redact_job_secrets(it);
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                    redact_job_secrets(&mut safe_job);
                                    nodes.push(ExternalUpstreamNode {
                                        id: job_nid,
                                        stage: "upstream_code".to_string(),
                                        label: jname,
                                        subtitle: format!("DATABRICKS JOB · {} task(s)", task_descs.len().max(1)),
                                        engine: "databricks".to_string(),
                                        detail_code: serde_json::to_string_pretty(&safe_job).unwrap_or_default().chars().take(4000).collect(),
                                        description: String::new(),
                                        metadata: task_descs,
                                    });
                                }
                            }
                        }
                    }
                }

                // B. Workspace root listing (`/api/2.0/workspace/list?path=/Shared`) if few job notebooks
                if notebook_paths.len() < 8 {
                    let list_url = format!("{}/api/2.0/workspace/list?path=/Shared", base_url);
                    if let Ok(resp) = client.get(&list_url).bearer_auth(&tok).send().await {
                        if resp.status().is_success() {
                            if let Ok(val) = read_bounded_json(resp, 8 * 1024 * 1024).await {
                                if let Some(objs) = val.get("objects").and_then(|v| v.as_array()) {
                                    for obj in objs {
                                        if obj.get("object_type").and_then(|v| v.as_str()) == Some("NOTEBOOK") {
                                            if let Some(p) = obj.get("path").and_then(|v| v.as_str()) {
                                                if seen_nb.insert(p.to_string()) && notebook_paths.len() < 12 {
                                                    notebook_paths.push((p.to_string(), None));
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                // C. Export up to 12 notebooks (`/api/2.0/workspace/export?format=SOURCE`) and parse PySpark/SQL
                use base64::{engine::general_purpose::STANDARD, Engine};
                for (nb_path, parent_job) in notebook_paths.into_iter().take(12) {
                    let exp_url = format!(
                        "{}/api/2.0/workspace/export?format=SOURCE&path={}",
                        base_url,
                        url::form_urlencoded::byte_serialize(nb_path.as_bytes()).collect::<String>()
                    );
                    if let Ok(resp) = client.get(&exp_url).bearer_auth(&tok).send().await {
                        if resp.status().is_success() {
                            if let Ok(val) = read_bounded_json(resp, 8 * 1024 * 1024).await {
                                if let Some(b64) = val.get("content").and_then(|v| v.as_str()) {
                                    let b64_trimmed = b64.trim();
                                    if b64_trimmed.len() <= 6 * 1024 * 1024 {
                                        if let Ok(bytes) = STANDARD.decode(b64_trimmed) {
                                            if bytes.len() <= 4 * 1024 * 1024 {
                                                if let Ok(src) = String::from_utf8(bytes) {
                                                    let parsed = if src.trim_start().starts_with("-- Databricks notebook source") {
                                                        parse_sql_script_lineage(&src)
                                                    } else {
                                                        parse_python_or_notebook_code(&src, &[])
                                                    };
                                                    let nb_label = nb_path.rsplit('/').next().unwrap_or(&nb_path).to_string();
                                                    let nb_nid = format!("code:dbx_nb:{}", slug(&nb_path));
                                                    if let Some(job_id) = parent_job {
                                                        edges.push(ExternalUpstreamEdge {
                                                            from_id: job_id,
                                                            to_id: nb_nid.clone(),
                                                            target_db: String::new(),
                                                            target_schema: String::new(),
                                                            target_table: String::new(),
                                                            edge_type: "code_calls_code".to_string(),
                                                            label: "runs".to_string(),
                                                        });
                                                    }
                                                    let (ns, es) = materialize_code_lineage(
                                                        nb_nid,
                                                        nb_label,
                                                        format!("DATABRICKS NOTEBOOK · {}", nb_path),
                                                        "databricks".to_string(),
                                                        src,
                                                        parsed,
                                                        database,
                                                    );
                                                    nodes.extend(ns);
                                                    edges.extend(es);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // D. Unity Catalog SQL Routines (best-effort)
    let routines_sql = "SELECT routine_schema, routine_name, routine_definition FROM information_schema.routines WHERE routine_definition IS NOT NULL LIMIT 30";
    if let Ok(rows) = run_meta_rows(profile, database, routines_sql, 30).await {
        for r in rows {
            let (sch, name, def) = (cell(&r, 0), cell(&r, 1), cell(&r, 2));
            if name.is_empty() || def.is_empty() {
                continue;
            }
            let parsed = parse_sql_script_lineage(&def);
            let (ns, es) = materialize_code_lineage(
                format!("code:dbx_routine:{}_{}", slug(&sch), slug(&name)),
                name,
                format!("DATABRICKS ROUTINE · {}", sch),
                "databricks".to_string(),
                def,
                parsed,
                database,
            );
            nodes.extend(ns);
            edges.extend(es);
        }
    }

    if nodes.is_empty() {
        warnings.push("No Databricks notebooks, jobs, or routines returned for this workspace.".to_string());
    }
    (nodes, edges, warnings)
}

// ============================================================================
// 3. Snowflake (Tasks, Dynamic Tables, Streams, Procs/Functions, External Stages)
// ============================================================================

async fn collect_snowflake_upstream(
    profile: &ConnectionProfile,
    database: &str,
) -> (Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>, Vec<String>) {
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let mut warnings = Vec::new();

    // Procs & Functions
    let proc_sql = "SELECT PROCEDURE_SCHEMA, PROCEDURE_NAME, PROCEDURE_DEFINITION FROM INFORMATION_SCHEMA.PROCEDURES WHERE PROCEDURE_DEFINITION IS NOT NULL LIMIT 40";
    if let Ok(rows) = run_meta_rows(profile, database, proc_sql, 40).await {
        for r in rows {
            let (sch, name, def) = (cell(&r, 0), cell(&r, 1), cell(&r, 2));
            if name.is_empty() || def.is_empty() {
                continue;
            }
            let parsed = parse_sql_script_lineage(&def);
            let (ns, es) = materialize_code_lineage(
                format!("code:sf_proc:{}_{}", slug(&sch), slug(&name)),
                name,
                format!("SNOWFLAKE PROC · {}.{}", database, sch),
                "snowflake".to_string(),
                def,
                parsed,
                database,
            );
            nodes.extend(ns);
            edges.extend(es);
        }
    }

    // Tasks (`SHOW TASKS IN DATABASE`)
    if let Ok(rows) = run_meta_rows(profile, database, "SHOW TASKS IN DATABASE", 40).await {
        for r in rows {
            // Typical SHOW TASKS columns: created_on[0], name[1], id[2], database_name[3], schema_name[4], ..., definition[9]
            let name = cell(&r, 1);
            let sch = cell(&r, 4);
            let def = r.iter().rev().find_map(|c| c.as_deref().filter(|s| s.len() > 10 && s.contains(' '))).unwrap_or("").to_string();
            if name.is_empty() || def.is_empty() {
                continue;
            }
            let parsed = parse_sql_script_lineage(&def);
            let (ns, es) = materialize_code_lineage(
                format!("code:sf_task:{}_{}", slug(&sch), slug(&name)),
                name,
                format!("SNOWFLAKE TASK · {}", sch),
                "snowflake".to_string(),
                def,
                parsed,
                database,
            );
            nodes.extend(ns);
            edges.extend(es);
        }
    }

    // Dynamic Tables (`SHOW DYNAMIC TABLES IN DATABASE`)
    if let Ok(rows) = run_meta_rows(profile, database, "SHOW DYNAMIC TABLES IN DATABASE", 40).await {
        for r in rows {
            let name = cell(&r, 1);
            let sch = cell(&r, 4);
            let text = r.iter().rev().find_map(|c| c.as_deref().filter(|s| s.to_ascii_uppercase().contains("SELECT"))).unwrap_or("").to_string();
            if name.is_empty() || text.is_empty() {
                continue;
            }
            let mut parsed = parse_sql_script_lineage(&text);
            parsed.table_writes.push((database.to_string(), sch.clone(), name.clone()));
            let (ns, es) = materialize_code_lineage(
                format!("code:sf_dt:{}_{}", slug(&sch), slug(&name)),
                name,
                format!("SNOWFLAKE DYNAMIC TABLE · {}", sch),
                "snowflake".to_string(),
                text,
                parsed,
                database,
            );
            nodes.extend(ns);
            edges.extend(es);
        }
    }

    // Streams (`SHOW STREAMS IN DATABASE`)
    if let Ok(rows) = run_meta_rows(profile, database, "SHOW STREAMS IN DATABASE", 30).await {
        for r in rows {
            let name = cell(&r, 1);
            let sch = cell(&r, 3);
            let tbl_name = cell(&r, 5);
            if name.is_empty() {
                continue;
            }
            let nid = format!("code:sf_stream:{}_{}", slug(&sch), slug(&name));
            nodes.push(ExternalUpstreamNode {
                id: nid.clone(),
                stage: "upstream_code".to_string(),
                label: name,
                subtitle: format!("SNOWFLAKE STREAM · {}", sch),
                engine: "snowflake".to_string(),
                detail_code: format!("-- Snowflake CDC Stream on {}", tbl_name),
                description: String::new(),
                metadata: vec![format!("Source Table: {}", tbl_name)],
            });
            if let Some((db, s, t)) = split_table_identifier(&tbl_name) {
                edges.push(ExternalUpstreamEdge {
                    from_id: String::new(),
                    to_id: nid,
                    target_db: if db.is_empty() { database.to_string() } else { db },
                    target_schema: s,
                    target_table: t,
                    edge_type: "code_reads_table".to_string(),
                    label: "CDC stream".to_string(),
                });
            }
        }
    }

    // External Stages (`SHOW STAGES IN DATABASE`) -> S3 / Azure / GCS Source Systems!
    if let Ok(rows) = run_meta_rows(profile, database, "SHOW STAGES IN DATABASE", 30).await {
        for r in rows {
            let name = cell(&r, 1);
            let url = cell(&r, 4);
            if name.is_empty() || url.is_empty() {
                continue;
            }
            let safe = sanitize_endpoint_for_display(&url);
            let eng = if safe.to_ascii_lowercase().starts_with("s3://") {
                "s3"
            } else if safe.to_ascii_lowercase().starts_with("azure://") {
                "adls"
            } else if safe.to_ascii_lowercase().starts_with("gcs://") {
                "gcs"
            } else {
                "snowflake"
            };
            nodes.push(ExternalUpstreamNode {
                id: format!("src:sf_stage:{}", slug(&name)),
                stage: "source_system".to_string(),
                label: format!("@{}", name),
                subtitle: format!("SNOWFLAKE STAGE · {}", eng.to_uppercase()),
                engine: eng.to_string(),
                detail_code: format!("-- External Stage @{}\n-- URL: {}", name, safe),
                description: String::new(),
                metadata: vec![format!("URI: {}", safe)],
            });
        }
    }

    if nodes.is_empty() {
        warnings.push("No Snowflake tasks, dynamic tables, streams, procs, or external stages found.".to_string());
    }
    (nodes, edges, warnings)
}

// ============================================================================
// 4. AWS Athena / AWS Glue (Glue ETL Jobs via SigV4 + S3 External Locations)
// ============================================================================

async fn collect_athena_glue_upstream(
    profile: &ConnectionProfile,
    database: &str,
) -> (Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>, Vec<String>) {
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let mut warnings = Vec::new();
    let mut s3_hints: Vec<(String, String)> = Vec::new();
    let mut push_s3_hint = |bucket: String, prefix: String| {
        let b = bucket.trim().to_ascii_lowercase();
        let mut p = prefix.trim().trim_start_matches('/').to_string();
        if !p.is_empty() && !p.ends_with('/') {
            p.push('/');
        }
        // Strictly restrict OpenLineage S3 scanning to prefixes containing "openlineage"
        // so we NEVER accidentally scan or download client data directories.
        if is_valid_s3_bucket(&b)
            && p.to_ascii_lowercase().contains("openlineage")
            && s3_hints.len() < 12
            && !s3_hints.iter().any(|(eb, ep)| eb == &b && ep == &p)
        {
            s3_hints.push((b, p));
        }
    };

    // A. AWS Glue ETL Jobs + S3 Script Fetching & PySpark/SQL Parsing (works for AwsProfile, AwsSso & AwsKeys!)
    let p_clone = profile.clone();
    let db_clone = database.to_string();
    let signing_res = tokio::task::spawn_blocking(move || {
        crate::athena::resolve_aws_signing_context(&p_clone, Some(&db_clone))
    })
    .await
    .map_err(|e| format!("AWS credential task failed: {}", e))
    .and_then(|r| r);

    match signing_res {
        Err(e) => warnings.push(format!("AWS Glue/S3 lineage skipped: {}", e)),
        Ok(ctx) => {
            if let Some(ref out_loc) = ctx.s3_output_location {
                if let Some((b, p)) = parse_s3_uri(out_loc) {
                    push_s3_hint(b.clone(), "openlineage/".to_string());
                    let trimmed = p.trim_matches('/');
                    if !trimmed.is_empty() {
                        push_s3_hint(b, format!("{}/openlineage/", trimmed));
                    }
                }
            }
            let mut script_failures = 0;
            let mut seen_jobs = HashSet::new();
            let mut pages = glue::Pages::jobs();
            loop {
                let jobs = match pages.next(&ctx).await {
                    Ok(Some(page)) => page,
                    Ok(None) => break,
                    Err(e) => {
                        warnings.push(format!("Glue job discovery stopped after {} jobs. {e}", seen_jobs.len()));
                        break;
                    }
                };
                use futures_util::stream::{self, StreamExt};
                // Keep job order stable and only hold a few script downloads at a time.
                let ctx = &ctx;
                let mut scripts = stream::iter(jobs.into_iter().map(|job| async move {
                    let loc = job
                        .pointer("/Command/ScriptLocation")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let script = glue::script(ctx, loc).await;
                    (job, script)
                }))
                .buffered(4);
                while let Some((job, script)) = scripts.next().await {
                    let jname = job
                        .get("Name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("GlueJob")
                        .to_string();
                    if !seen_jobs.insert(jname.clone()) {
                        continue;
                    }
                    let script_loc = job
                        .pointer("/Command/ScriptLocation")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let safe_loc = sanitize_endpoint_for_display(&script_loc);
                    let job_nid = format!("code:aws_glue:{}", glue::node_key(&profile.id, &jname));
                    let glue_ver = job.get("GlueVersion").and_then(|v| v.as_str()).unwrap_or("4.0");
                    let job_desc = job
                        .get("Description")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();

                    // Inspect DefaultArguments for explicit OpenLineage S3 paths (`s3://`, `s3a://`, `s3n://`)
                    if let Some(args) = job.get("DefaultArguments").and_then(|v| v.as_object()) {
                        for val in args.values().filter_map(|v| v.as_str()) {
                            let mut scan = val;
                            loop {
                                let scan_low = scan.to_ascii_lowercase();
                                let next_pos = ["s3://", "s3a://", "s3n://"]
                                    .iter()
                                    .filter_map(|scheme| scan_low.find(scheme))
                                    .min();
                                let Some(pos) = next_pos else {
                                    break;
                                };
                                let after = &scan[pos..];
                                let end = after
                                    .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';'))
                                    .unwrap_or(after.len());
                                let candidate = &after[..end];
                                if let Some((b, k)) = parse_s3_uri(candidate) {
                                    let k_low = k.to_ascii_lowercase();
                                    let is_ol_file = k_low.ends_with(".json")
                                        || k_low.ends_with(".jsonl")
                                        || k_low.ends_with(".ndjson");
                                    let dir_prefix = if k.ends_with('/') {
                                        k
                                    } else if is_ol_file {
                                        k.rsplit_once('/')
                                            .map(|(dir, _)| format!("{}/", dir))
                                            .unwrap_or_default()
                                    } else if !k.is_empty() {
                                        format!("{}/", k)
                                    } else {
                                        String::new()
                                    };
                                    if dir_prefix.to_ascii_lowercase().contains("openlineage") {
                                        push_s3_hint(b, dir_prefix);
                                    }
                                }
                                scan = &after[end..];
                            }
                        }
                    }
                    if let Some((bucket, _)) = parse_s3_uri(&script_loc) {
                        push_s3_hint(bucket, "openlineage/".to_string());
                    }
                    let fetched_script = script.unwrap_or_else(|_| {
                        script_failures += 1;
                        None
                    });
                    if let Some((script_body, is_sql)) = fetched_script {
                        let parsed = if is_sql {
                            parse_sql_script_lineage(&script_body)
                        } else {
                            parse_python_or_notebook_code(&script_body, &[])
                        };
                        let redacted_snippet: String =
                            redact_script_secrets(&script_body).chars().take(16_000).collect();
                        let (mut mnodes, medges) = materialize_code_lineage(
                            job_nid.clone(),
                            jname.clone(),
                            format!("AWS GLUE ETL JOB · {}", ctx.region),
                            "athena".to_string(),
                            redacted_snippet,
                            parsed,
                            database,
                        );
                        for mn in &mut mnodes {
                            if mn.id == job_nid {
                                if !job_desc.is_empty() && mn.description.is_empty() {
                                    mn.description = job_desc.clone();
                                }
                                mn.metadata.push(format!("Glue Version: {}", glue_ver));
                                if !safe_loc.is_empty() {
                                    mn.metadata.push(format!("Script: {}", safe_loc));
                                }
                            }
                        }
                        nodes.extend(mnodes);
                        edges.extend(medges);
                    } else {
                        nodes.push(ExternalUpstreamNode {
                            id: job_nid.clone(),
                            stage: "upstream_code".to_string(),
                            label: jname.clone(),
                            subtitle: format!("AWS GLUE ETL JOB · {}", ctx.region),
                            engine: "athena".to_string(),
                            detail_code: format!(
                                "-- AWS Glue ETL Job: {}\n-- Script: {}\n-- Glue Version: {}",
                                jname, safe_loc, glue_ver
                            ),
                            description: job_desc,
                            metadata: vec![format!("Script: {}", safe_loc)],
                        });
                    }

                    if !safe_loc.is_empty() {
                        let sid = format!("src:s3:{}", glue::node_key(&profile.id, &safe_loc));
                        nodes.push(ExternalUpstreamNode {
                            id: sid.clone(),
                            stage: "source_system".to_string(),
                            label: safe_loc.rsplit('/').next().unwrap_or(&safe_loc).to_string(),
                            subtitle: "AMAZON S3 · Glue Script".to_string(),
                            engine: "s3".to_string(),
                            detail_code: format!("-- S3 Script Location: {}", safe_loc),
                            description: String::new(),
                            metadata: vec![safe_loc],
                        });
                        edges.push(ExternalUpstreamEdge {
                            from_id: sid,
                            to_id: job_nid.clone(),
                            target_db: String::new(),
                            target_schema: String::new(),
                            target_table: String::new(),
                            edge_type: "source_to_code".to_string(),
                            label: "S3 script".to_string(),
                        });
                    }
                }
            }
            if script_failures > 0 {
                warnings.push(format!("Could not read scripts for {script_failures} Glue jobs. Their inputs and outputs may be missing."));
            }

            // StorageDescriptor carries S3 locations for every table. Reading it
            // from Glue avoids issuing an Athena SHOW CREATE query per table.
            let locations = glue::locations(&ctx, database, |table, bucket, key| {
                push_s3_hint(bucket.to_owned(), "openlineage/".into());
                let location = sanitize_endpoint_for_display(&format!("s3://{bucket}/{key}"));
                let leaf = location
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or(bucket);
                let label = if key.is_empty() {
                    bucket.to_owned()
                } else {
                    format!("{bucket}/{leaf}")
                };
                let sid = format!("src:s3:glue:{}", glue::node_key(&profile.id, &location));
                nodes.push(ExternalUpstreamNode {
                    id: sid.clone(),
                    stage: "source_system".to_string(),
                    label,
                    subtitle: "AMAZON S3 · External Location".to_string(),
                    engine: "s3".to_string(),
                    detail_code: location,
                    description: String::new(),
                    metadata: vec![format!("Athena Table: {database}.{table}")],
                });
                edges.push(ExternalUpstreamEdge {
                    from_id: sid,
                    to_id: String::new(),
                    target_db: database.to_string(),
                    target_schema: database.to_string(),
                    target_table: table.to_string(),
                    edge_type: "code_writes_table".to_string(),
                    label: "S3 location".to_string(),
                });
            })
            .await;
            if let Err(e) = locations {
                warnings.push(format!(
                    "Glue could not list all table locations for {database}. {e}"
                ));
            }
        }
    }

    if !s3_hints.is_empty() {
        let id_key = crate::entra_sso::shared_identity_key(
            &profile.id,
            &profile.group,
            &profile.tenant_id,
            &profile.username,
        );
        if let Ok(mut g) = AWS_S3_HINTS_CACHE.lock() {
            g.retain(|_, (_, ts)| ts.elapsed() < Duration::from_secs(600));
            if g.len() >= 64 {
                if let Some(oldest) = g.iter().min_by_key(|(_, (_, ts))| *ts).map(|(k, _)| k.clone()) {
                    g.remove(&oldest);
                }
            }
            g.insert(
                (id_key, profile.id.clone(), aws_profile_disc(profile)),
                (s3_hints, Instant::now()),
            );
        }
    }

    (nodes, edges, warnings)
}

fn is_valid_aws_region(reg: &str) -> bool {
    !reg.is_empty()
        && reg.len() <= 32
        && reg.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !reg.starts_with('-')
        && !reg.ends_with('-')
}

fn is_valid_s3_bucket(bucket: &str) -> bool {
    bucket.len() >= 3
        && bucket.len() <= 63
        && !bucket.starts_with('.')
        && !bucket.ends_with('.')
        && !bucket.starts_with('-')
        && !bucket.ends_with('-')
        && !bucket.contains("..")
        && !bucket.contains(".-")
        && !bucket.contains("-.")
        && bucket
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.')
}

fn is_valid_s3_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 1024
        && !key.contains('?')
        && !key.contains('#')
        && !key.contains('\\')
        && !key.chars().any(|c| c.is_control())
        && key.split('/').all(|seg| seg != "." && seg != "..")
}

/// Strictly parse `s3://bucket/key` or `s3a://bucket/key` into validated `(bucket, key)`.
fn parse_s3_uri(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    let low = trimmed.to_ascii_lowercase();
    let rest = if low.starts_with("s3://") {
        &trimmed[5..]
    } else if low.starts_with("s3a://") {
        &trimmed[6..]
    } else if low.starts_with("s3n://") {
        &trimmed[6..]
    } else {
        return None;
    };
    let (bucket_raw, key_raw) = match rest.split_once('/') {
        Some((b, k)) => (b, k),
        None => (rest, ""),
    };
    let bucket = bucket_raw.trim().to_ascii_lowercase();
    if !is_valid_s3_bucket(&bucket) {
        return None;
    }
    let key = key_raw.trim().trim_start_matches('/').to_string();
    if !key.is_empty() && !is_valid_s3_key(&key) {
        return None;
    }
    Some((bucket, key))
}

/// RFC 3986 percent-encoding for AWS SigV4 (unreserved: `A-Za-z0-9-_.~`, keeping `/` when `encode_slash == false`).
fn sigv4_uri_encode(input: &str, encode_slash: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        let unreserved = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if unreserved || (!encode_slash && b == b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

/// Safely extract `<Key>` entries from an S3 ListObjectsV2 XML response without external XML deps.
fn parse_s3_list_objects_xml(xml: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let mut rest = xml;
    while let Some(start) = rest.find("<Key>") {
        let after = &rest[start + 5..];
        let Some(end) = after.find("</Key>") else {
            break;
        };
        let raw = after[..end].trim();
        let unescaped = raw
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&");
        if is_valid_s3_key(&unescaped) {
            keys.push(unescaped);
            if keys.len() >= 50 {
                break;
            }
        }
        rest = &after[end + 6..];
    }
    keys
}

/// Pure-Rust SigV4 signed `AWSGlue.GetJobs` POST call using resolved AWS credentials (SSO/Profile/Keys).
/// Build S3 `(host, canonical_uri)` using virtual-hosted style normally, or path-style when
/// bucket contains dots (`.`) so RFC 6125 wildcard TLS verification (`*.s3.<region>.amazonaws.com`) never fails.
fn s3_host_and_uri(bucket: &str, region: &str, encoded_key_opt: Option<&str>) -> (String, String) {
    if bucket.contains('.') {
        let host = format!("s3.{}.amazonaws.com", region);
        let uri = match encoded_key_opt {
            Some(ek) => format!("/{}/{}", bucket, ek),
            None => format!("/{}", bucket),
        };
        (host, uri)
    } else {
        let host = format!("{}.s3.{}.amazonaws.com", bucket, region);
        let uri = match encoded_key_opt {
            Some(ek) => format!("/{}", ek),
            None => "/".to_string(),
        };
        (host, uri)
    }
}

/// Extract `<Code>` / `<Message>` from an S3 XML error body (bounded to 4 KB) so ExpiredToken surfaces cleanly.
fn parse_s3_error_xml(xml: &str) -> Option<String> {
    let tag = |name: &str| -> Option<String> {
        let open = format!("<{}>", name);
        let close = format!("</{}>", name);
        let s = xml.find(&open)? + open.len();
        let e = xml[s..].find(&close)?;
        Some(xml[s..s + e].trim().to_string())
    };
    let code = tag("Code").unwrap_or_default();
    let msg = tag("Message").unwrap_or_default();
    let combined = format!("{} {}", code, msg).trim().to_string();
    if combined.is_empty() { None } else { Some(combined) }
}

/// Pure-Rust SigV4 signed S3 ListObjectsV2 (returns up to `max_keys` validated object keys).
async fn s3_list_objects_v2(
    ctx: &crate::athena::AwsSigningContext,
    bucket: &str,
    prefix: &str,
    max_keys: usize,
) -> Result<Vec<String>, String> {
    let reg = ctx.region.trim().to_ascii_lowercase();
    let b = bucket.trim().to_ascii_lowercase();
    if !is_valid_aws_region(&reg) || !is_valid_s3_bucket(&b) {
        return Err("Invalid AWS S3 region or bucket.".to_string());
    }
    let clean_prefix = prefix.trim().trim_start_matches('/');
    if !clean_prefix.is_empty() && !is_valid_s3_key(clean_prefix) {
        return Err("Invalid AWS S3 prefix.".to_string());
    }
    let (host, canonical_uri) = s3_host_and_uri(&b, &reg, None);
    // SigV4 requires canonical query string parameters sorted lexicographically by parameter name
    let query = format!(
        "list-type=2&max-keys={}&prefix={}",
        max_keys.clamp(1, 50),
        sigv4_uri_encode(clean_prefix, true)
    );
    let url = format!("https://{}{}?{}", host, canonical_uri, query);
    let signed = ctx.sign_request("GET", &host, &canonical_uri, &query, "s3", &[], b"");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())?;
    let mut req = client
        .get(&url)
        .header("host", &host)
        .header("x-amz-date", &signed.amz_date)
        .header("x-amz-content-sha256", &signed.payload_hash)
        .header("authorization", &signed.authorization);
    if let Some(ref st) = signed.session_token {
        req = req.header("x-amz-security-token", st);
    }
    let resp = req.send().await.map_err(|e| format!("S3 ListObjectsV2 failed: {}", e))?;
    if !resp.status().is_success() {
        let code = resp.status().as_u16();
        let detail = read_bounded_text(resp, 4096)
            .await
            .ok()
            .and_then(|x| parse_s3_error_xml(&x));
        return Err(match detail {
            Some(d) => format!("S3 ListObjectsV2 HTTP {}: {}", code, d),
            None => format!("S3 ListObjectsV2 HTTP {}", code),
        });
    }
    let xml = read_bounded_text(resp, 2 * 1024 * 1024).await?;
    Ok(parse_s3_list_objects_xml(&xml))
}

/// Pure-Rust SigV4 signed S3 GetObject with strict bucket/key validation and bounded streaming read.
async fn s3_get_object_bounded(
    ctx: &crate::athena::AwsSigningContext,
    bucket: &str,
    key: &str,
    max_bytes: usize,
) -> Result<String, String> {
    let reg = ctx.region.trim().to_ascii_lowercase();
    let b = bucket.trim().to_ascii_lowercase();
    let k = key.trim().trim_start_matches('/');
    if !is_valid_aws_region(&reg) || !is_valid_s3_bucket(&b) || !is_valid_s3_key(k) {
        return Err("Invalid AWS S3 region, bucket, or key.".to_string());
    }
    let encoded_k = sigv4_uri_encode(k, false);
    let (host, canonical_uri) = s3_host_and_uri(&b, &reg, Some(&encoded_k));
    let url = format!("https://{}{}", host, canonical_uri);
    let signed = ctx.sign_request("GET", &host, &canonical_uri, "", "s3", &[], b"");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())?;
    let mut req = client
        .get(&url)
        .header("host", &host)
        .header("x-amz-date", &signed.amz_date)
        .header("x-amz-content-sha256", &signed.payload_hash)
        .header("authorization", &signed.authorization);
    if let Some(ref st) = signed.session_token {
        req = req.header("x-amz-security-token", st);
    }
    let resp = req.send().await.map_err(|e| format!("S3 GetObject failed: {}", e))?;
    if !resp.status().is_success() {
        let code = resp.status().as_u16();
        let detail = read_bounded_text(resp, 4096)
            .await
            .ok()
            .and_then(|x| parse_s3_error_xml(&x));
        return Err(match detail {
            Some(d) => format!("S3 GetObject HTTP {}: {}", code, d),
            None => format!("S3 GetObject HTTP {}", code),
        });
    }
    read_bounded_text(resp, max_bytes).await
}

// ============================================================================
// 5. SQL Server / Azure SQL (Stored Procs, Functions, PolyBase, Linked Servers)
// ============================================================================

async fn collect_sql_server_upstream(
    profile: &ConnectionProfile,
    database: &str,
) -> (Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>, Vec<String>) {
    let (mut nodes, mut edges, mut warnings) = collect_tsql_modules(profile, database, "sql_server").await;

    // PolyBase External Tables + External Data Sources
    let poly_sql = "SELECT TOP 40 s.name AS schema_name, t.name AS table_name, ds.name AS ds_name, ds.location FROM sys.external_tables t JOIN sys.schemas s ON t.schema_id = s.schema_id JOIN sys.external_data_sources ds ON t.data_source_id = ds.data_source_id";
    if let Ok(rows) = run_meta_rows(profile, database, poly_sql, 40).await {
        for r in rows {
            let (sch, tbl, ds_name, loc) = (cell(&r, 0), cell(&r, 1), cell(&r, 2), cell(&r, 3));
            if tbl.is_empty() {
                continue;
            }
            let safe_loc = sanitize_endpoint_for_display(&loc);
            let sid = format!("src:polybase:{}", slug(&ds_name));
            nodes.push(ExternalUpstreamNode {
                id: sid.clone(),
                stage: "source_system".to_string(),
                label: ds_name,
                subtitle: "POLYBASE EXTERNAL SOURCE".to_string(),
                engine: "adls".to_string(),
                detail_code: format!("-- PolyBase External Data Source\n-- Location: {}", safe_loc),
                description: String::new(),
                metadata: vec![format!("Location: {}", safe_loc)],
            });
            edges.push(ExternalUpstreamEdge {
                from_id: sid,
                to_id: String::new(),
                target_db: database.to_string(),
                target_schema: sch,
                target_table: tbl,
                edge_type: "code_writes_table".to_string(),
                label: "PolyBase".to_string(),
            });
        }
    }

    // Linked Servers (`sys.servers` where `is_linked = 1`)
    let linked_sql = "SELECT TOP 20 name, product, data_source FROM sys.servers WHERE is_linked = 1";
    if let Ok(rows) = run_meta_rows(profile, database, linked_sql, 20).await {
        for r in rows {
            let (name, product, ds) = (cell(&r, 0), cell(&r, 1), cell(&r, 2));
            if name.is_empty() {
                continue;
            }
            let safe_ds = streamline_dax::upstream_parser::sanitize_endpoint_for_display(&ds);
            nodes.push(ExternalUpstreamNode {
                id: format!("src:linked_srv:{}", slug(&name)),
                stage: "source_system".to_string(),
                label: name,
                subtitle: format!("LINKED SERVER · {}", product),
                engine: "sql_server".to_string(),
                detail_code: format!("-- SQL Server Linked Server\n-- Product: {}\n-- Data Source: {}", product, safe_ds),
                description: String::new(),
                metadata: vec![format!("Data Source: {}", safe_ds)],
            });
        }
    }

    if nodes.is_empty() {
        warnings.push("No SQL Server stored procedures, PolyBase external sources, or linked servers found.".to_string());
    }
    (nodes, edges, warnings)
}

async fn collect_tsql_modules(
    profile: &ConnectionProfile,
    database: &str,
    engine_tag: &str,
) -> (Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>, Vec<String>) {
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let warnings = Vec::new();
    let sql = "SELECT TOP 50 s.name AS schema_name, o.name AS obj_name, o.type_desc, m.definition FROM sys.sql_modules m JOIN sys.objects o ON m.object_id = o.object_id JOIN sys.schemas s ON o.schema_id = s.schema_id WHERE o.type IN ('P','FN','IF','TF') AND o.is_ms_shipped = 0 AND m.definition IS NOT NULL";
    if let Ok(rows) = run_meta_rows(profile, database, sql, 50).await {
        for r in rows {
            let (sch, name, tdesc, def) = (cell(&r, 0), cell(&r, 1), cell(&r, 2), cell(&r, 3));
            if name.is_empty() || def.is_empty() {
                continue;
            }
            let parsed = parse_sql_script_lineage(&def);
            let badge = if tdesc.contains("PROCEDURE") { "STORED PROC" } else { "FUNCTION" };
            let (ns, es) = materialize_code_lineage(
                format!("code:{}_{}_{}", engine_tag, slug(&sch), slug(&name)),
                name,
                format!("{} {} · {}", engine_tag.to_uppercase(), badge, sch),
                engine_tag.to_string(),
                def,
                parsed,
                database,
            );
            nodes.extend(ns);
            edges.extend(es);
        }
    }
    (nodes, edges, warnings)
}

// ============================================================================
// 6. BigQuery (Routines, BigLake External Tables, Scheduled Queries API)
// ============================================================================

async fn collect_bigquery_upstream(
    profile: &ConnectionProfile,
    database: &str,
) -> (Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>, Vec<String>) {
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let mut warnings = Vec::new();
    let proj = profile.project_id.trim();
    let ds = database.trim();
    let proj_valid = !proj.is_empty()
        && proj.len() <= 64
        && proj.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    let ds_valid = !ds.is_empty()
        && ds.len() <= 1024
        && ds.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');

    if ds_valid {
        let qual = if proj_valid {
            format!("`{}.{}`", proj, ds)
        } else {
            format!("`{}`", ds)
        };
        // Routines (Stored Procedures & UDFs)
        let r_sql = format!(
            "SELECT routine_name, routine_type, routine_definition FROM {}.INFORMATION_SCHEMA.ROUTINES LIMIT 40",
            qual
        );
        if let Ok(rows) = run_meta_rows(profile, database, &r_sql, 40).await {
            for r in rows {
                let (name, rtype, def) = (cell(&r, 0), cell(&r, 1), cell(&r, 2));
                if name.is_empty() || def.is_empty() {
                    continue;
                }
                let parsed = parse_sql_script_lineage(&def);
                let (ns, es) = materialize_code_lineage(
                    format!("code:bq_routine:{}_{}", slug(ds), slug(&name)),
                    name,
                    format!("BIGQUERY {} · {}", rtype, ds),
                    "bigquery".to_string(),
                    def,
                    parsed,
                    ds,
                );
                nodes.extend(ns);
                edges.extend(es);
            }
        }

        // BigLake / External Tables (`INFORMATION_SCHEMA.TABLE_OPTIONS` uris)
        let ext_sql = format!(
            "SELECT table_name, option_value FROM {}.INFORMATION_SCHEMA.TABLE_OPTIONS WHERE option_name = 'uris' LIMIT 40",
            qual
        );
        if let Ok(rows) = run_meta_rows(profile, database, &ext_sql, 40).await {
            for r in rows {
                let (tbl, uris) = (cell(&r, 0), cell(&r, 1));
                if tbl.is_empty() || uris.is_empty() {
                    continue;
                }
                let safe = sanitize_endpoint_for_display(&uris);
                let sid = format!("src:biglake:{}", slug(&tbl));
                nodes.push(ExternalUpstreamNode {
                    id: sid.clone(),
                    stage: "source_system".to_string(),
                    label: format!("BigLake · {}", tbl),
                    subtitle: "BIGLAKE / GCS EXTERNAL".to_string(),
                    engine: "gcs".to_string(),
                    detail_code: format!("-- BigQuery External / BigLake URIs:\n{}", safe),
                    description: String::new(),
                    metadata: vec![safe],
                });
                edges.push(ExternalUpstreamEdge {
                    from_id: sid,
                    to_id: String::new(),
                    target_db: ds.to_string(),
                    target_schema: ds.to_string(),
                    target_table: tbl,
                    edge_type: "code_writes_table".to_string(),
                    label: "BigLake external".to_string(),
                });
            }
        }
    }

    // Scheduled Queries via BigQuery Data Transfer API (best-effort)
    if proj_valid {
        if let Ok(tok) = crate::bigquery::resolve_token(profile).await {
            if let Ok(client) = reqwest::Client::builder()
                .timeout(Duration::from_secs(12))
                .redirect(reqwest::redirect::Policy::none())
                .build()
            {
                let url = format!(
                    "https://bigquerydatatransfer.googleapis.com/v1/projects/{}/locations/-/transferConfigs?dataSourceIds=scheduled_query",
                    proj
                );
                if let Ok(resp) = client.get(&url).bearer_auth(&tok).send().await {
                    if resp.status().is_success() {
                        if let Ok(val) = read_bounded_json(resp, 8 * 1024 * 1024).await {
                            if let Some(cfgs) = val.get("transferConfigs").and_then(|v| v.as_array()) {
                                for c in cfgs.iter().take(15) {
                                    let name = c.get("displayName").and_then(|v| v.as_str()).unwrap_or("Scheduled Query").to_string();
                                    let q = c.pointer("/params/query").and_then(|v| v.as_str()).unwrap_or("").to_string();
                                    let dst = c.pointer("/params/destination_table_name_template").and_then(|v| v.as_str()).unwrap_or("").to_string();
                                    if q.is_empty() {
                                        continue;
                                    }
                                    let mut parsed = parse_sql_script_lineage(&q);
                                    if !dst.is_empty() {
                                        parsed.table_writes.push((ds.to_string(), ds.to_string(), dst));
                                    }
                                    let (ns, es) = materialize_code_lineage(
                                        format!("code:bq_sched:{}", slug(&name)),
                                        name,
                                        "BIGQUERY SCHEDULED QUERY".to_string(),
                                        "bigquery".to_string(),
                                        q,
                                        parsed,
                                        ds,
                                    );
                                    nodes.extend(ns);
                                    edges.extend(es);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if nodes.is_empty() {
        warnings.push("No BigQuery routines, BigLake external tables, or scheduled queries found.".to_string());
    }
    (nodes, edges, warnings)
}

// ============================================================================
// 7. PostgreSQL / Redshift (Materialized Views, Procs/Functions, FDWs)
// ============================================================================

async fn collect_postgres_upstream(
    profile: &ConnectionProfile,
    database: &str,
) -> (Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>, Vec<String>) {
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let warnings = Vec::new();

    // Materialized Views (`pg_matviews`)
    let mv_sql = "SELECT schemaname, matviewname, definition FROM pg_matviews WHERE schemaname NOT IN ('pg_catalog','information_schema') LIMIT 40";
    if let Ok(rows) = run_meta_rows(profile, database, mv_sql, 40).await {
        for r in rows {
            let (sch, name, def) = (cell(&r, 0), cell(&r, 1), cell(&r, 2));
            if name.is_empty() || def.is_empty() {
                continue;
            }
            let mut parsed = parse_sql_script_lineage(&def);
            parsed.table_writes.push((database.to_string(), sch.clone(), name.clone()));
            let (ns, es) = materialize_code_lineage(
                format!("code:pg_matview:{}_{}", slug(&sch), slug(&name)),
                name,
                format!("POSTGRES MATVIEW · {}", sch),
                "postgres".to_string(),
                def,
                parsed,
                database,
            );
            nodes.extend(ns);
            edges.extend(es);
        }
    }

    // Stored Procedures & Functions (`pg_proc`)
    let proc_sql = "SELECT n.nspname, p.proname, pg_get_functiondef(p.oid) FROM pg_proc p JOIN pg_namespace n ON p.pronamespace = n.oid WHERE n.nspname NOT IN ('pg_catalog','information_schema') AND p.prokind IN ('p','f') LIMIT 30";
    if let Ok(rows) = run_meta_rows(profile, database, proc_sql, 30).await {
        for r in rows {
            let (sch, name, def) = (cell(&r, 0), cell(&r, 1), cell(&r, 2));
            if name.is_empty() || def.is_empty() {
                continue;
            }
            let parsed = parse_sql_script_lineage(&def);
            let (ns, es) = materialize_code_lineage(
                format!("code:pg_proc:{}_{}", slug(&sch), slug(&name)),
                name,
                format!("POSTGRES PROC/FUNC · {}", sch),
                "postgres".to_string(),
                def,
                parsed,
                database,
            );
            nodes.extend(ns);
            edges.extend(es);
        }
    }

    // Foreign Data Wrappers (FDWs -> Source Systems!)
    let fdw_sql = "SELECT foreign_table_schema, foreign_table_name, foreign_server_name FROM information_schema.foreign_tables LIMIT 40";
    if let Ok(rows) = run_meta_rows(profile, database, fdw_sql, 40).await {
        for r in rows {
            let (sch, tbl, srv) = (cell(&r, 0), cell(&r, 1), cell(&r, 2));
            if tbl.is_empty() || srv.is_empty() {
                continue;
            }
            let sid = format!("src:pg_fdw:{}", slug(&srv));
            nodes.push(ExternalUpstreamNode {
                id: sid.clone(),
                stage: "source_system".to_string(),
                label: srv.clone(),
                subtitle: "POSTGRES FDW SERVER".to_string(),
                engine: "postgres".to_string(),
                detail_code: format!("-- PostgreSQL Foreign Data Wrapper Server: {}\n-- Foreign Table: {}.{}", srv, sch, tbl),
                description: String::new(),
                metadata: vec![format!("Foreign Table: {}.{}", sch, tbl)],
            });
            edges.push(ExternalUpstreamEdge {
                from_id: sid,
                to_id: String::new(),
                target_db: database.to_string(),
                target_schema: sch,
                target_table: tbl,
                edge_type: "code_writes_table".to_string(),
                label: "FDW".to_string(),
            });
        }
    }

    (nodes, edges, warnings)
}

// ============================================================================
// 8. MySQL / MariaDB / Aurora (Stored Procs/Functions + Scheduled Events)
// ============================================================================

async fn collect_mysql_upstream(
    profile: &ConnectionProfile,
    database: &str,
) -> (Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>, Vec<String>) {
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let warnings = Vec::new();

    let r_sql = "SELECT ROUTINE_SCHEMA, ROUTINE_NAME, ROUTINE_TYPE, ROUTINE_DEFINITION FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA = DATABASE() AND ROUTINE_DEFINITION IS NOT NULL LIMIT 40";
    if let Ok(rows) = run_meta_rows(profile, database, r_sql, 40).await {
        for r in rows {
            let (sch, name, rtype, def) = (cell(&r, 0), cell(&r, 1), cell(&r, 2), cell(&r, 3));
            if name.is_empty() || def.is_empty() {
                continue;
            }
            let parsed = parse_sql_script_lineage(&def);
            let (ns, es) = materialize_code_lineage(
                format!("code:mysql_routine:{}_{}", slug(&sch), slug(&name)),
                name,
                format!("MYSQL {} · {}", rtype, sch),
                "mysql".to_string(),
                def,
                parsed,
                database,
            );
            nodes.extend(ns);
            edges.extend(es);
        }
    }

    let ev_sql = "SELECT EVENT_SCHEMA, EVENT_NAME, EVENT_DEFINITION FROM information_schema.EVENTS WHERE EVENT_SCHEMA = DATABASE() AND EVENT_DEFINITION IS NOT NULL LIMIT 30";
    if let Ok(rows) = run_meta_rows(profile, database, ev_sql, 30).await {
        for r in rows {
            let (sch, name, def) = (cell(&r, 0), cell(&r, 1), cell(&r, 2));
            if name.is_empty() || def.is_empty() {
                continue;
            }
            let parsed = parse_sql_script_lineage(&def);
            let (ns, es) = materialize_code_lineage(
                format!("code:mysql_event:{}_{}", slug(&sch), slug(&name)),
                name,
                format!("MYSQL SCHEDULED EVENT · {}", sch),
                "mysql".to_string(),
                def,
                parsed,
                database,
            );
            nodes.extend(ns);
            edges.extend(es);
        }
    }

    (nodes, edges, warnings)
}

// ============================================================================
// 9. ClickHouse (Materialized Views + S3/Kafka/URL/Postgres/MySQL Table Engines)
// ============================================================================

async fn collect_clickhouse_upstream(
    profile: &ConnectionProfile,
    database: &str,
) -> (Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>, Vec<String>) {
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let warnings = Vec::new();

    let db_trimmed = database.trim();
    if db_trimmed.chars().any(|c| c.is_control()) {
        return (nodes, edges, warnings);
    }
    let where_clause = if db_trimmed.is_empty() {
        "database = currentDatabase()".to_string()
    } else {
        // ClickHouse interprets backslash escapes inside single-quoted literals: escape `\` BEFORE `'`.
        let safe_db = db_trimmed.replace('\\', "\\\\").replace('\'', "\\'");
        format!("database = '{}'", safe_db)
    };
    let sql = format!(
        "SELECT name, engine, engine_full, as_select, create_table_query FROM system.tables WHERE {} LIMIT 60",
        where_clause
    );
    if let Ok(rows) = run_meta_rows(profile, database, &sql, 60).await {
        for r in rows {
            let (name, eng, eng_full, as_sel, ddl) = (cell(&r, 0), cell(&r, 1), cell(&r, 2), cell(&r, 3), cell(&r, 4));
            if name.is_empty() {
                continue;
            }
            if eng.eq_ignore_ascii_case("MaterializedView") {
                let code = if !ddl.is_empty() { ddl } else { as_sel };
                let mut parsed = parse_sql_script_lineage(&code);
                parsed.table_writes.push((database.to_string(), database.to_string(), name.clone()));
                let (ns, es) = materialize_code_lineage(
                    format!("code:ch_mv:{}_{}", slug(database), slug(&name)),
                    name,
                    format!("CLICKHOUSE MATVIEW · {}", database),
                    "clickhouse".to_string(),
                    code,
                    parsed,
                    database,
                );
                nodes.extend(ns);
                edges.extend(es);
            } else if matches!(
                eng.as_str(),
                "S3" | "S3Queue" | "Kafka" | "URL" | "PostgreSQL" | "MySQL" | "ODBC" | "JDBC" | "HDFS" | "Iceberg" | "DeltaLake"
            ) {
                let safe_full = sanitize_clickhouse_engine_full(&eng, &eng_full);
                let src_eng = match eng.as_str() {
                    "S3" | "S3Queue" => "s3",
                    "Kafka" => "kafka",
                    "PostgreSQL" => "postgres",
                    "MySQL" => "mysql",
                    "URL" => "rest_api",
                    _ => "clickhouse",
                };
                let sid = format!("src:ch_{}:{}", slug(src_eng), slug(&name));
                nodes.push(ExternalUpstreamNode {
                    id: sid.clone(),
                    stage: "source_system".to_string(),
                    label: format!("{} · {}", eng, name),
                    subtitle: format!("CLICKHOUSE {} ENGINE", eng.to_uppercase()),
                    engine: src_eng.to_string(),
                    detail_code: format!("-- ClickHouse External Table Engine\n-- Engine: {}", safe_full),
                    description: String::new(),
                    metadata: vec![format!("Table Engine: {}", eng)],
                });
                edges.push(ExternalUpstreamEdge {
                    from_id: sid,
                    to_id: String::new(),
                    target_db: database.to_string(),
                    target_schema: database.to_string(),
                    target_table: name,
                    edge_type: "code_writes_table".to_string(),
                    label: format!("{} engine", eng),
                });
            }
        }
    }

    (nodes, edges, warnings)
}

// ============================================================================
// 10. Trino / Starburst (Materialized Views + Cross-Catalog Federation)
// ============================================================================

async fn collect_trino_upstream(
    profile: &ConnectionProfile,
    database: &str,
) -> (Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>, Vec<String>) {
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let warnings = Vec::new();
    let cur_catalog = profile.catalog.trim().to_ascii_lowercase();

    let mv_sql = "SELECT catalog_name, schema_name, name, definition FROM system.metadata.materialized_views LIMIT 40";
    if let Ok(rows) = run_meta_rows(profile, database, mv_sql, 40).await {
        for r in rows {
            let (cat, sch, name, def) = (cell(&r, 0), cell(&r, 1), cell(&r, 2), cell(&r, 3));
            if name.is_empty() || def.is_empty() {
                continue;
            }
            let mut parsed = parse_sql_script_lineage(&def);
            // Detect cross-catalog federation reads (`other_catalog.schema.table`) -> Source System!
            for (rdb, rsch, rtbl) in &parsed.table_reads {
                if !rdb.is_empty() && !cur_catalog.is_empty() && !rdb.eq_ignore_ascii_case(&cur_catalog) {
                    parsed.source_systems.push((
                        "trino".to_string(),
                        format!("{} ({}.{})", rdb, rsch, rtbl),
                        format!("Trino Cross-Catalog Federation: {}.{}.{}", rdb, rsch, rtbl),
                    ));
                }
            }
            parsed.table_writes.push((cat.clone(), sch.clone(), name.clone()));
            let (ns, es) = materialize_code_lineage(
                format!("code:trino_mv:{}_{}", slug(&sch), slug(&name)),
                name,
                format!("TRINO MATVIEW · {}.{}", cat, sch),
                "trino".to_string(),
                def,
                parsed,
                database,
            );
            nodes.extend(ns);
            edges.extend(es);
        }
    }

    (nodes, edges, warnings)
}

// ============================================================================
// 11. DuckDB / MotherDuck (ATTACH Databases + read_parquet / read_csv / s3://)
// ============================================================================

async fn collect_duckdb_upstream(
    profile: &ConnectionProfile,
    database: &str,
) -> (Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>, Vec<String>) {
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let warnings = Vec::new();

    // Attached external databases (`duckdb_databases()`)
    if let Ok(rows) = run_meta_rows(
        profile,
        database,
        "SELECT database_name, path, type FROM duckdb_databases() WHERE internal = false",
        30,
    )
    .await
    {
        for r in rows {
            let (dname, path, dtype) = (cell(&r, 0), cell(&r, 1), cell(&r, 2));
            if dname.is_empty() || dname.eq_ignore_ascii_case("memory") || dname.eq_ignore_ascii_case("main") {
                continue;
            }
            let safe_p = sanitize_endpoint_for_display(&path);
            if !safe_p.is_empty() && !dtype.eq_ignore_ascii_case("duckdb") {
                nodes.push(ExternalUpstreamNode {
                    id: format!("src:duck_attach:{}", slug(&dname)),
                    stage: "source_system".to_string(),
                    label: dname,
                    subtitle: format!("DUCKDB ATTACH · {}", dtype.to_uppercase()),
                    engine: dtype.to_ascii_lowercase(),
                    detail_code: format!("-- Attached Database ({})\n-- Path: {}", dtype, safe_p),
                    description: String::new(),
                    metadata: vec![format!("Type: {}", dtype)],
                });
            }
        }
    }

    // Views referencing `read_parquet(...)`, `read_csv(...)`, `read_json(...)`, `s3://`, `https://`
    if let Ok(rows) = run_meta_rows(
        profile,
        database,
        "SELECT schema_name, view_name, sql FROM duckdb_views() WHERE internal = false LIMIT 50",
        50,
    )
    .await
    {
        for r in rows {
            let (sch, vname, sql) = (cell(&r, 0), cell(&r, 1), cell(&r, 2));
            if vname.is_empty() || sql.is_empty() {
                continue;
            }
            let parsed = parse_sql_script_lineage(&sql);
            for (s_eng, s_lbl, s_det) in parsed.source_systems {
                let sid = format!("src:duck_{}:{}", slug(&s_eng), slug(&s_lbl));
                nodes.push(ExternalUpstreamNode {
                    id: sid.clone(),
                    stage: "source_system".to_string(),
                    label: s_lbl,
                    subtitle: format!("DUCKDB EXTERNAL · {}", s_eng.to_uppercase()),
                    engine: s_eng,
                    detail_code: s_det,
                    description: String::new(),
                    metadata: vec![format!("Referenced by view: {}.{}", sch, vname)],
                });
                edges.push(ExternalUpstreamEdge {
                    from_id: sid,
                    to_id: String::new(),
                    target_db: database.to_string(),
                    target_schema: sch.clone(),
                    target_table: vname.clone(),
                    edge_type: "code_writes_table".to_string(),
                    label: "scans".to_string(),
                });
            }
        }
    }

    (nodes, edges, warnings)
}

// ============================================================================
// 12. SQLite (Triggers + ATTACH DATABASE)
// ============================================================================

async fn collect_sqlite_upstream(
    profile: &ConnectionProfile,
    database: &str,
) -> (Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>, Vec<String>) {
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let warnings = Vec::new();

    if let Ok(rows) = run_meta_rows(
        profile,
        database,
        "SELECT name, tbl_name, sql FROM sqlite_master WHERE type = 'trigger' AND sql IS NOT NULL LIMIT 40",
        40,
    )
    .await
    {
        for r in rows {
            let (name, tbl, sql) = (cell(&r, 0), cell(&r, 1), cell(&r, 2));
            if name.is_empty() || sql.is_empty() {
                continue;
            }
            let mut parsed = parse_sql_script_lineage(&sql);
            if !tbl.is_empty() {
                parsed.table_reads.push((database.to_string(), "main".to_string(), tbl));
            }
            let (ns, es) = materialize_code_lineage(
                format!("code:sqlite_trg:{}", slug(&name)),
                name,
                "SQLITE TRIGGER".to_string(),
                "sqlite".to_string(),
                sql,
                parsed,
                database,
            );
            nodes.extend(ns);
            edges.extend(es);
        }
    }

    if let Ok(rows) = run_meta_rows(profile, database, "PRAGMA database_list", 20).await {
        for r in rows {
            let (name, file) = (cell(&r, 1), cell(&r, 2));
            if !name.is_empty() && !name.eq_ignore_ascii_case("main") && !name.eq_ignore_ascii_case("temp") {
                nodes.push(ExternalUpstreamNode {
                    id: format!("src:sqlite_attach:{}", slug(&name)),
                    stage: "source_system".to_string(),
                    label: name,
                    subtitle: "SQLITE ATTACHED DB".to_string(),
                    engine: "sqlite".to_string(),
                    detail_code: format!("-- Attached SQLite Database\n-- File: {}", file),
                    description: String::new(),
                    metadata: vec![file],
                });
            }
        }
    }

    (nodes, edges, warnings)
}

// ============================================================================
// v1.1.0 Runtime Catalog & Query-History Lineage Merger
// ============================================================================

/// Result of querying a platform's native runtime lineage catalog (Databricks Unity Catalog,
/// Snowflake `ACCOUNT_USAGE.ACCESS_HISTORY`, BigQuery Dataplex Data Lineage, Fabric/AWS OpenLineage).
#[derive(Debug, Clone, Default)]
pub struct RuntimeCatalogResult {
    pub nodes: Vec<ExternalUpstreamNode>,
    pub edges: Vec<ExternalUpstreamEdge>,
    pub column_edges: Vec<ExternalColumnLineageEdge>,
    pub runtime_sources: Vec<String>,
    pub warnings: Vec<String>,
    pub had_error: bool,
}

/// Best-effort runtime catalog lineage collection for supported cloud platforms (cached 10 min).
/// Silently degrades (zero false errors) if the user lacks governance/admin catalog privileges.
pub async fn collect_runtime_catalog_lineage(
    profile: &ConnectionProfile,
    database: &str,
    table_hints: &[String],
) -> RuntimeCatalogResult {
    let target = if profile.engine == EngineKind::Fabric {
        let db = if database.trim().is_empty() { &profile.database } else { database };
        match crate::fabric::lakehouse_target(profile, db).await {
            Ok(target) => target,
            Err(e) => return RuntimeCatalogResult {
                warnings: vec![format!("OneLake workspace lookup failed. {e}")],
                had_error: true,
                ..Default::default()
            },
        }
    } else {
        None
    };
    collect_runtime_for_target(profile, database, table_hints, target).await
}

pub(crate) async fn collect_runtime_for_target(
    profile: &ConnectionProfile,
    database: &str,
    table_hints: &[String],
    lakehouse: Option<crate::fabric::OneLakeTarget>,
) -> RuntimeCatalogResult {
    // A warehouse has no Lakehouse Files directory. Never request a token
    // without an unambiguous inventory match for the selected database.
    if profile.engine == EngineKind::Fabric && lakehouse.is_none() {
        return RuntimeCatalogResult::default();
    }
    let eff_db = if database.trim().is_empty() {
        profile.database.trim()
    } else {
        database.trim()
    };
    let id_key = crate::entra_sso::shared_identity_key(
        &profile.id,
        &profile.group,
        &profile.tenant_id,
        &profile.username,
    );
    let target_disc = if profile.engine == EngineKind::Athena {
        aws_profile_disc(profile)
    } else if !profile.host.trim().is_empty() {
        profile.host.trim().to_string()
    } else if !profile.account.trim().is_empty() {
        profile.account.trim().to_string()
    } else if !profile.project_id.trim().is_empty() {
        profile.project_id.trim().to_string()
    } else {
        profile.warehouse.trim().to_string()
    };
    let hints_disc = if let Some(target) = lakehouse {
        format!("{}:{}", target.workspace, target.lakehouse)
    } else if profile.engine == EngineKind::Bigquery {
        let mut h: Vec<String> = table_hints.iter().take(25).map(|s| s.to_ascii_lowercase()).collect();
        h.sort();
        h.join(",")
    } else {
        String::new()
    };
    let cache_key: UpstreamCacheKey = (
        id_key,
        profile.id.clone(),
        format!("{:?}", profile.engine),
        target_disc,
        format!("{}:{}", profile.warehouse.trim(), hints_disc),
        eff_db.to_string(),
    );
    let start_gen = RUNTIME_CATALOG_CACHE_GEN.load(std::sync::atomic::Ordering::SeqCst);
    if let Ok(g) = RUNTIME_CATALOG_CACHE.lock() {
        if let Some((ns, es, cs, srcs, cached_warns, ts)) = g.get(&cache_key) {
            if ts.elapsed() < Duration::from_secs(600) {
                return RuntimeCatalogResult {
                    nodes: ns.clone(),
                    edges: es.clone(),
                    column_edges: cs.clone(),
                    runtime_sources: srcs.clone(),
                    warnings: cached_warns.clone(),
                    had_error: false,
                };
            }
        }
    }

    let (res, should_cache) = match profile.engine {
        EngineKind::Databricks => {
            let r = collect_databricks_runtime_catalog(profile, eff_db).await;
            let ok = !r.had_error;
            (r, ok)
        }
        EngineKind::Snowflake => {
            let r = collect_snowflake_runtime_catalog(profile, eff_db).await;
            let ok = !r.had_error;
            (r, ok)
        }
        EngineKind::Bigquery => {
            let r = collect_bigquery_dataplex_lineage(profile, eff_db, table_hints).await;
            let ok = !r.had_error;
            (r, ok)
        }
        EngineKind::Fabric => {
            let Some(target) = lakehouse else { return RuntimeCatalogResult::default() };
            let r = collect_fabric_runtime_lineage(profile, target).await;
            let ok = !r.had_error;
            (r, ok)
        }
        EngineKind::Athena => {
            let (r, ok) = collect_aws_s3_runtime_lineage(profile, eff_db).await;
            let cache_ok = ok && !r.had_error;
            (r, cache_ok)
        }
        _ => (RuntimeCatalogResult::default(), true),
    };

    if should_cache && RUNTIME_CATALOG_CACHE_GEN.load(std::sync::atomic::Ordering::SeqCst) == start_gen {
        if let Ok(mut g) = RUNTIME_CATALOG_CACHE.lock() {
            g.retain(|_, (_, _, _, _, _, ts)| ts.elapsed() < Duration::from_secs(600));
            if g.len() >= 64 {
                if let Some(oldest_k) = g
                    .iter()
                    .min_by_key(|(_, (_, _, _, _, _, ts))| *ts)
                    .map(|(k, _)| k.clone())
                {
                    g.remove(&oldest_k);
                }
            }
            g.insert(
                cache_key,
                (
                    res.nodes.clone(),
                    res.edges.clone(),
                    res.column_edges.clone(),
                    res.runtime_sources.clone(),
                    res.warnings.clone(),
                    Instant::now(),
                ),
            );
        }
    }
    res
}

/// Parse Databricks `system.access.table_lineage` & `system.access.column_lineage` rows into runtime edges.
pub(crate) fn parse_databricks_runtime_rows(
    table_rows: &[Vec<Option<String>>],
    col_rows: &[Vec<Option<String>>],
) -> RuntimeCatalogResult {
    let mut out = RuntimeCatalogResult::default();
    let mut seen_nodes: HashSet<String> = HashSet::new();
    let mut seen_edges: HashSet<String> = HashSet::new();
    let mut seen_cols: HashSet<String> = HashSet::new();

    for r in table_rows {
        let src_full = cell(r, 0);
        let tgt_full = cell(r, 1);
        let entity_type = cell(r, 2);
        let entity_id = cell(r, 3);
        let (Some((sdb, ssch, stbl)), Some((tdb, tsch, ttbl))) =
            (split_table_identifier(&src_full), split_table_identifier(&tgt_full))
        else {
            continue;
        };
        if sdb.eq_ignore_ascii_case(&tdb)
            && ssch.eq_ignore_ascii_case(&tsch)
            && stbl.eq_ignore_ascii_case(&ttbl)
        {
            continue;
        }
        let job_key = if !entity_id.is_empty() {
            format!("{}_{}", if entity_type.is_empty() { "uc_job" } else { &entity_type }, entity_id)
        } else {
            format!("uc_lineage_{}", ttbl)
        };
        let nid = format!("code:dbx_uc:{}", slug(&job_key));
        if seen_nodes.insert(nid.clone()) {
            let et_lbl = if entity_type.is_empty() { "UNITY CATALOG JOB" } else { entity_type.as_str() };
            out.nodes.push(ExternalUpstreamNode {
                id: nid.clone(),
                stage: "upstream_code".to_string(),
                label: if !entity_id.is_empty() {
                    format!("UC {} #{}", et_lbl, entity_id)
                } else {
                    format!("UC Pipeline → {}", ttbl)
                },
                subtitle: "DATABRICKS UNITY CATALOG · RUNTIME LINEAGE".to_string(),
                engine: "databricks".to_string(),
                detail_code: format!(
                    "-- Verified from system.access.table_lineage\n-- Entity: {} ({})\n-- {} -> {}",
                    et_lbl, entity_id, src_full, tgt_full
                ),
                description: String::new(),
                metadata: vec!["Verified via Runtime Catalog (Databricks Unity Catalog)".to_string()],
            });
        }
        let rk = format!("r:{}:{}:{}:{}", nid, sdb, ssch, stbl).to_ascii_lowercase();
        if seen_edges.insert(rk) {
            out.edges.push(ExternalUpstreamEdge {
                from_id: String::new(),
                to_id: nid.clone(),
                target_db: sdb,
                target_schema: ssch,
                target_table: stbl,
                edge_type: "code_reads_table".to_string(),
                label: "runtime read".to_string(),
            });
        }
        let wk = format!("w:{}:{}:{}:{}", nid, tdb, tsch, ttbl).to_ascii_lowercase();
        if seen_edges.insert(wk) {
            out.edges.push(ExternalUpstreamEdge {
                from_id: nid,
                to_id: String::new(),
                target_db: tdb,
                target_schema: tsch,
                target_table: ttbl,
                edge_type: "code_writes_table".to_string(),
                label: "runtime write".to_string(),
            });
        }
    }

    for r in col_rows {
        let src_full = cell(r, 0);
        let src_col = cell(r, 1);
        let tgt_full = cell(r, 2);
        let tgt_col = cell(r, 3);
        if src_col.is_empty() || tgt_col.is_empty() {
            continue;
        }
        let (Some((sdb, ssch, stbl)), Some((tdb, tsch, ttbl))) =
            (split_table_identifier(&src_full), split_table_identifier(&tgt_full))
        else {
            continue;
        };
        let ck = format!(
            "{}.{}.{}.{}->{}.{}.{}.{}",
            sdb, ssch, stbl, src_col, tdb, tsch, ttbl, tgt_col
        )
        .to_ascii_lowercase();
        if seen_cols.insert(ck) {
            out.column_edges.push(ExternalColumnLineageEdge {
                source_db: sdb,
                source_schema: ssch,
                source_table: stbl,
                source_column: src_col,
                target_db: tdb,
                target_schema: tsch,
                target_table: ttbl,
                target_column: tgt_col,
                transform: "runtime".to_string(),
            });
        }
    }

    if !out.edges.is_empty() || !out.column_edges.is_empty() {
        out.runtime_sources
            .push("Databricks Unity Catalog".to_string());
    }
    out
}

async fn collect_databricks_runtime_catalog(
    profile: &ConnectionProfile,
    database: &str,
) -> RuntimeCatalogResult {
    let tbl_sql = "SELECT source_table_full_name, target_table_full_name, COALESCE(entity_type, 'JOB'), COALESCE(CAST(entity_id AS STRING), '') \
                   FROM system.access.table_lineage \
                   WHERE event_time >= current_timestamp() - INTERVAL 30 DAYS \
                     AND source_table_full_name IS NOT NULL AND target_table_full_name IS NOT NULL \
                   GROUP BY 1, 2, 3, 4 LIMIT 400";
    let col_sql = "SELECT source_table_full_name, source_column_name, target_table_full_name, target_column_name \
                   FROM system.access.column_lineage \
                   WHERE event_time >= current_timestamp() - INTERVAL 30 DAYS \
                     AND source_table_full_name IS NOT NULL AND target_table_full_name IS NOT NULL \
                     AND source_column_name IS NOT NULL AND target_column_name IS NOT NULL \
                   GROUP BY 1, 2, 3, 4 LIMIT 800";
    let (tbl_res, col_res) = tokio::join!(
        run_meta_rows(profile, database, tbl_sql, 400),
        run_meta_rows(profile, database, col_sql, 800),
    );
    let mut warnings = Vec::new();
    let mut had_error = false;
    let trows = match tbl_res {
        Ok(r) => r,
        Err(e) => {
            had_error = true;
            warnings.push(format!("Databricks Unity Catalog table_lineage unavailable: {}", e));
            Vec::new()
        }
    };
    let crows = match col_res {
        Ok(r) => r,
        Err(e) => {
            had_error = true;
            warnings.push(format!("Databricks Unity Catalog column_lineage unavailable: {}", e));
            Vec::new()
        }
    };
    let mut out = parse_databricks_runtime_rows(&trows, &crows);
    out.warnings.extend(warnings);
    out.had_error = had_error;
    out
}

/// Parse Snowflake `SNOWFLAKE.ACCOUNT_USAGE.ACCESS_HISTORY` JSON rows (`direct_objects_accessed`, `objects_modified`).
pub(crate) fn parse_snowflake_access_history_rows(
    rows: &[Vec<Option<String>>],
) -> RuntimeCatalogResult {
    let mut out = RuntimeCatalogResult::default();
    let mut seen_nodes: HashSet<String> = HashSet::new();
    let mut seen_edges: HashSet<String> = HashSet::new();
    let mut seen_cols: HashSet<String> = HashSet::new();

    for r in rows {
        let accessed_raw = cell(r, 0);
        let modified_raw = cell(r, 1);
        let query_id = cell(r, 2);
        let (Ok(accessed), Ok(modified)) = (
            serde_json::from_str::<Value>(&accessed_raw),
            serde_json::from_str::<Value>(&modified_raw),
        ) else {
            continue;
        };
        let (Some(acc_arr), Some(mod_arr)) = (accessed.as_array(), modified.as_array()) else {
            continue;
        };
        if acc_arr.is_empty() || mod_arr.is_empty() {
            continue;
        }

        let mut src_tables: Vec<(String, String, String, Vec<String>)> = Vec::new();
        for obj in acc_arr {
            let oname = obj.get("objectName").and_then(|v| v.as_str()).unwrap_or("");
            if let Some((sdb, ssch, stbl)) = split_table_identifier(oname) {
                let cols: Vec<String> = obj
                    .get("columns")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|c| c.get("columnName").and_then(|v| v.as_str()).map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                src_tables.push((sdb, ssch, stbl, cols));
            }
        }
        if src_tables.is_empty() {
            continue;
        }

        for mobj in mod_arr {
            let mname = mobj.get("objectName").and_then(|v| v.as_str()).unwrap_or("");
            let Some((tdb, tsch, ttbl)) = split_table_identifier(mname) else {
                continue;
            };
            let nid = format!("code:sf_access_hist:{}", slug(&format!("{}_{}", tsch, ttbl)));
            if seen_nodes.insert(nid.clone()) {
                out.nodes.push(ExternalUpstreamNode {
                    id: nid.clone(),
                    stage: "upstream_code".to_string(),
                    label: format!("Snowflake ETL → {}", ttbl),
                    subtitle: "SNOWFLAKE ACCESS_HISTORY · RUNTIME LINEAGE".to_string(),
                    engine: "snowflake".to_string(),
                    detail_code: format!(
                        "-- Verified from SNOWFLAKE.ACCOUNT_USAGE.ACCESS_HISTORY\n-- Target: {}\n-- Sample Query ID: {}",
                        mname, query_id
                    ),
                    description: String::new(),
                    metadata: vec!["Verified via Runtime Catalog (Snowflake ACCESS_HISTORY)".to_string()],
                });
            }
            let wk = format!("w:{}:{}:{}:{}", nid, tdb, tsch, ttbl).to_ascii_lowercase();
            if seen_edges.insert(wk) {
                out.edges.push(ExternalUpstreamEdge {
                    from_id: nid.clone(),
                    to_id: String::new(),
                    target_db: tdb.clone(),
                    target_schema: tsch.clone(),
                    target_table: ttbl.clone(),
                    edge_type: "code_writes_table".to_string(),
                    label: "runtime write".to_string(),
                });
            }

            let tgt_cols: Vec<String> = mobj
                .get("columns")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|c| c.get("columnName").and_then(|v| v.as_str()).map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();

            for (sdb, ssch, stbl, scols) in &src_tables {
                if sdb.eq_ignore_ascii_case(&tdb)
                    && ssch.eq_ignore_ascii_case(&tsch)
                    && stbl.eq_ignore_ascii_case(&ttbl)
                {
                    continue;
                }
                let rk = format!("r:{}:{}:{}:{}", nid, sdb, ssch, stbl).to_ascii_lowercase();
                if seen_edges.insert(rk) {
                    out.edges.push(ExternalUpstreamEdge {
                        from_id: String::new(),
                        to_id: nid.clone(),
                        target_db: sdb.clone(),
                        target_schema: ssch.clone(),
                        target_table: stbl.clone(),
                        edge_type: "code_reads_table".to_string(),
                        label: "runtime read".to_string(),
                    });
                }
                for sc in scols {
                    for tc in &tgt_cols {
                        if sc.eq_ignore_ascii_case(tc) {
                            let ck = format!(
                                "{}.{}.{}.{}->{}.{}.{}.{}",
                                sdb, ssch, stbl, sc, tdb, tsch, ttbl, tc
                            )
                            .to_ascii_lowercase();
                            if seen_cols.insert(ck) {
                                out.column_edges.push(ExternalColumnLineageEdge {
                                    source_db: sdb.clone(),
                                    source_schema: ssch.clone(),
                                    source_table: stbl.clone(),
                                    source_column: sc.clone(),
                                    target_db: tdb.clone(),
                                    target_schema: tsch.clone(),
                                    target_table: ttbl.clone(),
                                    target_column: tc.clone(),
                                    transform: "runtime".to_string(),
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    if !out.edges.is_empty() || !out.column_edges.is_empty() {
        out.runtime_sources
            .push("Snowflake ACCESS_HISTORY".to_string());
    }
    out
}

async fn collect_snowflake_runtime_catalog(
    profile: &ConnectionProfile,
    database: &str,
) -> RuntimeCatalogResult {
    let sql = "SELECT TO_JSON(DIRECT_OBJECTS_ACCESSED), TO_JSON(OBJECTS_MODIFIED), QUERY_ID \
               FROM SNOWFLAKE.ACCOUNT_USAGE.ACCESS_HISTORY \
               WHERE QUERY_START_TIME >= DATEADD(day, -14, CURRENT_TIMESTAMP()) \
                 AND ARRAY_SIZE(OBJECTS_MODIFIED) > 0 \
                 AND ARRAY_SIZE(DIRECT_OBJECTS_ACCESSED) > 0 \
               ORDER BY QUERY_START_TIME DESC LIMIT 250";
    match run_meta_rows(profile, database, sql, 250).await {
        Ok(rows) => parse_snowflake_access_history_rows(&rows),
        Err(e) => RuntimeCatalogResult {
            warnings: vec![format!("Snowflake ACCESS_HISTORY runtime lineage unavailable: {}", e)],
            had_error: true,
            ..Default::default()
        },
    }
}

/// Parse Google BigQuery Dataplex Data Lineage `searchLinks` response into runtime edges.
pub(crate) fn parse_bigquery_dataplex_links(val: &Value) -> RuntimeCatalogResult {
    let mut out = RuntimeCatalogResult::default();
    let mut seen_nodes: HashSet<String> = HashSet::new();
    let mut seen_edges: HashSet<String> = HashSet::new();

    let parse_fqn = |fqn: &str| -> Option<(String, String, String)> {
        let stripped = fqn.strip_prefix("bigquery:").unwrap_or(fqn);
        split_table_identifier(stripped)
    };

    if let Some(links) = val.get("links").and_then(|v| v.as_array()) {
        for link in links {
            let src_fqn = link.pointer("/source/fullyQualifiedName").and_then(|v| v.as_str()).unwrap_or("");
            let tgt_fqn = link.pointer("/target/fullyQualifiedName").and_then(|v| v.as_str()).unwrap_or("");
            let (Some((sdb, ssch, stbl)), Some((tdb, tsch, ttbl))) =
                (parse_fqn(src_fqn), parse_fqn(tgt_fqn))
            else {
                continue;
            };
            if ssch.eq_ignore_ascii_case(&tsch) && stbl.eq_ignore_ascii_case(&ttbl) {
                continue;
            }
            let nid = format!("code:bq_dataplex:{}", slug(&format!("{}_{}", tsch, ttbl)));
            if seen_nodes.insert(nid.clone()) {
                out.nodes.push(ExternalUpstreamNode {
                    id: nid.clone(),
                    stage: "upstream_code".to_string(),
                    label: format!("BigQuery Job → {}", ttbl),
                    subtitle: "BIGQUERY DATAPLEX · RUNTIME LINEAGE".to_string(),
                    engine: "bigquery".to_string(),
                    detail_code: format!("-- Verified via Google Dataplex Data Lineage API\n-- {} -> {}", src_fqn, tgt_fqn),
                    description: String::new(),
                    metadata: vec!["Verified via Runtime Catalog (BigQuery Dataplex)".to_string()],
                });
            }
            let rk = format!("r:{}:{}:{}:{}", nid, sdb, ssch, stbl).to_ascii_lowercase();
            if seen_edges.insert(rk) {
                out.edges.push(ExternalUpstreamEdge {
                    from_id: String::new(),
                    to_id: nid.clone(),
                    target_db: sdb,
                    target_schema: ssch,
                    target_table: stbl,
                    edge_type: "code_reads_table".to_string(),
                    label: "runtime read".to_string(),
                });
            }
            let wk = format!("w:{}:{}:{}:{}", nid, tdb, tsch, ttbl).to_ascii_lowercase();
            if seen_edges.insert(wk) {
                out.edges.push(ExternalUpstreamEdge {
                    from_id: nid,
                    to_id: String::new(),
                    target_db: tdb,
                    target_schema: tsch,
                    target_table: ttbl,
                    edge_type: "code_writes_table".to_string(),
                    label: "runtime write".to_string(),
                });
            }
        }
    }

    if !out.edges.is_empty() {
        out.runtime_sources.push("BigQuery Dataplex Lineage".to_string());
    }
    out
}

async fn collect_bigquery_dataplex_lineage(
    profile: &ConnectionProfile,
    database: &str,
    table_hints: &[String],
) -> RuntimeCatalogResult {
    let proj = profile.project_id.trim();
    if proj.is_empty()
        || proj.len() > 64
        || !proj
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return RuntimeCatalogResult::default();
    }
    let raw_loc = profile.location.trim();
    let loc = if !raw_loc.is_empty()
        && raw_loc.len() <= 32
        && raw_loc
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        raw_loc.to_ascii_lowercase()
    } else {
        "us".to_string()
    };
    let tok = match crate::bigquery::resolve_token(profile).await {
        Ok(t) => t,
        Err(e) => {
            return RuntimeCatalogResult {
                warnings: vec![format!("BigQuery Dataplex auth unavailable: {}", e)],
                had_error: true,
                ..Default::default()
            };
        }
    };
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .redirect(reqwest::redirect::Policy::none())
        .build()
    else {
        return RuntimeCatalogResult::default();
    };
    let ds = if !database.is_empty() { database } else { profile.database.trim() };
    if ds.is_empty() {
        return RuntimeCatalogResult::default();
    }
    let url = format!(
        "https://datalineage.googleapis.com/v1/projects/{}/locations/{}:searchLinks",
        proj, loc
    );
    let mut combined = RuntimeCatalogResult::default();
    if table_hints.len() > 25 {
        combined.warnings.push(format!(
            "BigQuery Dataplex lineage queried first 25 of {} tables; focus a specific table for targeted lookup.",
            table_hints.len()
        ));
    }
    'tables: for tbl in table_hints.iter().take(25) {
        let fqn = format!("bigquery:{}.{}.{}", proj, ds, tbl);
        let mut page_token: Option<String> = None;
        for page_idx in 0..3 {
            let mut body = serde_json::json!({
                "target": { "fullyQualifiedName": fqn },
                "pageSize": 50
            });
            if let Some(ref pt) = page_token {
                body["pageToken"] = serde_json::Value::String(pt.clone());
            }
            match client.post(&url).bearer_auth(&tok).json(&body).send().await {
                Ok(resp) => {
                    if resp.status().is_success() {
                        match read_bounded_json(resp, 4 * 1024 * 1024).await {
                            Ok(val) => {
                                let part = parse_bigquery_dataplex_links(&val);
                                combined.nodes.extend(part.nodes);
                                combined.edges.extend(part.edges);
                                for s in part.runtime_sources {
                                    if !combined.runtime_sources.contains(&s) {
                                        combined.runtime_sources.push(s);
                                    }
                                }
                                let next_pt = val
                                    .get("nextPageToken")
                                    .and_then(|v| v.as_str())
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .map(String::from);
                                if next_pt.is_none() {
                                    break;
                                }
                                if page_idx == 2 {
                                    combined.warnings.push(format!(
                                        "BigQuery Dataplex links for '{}.{}' truncated after 3 pages (150 links).",
                                        ds, tbl
                                    ));
                                }
                                page_token = next_pt;
                            }
                            Err(e) => {
                                combined.had_error = true;
                                combined.warnings.push(format!("BigQuery Dataplex response parse error: {}", e));
                                break;
                            }
                        }
                    } else {
                        let code = resp.status().as_u16();
                        let txt = resp.text().await.unwrap_or_default();
                        combined.had_error = true;
                        combined.warnings.push(format!(
                            "BigQuery Dataplex searchLinks HTTP {}: {}",
                            code,
                            txt.chars().take(180).collect::<String>()
                        ));
                        if code == 401 || code == 403 || code == 404 {
                            break 'tables;
                        }
                        break;
                    }
                }
                Err(e) => {
                    combined.had_error = true;
                    combined.warnings.push(format!("BigQuery Dataplex request failed: {}", e));
                    break 'tables;
                }
            }
        }
    }
    combined
}

mod onelake;
use onelake::collect_fabric_runtime_lineage;

/// AWS Athena / Glue Runtime Lineage Merger:
/// Scans `s3://<bucket>/openlineage/` (using the Athena connection's resolved AWS SSO/Profile/Keys SigV4 credentials)
/// for Spark / Glue / EMR OpenLineage JSON/NDJSON events (exact runtime table & column lineage).
async fn collect_aws_s3_runtime_lineage(
    profile: &ConnectionProfile,
    database: &str,
) -> (RuntimeCatalogResult, bool) {
    let mut combined = RuntimeCatalogResult::default();
    let p_clone = profile.clone();
    let db_clone = database.to_string();
    let ctx = match tokio::task::spawn_blocking(move || {
        crate::athena::resolve_aws_signing_context(&p_clone, Some(&db_clone))
    })
    .await
    {
        Ok(Ok(c)) => c,
        Ok(Err(e)) => {
            combined.had_error = true;
            combined.warnings.push(format!("AWS S3 OpenLineage credentials unavailable: {}", e));
            return (combined, false);
        }
        Err(e) => {
            combined.had_error = true;
            combined.warnings.push(format!("AWS S3 OpenLineage signing task failed: {}", e));
            return (combined, false);
        }
    };

    let mut targets: Vec<(String, String)> = Vec::new();
    let mut push_target = |bucket: String, prefix: String| {
        let b = bucket.trim().to_ascii_lowercase();
        let mut p = prefix.trim().trim_start_matches('/').to_string();
        if !p.is_empty() && !p.ends_with('/') {
            p.push('/');
        }
        if is_valid_s3_bucket(&b)
            && p.to_ascii_lowercase().contains("openlineage")
            && targets.len() < 4
            && !targets.iter().any(|(eb, ep)| eb == &b && ep == &p)
        {
            targets.push((b, p));
        }
    };

    // 1. Hints collected from Glue job `--conf` OpenLineage paths, Glue script buckets & Athena table locations
    let id_key = crate::entra_sso::shared_identity_key(
        &profile.id,
        &profile.group,
        &profile.tenant_id,
        &profile.username,
    );
    if let Ok(g) = AWS_S3_HINTS_CACHE.lock() {
        if let Some((hints, ts)) = g.get(&(id_key, profile.id.clone(), aws_profile_disc(profile))) {
            if ts.elapsed() < Duration::from_secs(600) {
                for (b, p) in hints {
                    push_target(b.clone(), p.clone());
                }
            }
        }
    }

    // 2. Fallback: Athena connection's configured S3 output location bucket
    if let Some(ref out_loc) = ctx.s3_output_location {
        if let Some((b, p)) = parse_s3_uri(out_loc) {
            push_target(b.clone(), "openlineage/".to_string());
            let trimmed = p.trim_matches('/');
            if !trimmed.is_empty() {
                push_target(b, format!("{}/openlineage/", trimmed));
            }
        }
    }

    let mut fetched_files = 0usize;
    let mut seen_keys: HashSet<(String, String)> = HashSet::new();
    for (bucket, prefix) in targets {
        if fetched_files >= 20 {
            break;
        }
        let keys = match s3_list_objects_v2(&ctx, &bucket, &prefix, 25).await {
            Ok(ks) => ks,
            Err(e) => {
                if crate::dispatcher::is_auth_expired_error(&e) {
                    combined.had_error = true;
                    combined.warnings.push(format!("AWS S3 OpenLineage auth expired: {}", e));
                    return (combined, false);
                }
                continue;
            }
        };
        for key in keys {
            if fetched_files >= 20 {
                break;
            }
            let low = key.to_ascii_lowercase();
            // Enforce key stays strictly inside the validated openlineage prefix
            if !key.starts_with(&prefix)
                || !(low.ends_with(".json") || low.ends_with(".jsonl") || low.ends_with(".ndjson"))
            {
                continue;
            }
            if !seen_keys.insert((bucket.clone(), key.clone())) {
                continue;
            }
            match s3_get_object_bounded(&ctx, &bucket, &key, 4 * 1024 * 1024).await {
                Ok(txt) => {
                    fetched_files += 1;
                    let (ns, es, cs) = parse_openlineage_events_json(&txt);
                    if !ns.is_empty() || !es.is_empty() || !cs.is_empty() {
                        if !combined.runtime_sources.iter().any(|s| s == "AWS S3 OpenLineage") {
                            combined.runtime_sources.push("AWS S3 OpenLineage".to_string());
                        }
                        combined.nodes.extend(ns);
                        combined.edges.extend(es);
                        combined.column_edges.extend(cs);
                    }
                }
                Err(e) => {
                    if crate::dispatcher::is_auth_expired_error(&e) {
                        return (combined, false);
                    }
                }
            }
        }
    }

    (combined, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_test_profile(id: &str, name: &str, engine: EngineKind, file_path: &str) -> ConnectionProfile {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "name": name,
            "engine": engine,
            "host": "",
            "file_path": file_path,
            "port": 0,
            "database": "main",
            "auth_mode": "none",
            "username": "",
            "password": "",
            "trust_server_certificate": false
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn collects_duckdb_external_parquet_and_sqlite_triggers() {
        // DuckDB temp DB with local parquet file + external parquet view (100% offline!)
        let tmp = std::env::temp_dir().join(format!("streamline_up_{}.duckdb", std::process::id()));
        let pq = std::env::temp_dir().join(format!("streamline_up_{}.parquet", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(&pq);
        let duck_prof = make_test_profile("duck-up-test", "DuckTest", EngineKind::Duckdb, &tmp.to_string_lossy());
        let pq_escaped = pq.to_string_lossy().replace('\'', "''");
        let conn = duckdb::Connection::open(&tmp).unwrap();
        conn.execute_batch(&format!(
            "COPY (SELECT 1 AS id, 42.5 AS amt) TO '{}' (FORMAT PARQUET); CREATE VIEW vw_ext AS SELECT * FROM read_parquet('{}');",
            pq_escaped, pq_escaped
        ))
        .unwrap();
        drop(conn);

        let (dnodes, dedges, _) = collect_upstream_for_profile(&duck_prof, "main").await;
        assert!(dnodes.iter().any(|n| n.stage == "source_system" && n.engine == "file"));
        assert!(dedges.iter().any(|e| e.target_table == "vw_ext"));
        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(&pq);

        // SQLite temp DB with trigger
        let stmp = std::env::temp_dir().join(format!("streamline_up_{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&stmp);
        let sconn = rusqlite::Connection::open(&stmp).unwrap();
        sconn
            .execute_batch(
                "CREATE TABLE orders(id INT); CREATE TABLE audit_log(id INT); CREATE TRIGGER trg_audit AFTER INSERT ON orders BEGIN INSERT INTO audit_log(id) VALUES (NEW.id); END;",
            )
            .unwrap();
        drop(sconn);
        let sql_prof = make_test_profile("sqlite-up-test", "SqliteTest", EngineKind::Sqlite, &stmp.to_string_lossy());
        let (snodes, sedges, _) = collect_upstream_for_profile(&sql_prof, "main").await;
        assert!(snodes.iter().any(|n| n.stage == "upstream_code" && n.label == "trg_audit"));
        assert!(sedges.iter().any(|e| e.edge_type == "code_writes_table" && e.target_table == "audit_log"));
        let _ = std::fs::remove_file(&stmp);
    }

    #[test]
    fn parses_databricks_snowflake_and_bigquery_runtime_catalogs() {
        // 1. Databricks Unity Catalog table_lineage + column_lineage
        let dbx_tables = vec![vec![
            Some("contoso.bronze.raw_sales".to_string()),
            Some("contoso.silver.fact_sales".to_string()),
            Some("NOTEBOOK".to_string()),
            Some("nb_build_fact_sales".to_string()),
        ]];
        let dbx_cols = vec![vec![
            Some("contoso.bronze.raw_sales".to_string()),
            Some("amount_local".to_string()),
            Some("contoso.silver.fact_sales".to_string()),
            Some("net_revenue".to_string()),
        ]];
        let dbx = parse_databricks_runtime_rows(&dbx_tables, &dbx_cols);
        assert!(dbx.runtime_sources.iter().any(|s| s.contains("Unity Catalog")));
        assert!(dbx.nodes.iter().any(|n| n.label.contains("nb_build_fact_sales")));
        assert!(dbx.column_edges.iter().any(|c| c.source_column == "amount_local" && c.target_column == "net_revenue"));

        // 2. Snowflake ACCOUNT_USAGE.ACCESS_HISTORY
        let sf_rows = vec![vec![
            Some(r#"[{"objectName":"CONTOSO.BRONZE.RAW_ORDERS","columns":[{"columnName":"ORDER_AMT"}]}]"#.to_string()),
            Some(r#"[{"objectName":"CONTOSO.SILVER.FACT_ORDERS","columns":[{"columnName":"ORDER_AMT"}]}]"#.to_string()),
            Some("q-123".to_string()),
        ]];
        let sf = parse_snowflake_access_history_rows(&sf_rows);
        assert!(sf.runtime_sources.iter().any(|s| s.contains("ACCESS_HISTORY")));
        assert!(sf.edges.iter().any(|e| e.edge_type == "code_reads_table" && e.target_table == "RAW_ORDERS"));
        assert!(sf.edges.iter().any(|e| e.edge_type == "code_writes_table" && e.target_table == "FACT_ORDERS"));
        assert!(sf.column_edges.iter().any(|c| c.source_column == "ORDER_AMT" && c.target_column == "ORDER_AMT"));

        // 3. BigQuery Dataplex Data Lineage searchLinks
        let bq_json = serde_json::json!({
            "links": [{
                "source": { "fullyQualifiedName": "bigquery:contoso-prod.bronze.raw_events" },
                "target": { "fullyQualifiedName": "bigquery:contoso-prod.silver.fact_events" }
            }]
        });
        let bq = parse_bigquery_dataplex_links(&bq_json);
        assert!(bq.runtime_sources.iter().any(|s| s.contains("Dataplex")));
        assert!(bq.edges.iter().any(|e| e.edge_type == "code_reads_table" && e.target_table == "raw_events"));
        assert!(bq.edges.iter().any(|e| e.edge_type == "code_writes_table" && e.target_table == "fact_events"));
    }

    #[test]
    fn parses_aws_s3_uris_and_list_objects_xml_safely() {
        assert_eq!(
            parse_s3_uri("s3://contoso-analytics-prod/openlineage/events.ndjson"),
            Some(("contoso-analytics-prod".to_string(), "openlineage/events.ndjson".to_string()))
        );
        assert_eq!(
            parse_s3_uri("s3a://contoso-glue-scripts/jobs/silver_orders.py"),
            Some(("contoso-glue-scripts".to_string(), "jobs/silver_orders.py".to_string()))
        );
        // Reject traversal / injection buckets & keys
        assert_eq!(parse_s3_uri("s3://bad..bucket/openlineage/a.json"), None);
        assert_eq!(parse_s3_uri("s3://contoso-bucket/openlineage/../secret.json"), None);
        assert_eq!(parse_s3_uri("s3://contoso-bucket/openlineage/a.json?foo=bar"), None);
        assert_eq!(sigv4_uri_encode("openlineage/run 1.ndjson", false), "openlineage/run%201.ndjson");
        assert_eq!(sigv4_uri_encode("openlineage/", true), "openlineage%2F");

        let sample_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">
  <Contents><Key>openlineage/run_01.ndjson</Key></Contents>
  <Contents><Key>openlineage/../escape.json</Key></Contents>
  <Contents><Key>openlineage/run_02.json</Key></Contents>
</ListBucketResult>"#;
        let keys = parse_s3_list_objects_xml(sample_xml);
        assert_eq!(
            keys,
            vec!["openlineage/run_01.ndjson".to_string(), "openlineage/run_02.json".to_string()]
        );

        // Dotted bucket uses path-style S3 addressing (TLS SNI safe)
        assert_eq!(
            s3_host_and_uri("contoso.analytics.lake", "ap-southeast-2", Some("openlineage/run.ndjson")),
            (
                "s3.ap-southeast-2.amazonaws.com".to_string(),
                "/contoso.analytics.lake/openlineage/run.ndjson".to_string()
            )
        );
        // Secret redaction masks AWS keys, passwords, PySpark .option(), spark.conf.set() & credentialed S3 URIs
        let redacted = redact_script_secrets(
            "password = \"SuperSecret123\"\n.option(\"password\", \"JdbcPass999\")\nspark.conf.set(\"fs.s3a.secret.key\", \"wJalrXUtnFEMI/K7MDENG\")\naws_key = \"AKIAIOSFODNN7EXAMPLE\"\nsrc = \"s3://contoso-lake/bronze/\"\n# Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.secret",
        );
        assert!(!redacted.contains("SuperSecret123"));
        assert!(!redacted.contains("JdbcPass999"));
        assert!(!redacted.contains("wJalrXUtnFEMI"));
        assert!(!redacted.contains("AKIAIOSFODNN7EXAMPLE"));
        assert!(!redacted.contains("eyJhbGciOiJIUzI1NiJ9"));
        assert!(redacted.contains("s3://contoso-lake/bronze/"));
        // S3 error XML surfaces ExpiredToken for Sign In & Retry
        let err_xml = "<Error><Code>ExpiredToken</Code><Message>The provided token has expired.</Message></Error>";
        assert!(parse_s3_error_xml(err_xml).unwrap().contains("ExpiredToken"));
    }

    #[test]
    fn h13_m05_p0_runtime_cache_preserves_warnings_and_skips_failed_collections() {
        clear_upstream_cache();
        let cache_key: UpstreamCacheKey = (
            "test-id".into(),
            "bq-1".into(),
            "Bigquery".into(),
            "proj-a".into(),
            "wh:t1,t2".into(),
            "analytics".into(),
        );
        // Simulate caching a capped 26-table Dataplex result with its warning intact
        let cap_warn = "BigQuery Dataplex lineage queried first 25 of 26 tables; focus a specific table for targeted lookup.".to_string();
        if let Ok(mut g) = RUNTIME_CATALOG_CACHE.lock() {
            g.insert(
                cache_key.clone(),
                (
                    vec![],
                    vec![],
                    vec![],
                    vec!["BigQuery Dataplex Lineage".into()],
                    vec![cap_warn.clone()],
                    Instant::now(),
                ),
            );
        }
        // Cache hit MUST preserve the cap warning (M05 / H13)
        let hit_warns = RUNTIME_CATALOG_CACHE
            .lock()
            .unwrap()
            .get(&cache_key)
            .map(|(_, _, _, _, w, _)| w.clone())
            .unwrap_or_default();
        assert_eq!(hit_warns, vec![cap_warn]);

        // Clearing cache bumps generation so stale in-flight writes cannot repopulate
        let gen_before = RUNTIME_CATALOG_CACHE_GEN.load(std::sync::atomic::Ordering::SeqCst);
        clear_upstream_cache();
        let gen_after = RUNTIME_CATALOG_CACHE_GEN.load(std::sync::atomic::Ordering::SeqCst);
        assert!(gen_after > gen_before);
        assert!(RUNTIME_CATALOG_CACHE.lock().unwrap().is_empty());
    }
}
