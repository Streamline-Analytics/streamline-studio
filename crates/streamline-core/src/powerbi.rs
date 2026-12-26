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
static STORAGE_AZ_TOKEN_CACHE: Mutex<Option<(String, Instant)>> = Mutex::new(None);
static FABRIC_AZ_TOKEN_CACHE: Mutex<Option<(String, Instant)>> = Mutex::new(None);
type SchemaCacheKey = (String, String, String, String, String, String);
type SchemaCacheMap = HashMap<SchemaCacheKey, (ModelSchema, Instant)>;
static SCHEMA_CACHE: Lazy<Mutex<SchemaCacheMap>> = Lazy::new(|| Mutex::new(HashMap::new()));
static SCHEMA_CACHE_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
type LiveReportCacheKey = (String, String, String); // (identity_key, workspace_id, report_id)
type LiveReportCacheMap = HashMap<LiveReportCacheKey, (streamline_dax::e2e_lineage::ParsedPbipReport, Instant)>;
static LIVE_REPORT_CACHE: Lazy<Mutex<LiveReportCacheMap>> = Lazy::new(|| Mutex::new(HashMap::new()));
static LIVE_REPORT_CACHE_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Invalidate cached schema for a connection/model (used after Live XMLA measure edits & Refresh).
/// Increments `SCHEMA_CACHE_GEN` so any slower in-flight schema load cannot re-insert stale data (N04).
pub fn clear_schema_cache() {
    SCHEMA_CACHE_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if let Ok(mut guard) = SCHEMA_CACHE.lock() {
        guard.clear();
    }
}

/// Invalidate cached live Power BI / Fabric reports (triggered by Refresh button).
/// Increments `LIVE_REPORT_CACHE_GEN` so stale in-flight fetches cannot re-populate after Refresh (N04).
pub fn clear_live_report_cache() {
    LIVE_REPORT_CACHE_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if let Ok(mut guard) = LIVE_REPORT_CACHE.lock() {
        guard.clear();
    }
}

fn try_insert_schema_cache_if_current(key: SchemaCacheKey, schema: ModelSchema, start_gen: u64) -> bool {
    if SCHEMA_CACHE_GEN.load(std::sync::atomic::Ordering::SeqCst) != start_gen {
        return false;
    }
    if let Ok(mut guard) = SCHEMA_CACHE.lock() {
        if SCHEMA_CACHE_GEN.load(std::sync::atomic::Ordering::SeqCst) != start_gen {
            return false;
        }
        guard.retain(|_, (_, fetched)| fetched.elapsed() < Duration::from_secs(60));
        if guard.len() >= 64 {
            guard.clear();
        }
        guard.insert(key, (schema, Instant::now()));
        return true;
    }
    false
}

/// Fetch a Microsoft Fabric REST API (`https://api.fabric.microsoft.com`) access token via `az` CLI.
pub fn fetch_fabric_azure_cli_token() -> Result<String, String> {
    azure_cli_token("https://api.fabric.microsoft.com", "Fabric", &FABRIC_AZ_TOKEN_CACHE)
}

fn azure_cli_token(
    resource: &str,
    label: &str,
    cache: &Mutex<Option<(String, Instant)>>,
) -> Result<String, String> {
    // This runs on the blocking pool. Only one az process per resource is
    // needed even when many workspaces start their first trace together.
    let mut guard = cache.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some((tok, fetched)) = guard.as_ref() {
        if fetched.elapsed() < Duration::from_secs(40 * 60)
            && !crate::mssql::jwt_expires_within(tok, 180)
        {
            return Ok(tok.clone());
        }
    }
    for bin in crate::platform::cli_candidates("az") {
        let Ok(out) = crate::platform::run_cli_output(
            &bin,
            &["account", "get-access-token", "--resource", resource, "--query", "accessToken", "-o", "tsv"],
        ) else { continue };
        if out.status.success() {
            let token = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !token.is_empty() {
                *guard = Some((token.clone(), Instant::now()));
                return Ok(token);
            }
        }
        break;
    }
    Err(format!("Azure CLI could not obtain a {label} token. Check the active account and its permissions or run az login."))
}

pub(crate) async fn resolve_onelake_token(profile: &ConnectionProfile) -> Result<String, String> {
    match profile.auth_mode {
        AuthMode::AzureCli => {
            let token = tokio::task::spawn_blocking(|| {
                azure_cli_token("https://storage.azure.com/", "OneLake", &STORAGE_AZ_TOKEN_CACHE)
            }).await.map_err(|_| "OneLake token request interrupted.")??;
            crate::headless_azure::check_token(profile, &token)?;
            Ok(token)
        }
        AuthMode::EntraSso => crate::entra_sso::cached_session_storage_token(
            &profile.id, &profile.group, &profile.tenant_id, &profile.username,
        ).await,
        _ => Err("OneLake requires a storage token. Use Azure CLI or Entra SSO.".into()),
    }
}

/// Resolve a Microsoft Fabric REST API Bearer token (`https://api.fabric.microsoft.com/.default`)
/// for a Power BI or Fabric connection profile (used for Fabric Report `getDefinition`, Notebooks, Pipelines).
pub async fn resolve_fabric_token(profile: &ConnectionProfile) -> Result<Option<String>, String> {
    if !matches!(
        profile.engine,
        crate::models::EngineKind::PowerBi | crate::models::EngineKind::Fabric
    ) {
        return Ok(None);
    }
    if profile.engine == crate::models::EngineKind::PowerBi && is_local_desktop(profile) {
        return Ok(None);
    }
    match profile.auth_mode {
        AuthMode::EntraSso => {
            let tok = crate::entra_sso::get_access_token_for_group(
                &profile.id,
                &profile.group,
                &profile.tenant_id,
                &profile.username,
                crate::entra_sso::SCOPE_FABRIC,
                crate::entra_sso::TAG_FABRIC,
            )
            .await?;
            crate::entra_sso::check_fabric_account(profile, &tok)?;
            Ok(Some(tok))
        }
        AuthMode::AzureCli => {
            let tok = tokio::task::spawn_blocking(fetch_fabric_azure_cli_token)
                .await
                .map_err(|e| format!("Fabric Azure CLI token task failed: {}", e))??;
            crate::headless_azure::check_token(profile, &tok)?;
            Ok(Some(tok))
        }
        AuthMode::AccessToken | AuthMode::Pat => {
            let tok = profile.access_token.trim().to_string();
            if tok.is_empty() {
                Ok(None)
            } else {
                Ok(Some(tok))
            }
        }
        _ => Ok(None),
    }
}

/// Fetch a Power BI / Analysis Services Entra ID access token via `az` / `az.cmd`,
/// cached in memory for 40 minutes.
pub fn fetch_powerbi_azure_cli_token() -> Result<String, String> {
    azure_cli_token("https://analysis.windows.net/powerbi/api", "Power BI", &PBI_AZ_TOKEN_CACHE)
}

pub fn clear_powerbi_az_token_cache() {
    if let Ok(mut guard) = STORAGE_AZ_TOKEN_CACHE.lock() {
        *guard = None;
    }
    if let Ok(mut guard) = PBI_AZ_TOKEN_CACHE.lock() {
        *guard = None;
    }
    if let Ok(mut guard) = FABRIC_AZ_TOKEN_CACHE.lock() {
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
            let tok = crate::entra_sso::get_access_token_for_group(
                &profile.id,
                &profile.group,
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
            crate::headless_azure::check_token(profile, &tok)?;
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

pub(crate) fn is_local_desktop(profile: &ConnectionProfile) -> bool {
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
    // For unsaved workspace discovery (`id == ""`), strip `group` when resolving the token so:
    // (a) blank tenant/email triggers `force_picker = true` (Client A's browser cookie cannot hijack Client B),
    // (b) no orphaned `entra_grp:<folder>` Keychain entry is created, and
    // (c) the token is stored strictly under the exact JWT `entra_id:<tid>:<upn>` identity stamped below.
    let mut discovery_profile = profile.clone();
    if discovery_profile.id.trim().is_empty() {
        discovery_profile.group = String::new();
    }
    let tok = resolve_token(&discovery_profile)
        .await?
        .ok_or_else(|| "Power BI token required.".to_string())?;
    let (jwt_tid, jwt_upn) = crate::entra_sso::extract_jwt_identity(&tok);
    let mut workspaces = streamline_dax::rest_fallback::list_workspaces(&tok).await?;
    for ws in &mut workspaces {
        if ws.tenant_id.is_none() {
            ws.tenant_id = jwt_tid.clone();
        }
        if ws.user_principal_name.is_none() {
            ws.user_principal_name = jwt_upn.clone();
        }
    }
    Ok(workspaces)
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
    let id_key = crate::entra_sso::shared_identity_key(
        &profile.id,
        &profile.group,
        &profile.tenant_id,
        &profile.username,
    );
    let cache_key: SchemaCacheKey = (
        id_key,
        profile.id.trim().to_string(),
        profile.host.trim().to_ascii_lowercase(),
        profile.warehouse.trim().to_ascii_lowercase(),
        profile.catalog.trim().to_ascii_lowercase(),
        model.to_ascii_lowercase(),
    );
    let start_gen = SCHEMA_CACHE_GEN.load(std::sync::atomic::Ordering::SeqCst);
    if let Ok(guard) = SCHEMA_CACHE.lock() {
        if let Some((schema, fetched)) = guard.get(&cache_key) {
            if fetched.elapsed() < Duration::from_secs(60) {
                return Ok(schema.clone());
            }
        }
    }
    let tok = resolve_token(profile)
        .await?
        .ok_or_else(|| {
            if profile.auth_mode == AuthMode::LocalDesktop {
                "Schema DMV discovery for Local Power BI Desktop requires an XMLA session (not yet supported over local TCP)."
                    .to_string()
            } else {
                "Power BI token required for XMLA/REST schema discovery.".to_string()
            }
        })?;
    let ws_id = Some(profile.warehouse.trim()).filter(|s| !s.is_empty());
    let ds_id = Some(profile.catalog.trim()).filter(|s| !s.is_empty());
    let schema =
        DaxEngine::load_schema_with_ids(profile.host.trim(), ws_id, model, ds_id, &tok).await?;
    let _ = try_insert_schema_cache_if_current(cache_key, schema.clone(), start_gen);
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
    for cg in &schema.calculation_groups {
        if !cg.table_name.trim().is_empty() {
            items.push(ObjectItem {
                schema: format!("Precedence {}", cg.precedence),
                name: cg.table_name.clone(),
                kind: "CALC_GROUP".to_string(),
            });
        }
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
        .map(|c| {
            let dtype = if c.column_type.eq_ignore_ascii_case("Calculated") {
                format!("{} (calc)", c.data_type)
            } else {
                c.data_type
            };
            ColumnItem {
                name: c.name,
                data_type: dtype,
                nullable: !c.is_key,
                is_primary_key: c.is_key,
            }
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
    submit_refresh(profile, database, refresh_type, tables)
        .await
        .map(|receipt| receipt.message)
}

fn refresh_selection<'a>(
    profile: &'a ConnectionProfile,
    database: Option<&'a str>,
) -> Result<(&'a str, Option<&'a str>, Option<&'a str>), String> {
    let model = database.map(str::trim).filter(|s| !s.is_empty())
        .unwrap_or(profile.database.trim());
    let workspace = Some(profile.warehouse.trim()).filter(|s| !s.is_empty());
    let mut dataset = Some(profile.catalog.trim()).filter(|s| !s.is_empty());
    if let Some(id) = dataset {
        if !model.eq_ignore_ascii_case(profile.database.trim()) && !model.eq_ignore_ascii_case(id) {
            if profile.id.contains(":model:") {
                return Err("The selected Fabric model has changed. Reopen it in Object Explorer.".into());
            }
            // The RPC server hydrates the original saved connection, which
            // may have a pinned ID for a different default model.
            dataset = None;
        }
    }
    if model.is_empty() && dataset.is_none() {
        return Err("Select a semantic model to view or request a refresh.".into());
    }
    Ok((model, workspace, dataset))
}

pub async fn submit_refresh(
    profile: &ConnectionProfile,
    database: Option<&str>,
    refresh_type: &str,
    tables: &[String],
) -> Result<streamline_dax::models::RefreshReceipt, String> {
    if profile.engine != crate::models::EngineKind::PowerBi || is_local_desktop(profile) {
        return Err("Select a cloud semantic model to request a refresh.".into());
    }
    if crate::headless_azure::enabled() {
        return Err("Headless Azure is read-only and cannot request a refresh.".into());
    }
    let (model, ws_id, ds_id) = refresh_selection(profile, database)?;
    let tok = resolve_token(profile)
        .await?
        .ok_or_else(|| "Power BI token required for model refresh.".to_string())?;
    DaxEngine::submit_refresh(profile.host.trim(), ws_id, model, ds_id, &tok, refresh_type, tables).await
}

pub fn format_dax(input: &str) -> String {
    DaxEngine::format_dax(input)
}

pub fn discover_local_desktop() -> Vec<LocalPbiInstance> {
    DaxEngine::discover_local_desktop()
}

pub fn import_vpax(path: &str) -> Result<VertiPaqReport, String> {
    DaxEngine::import_vpax(Path::new(path))
}

#[allow(clippy::too_many_arguments)]
pub async fn capture_all_queries(
    profile: &ConnectionProfile,
    database: Option<&str>,
    duration_secs: u64,
    max_events: usize,
    filter_to_model: bool,
    clear_cache_on_start: bool,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Result<Vec<streamline_dax::models::AllQueriesEvent>, String> {
    let tok = resolve_token(profile)
        .await?
        .ok_or_else(|| "Power BI token required for All Queries live trace.".to_string())?;
    let model = database
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(profile.database.trim());
    let ws_id = Some(profile.warehouse.trim()).filter(|s| !s.is_empty());
    let ds_id = Some(profile.catalog.trim()).filter(|s| !s.is_empty());
    DaxEngine::capture_all_queries(
        profile.host.trim(),
        ws_id,
        model,
        ds_id,
        &tok,
        duration_secs,
        max_events,
        filter_to_model,
        clear_cache_on_start,
        cancel,
    )
    .await
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DaxExportTableSpec {
    pub table_name: String,
    #[serde(default)]
    pub columns: Vec<String>,
    #[serde(default)]
    pub target_table_name: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DaxExportTableOutcome {
    pub table_name: String,
    pub rows_exported: usize,
    pub destination: String,
    pub elapsed_ms: u64,
    pub error: Option<String>,
}

fn sanitize_export_filename(name: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if s.len() > 120 {
        s.truncate(120);
    }
    if s.trim_matches('_').is_empty() {
        return "table_export".to_string();
    }
    let upper = s.to_ascii_uppercase();
    let is_win_reserved = matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if is_win_reserved {
        format!("_{}", s)
    } else {
        s
    }
}

fn infer_sql_type_from_dax_col(data_type: &str, is_fabric: bool) -> String {
    match data_type.trim().to_ascii_lowercase().as_str() {
        "int64" | "integer" | "long" => "BIGINT".to_string(),
        "double" | "float" => "FLOAT".to_string(),
        "decimal" | "currency" => {
            if is_fabric {
                "VARCHAR(64)".to_string()
            } else {
                "NVARCHAR(64)".to_string()
            }
        }
        "bool" | "boolean" => "BIT".to_string(),
        "datetime" | "date" => {
            if is_fabric {
                "VARCHAR(64)".to_string()
            } else {
                "NVARCHAR(64)".to_string()
            }
        }
        _ => {
            if is_fabric {
                "VARCHAR(8000)".to_string()
            } else {
                "NVARCHAR(MAX)".to_string()
            }
        }
    }
}

fn clean_dax_export_column_name(raw: &str) -> String {
    // Strip outer `Table[Column]` / `'Table'[Column]` / `[Column]` prefix without corrupting
    // nested brackets like `Sales[Price [USD]]`, and unescape `]]` -> `]`.
    let trimmed = raw.trim();
    let open_idx = if trimmed.starts_with('\'') {
        // Scan past `'Table Name'` (handling doubled `''`)
        let bytes = trimmed.as_bytes();
        let mut i = 1;
        while i < bytes.len() {
            if bytes[i] == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                i += 1;
                break;
            }
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'[' {
            Some(i)
        } else {
            None
        }
    } else {
        trimmed.find('[')
    };

    if let Some(start) = open_idx {
        if trimmed.ends_with(']') && start + 1 < trimmed.len() - 1 {
            return trimmed[start + 1..trimmed.len() - 1].replace("]]", "]");
        }
    }
    trimmed.to_string()
}

fn dedupe_grid_column_names(grid: &mut ResultSetGrid) {
    let mut seen: HashMap<String, usize> = HashMap::new();
    for (idx, c) in grid.columns.iter_mut().enumerate() {
        let mut cleaned = clean_dax_export_column_name(&c.name);
        if cleaned.trim().is_empty() {
            cleaned = format!("col_{}", idx + 1);
        }
        let low = cleaned.to_ascii_lowercase();
        let count = seen.entry(low).or_insert(0);
        *count += 1;
        c.name = if *count == 1 {
            cleaned
        } else {
            format!("{}_{}", cleaned, count)
        };
    }
}

/// Export one or more Semantic Model tables (full table or specific columns — DaxStudio#1345)
/// to CSV, CSV (UTF-8 BOM — DaxStudio#1413), Excel (.xlsx), Parquet, or directly into a connected
/// SQL Server / Microsoft Fabric target table (DaxStudio#1435 / #787 / #1355).
#[allow(clippy::too_many_arguments)]
pub async fn export_model_tables(
    profile: &ConnectionProfile,
    database: Option<&str>,
    specs: &[DaxExportTableSpec],
    format: &str,
    output_dir: Option<&str>,
    target_sql_profile: Option<&ConnectionProfile>,
    target_sql_database: Option<&str>,
    target_sql_schema: Option<&str>,
    max_rows_per_table: Option<usize>,
) -> Result<Vec<DaxExportTableOutcome>, String> {
    if specs.is_empty() {
        return Err("Select at least one table to export.".to_string());
    }
    let fmt = format.trim().to_ascii_lowercase();
    if !matches!(
        fmt.as_str(),
        "csv" | "csv_bom" | "csv-bom" | "xlsx" | "excel" | "parquet" | "sql"
    ) {
        return Err(format!("Unsupported export format '{}'.", format));
    }
    let is_sql = fmt == "sql";

    if is_sql {
        let Some(tp) = target_sql_profile else {
            return Err("Target SQL Server / Fabric connection is required for SQL export.".to_string());
        };
        if !matches!(
            tp.engine,
            crate::models::EngineKind::Fabric | crate::models::EngineKind::SqlServer
        ) {
            return Err(
                "Direct SQL Export supports SQL Server and Microsoft Fabric SQL targets."
                    .to_string(),
            );
        }
    } else {
        let dir = output_dir
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Output folder path is required for file export.".to_string())?;
        let p = Path::new(dir);
        if p.components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err("Invalid output directory path ('..' not allowed).".to_string());
        }
        if let Ok(meta) = std::fs::symlink_metadata(p) {
            if meta.file_type().is_symlink() {
                return Err(format!("Refused symlink export folder '{}'.", dir));
            }
            if !meta.is_dir() {
                return Err(format!("Export path '{}' is not a directory.", dir));
            }
        }
        std::fs::create_dir_all(p)
            .map_err(|e| format!("Failed creating export folder '{}': {}", dir, e))?;
    }

    let row_cap = max_rows_per_table.unwrap_or(500_000).clamp(1, 2_000_000);
    let mut outcomes = Vec::with_capacity(specs.len());
    let mut used_target_names: HashMap<String, usize> = HashMap::new();

    for spec in specs {
        let started = Instant::now();
        if spec.table_name.trim().is_empty() {
            outcomes.push(DaxExportTableOutcome {
                table_name: spec.table_name.clone(),
                rows_exported: 0,
                destination: String::new(),
                elapsed_ms: 0,
                error: Some("Table name cannot be empty.".to_string()),
            });
            continue;
        }
        let raw_base = sanitize_export_filename(
            spec.target_table_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&spec.table_name),
        );
        let name_count = used_target_names
            .entry(raw_base.to_ascii_lowercase())
            .or_insert(0);
        *name_count += 1;
        let unique_base = if *name_count == 1 {
            raw_base
        } else {
            format!("{}_{}", raw_base, name_count)
        };

        let dax = DaxEngine::build_export_table_dax(&spec.table_name, &spec.columns, Some(row_cap));
        let qres = execute_query(profile, database, &dax, row_cap, false, false).await;
        match qres {
            Err(e) => {
                outcomes.push(DaxExportTableOutcome {
                    table_name: spec.table_name.clone(),
                    rows_exported: 0,
                    destination: String::new(),
                    elapsed_ms: started.elapsed().as_millis() as u64,
                    error: Some(e),
                });
            }
            Ok(payload) => {
                let Some(mut grid) = payload.result_sets.into_iter().next() else {
                    outcomes.push(DaxExportTableOutcome {
                        table_name: spec.table_name.clone(),
                        rows_exported: 0,
                        destination: String::new(),
                        elapsed_ms: started.elapsed().as_millis() as u64,
                        error: Some("Query returned no result set.".to_string()),
                    });
                    continue;
                };
                dedupe_grid_column_names(&mut grid);

                if is_sql {
                    let Some(tp) = target_sql_profile else {
                        outcomes.push(DaxExportTableOutcome {
                            table_name: spec.table_name.clone(),
                            rows_exported: 0,
                            destination: String::new(),
                            elapsed_ms: started.elapsed().as_millis() as u64,
                            error: Some("Missing SQL target connection.".to_string()),
                        });
                        continue;
                    };
                    let tdb = target_sql_database
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(tp.database.trim());
                    let tschema = target_sql_schema
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("dbo");
                    let ttable = unique_base;
                    let is_fabric = tp.engine == crate::models::EngineKind::Fabric;
                    let col_specs: Vec<crate::models::ImportColumnSpec> = grid
                        .columns
                        .iter()
                        .map(|c| crate::models::ImportColumnSpec {
                            name: c.name.clone(),
                            inferred_sql_type: infer_sql_type_from_dax_col(&c.data_type, is_fabric),
                            nullable: true,
                        })
                        .collect();
                    match crate::mssql::bulk_import_table(
                        tp, tdb, tschema, &ttable, &col_specs, &grid.rows, true,
                    )
                    .await
                    {
                        Ok(written) => outcomes.push(DaxExportTableOutcome {
                            table_name: spec.table_name.clone(),
                            rows_exported: written,
                            destination: format!("[{}].[{}].[{}]", tdb, tschema, ttable),
                            elapsed_ms: started.elapsed().as_millis() as u64,
                            error: None,
                        }),
                        Err(e) => outcomes.push(DaxExportTableOutcome {
                            table_name: spec.table_name.clone(),
                            rows_exported: 0,
                            destination: format!("[{}].[{}].[{}]", tdb, tschema, ttable),
                            elapsed_ms: started.elapsed().as_millis() as u64,
                            error: Some(e),
                        }),
                    }
                } else {
                    let ext = match fmt.as_str() {
                        "csv" | "csv_bom" | "csv-bom" => "csv",
                        "xlsx" | "excel" => "xlsx",
                        "parquet" => "parquet",
                        _ => "csv",
                    };
                    let Some(out_dir_str) = output_dir else {
                        outcomes.push(DaxExportTableOutcome {
                            table_name: spec.table_name.clone(),
                            rows_exported: 0,
                            destination: String::new(),
                            elapsed_ms: started.elapsed().as_millis() as u64,
                            error: Some("Missing output folder path.".to_string()),
                        });
                        continue;
                    };
                    let dest_path = Path::new(out_dir_str).join(format!("{}.{}", unique_base, ext));
                    let dest_str = dest_path.to_string_lossy().to_string();
                    let fmt_clone = fmt.clone();
                    let dest_clone = dest_str.clone();
                    let res = tokio::task::spawn_blocking(move || {
                        crate::io_transfer::export_result_set(&grid, &dest_clone, &fmt_clone)
                    })
                    .await
                    .map_err(|e| format!("Export task failed: {}", e))?;

                    match res {
                        Ok(written) => outcomes.push(DaxExportTableOutcome {
                            table_name: spec.table_name.clone(),
                            rows_exported: written,
                            destination: dest_str,
                            elapsed_ms: started.elapsed().as_millis() as u64,
                            error: None,
                        }),
                        Err(e) => outcomes.push(DaxExportTableOutcome {
                            table_name: spec.table_name.clone(),
                            rows_exported: 0,
                            destination: dest_str,
                            elapsed_ms: started.elapsed().as_millis() as u64,
                            error: Some(e),
                        }),
                    }
                }
            }
        }
    }

    Ok(outcomes)
}

// ---------------- v0.8.0: Diff, BPA, TMDL, Load Test, Params, Lineage, Refreshes, HTML Report ----------------

pub fn diff_vpax_files(
    before_path: &str,
    after_path: &str,
) -> Result<streamline_dax::models::VpaxDiffReport, String> {
    DaxEngine::diff_vpax_files(Path::new(before_path), Path::new(after_path))
}

pub fn diff_vpax_reports(
    before: &VertiPaqReport,
    after: &VertiPaqReport,
) -> streamline_dax::models::VpaxDiffReport {
    DaxEngine::diff_vpax_reports(before, after)
}

pub fn load_tmdl(path: &str) -> Result<(ModelSchema, VertiPaqReport), String> {
    DaxEngine::load_tmdl_folder(Path::new(path))
}

pub fn run_bpa_vpax(
    path: &str,
    min_severity: Option<&str>,
) -> Result<streamline_dax::models::BpaReport, String> {
    let vp = DaxEngine::import_vpax(Path::new(path))?;
    Ok(DaxEngine::run_bpa(None, Some(&vp), "vpax", min_severity))
}

pub fn run_bpa_tmdl(
    path: &str,
    min_severity: Option<&str>,
) -> Result<streamline_dax::models::BpaReport, String> {
    let (schema, vp) = DaxEngine::load_tmdl_folder(Path::new(path))?;
    Ok(DaxEngine::run_bpa(Some(&schema), Some(&vp), "tmdl", min_severity))
}

pub async fn run_bpa_live(
    profile: &ConnectionProfile,
    database: Option<&str>,
    min_severity: Option<&str>,
) -> Result<streamline_dax::models::BpaReport, String> {
    let db = database.unwrap_or("");
    let schema = load_schema(profile, db).await?;
    let vp = analyze_vertipaq(profile, database, &VertiPaqOptions::default(), None)
        .await
        .ok();
    Ok(DaxEngine::run_bpa(
        Some(&schema),
        vp.as_ref(),
        "live",
        min_severity,
    ))
}

pub fn extract_dax_parameters(dax: &str) -> Vec<String> {
    DaxEngine::extract_dax_parameters(dax)
}

pub fn bind_dax_parameters(
    dax: &str,
    params: &[streamline_dax::models::DaxParameterValue],
) -> Result<String, String> {
    DaxEngine::bind_dax_parameters(dax, params)
}

pub async fn measure_lineage_live(
    profile: &ConnectionProfile,
    database: Option<&str>,
    focus_measure: Option<&str>,
) -> Result<streamline_dax::models::MeasureLineageGraph, String> {
    let db = database.unwrap_or("");
    let schema = load_schema(profile, db).await?;
    Ok(DaxEngine::build_measure_lineage(&schema, focus_measure))
}

pub fn measure_lineage_tmdl(
    path: &str,
    focus_measure: Option<&str>,
) -> Result<streamline_dax::models::MeasureLineageGraph, String> {
    let (schema, _) = DaxEngine::load_tmdl_folder(Path::new(path))?;
    Ok(DaxEngine::build_measure_lineage(&schema, focus_measure))
}

pub async fn run_load_test(
    profile: &ConnectionProfile,
    database: Option<&str>,
    cfg: &streamline_dax::models::LoadTestConfig,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Result<streamline_dax::models::LoadTestReport, String> {
    let tok = resolve_token(profile).await?;
    let target = build_target(profile, database);
    let model_label = database
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(profile.database.trim());
    DaxEngine::run_load_test(&target, tok.as_deref(), model_label, cfg, cancel).await
}

pub async fn get_refresh_history(
    profile: &ConnectionProfile,
    database: Option<&str>,
    top: usize,
) -> Result<Vec<streamline_dax::models::RefreshHistoryEntry>, String> {
    if is_local_desktop(profile) {
        return Err("Refresh history is only available for Power BI / Microsoft Fabric cloud Semantic Models.".to_string());
    }
    let (model, ws_id, ds_id) = refresh_selection(profile, database)?;
    let tok = resolve_token(profile)
        .await?
        .ok_or_else(|| "Power BI token required for refresh history.".to_string())?;
    DaxEngine::get_refresh_history(profile.host.trim(), ws_id, model, ds_id, &tok, top).await
}

pub fn generate_audit_html_report(
    input: &streamline_dax::models::AuditHtmlReportInput,
) -> String {
    DaxEngine::generate_audit_html_report(input)
}

pub fn write_audit_html_report(
    input: &streamline_dax::models::AuditHtmlReportInput,
    path: &str,
) -> Result<u64, String> {
    DaxEngine::write_audit_html_report(input, Path::new(path))
}

pub fn generate_e2e_lineage_html_pack(
    graph: &streamline_dax::models::E2eLineageGraph,
) -> String {
    DaxEngine::generate_e2e_lineage_html_pack(graph)
}

pub fn write_e2e_lineage_html_pack(
    graph: &streamline_dax::models::E2eLineageGraph,
    path: &str,
) -> Result<u64, String> {
    DaxEngine::write_e2e_lineage_html_pack(graph, Path::new(path))
}

// ---------------- v1.0.0: Cross-Platform TMDL & Live XMLA Authoring Lite ----------------

pub async fn preview_measure_edit(
    profile: Option<&ConnectionProfile>,
    database: Option<&str>,
    tmdl_path: Option<&str>,
    spec: &streamline_dax::models::MeasureEditSpec,
) -> Result<streamline_dax::models::MeasureEditPreview, String> {
    if let Some(tp) = tmdl_path.map(str::trim).filter(|s| !s.is_empty()) {
        let tp_owned = tp.to_string();
        let spec_owned = spec.clone();
        return tokio::task::spawn_blocking(move || {
            streamline_dax::authoring::preview_tmdl_measure_edit(Path::new(&tp_owned), &spec_owned)
        })
        .await
        .map_err(|e| format!("TMDL preview task failed: {}", e))?;
    }
    let prof = profile.ok_or_else(|| "Provide a Power BI connection or a local TMDL folder.".to_string())?;
    let db = database.unwrap_or("");
    let schema = load_schema(prof, db).await?;
    streamline_dax::authoring::preview_xmla_measure_edit(&schema, spec)
}

pub async fn apply_measure_edit(
    profile: Option<&ConnectionProfile>,
    database: Option<&str>,
    tmdl_path: Option<&str>,
    spec: &streamline_dax::models::MeasureEditSpec,
) -> Result<streamline_dax::models::MeasureEditApplyResult, String> {
    if let Some(tp) = tmdl_path.map(str::trim).filter(|s| !s.is_empty()) {
        let tp_owned = tp.to_string();
        let spec_owned = spec.clone();
        return tokio::task::spawn_blocking(move || {
            streamline_dax::authoring::apply_tmdl_measure_edit(Path::new(&tp_owned), &spec_owned)
        })
        .await
        .map_err(|e| format!("TMDL apply task failed: {}", e))?;
    }
    let prof = profile.ok_or_else(|| "Provide a Power BI XMLA connection or a local TMDL folder.".to_string())?;
    if is_local_desktop(prof) {
        return Err("Live TMSL deployment is only supported on Power BI / Fabric / Azure AS XMLA endpoints (use PBIP/TMDL for Desktop files).".to_string());
    }
    let tok = resolve_token(prof)
        .await?
        .ok_or_else(|| "Power BI token required for XMLA measure deployment.".to_string())?;
    let model = database
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(prof.database.trim());
    let ws_id = Some(prof.warehouse.trim()).filter(|s| !s.is_empty());
    let ds_id = Some(prof.catalog.trim()).filter(|s| !s.is_empty());
    let res = DaxEngine::deploy_measure_xmla(prof.host.trim(), ws_id, model, ds_id, &tok, spec).await?;
    clear_schema_cache();
    Ok(res)
}

// ---------------- v1.0.0: Model Memory & Schema Drift Snapshots ----------------

pub async fn capture_and_save_snapshot(
    profile: Option<&ConnectionProfile>,
    database: Option<&str>,
    tmdl_path: Option<&str>,
) -> Result<crate::snapshots::ModelDriftSnapshot, String> {
    if let Some(tp) = tmdl_path.map(str::trim).filter(|s| !s.is_empty()) {
        let tp_owned = tp.to_string();
        return tokio::task::spawn_blocking(move || {
            let (schema, vp) = DaxEngine::load_tmdl_folder(Path::new(&tp_owned))?;
            let bpa = DaxEngine::run_bpa(Some(&schema), Some(&vp), "tmdl", None);
            let snap = crate::snapshots::build_snapshot(
                &schema.database_name,
                "PBIP / TMDL",
                Some(&schema),
                Some(&vp),
                Some(&bpa),
            );
            crate::snapshots::save_snapshot(&snap)?;
            Ok::<_, String>(snap)
        })
        .await
        .map_err(|e| format!("Snapshot task failed: {}", e))?;
    }
    let prof = profile.ok_or_else(|| "Provide a Power BI connection or a local TMDL path.".to_string())?;
    let db = database
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(prof.database.trim());
    let schema = load_schema(prof, db).await?;
    let vp = analyze_vertipaq(prof, Some(db), &VertiPaqOptions::default(), None)
        .await
        .ok();
    let bpa = DaxEngine::run_bpa(Some(&schema), vp.as_ref(), "live", None);
    let snap = crate::snapshots::build_snapshot(
        &schema.database_name,
        &prof.name,
        Some(&schema),
        vp.as_ref(),
        Some(&bpa),
    );
    crate::snapshots::save_snapshot(&snap)?;
    Ok(snap)
}

pub fn now_utc_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339()
}

/// Build an End-to-End Cross-Stack Data Lineage graph bridging one OR MULTIPLE
/// Tier 1 & Tier 2 SQL Workspaces / Lakehouses / Databases (e.g. Bronze + Silver + Gold
/// across different Fabric workspaces or Databricks catalogs!) -> Power Query M / DirectLake
/// Partitions -> Semantic Model Tables -> DAX Measures -> PBIP Power BI Report Visuals & Pages.
/// Supports a single Power BI semantic model, ALL models in a workspace (`__ALL__`), or
/// multiple Power BI workspaces via `build_e2e_lineage_multi_pbi`.
#[allow(clippy::too_many_arguments)]
pub async fn build_e2e_lineage(
    pbi_profile: Option<&ConnectionProfile>,
    pbi_database: Option<&str>,
    tmdl_path: Option<&str>,
    report_path: Option<&str>,
    sql_sources: &[crate::models::SqlLineageSource],
    sql_max_objects: usize,
    focus_node: Option<&str>,
) -> Result<streamline_dax::models::E2eLineageGraph, String> {
    let single_pbi: Vec<crate::models::SqlLineageSource> = match pbi_profile {
        Some(p) => vec![crate::models::SqlLineageSource {
            profile: p.clone(),
            database: pbi_database
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| p.database.clone()),
        }],
        None => Vec::new(),
    };
    build_e2e_lineage_multi_pbi(
        &single_pbi,
        tmdl_path,
        report_path,
        sql_sources,
        sql_max_objects,
        focus_node,
    )
    .await
}

/// Multi-workspace Power BI + Multi-workspace SQL End-to-End Cross-Stack Data Lineage.
/// Scans all selected Power BI workspaces with bounded concurrency
/// while namespacing models as `<Workspace> / <Model>` whenever multiple workspaces are attached.
#[allow(clippy::too_many_arguments)]
pub async fn build_e2e_lineage_multi_pbi(
    pbi_sources: &[crate::models::SqlLineageSource],
    tmdl_path: Option<&str>,
    report_path: Option<&str>,
    sql_sources: &[crate::models::SqlLineageSource],
    sql_max_objects: usize,
    focus_node: Option<&str>,
) -> Result<streamline_dax::models::E2eLineageGraph, String> {
    build_e2e_lineage_with_options(
        pbi_sources,
        tmdl_path,
        report_path,
        sql_sources,
        sql_max_objects,
        focus_node,
        &crate::models::E2eTraceOptions::default(),
    )
    .await
}

/// Full v0.9.0 / v1.0.0 End-to-End Cross-Stack Lineage orchestrator with opt-in:
/// - Live Power BI / Fabric Service report discovery (targeted by traced `datasetId`,
///   Fabric `getDefinition` PBIR + in-memory `.pbix` Export fallback, 10-min TTL cache)
/// - Upstream Source Systems → Notebooks / Pipelines / Procs across all 13 engines + Local Repo folder.
#[allow(clippy::too_many_arguments)]
pub async fn build_e2e_lineage_with_options(
    pbi_sources: &[crate::models::SqlLineageSource],
    tmdl_path: Option<&str>,
    report_path: Option<&str>,
    sql_sources: &[crate::models::SqlLineageSource],
    sql_max_objects: usize,
    focus_node: Option<&str>,
    options: &crate::models::E2eTraceOptions,
) -> Result<streamline_dax::models::E2eLineageGraph, String> {
    if options.force_refresh_cache {
        clear_schema_cache();
        clear_live_report_cache();
        crate::upstream_lineage::clear_upstream_cache();
    }
    // 1. Load Semantic Model schema(s) + shared expressions (single model, ALL models in selected workspaces, PBIP/TMDL, or SQL-only)
    let mut extra_warnings: Vec<String> = Vec::new();
    let mut auth_expired_hints: Vec<streamline_dax::models::AuthExpiredHint> = Vec::new();
    let mut seen_auth_expired: std::collections::HashSet<String> = std::collections::HashSet::new();
    let record_auth_hint = |prof: &ConnectionProfile,
                            err: &str,
                            hints: &mut Vec<streamline_dax::models::AuthExpiredHint>,
                            seen: &mut std::collections::HashSet<String>| {
        if !crate::dispatcher::is_auth_expired_error(err) {
            return;
        }
        let dedupe_key = if !prof.id.trim().is_empty() {
            prof.id.clone()
        } else {
            prof.name.clone()
        };
        if !seen.insert(dedupe_key) {
            return;
        }
        let eng_str = serde_json::to_value(&prof.engine)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_else(|| format!("{:?}", prof.engine).to_ascii_lowercase());
        let auth_str = serde_json::to_value(&prof.auth_mode)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_else(|| format!("{:?}", prof.auth_mode).to_ascii_lowercase());
        hints.push(streamline_dax::models::AuthExpiredHint {
            conn_id: prof.id.clone(),
            conn_name: prof.name.clone(),
            engine: eng_str,
            auth_mode: auth_str,
            aws_profile: prof.aws_profile.clone(),
            message: err.to_string(),
        });
    };
    let mut workspace_label: Option<String> = None;
    let (schemas, shared_exprs, auto_report_root) = if let Some(tp) = tmdl_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let tp_owned = tp.to_string();
        let (sch, exprs) = tokio::task::spawn_blocking(move || {
            let p = Path::new(&tp_owned);
            let (s, _) = DaxEngine::load_tmdl_folder(p)?;
            let e = streamline_dax::tmdl::load_tmdl_expressions(p);
            Ok::<_, String>((s, e))
        })
        .await
        .map_err(|e| format!("TMDL load task failed: {}", e))??;
        (vec![sch], exprs, Some(tp.to_string()))
    } else if !pbi_sources.is_empty() {
        let multi_ws = pbi_sources.len() > 1;
        if multi_ws {
            workspace_label = Some(format!("{} Workspaces", pbi_sources.len()));
        }

        // Phase A: Expand each workspace into concrete (workspace_profile, model_name) pairs
        let mut target_models: Vec<(usize, ConnectionProfile, String)> = Vec::new();
        let mut seq_idx = 0usize;

        if multi_ws {
            // Pre-warm Entra tokens once per unique (group, tenant_id, username) sequentially
            // BEFORE fanning out workspace listing tasks so multi-workspace trace never pops
            // multiple browser SSO windows or Keychain dialogs. Any failed/cancelled identity is
            // tracked so remaining workspaces sharing that identity are skipped immediately.
            let mut warmed_identities = std::collections::HashSet::new();
            let mut failed_identities = std::collections::HashSet::new();
            for psrc in pbi_sources {
                let p = &psrc.profile;
                if p.auth_mode == AuthMode::EntraSso && !is_local_desktop(p) {
                    let id_key = crate::entra_sso::shared_identity_key(
                        &p.id,
                        &p.group,
                        &p.tenant_id,
                        &p.username,
                    );
                    if warmed_identities.insert(id_key.clone()) {
                        if let Err(e) = resolve_token(p).await {
                            failed_identities.insert(id_key);
                            record_auth_hint(p, &e, &mut auth_expired_hints, &mut seen_auth_expired);
                            extra_warnings.push(format!(
                                "Entra SSO sign-in failed for '{}': {}",
                                p.name, e
                            ));
                        }
                    }
                }
            }

            let list_sem = std::sync::Arc::new(tokio::sync::Semaphore::new(4));
            let mut list_set = tokio::task::JoinSet::new();
            for (ws_idx, psrc) in pbi_sources.iter().enumerate() {
                let prof = psrc.profile.clone();
                if prof.auth_mode == AuthMode::EntraSso && !is_local_desktop(&prof) {
                    let id_key = crate::entra_sso::shared_identity_key(
                        &prof.id,
                        &prof.group,
                        &prof.tenant_id,
                        &prof.username,
                    );
                    if failed_identities.contains(&id_key) {
                        extra_warnings.push(format!(
                            "Skipped workspace '{}' because Entra SSO sign-in was cancelled or failed.",
                            prof.name
                        ));
                        continue;
                    }
                }
                let db_req = psrc.database.trim().to_string();
                let sem_c = list_sem.clone();
                list_set.spawn(async move {
                    let _permit = sem_c.acquire_owned().await.ok();
                    let want_all = db_req.is_empty()
                        || db_req.eq_ignore_ascii_case("__all__")
                        || db_req == "*";
                    if want_all {
                        match list_databases(&prof).await {
                            Ok(all_dbs) => {
                                let non_sys: Vec<String> = all_dbs
                                    .iter()
                                    .filter(|d| !d.eq_ignore_ascii_case("Report Usage Metrics Model"))
                                    .cloned()
                                    .collect();
                                let picked = if non_sys.is_empty() { all_dbs } else { non_sys };
                                (ws_idx, prof, Ok(picked))
                            }
                            Err(e) => (ws_idx, prof, Err(e)),
                        }
                    } else {
                        (ws_idx, prof, Ok(vec![db_req]))
                    }
                });
            }
            let mut listed: Vec<(usize, ConnectionProfile, Result<Vec<String>, String>)> = Vec::new();
            while let Some(joined) = list_set.join_next().await {
                match joined {
                    Ok(item) => listed.push(item),
                    Err(e) => extra_warnings.push(format!("Workspace listing task failed: {}", e)),
                }
            }
            listed.sort_by_key(|(ws_idx, _, _)| *ws_idx);
            for (_ws_idx, prof, res) in listed {
                match res {
                    Ok(models) => {
                        for mdb in models {
                            target_models.push((seq_idx, prof.clone(), mdb));
                            seq_idx += 1;
                        }
                    }
                    Err(e) => {
                        record_auth_hint(&prof, &e, &mut auth_expired_hints, &mut seen_auth_expired);
                        extra_warnings.push(format!("Skipped workspace '{}': {}", prof.name, e));
                    }
                }
            }
        } else {
            let psrc = &pbi_sources[0];
            let prof = &psrc.profile;
            let db = psrc.database.trim();
            let eff_db = if db.is_empty() { prof.database.trim() } else { db };
            if eff_db.eq_ignore_ascii_case("__all__") || eff_db == "*" || (eff_db.is_empty() && options.include_upstream_code) {
                workspace_label = Some(prof.name.clone());
                let all_dbs = match list_databases(prof).await {
                    Ok(dbs) => dbs,
                    Err(err) if options.include_upstream_code => {
                        record_auth_hint(prof, &err, &mut auth_expired_hints, &mut seen_auth_expired);
                        extra_warnings.push(format!("Semantic model listing failed in '{}': {}", prof.name, err));
                        Vec::new()
                    }
                    Err(err) => return Err(err),
                };
                let filtered: Vec<String> = {
                    let non_sys: Vec<String> = all_dbs
                        .iter()
                        .filter(|d| !d.eq_ignore_ascii_case("Report Usage Metrics Model"))
                        .cloned()
                        .collect();
                    if non_sys.is_empty() {
                        all_dbs
                    } else {
                        non_sys
                    }
                };
                for mdb in filtered {
                    target_models.push((seq_idx, prof.clone(), mdb));
                    seq_idx += 1;
                }
            } else {
                target_models.push((0, prof.clone(), eff_db.to_string()));
            }
        }

        // Phase B: Load all target semantic model schemas concurrently
        if target_models.len() == 1 && !multi_ws {
            let (_, prof, mdb) = &target_models[0];
            let models = match load_schema(prof, mdb).await {
                Ok(sch) => vec![sch],
                Err(err) if options.include_upstream_code => {
                    record_auth_hint(prof, &err, &mut auth_expired_hints, &mut seen_auth_expired);
                    extra_warnings.push(format!("Skipped '{}' in '{}': {}", mdb, prof.name, err));
                    Vec::new()
                }
                Err(err) => return Err(err),
            };
            (models, std::collections::HashMap::new(), None)
        } else {
            let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(if multi_ws { 6 } else { 4 }));
            let mut join_set = tokio::task::JoinSet::new();
            for (idx, p_clone, mdb) in target_models {
                let sem_clone = sem.clone();
                join_set.spawn(async move {
                    let _permit = sem_clone.acquire_owned().await.ok();
                    let res = load_schema(&p_clone, &mdb).await;
                    (idx, p_clone, mdb, res)
                });
            }
            let mut loaded: Vec<(usize, streamline_dax::models::ModelSchema)> = Vec::new();
            while let Some(joined) = join_set.join_next().await {
                match joined {
                    Ok((idx, prof, _mdb, Ok(mut sch))) => {
                        if multi_ws {
                            sch.database_name = format!("{} / {}", prof.name, sch.database_name);
                        }
                        loaded.push((idx, sch));
                    }
                    Ok((_idx, prof, mdb, Err(err))) => {
                        record_auth_hint(&prof, &err, &mut auth_expired_hints, &mut seen_auth_expired);
                        extra_warnings.push(format!(
                            "Skipped '{}' in '{}': {}",
                            mdb, prof.name, err
                        ));
                    }
                    Err(err) => {
                        extra_warnings.push(format!("Workspace model load task failed: {}", err));
                    }
                }
            }
            loaded.sort_by_key(|(idx, _)| *idx);
            let sch_list: Vec<_> = loaded.into_iter().map(|(_, s)| s).collect();
            if sch_list.is_empty() && sql_sources.is_empty() && !options.include_upstream_code {
                return Err(if multi_ws {
                    format!(
                        "Could not load any semantic models across {} selected Power BI workspaces.",
                        pbi_sources.len()
                    )
                } else {
                    format!(
                        "Could not load any semantic models from workspace '{}'.",
                        pbi_sources[0].profile.name
                    )
                });
            }
            (sch_list, std::collections::HashMap::new(), None)
        }
    } else if !sql_sources.is_empty()
        || options
            .repo_path
            .as_deref()
            .map(str::trim)
            .map(|s| !s.is_empty())
            .unwrap_or(false)
    {
        (Vec::new(), std::collections::HashMap::new(), None)
    } else {
        return Err(
            "Provide a Power BI Semantic Model, a local PBIP / .SemanticModel TMDL path, a local repo folder, or at least one SQL workspace."
                .to_string(),
        );
    };

    // 2. Discover & parse PBIP / .pbix local Power BI Reports + opt-in Live Power BI / Fabric Service Reports
    let mut all_reports: Vec<streamline_dax::e2e_lineage::ParsedPbipReport> = Vec::new();
    let report_source = report_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(auto_report_root.as_deref())
        .map(String::from);
    if let Some(rp) = report_source {
        let local_rep = tokio::task::spawn_blocking(move || {
            streamline_dax::e2e_lineage::discover_and_parse_pbip_report(Path::new(&rp))
        })
        .await
        .map_err(|e| format!("PBIP/.pbix report parse task failed: {}", e))??;
        if let Some(rep) = local_rep {
            all_reports.push(rep);
        }
    }

    // 2b. Opt-in Live Power BI / Fabric Service Report discovery (targeted strictly by traced models' datasetIds)
    if options.include_live_reports && !pbi_sources.is_empty() {
        let traced_model_names: std::collections::HashSet<String> = schemas
            .iter()
            .map(|s| {
                s.database_name
                    .rsplit_once(" / ")
                    .map(|(_, m)| m)
                    .unwrap_or(&s.database_name)
                    .trim()
                    .to_ascii_lowercase()
            })
            .filter(|s| !s.is_empty())
            .collect();
        let (live_reps, live_warns) =
            discover_live_service_reports(pbi_sources, &traced_model_names).await;
        all_reports.extend(live_reps);
        extra_warnings.extend(live_warns);
    }

    // 3. Optionally auto-attach matching saved SQL connections referenced by Semantic Model partitions (v1.1.0),
    //    then expand the selected upstream Tier 1 / Tier 2 SQL Workspaces / Lakehouses / Databases.
    let mut effective_sql_sources: Vec<crate::models::SqlLineageSource> = sql_sources.to_vec();
    let mut auto_attached_sql_sources: Vec<String> = Vec::new();
    if options.auto_attach_sql && !schemas.is_empty() {
        let pbi_groups: std::collections::HashSet<String> = pbi_sources
            .iter()
            .map(|p| p.profile.group.trim().to_ascii_lowercase())
            .filter(|g| !g.is_empty())
            .collect();
        let (matched_srcs, matched_labels, attach_warnings) = resolve_matching_sql_sources_for_schemas(
            &schemas,
            &shared_exprs,
            &effective_sql_sources,
            &pbi_groups,
        );
        effective_sql_sources.extend(matched_srcs);
        auto_attached_sql_sources.extend(matched_labels);
        extra_warnings.extend(attach_warnings);
    }

    let mut sql_nodes: Vec<streamline_dax::models::ExternalSqlNode> = Vec::new();
    let mut sql_origins = std::collections::HashMap::new();
    let mut sql_edges: Vec<streamline_dax::models::ExternalSqlEdge> = Vec::new();
    let mut sql_engines_seen: Vec<String> = Vec::new();
    let mut sql_dbs_seen: Vec<String> = Vec::new();

    let sources = &effective_sql_sources;
    let multi_source = sources.len() > 1;
    // Zero is the complete SQL catalog. Positive values are an explicit
    // per-source budget, independent of how many other sources are attached.
    let cap_per_source = sql_max_objects;
    let effective_db_labels: Vec<String> = sources
        .iter()
        .map(|src| {
            let sdb = if !src.database.trim().is_empty() {
                src.database.trim()
            } else {
                src.profile.database.trim()
            };
            if !sdb.is_empty() {
                sdb.to_string()
            } else {
                src.profile.name.trim().to_string()
            }
        })
        .collect();

    // Check whether `focus_node` matches a Power BI visual, page, measure, or model table —
    // AND identify the exact Semantic Model(s) that own that focus so across 10+ workspaces (25+ models)
    // we surgically expand ONLY the SQL views & base tables feeding the focused model(s) instead of
    // blowing the SQL object cap on 20 unrelated models!
    let mut focus_model_names: std::collections::HashSet<String> = std::collections::HashSet::new();
    let focus_is_pbi_or_report = focus_node
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|raw| {
            let low = raw.to_ascii_lowercase();
            let bare_m = low.trim_start_matches('[').trim_end_matches(']');
            let mut matched = low.starts_with("visual:")
                || low.starts_with("page:")
                || low.starts_with("measure:")
                || low.starts_with("pbi_table:");
            if let Some(rest) = raw
                .strip_prefix("measure:")
                .or_else(|| raw.strip_prefix("pbi_table:"))
            {
                if let Some((mname, _)) = rest.split_once(':') {
                    focus_model_names.insert(mname.trim().to_ascii_lowercase());
                }
            }
            for (index, r) in all_reports.iter().enumerate() {
                if r.matches_focus(raw, index, all_reports.len()) {
                    matched = true;
                    if let Some(mn) = r.model_name.as_deref() {
                        let mlow = mn.trim().to_ascii_lowercase();
                        focus_model_names.insert(mlow.clone());
                        if let Some((_, bare)) = mlow.rsplit_once(" / ") {
                            focus_model_names.insert(bare.trim().to_string());
                        }
                    }
                }
            }
            for s in &schemas {
                let hit = s.measures.iter().any(|m| m.name.eq_ignore_ascii_case(bare_m))
                    || s.tables.iter().any(|t| t.name.eq_ignore_ascii_case(raw));
                if hit {
                    matched = true;
                    let mlow = s.database_name.trim().to_ascii_lowercase();
                    if !mlow.is_empty() {
                        focus_model_names.insert(mlow.clone());
                        if let Some((_, bare)) = mlow.rsplit_once(" / ") {
                            focus_model_names.insert(bare.trim().to_string());
                        }
                    }
                }
            }
            matched
        })
        .unwrap_or(false);

    // Pre-extract SQL table/view names referenced by the Semantic Model partitions (scoped to the
    // focused model(s) when focusing on a Report Visual/Page/Measure/Table so we NEVER hit the SQL cap!).
    let mut pbi_partition_targets: std::collections::HashSet<String> = std::collections::HashSet::new();
    for schema in &schemas {
        if focus_is_pbi_or_report && !focus_model_names.is_empty() {
            let full_low = schema.database_name.trim().to_ascii_lowercase();
            let bare_low = full_low
                .rsplit_once(" / ")
                .map(|(_, b)| b.trim().to_string())
                .unwrap_or_else(|| full_low.clone());
            if !focus_model_names.contains(&full_low) && !focus_model_names.contains(&bare_low) {
                continue;
            }
        }
        for p in &schema.partitions {
            for r in streamline_dax::e2e_lineage::extract_partition_sources(
                &p.query_definition,
                &p.mode,
                &shared_exprs,
            ) {
                let tlow = r.table.trim().to_ascii_lowercase();
                if !tlow.is_empty() {
                    if !r.schema.trim().is_empty() {
                        pbi_partition_targets
                            .insert(format!("{}.{}", r.schema.trim().to_ascii_lowercase(), tlow));
                    }
                    pbi_partition_targets.insert(tlow);
                }
            }
        }
    }

    let sql_focus_for_source: Option<String> = if focus_is_pbi_or_report {
        None
    } else {
        focus_node
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|raw| {
                let low = raw.to_ascii_lowercase();
                if low.starts_with("measure:")
                    || low.starts_with("pbi_table:")
                    || low.starts_with("visual:")
                    || low.starts_with("page:")
                    || low.starts_with("pbi_model:")
                    || low.starts_with("dataflow:")
                    || low.starts_with("excel_")
                    || low.starts_with("ext:")
                    || low.starts_with("src:")
                    || low.starts_with("code:")
                {
                    return None;
                }
                let stripped = if low.starts_with("sql:") { &raw[4..] } else { raw };
                let obj = if let Some(pos) = stripped.rfind(':') {
                    &stripped[pos + 1..]
                } else {
                    stripped
                };
                let trimmed = obj.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                }
            })
    };

    // Expand SQL sources from downstream -> upstream (e.g. Silver first, then Bronze) when focused
    // OR when Power BI partition targets exist so upstream Lakehouses (Bronze) match discovered Silver tables!
    let mut per_source_nodes: Vec<Vec<streamline_dax::models::ExternalSqlNode>> =
        vec![Vec::new(); sources.len()];
    let mut per_source_edges: Vec<Vec<streamline_dax::models::ExternalSqlEdge>> =
        vec![Vec::new(); sources.len()];
    let mut downstream_target_stems: std::collections::HashSet<String> =
        std::collections::HashSet::new();

    let eval_indices: Vec<usize> =
        if multi_source && (sql_focus_for_source.is_some() || !pbi_partition_targets.is_empty()) {
            (0..sources.len()).rev().collect()
        } else {
            (0..sources.len()).collect()
        };

    let mut failed_sql_identities: std::collections::HashSet<String> =
        std::collections::HashSet::new();

    for src_idx in eval_indices {
        let src = &sources[src_idx];
        let sprof = &src.profile;
        let eng_str = serde_json::to_value(&sprof.engine)
            .ok()
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_else(|| format!("{:?}", sprof.engine).to_ascii_lowercase());
        if eng_str == "power_bi" {
            extra_warnings.push(format!(
                "Skipped '{}': upstream SQL source cannot be a Power BI engine.",
                sprof.name
            ));
            continue;
        }
        let sql_id_key = if sprof.auth_mode == AuthMode::EntraSso {
            let res_tag = match sprof.engine {
                crate::models::EngineKind::Databricks => crate::entra_sso::TAG_DATABRICKS,
                _ => crate::entra_sso::TAG_SQL,
            };
            Some(format!(
                "{}:{}",
                res_tag,
                crate::entra_sso::shared_identity_key(
                    &sprof.id,
                    &sprof.group,
                    &sprof.tenant_id,
                    &sprof.username,
                )
            ))
        } else {
            None
        };
        if let Some(ref skey) = sql_id_key {
            if failed_sql_identities.contains(skey) {
                extra_warnings.push(format!(
                    "Skipped '{}' ({}) because Entra SSO sign-in was cancelled or failed.",
                    sprof.name,
                    effective_db_labels[src_idx]
                ));
                continue;
            }
        }
        let sdb = if !src.database.trim().is_empty() {
            src.database.trim()
        } else {
            sprof.database.trim()
        };
        if !sql_engines_seen.contains(&eng_str) {
            sql_engines_seen.push(eng_str.clone());
        }
        let db_label = effective_db_labels[src_idx].clone();

        // Prefix node IDs with effective db_label (and workspace index if duplicate DB labels exist across workspaces)
        let prefix = if multi_source {
            let dup_db = effective_db_labels
                .iter()
                .enumerate()
                .any(|(j, lbl)| j != src_idx && lbl.eq_ignore_ascii_case(&db_label));
            if dup_db {
                format!("{}#{}::", db_label, src_idx + 1)
            } else {
                format!("{}:", db_label)
            }
        } else {
            String::new()
        };

        // Expand SQL surgically:
        // 1) If we already discovered downstream Silver/Gold tables (`downstream_target_stems`), expand upstream Bronze against them;
        // 2) Else if focusing on a Report Visual / Page / DAX Measure / Model Table (or unfocused with PBI partitions),
        //    expand the exact SQL views & tables referenced by the Power BI partitions (plus their transitive upstream tables!)
        //    so `vw_*` views beyond the alphabetical cap ALWAYS trace all the way back to tables & notebooks!
        let target_set_for_src: Option<&std::collections::HashSet<String>> =
            if cap_per_source == 0 {
                None
            } else if !downstream_target_stems.is_empty() {
                Some(&downstream_target_stems)
            } else if sql_focus_for_source.is_none() && !pbi_partition_targets.is_empty() {
                Some(&pbi_partition_targets)
            } else {
                None
            };

        let er_res = if let Some(targets) = target_set_for_src {
            match crate::power_tools::build_er_lineage_for_targets(
                sprof,
                sdb,
                targets,
                cap_per_source,
            )
            .await
            {
                Ok(er) if !er.nodes.is_empty() => Ok(er),
                Ok(_) => {
                    crate::power_tools::build_er_lineage_scoped(
                        sprof,
                        sdb,
                        cap_per_source,
                        sql_focus_for_source.as_deref(),
                        None,
                    )
                    .await
                }
                Err(e) => Err(e),
            }
        } else {
            crate::power_tools::build_er_lineage_scoped(
                sprof,
                sdb,
                cap_per_source,
                sql_focus_for_source.as_deref(),
                None,
            )
            .await
        };

        match er_res {
            Ok(er) => {
                extra_warnings.extend(er.warnings.into_iter().map(|w| format!("{} · {}", sdb, w)));
                for n in er.nodes {
                    // Collect stems & any 3-part SQL refs so earlier Lakehouses (Bronze) can match them!
                    let nlow = n.name.to_ascii_lowercase();
                    let qid = format!("{}.{}", n.schema, n.name).to_ascii_lowercase();
                    let stem = streamline_dax::e2e_lineage::medallion_core_stem(&n.name);
                    let norm: String = n
                        .name
                        .chars()
                        .filter(|c| c.is_alphanumeric())
                        .flat_map(|c| c.to_lowercase())
                        .collect();
                    downstream_target_stems.insert(nlow);
                    downstream_target_stems.insert(qid);
                    if !norm.is_empty() {
                        downstream_target_stems.insert(norm);
                    }
                    if stem.len() >= 4 {
                        downstream_target_stems.insert(stem);
                    }
                    if !n.ddl.trim().is_empty() {
                        for (_rdb, rsch, rtbl) in
                            streamline_dax::e2e_lineage::extract_qualified_sql_table_refs(&n.ddl)
                        {
                            let tl = rtbl.to_ascii_lowercase();
                            if !rsch.is_empty() {
                                downstream_target_stems
                                    .insert(format!("{}.{}", rsch.to_ascii_lowercase(), tl));
                            }
                            downstream_target_stems.insert(tl);
                            let rst = streamline_dax::e2e_lineage::medallion_core_stem(&rtbl);
                            if rst.len() >= 4 {
                                downstream_target_stems.insert(rst);
                            }
                        }
                    }

                    let id = format!("{prefix}{}", n.id);
                    if !sprof.id.is_empty() {
                        sql_origins.insert(format!("sql:{id}"), streamline_dax::models::SqlNodeOrigin {
                            connection_id: sprof.id.clone(),
                            database: sdb.to_string(),
                            schema: n.schema.clone(),
                            name: n.name.clone(),
                        });
                    }
                    per_source_nodes[src_idx].push(streamline_dax::models::ExternalSqlNode {
                        id,
                        schema: n.schema,
                        name: n.name,
                        kind: n.kind,
                        engine: eng_str.clone(),
                        database: db_label.clone(),
                        columns: n
                            .columns
                            .into_iter()
                            .map(|c| {
                                if c.is_primary_key {
                                    format!("PK {} ({})", c.name, c.data_type)
                                } else {
                                    format!("{} ({})", c.name, c.data_type)
                                }
                            })
                            .collect(),
                        ddl: n.ddl,
                    });
                }
                for e in er.edges {
                    per_source_edges[src_idx].push(streamline_dax::models::ExternalSqlEdge {
                        from_id: format!("{}{}", prefix, e.from_id),
                        to_id: format!("{}{}", prefix, e.to_id),
                        kind: e.kind,
                        label: e.label,
                    });
                }
            }
            Err(err) => {
                if let Some(ref skey) = sql_id_key {
                    let low = err.to_ascii_lowercase();
                    if low.contains("entra id") || low.contains("sign-in") {
                        failed_sql_identities.insert(skey.clone());
                    }
                }
                record_auth_hint(sprof, &err, &mut auth_expired_hints, &mut seen_auth_expired);
                extra_warnings.push(format!(
                    "SQL lineage expansion on '{}' ({}) failed: {}",
                    sprof.name, db_label, err
                ));
            }
        }
    }

    // Emit nodes & DB labels strictly in the user's upstream -> downstream SQL CHAIN order (e.g. Bronze -> Silver -> Gold)
    for (idx, lbl) in effective_db_labels.iter().enumerate() {
        if !sql_dbs_seen.contains(lbl) {
            sql_dbs_seen.push(lbl.clone());
        }
        sql_nodes.append(&mut per_source_nodes[idx]);
        sql_edges.append(&mut per_source_edges[idx]);
    }

    let sql_engine_out = if sql_engines_seen.is_empty() {
        None
    } else {
        Some(sql_engines_seen.join(", "))
    };
    let sql_db_out = if sql_dbs_seen.is_empty() {
        None
    } else {
        Some(sql_dbs_seen.join(" → "))
    };

    let mut upstream_nodes: Vec<streamline_dax::models::ExternalUpstreamNode> = Vec::new();
    let mut upstream_edges: Vec<streamline_dax::models::ExternalUpstreamEdge> = Vec::new();
    let mut external_column_edges: Vec<streamline_dax::models::ExternalColumnLineageEdge> = Vec::new();
    let mut runtime_lineage_sources: Vec<String> = Vec::new();
    let mut push_runtime_src = |label: String| {
        if !label.trim().is_empty() && !runtime_lineage_sources.contains(&label) {
            runtime_lineage_sources.push(label);
        }
    };

    // 4a. Universal Local Repo Folder attach (.ipynb, .py PySpark/DLT, .sql dbt/scripts,
    //     pipeline-content.json, dbt target/manifest.json, OpenLineage JSON/NDJSON)
    if let Some(rp) = options.repo_path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let rp_owned = rp.to_string();
        match tokio::task::spawn_blocking(move || {
            streamline_dax::upstream_parser::scan_local_repo_upstream_with_runtime(Path::new(&rp_owned))
        })
        .await
        {
            Ok(Ok((ns, es, cs, rsrcs))) => {
                upstream_nodes.extend(ns);
                upstream_edges.extend(es);
                external_column_edges.extend(cs);
                for rs in rsrcs {
                    if let Some(warning) = rs.strip_prefix("Warning: ") {
                        extra_warnings.push(warning.to_owned());
                    } else {
                        push_runtime_src(rs);
                    }
                }
            }
            Ok(Err(e)) => extra_warnings.push(format!("Local repo scan failed: {}", e)),
            Err(e) => extra_warnings.push(format!("Local repo scan task failed: {}", e)),
        }
    }

    // 4b. Opt-in Live Upstream Collectors across ALL 13 Engines (Tier 1 & Tier 2)
    if options.include_upstream_code {
        // When a focus target is specified (e.g. `sales.vw_order_margin`), prioritize notebooks matching
        // ONLY the focused SQL object + its directly connected upstream/downstream SQL tables instead of
        // diluting priority across all 300+ tables in a large Lakehouse.
        let focused_sql_ids: std::collections::HashSet<String> = if let Some(fq) =
            focus_node.map(str::trim).filter(|s| !s.is_empty())
        {
            let fq_low = fq.to_ascii_lowercase();
            let mut seeds: Vec<String> = sql_nodes
                .iter()
                .filter(|sn| {
                    let full = format!("{}.{}", sn.schema, sn.name).to_ascii_lowercase();
                    let name = sn.name.to_ascii_lowercase();
                    let id_low = sn.id.to_ascii_lowercase();
                    full == fq_low || name == fq_low || id_low.ends_with(&fq_low) || full.contains(&fq_low)
                })
                .map(|sn| sn.id.clone())
                .collect();
            let mut visited: std::collections::HashSet<String> = seeds.iter().cloned().collect();
            let mut queue: std::collections::VecDeque<String> = seeds.drain(..).collect();
            while let Some(cur) = queue.pop_front() {
                for e in &sql_edges {
                    if e.to_id == cur && visited.insert(e.from_id.clone()) {
                        queue.push_back(e.from_id.clone());
                    }
                    if e.from_id == cur && visited.insert(e.to_id.clone()) {
                        queue.push_back(e.to_id.clone());
                    }
                }
            }
            visited
        } else {
            std::collections::HashSet::new()
        };

        let mut table_hints: Vec<String> = Vec::new();
        let mut seen_hints: std::collections::HashSet<String> = std::collections::HashSet::new();
        let hint_nodes: Vec<&streamline_dax::models::ExternalSqlNode> = if !focused_sql_ids.is_empty() {
            sql_nodes
                .iter()
                .filter(|sn| focused_sql_ids.contains(&sn.id))
                .collect()
        } else {
            sql_nodes.iter().collect()
        };
        for sn in &hint_nodes {
            for raw_tok in [sn.name.as_str(), sn.schema.as_str()] {
                let low = raw_tok.trim().to_ascii_lowercase();
                if low.len() >= 3
                    && !matches!(low.as_str(), "dbo" | "public" | "main" | "sys")
                    && seen_hints.insert(low.clone())
                {
                    table_hints.push(low.clone());
                }
                for part in raw_tok.split(|c: char| !c.is_ascii_alphanumeric()) {
                    let pl = part.to_ascii_lowercase();
                    if pl.len() >= 4
                        && !matches!(
                            pl.as_str(),
                            "fact" | "dim" | "view" | "table" | "daily" | "day" | "prod" | "silver" | "bronze" | "gold"
                        )
                        && seen_hints.insert(pl.clone())
                    {
                        table_hints.push(pl);
                    }
                }
            }
        }
        // Deduplicate on the resolved workspace ID and account. Multiple databases
        // can share a host, and Power BI and Fabric SQL can expose the same items.
        let mut seen_fabric_rest = std::collections::HashSet::new();
        for (src_idx, src) in sources.iter().enumerate().rev() {
            let db_lbl = &effective_db_labels[src_idx];
            let mut lakehouse = None;
            if src.profile.engine == crate::models::EngineKind::Fabric {
                let (fabric, target) = crate::fabric::collect(&src.profile, db_lbl, &mut seen_fabric_rest).await;
                lakehouse = target;
                upstream_nodes.extend(fabric.nodes);
                upstream_edges.extend(fabric.edges);
                external_column_edges.extend(fabric.columns);
                for w in &fabric.warnings {
                    record_auth_hint(&src.profile, w, &mut auth_expired_hints, &mut seen_auth_expired);
                }
                extra_warnings.extend(fabric.warnings);
            }
            let (ns, es, ws) = crate::upstream_lineage::collect_upstream_for_profile_opts(
                &src.profile,
                db_lbl,
                &table_hints,
                true, // Workspace-scoped items were collected above.
            )
            .await;
            upstream_nodes.extend(ns);
            upstream_edges.extend(es);
            for w in &ws {
                record_auth_hint(&src.profile, w, &mut auth_expired_hints, &mut seen_auth_expired);
            }
            extra_warnings.extend(ws);

            // v1.1.0 Runtime Catalog & Query-History Lineage Merger (Databricks Unity Catalog,
            // Snowflake ACCOUNT_USAGE.ACCESS_HISTORY, BigQuery Dataplex, Fabric & AWS S3 OpenLineage)
            // M05: Pass exact SQL table names for THIS source database (not split word fragments or schemas)
            let mut exact_table_names: Vec<String> = Vec::new();
            let mut seen_exact_tbls: std::collections::HashSet<String> = std::collections::HashSet::new();
            for sn in &hint_nodes {
                let db_ok = sn.database.trim().is_empty()
                    || db_lbl.trim().is_empty()
                    || sn.database.eq_ignore_ascii_case(db_lbl);
                let nm = sn.name.trim();
                if db_ok && !nm.is_empty() && seen_exact_tbls.insert(nm.to_ascii_lowercase()) {
                    exact_table_names.push(nm.to_string());
                }
            }
            let rt = crate::upstream_lineage::collect_runtime_for_target(
                &src.profile,
                db_lbl,
                &exact_table_names,
                lakehouse,
            )
            .await;
            upstream_nodes.extend(rt.nodes);
            upstream_edges.extend(rt.edges);
            external_column_edges.extend(rt.column_edges);
            for w in &rt.warnings {
                record_auth_hint(&src.profile, w, &mut auth_expired_hints, &mut seen_auth_expired);
            }
            extra_warnings.extend(rt.warnings);
            for rs in rt.runtime_sources {
                push_runtime_src(rs);
            }
        }
        for psrc in pbi_sources {
            let (fabric, _) = crate::fabric::collect(&psrc.profile, &psrc.database, &mut seen_fabric_rest).await;
            upstream_nodes.extend(fabric.nodes);
            upstream_edges.extend(fabric.edges);
            external_column_edges.extend(fabric.columns);
            for w in &fabric.warnings {
                record_auth_hint(&psrc.profile, w, &mut auth_expired_hints, &mut seen_auth_expired);
            }
            extra_warnings.extend(fabric.warnings);
        }
    }

    let mut graph = streamline_dax::e2e_lineage::build_e2e_lineage_v2(
        &schemas,
        workspace_label.as_deref(),
        &shared_exprs,
        &all_reports,
        &sql_nodes,
        &sql_edges,
        &upstream_nodes,
        &upstream_edges,
        &external_column_edges,
        sql_engine_out,
        sql_db_out,
        focus_node,
    );
    for node in &mut graph.nodes {
        if matches!(node.stage.as_str(), "sql_table" | "sql_view") {
            node.sql_origin = sql_origins.remove(&node.id);
        }
    }
    graph.auto_attached_sql_sources = auto_attached_sql_sources;
    graph.runtime_lineage_sources = runtime_lineage_sources;
    graph.auth_expired_connections = auth_expired_hints;
    graph.warnings.extend(extra_warnings);
    Ok(graph)
}

/// Match DirectLake / Power Query M server & database references from Semantic Model partitions
/// against saved SQL / Lakehouse / Warehouse connections (metadata only) so
/// One-Click "Trace From Model" automatically attaches all upstream SQL sources!
fn parse_host_and_port(raw: &str) -> (String, Option<u16>) {
    let stripped = raw
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or("")
        .trim();
    if stripped.is_empty() {
        return (String::new(), None);
    }
    // Support SQL Server `host,1433` or standard `host:port`
    if let Some((h, p_str)) = stripped.rsplit_once(',') {
        if let Ok(p) = p_str.trim().parse::<u16>() {
            return (h.trim().to_ascii_lowercase(), Some(p));
        }
    }
    if let Some((h, p_str)) = stripped.rsplit_once(':') {
        if !h.contains(':') {
            if let Ok(p) = p_str.trim().parse::<u16>() {
                return (h.trim().to_ascii_lowercase(), Some(p));
            }
        }
    }
    (stripped.to_ascii_lowercase(), None)
}

fn resolve_matching_sql_sources_for_schemas(
    schemas: &[streamline_dax::models::ModelSchema],
    shared_exprs: &HashMap<String, String>,
    existing_sql_sources: &[crate::models::SqlLineageSource],
    pbi_groups: &std::collections::HashSet<String>,
) -> (Vec<crate::models::SqlLineageSource>, Vec<String>, Vec<String>) {
    let saved = match crate::store::try_load_connection_metadata() {
        Ok(saved) => saved,
        Err(e) => return (Vec::new(), Vec::new(), vec![format!("SQL auto-attach unavailable: {e}")]),
    };
    let (matches, labels, mut warnings) = resolve_matching_sql_sources_from_profiles(
        schemas, shared_exprs, existing_sql_sources, pbi_groups, &saved,
    );
    let mut resolved = Vec::new();
    let mut attached = Vec::new();
    for (mut source, label) in matches.into_iter().zip(labels) {
        match crate::store::try_load_connection_by_id(&source.profile.id) {
            Ok(profile) if profile.engine == source.profile.engine
                && profile.host == source.profile.host && profile.port == source.profile.port => {
                source.profile = profile;
                resolved.push(source);
                attached.push(label);
            }
            Ok(_) => warnings.push(format!("Skipped {label} because the saved SQL endpoint changed.")),
            Err(err) => warnings.push(format!("Could not attach {label}: {err}")),
        }
    }
    (resolved, attached, warnings)
}

fn resolve_matching_sql_sources_from_profiles(
    schemas: &[streamline_dax::models::ModelSchema],
    shared_exprs: &HashMap<String, String>,
    existing_sql_sources: &[crate::models::SqlLineageSource],
    pbi_groups: &std::collections::HashSet<String>,
    saved: &[ConnectionProfile],
) -> (Vec<crate::models::SqlLineageSource>, Vec<String>, Vec<String>) {
    if saved.is_empty() {
        return (Vec::new(), Vec::new(), Vec::new());
    }

    let mut already_keys: std::collections::HashSet<(String, String)> = existing_sql_sources
        .iter()
        .map(|s| {
            let db = if !s.database.trim().is_empty() {
                s.database.trim()
            } else {
                s.profile.database.trim()
            };
            (s.profile.id.to_ascii_lowercase(), db.to_ascii_lowercase())
        })
        .collect();

    let mut refs: Vec<streamline_dax::e2e_lineage::PartitionSourceRef> = Vec::new();
    for s in schemas {
        for p in &s.partitions {
            refs.extend(streamline_dax::e2e_lineage::extract_partition_sources(
                &p.query_definition,
                &p.mode,
                shared_exprs,
            ));
        }
    }

    let engine_matches = |ref_eng: &str, prof_eng: &crate::models::EngineKind| -> bool {
        match ref_eng {
            "fabric" => matches!(prof_eng, crate::models::EngineKind::Fabric | crate::models::EngineKind::SqlServer),
            "sql_server" | "sql" => matches!(prof_eng, crate::models::EngineKind::SqlServer | crate::models::EngineKind::Fabric),
            "databricks" => matches!(prof_eng, crate::models::EngineKind::Databricks),
            "snowflake" => matches!(prof_eng, crate::models::EngineKind::Snowflake),
            "athena" => matches!(prof_eng, crate::models::EngineKind::Athena),
            "postgres" => matches!(prof_eng, crate::models::EngineKind::Postgres),
            "bigquery" => matches!(prof_eng, crate::models::EngineKind::Bigquery),
            "mysql" => matches!(prof_eng, crate::models::EngineKind::Mysql),
            "clickhouse" => matches!(prof_eng, crate::models::EngineKind::Clickhouse),
            "trino" => matches!(prof_eng, crate::models::EngineKind::Trino),
            "duckdb" => matches!(prof_eng, crate::models::EngineKind::Duckdb),
            "sqlite" => matches!(prof_eng, crate::models::EngineKind::Sqlite),
            _ => false,
        }
    };

    let mut matched_out: Vec<crate::models::SqlLineageSource> = Vec::new();
    let mut labels_out: Vec<String> = Vec::new();
    let mut warnings_out: Vec<String> = Vec::new();
    let mut seen_ambiguous: std::collections::HashSet<String> = std::collections::HashSet::new();

    for r in &refs {
        if matches!(
            r.engine.as_str(),
            "power_bi_model" | "dataflow" | "excel" | "csv" | "parquet" | "json" | "xml" | "file"
                | "folder" | "adls" | "sharepoint" | "odata" | "web_api" | "dataverse"
                | "salesforce" | "enter_data"
        ) {
            continue;
        }
        // An Athena DSN is local to the Power BI gateway. It cannot identify
        // an AWS account. Match a unique Glue database in the model's folder.
        let (r_host, r_port) = if r.engine == "athena" {
            (String::new(), None)
        } else {
            parse_host_and_port(&r.host)
        };
        let r_db = r.database.trim().to_string();
        let r_db_low = r_db.to_ascii_lowercase();

        // Score every saved non-PowerBI connection; detect ambiguous ties instead of guessing (H04)
        let mut best_score = i32::MIN;
        let mut best_candidates: Vec<(&ConnectionProfile, String)> = Vec::new();
        for c in saved {
            if c.engine == crate::models::EngineKind::PowerBi {
                continue;
            }
            if !engine_matches(&r.engine, &c.engine) {
                continue;
            }
            let (c_host, c_host_port) = parse_host_and_port(&c.host);
            let c_port = c_host_port.or_else(|| if c.port > 0 { Some(c.port) } else { None });
            if let (Some(rp), Some(cp)) = (r_port, c_port) {
                if rp != cp {
                    continue;
                }
            }
            let (c_acct, _) = parse_host_and_port(&c.account);
            let c_proj = c.project_id.trim().to_ascii_lowercase();
            let c_db_low = c.database.trim().to_ascii_lowercase();
            let c_grp_low = c.group.trim().to_ascii_lowercase();
            let same_folder = !c_grp_low.is_empty() && pbi_groups.contains(&c_grp_low);

            let host_matches_boundary = |a: &str, b: &str| -> bool {
                !a.is_empty()
                    && !b.is_empty()
                    && (a == b
                        || a.starts_with(&format!("{}.", b))
                        || b.starts_with(&format!("{}.", a)))
            };

            let c_primary_host = if !c_host.is_empty() {
                c_host.as_str()
            } else if !c_acct.is_empty() {
                c_acct.as_str()
            } else {
                c_proj.as_str()
            };

            let host_matched = !r_host.is_empty()
                && (host_matches_boundary(&c_host, &r_host)
                    || host_matches_boundary(&c_acct, &r_host)
                    || (!c_proj.is_empty() && c_proj == r_host));

            // Hard reject cross-client / different-server collisions when both sides specify a host/account/project
            if !r_host.is_empty() && !c_primary_host.is_empty() && !host_matched {
                continue;
            }

            let mut score = 0i32;
            if host_matched {
                score += 100;
            }
            if r_port.is_some() && r_port == c_port {
                score += 20;
            }
            if !r_db_low.is_empty() && !c_db_low.is_empty() && c_db_low == r_db_low {
                score += 60;
            }
            if same_folder {
                score += 40;
            }
            // When the M partition reference has no host (e.g. Athena catalog or DirectLake lakehouse name),
            // require same folder when the PBI workspace belongs to a folder, preventing cross-client leakage.
            if r_host.is_empty() && !pbi_groups.is_empty() && !same_folder {
                continue;
            }
            if score >= 100 || (r_host.is_empty() && pbi_groups.is_empty() && score >= 60) {
                let target_db = if !r_db.is_empty() {
                    r_db.clone()
                } else {
                    c.database.clone()
                };
                if score > best_score {
                    best_score = score;
                    best_candidates.clear();
                    best_candidates.push((c, target_db));
                } else if score == best_score {
                    best_candidates.push((c, target_db));
                }
            }
        }

        if best_candidates.len() > 1 {
            let names: Vec<String> = best_candidates.iter().map(|(p, _)| p.name.clone()).collect();
            let amb_key = format!("{}|{}|{}", r_host, r_db_low, names.join(","));
            if seen_ambiguous.insert(amb_key) {
                warnings_out.push(format!(
                    "Auto-Attach SQL skipped ambiguous source '{}{}' — matched multiple saved connections equally ({}). Attach the desired SQL connection explicitly.",
                    if r_host.is_empty() { r.engine.as_str() } else { r_host.as_str() },
                    if r_db.is_empty() { String::new() } else { format!("/{}", r_db) },
                    names.join(", ")
                ));
            }
            continue;
        }

        if let Some((prof, target_db)) = best_candidates.into_iter().next() {
            let key = (prof.id.to_ascii_lowercase(), target_db.to_ascii_lowercase());
            if already_keys.insert(key) {
                let lbl = if target_db.trim().is_empty() {
                    prof.name.clone()
                } else {
                    format!("{} ({})", prof.name, target_db)
                };
                labels_out.push(lbl);
                matched_out.push(crate::models::SqlLineageSource {
                    profile: prof.clone(),
                    database: target_db,
                });
            }
        }
    }

    (matched_out, labels_out, warnings_out)
}

/// Targeted live Power BI / Fabric Service report discovery for traced semantic models.
/// 1. Lists reports per traced workspace (`GET /groups/{id}/reports`) and filters strictly to
///    `datasetId` matching traced semantic models.
/// 2. Checks in-memory `LIVE_REPORT_CACHE` (10-min TTL).
/// 3. Fetches PBIR definition via Fabric `getDefinition` (when Fabric token succeeds) OR falls
///    back cleanly to Power BI REST `Export` (`.pbix` parsed strictly in memory!).
async fn discover_live_service_reports(
    pbi_sources: &[crate::models::SqlLineageSource],
    traced_model_names: &std::collections::HashSet<String>,
) -> (Vec<streamline_dax::e2e_lineage::ParsedPbipReport>, Vec<String>) {
    let mut reports_out = Vec::new();
    let mut warnings = Vec::new();
    let mut seen_report_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut fabric_token_by_id: HashMap<String, Option<String>> = HashMap::new();

    for psrc in pbi_sources {
        let prof = &psrc.profile;
        if is_local_desktop(prof) || prof.host.trim().to_ascii_lowercase().starts_with("asazure://") {
            continue;
        }
        let Ok(Some(pbi_tok)) = resolve_token(prof).await else {
            continue;
        };

        // Resolve workspace ID & list semantic models so we only fetch reports bound to traced datasetIds
        let ws_info = if !prof.warehouse.trim().is_empty() {
            Ok(streamline_dax::rest_fallback::WorkspaceInfo {
                id: prof.warehouse.trim().to_string(),
                name: prof.name.clone(),
                is_on_dedicated_capacity: true,
                tenant_id: None,
                user_principal_name: None,
            })
        } else {
            streamline_dax::rest_fallback::resolve_workspace(&pbi_tok, prof.host.trim()).await
        };
        let Ok(ws) = ws_info else {
            continue;
        };

        let models = match streamline_dax::rest_fallback::list_semantic_models(&pbi_tok, &ws.id, &ws.name).await {
            Ok(m) => m,
            Err(_) => continue,
        };
        let dataset_id_to_model: std::collections::HashMap<String, String> = models
            .iter()
            .filter(|m| {
                traced_model_names.is_empty()
                    || traced_model_names.contains(&m.name.trim().to_ascii_lowercase())
            })
            .map(|m| {
                let full_lbl = if ws.name.trim().is_empty() {
                    m.name.trim().to_string()
                } else {
                    format!("{} / {}", ws.name.trim(), m.name.trim())
                };
                (m.id.to_ascii_lowercase(), full_lbl)
            })
            .collect();
        if dataset_id_to_model.is_empty() {
            continue;
        }

        let ws_reports = match streamline_dax::rest_fallback::list_workspace_reports(&pbi_tok, &ws.id).await {
            Ok(r) => r,
            Err(e) => {
                warnings.push(format!("Live report list skipped for '{}': {}", ws.name, e));
                continue;
            }
        };

        // Resolve Fabric API token once per unique Entra identity (non-fatal if Fabric scope unavailable)
        let id_key = crate::entra_sso::shared_identity_key(
            &prof.id,
            &prof.group,
            &prof.tenant_id,
            &prof.username,
        );
        let fabric_tok = if let Some(cached) = fabric_token_by_id.get(&id_key) {
            cached.clone()
        } else {
            let resolved = resolve_fabric_token(prof).await.ok().flatten();
            fabric_token_by_id.insert(id_key.clone(), resolved.clone());
            resolved
        };

        for rep_info in ws_reports {
            let Some(bound_model_name) = dataset_id_to_model.get(&rep_info.dataset_id.to_ascii_lowercase()) else {
                continue;
            };
            if !seen_report_ids.insert(rep_info.id.clone()) {
                continue;
            }

            let report_start_gen = LIVE_REPORT_CACHE_GEN.load(std::sync::atomic::Ordering::SeqCst);
            let cache_key = (id_key.clone(), ws.id.clone(), rep_info.id.clone());
            if let Ok(guard) = LIVE_REPORT_CACHE.lock() {
                if let Some((cached_rep, fetched)) = guard.get(&cache_key) {
                    if fetched.elapsed() < Duration::from_secs(10 * 60) {
                        let mut cr = cached_rep.clone();
                        if cr.model_name.is_none() {
                            cr.model_name = Some(bound_model_name.clone());
                        }
                        reports_out.push(cr);
                        continue;
                    }
                }
            }

            // Strategy 1: Microsoft Fabric `getDefinition` (PBIR — fastest, zero full .pbix download!)
            let mut fetched_rep: Option<streamline_dax::e2e_lineage::ParsedPbipReport> = None;
            let mut fabric_err = String::new();
            if let Some(ref ftok) = fabric_tok {
                match streamline_dax::rest_fallback::fetch_fabric_report_definition(
                    ftok,
                    &ws.id,
                    &rep_info.id,
                    &rep_info.name,
                )
                .await
                {
                    Ok(parsed) if !parsed.pages.is_empty() || !parsed.visuals.is_empty() => {
                        fetched_rep = Some(parsed);
                    }
                    Ok(_) => {
                        fabric_err = "Fabric getDefinition returned no PBIR pages".to_string();
                    }
                    Err(e) => {
                        fabric_err = e;
                    }
                }
            }

            // Strategy 2: Power BI REST `Export` (.pbix parsed strictly in memory!)
            if fetched_rep.is_none() {
                match streamline_dax::rest_fallback::export_pbi_report_pbix_bytes(
                    &pbi_tok,
                    &ws.id,
                    &rep_info.id,
                )
                .await
                {
                    Ok(pbix_bytes) => {
                        let rname = rep_info.name.clone();
                        match tokio::task::spawn_blocking(move || {
                            streamline_dax::e2e_lineage::parse_pbix_bytes(&pbix_bytes, &rname)
                        })
                        .await
                        {
                            Ok(Ok(parsed)) => {
                                fetched_rep = Some(parsed);
                            }
                            Ok(Err(e)) => {
                                warnings.push(format!(
                                    "Live report '{}' .pbix layout parse failed: {}",
                                    rep_info.name, e
                                ));
                            }
                            Err(e) => {
                                warnings.push(format!("Live report parse task failed: {}", e));
                            }
                        }
                    }
                    Err(exp_err) => {
                        let reason = if !fabric_err.is_empty() {
                            format!("Fabric getDefinition ({}); Export fallback ({})", fabric_err, exp_err)
                        } else {
                            exp_err
                        };
                        warnings.push(format!(
                            "Could not download visual layout for live report '{}': {}",
                            rep_info.name, reason
                        ));
                    }
                }
            }

            if let Some(mut parsed) = fetched_rep {
                parsed.model_name = Some(bound_model_name.clone());
                if LIVE_REPORT_CACHE_GEN.load(std::sync::atomic::Ordering::SeqCst) == report_start_gen {
                    if let Ok(mut guard) = LIVE_REPORT_CACHE.lock() {
                        if LIVE_REPORT_CACHE_GEN.load(std::sync::atomic::Ordering::SeqCst) == report_start_gen {
                            guard.retain(|_, (_, ts)| ts.elapsed() < Duration::from_secs(10 * 60));
                            if guard.len() >= 64 {
                                guard.clear();
                            }
                            guard.insert(cache_key, (parsed.clone(), Instant::now()));
                        }
                    }
                }
                reports_out.push(parsed);
            }
        }
    }

    (reports_out, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_history_and_write_target_the_same_selected_model() {
        let mut profile = ConnectionProfile {
            engine: crate::models::EngineKind::PowerBi,
            warehouse: "workspace".to_string(),
            database: "Sales".to_string(),
            catalog: "sales-id".to_string(),
            ..Default::default()
        };
        assert_eq!(refresh_selection(&profile, None).unwrap(), ("Sales", Some("workspace"), Some("sales-id")));
        assert_eq!(refresh_selection(&profile, Some("Orders")).unwrap(), ("Orders", Some("workspace"), None));
        profile.id = "demo:model:workspace:sales-id".into();
        assert!(refresh_selection(&profile, Some("Orders")).is_err());
        assert_eq!(refresh_selection(&profile, Some("Sales")).unwrap().2, Some("sales-id"));
    }

    fn make_sql_profile(id: &str, name: &str, host: &str, port: u16, db: &str, group: &str) -> ConnectionProfile {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "name": name,
            "engine": "sql_server",
            "host": host,
            "port": port,
            "database": db,
            "group": group,
            "auth_mode": "entra_sso"
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn trace_uses_the_selected_chart_when_report_pages_reuse_a_title() {
        let dir = std::env::temp_dir().join(format!("visual-focus-{}", uuid::Uuid::new_v4()));
        let report = dir.join("Sales.Report");
        for (id, name) in [("p1", "Overview"), ("p2", "Breakdown")] {
            let page = report.join("definition/pages").join(id);
            let visual = page.join("visuals/pie");
            std::fs::create_dir_all(&visual).unwrap();
            std::fs::write(
                page.join("page.json"),
                serde_json::json!({"name": id, "displayName": name}).to_string(),
            )
            .unwrap();
            std::fs::write(visual.join("visual.json"), r#"{
                "name": "pie",
                "visual": {
                    "visualType": "pieChart",
                    "query": {"queryState": {"Data": {"projections": [
                        {"field": {"Measure": {"Expression": {"SourceRef": {"Entity": "Sales"}}, "Property": "Revenue"}}}
                    ]}}}
                }
            }"#).unwrap();
        }
        let path = dir.join("catalog.sqlite");
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch("CREATE TABLE Orders (k INT)")
            .unwrap();
        let sources = [crate::models::SqlLineageSource {
            profile: serde_json::from_value(serde_json::json!({
                "id": "fixture", "engine": "sqlite", "name": "Sales",
                "file_path": path, "auth_mode": "local_file"
            }))
            .unwrap(),
            database: "main".into(),
        }];
        let trace = async |focus: &str| {
            build_e2e_lineage_with_options(
                &[],
                None,
                report.to_str(),
                &sources,
                0,
                Some(focus),
                &Default::default(),
            )
            .await
            .unwrap()
        };
        let by_title = trace("Pie Chart · Revenue").await;
        let selected = by_title
            .report_pages
            .iter()
            .find(|p| p.page_name == "Breakdown")
            .unwrap();
        let exact = trace(&selected.visuals[0].node_id).await;
        let removed = trace("visual:missing:pie").await;
        std::fs::remove_dir_all(dir).unwrap();

        assert_eq!(by_title.focus_node.as_deref(), Some("visual:p1:pie"));
        assert!(by_title
            .warnings
            .iter()
            .any(|w| w.contains("2 visuals") && w.contains("Overview")));
        assert_eq!(exact.focus_node.as_deref(), Some("visual:p2:pie"));
        assert!(exact.nodes.iter().any(|n| n.id == "page:p2"));
        assert!(!exact
            .nodes
            .iter()
            .any(|n| n.id == "page:p1" || n.id == "visual:p1:pie"));
        assert!(!exact.warnings.iter().any(|w| w.contains("visuals match")));
        assert!(removed.focus_node.is_none());
        assert!(removed.warnings.iter().any(|w| w.contains("selected visual")));
        for graph in [&by_title, &exact, &removed] {
            assert!(
                !graph.warnings.iter().any(|w| {
                    w.contains("schema-qualified") || w.contains("visual:") || w.contains("node ID")
                }),
                "{:?}",
                graph.warnings
            );
        }
    }

    #[tokio::test]
    async fn sql_preview_stays_bound_to_its_catalog_even_with_identical_names() {
        let dir = std::env::temp_dir().join(format!("preview-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let mut sources = Vec::new();
        for id in ["fixture-east", "fixture-west"] {
            let path = dir.join(format!("{id}.sqlite"));
            rusqlite::Connection::open(&path).unwrap()
                .execute_batch("CREATE TABLE Orders (k INT); CREATE VIEW OrderList AS SELECT k FROM main.Orders;").unwrap();
            sources.push(crate::models::SqlLineageSource {
                profile: serde_json::from_value(serde_json::json!({
                    "id": id, "engine": "sqlite", "name": "Sales",
                    "file_path": path, "auth_mode": "local_file"
                })).unwrap(),
                database: "main".into(),
            });
        }
        let g = build_e2e_lineage_with_options(
            &[], None, None, &sources, 0, None, &Default::default()
        ).await.unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        for (i, src) in sources.iter().enumerate() {
            let prefix = format!("sql:main#{}::", i + 1);
            let node = g.nodes.iter().find(|n| n.id.starts_with(&prefix) && n.label == "main.Orders")
                .unwrap_or_else(|| panic!("Expected an Orders node in {prefix}. Got {:?}, warnings: {:?}",
                    g.nodes.iter().map(|n| (&n.id, &n.label)).collect::<Vec<_>>(), g.warnings));
            let origin = node.sql_origin.as_ref().unwrap();
            assert_eq!(origin.connection_id, src.profile.id);
            assert_eq!(origin.database, "main");
            assert_eq!(origin.schema, "main");
            assert_eq!(origin.name, "Orders");
            let view = format!("{prefix}main.OrderList");
            let readers: Vec<_> = g.edges.iter()
                .filter(|e| e.edge_type == "sql_lineage" && e.to_id == view)
                .map(|e| e.from_id.as_str()).collect();
            assert_eq!(readers, vec![node.id.as_str()]);
        }
        let html = generate_e2e_lineage_html_pack(&g);
        assert!(!html.contains("fixture-east") && !html.contains("fixture-west"));
        let json = html.split_once(r#"<script id="lineage-data" type="application/json">"#).unwrap().1
            .split_once("</script>").unwrap().0;
        let data: serde_json::Value = serde_json::from_str(json).unwrap();
        let exported = data["nodes"].as_array().unwrap();
        assert!(exported.iter().all(|n| n.get("sql_origin").is_none()));
        assert!(exported.iter().any(|n| n["sql_database"] == "main"));
        assert!(!html.contains("export function "));
    }

    #[test]
    fn auto_attach_sql_refuses_ambiguous_tie_and_enforces_port_matching() {
        let schema = streamline_dax::models::ModelSchema {
            database_name: "Sales".to_string(),
            partitions: vec![streamline_dax::models::ModelPartition {
                id: "p1".to_string(),
                table_name: "FactSales".to_string(),
                name: "FactSales".to_string(),
                mode: "import".to_string(),
                query_definition: r#"let Source = Sql.Database("db.example.com:1434", "Warehouse"), T = Source{[Schema="dbo",Item="FactSales"]}[Data] in T"#.to_string(),
                state: "Ready".to_string(),
            }],
            ..Default::default()
        };
        let groups = std::collections::HashSet::from(["client a".to_string()]);
        // Port mismatch must be rejected
        let wrong_port = make_sql_profile("p1", "WrongPort", "db.example.com", 1433, "Warehouse", "Client A");
        let (matched, _, warns) = resolve_matching_sql_sources_from_profiles(
            &[schema.clone()],
            &HashMap::new(),
            &[],
            &groups,
            &[wrong_port],
        );
        assert!(matched.is_empty(), "Port mismatch must not auto-attach: {:?}", matched);
        assert!(warns.is_empty());

        // Ambiguous equal-score tie must NOT arbitrarily pick index 0; it must emit a warning
        let c1 = make_sql_profile("p2", "Prod SQL (Svc 1)", "db.example.com", 1434, "Warehouse", "Client A");
        let c2 = make_sql_profile("p3", "Prod SQL (Svc 2)", "db.example.com", 1434, "Warehouse", "Client A");
        let (matched2, _, warns2) = resolve_matching_sql_sources_from_profiles(
            &[schema],
            &HashMap::new(),
            &[],
            &groups,
            &[c1, c2],
        );
        assert!(matched2.is_empty(), "Ambiguous tie must refuse arbitrary auto-attach");
        assert!(
            warns2.iter().any(|w| w.contains("ambiguous") && w.contains("Prod SQL (Svc 1)") && w.contains("Prod SQL (Svc 2)")),
            "Expected ambiguity warning listing candidates, got: {:?}",
            warns2
        );
    }

    #[test]
    fn athena_auto_attach_uses_the_glue_database_and_respects_connection_folders() {
        let schema = streamline_dax::models::ModelSchema {
            partitions: vec![streamline_dax::models::ModelPartition {
                id: "p".into(),
                table_name: "Orders".into(),
                name: "Orders".into(),
                mode: "Import".into(),
                state: "Ready".into(),
                query_definition: r#"let
                    Source = AmazonAthena.Databases("SalesDSN", null, []),
                    Catalog = Source{[Name="AwsDataCatalog",Kind="Database"]}[Data],
                    Db = Catalog{[Name="sales",Kind="Schema"]}[Data],
                    Orders = Db{[Name="orders",Kind="Table"]}[Data]
                in Orders"#
                    .into(),
            }],
            ..Default::default()
        };
        let athena = |id: &str, group: &str| {
            let mut profile = make_sql_profile(id, id, "SalesDSN", 0, "sales", group);
            profile.engine = crate::models::EngineKind::Athena;
            profile
        };
        let resolve = |profiles: &[ConnectionProfile]| {
            resolve_matching_sql_sources_from_profiles(
                std::slice::from_ref(&schema),
                &HashMap::new(),
                &[],
                &std::collections::HashSet::from(["team".to_string()]),
                profiles,
            )
        };
        let (matched, _, _) = resolve(&[athena("other", "Elsewhere"), athena("right", "Team")]);
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].profile.id, "right");
        assert_eq!(matched[0].database, "sales");
        assert!(resolve(&[athena("other", "Elsewhere")]).0.is_empty());
        let (matched, _, warnings) = resolve(&[athena("a", "Team"), athena("b", "Team")]);
        assert!(matched.is_empty() && warnings.iter().any(|w| w.contains("ambiguous")));
    }

    #[test]
    fn n04_stale_schema_load_cannot_repopulate_cache_after_refresh() {
        clear_schema_cache();
        let key: SchemaCacheKey = (
            "id".into(),
            "p1".into(),
            "host".into(),
            "ws".into(),
            "ds".into(),
            "Sales".into(),
        );
        let gen1 = SCHEMA_CACHE_GEN.load(std::sync::atomic::Ordering::SeqCst);
        // Simulate Refresh arriving while gen1 load is still in flight
        clear_schema_cache();
        let gen2 = SCHEMA_CACHE_GEN.load(std::sync::atomic::Ordering::SeqCst);
        assert!(gen2 > gen1);

        let mut fresh_schema = ModelSchema::default();
        fresh_schema.database_name = "FreshV2".into();
        assert!(try_insert_schema_cache_if_current(key.clone(), fresh_schema, gen2));

        let mut stale_schema = ModelSchema::default();
        stale_schema.database_name = "StaleV1".into();
        assert!(
            !try_insert_schema_cache_if_current(key.clone(), stale_schema, gen1),
            "Stale gen1 response must NOT overwrite gen2 cache after Refresh!"
        );

        let cached_name = SCHEMA_CACHE
            .lock()
            .unwrap()
            .get(&key)
            .map(|(s, _)| s.database_name.clone());
        assert_eq!(cached_name.as_deref(), Some("FreshV2"));
        clear_schema_cache();
    }
}
