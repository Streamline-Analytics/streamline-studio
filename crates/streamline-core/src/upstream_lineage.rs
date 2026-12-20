//! Full Tier 1 & Tier 2 Upstream Lineage Collectors across ALL 13 Engines (v1.0.0).
//!
//! Discovers `SOURCE SYSTEMS ──► NOTEBOOKS / PIPELINES / PROCS / TASKS / MATVIEWS ──► SQL TABLES`:
//! - **Tier 1:**
//!   1. Microsoft Fabric: Fabric REST API Notebooks & Data Pipelines + T-SQL `sys.sql_modules` Procs/Functions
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
//!  13. Power BI / Fabric: Workspace Notebooks & Data Pipelines (in addition to M / Dataflows / Excel / SaaS)

use crate::dispatcher;
use crate::models::{ConnectionProfile, EngineKind};
use once_cell::sync::Lazy;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use streamline_dax::models::{ExternalUpstreamEdge, ExternalUpstreamNode};
use streamline_dax::upstream_parser::{
    extract_fabric_py_meta_and_sql, extract_ipynb_default_lakehouse, extract_ipynb_source,
    materialize_code_lineage, parse_fabric_pipeline_json, parse_python_or_notebook_code,
    parse_sql_script_lineage, sanitize_endpoint_for_display, split_table_identifier,
};

type UpstreamCacheKey = (String, String, String, String, String, String); // (identity_key, profile_id, engine, host, warehouse, db)
type UpstreamCacheVal = (Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>, Instant);
static UPSTREAM_CACHE: Lazy<Mutex<HashMap<UpstreamCacheKey, UpstreamCacheVal>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));
type FabricWsCacheKey = (String, String, String); // (identity_key, host, db_low)
static FABRIC_WS_FOR_DB_CACHE: Lazy<Mutex<HashMap<FabricWsCacheKey, (String, String, Instant)>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));
type FabricWsItemsCacheKey = (String, String); // (identity_key, workspace_id)
static FABRIC_WS_ITEMS_CACHE: Lazy<Mutex<HashMap<FabricWsItemsCacheKey, UpstreamCacheVal>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

async fn read_bounded_json(resp: reqwest::Response, max_bytes: usize) -> Result<Value, String> {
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
    serde_json::from_slice(&buf).map_err(|e| format!("Invalid JSON response: {}", e))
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

pub fn clear_upstream_cache() {
    if let Ok(mut g) = UPSTREAM_CACHE.lock() {
        g.clear();
    }
    if let Ok(mut g) = FABRIC_WS_FOR_DB_CACHE.lock() {
        g.clear();
    }
    if let Ok(mut g) = FABRIC_WS_ITEMS_CACHE.lock() {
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
        EngineKind::Fabric => collect_fabric_upstream(profile, eff_db, table_hints, skip_fabric_rest).await,
        EngineKind::PowerBi => collect_fabric_workspace_items_for_pbi(profile, table_hints).await,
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

    if !nodes.is_empty() || !edges.is_empty() {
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
// 1. Microsoft Fabric (Notebooks + Data Pipelines + T-SQL Stored Procs/Funcs)
// ============================================================================

/// List Fabric Workspace Notebooks & Data Pipelines as workspace-level Object Explorer items (`kind = "NOTEBOOK" | "PIPELINE"`).
/// Works for BOTH Fabric SQL connections AND Power BI / Fabric Workspace connections (including zero-Lakehouse ETL workspaces!).
/// Non-fatal best-effort: returns an empty list if Fabric REST token/workspace cannot be resolved.
pub async fn list_fabric_workspace_code_objects(
    profile: &ConnectionProfile,
    databases: &[String],
) -> Vec<crate::models::ObjectItem> {
    if !matches!(profile.engine, EngineKind::Fabric | EngineKind::PowerBi) {
        return Vec::new();
    }
    let Ok(Some(fabric_tok)) = crate::powerbi::resolve_fabric_token(profile).await else {
        return Vec::new();
    };
    let explicit_ws = profile.warehouse.trim();
    let (ws_id, ws_name, preloaded) = if uuid::Uuid::parse_str(explicit_ws).is_ok() {
        (explicit_ws.to_string(), profile.name.clone(), None)
    } else if profile.engine == EngineKind::PowerBi {
        let Ok(Some(pbi_tok)) = crate::powerbi::resolve_token(profile).await else {
            return Vec::new();
        };
        let Ok(ws) = streamline_dax::rest_fallback::resolve_workspace(&pbi_tok, profile.host.trim()).await else {
            return Vec::new();
        };
        if !ws.is_on_dedicated_capacity {
            return Vec::new();
        }
        (ws.id, ws.name, None)
    } else {
        // Pick the first non-system Lakehouse/Warehouse name to locate the parent Fabric workspace ONCE
        let hint_db = databases
            .iter()
            .map(|s| s.trim())
            .find(|s| {
                !s.is_empty()
                    && !matches!(
                        s.to_ascii_lowercase().as_str(),
                        "master" | "tempdb" | "model" | "msdb"
                    )
            })
            .or_else(|| {
                let pd = profile.database.trim();
                (!pd.is_empty()).then_some(pd)
            })
            .unwrap_or("");
        if hint_db.is_empty() {
            return Vec::new();
        }
        match resolve_fabric_workspace_for_lakehouse(profile, &fabric_tok, hint_db).await {
            Ok(Some((wid, wname, items))) => (wid, wname, items),
            _ => return Vec::new(),
        }
    };
    let items = match preloaded {
        Some(list) => list,
        None => streamline_dax::rest_fallback::list_fabric_workspace_items(&fabric_tok, &ws_id, None)
            .await
            .unwrap_or_default(),
    };
    let mut out = Vec::new();
    for item in items {
        let kind = if item.item_type.eq_ignore_ascii_case("Notebook") {
            "NOTEBOOK"
        } else if item.item_type.eq_ignore_ascii_case("DataPipeline") {
            "PIPELINE"
        } else {
            continue;
        };
        out.push(crate::models::ObjectItem {
            schema: if ws_name.trim().is_empty() {
                "Fabric".to_string()
            } else {
                ws_name.clone()
            },
            name: item.display_name,
            kind: kind.to_string(),
        });
    }
    out.sort_by(|a, b| {
        a.kind
            .cmp(&b.kind)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });
    out
}

/// Fetch live PySpark/SQL or Data Pipeline JSON source code for a Fabric Notebook or Pipeline item in Object Explorer.
pub async fn fetch_fabric_code_definition(
    profile: &ConnectionProfile,
    database: &str,
    item_name: &str,
    kind: &str,
) -> Result<String, String> {
    let fabric_tok = crate::powerbi::resolve_fabric_token(profile)
        .await?
        .ok_or_else(|| "Fabric Entra ID sign-in required to inspect Notebooks & Pipelines.".to_string())?;
    let explicit_ws = profile.warehouse.trim();
    let (ws_id, preloaded) = if uuid::Uuid::parse_str(explicit_ws).is_ok() {
        (explicit_ws.to_string(), None)
    } else if profile.engine == EngineKind::PowerBi {
        let pbi_tok = crate::powerbi::resolve_token(profile)
            .await?
            .ok_or_else(|| "Power BI Entra ID sign-in required to resolve workspace.".to_string())?;
        let ws = streamline_dax::rest_fallback::resolve_workspace(&pbi_tok, profile.host.trim()).await?;
        (ws.id, None)
    } else {
        match resolve_fabric_workspace_for_lakehouse(profile, &fabric_tok, database).await? {
            Some((wid, _wname, items)) => (wid, items),
            None => {
                return Err(format!(
                    "Could not resolve Fabric workspace hosting '{}'.",
                    database
                ))
            }
        }
    };
    let items = match preloaded {
        Some(list) => list,
        None => streamline_dax::rest_fallback::list_fabric_workspace_items(&fabric_tok, &ws_id, None).await?,
    };
    let want_type = if kind.eq_ignore_ascii_case("PIPELINE") {
        "DataPipeline"
    } else {
        "Notebook"
    };
    let item = items
        .into_iter()
        .find(|i| {
            i.item_type.eq_ignore_ascii_case(want_type)
                && i.display_name.eq_ignore_ascii_case(item_name.trim())
        })
        .ok_or_else(|| format!("Fabric {} '{}' not found in workspace.", want_type, item_name))?;

    if want_type == "DataPipeline" {
        let parts = streamline_dax::rest_fallback::fetch_fabric_definition_parts(
            &fabric_tok,
            &ws_id,
            "dataPipelines",
            &item.id,
            None,
        )
        .await?;
        let mut buf = format!("// Fabric Data Pipeline: {}\n\n", item.display_name);
        for (p, c) in parts {
            buf.push_str(&format!("// --- {} ---\n{}\n\n", p, c));
        }
        return Ok(buf);
    }

    let parts = match streamline_dax::rest_fallback::fetch_fabric_definition_parts(
        &fabric_tok,
        &ws_id,
        "notebooks",
        &item.id,
        Some("ipynb"),
    )
    .await
    {
        Ok(p) if !p.is_empty() => p,
        _ => {
            streamline_dax::rest_fallback::fetch_fabric_definition_parts(
                &fabric_tok,
                &ws_id,
                "notebooks",
                &item.id,
                None,
            )
            .await?
        }
    };
    let mut out = format!("# Fabric Notebook: {}\n\n", item.display_name);
    for (p, content) in parts {
        let p_low = p.to_ascii_lowercase();
        if p_low.ends_with(".ipynb") {
            let (py, sqls) = extract_ipynb_source(&content);
            if !py.trim().is_empty() {
                out.push_str(&py);
                out.push('\n');
            }
            for (idx, sc) in sqls.iter().enumerate() {
                out.push_str(&format!("\n# %%sql (Cell {})\n{}\n", idx + 1, sc));
            }
        } else if p_low.ends_with(".py") || p_low.ends_with(".sql") {
            out.push_str(&content);
            out.push('\n');
        }
    }
    Ok(out)
}

async fn collect_fabric_upstream(
    profile: &ConnectionProfile,
    database: &str,
    table_hints: &[String],
    skip_fabric_rest: bool,
) -> (Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>, Vec<String>) {
    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let mut warnings = Vec::new();

    // A. T-SQL Stored Procedures & Functions in the Fabric Warehouse / SQL Endpoint
    let (sql_n, sql_e, sql_w) = collect_tsql_modules(profile, database, "fabric").await;
    nodes.extend(sql_n);
    edges.extend(sql_e);
    warnings.extend(sql_w);

    if skip_fabric_rest {
        return (nodes, edges, warnings);
    }

    // B. Fabric Workspace Notebooks & Data Pipelines via Fabric REST API:
    //    1) Use explicit workspace GUID in `profile.warehouse` if present;
    //    2) Otherwise AUTO-DISCOVER the Fabric workspace (e.g. `AnalyticsWorkspace`) hosting `database`
    //       (`SilverLakehouse`, `Bronze`, etc.) via `GET /v1/workspaces` + `/items`!
    let fabric_tok = match crate::powerbi::resolve_fabric_token(profile).await {
        Ok(Some(t)) => t,
        Ok(None) => return (nodes, edges, warnings),
        Err(e) => {
            warnings.push(format!(
                "Fabric Notebooks/Pipelines skipped for '{}': {}",
                profile.name, e
            ));
            return (nodes, edges, warnings);
        }
    };

    let explicit_ws = profile.warehouse.trim();
    if uuid::Uuid::parse_str(explicit_ws).is_ok() {
        let (fnodes, fedges, fwarns) = collect_fabric_rest_items_with_token(
            profile,
            &fabric_tok,
            explicit_ws,
            "",
            database,
            None,
            table_hints,
        )
        .await;
        nodes.extend(fnodes);
        edges.extend(fedges);
        warnings.extend(fwarns);
        return (nodes, edges, warnings);
    }

    match resolve_fabric_workspace_for_lakehouse(profile, &fabric_tok, database).await {
        Ok(Some((ws_id, ws_name, preloaded_items))) => {
            let (fnodes, fedges, fwarns) = collect_fabric_rest_items_with_token(
                profile,
                &fabric_tok,
                &ws_id,
                &ws_name,
                database,
                preloaded_items,
                table_hints,
            )
            .await;
            nodes.extend(fnodes);
            edges.extend(fedges);
            warnings.extend(fwarns);
        }
        Ok(None) => {
            warnings.push(format!(
                "Could not locate a Fabric workspace hosting Lakehouse/Warehouse '{}' (check Fabric Workspace permissions).",
                database
            ));
        }
        Err(e) => {
            warnings.push(format!(
                "Fabric workspace auto-discovery skipped for '{}': {}",
                database, e
            ));
        }
    }

    (nodes, edges, warnings)
}

async fn resolve_fabric_workspace_for_lakehouse(
    profile: &ConnectionProfile,
    fabric_tok: &str,
    database: &str,
) -> Result<Option<(String, String, Option<Vec<streamline_dax::rest_fallback::FabricWorkspaceItem>>)>, String> {
    let db_low = database.trim().to_ascii_lowercase();
    let id_key = crate::entra_sso::shared_identity_key(
        &profile.id,
        &profile.group,
        &profile.tenant_id,
        &profile.username,
    );
    let host_low = profile.host.trim().to_ascii_lowercase();
    let cache_key = (id_key.clone(), host_low.clone(), db_low.clone());
    if let Ok(g) = FABRIC_WS_FOR_DB_CACHE.lock() {
        if let Some((wid, wname, ts)) = g.get(&cache_key) {
            if ts.elapsed() < Duration::from_secs(10 * 60) {
                return Ok(Some((wid.clone(), wname.clone(), None)));
            }
        }
        if db_low.is_empty() {
            if let Some((_, (wid, wname, _ts))) = g
                .iter()
                .find(|((ik, hl, _), (_, _, ts))| {
                    ik == &id_key && hl == &host_low && ts.elapsed() < Duration::from_secs(10 * 60)
                })
            {
                return Ok(Some((wid.clone(), wname.clone(), None)));
            }
        }
    }
    if db_low.is_empty() {
        return Ok(None);
    }

    let workspaces = streamline_dax::rest_fallback::list_fabric_workspaces(fabric_tok).await?;
    if workspaces.is_empty() {
        return Ok(None);
    }

    // Check up to 32 Fabric workspaces concurrently (6 in flight) for a Lakehouse/Warehouse/SQLEndpoint matching `database`
    use futures_util::stream::{self, StreamExt};
    let tok_owned = fabric_tok.to_string();
    let results: Vec<(String, String, Vec<streamline_dax::rest_fallback::FabricWorkspaceItem>)> =
        stream::iter(workspaces.into_iter().take(32))
            .map(|ws| {
                let tok = tok_owned.clone();
                async move {
                    let items = streamline_dax::rest_fallback::list_fabric_workspace_items(&tok, &ws.id, None)
                        .await
                        .unwrap_or_default();
                    (ws.id, ws.display_name, items)
                }
            })
            .buffer_unordered(6)
            .collect()
            .await;

    let mut matched: Option<(String, String, Vec<streamline_dax::rest_fallback::FabricWorkspaceItem>)> = None;
    for (wid, wname, items) in results {
        // Cache EVERY Lakehouse/Warehouse/SQLEndpoint discovered across this workspace so sibling DBs (e.g. Bronze + SilverLakehouse) resolve instantly!
        for item in &items {
            let it_low = item.item_type.to_ascii_lowercase();
            if matches!(
                it_low.as_str(),
                "lakehouse" | "warehouse" | "sqlendpoint" | "mirroreddatabase" | "sqldatabase"
            ) {
                let item_db_low = item.display_name.trim().to_ascii_lowercase();
                if !item_db_low.is_empty() {
                    if let Ok(mut g) = FABRIC_WS_FOR_DB_CACHE.lock() {
                        if g.len() >= 256 {
                            g.clear();
                        }
                        g.insert(
                            (id_key.clone(), profile.host.trim().to_ascii_lowercase(), item_db_low.clone()),
                            (wid.clone(), wname.clone(), Instant::now()),
                        );
                    }
                    if item_db_low == db_low && matched.is_none() {
                        matched = Some((wid.clone(), wname.clone(), items.clone()));
                    }
                }
            }
        }
    }

    Ok(matched.map(|(wid, wname, items)| (wid, wname, Some(items))))
}

async fn collect_fabric_workspace_items_for_pbi(
    profile: &ConnectionProfile,
    table_hints: &[String],
) -> (Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>, Vec<String>) {
    let mut ws_id = profile.warehouse.trim().to_string();
    let mut ws_name = profile.name.clone();
    if uuid::Uuid::parse_str(&ws_id).is_err() {
        if let Ok(Some(pbi_tok)) = crate::powerbi::resolve_token(profile).await {
            if let Ok(ws) = streamline_dax::rest_fallback::resolve_workspace(&pbi_tok, profile.host.trim()).await {
                if ws.is_on_dedicated_capacity {
                    ws_id = ws.id;
                    ws_name = ws.name;
                }
            }
        }
    }
    if uuid::Uuid::parse_str(&ws_id).is_err() {
        return (Vec::new(), Vec::new(), Vec::new());
    }
    let fabric_tok = match crate::powerbi::resolve_fabric_token(profile).await {
        Ok(Some(t)) => t,
        Ok(None) => return (Vec::new(), Vec::new(), Vec::new()),
        Err(e) => {
            return (
                Vec::new(),
                Vec::new(),
                vec![format!("Fabric Notebooks/Pipelines skipped for '{}': {}", profile.name, e)],
            );
        }
    };
    collect_fabric_rest_items_with_token(profile, &fabric_tok, &ws_id, &ws_name, "", None, table_hints).await
}

fn notebook_priority_score(name: &str, table_hints: &[String]) -> i32 {
    let low = name.to_ascii_lowercase();
    let mut score = 0;
    let mut hint_hits = 0;
    for hint in table_hints {
        let h = hint.trim().to_ascii_lowercase();
        if h.len() >= 3 && low.contains(&h) {
            // Exact multi-segment/full table names score higher than short tokens
            score -= if h.contains('_') || h.len() >= 8 { 140 } else { 90 };
            hint_hits += 1;
            if hint_hits >= 3 {
                break;
            }
        }
    }
    if low.contains("adhoc") || low.contains("test") || low.contains("scratch") || low.contains("tmp") || low.contains("copy") || low.contains("old") || low.contains("backup") {
        score += 50;
    }
    if low.contains("backfill") || low.contains("back_fill") || low.contains("dev") {
        score += 20;
    }
    if low.contains("prod") || low.contains("silver") || low.contains("bronze") || low.contains("gold") || low.contains("fact") || low.contains("dim") {
        score -= 20;
    }
    score
}

async fn collect_fabric_rest_items_with_token(
    profile: &ConnectionProfile,
    fabric_tok: &str,
    workspace_id: &str,
    workspace_name: &str,
    _default_db: &str,
    preloaded_items: Option<Vec<streamline_dax::rest_fallback::FabricWorkspaceItem>>,
    table_hints: &[String],
) -> (Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>, Vec<String>) {
    let id_key = crate::entra_sso::shared_identity_key(
        &profile.id,
        &profile.group,
        &profile.tenant_id,
        &profile.username,
    );
    let ws_cache_key = (id_key, workspace_id.to_ascii_lowercase());
    // Full workspace scans (up to 150 notebooks / 40 pipelines) are complete for the workspace,
    // so reuse the 15-minute in-memory workspace cache across all focus clicks!
    if let Ok(g) = FABRIC_WS_ITEMS_CACHE.lock() {
        if let Some((ns, es, ts)) = g.get(&ws_cache_key) {
            if ts.elapsed() < Duration::from_secs(15 * 60) {
                return (ns.clone(), es.clone(), Vec::new());
            }
        }
    }

    let mut nodes = Vec::new();
    let mut edges = Vec::new();
    let mut warnings = Vec::new();

    let all_items = match preloaded_items {
        Some(list) => list,
        None => match streamline_dax::rest_fallback::list_fabric_workspace_items(fabric_tok, workspace_id, None).await {
            Ok(list) => list,
            Err(e) => {
                warnings.push(format!("Fabric workspace items skipped ({}): {}", workspace_name, e));
                return (nodes, edges, warnings);
            }
        },
    };

    let mut notebooks: Vec<streamline_dax::rest_fallback::FabricWorkspaceItem> = all_items
        .iter()
        .filter(|i| i.item_type.eq_ignore_ascii_case("Notebook"))
        .cloned()
        .collect();
    notebooks.sort_by(|a, b| {
        notebook_priority_score(&a.display_name, table_hints)
            .cmp(&notebook_priority_score(&b.display_name, table_hints))
            .then_with(|| a.display_name.to_ascii_lowercase().cmp(&b.display_name.to_ascii_lowercase()))
    });

    let mut pipelines: Vec<streamline_dax::rest_fallback::FabricWorkspaceItem> = all_items
        .iter()
        .filter(|i| i.item_type.eq_ignore_ascii_case("DataPipeline"))
        .cloned()
        .collect();
    pipelines.sort_by(|a, b| {
        notebook_priority_score(&a.display_name, table_hints)
            .cmp(&notebook_priority_score(&b.display_name, table_hints))
            .then_with(|| a.display_name.to_ascii_lowercase().cmp(&b.display_name.to_ascii_lowercase()))
    });

    let total_nb_count = notebooks.len();
    let total_pl_count = pipelines.len();

    let nb_id_to_node: HashMap<String, String> = notebooks
        .iter()
        .map(|nb| {
            (
                format!("code:fabric_notebook:{}", slug(&nb.id)),
                format!("code:fabric_notebook:{}", slug(&nb.display_name)),
            )
        })
        .collect();
    let ws_tag = if workspace_name.trim().is_empty() {
        "FABRIC".to_string()
    } else {
        workspace_name.trim().to_string()
    };

    // Fetch up to 150 Fabric Notebooks concurrently (5 in flight) so even large 100+ notebook workspaces
    // like Bronze+Silver medallion workspaces parse 100% of their notebooks and cache them in RAM!
    const MAX_NB_FETCH: usize = 150;
    use futures_util::stream::{self, StreamExt};
    let tok_nb = fabric_tok.to_string();
    let wid_nb = workspace_id.to_string();
    let ws_tag_nb = ws_tag.clone();

    let nb_results: Vec<Result<(Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>), String>> =
        stream::iter(notebooks.into_iter().take(MAX_NB_FETCH))
            .map(|nb| {
                let tok = tok_nb.clone();
                let wid = wid_nb.clone();
                let wtag = ws_tag_nb.clone();
                async move {
                    let parts = match streamline_dax::rest_fallback::fetch_fabric_definition_parts(
                        &tok,
                        &wid,
                        "notebooks",
                        &nb.id,
                        Some("ipynb"),
                    )
                    .await
                    {
                        Ok(p) if !p.is_empty() => p,
                        Err(e1) => {
                            // Fallback to default Fabric `.py` notebook format if `?format=ipynb` fails
                            match streamline_dax::rest_fallback::fetch_fabric_definition_parts(
                                &tok,
                                &wid,
                                "notebooks",
                                &nb.id,
                                None,
                            )
                            .await
                            {
                                Ok(p) if !p.is_empty() => p,
                                Ok(_) => return Err(format!("{}: empty definition", nb.display_name)),
                                Err(_) => return Err(format!("{}: {}", nb.display_name, e1)),
                            }
                        }
                        Ok(_) => return Err(format!("{}: empty definition", nb.display_name)),
                    };
                    let mut combined_py = String::new();
                    let mut sql_cells = Vec::new();
                    let mut nb_default_lh = String::new();
                    for (path, content) in parts {
                        let p_low = path.to_ascii_lowercase();
                        if p_low.ends_with(".ipynb") {
                            if nb_default_lh.is_empty() {
                                if let Some(lh) = extract_ipynb_default_lakehouse(&content) {
                                    nb_default_lh = lh;
                                }
                            }
                            let (py, sqls) = extract_ipynb_source(&content);
                            combined_py.push_str(&py);
                            combined_py.push('\n');
                            sql_cells.extend(sqls);
                        } else if p_low.ends_with(".py") {
                            let (py_lh, py_sqls) = extract_fabric_py_meta_and_sql(&content);
                            if nb_default_lh.is_empty() {
                                if let Some(lh) = py_lh {
                                    nb_default_lh = lh;
                                }
                            }
                            sql_cells.extend(py_sqls);
                            combined_py.push_str(&content);
                            combined_py.push('\n');
                        } else if p_low.ends_with(".sql") {
                            sql_cells.push(content);
                        }
                    }
                    let parsed = parse_python_or_notebook_code(&combined_py, &sql_cells);
                    let preview = if !combined_py.trim().is_empty() {
                        combined_py
                    } else {
                        sql_cells.join("\n-- sql cell --\n")
                    };
                    // Use the notebook's ACTUAL attached default_lakehouse_name when present (e.g. Bronze vs SilverLakehouse);
                    // otherwise leave empty so e2e_lineage links reads -> upstream (Bronze) & writes -> downstream (Silver)!
                    Ok(materialize_code_lineage(
                        format!("code:fabric_notebook:{}", slug(&nb.display_name)),
                        nb.display_name,
                        format!("FABRIC NOTEBOOK · {}", wtag),
                        "fabric".to_string(),
                        preview,
                        parsed,
                        nb_default_lh.as_str(),
                    ))
                }
            })
            .buffer_unordered(8)
            .collect()
            .await;

    let mut nb_ok = 0usize;
    let mut nb_err_count = 0usize;
    let mut first_nb_err: Option<String> = None;
    for res in nb_results {
        match res {
            Ok((ns, es)) => {
                nb_ok += 1;
                nodes.extend(ns);
                edges.extend(es);
            }
            Err(e) => {
                nb_err_count += 1;
                if first_nb_err.is_none() {
                    first_nb_err = Some(e);
                }
            }
        }
    }

    // Fetch up to 40 Fabric Data Pipelines concurrently (4 in flight)
    let tok_pl = fabric_tok.to_string();
    let wid_pl = workspace_id.to_string();
    let pl_results: Vec<Result<(Vec<ExternalUpstreamNode>, Vec<ExternalUpstreamEdge>), String>> =
        stream::iter(pipelines.into_iter().take(40))
            .map(|pipe| {
                let tok = tok_pl.clone();
                let wid = wid_pl.clone();
                async move {
                    let parts = streamline_dax::rest_fallback::fetch_fabric_definition_parts(
                        &tok,
                        &wid,
                        "dataPipelines",
                        &pipe.id,
                        None,
                    )
                    .await
                    .map_err(|e| format!("{}: {}", pipe.display_name, e))?;
                    for (path, content) in parts {
                        if path.to_ascii_lowercase().ends_with(".json") {
                            return Ok(parse_fabric_pipeline_json(&pipe.display_name, &content));
                        }
                    }
                    Ok((Vec::new(), Vec::new()))
                }
            })
            .buffer_unordered(6)
            .collect()
            .await;

    let mut pl_ok = 0usize;
    for res in pl_results {
        if let Ok((ns, mut es)) = res {
            pl_ok += 1;
            for e in &mut es {
                if e.edge_type == "code_calls_code" {
                    if let Some(mapped) = nb_id_to_node.get(&e.to_id) {
                        e.to_id = mapped.clone();
                    }
                }
            }
            nodes.extend(ns);
            edges.extend(es);
        }
    }

    if nb_err_count > 0 {
        warnings.push(format!(
            "Fabric workspace '{}': parsed {}/{} notebooks & {}/{} pipelines ({} definition fetches failed: {}).",
            ws_tag,
            nb_ok,
            total_nb_count,
            pl_ok,
            total_pl_count,
            nb_err_count,
            first_nb_err.unwrap_or_default()
        ));
    } else if total_nb_count > MAX_NB_FETCH {
        warnings.push(format!(
            "Fabric workspace '{}': scanned top {} prioritized notebooks (of {} total) & {} pipelines.",
            ws_tag, MAX_NB_FETCH, total_nb_count, pl_ok
        ));
    }

    if (nb_ok > 0 || pl_ok > 0) && total_nb_count <= MAX_NB_FETCH {
        if let Ok(mut g) = FABRIC_WS_ITEMS_CACHE.lock() {
            if g.len() >= 32 {
                g.clear();
            }
            g.insert(ws_cache_key, (nodes.clone(), edges.clone(), Instant::now()));
        }
    }

    (nodes, edges, warnings)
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

    // A. AWS Glue ETL Jobs via SigV4 (`glue.<region>.amazonaws.com`, X-Amz-Target: AWSGlue.GetJobs)
    if let Ok(cfg) = crate::athena::build_config(profile, Some(database)) {
        if let (Some(ak), Some(sk)) = (cfg.access_key_id.as_deref(), cfg.secret_access_key.as_deref()) {
            match fetch_aws_glue_jobs(&cfg.region, ak, sk, cfg.session_token.as_deref()).await {
                Ok(jobs) => {
                    for job in jobs.into_iter().take(20) {
                        let jname = job.get("Name").and_then(|v| v.as_str()).unwrap_or("GlueJob").to_string();
                        let script_loc = job
                            .pointer("/Command/ScriptLocation")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let safe_loc = sanitize_endpoint_for_display(&script_loc);
                        let job_nid = format!("code:aws_glue:{}", slug(&jname));
                        nodes.push(ExternalUpstreamNode {
                            id: job_nid.clone(),
                            stage: "upstream_code".to_string(),
                            label: jname.clone(),
                            subtitle: format!("AWS GLUE ETL JOB · {}", cfg.region),
                            engine: "athena".to_string(),
                            detail_code: format!(
                                "-- AWS Glue ETL Job: {}\n-- Script: {}\n-- Glue Version: {}",
                                jname,
                                safe_loc,
                                job.get("GlueVersion").and_then(|v| v.as_str()).unwrap_or("4.0")
                            ),
                            description: job.get("Description").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                            metadata: vec![format!("Script: {}", safe_loc)],
                        });
                        if !safe_loc.is_empty() {
                            let sid = format!("src:s3:{}", slug(&safe_loc));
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
                Err(e) => warnings.push(format!("AWS Glue GetJobs skipped: {}", e)),
            }
        }
    }

    // B. External S3 Locations from Athena table DDLs (`SHOW CREATE TABLE` on up to 20 tables)
    if let Ok(objs) = dispatcher::list_objects(profile, database).await {
        for obj in objs.into_iter().filter(|o| o.kind.eq_ignore_ascii_case("TABLE")).take(20) {
            if let Ok(ddl) = dispatcher::script_object(profile, database, &obj.schema, &obj.name, "TABLE").await {
                let parsed = parse_sql_script_lineage(&ddl);
                for (s_eng, s_lbl, s_det) in parsed.source_systems {
                    let sid = format!("src:{}:{}", slug(&s_eng), slug(&s_lbl));
                    nodes.push(ExternalUpstreamNode {
                        id: sid.clone(),
                        stage: "source_system".to_string(),
                        label: s_lbl,
                        subtitle: format!("AMAZON S3 · External Location"),
                        engine: s_eng,
                        detail_code: s_det,
                        description: String::new(),
                        metadata: vec![format!("Athena Table: {}.{}", database, obj.name)],
                    });
                    edges.push(ExternalUpstreamEdge {
                        from_id: sid,
                        to_id: String::new(),
                        target_db: database.to_string(),
                        target_schema: obj.schema.clone(),
                        target_table: obj.name.clone(),
                        edge_type: "code_writes_table".to_string(),
                        label: "S3 location".to_string(),
                    });
                }
            }
        }
    }

    (nodes, edges, warnings)
}

/// Minimal pure-Rust AWS SigV4 signed `AWSGlue.GetJobs` POST call.
async fn fetch_aws_glue_jobs(
    region: &str,
    access_key: &str,
    secret_key: &str,
    session_token: Option<&str>,
) -> Result<Vec<Value>, String> {
    let reg = region.trim().to_ascii_lowercase();
    let reg_valid = !reg.is_empty()
        && reg.len() <= 32
        && reg.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !reg.starts_with('-')
        && !reg.ends_with('-');
    if !reg_valid {
        return Err("Invalid AWS region for Glue.".to_string());
    }
    let trimmed_st = session_token.map(str::trim).filter(|s| !s.is_empty());
    let host = format!("glue.{}.amazonaws.com", reg);
    let url = format!("https://{}/", host);
    let body = r#"{"MaxResults":25}"#;
    let now = chrono::Utc::now();
    let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
    let date_stamp = now.format("%Y%m%d").to_string();

    let payload_hash = hex_lower(&Sha256::digest(body.as_bytes()));
    let mut canonical_headers = format!(
        "content-type:application/x-amz-json-1.1\nhost:{}\nx-amz-date:{}\n",
        host, amz_date
    );
    let mut signed_headers = "content-type;host;x-amz-date".to_string();
    if let Some(st) = trimmed_st {
        canonical_headers.push_str(&format!("x-amz-security-token:{}\n", st));
        signed_headers.push_str(";x-amz-security-token");
    }
    canonical_headers.push_str("x-amz-target:AWSGlue.GetJobs\n");
    signed_headers.push_str(";x-amz-target");

    let canonical_req = format!(
        "POST\n/\n\n{}\n{}\n{}",
        canonical_headers, signed_headers, payload_hash
    );
    let cred_scope = format!("{}/{}/glue/aws4_request", date_stamp, reg);
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{}\n{}\n{}",
        amz_date,
        cred_scope,
        hex_lower(&Sha256::digest(canonical_req.as_bytes()))
    );
    let k_date = hmac_sha256(format!("AWS4{}", secret_key).as_bytes(), date_stamp.as_bytes());
    let k_region = hmac_sha256(&k_date, reg.as_bytes());
    let k_service = hmac_sha256(&k_region, b"glue");
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let sig = hex_lower(&hmac_sha256(&k_signing, string_to_sign.as_bytes()));
    let auth_header = format!(
        "AWS4-HMAC-SHA256 Credential={}/{}, SignedHeaders={}, Signature={}",
        access_key, cred_scope, signed_headers, sig
    );

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())?;
    let mut req = client
        .post(&url)
        .header("Content-Type", "application/x-amz-json-1.1")
        .header("X-Amz-Date", &amz_date)
        .header("X-Amz-Target", "AWSGlue.GetJobs")
        .header("Authorization", auth_header)
        .body(body);
    if let Some(st) = trimmed_st {
        req = req.header("X-Amz-Security-Token", st);
    }
    let resp = req.send().await.map_err(|e| format!("Glue HTTP error: {}", e))?;
    if !resp.status().is_success() {
        return Err(format!("Glue GetJobs HTTP {}", resp.status().as_u16()));
    }
    let val = read_bounded_json(resp, 8 * 1024 * 1024).await?;
    Ok(val
        .get("Jobs")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default())
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let hashed = Sha256::digest(key);
        k_block[..32].copy_from_slice(&hashed);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut i_pad = [0x36u8; 64];
    let mut o_pad = [0x5cu8; 64];
    for i in 0..64 {
        i_pad[i] ^= k_block[i];
        o_pad[i] ^= k_block[i];
    }
    let mut inner = Sha256::new();
    inner.update(i_pad);
    inner.update(data);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(o_pad);
    outer.update(inner_hash);
    let out = outer.finalize();
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&out);
    arr
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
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
}
