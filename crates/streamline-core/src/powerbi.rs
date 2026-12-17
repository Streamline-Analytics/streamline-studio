//! Power BI / Microsoft Fabric Semantic Model (DAX / XMLA / VertiPaq / Local PBI Desktop)
//! engine adapter inside `streamline-core`, backed by pure-Rust `streamline-dax`.

use crate::models::{
    ActiveSessionItem, AuthMode, ColumnDef, ColumnItem, ConnectionProfile, ObjectItem,
    PlanOperator, QueryMessage, QueryResultPayload, ResultSetGrid,
};
use once_cell::sync::Lazy;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use streamline_dax::models::{
    BenchmarkConfig, BenchmarkReport, DaxPlanNode, DaxTarget, LocalPbiInstance, ModelSchema,
    QueryGroupBenchmarkReport, QueryGroupItem, SemanticModelInfo, VertiPaqOptions, VertiPaqReport,
};
use streamline_dax::DaxEngine;

static PBI_AZ_TOKEN_CACHE: Mutex<Option<(String, Instant)>> = Mutex::new(None);
type SchemaCacheMap = HashMap<(String, String), (ModelSchema, Instant)>;
static SCHEMA_CACHE: Lazy<Mutex<SchemaCacheMap>> = Lazy::new(|| Mutex::new(HashMap::new()));

/// Fetch a Power BI / Analysis Services Entra ID access token via `az` / `az.cmd`,
/// cached in memory for 40 minutes.
pub fn fetch_powerbi_azure_cli_token() -> Result<String, String> {
    if let Ok(guard) = PBI_AZ_TOKEN_CACHE.lock() {
        if let Some((ref tok, fetched)) = *guard {
            if fetched.elapsed() < Duration::from_secs(40 * 60)
                && !crate::mssql::jwt_expires_within(tok, 180)
            {
                return Ok(tok.clone());
            }
        }
    }

    let az_candidates = crate::platform::cli_candidates("az");
    let mut last_err = String::new();
    for bin in &az_candidates {
        match crate::platform::run_cli_output(
            bin,
            &[
                "account",
                "get-access-token",
                "--resource",
                "https://analysis.windows.net/powerbi/api",
                "--query",
                "accessToken",
                "-o",
                "tsv",
            ],
        ) {
            Ok(out) if out.status.success() => {
                let tok = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if tok.is_empty() {
                    return Err("Azure CLI returned an empty Power BI token. Run `az login`.".to_string());
                }
                if let Ok(mut guard) = PBI_AZ_TOKEN_CACHE.lock() {
                    *guard = Some((tok.clone(), Instant::now()));
                }
                return Ok(tok);
            }
            Ok(out) => {
                last_err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                break;
            }
            Err(e) => {
                last_err = e.to_string();
            }
        }
    }

    Err(format!(
        "Failed to get Power BI Entra ID token via `az` CLI: {}. Run `az login` first.",
        last_err
    ))
}

pub fn clear_powerbi_az_token_cache() {
    if let Ok(mut guard) = PBI_AZ_TOKEN_CACHE.lock() {
        *guard = None;
    }
}

/// Resolve a Power BI / Analysis Services Bearer token for a `ConnectionProfile`.
pub async fn resolve_token(profile: &ConnectionProfile) -> Result<Option<String>, String> {
    if profile.engine != crate::models::EngineKind::PowerBi {
        return Err(format!(
            "Refused to send credentials for '{}' engine to Power BI / XMLA.",
            profile.engine.as_str()
        ));
    }
    if is_local_desktop(profile) {
        return Ok(None);
    }
    match profile.auth_mode {
        AuthMode::EntraSso => {
            let tok = crate::entra_sso::get_access_token(
                &profile.id,
                &profile.tenant_id,
                &profile.username,
                crate::entra_sso::SCOPE_POWERBI,
                crate::entra_sso::TAG_POWERBI,
            )
            .await?;
            Ok(Some(tok))
        }
        AuthMode::AzureCli => {
            let tok = tokio::task::spawn_blocking(fetch_powerbi_azure_cli_token)
                .await
                .map_err(|e| format!("Power BI Azure CLI token task failed: {}", e))??;
            Ok(Some(tok))
        }
        AuthMode::AccessToken | AuthMode::Pat => {
            let tok = profile.access_token.trim().to_string();
            if tok.is_empty() {
                return Err("Power BI / XMLA Access Token is empty.".to_string());
            }
            Ok(Some(tok))
        }
        AuthMode::LocalDesktop | AuthMode::None => Ok(None),
        _ => Err(format!(
            "Unsupported auth mode {:?} for Power BI Semantic Models (use Entra SSO, Azure CLI, Access Token, or Local Desktop).",
            profile.auth_mode
        )),
    }
}

fn is_local_desktop(profile: &ConnectionProfile) -> bool {
    profile.auth_mode == AuthMode::LocalDesktop
        || profile.host.trim().eq_ignore_ascii_case("localhost")
        || profile.host.trim() == "127.0.0.1"
        || profile.host.trim().to_ascii_lowercase().starts_with("localhost:")
        || profile.host.trim().starts_with("127.0.0.1:")
}

fn parse_local_port(profile: &ConnectionProfile) -> u16 {
    if let Some((_, p)) = profile.host.trim().rsplit_once(':') {
        if let Ok(port) = p.parse::<u16>() {
            if port > 0 {
                return port;
            }
        }
    }
    profile.port
}

fn build_target(profile: &ConnectionProfile, db_override: Option<&str>) -> DaxTarget {
    let model = db_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(profile.database.trim())
        .to_string();

    if is_local_desktop(profile) {
        return DaxTarget::LocalPbiDesktop {
            port: parse_local_port(profile),
            database: model,
            instance_name: profile.name.clone(),
        };
    }

    let host = profile.host.trim();
    if host.to_ascii_lowercase().starts_with("asazure://") {
        return DaxTarget::AzureAs {
            server: host.to_string(),
            database: model,
        };
    }

    // Optional Dataset GUID can be stored in `profile.catalog` when two models share a display name
    let dataset_id = if !profile.catalog.trim().is_empty() {
        Some(profile.catalog.trim().to_string())
    } else {
        None
    };
    let workspace_id = if !profile.warehouse.trim().is_empty() {
        Some(profile.warehouse.trim().to_string())
    } else {
        None
    };

    DaxTarget::PowerBiXmla {
        endpoint: host.to_string(),
        workspace_id,
        model,
        dataset_id,
    }
}

pub async fn list_workspaces(
    profile: &ConnectionProfile,
) -> Result<Vec<streamline_dax::rest_fallback::WorkspaceInfo>, String> {
    if is_local_desktop(profile) {
        return Ok(vec![]);
    }
    let tok = resolve_token(profile)
        .await?
        .ok_or_else(|| "Power BI token required.".to_string())?;
    streamline_dax::rest_fallback::list_workspaces(&tok).await
}

pub async fn test_connection(profile: &ConnectionProfile) -> Result<String, String> {
    if is_local_desktop(profile) {
        let port = parse_local_port(profile);
        let mut client =
            streamline_dax::local_pbi::LocalPbiTcpClient::connect(port, &profile.database).await?;
        let cats = client.list_catalogs().await.unwrap_or_default();
        return Ok(format!(
            "Connected to local Power BI Desktop on 127.0.0.1:{} ({} model(s) found).",
            port,
            cats.len()
        ));
    }

    let tok = resolve_token(profile)
        .await?
        .ok_or_else(|| "Power BI token required.".to_string())?;
    let host = profile.host.trim();
    if host.is_empty() {
        let workspaces = streamline_dax::rest_fallback::list_workspaces(&tok).await?;
        let cap_count = workspaces.iter().filter(|w| w.is_on_dedicated_capacity).count();
        let pro_count = workspaces.len().saturating_sub(cap_count);
        return Ok(format!(
            "Signed in to Power BI — {} workspace(s) accessible ({} Fabric/Premium XMLA, {} Pro REST). Pick or enter a Workspace below.",
            workspaces.len(),
            cap_count,
            pro_count
        ));
    }
    if host.to_ascii_lowercase().starts_with("asazure://") {
        let mut client =
            streamline_dax::xmla_http::XmlaHttpClient::connect(host, &profile.database, &tok)
                .await?;
        let cats = client.list_catalogs().await?;
        client.end_session().await;
        return Ok(format!(
            "Connected to Azure Analysis Services ({} database(s)).",
            cats.len()
        ));
    }

    let ws = streamline_dax::rest_fallback::resolve_workspace(&tok, host).await?;
    let models = streamline_dax::rest_fallback::list_semantic_models(&tok, &ws.id, &ws.name).await?;
    let tier = if ws.is_on_dedicated_capacity {
        "Fabric / Premium (XMLA + REST)"
    } else {
        "Power BI Pro (REST INFO.VIEW + executeQueries)"
    };
    if !profile.database.trim().is_empty() {
        let found = models.iter().any(|m| {
            m.name.eq_ignore_ascii_case(profile.database.trim())
                || (!profile.catalog.trim().is_empty()
                    && m.id.eq_ignore_ascii_case(profile.catalog.trim()))
        });
        if !found {
            return Ok(format!(
                "Connected to '{}' [{}] ({} model(s)), but model '{}' was not found — pick one from the dropdown or leave blank to browse.",
                ws.name,
                tier,
                models.len(),
                profile.database.trim()
            ));
        }
    }
    Ok(format!(
        "Connected to '{}' [{}] — {} semantic model(s) accessible.",
        ws.name,
        tier,
        models.len()
    ))
}

pub async fn list_databases(profile: &ConnectionProfile) -> Result<Vec<String>, String> {
    if is_local_desktop(profile) {
        let port = parse_local_port(profile);
        let mut client =
            streamline_dax::local_pbi::LocalPbiTcpClient::connect(port, &profile.database).await?;
        return client.list_catalogs().await;
    }

    let tok = resolve_token(profile)
        .await?
        .ok_or_else(|| "Power BI token required.".to_string())?;
    let host = profile.host.trim();
    if host.to_ascii_lowercase().starts_with("asazure://") {
        let mut client =
            streamline_dax::xmla_http::XmlaHttpClient::connect(host, "", &tok).await?;
        let cats = client.list_catalogs().await;
        client.end_session().await;
        return cats;
    }

    let models = DaxEngine::list_models(&tok, host).await?;
    Ok(models.into_iter().map(|m| m.name).collect())
}

pub async fn list_semantic_models(profile: &ConnectionProfile) -> Result<Vec<SemanticModelInfo>, String> {
    let tok = resolve_token(profile)
        .await?
        .ok_or_else(|| "Power BI token required.".to_string())?;
    DaxEngine::list_models(&tok, profile.host.trim()).await
}

pub async fn load_schema(
    profile: &ConnectionProfile,
    database: &str,
) -> Result<ModelSchema, String> {
    let model = if database.trim().is_empty() {
        profile.database.trim()
    } else {
        database.trim()
    };
    let cache_key = (profile.host.trim().to_ascii_lowercase(), model.to_ascii_lowercase());
    if let Ok(guard) = SCHEMA_CACHE.lock() {
        if let Some((schema, fetched)) = guard.get(&cache_key) {
            if fetched.elapsed() < Duration::from_secs(60) {
                return Ok(schema.clone());
            }
        }
    }
    let tok = resolve_token(profile)
        .await?
        .ok_or_else(|| "Power BI token required for XMLA/REST schema discovery.".to_string())?;
    let ws_id = Some(profile.warehouse.trim()).filter(|s| !s.is_empty());
    let ds_id = Some(profile.catalog.trim()).filter(|s| !s.is_empty());
    let schema =
        DaxEngine::load_schema_with_ids(profile.host.trim(), ws_id, model, ds_id, &tok).await?;
    if let Ok(mut guard) = SCHEMA_CACHE.lock() {
        guard.insert(cache_key, (schema.clone(), Instant::now()));
    }
    Ok(schema)
}

pub async fn list_objects(
    profile: &ConnectionProfile,
    database: &str,
) -> Result<Vec<ObjectItem>, String> {
    let schema = load_schema(profile, database).await?;
    let mut items = Vec::with_capacity(schema.tables.len() + schema.measures.len());
    for t in &schema.tables {
        if t.is_private {
            continue;
        }
        items.push(ObjectItem {
            schema: "Model".to_string(),
            name: t.name.clone(),
            kind: "TABLE".to_string(),
        });
    }
    for m in &schema.measures {
        items.push(ObjectItem {
            schema: m.table_name.clone(),
            name: m.name.clone(),
            kind: "FUNCTION".to_string(),
        });
    }
    Ok(items)
}

pub async fn list_columns(
    profile: &ConnectionProfile,
    database: &str,
    _schema: &str,
    table: &str,
) -> Result<Vec<ColumnItem>, String> {
    let model_schema = load_schema(profile, database).await?;
    let mut cols: Vec<ColumnItem> = model_schema
        .columns
        .into_iter()
        .filter(|c| c.table_name.eq_ignore_ascii_case(table))
        .map(|c| ColumnItem {
            name: c.name,
            data_type: c.data_type,
            nullable: !c.is_key,
            is_primary_key: c.is_key,
        })
        .collect();
    // Append table measures as pseudo-columns marked `[measure]` for quick browsing & IntelliSense
    for m in model_schema
        .measures
        .into_iter()
        .filter(|m| m.table_name.eq_ignore_ascii_case(table))
    {
        cols.push(ColumnItem {
            name: format!("[{}]", m.name),
            data_type: "measure".to_string(),
            nullable: true,
            is_primary_key: false,
        });
    }
    Ok(cols)
}

pub async fn script_object(
    profile: &ConnectionProfile,
    database: &str,
    _schema: &str,
    name: &str,
    kind: &str,
) -> Result<String, String> {
    let model_schema = load_schema(profile, database).await?;
    Ok(streamline_dax::dmv::script_model_object(
        &model_schema,
        name,
        kind,
    ))
}

pub async fn execute_query(
    profile: &ConnectionProfile,
    database: Option<&str>,
    dax: &str,
    max_rows: usize,
    estimated_plan: bool,
    actual_plan: bool,
) -> Result<QueryResultPayload, String> {
    let tok = resolve_token(profile).await?;
    let target = build_target(profile, database);

    // When either plan toggle is enabled in Studio/Extension, capture DAX Server Timings + Query Plan!
    let capture_timings = estimated_plan || actual_plan;
    let capture_plan = estimated_plan || actual_plan;

    let resp = DaxEngine::execute_query(
        &target,
        tok.as_deref(),
        dax,
        max_rows,
        capture_timings,
        capture_plan,
        false, // Strictly read-only DAX / DMV via execute_query; writes go through dedicated gated commands
    )
    .await?;

    let result_sets: Vec<ResultSetGrid> = resp
        .result_sets
        .into_iter()
        .map(|rs| ResultSetGrid {
            columns: rs
                .columns
                .into_iter()
                .map(|c| ColumnDef {
                    name: c.name,
                    data_type: c.data_type,
                })
                .collect(),
            rows: rs.rows,
            truncated: rs.truncated,
            total_rows_read: rs.total_rows_read,
        })
        .collect();

    let mut messages: Vec<QueryMessage> = resp
        .warnings
        .into_iter()
        .map(|w| QueryMessage {
            level: "warning".to_string(),
            text: w,
            line: None,
        })
        .collect();

    messages.push(QueryMessage {
        level: "info".to_string(),
        text: format!("Transport: {} ({} ms)", resp.transport, resp.execution_ms),
        line: None,
    });

    if let Some(ref st) = resp.server_timings {
        messages.push(QueryMessage {
            level: if st.callback_data_id_count > 0 {
                "warning".to_string()
            } else {
                "info".to_string()
            },
            text: format!(
                "Server Timings — Total: {} ms | FE: {} ms ({:.1}%) | SE: {} ms ({:.1}%, {} queries, {} cache hits, {:.1}x) | DQ: {} ms{}",
                st.total_ms,
                st.fe_ms,
                st.fe_pct,
                st.se_ms,
                st.se_pct,
                st.se_queries,
                st.se_cache_hits,
                st.se_parallelism,
                st.dq_ms,
                if st.callback_data_id_count > 0 {
                    format!(" | ⚠ {} CALLBACKDATAID", st.callback_data_id_count)
                } else {
                    String::new()
                }
            ),
            line: None,
        });
    }

    let plan_tree = resp.query_plan.as_ref().and_then(|qp| {
        let nodes = if !qp.physical_plan.is_empty() {
            &qp.physical_plan
        } else {
            &qp.logical_plan
        };
        if nodes.len() == 1 {
            Some(dax_node_to_plan_op(&nodes[0], 0))
        } else if nodes.len() > 1 {
            Some(PlanOperator {
                id: "dax-root".to_string(),
                physical_op: "DAX Query Plan".to_string(),
                logical_op: format!("{} root statements", nodes.len()),
                estimated_cost_pct: 0.0,
                subtree_cost: 0.0,
                estimated_rows: 0.0,
                actual_rows: None,
                actual_elapsed_ms: None,
                actual_cpu_ms: None,
                object_name: None,
                children: nodes.iter().map(|n| dax_node_to_plan_op(n, 1)).collect(),
            })
        } else {
            None
        }
    });
    let plan_xml = resp.query_plan.as_ref().map(|qp| {
        format!(
            "=== PHYSICAL PLAN ===\n{}\n\n=== LOGICAL PLAN ===\n{}",
            qp.raw_physical, qp.raw_logical
        )
    });

    let engine_ms = resp
        .server_timings
        .as_ref()
        .map(|s| s.total_ms as i64)
        .or(Some(resp.execution_ms as i64));

    let has_plan = resp.query_plan.is_some();
    Ok(QueryResultPayload {
        result_sets,
        messages,
        execution_ms: resp.execution_ms,
        engine_ms,
        data_scanned_bytes: None,
        plan_xml,
        plan_tree,
        plan_mode: if has_plan {
            Some("actual".to_string())
        } else {
            None
        },
        missing_indexes: vec![],
        server_timings: resp.server_timings,
        dax_plan: resp.query_plan,
    })
}

fn dax_node_to_plan_op(node: &DaxPlanNode, depth: usize) -> PlanOperator {
    PlanOperator {
        id: format!("dax-{}-{}", depth, node.line),
        physical_op: node.operator.clone(),
        logical_op: if node.detail.is_empty() {
            node.operator.clone()
        } else {
            node.detail.clone()
        },
        estimated_cost_pct: 0.0,
        subtree_cost: 0.0,
        estimated_rows: node.records.unwrap_or(0) as f64,
        actual_rows: node.records.map(|r| r as f64),
        actual_elapsed_ms: None,
        actual_cpu_ms: None,
        object_name: None,
        children: if depth >= 64 {
            Vec::new()
        } else {
            node.children
                .iter()
                .map(|c| dax_node_to_plan_op(c, depth + 1))
                .collect()
        },
    }
}

pub async fn list_activity(
    profile: &ConnectionProfile,
    database: Option<&str>,
) -> Result<Vec<ActiveSessionItem>, String> {
    let tok = resolve_token(profile)
        .await?
        .ok_or_else(|| "Power BI token required.".to_string())?;
    let model = database
        .filter(|s| !s.is_empty())
        .unwrap_or(profile.database.trim());
    if !profile.host.trim().to_ascii_lowercase().starts_with("asazure://") {
        if let Some(ctx) = streamline_dax::resolve_pbi_context(
            &tok,
            profile.host.trim(),
            Some(profile.warehouse.trim()).filter(|s| !s.is_empty()),
            model,
            Some(profile.catalog.trim()).filter(|s| !s.is_empty()),
        )
        .await
        {
            if !ctx.is_on_dedicated_capacity {
                return Err(format!(
                    "Activity Monitor ($SYSTEM.DISCOVER_SESSIONS) is not available on Power BI Pro workspace '{}' — Fabric / Premium capacity with XMLA endpoint is required.",
                    ctx.workspace_name
                ));
            }
        }
    }
    let mut client =
        streamline_dax::xmla_http::XmlaHttpClient::connect(profile.host.trim(), model, &tok)
            .await?;
    let sets = client
        .execute_statement("SELECT * FROM $SYSTEM.DISCOVER_SESSIONS", 500)
        .await;
    client.end_session().await;
    let sets = sets?;

    let mut out = Vec::new();
    if let Some(rs) = sets.first() {
        for r in streamline_dax::xml_parse::result_set_to_maps(rs) {
            out.push(ActiveSessionItem {
                session_id: r.get("SESSION_SPID").or_else(|| r.get("SESSION_ID")).cloned().unwrap_or_default(),
                status: r.get("SESSION_STATUS").cloned().unwrap_or_default(),
                login_name: r.get("SESSION_USER_NAME").cloned().unwrap_or_default(),
                database_name: r.get("SESSION_CURRENT_DATABASE").cloned().unwrap_or_default(),
                command: r.get("SESSION_LAST_COMMAND").cloned().unwrap_or_default(),
                wait_type: String::new(),
                blocking_session_id: String::new(),
                cpu_ms: r.get("SESSION_CPU_TIME_MS").and_then(|s| s.parse().ok()).unwrap_or(0),
                elapsed_ms: r.get("SESSION_ELAPSED_TIME_MS").and_then(|s| s.parse().ok()).unwrap_or(0),
                sql_text: r.get("SESSION_LAST_COMMAND").cloned().unwrap_or_default(),
            });
        }
    }
    Ok(out)
}

pub async fn kill_session(
    profile: &ConnectionProfile,
    database: Option<&str>,
    session_id: &str,
) -> Result<String, String> {
    let tok = resolve_token(profile)
        .await?
        .ok_or_else(|| "Power BI token required.".to_string())?;
    let model = database
        .filter(|s| !s.is_empty())
        .unwrap_or(profile.database.trim());
    let sid = session_id.trim();
    if sid.is_empty() {
        return Err("Session SPID or SessionID is required.".to_string());
    }
    let mut client =
        streamline_dax::xmla_http::XmlaHttpClient::connect(profile.host.trim(), model, &tok)
            .await?;
    let sid_esc = streamline_dax::safety::escape_xml(sid);
    let cmd = if sid.chars().all(|c| c.is_ascii_digit()) {
        format!(
            r#"<Cancel xmlns="http://schemas.microsoft.com/analysisservices/2003/engine"><SPID>{sid_esc}</SPID></Cancel>"#
        )
    } else {
        format!(
            r#"<Cancel xmlns="http://schemas.microsoft.com/analysisservices/2003/engine"><SessionID>{sid_esc}</SessionID></Cancel>"#
        )
    };
    let res = client.execute_command_xml(&cmd, 0).await;
    client.end_session().await;
    res?;
    Ok(format!("Cancelled Analysis Services session '{}'.", sid))
}

pub async fn analyze_vertipaq(
    profile: &ConnectionProfile,
    database: Option<&str>,
    options: &VertiPaqOptions,
    export_vpax_path: Option<&Path>,
) -> Result<VertiPaqReport, String> {
    let tok = resolve_token(profile)
        .await?
        .ok_or_else(|| "Power BI token required for VertiPaq Analyzer.".to_string())?;
    let model = database
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(profile.database.trim());
    let ws_id = Some(profile.warehouse.trim()).filter(|s| !s.is_empty());
    let ds_id = Some(profile.catalog.trim()).filter(|s| !s.is_empty());
    DaxEngine::analyze_vertipaq_with_ids(
        profile.host.trim(),
        ws_id,
        model,
        ds_id,
        &tok,
        options,
        export_vpax_path,
    )
    .await
}

pub async fn benchmark_query(
    profile: &ConnectionProfile,
    database: Option<&str>,
    query_name: &str,
    dax: &str,
    cfg: &BenchmarkConfig,
) -> Result<BenchmarkReport, String> {
    let tok = resolve_token(profile)
        .await?
        .ok_or_else(|| "Power BI token required for DAX benchmarking.".to_string())?;
    let model = database
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(profile.database.trim());
    let ws_id = Some(profile.warehouse.trim()).filter(|s| !s.is_empty());
    let ds_id = Some(profile.catalog.trim()).filter(|s| !s.is_empty());
    DaxEngine::benchmark_query_with_ids(
        profile.host.trim(),
        ws_id,
        model,
        ds_id,
        &tok,
        query_name,
        dax,
        cfg,
    )
    .await
}

pub async fn benchmark_group(
    profile: &ConnectionProfile,
    database: Option<&str>,
    queries: &[QueryGroupItem],
    cfg: &BenchmarkConfig,
) -> Result<QueryGroupBenchmarkReport, String> {
    let tok = resolve_token(profile)
        .await?
        .ok_or_else(|| "Power BI token required for Query-Group benchmarking.".to_string())?;
    let model = database
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(profile.database.trim());
    let ws_id = Some(profile.warehouse.trim()).filter(|s| !s.is_empty());
    let ds_id = Some(profile.catalog.trim()).filter(|s| !s.is_empty());
    DaxEngine::benchmark_group_with_ids(
        profile.host.trim(),
        ws_id,
        model,
        ds_id,
        &tok,
        queries,
        cfg,
    )
    .await
}

pub async fn refresh_model(
    profile: &ConnectionProfile,
    database: Option<&str>,
    refresh_type: &str,
    tables: &[String],
) -> Result<String, String> {
    let tok = resolve_token(profile)
        .await?
        .ok_or_else(|| "Power BI token required for model refresh.".to_string())?;
    let model = database
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(profile.database.trim());
    let ds_id = if !profile.catalog.trim().is_empty() {
        Some(profile.catalog.trim())
    } else {
        None
    };
    DaxEngine::refresh_model(profile.host.trim(), model, ds_id, &tok, refresh_type, tables).await
}

pub fn format_dax(input: &str) -> String {
    DaxEngine::format_dax(input)
}

pub fn discover_local_desktop() -> Vec<LocalPbiInstance> {
    DaxEngine::discover_local_desktop()
}
